// Cases for the composer's Develop tab (ui/develop.js), run by tests/ui.rs: the pure helpers,
// then the pane as the page draws it (ui/index.html's markup, app.js's own $, el, api,
// externalLink, usageText and taskActivityNode, on the small fake page of
// tests/fake-page.cjs), with the agent's answers played by a fake fetch; last, the composer's
// mode switch the tab is in, wired as app.js's init wires it.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { app, loadApp, statement, take } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const toasts = [];
const requests = [];
const renders = [];
const submits = [];
const shownSteps = [];
const boxes = new Map();
let routes = {};
let gate = Promise.resolve();
const sandbox = {
  document, Node, HTMLElement: Element,
  // The page's Event, as the plan editor's page closes with one.
  Event: function Event(type) {
    return newEvent(type);
  },
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, headers: options.headers ?? {}, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    await gate;
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  STATUS_TEXT: { running: "Running", done: "Done", failed: "Failed", cancelled: "Cancelled" },
  state: {
    me: { providers: ["copilot", "claude", "codex"], model_lists: { listing: ["copilot"] } },
    tasks: [],
  },
  github: { repos: [{ name: "web", slug: "acme/web" }, { name: "api", slug: "acme/api" }, { name: "loose" }] },
  tracker: { linked: true, tracker: { repo: "ACME/api" } },
  composerBusy: false,
  markdownShown: {
    chat: (text) => sandbox.el("div", { class: "md", text }),
    note: (text) => sandbox.el("div", { class: "md", text }),
  },
  mdPreview: {
    attach() {},
    boxOf: (input) => {
      if (!boxes.has(input)) boxes.set(input, new Element("div"));
      return boxes.get(input);
    },
  },
  suggested: [],
  CHAT_SUGGEST_SOURCES: { peers: true },
  // Run task's own picker (ui/models.js), as it lists This agent's models: what it was
  // asked to list, and what it says was chosen.
  modelPicker: (prefix) => ({
    render: (...args) => renders.push([prefix, ...args]),
    selected: () => ({ model: "gpt-5.5", effort: "high" }),
  }),
  setTimeout, clearTimeout, console,
};
loadApp(sandbox, statement("const relative ="));
// The page's functions these cases replace: what the Develop tab calls outside it.
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`,
  providerLabel: (p) => ({ copilot: "Copilot", claude: "Claude", codex: "Codex" })[p] ?? p,
  planSuggestions: () => ({ on: (...args) => sandbox.suggested.push(args) }),
  chatRefs: () => ({ issues: "acme/api" }),
  openPlanEditor: (view, how) => {
    $("#plan-editor-text").value = $("#composer-input").value;
    sandbox.planEditorShow(view ?? "builder", how);
  },
  renderPlanExplain() {},
  showStep: (id) => shownSteps.push(id),
  updateComposer() {},
  submitComposer: (press) => submits.push(press.key),
});
vm.runInContext(fs.readFileSync(path.join(ui, "develop.js"), "utf8"), sandbox, { filename: "develop.js" });
// A message's #N drawn by ui/markdown.js, as the page draws them (mentionCases).
vm.runInContext(fs.readFileSync(path.join(ui, "markdown.js"), "utf8"), sandbox, { filename: "markdown.js" });
// A plan's link shows its card in Tasks through taskGroupsReveal.
vm.runInContext(fs.readFileSync(path.join(ui, "task-groups.js"), "utf8"), sandbox, { filename: "task-groups.js" });
const D = vm.runInContext(`({ developState, developFolders, developProviders, developLead, developTargets, developResult,
  developMade, developPlanStatus, developBlocked, developKeys, developComposer, developShow, developSend, developRunEdited,
  developOpen, onDevelopEvent, loadDevelop, initDevelop, renderDevelopFeed })`, sandbox);
const json = (value) => JSON.parse(JSON.stringify(value));
const tick = () => new Promise((resolve) => setImmediate(resolve));

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
mount(index, "section", 'id="develop-after"');
const editor = new Element("section");
editor.id = "plan-editor-page";
editor.hidden = true;
for (const [tag, id, text] of [["h1", "plan-editor-h"], ["p", "plan-editor-what"], ["textarea", "plan-editor-text"],
  ["button", "plan-editor-run", "Run plan"], ["button", "plan-editor-schedule", "Schedule…"]]) {
  const node = new Element(tag);
  node.id = id;
  if (text) node.textContent = text;
  editor.append(node);
}
document.body.append(editor);
mount(index, "div", 'class="plan-editor-develop" id="plan-editor-develop"');
const composer = new Element("textarea");
composer.id = "composer-input";
document.body.append(composer);
// app.js's own: however the editor's page closes, its text goes back to the composer (before
// ui/develop.js puts the composer's own text back, its listener being added later).
editor.addEventListener("close", () => { composer.value = $("#plan-editor-text").value; });
D.initDevelop();

// ---------- the agent's sessions ----------
const view = (more = {}) => ({
  id: "s1", title: "Plan the open sub-issues of #811", folder: "api", provider: "copilot", model: "gpt-5.5",
  effort: "high", created_ms: 100, updated_ms: 200, mode: "on_its_own", messages: [], turn: null, usage: null,
  waiting: null, ...more,
});
const owner = (text, at, more = {}) => ({ role: "owner", text, at_ms: at, ...more });
const lead = (text, at, more = {}) => ({ role: "lead", text, at_ms: at, ...more });
const filed = (number, title) => JSON.stringify({
  repo: "acme/api", number, url: `https://github.com/acme/api/issues/${number}`, title, status: "Ready", problems: [],
}, null, 2);
const settings = { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 3 };

// ---------- the helpers ----------
function helperCases() {
  // The folders linked to a repository; the tracker's first, whatever its case.
  assert.deepEqual(json(D.developFolders(sandbox.github.repos, "ACME/API")),
    { folders: [{ name: "web", slug: "acme/web" }, { name: "api", slug: "acme/api" }], preferred: "api" });
  assert.equal(D.developFolders(sandbox.github.repos, null).preferred, "web");
  assert.deepEqual(json(D.developFolders(null, "acme/api")), { folders: [], preferred: "" });

  // Codex tasks get no MCP servers, so no lead tools: it is listed, and why it can't lead.
  const providers = D.developProviders(["copilot", "codex"]);
  assert.deepEqual(providers.map((p) => [p.value, p.usable]), [["copilot", true], ["codex", false]]);
  assert.match(providers[1].why, /lead tools/);

  // Where a lead may run, as Run task lists it: This agent when it runs the provider, then
  // each peer that runs lead turns and serves it, sharing a folder linked to a repository (one
  // on standby is marked offline, and can't be chosen); there, Folder lists those folders, the
  // tracker's first.
  const peers = [
    { name: "worker", providers: ["claude", "copilot"], folders: [{ name: "docs", repo: "acme/docs" }, { name: "api", repo: "ACME/API" }] },
    { name: "idle", providers: ["copilot"], folders: [{ name: "web", repo: "acme/web" }] },
    { name: "plain", providers: ["copilot"], folders: [{ name: "notes" }] },
  ];
  const known = [{ name: "idle", availability: { standby: true } }, { name: "worker", availability: {} }];
  const leadOn = (provider, where, local = ["copilot", "codex"]) => json(D.developLead({
    provider, where, local, peers, known, repos: sandbox.github.repos, trackerRepo: "acme/api",
  }));
  const here = leadOn("", "");
  assert.deepEqual(here.providers.map((p) => [p.value, p.usable]), [["copilot", true], ["codex", false], ["claude", true]]);
  assert.equal(here.provider, "copilot", "the first that may lead");
  const offline = { value: "idle", text: "idle (offline)", disabled: true, why: "Offline: a lead can run there once it is back online." };
  assert.deepEqual(here.targets, [{ value: "local", text: "This agent" }, { value: "worker", text: "worker" }, offline]);
  assert.equal(here.where, "local");
  assert.equal(here.peer, null);
  assert.deepEqual(here.folders.map((f) => f.name), ["web", "api"]);
  assert.equal(here.preferred, "api");
  const there = leadOn("claude", "");
  assert.deepEqual(there.targets, [{ value: "worker", text: "worker" }], "This agent doesn't run Claude");
  assert.equal(there.where, "worker");
  assert.equal(there.peer, "worker");
  assert.deepEqual(there.folders, [{ name: "docs", slug: "acme/docs" }, { name: "api", slug: "ACME/API" }]);
  assert.equal(there.preferred, "api");
  assert.equal(leadOn("copilot", "worker").peer, "worker");
  assert.equal(leadOn("copilot", "idle").where, "local", "a peer on standby isn't chosen");
  assert.equal(leadOn("copilot", "plain").where, "local", "nor one without a linked folder");
  assert.equal(leadOn("codex", "").provider, "copilot", "Codex can't lead");
  assert.deepEqual(json(D.developTargets("copilot", { available: false, providers: [] }, peers, [])),
    [{ value: "worker", text: "worker" }, { value: "idle", text: "idle" }]);
  assert.deepEqual(json(D.developTargets("", { available: true, providers: ["copilot"] }, peers, [])), []);
  const nowhere = json(D.developLead({ provider: "copilot", where: "", local: [], peers: [peers[1]], known, repos: [] }));
  assert.equal(nowhere.where, "");
  assert.match(D.developBlocked({ session: null, ...nowhere }), /peers that run it are paused or offline/);

  // A change's result: one made on the lead's own is wrapped in {done, result}; one cut at
  // its size limit is read by its fields; a request for approval is a sentence.
  assert.deepEqual(json(D.developResult(JSON.stringify({ done: "filed #5", result: { number: 5, repo: "acme/api" } }))),
    { number: 5, repo: "acme/api" });
  const cut = `${filed(12, 'Add "X"').slice(0, -40)}\n…(cut)`;
  assert.deepEqual(json(D.developResult(cut)),
    { repo: "acme/api", number: 12, url: "https://github.com/acme/api/issues/12", title: 'Add "X"' });
  assert.equal(D.developResult("The owner is asked to approve this: file issue \"X\"."), null);

  // What a session made, each once: issues filed and plans run, on its own or approved;
  // not a failed call, a request, nor another tool's result.
  const made = D.developMade([
    owner("File it", 1),
    lead("Asking", 2, { tools: [{ name: "file_issue", arguments: { title: "A" }, result: "The owner is asked to approve this" }] }),
    owner("I approved your request", 3, { answers: "r1", tools: [{ name: "file_issue", arguments: { title: "A" }, result: filed(12, "A") }] }),
    lead("Done", 4, { tools: [
      { name: "file_issue", arguments: { title: "B" }, result: JSON.stringify({ done: "filed #13", result: JSON.parse(filed(13, "B")) }) },
      { name: "file_issue", arguments: { title: "C" }, result: "no such parent: #9", error: true },
      { name: "read_issue", arguments: { number: 12 }, result: filed(12, "A") },
      { name: "run_plan", arguments: { plan: "…" }, result: JSON.stringify({ done: "ran plan 7", result: { plan: 7, steps: {} } }) },
      { name: "run_plan", arguments: { plan: "…" }, result: JSON.stringify({ plan: 7 }) },
    ] }),
  ]);
  assert.deepEqual(json(made.issues.map((i) => [i.number, i.title, i.url])), [
    [12, "A", "https://github.com/acme/api/issues/12"], [13, "B", "https://github.com/acme/api/issues/13"],
  ]);
  assert.deepEqual(json(made.plans), [{ plan: 7 }]);

  // A plan's status, from its steps in Tasks: the worst of them (ui/app/12-status.js).
  const steps = (...statuses) => statuses.map((status) => ({ plan: 7, status }));
  assert.equal(D.developPlanStatus(7, steps("done", "waiting")), "waiting");
  assert.equal(D.developPlanStatus(7, steps("done", "running", "waiting")), "running");
  assert.equal(D.developPlanStatus(7, steps("done", "failed", "cancelled")), "failed");
  assert.equal(D.developPlanStatus(7, steps("done", "cancelled")), "cancelled");
  assert.equal(D.developPlanStatus(7, steps("done", "skipped")), "skipped");
  assert.equal(D.developPlanStatus(7, [{ plan: 7, status: "failed", state: "timed_out" }, ...steps("done")]), "timed_out");
  assert.equal(D.developPlanStatus(7, [{ plan: 8, status: "done" }]), "gone");

  // Why the owner can't send now, in plain words.
  const usable = D.developProviders(["copilot"]);
  const folders = [{ name: "api", slug: "acme/api" }];
  assert.equal(D.developBlocked({ session: null, folders, providers: usable }), "");
  assert.match(D.developBlocked({ session: null, folders, providers: D.developProviders(["codex"]) }), /sign this agent in to Copilot or Claude/);
  assert.match(D.developBlocked({ session: null, folders: [], providers: usable }), /link a repository/);
  assert.match(D.developBlocked({ session: view({ turn: { status: "Thinking" } }), folders, providers: usable }), /answering/);
  assert.match(D.developBlocked({ session: view({ waiting: { id: "r1" } }), folders, providers: usable }), /approve or reject/);
  assert.equal(D.developBlocked({ session: view(), folders: [], providers: [] }), "", "an open session needs neither");

  // A message keeps its key as the session grows.
  assert.deepEqual(D.developKeys([owner("a", 1), lead("b", 1), lead("c", 1), owner("ok", 2, { answers: "r1" })]),
    ["owner:1:", "lead:1:", "lead:1::2", "owner:2:r1"]);
}

// ---------- the pane ----------
const feed = $("#develop-feed");
const cards = () => feed.querySelectorAll(".develop-approval").reverse(); // In request order.
const button = (root, text) => root.querySelectorAll("button").find((b) => b.textContent === text);
// A button held while a request runs (#2670): aria-disabled, never disabled, so it keeps its focus.
const held = (b) => b.getAttribute("aria-disabled") === "true" && !b.disabled;

async function newSessionCases() {
  // The Develop tab is in the composer's radio group, after Plan.
  assert.deepEqual(document.querySelectorAll("[data-mode]").map((b) => [b.getAttribute("role"), b.dataset.mode]),
    [["radio", "chat"], ["radio", "task"], ["radio", "plan"], ["radio", "develop"]]);
  // It is Lead (#1815), with "(needs you)" beside it while a session waits, its tooltip and its
  // pane's heading: none of them says Develop.
  const tab = document.querySelector('[data-mode="develop"]');
  assert.equal(tab.childNodes[0].textContent, "Lead");
  assert.equal($("#develop-waiting").textContent, " (needs you)");
  assert.match(tab.getAttribute("title"), /^A lead reads a repository/);
  assert.equal($("#develop-h").textContent, "Lead");
  for (const said of [tab.textContent, tab.getAttribute("title"), $("#develop-h").textContent]) {
    assert.doesNotMatch(said, /Develop/);
  }

  // Hidden until the tab is chosen; then its pane, conversation and text box show.
  assert.equal(D.developComposer(false), "");
  assert.ok($("#develop-pane").hidden && feed.hidden && $("#develop-label").hidden);
  assert.ok(sandbox.mdPreview.boxOf($("#develop-input")).hidden);
  assert.equal(sandbox.suggested[0][0], $("#develop-input"), "@ and # suggestions, as Chat has");

  routes = {
    "GET /api/develop/sessions": () => ({ body: { sessions: [], limits: { sessions: 20, messages: 200 } } }),
    "GET /api/develop/settings": () => ({ body: settings }),
  };
  await D.loadDevelop();
  assert.equal($("#develop-error").textContent, "");
  assert.equal(D.developComposer(true), "");
  assert.ok(!$("#develop-pane").hidden && !feed.hidden && !$("#develop-label").hidden);
  assert.ok(!sandbox.mdPreview.boxOf($("#develop-input")).hidden);
  assert.equal($("#develop-new").getAttribute("aria-current"), "true", "a new session");
  assert.equal($("#develop-sessions").textContent, "No sessions yet: New session starts one.");
  assert.equal(feed.querySelector("h2").textContent, "A new lead session");

  // The lead: This agent, its providers (Codex listed, but not usable), Run task's model
  // list for This agent, and the tracker's folder.
  assert.ok(!$("#develop-lead").hidden);
  assert.equal($("#develop-where").textContent, "This agent");
  const providers = $("#develop-provider").querySelectorAll("option");
  assert.deepEqual(providers.map((o) => [o.value, o.disabled]), [["copilot", false], ["claude", false], ["codex", true]]);
  assert.match(providers[2].textContent, /^Codex \(.*lead tools/);
  assert.equal($("#develop-provider").value, "copilot");
  assert.deepEqual(json(renders.at(-1)), json(["develop-", [sandbox.state.me], "copilot", true, true]));
  assert.deepEqual($("#develop-folder").querySelectorAll("option").map((o) => o.textContent), ["web (acme/web)", "api (acme/api)"]);
  assert.equal($("#develop-folder").value, "api");
  $("#develop-provider").value = "claude";
  await fire($("#develop-provider"), "change");
  assert.deepEqual(json(renders.at(-1)), json(["develop-", [sandbox.state.me], "claude", true, false]));
  $("#develop-provider").value = "copilot";
  await fire($("#develop-provider"), "change");
  assert.equal($("#develop-usage").textContent,
    "Turns today: 3 of 200 · each turn at most 30 tool calls and 20 minutes");

  // Ask me first by default; Act on its own applies to the session it starts.
  const radios = document.querySelectorAll('input[name="develop-mode"]');
  assert.deepEqual(radios.map((r) => [r.value, r.checked]), [["ask_first", true], ["on_its_own", false]]);
  radios[1].checked = true;
  await fire(radios[1], "change");
  assert.equal(D.developState.newMode, "on_its_own");
  assert.equal(requests.length, 2, "nothing is saved before the session starts");

  // Enter sends; Shift+Enter is a new line.
  await fire($("#develop-input"), "keydown", { key: "Enter", shiftKey: true });
  await fire($("#develop-input"), "keydown", { key: "Enter" });
  assert.deepEqual(submits, ["Enter"]);

  // The first message starts a session with the lead chosen, then goes to it.
  const asked = owner("Plan the open sub-issues of #811", 210);
  const turn = { id: 1, status: "Thinking", started_ms: 220, activity: { tool_calls: 2, idle_secs: 3 } };
  routes = {
    "POST /api/develop/sessions": () => ({ body: view() }),
    "POST /api/develop/sessions/s1/messages": () => ({ body: view({ messages: [asked], turn }) }),
  };
  requests.length = 0;
  await D.developSend("Plan the open sub-issues of #811");
  assert.deepEqual(requests.map((r) => [r.method, r.path, r.body]), [
    ["POST", "/api/develop/sessions", { folder: "api", provider: "copilot", model: "gpt-5.5", effort: "high", mode: "on_its_own" }],
    ["POST", "/api/develop/sessions/s1/messages", { text: "Plan the open sub-issues of #811" }],
  ]);
  const row = $("#develop-sessions").querySelector('[data-session="s1"]');
  assert.equal(row.querySelector(".develop-item-open").getAttribute("aria-current"), "true");
  assert.equal($("#develop-new").getAttribute("aria-current"), null);
  assert.equal(row.querySelector(".develop-item-title").textContent, "Plan the open sub-issues of #811");
  assert.equal(row.querySelector(".develop-item-meta").textContent, "api · active T210");
  assert.equal(row.querySelector(".badge").textContent, "Answering");
  assert.ok($("#develop-lead").hidden, "an open session shows its lead in a line");
  assert.equal($("#develop-summary-text").textContent, "Copilot · This agent · gpt-5.5 · high · api · Act on its own");
  assert.ok($("#develop-settings").hidden, "its settings fold into the line");
  assert.match($("#develop-mode-now").textContent, /acts on its own/);
  assert.equal(feed.children.length, 1);
  assert.match(feed.children[0].className, /\bself\b/);
  assert.equal(feed.children[0].querySelector(".md").textContent, "Plan the open sub-issues of #811");

  // The running turn shows live, as a task does, with Cancel turn; Send waits.
  assert.equal($("#develop-turn-status").textContent, "Lead: Thinking");
  assert.equal($("#develop-turn-status").getAttribute("role"), "status");
  assert.equal($("#develop-turn-since").textContent, "since T220");
  assert.ok(!$("#develop-turn-spinner").hidden && !$("#develop-cancel").hidden);
  assert.equal($("#develop-turn-activity").textContent, "2 tool calls · active 3\u00a0s ago");
  assert.match(D.developComposer(true), /The lead is answering/);
  assert.match($("#develop-why").textContent, /The lead is answering/);
  const status = $(".develop-status");
  assert.ok(status.contains($("#develop-why")) && status.contains($("#develop-usage")));
  assert.equal($("#develop-why").getAttribute("aria-live"), "polite");
  assert.equal($("#develop-error").getAttribute("role"), "alert");
  assert.ok(!status.contains($("#develop-error")), "errors aren't clipped to the status line");
  const first = feed.children[0];
  requests.length = 0;
  D.onDevelopEvent({ type: "develop", session: "s1", turn: { ...turn, status: "Reading issue #811",
    activity: { ...turn.activity, checks: [{ name: "fmt", status: "passed", toolchain: { rustc: "1.100.1" } }] } } });
  assert.equal($("#develop-turn-status").textContent, "Lead: Reading issue #811");
  assert.match($("#develop-turn-activity").textContent, /fmt ✓ · rustc 1\.100\.1/);
  assert.equal(requests.length, 0, "a turn's status needs no request");
  assert.equal(feed.children[0], first, "the conversation isn't drawn again");

  // Cancel turn says so while it runs, then the turn's end shows.
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = {
    "POST /api/develop/sessions/s1/cancel": () => ({
      body: view({ messages: [asked, lead("", 230, { ended: "cancelled" })] }),
    }),
  };
  const cancelling = fire($("#develop-cancel"), "click");
  await tick();
  assert.equal($("#develop-cancel").textContent, "Cancelling…");
  assert.ok($("#develop-cancel").disabled);
  open();
  await cancelling;
  gate = Promise.resolve();
  assert.ok($("#develop-cancel").hidden && $("#develop-turn-spinner").hidden);
  assert.equal($("#develop-turn-status").textContent, "");
  assert.equal(feed.children.length, 2);
  assert.equal(feed.children[1], first, "the earlier message stays as it was");
  assert.equal(feed.children[0].querySelector(".badge").textContent, "Cancelled");
  assert.equal(D.developComposer(true), "");
  assert.equal(document.activeElement, $("#develop-input"));

  // Send acts once (#2670): each of its requests goes with an idempotency key, the same when it
  // is sent again unchanged after its reply was lost, so the agent answers with what it did
  // rather than starting a second session or turn; a new one once it succeeded, or changed.
  const kept = D.developState.open.messages;
  const keyOf = (r) => r.headers["Idempotency-Key"];
  let lose = 0;
  const answer = (body) => () => {
    if (lose > 0) {
      lose--;
      throw new Error("the reply was lost");
    }
    return { body };
  };
  routes = {
    "POST /api/develop/sessions": answer(view({ messages: kept })),
    "POST /api/develop/sessions/s1/messages": answer(view({ messages: kept })),
  };
  await D.developOpen(null);
  requests.length = 0;
  lose = 1;
  await assert.rejects(D.developSend("Go on"));
  await D.developSend("Go on");
  lose = 1;
  await assert.rejects(D.developSend("Go on"));
  await D.developSend("Go on, with #812");
  const sent = requests.map((r) => [r.path, keyOf(r)]);
  assert.deepEqual(sent.map(([p]) => p), ["/api/develop/sessions", "/api/develop/sessions",
    "/api/develop/sessions/s1/messages", "/api/develop/sessions/s1/messages", "/api/develop/sessions/s1/messages"],
    "the session its lost reply started is the one the retry goes on in");
  for (const [, key] of sent) assert.match(key ?? "", /^[0-9a-f]{32}$/);
  assert.equal(sent[1][1], sent[0][1], "a session started again unchanged goes with its key");
  assert.notEqual(sent[2][1], sent[1][1]);
  assert.notEqual(sent[3][1], sent[2][1], "a message sent once it succeeded is a new one");
  assert.notEqual(sent[4][1], sent[3][1], "a changed message is a new one");
  lose = 1;
  requests.length = 0;
  await assert.rejects(D.developSend("Go on"));
  await D.developSend("Go on");
  assert.equal(keyOf(requests[1]), keyOf(requests[0]), "a message sent again unchanged goes with its key");
  assert.equal(D.developState.unsent.size, 0, "nothing is left unanswered");
  assert.equal(D.developState.open.id, "s1");
}

async function approvalCases() {
  // Switching the session to Ask me first is saved at once.
  routes = {
    "POST /api/develop/sessions/s1/mode": (r) => {
      assert.deepEqual(r.body, { mode: "ask_first" });
      return { body: view({ mode: "ask_first", messages: D.developState.open.messages }) };
    },
  };
  const radios = document.querySelectorAll('input[name="develop-mode"]');
  radios[0].checked = true;
  await fire(radios[0], "change");
  assert.match($("#develop-mode-now").textContent, /asks you first/);

  // The lead asks to file an issue: its card shows what it is; Send waits for the answer.
  const request = {
    id: "r1", tool: "file_issue", state: "waiting", summary: "file issue \"Add X\"",
    arguments: { title: "Add X", body: "Done when X is there", kind: "feature", parent: 811, labels: ["ui", "lead"] },
  };
  const before = D.developState.open.messages;
  const asking = lead("I'll file it.", 300, { approval: request, tools: [{ name: "file_issue", arguments: request.arguments, result: "The owner is asked to approve this" }] });
  D.developShow(view({ mode: "ask_first", messages: [...before, asking], waiting: request }));
  assert.ok(!$("#develop-waiting").hidden, "the tab says a session needs you");
  assert.equal($("#develop-sessions").querySelector(".badge.warn").textContent, "Needs your approval");
  assert.match(D.developComposer(true), /approve or reject it first/);
  const [card] = cards();
  assert.equal(card.getAttribute("role"), "group");
  assert.equal(card.querySelector("h3").textContent, "Waiting for your approval: File an issue");
  assert.equal(card.getAttribute("aria-labelledby"), card.querySelector("h3").id);
  assert.deepEqual(card.querySelectorAll("dd").map((d) => d.textContent), ["Add X", "feature", "#811", "ui, lead"]);
  assert.equal(card.querySelector(".develop-issue-body").textContent, "Done when X is there");
  assert.equal(feed.querySelector(".develop-tools summary").textContent, "1 tool call");
  assert.deepEqual(card.querySelectorAll(".develop-actions")[1].children.map((b) => b.textContent), ["Reject…", "Approve"],
    "the primary button on the right; no Edit for an issue");

  // Reject… opens its note; a refusal shows inline in the agent's words and keeps the note.
  await fire(button(card, "Reject…"), "click");
  const note = card.querySelector("textarea");
  assert.ok(!card.querySelector(".develop-reject").hidden);
  assert.equal(button(card, "Reject…").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, note);
  assert.equal(card.querySelector(`label[for="${note.id}"]`).textContent, "Note for the lead (optional)");
  note.value = "  Use the tasks repository  ";
  routes = { "POST /api/develop/approvals/r1": () => ({ status: 400, body: { error: "the agent is busy: try again" } }) };
  await fire(button(card, "Reject"), "click");
  const error = card.querySelector(".form-error");
  assert.equal(error.textContent, "the agent is busy: try again");
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(card.querySelectorAll("button").every((b) => !b.disabled && !held(b)));
  assert.equal(note.value, "  Use the tasks repository  ");
  assert.equal(document.activeElement, button(card, "Reject"));

  // Rejected with the note: the card says so, and the note goes back to the lead.
  const rejected = { ...request, state: "rejected", note: "Use the tasks repository", decided_ms: 310, outcome: "Nothing was changed." };
  const told = owner("I rejected your request. My note: Use the tasks repository", 310, { answers: "r1" });
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = {
    "POST /api/develop/approvals/r1": (r) => {
      assert.deepEqual(r.body, { approve: false, note: "Use the tasks repository" });
      return { body: { outcome: "rejected", session: view({ mode: "ask_first", messages: [...before, { ...asking, approval: rejected }, told] }) } };
    },
  };
  const rejecting = fire(button(card, "Reject"), "click");
  await tick();
  assert.ok(held(button(card, "Rejecting…")), "it says so while it runs, keeping its focus (#2670)");
  assert.ok(held(button(card, "Approve")));
  open();
  await rejecting;
  gate = Promise.resolve();
  const [done] = cards();
  assert.equal(done.querySelector("h3").textContent, "Rejected: File an issue");
  assert.equal(done.querySelector("button"), null, "nothing left to answer");
  assert.match(done.textContent, /You rejected it · T310/);
  assert.match(done.textContent, /Your note: Use the tasks repository/);
  assert.equal(toasts.at(-1), "Rejected: the lead is told, with your note");
  assert.equal(document.activeElement, $("#develop-input"));
  assert.ok($("#develop-waiting").hidden);

  // Approved: the issue is filed; What it made links it to GitHub, with its state.
  const again = { ...request, id: "r2" };
  const asked = lead("Filing it in acme/api.", 320, { approval: again });
  const base = D.developState.open.messages;
  D.developShow(view({ mode: "ask_first", messages: [...base, asked], waiting: again }));
  const card2 = cards()[1];
  routes = {
    "POST /api/develop/approvals/r2": (r) => {
      assert.deepEqual(r.body, { approve: true });
      assert.match(r.headers["Idempotency-Key"] ?? "", /^[0-9a-f]{32}$/, "Approve can't act twice (#2670)");
      const approved = owner("I approved your request.", 330, { answers: "r2", tools: [{ name: "file_issue", arguments: again.arguments, result: filed(812, "Add X") }] });
      return { body: {
        outcome: "approved", next_turn: "the lead's turns today are used up (200)",
        session: view({ mode: "ask_first", messages: [...base, { ...asked, approval: { ...again, state: "approved", decided_ms: 330 } }, approved] }),
      } };
    },
    "GET /api/tracker/issues/812?repo=acme%2Fapi": () => ({ body: { repo: "acme/api", issue: { number: 812, open: true } } }),
  };
  await fire(button(card2, "Approve"), "click");
  assert.equal(cards()[1].querySelector("h3").textContent, "Approved: File an issue");
  assert.equal($("#develop-error").textContent, "The lead couldn't answer: the lead's turns today are used up (200)");
  await tick();
  assert.ok(!$("#develop-made").hidden);
  const chip = $("#develop-made-list").children[0];
  const link = chip.querySelector("a");
  assert.equal(link.textContent, "#812");
  assert.equal(link.getAttribute("href"), "https://github.com/acme/api/issues/812");
  assert.equal(link.getAttribute("aria-label"), "Issue #812, Add X, on GitHub (opens a new tab)");
  assert.equal(chip.querySelector(".badge").textContent, "open");
  assert.equal(feed.querySelector(".develop-tools summary").textContent, "What was done");

  // Approved while the agent waits to restart (#1800): the lead's next turn is turned away, and
  // that shows as a notice in the agent's words, not as a failure.
  const restarting = "This agent is restarting in a moment to finish its upgrade. Ask again once it's back.";
  const third = { ...request, id: "r3" };
  const asked3 = lead("Filing another.", 340, { approval: third });
  const base3 = D.developState.open.messages;
  D.developShow(view({ mode: "ask_first", messages: [...base3, asked3], waiting: third }));
  routes = {
    "POST /api/develop/approvals/r3": () => ({ body: {
      outcome: "approved", next_turn: restarting, restarting: true,
      session: view({ mode: "ask_first", messages: [...base3, { ...asked3, approval: { ...third, state: "approved", decided_ms: 350 } }, owner("I approved your request.", 350, { answers: "r3" })] }),
    } }),
    "GET /api/tracker/issues/812?repo=acme%2Fapi": () => ({ body: { repo: "acme/api", issue: { number: 812, open: true } } }),
  };
  await fire(button(cards().at(-1), "Approve"), "click");
  assert.equal(cards().at(-1).querySelector("h3").textContent, "Approved: File an issue");
  const notice = $("#develop-error").querySelector(".restarting-notice");
  assert.ok(notice, "a notice, not an error");
  assert.equal(notice.textContent, `The lead couldn't answer yet: ${restarting}`);
  await tick();

  // Approved (#2349): the agent answers at once and makes the change on its own; the card says
  // it is being approved, with nothing to answer, and Send says why it waits. The event stream's
  // word that the session changed then brings what came of it: a failure, in the agent's words,
  // with Try again, which approves it again; then the change made.
  const fourth = { ...request, id: "r4" };
  const asked4 = lead("Filing one more.", 360, { approval: fourth });
  const base4 = D.developState.open.messages;
  const at4 = (approval, ...more) => view({ mode: "ask_first", messages: [...base4, { ...asked4, approval }, ...more],
    waiting: approval.state === "waiting" ? approval : null });
  D.developShow(at4(fourth));
  const listed = { body: { sessions: [{ id: "s1", title: "Plan", folder: "api", updated_ms: 370, state: "waiting", waiting: true }], limits: {} } };
  const issue812 = { "GET /api/tracker/issues/812?repo=acme%2Fapi": () => ({ body: { repo: "acme/api", issue: { number: 812, open: true } } }) };
  const slow = "GitHub didn't answer within 60s";
  routes = {
    ...issue812,
    "POST /api/develop/approvals/r4": (r) => {
      assert.deepEqual(r.body, { approve: true });
      return { body: { approving: true, session: at4({ ...fourth, approving: true }) } };
    },
  };
  await fire(button(cards().at(-1), "Approve"), "click");
  let card4 = cards().at(-1);
  assert.equal(card4.querySelector("h3").textContent, "Waiting for your approval: File an issue");
  assert.ok(held(button(card4, "Approving…")), "it says so while the agent makes the change");
  assert.ok(card4.querySelectorAll("button").every(held), "nothing to answer meanwhile");
  assert.match(card4.querySelector('[role="status"]').textContent, /this agent is making the change/);
  assert.equal(toasts.at(-1), "Approving: the change is being made, and the lead is told what came of it");
  assert.equal(D.developComposer(true), "This agent is making the change you approved: the lead answers once it's made.",
    "Send says why it waits, not to answer the request");
  routes = {
    ...issue812,
    "GET /api/develop/sessions": () => listed,
    "GET /api/develop/settings": () => ({ body: settings }),
    "GET /api/develop/sessions/s1?limit=20": () => ({ body: at4({ ...fourth, error: slow }) }),
  };
  D.onDevelopEvent({ type: "develop", session: "s1" });
  await tick();
  await tick();
  card4 = cards().at(-1);
  assert.equal(card4.querySelector(".form-error").textContent, `Approving it failed: ${slow}`);
  assert.equal(card4.querySelector(".form-error").getAttribute("role"), "alert");
  assert.ok(!button(card4, "Try again").disabled && !held(button(card4, "Try again")));
  assert.equal(card4.querySelector('[role="status"]'), null);
  assert.match(D.developComposer(true), /approve or reject it first/);
  routes = {
    ...issue812,
    "POST /api/develop/approvals/r4": (r) => {
      assert.deepEqual(r.body, { approve: true });
      return { body: { approving: true, session: at4({ ...fourth, error: slow, approving: true }) } };
    },
  };
  await fire(button(card4, "Try again"), "click");
  assert.ok(held(button(cards().at(-1), "Approving…")));
  assert.equal(cards().at(-1).querySelector(".form-error").textContent, "", "no stale failure while it runs again");
  const outcome = "I approved your request to file issue \"Add X\": filed #813 \"Add X\".";
  routes = {
    ...issue812,
    "GET /api/develop/sessions": () => listed,
    "GET /api/develop/settings": () => ({ body: settings }),
    "GET /api/develop/sessions/s1?limit=20": () => ({ body: at4({ ...fourth, state: "approved", decided_ms: 380, outcome },
      owner(outcome, 380, { answers: "r4" })) }),
  };
  D.onDevelopEvent({ type: "develop", session: "s1" });
  await tick();
  await tick();
  card4 = cards().at(-1);
  assert.equal(card4.querySelector("h3").textContent, "Approved: File an issue");
  assert.match(card4.textContent, /You approved it · T380/);
  assert.match(card4.textContent, /filed #813/);
  assert.equal(card4.querySelector("button"), null, "nothing left to answer");
  await tick();

  // A change made before the agent's answer reaches the page (a quick one, say): the event
  // stream's word that the session changed comes first, and is newer than that answer. The card
  // shows what came of it, not Approving… for good.
  const fifth = { ...request, id: "r5" };
  const asked5 = lead("Filing the last one.", 390, { approval: fifth });
  const base5 = D.developState.open.messages;
  const at5 = (approval, ...more) => view({ mode: "ask_first", messages: [...base5, { ...asked5, approval }, ...more],
    waiting: approval.state === "waiting" ? approval : null });
  D.developShow(at5(fifth));
  const quick = "I approved your request to file issue \"Add X\": filed #814 \"Add X\".";
  routes = {
    ...issue812,
    "POST /api/develop/approvals/r5": () => ({ body: { approving: true, session: at5({ ...fifth, approving: true }) } }),
    "GET /api/develop/sessions": () => listed,
    "GET /api/develop/settings": () => ({ body: settings }),
    "GET /api/develop/sessions/s1?limit=20": () => ({ body: at5({ ...fifth, state: "approved", decided_ms: 400, outcome: quick },
      owner(quick, 400, { answers: "r5" })) }),
  };
  let answer5;
  gate = new Promise((resolve) => { answer5 = resolve; });
  const approving5 = fire(button(cards().at(-1), "Approve"), "click");
  await tick();
  D.onDevelopEvent({ type: "develop", session: "s1" });
  answer5();
  await approving5;
  gate = Promise.resolve();
  await tick();
  await tick();
  const card5 = cards().at(-1);
  assert.equal(card5.querySelector("h3").textContent, "Approved: File an issue");
  assert.match(card5.textContent, /filed #814/);
  assert.equal(card5.querySelector("button"), null, "nothing left to answer");
  await tick();
  D.developShow(view({ mode: "ask_first", messages: base3 }));
}

async function planCases() {
  // The lead asks to run a plan: its text, and its check's problems (asked once).
  const plan = "kind: code\neffort: high\n\nwork @web Add X\n";
  const request = { id: "r3", tool: "run_plan", state: "waiting", summary: "run a plan", arguments: { plan } };
  const base = D.developState.open.messages;
  const asking = lead("Here is the plan.", 400, { approval: request });
  routes = {
    "POST /api/plans/check": (r) => {
      assert.deepEqual(r.body, { text: plan });
      return { body: { ok: true, problems: [{ error: false, step: "a", message: "peer web is offline" }] } };
    },
  };
  requests.length = 0;
  D.developShow(view({ mode: "ask_first", messages: [...base, asking], waiting: request }));
  await tick();
  const card = cards().at(-1);
  assert.equal(card.querySelector("h3").textContent, "Waiting for your approval: Run a plan");
  assert.equal(card.querySelector("pre.develop-plan").textContent, plan);
  assert.match(card.querySelector(".plan-problems").textContent, /Its check found warnings:Warning \(step a\): peer web is offline/);
  D.developShow(view({ mode: "ask_first", messages: [...base, asking], waiting: request, title: "Renamed" }));
  D.developState.drawn.clear();
  D.developShow(view({ mode: "ask_first", messages: [...base, asking], waiting: request }));
  await tick();
  assert.equal(requests.filter((r) => r.path === "/api/plans/check").length, 1, "checked once");
  assert.deepEqual(cards().at(-1).querySelectorAll(".develop-actions").at(-1).children.map((b) => b.textContent),
    ["Reject…", "Edit plan", "Approve"]);

  // Edit plan opens the plan editor with its text; its Run approves the request.
  composer.value = "my own draft";
  const edit = button(cards().at(-1), "Edit plan");
  edit.focus();
  await fire(edit, "click");
  assert.ok(!editor.hidden);
  assert.equal($("#plan-editor-h").textContent, "The lead's plan", "the page says what it edits");
  assert.equal($("#plan-editor-text").value, plan);
  assert.ok(!$("#plan-editor-develop").hidden);
  assert.equal($("#plan-editor-run").textContent, "Approve and run plan");
  assert.ok($("#plan-editor-schedule").hidden, "Schedule doesn't answer the lead");

  // Left without running: nothing is sent, the composer and the editor are as they were.
  sandbox.planEditorLeave();
  assert.ok(editor.hidden);
  assert.equal(composer.value, "my own draft");
  assert.equal($("#plan-editor-run").textContent, "Run plan");
  assert.ok(!$("#plan-editor-schedule").hidden && $("#plan-editor-develop").hidden);
  assert.equal(document.activeElement, edit, "focus goes back to Edit plan");
  assert.equal(requests.filter((r) => r.path === "/api/plans").length, 0);

  // Edited and run: a refusal shows in the editor, which stays open with the edited text.
  await fire(edit, "click");
  const edited = `${plan}work @api Add Y\n`;
  $("#plan-editor-text").value = edited;
  routes = { "POST /api/plans": () => ({ status: 400, body: { error: "the request was answered already" } }) };
  await D.developRunEdited();
  assert.equal($("#plan-editor-develop-error").textContent, "the request was answered already");
  assert.ok(!editor.hidden);
  assert.equal($("#plan-editor-text").value, edited);
  assert.equal($("#plan-editor-run").textContent, "Approve and run plan");
  assert.ok(!$("#plan-editor-run").disabled);

  // Then run: the plan as edited approves the request; the session shows what it ran.
  const ran = owner("I edited your plan and ran it.", 410, { answers: "r3", tools: [{ name: "run_plan", arguments: { plan: edited }, result: JSON.stringify({ plan: 9, steps: { a: 1, b: 2 } }) }] });
  routes = {
    "POST /api/plans": (r) => {
      assert.deepEqual(r.body, { text: edited, develop_approval: "r3" });
      return { body: { plan: 9, steps: { a: 1, b: 2 }, develop: "s1" } };
    },
    "GET /api/develop/sessions/s1?limit=20": () => ({
      body: view({ mode: "ask_first", messages: [...base, { ...asking, approval: { ...request, state: "approved" } }, ran] }),
    }),
  };
  sandbox.state.tasks = [{ id: 1, plan: 9, status: "done" }, { id: 2, plan: 9, status: "running" }];
  await D.developRunEdited();
  assert.ok(editor.hidden);
  assert.equal(composer.value, "my own draft", "the composer gets its own text back");
  assert.equal($("#plan-editor-run").textContent, "Run plan");
  assert.equal(toasts.at(-1), "Plan 9 started: 2 steps. The lead's request is approved.");
  assert.equal(cards().at(-1).querySelector("h3").textContent, "Approved: Run a plan");
  assert.equal(document.activeElement, $("#develop-input"), "Edit plan is gone: focus goes to the message box");

  // What it made: the plan, with its status in Tasks, showing its card there.
  const chip = $("#develop-made-list").children.at(-1);
  assert.equal(chip.querySelector(".status").textContent, "Running");
  assert.equal(chip.querySelector(".status").getAttribute("title"), null, "its steps aren't only on hover");
  assert.equal(chip.children.at(-1).textContent, "1 running · 1 done", "its steps, rolled up in words beside it");
  const planCard = new Element("li");
  planCard.id = "plan-9";
  document.body.append(planCard);
  await fire(button(chip, "Plan 9"), "click");
  assert.equal(document.activeElement, planCard);
  sandbox.state.tasks = [];
  vm.runInContext("renderDevelopMade()", sandbox);
  assert.equal($("#develop-made-list").children.at(-1).textContent, "Plan 9cleared from Tasks");
}

async function followCases() {
  // A session from before follow-through shows none; the open session shows what it follows.
  const base = D.developState.open.messages;
  D.developShow(view({ mode: "ask_first", messages: base }));
  assert.ok($("#develop-follow").hidden);
  const follow = { paused: false, plans: 1, issues: 2, pending: 0, wake_ms: null, held: false };
  D.developShow(view({ mode: "ask_first", messages: base, follow }));
  assert.ok(!$("#develop-follow").hidden);
  assert.equal($("#develop-follow-toggle").textContent, "Pause follow-through");
  assert.equal($("#develop-follow-toggle").getAttribute("aria-describedby"), "develop-follow-hint");
  assert.equal($("#develop-follow-now").textContent, "Following 1 plan and 2 issues.");
  D.developShow(view({ mode: "ask_first", messages: base, follow: { ...follow, pending: 3, wake_ms: 900, held: true } }));
  assert.equal($("#develop-follow-now").textContent,
    "Following 1 plan and 2 issues. 3 events wait: the lead wakes with them at T900 (it woke 12 times in the last hour).");
  D.developShow(view({ mode: "ask_first", messages: base, follow: { ...follow, pending: 1, wake_ms: 900 }, turn: { id: 2, status: "Thinking", started_ms: 800 } }));
  assert.equal($("#develop-follow-now").textContent,
    "Following 1 plan and 2 issues. 1 event waits: the lead wakes with them after its current turn.");

  // What happened shows as its own row, each event with its kind; the lead's answer follows.
  const woke = {
    role: "event", at_ms: 600,
    text: "- Plan 9's step a was cancelled by the owner.\n- Plan 9 ended: cancelled.\n- (2 earlier events were left out)",
    events: [
      { kind: "step_cancelled", text: "Plan 9's step a was cancelled by the owner.", at_ms: 590 },
      { kind: "plan_done", text: "Plan 9 ended: cancelled.", at_ms: 595 },
    ],
  };
  D.developShow(view({ mode: "ask_first", messages: [...base, woke, lead("Plan 9 was cancelled.", 610)], follow }));
  const row = feed.querySelector(".develop-event");
  assert.ok(row, "an event row");
  assert.doesNotMatch(row.className, /\bself\b/);
  assert.equal(row.querySelector(".meta").textContent, "What happened · T600");
  assert.deepEqual(row.querySelectorAll("li").map((li) => li.textContent), [
    "Step cancelled: Plan 9's step a was cancelled by the owner.", "Plan ended: Plan 9 ended: cancelled.",
    "(2 earlier events were left out)",
  ]);
  assert.equal(feed.children[0].querySelector(".md").textContent, "Plan 9 was cancelled.");

  // Pause follow-through says so while it is saved; a refusal shows in the agent's words.
  routes = { "POST /api/develop/sessions/s1/follow": () => ({ status: 404, body: { error: "no such session" } }) };
  await fire($("#develop-follow-toggle"), "click");
  assert.equal($("#develop-error").textContent, "no such session");
  assert.equal($("#develop-follow-toggle").textContent, "Pause follow-through");
  assert.ok(!$("#develop-follow-toggle").disabled);
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  const messages = D.developState.open.messages;
  routes = {
    "POST /api/develop/sessions/s1/follow": (r) => {
      assert.deepEqual(r.body, { paused: true });
      return { body: view({ mode: "ask_first", messages, follow: { ...follow, paused: true } }) };
    },
  };
  const pausing = fire($("#develop-follow-toggle"), "click");
  await tick();
  assert.equal($("#develop-follow-toggle").textContent, "Pausing…");
  assert.ok($("#develop-follow-toggle").disabled);
  open();
  await pausing;
  gate = Promise.resolve();
  assert.equal($("#develop-error").textContent, "");
  assert.equal($("#develop-follow-toggle").textContent, "Resume follow-through");
  assert.ok(!$("#develop-follow-toggle").disabled);
  assert.match($("#develop-follow-now").textContent, /^Paused: /);
  assert.equal(toasts.at(-1), "Follow-through paused");

  // Resume takes it up again.
  routes = {
    "POST /api/develop/sessions/s1/follow": (r) => {
      assert.deepEqual(r.body, { paused: false });
      return { body: view({ mode: "ask_first", messages, follow }) };
    },
  };
  await fire($("#develop-follow-toggle"), "click");
  assert.equal($("#develop-follow-toggle").textContent, "Pause follow-through");
  assert.equal(toasts.at(-1), "Follow-through resumed");
}

async function cancelTaskAndListCases() {
  // A request to cancel a task names it, with a way to its card in Tasks.
  const task = new Element("li");
  task.setAttribute("data-task", "4");
  document.body.append(task);
  const request = { id: "r4", tool: "cancel_task", state: "waiting", summary: "cancel task 4", arguments: { task_id: 4 } };
  D.developShow(view({ mode: "ask_first", messages: [...D.developState.open.messages, lead("Cancelling it.", 500, { approval: request })], waiting: request }));
  const card = cards().at(-1);
  assert.equal(card.querySelector("h3").textContent, "Waiting for your approval: Cancel a task");
  assert.match(card.textContent, /Cancel task 4/);
  await fire(button(card, "Show it in Tasks"), "click");
  assert.deepEqual(shownSteps, [4]);

  // A request the lead moved on from (its turn ended) can't be answered any more.
  D.developShow(view({ mode: "ask_first", messages: D.developState.open.messages, waiting: null }));
  assert.match(cards().at(-1).textContent, /No longer asked/);
  assert.equal(button(cards().at(-1), "Approve"), undefined);

  // New session (at the top of the list) goes back to a new session.
  await fire($("#develop-new"), "click");
  assert.equal(feed.querySelector("h2").textContent, "A new lead session");
  assert.ok($("#develop-made").hidden);
  assert.equal($("#develop-new").getAttribute("aria-current"), "true");
  assert.equal(document.activeElement, $("#develop-input"));

  // Another session's change reloads the list: the latest active first, each with its title,
  // folder, last activity and whether it waits for approval.
  routes = {
    "GET /api/develop/sessions": () => ({ body: { sessions: [
      { id: "a", title: "Older", folder: "api", updated_ms: 50, last_activity_ms: 50, state: "idle", waiting: false, running: false },
      { id: "b", title: "", folder: "web", updated_ms: 90, last_activity_ms: 90, state: "waiting", waiting: true, running: false },
    ], limits: {} } }),
    "GET /api/develop/settings": () => ({ body: settings }),
  };
  D.onDevelopEvent({ type: "develop", session: "b" });
  await tick();
  await tick();
  assert.deepEqual($("#develop-sessions").querySelectorAll(".develop-item-open").map((b) => b.textContent),
    ["Untitledweb · active T90Needs your approval", "Olderapi · active T50"]);
  assert.equal($("#develop-new").getAttribute("aria-current"), "true", "the open (new) session stays open");
}

async function newToolCases() {
  // Each change of #969 shows on its card what it would do.
  const ask = (id, tool, args) => ({ id, tool, state: "waiting", summary: tool, arguments: args });
  const show = (request) => D.developShow(view({ mode: "ask_first", messages: [lead("Asking.", 700, { approval: request })], waiting: request }));
  const card = () => cards().at(-1);
  routes = { "POST /api/plans/check": () => ({ body: { ok: true, problems: [] } }) };
  show(ask("a1", "run_plan_after", { plan: "work @api Add X\n", pull_request: 12, repo: "acme/lib" }));
  await tick();
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Run a plan after an issue or pull request");
  assert.equal(card().querySelector("p").textContent, "Starts once pull request acme/lib#12 merges.");
  assert.equal(card().querySelector(".develop-plan").textContent, "work @api Add X\n");
  assert.equal(card().querySelector(".plan-problems").textContent, "✓ Its check found no problems.");
  assert.equal(button(card(), "Edit plan"), undefined, "only run_plan's plan opens in the plan editor");
  show(ask("a2", "run_plan_after", { plan: "work @api Add X\n", issue: 5 }));
  await tick();
  assert.equal(card().querySelector("p").textContent, "Starts once issue #5 closes as completed.");

  show(ask("a3", "resume_run", { run: "r7", steps: {
    build: { how: "again", on: "@zed" }, test: { how: "send_back" }, lint: { how: "again" }, docs: { how: "again", timeout: "2h" },
  }, note: "Use the new fixture" }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Resume a run");
  assert.deepEqual(card().querySelectorAll(".develop-resume-steps li").map((li) => li.textContent), [
    "build: run again on @zed",
    "test: its result goes back to the model steps that made its work, then it runs again",
    "lint: run again where the plan put it",
    // A step its timeout cancelled may get more time (#1629).
    "docs: run again where the plan put it, with timeout=2h",
  ]);
  assert.match(card().textContent, /Its note for the work sent back: Use the new fixture/);

  show(ask("a4", "cancel_retry", { run: "r7" }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Cancel an automatic resume");
  assert.match(card().textContent, /Cancel the automatic resume of run r7: it won't be resumed on its own\./);

  show(ask("a5", "review_pull_request", {
    number: 12, repo: "acme/api", event: "request_changes", body: "Two findings.",
    comments: [{ path: "src/a.rs", line: 9, body: "Check the length first." }, { path: "src/b.rs", start_line: 3, line: 5, body: "This logs the token." }],
  }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Review a pull request");
  assert.deepEqual(card().querySelectorAll(".develop-facts dd").map((d) => d.textContent), ["acme/api#12", "Request changes", "2 comments"]);
  assert.equal(card().querySelector(".develop-issue-body").textContent, "Two findings.");
  assert.deepEqual(card().querySelectorAll(".develop-review-comments li").map((li) => li.textContent),
    ["src/a.rs:9Check the length first.", "src/b.rs:3-5This logs the token."]);
  assert.match(card().textContent, /never approves or merges/);
  assert.ok(button(card(), "Approve") && button(card(), "Reject…"));
  show(ask("a6", "review_pull_request", { number: 4, event: "comment", body: "Checked X and Y: no findings." }));
  assert.deepEqual(card().querySelectorAll(".develop-facts dd").map((d) => d.textContent), ["#4", "Comment", "0 comments"]);
  assert.equal(card().querySelector(".develop-review-comments"), null);

  // A lead holds a pull request's merge while it reviews it, and offers to file the findings of
  // a review whose pull request merged or closed meanwhile as an issue instead (#2339).
  const hold = { ...ask("a7", "hold_merge", { number: 12, repo: "acme/api" }), problem: "the token expired" };
  D.developShow(view({ mode: "ask_first", limit: 20, total: 1, waiting: hold,
    messages: [lead("Asking.", 700, { at: 0, approval: hold })] }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Hold a pull request's merge");
  assert.deepEqual(card().querySelectorAll(".develop-facts dd").map((d) => d.textContent), ["acme/api#12"]);
  assert.match(card().textContent, /the boss doesn't merge it while the lead reviews it/);
  assert.match(card().textContent, /a request for changes with no thread stays held until you release it or a later review finds nothing\./);
  assert.match(card().textContent, /Rejecting the review, or deleting this session, releases it too\./);
  assert.match(card().textContent, /So does the lead's turn ending with the review neither posted nor asked for, or archiving this session before it: the hold never outlasts its review\./);
  assert.ok(button(card(), "Approve") && button(card(), "Reject…"));
  assert.match(card().textContent, /Couldn't check its pull request: the token expired\. This agent checks again later\./);
  assert.equal($("#develop-waiting").hidden, false);
  const outcome = "acme/api#12 merged at 2026-12-25 19:37:00 UTC before you answered: nothing to hold.";
  const ended = { id: "a7", tool: "hold_merge", state: "ended", arguments_left_out: true, outcome };
  const text = "I asked to hold the merge.";
  routes["POST /api/develop/approvals/a7"] = () => ({ body: {
    ended: true, outcome,
    session: view({ messages: [lead(text, 700, { approval: { ...hold, state: "ended", outcome } })] }),
  } });
  let beforeRefresh;
  routes["GET /api/develop/sessions/s1?limit=20"] = () => {
    beforeRefresh = card().textContent;
    return { body: view({ limit: 20, total: 1, messages: [lead(text, 700, { at: 0, approval: ended })] }) };
  };
  await fire(button(card(), "Approve"), "click");
  await tick();
  assert.ok(beforeRefresh.includes(outcome));
  assert.doesNotMatch(beforeRefresh, /Rejected|Waiting for your approval/);
  assert.equal(toasts.at(-1), outcome);
  assert.equal(card().querySelector("h3").textContent, "Ended: Hold a pull request's merge");
  assert.equal(card().querySelector("p").textContent, outcome);
  assert.doesNotMatch(card().textContent, /You rejected|You approved/);
  assert.equal(card().querySelector("button"), null);
  assert.equal($("#develop-waiting").hidden, true);
  assert.doesNotMatch($("#develop-sessions").textContent, /Needs your approval/);
  assert.equal(D.developComposer(true), "");
  await D.developOpen(null);
  const merged = Date.now() - 6 * 60_000;
  const pullUrl = "https://github.com/acme/api/pull/12";
  show(ask("a8", "file_issue", {
    title: "Review findings on acme/api#12: Add X", kind: "bug", body: "Checked X: one finding.",
    instead_of: { repo: "acme/api", number: 12, url: pullUrl, state: "merged", at_ms: merged },
  }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: File an issue");
  const offered = card().querySelector("p");
  assert.equal(offered.textContent, `Pull request acme/api#12 merged at T${merged} (6 minutes ago), before the lead's review of it was posted, so the review wasn't posted: this files its findings as an issue instead.`);
  assert.equal(offered.querySelector("a").getAttribute("href"), pullUrl);
  assert.equal(offered.querySelector("time").textContent, `T${merged}`);
  assert.deepEqual(card().querySelectorAll(".develop-facts dd").map((d) => d.textContent), ["Review findings on acme/api#12: Add X", "bug"]);
  show(ask("a9", "file_issue", { title: "Review findings on acme/api#12", kind: "task", body: "B",
    instead_of: { repo: "acme/api", number: 12, state: "closed" } }));
  assert.equal(card().querySelector("p").textContent, "Pull request acme/api#12 closed without merging, before the lead's review of it was posted, so the review wasn't posted: this files its findings as an issue instead.");
  show(ask("a10", "file_issue", { title: "Add X", kind: "feature", body: "B" }));
  assert.doesNotMatch(card().textContent, /review/, "an issue of the lead's own says nothing of a review");

  // What happened says when a kept plan started, or won't.
  const woke = { role: "event", at_ms: 800, text: "", events: [
    { kind: "plan_started", text: "The plan you kept with run_plan_after started as plan 9 (run r9).", at_ms: 790 },
    { kind: "plan_not_started", text: "The plan you kept to run once pull request acme/api#12 merges won't start.", at_ms: 795 },
  ] };
  D.developShow(view({ mode: "ask_first", messages: [woke] }));
  assert.deepEqual(feed.querySelector(".develop-event").querySelectorAll("li").map((li) => li.textContent), [
    "Waiting plan started: The plan you kept with run_plan_after started as plan 9 (run r9).",
    "Waiting plan not started: The plan you kept to run once pull request acme/api#12 merges won't start.",
  ]);
}

async function releaseCases() {
  // Each release tool's card says what it would do, and that a release always asks.
  const ask = (id, tool, args) => ({ id, tool, state: "waiting", summary: tool, arguments: args });
  const show = (request) => D.developShow(view({ mode: "on_its_own", messages: [lead("Asking.", 700, { approval: request })], waiting: request }));
  const card = () => cards().at(-1);
  const facts = () => card().querySelectorAll(".develop-facts dt").map((dt, i) => `${dt.textContent}: ${card().querySelectorAll(".develop-facts dd")[i].textContent}`);
  const always = "A release tool always asks you first, even in a session that acts on its own.";
  routes = { "POST /api/plans/check": () => ({ body: { ok: true, problems: [] } }) };

  show(ask("r1", "release_notes", {}));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Save the release's changes");
  assert.deepEqual(facts(), ["Repository: The tracker's repository", "Since: The latest published release", "Saved as knowledge: release-changes"]);
  assert.ok(card().querySelectorAll("p").some((p) => p.textContent === always));
  assert.ok(button(card(), "Approve") && button(card(), "Reject…"));

  show(ask("r2", "release_bump", { peer: "worker", folder: "app", approver: "@lead" }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Run the release plan");
  assert.deepEqual(facts(), ["On: @worker:app", "Signed off by: @lead", "Build check: build", "Changes from knowledge: release-changes"]);
  assert.match(card().textContent, /you sign them off, then it opens the version bump's pull request/);

  show(ask("r3", "release_publish", { version: "v1.3.0", notes: "## Fixes\n", repo: "acme/app" }));
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Publish a release");
  assert.deepEqual(facts(), ["Repository: acme/app", "Version: v1.3.0", "Tags: The default branch's head"]);
  assert.equal(card().querySelector(".develop-issue-body").getAttribute("aria-label"), "The release notes");
  assert.match(card().textContent, /Nothing is tagged if the tag exists or main's CI isn't green/);

  show(ask("r4", "upgrade_peers", { version: "1.3.0", peers: ["worker", "tester"], checks: "claim: C1 It works\nwork @worker Check it claims=C1\n" }));
  await tick();
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Upgrade peers, then run the live checks");
  assert.deepEqual(facts(), ["Upgrade to: v1.3.0", "Peers: worker, tester"]);
  assert.equal(card().querySelector(".develop-plan").getAttribute("aria-label"), "The live checks");
  assert.equal(card().querySelector(".develop-plan").textContent, "claim: C1 It works\nwork @worker Check it claims=C1\n");
  assert.equal(card().querySelector(".plan-problems").textContent, "✓ Its check found no problems.");
  assert.match(card().textContent, /their run's evidence is the release's proof/);
  assert.match(card().textContent, new RegExp(always));

  // Once answered, the card keeps what was asked and says what came of it.
  const done = { ...ask("r5", "release_publish", { version: "v1.3.0", notes: "Notes" }), state: "approved", decided_ms: 720, outcome: "began publishing release v1.3.0" };
  D.developShow(view({ mode: "on_its_own", messages: [lead("Asking.", 700, { approval: done })] }));
  assert.equal(card().querySelector("h3").textContent, "Approved: Publish a release");
  assert.equal(card().querySelectorAll("p").at(-1).textContent, "began publishing release v1.3.0");
  assert.equal(button(card(), "Approve"), undefined);

  const woke = { role: "event", at_ms: 800, text: "", events: [
    { kind: "release_published", text: "Release v1.3.0 of acme/app is published.", at_ms: 790 },
    { kind: "release_not_published", text: "Release v1.4.0 wasn't published: CI failed.", at_ms: 795 },
  ] };
  D.developShow(view({ mode: "on_its_own", messages: [woke] }));
  assert.deepEqual(feed.querySelector(".develop-event").querySelectorAll("li").map((li) => li.textContent), [
    "Release published: Release v1.3.0 of acme/app is published.",
    "Release not published: Release v1.4.0 wasn't published: CI failed.",
  ]);

  // The live checks wait under Tasks › Waiting to start until the peers run the release.
  routes = { "GET /api/develop/waiting": () => ({ body: { waiting: [{
    id: "w9", session: "s1", session_title: "Release the batch", folder: "app", summary: "run a plan of 1 step",
    plan: "claim: C1 It works\n", after: { peers: ["worker"], version: "1.3.0" }, waits_for: "worker runs v1.3.0",
    live_checks: true, created_ms: 300, problem: "waiting for worker to run v1.3.0",
  }] } }) };
  await vm.runInContext("loadDevelopAfter()", sandbox);
  const live = $("#develop-after-list").querySelectorAll(".develop-waiting")[0];
  assert.equal(live.querySelector(".task-title").textContent, "Live checks: run once worker runs v1.3.0");
  assert.equal(live.querySelector(".warn-text"), null, "waiting for the upgrade isn't a failure");
  assert.match(live.textContent, /Still waiting for worker to run v1\.3\.0/);
  routes = { "GET /api/develop/waiting": () => ({ body: { waiting: [] } }) };
  await vm.runInContext("loadDevelopAfter()", sandbox);
}

async function draftCases() {
  // A plan the lead drafts in the background holds no turn open: while it is drafted, the
  // session says so, with when it started, and the owner may write meanwhile (#2326).
  const drafting = [{ id: "d1", issue: "#2324", started_ms: 850 }, { id: "d2", started_ms: 860 }];
  D.developShow(view({ mode: "ask_first", messages: [lead("I'm drafting the plan for #2324.", 845)], drafting }));
  assert.equal($("#develop-drafting").textContent,
    "Drafting a plan for #2324 (started T850) · Drafting a plan (started T860)");
  assert.equal($("#develop-drafting").getAttribute("role"), "status");
  assert.equal($("#develop-turn-status").textContent, "", "no turn waits for the draft");
  assert.ok($("#develop-cancel").hidden);
  assert.equal(D.developComposer(true), "");

  // Its end wakes the lead: the plan drafted, with its lines, or why it wasn't drafted.
  const drafted = "The plan for #2324 you asked to draft at 2026-12-12 18:48:00 UTC is drafted (draft d1, in 2 tries). "
    + "Its check found no problems.\n\nThe plan:\nok approve @me Approve the release";
  const failed = "The plan you asked to draft at 2026-12-12 18:50:00 UTC wasn't drafted: the model didn't answer";
  const woke = { role: "event", at_ms: 900, text: "", events: [
    { kind: "plan_drafted", text: drafted, at_ms: 890 },
    { kind: "plan_not_drafted", text: failed, at_ms: 895 },
  ] };
  D.developShow(view({ mode: "ask_first", messages: [woke], drafting: [] }));
  assert.equal($("#develop-drafting").textContent, "");
  assert.deepEqual(feed.querySelector(".develop-event").querySelectorAll("li").map((li) => li.textContent), [
    `Plan drafted: ${drafted}`, `Plan not drafted: ${failed}`,
  ]);
}

async function waitingCases() {
  const kept = (id, more = {}) => ({
    id, session: "s1", session_title: "Plan the open sub-issues of #811", folder: "api", summary: "run a plan of 1 step",
    plan: "work @api Add X\n", after: { kind: "issue", number: 5 }, waits_for: "issue acme/api#5 closes as completed",
    created_ms: 300, problem: null, ...more,
  });
  const items = () => $("#develop-after-list").querySelectorAll(".develop-waiting");
  routes = { "GET /api/develop/waiting": () => ({ body: { waiting: [] } }) };
  await vm.runInContext("loadDevelopAfter()", sandbox);
  assert.ok($("#develop-after").hidden, "nothing waits: Tasks shows no Waiting to start");

  // A live update about kept plans reloads them, and only them.
  routes = {
    "GET /api/develop/waiting": () => ({ body: { waiting: [
      kept("w1"), kept("w2", { waits_for: "pull request acme/lib#12 merges", problem: "GitHub answered 502" }),
    ] } }),
  };
  requests.length = 0;
  D.onDevelopEvent({ type: "develop", waiting: true });
  await tick();
  assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), ["GET /api/develop/waiting"]);
  assert.ok(!$("#develop-after").hidden);
  assert.equal($("#develop-after h2").textContent, "Waiting to start");
  assert.equal($("#develop-after-count").textContent, "2");
  assert.equal(items()[0].querySelector(".task-title").textContent, "Runs once issue acme/api#5 closes as completed");
  assert.equal(items()[0].querySelector(".task-meta").textContent,
    "run a plan of 1 step · kept by the lead session “Plan the open sub-issues of #811” · T300");
  assert.equal(items()[0].querySelector(".develop-plan").textContent, "work @api Add X\n");
  assert.equal(items()[0].querySelector(".warn-text"), null);
  assert.equal(items()[1].querySelector(".warn-text").textContent, "Its last check failed: GitHub answered 502");

  // Cancel: a refusal shows by the plan in the agent's words, focus staying on Cancel.
  routes = { "DELETE /api/develop/waiting/w1": () => ({ status: 404, body: { error: "there is no such waiting plan" } }) };
  await fire(button(items()[0], "Cancel"), "click");
  assert.equal($("#develop-after-w1-error").textContent, "there is no such waiting plan");
  assert.equal($("#develop-after-w1-error").getAttribute("role"), "alert");
  assert.equal(document.activeElement, $("#develop-after-w1-cancel"));
  assert.equal(items().length, 2);

  // It says so while it runs, even when redrawn; then the plan is gone and focus goes on.
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = { "DELETE /api/develop/waiting/w1": () => ({ body: { cancelled: "w1" } }) };
  const cancelling = fire(button(items()[0], "Cancel"), "click");
  await tick();
  assert.equal($("#develop-after-w1-cancel").textContent, "Cancelling…");
  assert.ok(held($("#develop-after-w1-cancel")), "busy, it keeps its focus (#2670)");
  assert.equal($("#develop-after-w1-error").textContent, "");
  vm.runInContext("renderDevelopAfter()", sandbox);
  assert.equal($("#develop-after-w1-cancel").textContent, "Cancelling…", "a redraw while it runs still says so");
  open();
  await cancelling;
  gate = Promise.resolve();
  assert.deepEqual(items().map((li) => li.id), ["develop-after-w2"]);
  assert.equal($("#develop-after-count").textContent, "1");
  assert.equal(toasts.at(-1), "The waiting plan is cancelled: it won't start");
  assert.equal(document.activeElement, $("#develop-after-w2-cancel"));
}

function tasksCard(id) {
  const card = new Element("li");
  card.id = id;
  card.setAttribute("tabindex", "-1");
  document.body.append(card);
  return card;
}

async function keptCases() {
  // An approved run_plan_after card has Show in Tasks (#2332), by the change's result: while its
  // plan waits, it goes to the plan under Waiting to start; once the plan started, to the plan the
  // session heard it started as; for one whose issue had closed already, to the plan it ran. A
  // plan that no longer waits and didn't start, two kept for the same issue (the event doesn't say
  // which), or a rejected request, have none.
  const after = { kind: "issue", repo: "acme/api", number: 5 };
  const keep = (id, at, result, state = "approved") => {
    const approval = {
      id, tool: "run_plan_after", state, summary: "run a plan of 1 step once issue #5 closes as completed",
      arguments: { plan: "work @api Add X\n", issue: 5 }, decided_ms: at + 5, outcome: "I approved your request.",
    };
    const made = { name: "run_plan_after", arguments: approval.arguments, result: JSON.stringify(result, null, 2) };
    return [lead("Keeping it.", at, { approval }), owner("I approved your request.", at + 5, { answers: id, tools: [made] })];
  };
  const show = () => button(cards().at(-1), "Show in Tasks");
  routes = { "GET /api/develop/waiting": () => ({ body: { waiting: [{
    id: "w7", session: "k1", session_title: "Kept", folder: "api", summary: "run a plan of 1 step", plan: "work @api Add X\n",
    after, waits_for: "issue acme/api#5 closes as completed", created_ms: 605, problem: null,
  }] } }) };
  await vm.runInContext("loadDevelopAfter()", sandbox);
  const kept = keep("k1", 600, { waiting: "w7", after });
  D.developShow(view({ id: "k1", messages: kept }));
  assert.equal(cards().at(-1).querySelector("h3").textContent, "Approved: Run a plan after an issue or pull request");
  assert.equal(show().parentNode.textContent, "You approved it · T605 · Show in Tasks");
  assert.equal(show().getAttribute("aria-describedby"), "develop-approval-k1-h");
  await fire(show(), "click");
  assert.equal(document.activeElement, $("#develop-after-w7"));

  // It started: Tasks no longer lists it, and the card has no way to it until the session hears
  // the plan it started as.
  routes = { "GET /api/develop/waiting": () => ({ body: { waiting: [] } }) };
  D.onDevelopEvent({ type: "develop", waiting: true });
  await tick();
  assert.equal(show(), undefined);
  const started = { role: "event", at_ms: 700, text: "", events: [{
    kind: "plan_started", text: "The plan you kept with run_plan_after started as plan 41 (run r41): issue acme/api#5 closed as completed.", at_ms: 690,
  }] };
  D.developShow(view({ id: "k1", messages: [...kept, started], made: [{ kind: "plan", plan: 41 }] }));
  assert.ok(!$("#develop-made").hidden);
  assert.match($("#develop-made-list").textContent, /^Plan 41/, "the plan run_plan_after started");
  const plan41 = tasksCard("plan-41");
  await fire(show(), "click");
  assert.equal(document.activeElement, plan41);
  const other = { waiting: "w8", after: { ...after, repo: "ACME/api" } };
  D.developShow(view({ id: "k1", messages: [...kept, ...keep("k2", 620, other), started] }));
  assert.deepEqual(cards().map((c) => button(c, "Show in Tasks")), [undefined, undefined], "which plan started isn't said");
  const own = lead("Kept another.", 620, { tools: [
    { name: "run_plan_after", result: JSON.stringify({ done: "kept", result: other }) },
  ] });
  D.developShow(view({ id: "k1", messages: [...kept, own, started] }));
  assert.equal(show(), undefined, "a plan the lead kept on its own can have the same trigger");
  // A long about: line cuts the result inside `done`, before its trigger; the arguments still have it.
  const cutAt = (text) => `${text.slice(0, 4000)}\n[... cut: ${text.length - 4000} more characters]`;
  const long = "x".repeat(5000);
  const cutWait = (args, result = cutAt(JSON.stringify({ done: `will run a plan (${long})`, result: other }, null, 2))) =>
    lead("Kept another.", 620, { tools: [{ name: "run_plan_after", arguments: args, result }] });
  for (const args of [{ issue: "#5" }, { issue: 5, repo: "ACME/api" }]) {
    D.developShow(view({ id: "k1", messages: [...kept, cutWait(args), started] }));
    assert.equal(show(), undefined, "a cut result can be another wait for the same issue");
  }
  const ranAtOnce = cutAt(JSON.stringify({ done: "ran plan 43", result: { plan: 43, run: "r43", steps: [long] } }));
  const asked = cutAt(`The owner is asked to approve this: run a plan (${long})`);
  for (const ruledIn of [cutWait({ issue: 6 }), cutWait({ pull_request: 5 }), cutWait({ issue: 5, repo: "acme/lib" }),
    cutWait({ issue: 5 }, ranAtOnce), cutWait({ issue: 5 }, asked)]) {
    D.developShow(view({ id: "k1", messages: [...kept, ruledIn, started] }));
    await fire(show(), "click");
    assert.equal(document.activeElement, plan41, "a cut result that isn't another wait for the issue rules nothing out");
  }
  // A call the model stopped waiting for can have kept its plan; one refused, or that failed late, didn't.
  const timedOut = "run_plan_after timed out after 60 s: the model stopped waiting for its answer";
  const late = `${timedOut}. It answered 61 s after it was called, which the model didn't read:\n`;
  const failedCall = (result, args = { issue: 5 }) =>
    lead("It failed.", 620, { tools: [{ name: "run_plan_after", arguments: args, result, error: true }] });
  for (const result of [timedOut, `${late}{"done": "will run a plan"}`,
    "run_plan_after hadn't answered when the turn ended, 9 s after it was called"]) {
    D.developShow(view({ id: "k1", messages: [...kept, failedCall(result), started] }));
    assert.equal(show(), undefined, "a call with an unknown outcome can be another wait for the same issue");
  }
  for (const ruledIn of [failedCall("the plan has errors"), failedCall(timedOut, { issue: 6 }), failedCall(`${late}${asked}`),
    failedCall(`${timedOut}. It failed 61 s after it was called: the plan has errors`)]) {
    D.developShow(view({ id: "k1", messages: [...kept, ruledIn, started] }));
    await fire(show(), "click");
    assert.equal(document.activeElement, plan41, "a call that kept nothing for the issue rules nothing out");
  }
  D.developShow(view({ id: "k1", messages: [...kept, keep("missing", 620, other)[0], started] }));
  assert.equal(button(cards()[0], "Show in Tasks"), undefined, "another approval could have lost its answer at the message limit");
  D.developShow(view({ id: "k1", messages: [...kept, started, { ...started, at_ms: 710 }] }));
  assert.equal(show(), undefined, "a single wait with multiple start events is ambiguous");

  // Its issue had closed already: it ran at once, as plan 42.
  D.developShow(view({ id: "k3", messages: keep("k3", 800, { plan: 42, run: "r42", steps: {} }) }));
  const plan42 = tasksCard("plan-42");
  await fire(show(), "click");
  assert.equal(document.activeElement, plan42);
  const [request, answer] = keep("k3", 800, { plan: 42 });
  D.developShow(view({ id: "k3", messages: [{ ...request, approval: { ...request.approval, tasks: null } }, answer] }));
  assert.equal(show(), undefined, "even on a whole read, null rules out the legacy answer lookup");
  D.developShow(view({ id: "k4", messages: keep("k4", 900, { waiting: "w9", after }, "rejected") }));
  assert.equal(cards().at(-1).querySelector("h3").textContent, "Rejected: Run a plan after an issue or pull request");
  assert.equal(show(), undefined);
}

async function pagedKeptCases() {
  // #4024: the same request as a full message and as pages.rs summarizes it. The
  // answer and event keep only counts on a page; neither is needed to follow a link.
  const path = "/api/develop/sessions/kept";
  const newest = `${path}?limit=20`;
  const detail = (at) => `${path}/messages/${at}`;
  const waiting = "/api/develop/waiting";
  const plan = "work @api Add X\n";
  const ask = (at, id, tasks, kind = "issue", state = "approved") => lead("Keeping it for #5.", 600 + at, {
    tools: [{ name: "run_plan_after", arguments: { plan, [kind]: 5 }, result: "The owner is asked to approve this." }],
    at, approval: { id, tool: "run_plan_after", summary: "keep a plan", state, decided_ms: 601 + at,
      arguments: { plan, [kind]: 5, repo: "acme/api" }, ...(state === "approved" ? { tasks } : {}) },
  });
  const answer = (at, answers, result) => owner("I approved your request.", 600 + at, {
    at, answers, tools: [{ name: "run_plan_after", arguments: { plan }, result: JSON.stringify(result), error: false }],
  });
  const start = (at, item) => {
    const text = `The plan you kept with run_plan_after started as plan 51 (run r51): ${item}.`;
    return { at, role: "event", at_ms: 600 + at, text: `- ${text}`, events: [{ kind: "plan_started", text, at_ms: 600 + at }] };
  };
  const summary = ({ approval, tools, events, ...row }) => {
    if (approval) {
      const { arguments: args, ...kept } = approval;
      row.approval = { ...kept, arguments_left_out: true };
    }
    if (tools) Object.assign(row, { tool_calls: tools.length, failed_tool_calls: 0 });
    if (events) row.event_count = events.length;
    return row;
  };
  let messages = [
    ask(0, "first", { waiting: "w7" }),
    answer(1, "first", { waiting: "w7", after: { kind: "issue", repo: "acme/api", number: 5 } }),
    ...Array.from({ length: 19 }, (_, i) => lead("Working.", 602 + i, { at: 2 + i })),
  ];
  let made = [{ kind: "plan", plan: 99 }];
  const page = (limit, end = messages.length) => {
    const first = Math.max(0, end - limit);
    const next = first ? Buffer.from(String(first)).toString("base64url") : null;
    const earlier_tasks = end === messages.length && first ? Object.fromEntries(messages.slice(0, first)
      .filter((m) => m.approval?.tasks !== undefined).map((m) => [m.approval.id, m.approval.tasks])) : undefined;
    return view({ id: "kept", limit, next, total: messages.length, made, earlier_tasks,
      messages: messages.slice(first, end).reverse().map(summary) });
  };
  const earlier = (at) => `${newest}&cursor=${Buffer.from(String(at)).toString("base64url")}`;
  const entry = (id) => ({ id, session: "kept", session_title: "Kept", folder: "api", plan,
    summary: "keep a plan", waits_for: "issue acme/api#5 closes as completed", created_ms: 601 });
  let listed = [entry("w70"), entry("w7")];
  routes = {
    [`GET ${waiting}`]: () => ({ body: { waiting: listed } }),
    "GET /api/develop/sessions": () => ({ body: { sessions: [{ id: "kept", title: "Kept", folder: "api" }], limits: {} } }),
    "GET /api/develop/settings": () => ({ body: settings }),
    [`GET ${newest}`]: () => ({ body: page(20) }),
    [`GET ${earlier(1)}`]: () => ({ body: page(20, 1) }),
    [`GET ${earlier(2)}`]: () => ({ body: page(20, 2) }),
    [`GET ${path}?limit=21`]: () => ({ body: page(21) }),
    [`GET ${detail(0)}`]: () => ({ body: messages[0] }),
  };
  let from = requests.length;
  const reads = (...paths) => {
    assert.deepEqual(requests.slice(from).map((r) => `${r.method} ${r.path}`), paths.map((p) => `GET ${p}`));
    from = requests.length;
  };
  const live = async (change) => {
    D.onDevelopEvent({ type: "develop", ...change });
    await tick();
  };
  const toggle = (at) => fire($(`#develop-message-${at}`), "click");
  const link = (at = 0) => {
    assert.equal($(`#develop-message-${at}`).getAttribute("aria-expanded"), "true");
    const card = $(`#develop-message-${at}`).parentNode.querySelector(".develop-approval");
    assert.equal(card.querySelector(".develop-plan").textContent, plan);
    return button(card, "Show in Tasks");
  };
  const follow = async (target, at = 0) => {
    const show = link(at);
    show.focus();
    await fire(show, "click");
    assert.equal(document.activeElement, target);
  };
  const openFirst = async () => {
    await D.developOpen("kept");
    assert.ok(!$("#develop-message-0"));
    await fire(button(feed, "Show earlier"), "click");
    assert.equal(cards().length, 0);
    await toggle(0);
  };
  await live({ waiting: true });
  await openFirst();
  await follow($("#develop-after-w7"));
  reads(waiting, newest, earlier(1), detail(0));

  // Tasks updates first. The start then pushes the expanded request past the
  // refresh's limit, so only its ID and target come back alongside the new page.
  listed = [entry("w70")];
  await live({ waiting: true });
  assert.equal(link(), undefined);
  const plan51 = tasksCard("plan-51");
  messages[0] = ask(0, "first", { plan: 51 });
  messages.push(start(21, "issue acme/api#5 closed as completed"));
  made = [{ kind: "plan", plan: 51 }, ...made];
  await live({ session: "kept" });
  await follow(plan51);
  await toggle(0);
  await toggle(0);
  await follow(plan51);
  reads(waiting, "/api/develop/sessions", "/api/develop/settings", `${path}?limit=21`);
  D.developShow(view({ id: "elsewhere" }));
  await openFirst();
  await follow(plan51);
  reads(newest, earlier(2), detail(0));

  // A start can push the request off the first 20 while Show message is still
  // loading. Then the agent learns that #5 is a pull request and updates its cost.
  D.developShow(view({ id: "elsewhere" }));
  const pull = ask(0, "pull", { waiting: "w7" }, "pull_request");
  messages = [pull, answer(1, "pull", { waiting: "w7", after: { kind: "pull_request", repo: "acme/api", number: 5 } }),
    ...messages.slice(2, 20)];
  made = [];
  await D.developOpen("kept");
  routes[`GET ${detail(0)}`] = () => ({ body: pull });
  let finish;
  gate = new Promise((resolve) => { finish = resolve; });
  const expanding = toggle(0);
  await tick();
  messages[0] = ask(0, "pull", { plan: 51 }, "pull_request");
  messages.push(start(20, "pull request acme/api#5 merged"));
  made = [{ kind: "plan", plan: 51 }];
  gate = Promise.resolve();
  await live({ session: "kept" });
  finish();
  await expanding;
  await follow(plan51);
  messages[0] = { ...messages[0], pull_requests: [5], cost: { premium: { multiplier: 1 } } };
  await live({ session: "kept" });
  await follow(plan51);
  reads(newest, detail(0), "/api/develop/sessions", "/api/develop/settings", newest,
    "/api/develop/sessions", "/api/develop/settings", `${path}?limit=21`);
  routes[`GET ${detail(0)}`] = () => ({ body: messages[0] });

  // A whole page of messages can arrive between two reads (another tab was chosen).
  // Only an open request reads the messages between, to join the page it is on.
  const working = (first, end) => Array.from({ length: end - first },
    (_, i) => lead("Working.", 600 + first + i, { at: first + i }));
  const between = `${path}?limit=5&cursor=${Buffer.from("25").toString("base64url")}`;
  routes[`GET ${between}`] = () => ({ body: page(5, 25) });
  routes[`GET ${detail(1)}`] = () => ({ body: messages[1] });
  const shownAts = () => vm.runInContext("developState.open.messages.map((m) => m.at).join()", sandbox);
  const range = (first, end) => Array.from({ length: end - first }, (_, i) => first + i).join();
  const away = async (expand, change = () => {}) => {
    D.developShow(view({ id: "elsewhere" }));
    messages = [...working(0, 1), ask(1, "away", { waiting: "w7" }), answer(2, "away", { waiting: "w7" }), ...working(3, 21)];
    await D.developOpen("kept");
    if (expand) await toggle(1);
    messages[1] = ask(1, "away", { plan: 51 });
    messages.push(start(21, "issue acme/api#5 closed as completed"), ...working(22, 45));
    change();
    await live({ session: "kept" });
  };
  await away(true);
  await follow(plan51, 1);
  assert.equal(shownAts(), range(1, 45));
  reads(newest, detail(1), "/api/develop/sessions", "/api/develop/settings", newest, between);
  await fire(button(feed, "Show earlier"), "click");
  assert.equal(shownAts(), range(0, 45), "the earlier page's cursor is still the held one");
  assert.equal(button(feed, "Show earlier"), undefined);
  await follow(plan51, 1);
  reads(earlier(1));
  await away(false);
  assert.equal(shownAts(), range(25, 45));
  reads(newest, "/api/develop/sessions", "/api/develop/settings", newest);
  await away(true, () => { messages[20] = { ...messages[20], at_ms: 1 }; });
  assert.equal(shownAts(), range(20, 45), "another conversation's messages don't join the held ones");
  assert.ok(!$("#develop-message-1"));
  reads(newest, detail(1), "/api/develop/sessions", "/api/develop/settings", newest, between);

  // The session updates first on cancellation. Its null must win over both
  // the still-listed wait and the full message cached before the refresh.
  D.developShow(view({ id: "elsewhere" }));
  listed = [entry("w7")];
  messages = [ask(0, "cancel", { waiting: "w7" }), answer(1, "cancel", { waiting: "w7" }),
    ask(2, "immediate", { plan: 52 }), answer(3, "immediate", { plan: 52 }),
    ask(4, "no", null, "issue", "rejected"), owner("Rejected.", 605, { at: 5, answers: "no" })];
  made = [{ kind: "plan", plan: 52 }, { kind: "plan", plan: 99 }];
  routes[`GET ${detail(2)}`] = () => ({ body: messages[2] });
  routes[`GET ${detail(4)}`] = () => ({ body: messages[4] });
  await D.developOpen("kept");
  await toggle(0);
  assert.equal(link(), undefined);
  await live({ waiting: true });
  await follow($("#develop-after-w7"));
  await toggle(2);
  await follow(tasksCard("plan-52"), 2);
  await toggle(4);
  assert.equal(link(4), undefined);
  reads(newest, detail(0), waiting, detail(2), detail(4));
  messages[0] = ask(0, "cancel", null);
  await live({ session: "kept" });
  assert.equal(link(), undefined);
  await toggle(0);
  await toggle(0);
  assert.equal(link(), undefined);
  listed = [];
  await live({ waiting: true });
  assert.equal(link(), undefined);
  reads("/api/develop/sessions", "/api/develop/settings", newest, waiting);

  // A different request at the same index, time and text cannot inherit the
  // open details, nor can a stale detail response be paired with its target.
  const old = messages[0];
  messages[0] = ask(0, "replacement", { plan: 52 });
  await D.developOpen("kept");
  assert.equal($("#develop-message-0").getAttribute("aria-expanded"), "false");
  routes[`GET ${detail(0)}`] = () => ({ body: old });
  await toggle(0);
  assert.match($("#develop-error").textContent, /conversation changed/);
  assert.equal($("#develop-message-0").getAttribute("aria-expanded"), "false");
  reads(newest, detail(0));

  // The retry is still reading the old destination when a fresh summary arrives.
  // Keep its plan text, but not its stale link, even on closing and reopening.
  const before = messages[0];
  routes[`GET ${detail(0)}`] = () => ({ body: before });
  let release;
  gate = new Promise((resolve) => { release = resolve; });
  const opening = toggle(0);
  await tick();
  messages[0] = ask(0, "replacement", null);
  gate = Promise.resolve();
  await D.developOpen("kept");
  release();
  await opening;
  assert.equal(link(), undefined);
  await toggle(0);
  await toggle(0);
  assert.equal(link(), undefined);
  reads(detail(0), newest);

  // Even showing one successful answer and the matching event can't disambiguate
  // two waits. A page from an older server without targets can't do so either.
  for (const kind of ["issue", "pull_request"]) {
    const after = { kind, repo: "acme/api", number: 5 };
    listed = [entry("w2")];
    await live({ waiting: true });
    messages = [ask(0, `${kind}1`, null, kind), answer(1, `${kind}1`, { waiting: "w1", after }),
      ask(2, `${kind}2`, { waiting: "w2" }, kind), answer(3, `${kind}2`, { waiting: "w2", after }),
      start(4, kind === "issue" ? "issue acme/api#5 closed as completed" : "pull request acme/api#5 merged")];
    made = [{ kind: "plan", plan: 51 }];
    for (const at of [0, 1, 2, 4]) routes[`GET ${detail(at)}`] = () => ({ body: messages[at] });
    await D.developOpen("kept");
    for (const at of [0, 2, 1]) await toggle(at);
    assert.equal(link(), undefined);
    await follow($("#develop-after-w2"), 2);
    listed = [];
    await live({ waiting: true });
    messages[2] = ask(2, `${kind}2`, null, kind);
    await D.developOpen("kept");
    assert.deepEqual([link(), link(2)], [undefined, undefined]);
    await toggle(4);
    assert.deepEqual([link(), link(2)], [undefined, undefined]);
    for (const at of [0, 2]) delete messages[at].approval.tasks;
    await D.developOpen("kept");
    assert.deepEqual([link(), link(2)], [undefined, undefined]);
    reads(waiting, newest, detail(0), detail(2), detail(1), waiting, newest, detail(4), newest);
  }
}

async function mentionCases() {
  // A #N the agent says is a pull request of the repository the page links #N to (the tracker's)
  // is named and linked as one (#2332), in the owner's messages and the lead's; the others stay
  // issues. Until GitHub answers, each is an issue, and once it does the messages are drawn
  // again. Pull requests of another repository name nothing. Drawn by ui/markdown.js, as the
  // page draws messages.
  const fake = sandbox.markdownShown.chat;
  sandbox.markdownShown.chat = (text, refs) => sandbox.renderMarkdown(text, { ...refs, breaks: true });
  const links = () => feed.querySelectorAll(".develop-msg").map((msg) => msg.querySelectorAll("a.md-issue")
    .map((a) => `${a.textContent} ${a.getAttribute("href")} ${a.getAttribute("aria-label")}`));
  const issue = (n) => `#${n} https://github.com/acme/api/issues/${n} Issue #${n} of acme/api on GitHub (opens a new tab)`;
  const pull = (n) => `#${n} https://github.com/acme/api/pull/${n} Pull request #${n} of acme/api on GitHub (opens a new tab)`;
  const said = [owner("Did #2325 merge? It fixes #12.", 100), lead("#2325 merged; #12 stays open.", 200)];
  D.developShow(view({ id: "m1", messages: said, mentions_repo: "ACME/api" }));
  assert.deepEqual(links(), [[issue(2325), issue(12)], [issue(2325), issue(12)]]);
  const named = said.map((m) => ({ ...m, pull_requests: [2325] }));
  D.developShow(view({ id: "m1", messages: named, mentions_repo: "ACME/api" }));
  assert.deepEqual(links(), [[pull(2325), issue(12)], [pull(2325), issue(12)]]);
  D.developShow(view({ id: "m1", messages: named, mentions_repo: "acme/web" }));
  assert.deepEqual(links(), [[issue(2325), issue(12)], [issue(2325), issue(12)]], "numbers of another repository");
  // In a project's session a #N is the project's, linked to its repository on its own host, the
  // tracker's or not; when nothing says whose it is, none is linked (#4430).
  const project = (mentions_repo) => D.developShow(view({ id: "m1", messages: named, project: "shop", mentions_repo }));
  project("corp.ghe.com/acme/api");
  const there = [pull(2325), issue(12)].map((link) => link.replace("https://github.com/", "https://corp.ghe.com/"));
  assert.deepEqual(links(), [there, there], "the project's repository, on its host");
  for (const none of [null, "acme/web", "corp.ghe.com/acme/api/x"]) {
    project(none);
    assert.deepEqual(links(), [[], []], `numbers of ${none}`);
  }
  project("acme/api");
  assert.deepEqual(links(), [[pull(2325), issue(12)], [pull(2325), issue(12)]]);
  sandbox.markdownShown.chat = fake;
}

async function pagedMadeCases() {
  const path = "/api/develop/sessions/paged";
  const latest = owner("Ran plan 3569.", 300, { at: 20, tool_calls: 1 });
  const messages = [latest, ...Array.from({ length: 19 }, (_, i) => lead("Working", 200 - i, { at: 19 - i }))];
  const made = [{ kind: "issue", repo: "mcbelton/proofkin", number: 3603 }, { kind: "plan", plan: 3569 }];
  const session = { id: "paged", limit: 20, total: 21, made, follow: { plans: 1, issues: 1 } };
  const tracker = "/api/tracker/issues/3603?repo=mcbelton%2Fproofkin";
  // On a GitHub Enterprise Server, whose address only the tracker's answer, held here, gives.
  const url = "https://github.acme.test/mcbelton/proofkin/issues/3603";
  let answer;
  routes = {
    [`GET ${path}?limit=20`]: () => {
      gate = new Promise((resolve) => { answer = resolve; });
      return { body: view({ ...session, next: "older", messages }) };
    },
    [`GET ${path}?limit=20&cursor=older`]: () => ({ body: view({ ...session, next: null,
      messages: [owner("Filed #3603.", 100, { at: 0, tool_calls: 1 })] }) }),
    [`GET ${path}/messages/20`]: () => ({ body: { ...latest, tools: [
      { name: "run_plan", arguments: {}, result: JSON.stringify({ plan: 3569 }) },
    ] } }),
    [`GET ${tracker}`]: () => ({ body: { issue: { number: 3603, title: "Restart safely", open: true, url } } }),
  };
  sandbox.state.tasks = ["running", "waiting", "done", "done", "done", "done"]
    .map((status, id) => ({ id, plan: 3569, status }));
  // A step waiting for its peer to upgrade counts as waiting, not paused.
  sandbox.state.tasks[1].progress = { phase: "peer_paused", waiting: "upgrade" };
  const chips = $("#develop-made-list");
  const checkMade = (link = url) => {
    assert.ok(!$("#develop-made").hidden);
    assert.equal(chips.children.length, 2);
    const [issue, plan] = chips.children;
    assert.equal(issue.children[0].textContent, "#3603");
    assert.equal(issue.querySelector("a")?.getAttribute("href") ?? null, link);
    assert.ok(button(plan, "Plan 3569"));
    assert.equal(plan.querySelector(".status").textContent, "Running");
    assert.equal(plan.children.at(-1).textContent, "1 running · 1 waiting · 4 done");
  };
  const from = requests.length;
  await D.developOpen("paged");
  checkMade(null);
  assert.equal($("#develop-follow-now").textContent, "Following 1 plan and 1 issue.");
  answer();
  await tick();
  checkMade();
  assert.deepEqual(requests.slice(from).map((r) => r.path), [`${path}?limit=20`, tracker]);
  assert.equal(chips.querySelector(".badge").textContent, "open");
  assert.equal(chips.querySelector(".develop-chip-title").textContent, "Restart safely");
  assert.equal(chips.querySelector("a").getAttribute("aria-label"), "Issue #3603, Restart safely, on GitHub (opens a new tab)");
  await fire(button(feed, "Show earlier"), "click");
  assert.ok($("#develop-message-0"));
  checkMade();
  await fire($("#develop-message-20"), "click");
  assert.equal($("#develop-message-20").getAttribute("aria-expanded"), "true");
  checkMade();

  // Only an older agent that omits made uses the cached full message.
  const page = view({ id: "paged", limit: 20, messages: [latest] });
  D.developShow({ ...page, made: [] });
  assert.ok($("#develop-made").hidden);
  assert.equal(chips.children.length, 0);
  D.developShow(page);
  assert.equal(chips.children.length, 1);
  assert.ok(button(chips, "Plan 3569"));
  sandbox.state.tasks = [];
}

async function pageCases() {
  const path = "/api/develop/sessions/s1";
  const latest = owner("Preview", 300, { at: 2, cut: true, attachment_count: 1 });
  routes = {
    [`GET ${path}?limit=20`]: () => ({ body: view({ limit: 20, total: 3, next: "a+b",
      messages: [latest, lead("Second", 200, { at: 1 })] }) }),
    [`GET ${path}?limit=20&cursor=a%2Bb`]: () => ({ body: view({ limit: 20, total: 3, next: null,
      messages: [owner("First", 100, { at: 0 })] }) }),
    [`GET ${path}/messages/2`]: () => ({ body: owner("Preview in full", 300, { at: 2, attachments: [{ name: "notes.md" }] }) }),
  };
  sandbox.attachmentShownList = (files) => sandbox.el("div", { text: files[0].name });
  const from = requests.length;
  await D.developOpen("s1");
  const texts = () => feed.querySelectorAll(".md").map((n) => n.textContent);
  assert.deepEqual(texts(), ["Preview…", "Second"]);
  assert.doesNotMatch(feed.textContent, /notes\.md/);
  await fire(button(feed, "Show earlier"), "click");
  assert.deepEqual(texts(), ["Preview…", "Second", "First"]);
  assert.equal(button(feed, "Show earlier"), undefined);
  // One changed message is drawn again alone (#3184): the others keep their nodes, and the
  // focus, on the changed one's Show message, moves to its new button.
  const rows = () => feed.querySelectorAll(".develop-msg");
  const drawn = rows();
  const toggle = $("#develop-message-2");
  toggle.focus();
  D.developState.open.messages[2] = { ...latest, text: "Preview, edited" };
  D.renderDevelopFeed();
  assert.deepEqual(texts(), ["Preview, edited…", "Second", "First"]);
  assert.deepEqual(rows().map((row, i) => row === drawn[i]), [false, true, true]);
  assert.notEqual($("#develop-message-2"), toggle);
  assert.equal(sandbox.document.activeElement, $("#develop-message-2"));
  D.developState.open.messages[2] = latest;
  D.renderDevelopFeed();
  const open = () => fire($("#develop-message-2"), "click");
  await Promise.all([open(), open()]);
  assert.match(feed.textContent, /notes\.md/);
  await open();
  assert.doesNotMatch(feed.textContent, /notes\.md/);
  await open();
  assert.equal(texts()[0], "Preview in full");
  assert.deepEqual(requests.slice(from).map((r) => r.path), [
    `${path}?limit=20`, `${path}?limit=20&cursor=a%2Bb`, `${path}/messages/2`,
  ]);

  // A change's answer (a cancel's, say) has the whole conversation: the feed keeps its page
  // and the message shown whole, then reads the page again.
  routes[`GET ${path}?limit=20`] = () => ({ body: view({ limit: 20, total: 4, next: null, mode: "ask_first",
    messages: [owner("Stop", 400, { at: 3 }), latest, lead("Second", 200, { at: 1 }), owner("First", 100, { at: 0 })] }) });
  const changed = requests.length;
  const showing = D.developShow(view({ mode: "ask_first",
    messages: [owner("First", 100), lead("Second", 200), owner("Preview in full", 300), owner("Stop", 400)] }));
  assert.deepEqual(texts(), ["Preview in full", "Second", "First"], "the page shown, not the whole conversation");
  assert.equal(D.developState.open.mode, "ask_first");
  await showing;
  assert.deepEqual(requests.slice(changed).map((r) => r.path), [`${path}?limit=20`]);
  assert.deepEqual(texts(), ["Stop", "Preview in full", "Second", "First"]);
  // Shown whole already, "Stop" offers no Show message; the message shown whole stays so.
  assert.ok(!$("#develop-message-3") && $("#develop-message-2").getAttribute("aria-expanded") === "true");

  // A live update that cannot fit the earlier pages in the server's limit keeps them
  // and their cursor, even when a new message arrives.
  const messages = Array.from({ length: 125 }, (_, at) => lead(`Message ${at}`, at, { at }));
  const page = (start, end) => () => ({ body: view({
    limit: end - start, total: end, next: String(start), messages: messages.slice(start, end).reverse(),
  }) });
  routes[`GET ${path}?limit=20`] = page(104, 124);
  for (let end = 104; end > 4; end -= 20) routes[`GET ${path}?limit=20&cursor=${end}`] = page(end - 20, end);
  routes[`GET ${path}?limit=100`] = page(25, 125);
  await D.developOpen("s1");
  for (let i = 0; i < 5; i++) await fire(button(feed, "Show earlier"), "click");
  await D.developOpen("s1");
  assert.equal(texts().length, 121);
  assert.equal(texts()[0], "Message 124");
  assert.equal(texts().at(-1), "Message 4");
  assert.equal(D.developState.open.next, "4");
}

function wiringCases() {
  // app.js shows the pane with the tab, sends through it, and hands it live updates and the
  // plan editor's Run while it edits a lead's plan.
  assert.match(take("updateComposer"), /const developWhy = developComposer\(developing\);/);
  assert.match(take("updateComposer"), /Boolean\(developWhy\)/);
  assert.match(take("submitComposer"), /else if \(developing\) \{\s*await developSend\(text, images, attachments\);/);
  assert.match(app, /msg\.type === "develop" && typeof onDevelopEvent === "function"\) onDevelopEvent\(msg\)/);
  assert.match(take("loadState"), /loadDevelop\(\$\("#develop-view"\)\?\.hidden === true\)/,
    "the page's load reads only the sessions' list while the Lead tab isn't chosen");
  assert.match(take("loadState"), /loadDevelopAfter\(\)/, "Tasks shows the kept plans from the start");
  assert.match(app, /\$\("#plan-editor-run"\)\.addEventListener\("click", runPlanEditor\)/);
  assert.match(take("runPlanEditor"), /if \(developState\.editing\) return developRunEdited\(\);/);
  assert.match(app, /guardDialog\(\$\(id\)\);\r?\n\s+initDevelop\(\);/, "after app.js's own editor close listener");
  for (const id of ["develop-error", "plan-editor-develop-error"]) {
    assert.match(index, new RegExp(`class="form-error" id="${id}" role="alert"`));
  }
  assert.match(index, /<label for="develop-folder">Folder<\/label>/);
  assert.match(index, /value="ask_first" checked/);
}

async function modeSwitchCases() {
  // The message box's mode switch, which the Develop tab is in, wired as init wires it (#1676):
  // the mode chosen is the one checked and the switch's one tab stop. The box itself carries its
  // mode in data-mode, for its layout, and its form role allows no aria-checked: it gets
  // neither, nor a tab stop; and the factory's Form and JSON, a switch of their own, keep theirs.
  const form = new Element("form");
  form.id = "composer";
  form.dataset.mode = "chat";
  document.body.append(form);
  // Entering or leaving Plan schedules or retires its check, shown here (#3690).
  mount(index, "div", 'id="plan-problems"');
  mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Edit with"');
  const modes = $(".segmented").querySelectorAll('[role="radio"]');
  const factory = $("#factory-edit-mode").querySelectorAll('[role="radio"]');
  const marks = (radios) => radios.map((b) => [b.dataset.mode, b.getAttribute("aria-checked"), b.getAttribute("tabindex")]);
  const theirs = marks(factory);
  Object.assign(sandbox, { renderTaskOptions() {} });
  sandbox.state.mode = "chat";
  sandbox.wireModeSwitch();
  assert.deepEqual(marks(modes).map(([mode, , tab]) => [mode, tab]),
    [["chat", "0"], ["task", "-1"], ["plan", "-1"], ["develop", "-1"]], "Chat is the switch's tab stop");
  await fire(modes[2], "click");
  assert.equal(sandbox.state.mode, "plan");
  assert.deepEqual(marks(modes),
    [["chat", "false", "-1"], ["task", "false", "-1"], ["plan", "true", "0"], ["develop", "false", "-1"]]);
  assert.deepEqual([form.getAttribute("aria-checked"), form.getAttribute("tabindex")], [null, null], "the box is no radio");
  assert.deepEqual(marks(factory), theirs, "the factory's Form and JSON keep theirs");
  assert.equal(document.activeElement, $("#composer-input"), "a click goes on to the text box");
  // Leaving Plan retires its scheduled check, so its request can't land in a later case.
  sandbox.setComposerMode("chat");
}

async function peerCases() {
  // Runs on, after Provider as in Run task, lists the peers that run lead turns with the
  // provider chosen: for Copilot, This agent only; for Claude, worker too.
  assert.ok(index.indexOf('for="develop-provider"') < index.indexOf('for="develop-where"'), "Provider, then Runs on");
  const worker = {
    name: "worker", capabilities: ["claude"], availability: {}, models: { claude: { default: "sonnet" } },
    shares: [{ name: "docs", repo: "acme/docs" }, { name: "api", repo: "acme/api" }],
  };
  sandbox.state.peers = [worker];
  const listed = (peers) => ({
    "GET /api/develop/sessions": () => ({ body: { sessions: [], limits: { sessions: 20, messages: 200 }, peers } }),
    "GET /api/develop/settings": () => ({ body: settings }),
  });
  const leadPeer = { name: "worker", providers: ["claude"], folders: [{ name: "docs", repo: "acme/docs" }, { name: "api", repo: "acme/api" }] };
  // About's Where it runs (#1849): short bullets on the folder, where the lead runs and what it
  // reads, for this agent or the peer chosen.
  const whereItRuns = () => $("#develop-lead-hint").querySelectorAll("li").map((li) => li.textContent);
  const here = [
    "A folder this agent shares that is linked to a repository.",
    "The lead reads a fresh checkout of its default branch.",
    "It can't edit files, run commands, merge or release.",
  ];
  routes = listed([leadPeer]);
  await D.loadDevelop();
  assert.ok(!$("#develop-lead").hidden);
  assert.deepEqual(whereItRuns(), here);
  const where = $("#develop-where");
  const provider = $("#develop-provider");
  const choices = (select) => select.querySelectorAll("option").map((o) => [o.value, o.textContent]);
  assert.equal(provider.value, "copilot");
  assert.deepEqual(choices(where), [["local", "This agent"]], "worker doesn't serve Copilot");
  provider.value = "claude";
  await fire(provider, "change");
  assert.deepEqual(choices(where), [["local", "This agent"], ["worker", "worker"]]);
  assert.equal(where.value, "local", "this agent stays the first choice");
  assert.deepEqual(json(renders.at(-1)), json(["develop-", [sandbox.state.me], "claude", true, false]));

  // On worker: Run task's Model and Reasoning for it, and the folders linked to a repository
  // it shares with this agent, the tracker's first.
  where.value = "worker";
  await fire(where, "change");
  assert.equal(provider.value, "claude", "the provider stays");
  assert.deepEqual(json(renders.at(-1)), json(["develop-", [worker], "claude", false, false]));
  assert.deepEqual(choices($("#develop-folder")), [["docs", "docs (acme/docs)"], ["api", "api (acme/api)"]]);
  assert.equal($("#develop-folder").value, "api");
  assert.deepEqual(whereItRuns(), [
    "A folder worker shares with this agent that is linked to a repository.",
    "The lead runs on worker and reads its clone of the folder, read-only, as a task there does.",
    "Its tool calls run on this agent, which asks you first as the session says and keeps the session's budgets.",
  ]);
  assert.equal(D.developComposer(true), "");

  // Its session is created there, and its line says where it runs.
  routes = {
    "POST /api/develop/sessions": () => ({ body: view({ id: "s9", peer: "worker", provider: "claude", messages: [] }) }),
    "POST /api/develop/sessions/s9/messages": () => ({ body: view({ id: "s9", peer: "worker", provider: "claude" }) }),
  };
  requests.length = 0;
  await D.developSend("What does api do?");
  assert.deepEqual(requests[0].body, { peer: "worker", folder: "api", provider: "claude", model: "gpt-5.5", effort: "high", mode: D.developState.newMode });
  assert.equal($("#develop-summary-text").textContent, "Claude · worker · gpt-5.5 · high · api · Act on its own");

  // A new session again: once worker is on standby, it is marked offline and not chosen.
  await D.developOpen(null);
  assert.ok(!$("#develop-lead").hidden);
  worker.availability = { standby: true };
  assert.equal(D.developComposer(true), "");
  assert.deepEqual(choices(where), [["local", "This agent"], ["worker", "worker (offline)"]]);
  assert.equal(where.value, "local");
  assert.deepEqual(whereItRuns(), here);
  worker.availability = {};

  // A change in the page's peers lists again those a lead may run on: one that connects is
  // offered once the agent lists it.
  const helper = { name: "helper", capabilities: ["claude"], shares: [{ name: "api", repo: "acme/api" }] };
  sandbox.state.peers = [worker, helper];
  routes = listed([leadPeer, { name: "helper", providers: ["claude"], folders: [{ name: "api", repo: "acme/api" }] }]);
  requests.length = 0;
  D.developComposer(true);
  for (let i = 0; i < 5; i++) await tick();
  assert.ok(requests.some((r) => r.method === "GET" && r.path === "/api/develop/sessions"), "the peers are listed again");
  assert.deepEqual(choices(where), [["local", "This agent"], ["worker", "worker"], ["helper", "helper"]]);
  requests.length = 0;
  D.developComposer(true);
  await tick();
  assert.equal(requests.length, 0, "nothing changed: no request");

  // With no peer listed, This agent only, with its own choices.
  routes = listed(undefined);
  sandbox.state.peers = undefined;
  D.developState.chosen = false;
  await D.loadDevelop();
  assert.deepEqual(choices(where), [["local", "This agent"]], "no peers listed: this agent only");
  assert.deepEqual(provider.querySelectorAll("option").map((o) => o.value), ["copilot", "claude", "codex"]);
  assert.deepEqual(whereItRuns(), here);
}
(async () => {
  helperCases();
  await newSessionCases();
  await approvalCases();
  await planCases();
  await followCases();
  await cancelTaskAndListCases();
  await peerCases();
  await newToolCases();
  await releaseCases();
  await draftCases();
  await waitingCases();
  await keptCases();
  await pagedKeptCases();
  await mentionCases();
  wiringCases();
  await modeSwitchCases();
  await pagedMadeCases();
  await pageCases();
  console.log("ok: the Develop tab's sessions, conversation, approvals, plan editing, follow-through, what it made, the new tools' cards, the release tools' cards, the plans its lead drafts, the plans waiting to start, Show in Tasks for a kept plan, pull requests named as such and the mode switch it is in");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
