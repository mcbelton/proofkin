// Cases for the Develop tab's lead settings (ui/develop.js), run by tests/ui.rs: New session
// starts with the settings the last session started with (Provider, Runs on, Model,
// Reasoning, Folder and Changes), kept in the browser; Runs on marks the peers paused or
// offline, and never chooses one, even the one the last session ran on. A project's lead runs
// on a ready agent with a folder linked to it, unless the owner chose otherwise, and the form
// says beside Project when it doesn't (#4577). Pausing and resuming a
// plan or a step while Lead shows name the Lead page (#4359). The page is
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
const sonnet = { id: "claude-sonnet-5.5", vendor: "Anthropic", efforts: ["low", "medium", "high"] };
const opus = { id: "claude-opus-5.5", vendor: "Anthropic", efforts: ["low", "medium", "high", "max"] };
const claudeModels = { models: { claude: { default: "claude-opus-5.5" } }, offers: { claude: [opus, sonnet] } };
const worker = { name: "worker", capabilities: ["claude"], availability: {}, paused: false, ...claudeModels };
const helper = { name: "helper", capabilities: ["claude"], availability: {}, paused: false, ...claudeModels };
// The peers a lead may run on, as the agent lists them: `gone` ran a session, and is offline.
const leadPeers = [
  { name: "gone", providers: ["claude"], folders: [], state: "offline" },
  { name: "helper", providers: ["claude"], folders: [{ name: "api", repo: "acme/api" }], state: "ready" },
  { name: "worker", providers: ["claude"], folders: [{ name: "docs", repo: "acme/docs" }, { name: "api", repo: "acme/api" }], state: "ready" },
];
const settings = { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 0 };
const session = (more) => ({
  id: "s1", title: "A question", folder: "docs", provider: "claude", created_ms: 10, updated_ms: 20, mode: "ask_first",
  messages: [], turn: null, usage: null, waiting: null, follow: null, ...more,
});
const requests = [];
const routes = {
  "GET /api/develop/sessions": () => ({ body: { sessions: [], limits: { sessions: 20 }, peers: leadPeers } }),
  "GET /api/develop/settings": () => ({ body: settings }),
};

// ---------- the page ----------
// The browser's storage, as a page that started a session on worker yesterday left it.
const stored = new Map([["proofkin-develop-lead", JSON.stringify({
  provider: "claude", where: "worker", folder: "docs", model: "claude-sonnet-5.5", effort: "high", mode: "on_its_own",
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
  state: {
    me: { providers: ["copilot", "claude"], model_lists: { listing: [] }, models: {}, offers: {} },
    peers: [worker, helper],
    tasks: [],
  },
  github: { repos: [{ name: "api", slug: "acme/api" }, { name: "web", slug: "acme/web" }] },
  tracker: { linked: true, tracker: { repo: "acme/web" } },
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
const D = vm.runInContext("({ developState, developComposer, developSend, loadDevelop, initDevelop, developShown, developOnProject })", sandbox);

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
/** The lead settings the form shows. */
const form = () => ({
  provider: $("#develop-provider").value,
  where: $("#develop-where").value,
  model: $("#develop-model").value,
  name: $("#develop-model-name-field").hidden ? null : $("#develop-model-name").value,
  effort: $("#develop-effort").value,
  folder: $("#develop-folder").value,
  mode: document.querySelectorAll('input[name="develop-mode"]').find((r) => r.checked).value,
});
const pick = async (id, value) => {
  $(id).value = value;
  await fire($(id), "change");
};

async function newSessionKeepsTheLastLeadSettings() {
  // A page opened with no session: New session, with what the last session started with.
  await D.loadDevelop();
  assert.equal(D.developComposer(true), "");
  assert.deepEqual(form(), {
    provider: "claude", where: "worker", model: "claude-sonnet-5.5", name: null, effort: "high", folder: "docs",
    mode: "on_its_own",
  });
  assert.deepEqual(choices("#develop-where"), [
    ["local", "This agent", false], ["gone", "gone (offline)", true], ["helper", "helper", false], ["worker", "worker", false],
  ]);

  // The owner changes some, and starts a session: they are what the next one starts with.
  await pick("#develop-where", "helper");
  await pick("#develop-effort", "medium");
  document.querySelectorAll('input[name="develop-mode"]')[0].checked = true;
  await fire(document.querySelectorAll('input[name="develop-mode"]')[0], "change");
  assert.deepEqual(form(), {
    provider: "claude", where: "helper", model: "claude-sonnet-5.5", name: null, effort: "medium", folder: "api",
    mode: "ask_first",
  }, "on helper, its own folder; the model is kept, as helper offers it too");
  await pick("#develop-effort", "low");
  routes["POST /api/develop/sessions"] = () => ({ body: session({ peer: "helper" }) });
  routes["POST /api/develop/sessions/s1/messages"] = () => ({ body: session({ peer: "helper" }) });
  requests.length = 0;
  await D.developSend("What does api do?");
  assert.deepEqual(requests[0].body, {
    peer: "helper", folder: "api", provider: "claude", model: "claude-sonnet-5.5", effort: "low", mode: "ask_first",
  });
  assert.deepEqual(JSON.parse(stored.get("proofkin-develop-lead")), {
    provider: "claude", where: "helper", folder: "api", model: "claude-sonnet-5.5", effort: "low", mode: "ask_first",
  });
  assert.ok($("#develop-lead").hidden, "the session is open");

  // New session: the lead as that session started, whatever the hidden form says meanwhile.
  $("#develop-effort").value = "medium";
  D.developState.newMode = "on_its_own";
  await fire($("#develop-new"), "click");
  assert.ok(!$("#develop-lead").hidden);
  assert.deepEqual(form(), {
    provider: "claude", where: "helper", model: "claude-sonnet-5.5", name: null, effort: "low", folder: "api",
    mode: "ask_first",
  });
}

async function runsOnMarksPausedPeersAndNeverChoosesOne() {
  // The last session ran on worker, which its owner has paused since: it is marked, and the
  // new session runs on This agent, with its own folder; the model is named, as this agent
  // lists none for Claude.
  stored.set("proofkin-develop-lead", JSON.stringify({
    provider: "claude", where: "worker", folder: "docs", model: "claude-sonnet-5.5", effort: "high", mode: "on_its_own",
  }));
  worker.availability = { pause: "paused" };
  await fire($("#develop-new"), "click");
  assert.equal(D.developComposer(true), "");
  assert.deepEqual(choices("#develop-where"), [
    ["local", "This agent", false], ["gone", "gone (offline)", true], ["helper", "helper", false],
    ["worker", "worker (paused)", true],
  ]);
  assert.match($("#develop-where").querySelector('option[value="worker"]').getAttribute("title"), /^Paused: it takes no new work/);
  assert.deepEqual(form(), {
    provider: "claude", where: "local", model: "*other*", name: "claude-sonnet-5.5", effort: "high", folder: "web",
    mode: "on_its_own",
  });

  // Once worker resumes it may be chosen again, but the choice stays the owner's.
  worker.availability = {};
  D.developComposer(true);
  assert.deepEqual(choices("#develop-where").at(-1), ["worker", "worker", false]);
  assert.equal($("#develop-where").value, "local");

  // Paused by you, as the page says, though the agent listed it ready.
  worker.paused = true;
  D.developComposer(true);
  assert.deepEqual(choices("#develop-where").at(-1), ["worker", "worker (paused)", true]);

  // Paused as the agent said, for a peer the page doesn't list.
  sandbox.state.peers = [worker];
  leadPeers[1].state = "paused";
  await D.loadDevelop();
  D.developComposer(true);
  assert.deepEqual(choices("#develop-where")[2], ["helper", "helper (paused)", true]);

  // With no agent ready for Claude, none is chosen, and Send says why.
  sandbox.state.me.providers = ["copilot"];
  await fire($("#develop-new"), "click");
  assert.equal($("#develop-provider").value, "claude");
  assert.deepEqual(choices("#develop-where"), [
    ["", "None ready", false], ["gone", "gone (offline)", true], ["helper", "helper (paused)", true],
    ["worker", "worker (paused)", true],
  ]);
  assert.equal($("#develop-where").value, "");
  assert.match(D.developComposer(true), /the peers that run it are paused or offline\. Choose another provider\./);
}

// ---------- a lead on a project (#4577) ----------
const repo = (slug, host = null) => ({ repo: host ? `${host}/${slug}` : slug, slug, host });
const acme = { name: "acme", repos: [repo("acme/app"), repo("acme/site")] };
/** A peer as the agent lists it for a lead, with `folders`: { name: "owner/repo" }. */
const peer = (name, folders, more = {}) => ({
  name, providers: ["claude"], state: "ready", ...more,
  folders: Object.entries(folders).map(([folder, slug]) => ({ name: folder, repo: slug, slug, host: "github.com" })),
});
const settle = async () => {
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
/** What the page knows of `peers`: each as ready as the agent said. */
const known = (peers) => peers.map((p) => ({ name: p.name, capabilities: p.providers, availability: {}, paused: false, ...claudeModels }));
/** A new session's form, on this agent (folders api and web, neither of them acme's), whose
 * peers are `peers`. */
async function newForm(peers, projects = [acme]) {
  stored.set("proofkin-develop-lead", JSON.stringify({ provider: "claude", where: "local", folder: "web" }));
  routes["GET /api/develop/sessions"] = () => ({ body: { sessions: [], limits: { sessions: 20 }, peers } });
  Object.assign(sandbox.state, { projects, peers: known(peers) });
  sandbox.state.me.providers = ["copilot", "claude"];
  $("#develop-project").value = "";
  await D.loadDevelop();
  await fire($("#develop-new"), "click");
  D.developComposer(true);
  await settle();
  assert.deepEqual(runs(), ["local", "web"]);
  assert.deepEqual(beside(), ["", false]);
}
const runs = () => [$("#develop-where").value, $("#develop-folder").value];
/** What the form says beside Project, and whether Use it shows there. */
const beside = () => [$("#develop-project-note").textContent, !$("#develop-project-use").hidden];
const NO_READY = "No ready agent has a folder linked to acme's repositories: share one, or start a peer that has one.";

async function leadOnAProjectRunsWhereItsFolderIs() {
  const peers = [peer("helper", { docs: "acme/docs" }), peer("worker-1", { docs: "acme/docs", app: "acme/app" })];
  await newForm(peers);
  const tab = document.querySelector('[data-mode="develop"]');
  const shown = () => D.developShown();
  tab.addEventListener("click", shown);
  D.developOnProject("acme");
  assert.equal($("#develop-project").value, "acme");
  assert.deepEqual(runs(), ["worker-1", "app"]);
  assert.deepEqual(beside(), ["", false]);
  assert.equal(document.activeElement, $("#develop-project"));
  await settle();
  D.developComposer(true);
  assert.deepEqual(runs(), ["worker-1", "app"], "kept as the page draws the form again");

  // The page's first Lead session: the peers aren't listed yet, so nothing is said of them, and
  // the lead moves once they are.
  await newForm(peers);
  Object.assign(D.developState, { chosen: false, listed: false, peers: [] });
  D.developOnProject("acme");
  assert.deepEqual(runs(), ["local", "web"]);
  assert.deepEqual(beside(), ["", false]);
  await settle();
  assert.deepEqual(runs(), ["worker-1", "app"]);
  assert.deepEqual(beside(), ["", false]);
  tab.removeEventListener("click", shown);
}

async function theProjectFieldChoosesTheAgentAndFolder() {
  const shop = { name: "shop", repos: [repo("acme/shop")] };
  const here = { name: "here", repos: [repo("acme/api")] };
  await newForm([peer("worker-1", { docs: "acme/docs", app: "acme/app" }), peer("worker-2", { shop: "acme/shop" })], [acme, shop, here]);
  await pick("#develop-project", "acme");
  assert.deepEqual(runs(), ["worker-1", "app"]);
  // The page chose those, not the owner: another project chooses again.
  await pick("#develop-project", "shop");
  assert.deepEqual(runs(), ["worker-2", "shop"]);
  await pick("#develop-project", "here");
  assert.deepEqual(runs(), ["local", "api"]);
  assert.deepEqual(beside(), ["", false]);

  // An agent with a linked folder is kept, though an earlier repository's is elsewhere.
  await newForm([peer("worker-1", { app: "acme/app" })], [{ name: "acme", repos: [repo("acme/app"), repo("acme/api")] }]);
  await pick("#develop-project", "acme");
  assert.deepEqual(runs(), ["local", "api"]);
}

async function readyAgentsAreTriedInLandingOrder() {
  const site = peer("a-site", { site: "acme/site" });
  await newForm([site, peer("b-app", { app: "acme/app" })]);
  await pick("#develop-project", "acme");
  assert.deepEqual(runs(), ["b-app", "app"], "the first repository's folder, though a-site is listed first");

  // Paused, offline (its folders still listed) and paused as only the page knows: passed over.
  const peers = [
    peer("b-app", { app: "acme/app" }, { state: "paused" }), peer("c-app", { app: "acme/app" }, { state: "offline" }),
    peer("d-app", { app: "acme/app" }), site,
  ];
  await newForm(peers);
  sandbox.state.peers = known([site, peers[2]]);
  sandbox.state.peers[1].paused = true;
  D.developComposer(true);
  await settle();
  await pick("#develop-project", "acme");
  assert.deepEqual(runs(), ["a-site", "site"]);

  // The same owner and name on another host is another repository.
  const ghe = { name: "work", repos: [repo("acme/app", "acme.ghe.com")] };
  const work = peer("z-work", { app: "acme/app" });
  work.folders[0].host = "acme.ghe.com";
  await newForm([peer("b-app", { app: "acme/app" }), work], [ghe]);
  await pick("#develop-project", "work");
  assert.deepEqual(runs(), ["z-work", "app"]);
}

async function withNoReadyAgentItSaysSoBesideProject() {
  const peers = [peer("worker-1", { app: "acme/app" }, { state: "paused" }), peer("helper", { docs: "acme/docs" })];
  const other = { name: "docs", repos: [repo("acme/docs")] };
  await newForm(peers, [acme, other]);
  sandbox.state.peers[0].paused = true;
  await pick("#develop-project", "acme");
  assert.deepEqual(runs(), ["local", "web"], "as they were");
  assert.deepEqual(beside(), [NO_READY, false]);
  const note = $("#develop-project-note");
  assert.equal(note.getAttribute("role"), "status");
  assert.ok($("#develop-project-field").contains(note));
  assert.ok($("#develop-project").getAttribute("aria-describedby").split(" ").includes(note.id));

  // It goes once it no longer holds: no project, another one, or the peer is ready again.
  await pick("#develop-project", "");
  assert.deepEqual(beside(), ["", false]);
  await pick("#develop-project", "acme");
  await pick("#develop-project", "docs");
  assert.deepEqual([runs(), beside()], [["helper", "docs"], ["", false]]);
  await pick("#develop-project", "acme");
  assert.deepEqual([runs(), beside()], [["helper", "docs"], [NO_READY, false]]);
  sandbox.state.peers[0].paused = false;
  peers[0].state = "ready";
  D.developComposer(true);
  assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);

  // A ready agent that has one, but not for the provider chosen: Provider stays the owner's.
  await newForm([peer("worker-1", { app: "acme/app" }, { providers: ["copilot"] })]);
  await pick("#develop-project", "acme");
  assert.deepEqual(runs(), ["local", "web"]);
  assert.deepEqual(beside(), ["No ready agent that runs Claude has a folder linked to acme's repositories. "
    + "With Copilot, worker-1 has app: choose Copilot in Provider to use it.", false]);
  await pick("#develop-provider", "copilot");
  assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);
}

async function theOwnersChoiceStaysUntilTheyUseIt() {
  const peers = [
    peer("worker-1", { docs: "acme/docs", app: "acme/app", site: "acme/site" }), peer("worker-x", { docs: "acme/docs" }),
  ];
  const elsewhere = "worker-x has no folder linked to acme's repositories: worker-1 has app.";
  const use = $("#develop-project-use");
  const useIt = async () => {
    use.focus();
    await fire(use, "click");
    assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);
    assert.equal(document.activeElement, $("#develop-project"), "the focus isn't lost with the button");
  };

  // The agent they chose.
  await newForm(peers);
  await pick("#develop-where", "worker-x");
  await pick("#develop-project", "acme");
  assert.deepEqual([runs(), beside()], [["worker-x", "docs"], [elsewhere, true]]);
  D.developComposer(true);
  assert.deepEqual([runs(), beside()], [["worker-x", "docs"], [elsewhere, true]], "still, as the page draws the form again");
  assert.equal(use.getAttribute("aria-describedby"), "develop-project-note");
  await useIt();

  // The folder they chose here, and one on an agent that has a linked one.
  await newForm(peers);
  await pick("#develop-folder", "api");
  await pick("#develop-project", "acme");
  assert.deepEqual([runs(), beside()],
    [["local", "api"], ["This agent has no folder linked to acme's repositories: worker-1 has app.", true]]);
  await useIt();
  await newForm(peers);
  await pick("#develop-where", "worker-1");
  await pick("#develop-folder", "site");
  await pick("#develop-folder", "docs");
  await pick("#develop-project", "acme");
  assert.deepEqual([runs(), beside()], [["worker-1", "docs"], ["docs isn't linked to acme's repositories: worker-1 has app.", true]]);
  await useIt();

  // What they took with Use it is theirs too: another project offers its own, and moves nothing.
  const shop = { name: "shop", repos: [repo("acme/shop")] };
  await newForm([...peers, peer("worker-2", { shop: "acme/shop" })], [acme, shop]);
  await pick("#develop-where", "worker-x");
  await pick("#develop-project", "acme");
  await useIt();
  await pick("#develop-project", "shop");
  const offered = [["worker-1", "app"], ["worker-1 has no folder linked to shop's repositories: worker-2 has shop.", true]];
  assert.deepEqual([runs(), beside()], offered);
  D.developComposer(true);
  assert.deepEqual([runs(), beside()], offered, "still, as the page draws the form again");

  // Their agent, without a folder of their own choosing: its linked one.
  await newForm(peers);
  await pick("#develop-where", "worker-1");
  await pick("#develop-project", "acme");
  assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);

  // Theirs, with no ready agent to offer; and a new form starts with no choice of theirs.
  await newForm([peers[1]]);
  await pick("#develop-where", "worker-x");
  await pick("#develop-project", "acme");
  assert.deepEqual([runs(), beside()], [["worker-x", "docs"], [NO_READY, false]]);
  await newForm(peers);
  await pick("#develop-where", "worker-x");
  await pick("#develop-folder", "docs");
  // The session it started ran there, so the next form opens there too.
  stored.set("proofkin-develop-lead", JSON.stringify({ provider: "claude", where: "worker-x", folder: "docs" }));
  D.developOnProject("acme");
  assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);
  await settle();
}

async function changingToAnUnlinkedOneSaysSo() {
  await newForm([peer("worker-1", { docs: "acme/docs", app: "acme/app", site: "acme/site" }), peer("worker-x", { docs: "acme/docs" })]);
  await pick("#develop-project", "acme");
  await pick("#develop-folder", "docs");
  assert.deepEqual([runs(), beside()], [["worker-1", "docs"], ["docs isn't linked to acme's repositories: worker-1 has app.", true]]);
  await pick("#develop-folder", "site");
  assert.deepEqual([runs(), beside()], [["worker-1", "site"], ["", false]], "any linked folder will do");
  await pick("#develop-where", "worker-x");
  assert.deepEqual([runs(), beside()],
    [["worker-x", "docs"], ["worker-x has no folder linked to acme's repositories: worker-1 has app.", true]]);
  await pick("#develop-where", "local");
  assert.deepEqual([runs(), beside()],
    [["local", "web"], ["This agent has no folder linked to acme's repositories: worker-1 has app.", true]]);
  await pick("#develop-where", "worker-1");
  assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);
}

async function whatLoadsLateNeitherMovesTheLeadNorClaimsAnything() {
  const { github, updateComposer, whenSettingsReady } = sandbox;
  Object.assign(sandbox, { updateComposer: () => D.developComposer(true), whenSettingsReady() {} });
  routes["GET /api/github"] = () => ({ body: github });
  const mine = { name: "acme", repos: [repo("acme/app"), repo("acme/api")] };
  // This agent's folders come after the peers: it stays, as it has a linked one.
  for (const peers of [[peer("worker-1", { app: "acme/app" })], []]) {
    await newForm(peers, [mine]);
    sandbox.github = null;
    D.developComposer(true);
    await pick("#develop-project", "acme");
    assert.deepEqual([runs(), beside()], [["local", ""], ["", false]], "nothing is known of this agent's folders yet");
    await sandbox.loadGithub();
    assert.deepEqual([runs(), beside()], [["local", "api"], ["", false]]);
  }
  // It has none: the lead moves once that is known.
  await newForm([peer("worker-1", { app: "acme/app" })]);
  sandbox.github = null;
  D.developComposer(true);
  await pick("#develop-project", "acme");
  await sandbox.loadGithub();
  assert.deepEqual([runs(), beside()], [["worker-1", "app"], ["", false]]);

  // The last session ran on a peer without one: the lead waits for this agent's folders there
  // too, as this agent has the first repository's and a-site only the second's.
  const landing = { name: "acme", repos: [repo("acme/api"), repo("acme/site")] };
  for (const theirs of [false, true]) {
    await newForm([peer("a-site", { site: "acme/site" }), peer("worker-x", { docs: "acme/docs" })], [landing]);
    stored.set("proofkin-develop-lead", JSON.stringify({ provider: "claude", where: "worker-x", folder: "docs" }));
    sandbox.github = null;
    await fire($("#develop-new"), "click");
    if (theirs) await pick("#develop-where", "worker-x");
    await pick("#develop-project", "acme");
    assert.deepEqual([runs(), beside()], [["worker-x", "docs"], ["", false]], "neither moved nor offered a-site's yet");
    await sandbox.loadGithub();
    assert.deepEqual([runs(), beside()], theirs
      ? [["worker-x", "docs"], ["worker-x has no folder linked to acme's repositories: this agent has api.", true]]
      : [["local", "api"], ["", false]]);
  }

  // The last session's peer is listed after the owner chose a folder here: theirs stays.
  await newForm([peer("worker-x", { docs: "acme/docs" })]);
  stored.set("proofkin-develop-lead", JSON.stringify({ provider: "claude", where: "worker-x", folder: "docs" }));
  Object.assign(D.developState, { peers: [], listed: false });
  await fire($("#develop-new"), "click");
  await pick("#develop-folder", "api");
  await D.loadDevelop();
  assert.deepEqual(runs(), ["local", "api"]);

  delete routes["GET /api/github"];
  Object.assign(sandbox, { github, updateComposer, whenSettingsReady });
}

async function pausingNamesTheLeadPageWhileItShows() {
  let phone = false;
  Object.assign(sandbox, {
    pauseRequests: new Map(), CSS: { escape: (s) => s }, ICONS: {}, icon: () => null, renderTasks() {},
    confirmDialog: async () => true,
    matchMedia: () => ({ matches: phone }),
  });
  vm.runInContext(fs.readFileSync(path.join(ui, "layout.js"), "utf8"), sandbox, { filename: "layout.js" });
  const layout = (change) => vm.runInContext(`paneLayout = { ...layoutDefault(), ...${JSON.stringify(change)} };`, sandbox);
  // The buttons a plan's card has beside the Lead view: a plan's, and a running step's, which
  // asks first.
  const buttons = [
    [null, { pause: true, label: "Pause plan", busy: "Pausing…" }, "/api/plans/7/pause"],
    [null, { pause: false, label: "Resume plan", busy: "Resuming…" }, "/api/plans/7/resume"],
    ["build", { pause: true, label: "Stop step", busy: "Stopping…", stop: true }, "/api/plans/7/steps/build/pause"],
    ["build", { pause: false, label: "Resume step", busy: "Resuming…" }, "/api/plans/7/steps/build/resume"],
  ];
  const pagesSent = async () => {
    const pages = [];
    for (const [step, how, url] of buttons) {
      routes[`POST ${url}`] = () => ({ body: {} });
      requests.length = 0;
      await fire(sandbox.pauseButton(7, step, how), "click");
      for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
      assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), [`POST ${url}`]);
      assert.deepEqual(Object.keys(requests[0].body), ["page"]);
      pages.push(requests[0].body.page);
    }
    return pages;
  };
  const all = (page) => buttons.map(() => page);
  sandbox.state.mode = "develop";
  layout({});
  assert.deepEqual(await pagesSent(), all("lead"));
  // Tasks fills the page: Lead doesn't show.
  layout({ maximized: "right" });
  assert.deepEqual(await pagesSent(), all("tasks"));
  // A phone shows one tab at a time, whatever was maximized on a wider window.
  phone = true;
  layout({ tab: "right" });
  assert.deepEqual(await pagesSent(), all("tasks"));
  layout({ tab: "main", maximized: "right" });
  assert.deepEqual(await pagesSent(), all("lead"));
  // Another mode of the composer: Lead doesn't show.
  phone = false;
  layout({});
  sandbox.state.mode = "chat";
  assert.deepEqual(await pagesSent(), all("tasks"));
}

(async () => {
  await newSessionKeepsTheLastLeadSettings();
  await runsOnMarksPausedPeersAndNeverChoosesOne();
  await leadOnAProjectRunsWhereItsFolderIs();
  await theProjectFieldChoosesTheAgentAndFolder();
  await readyAgentsAreTriedInLandingOrder();
  await withNoReadyAgentItSaysSoBesideProject();
  await theOwnersChoiceStaysUntilTheyUseIt();
  await changingToAnUnlinkedOneSaysSo();
  await whatLoadsLateNeitherMovesTheLeadNorClaimsAnything();
  await pausingNamesTheLeadPageWhileItShows();
  console.log("ok: New session starts with the last session's lead settings, Runs on marks paused and offline peers and never chooses one, a project's lead runs on a ready agent with its folder or says why not, and pausing beside Lead names the Lead page");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
