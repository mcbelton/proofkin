// Cases for the chat's kept conversations (#1744, ui/app/20-chats.js), run by tests/ui.rs: the
// list beside the chat, as Develop's sessions are listed beside its conversation, of each Ask an
// agent conversation and each private chat, latest activity first, with its title, who answers
// and when it was last active; opening one shows all of it and goes on from there (after a
// reload too); New conversation starts another; rename in place, pin, archive and restore, the
// archived ones, delete with an undo, search over titles and messages, archived ones too; what a
// follow-up to a peer's agent carries of the conversation (#2061), and Quote in question; and the
// retention on Settings › Data and retention, off by default. The page is ui/index.html's markup
// and app.js's own code on the small fake page of tests/fake-page.cjs, the agent played by a
// fake fetch over a few conversations, and timers the cases run themselves.
const assert = require("node:assert/strict");
// A button busy while its request runs (#2670): aria-disabled, never disabled.
const busyHeld = (b) => Boolean(b) && b.getAttribute("aria-disabled") === "true" && !b.disabled;
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement, take } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");
const css = read("app.css");

// ---------- the agent ----------
// Endpoint ids as agents have them: 64 hex characters.
const ME = "a".repeat(64);
const BUILDER = "1".repeat(64);
const ALICE = "2".repeat(64);
const CAROL = "3".repeat(64);
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);
const ask = (target, name) => ({ kind: "ask", target, name });
const privately = (...members) => ({ kind: "private", members: [ME, ...members].sort() });
const conversation = (id, title, withWhom, messages, more = {}) => ({
  id, title, named_by: "answer", with: withWhom, created_ms: 10, updated_ms: 10, messages, ...more,
});
const lastActivity = (c) => Math.max(c.created_ms, ...c.messages.map((m) => m.at_ms));
const server = {
  atHand: [
    conversation("c1", "Why does the parser fail on tabs?", ask(BUILDER, "builder-one"), [
      { role: "owner", text: "Why does the parser fail on tabs?", at_ms: 100, task: 11,
        images: [{ name: "tabs.png", media_type: "image/png", size: PNG.length, url: "/api/chat/conversations/c1/messages/0/images/0" }] },
      { role: "answer", text: "Tabs are never stripped before the tokens.", at_ms: 200, task: 11, by: BUILDER, model: "gpt-5.5" },
      { role: "owner", text: "And on spaces?", at_ms: 300, task: 12 },
      { role: "answer", text: "Cancelled by you.", at_ms: 500, task: 12, by: BUILDER, ended: "cancelled" },
    ]),
    conversation("c2", "Lunch at noon?", privately(ALICE), [
      { role: "owner", text: "Lunch at noon?", at_ms: 380 },
      { role: "peer", text: "Sure, 12:30?", at_ms: 400, by: ALICE },
    ], { pinned: true }),
    conversation("c3", "What changed in the launch plan?", ask("workiq", "Microsoft 365 Copilot"), [
      { role: "owner", text: "What changed in the launch plan?", at_ms: 250, task: 21 },
      { role: "answer", text: "The launch moved to May.", at_ms: 260, task: 21, by: "workiq", m365: true,
        sources: [{ title: "Launch plan", link: "https://contoso.sharepoint.com/launch" }], withheld: 1 },
      { role: "owner", text: "Who moved it?", at_ms: 270, task: 22 },
    ], { m365: true }),
    conversation("c0", "Old standup notes", ask("local", "this agent"), [
      { role: "owner", text: "Old standup notes", at_ms: 20, task: 1 },
      { role: "answer", text: "Done.", at_ms: 25, task: 1, by: "local" },
    ]),
  ],
  archived: [
    conversation("c4", "Old release notes", ask(BUILDER, "builder-one"), [
      { role: "owner", text: "Draft the release notes", at_ms: 40, task: 5 },
      { role: "answer", text: "Here they are.", at_ms: 50, task: 5, by: BUILDER },
    ], { archived_ms: 60 }),
  ],
  deleted: [],
  answering: new Set(["c3"]),
  settings: { retention_days: null },
  limits: { at_hand: 50, archived: 1000, messages: 200, message_chars: 40000, retention_days: 3650 },
  find(id) {
    return [...this.atHand, ...this.archived].find((c) => c.id === id);
  },
  kept() {
    return { how: "archive", at_hand: this.atHand.length, most_at_hand: 50, archived: this.archived.length, most_archived: 1000, undo_ms: 600000 };
  },
};
const summary = (c) => ({
  id: c.id, title: c.title, named_by: c.named_by, with: c.with, created_ms: c.created_ms,
  last_activity_ms: lastActivity(c), messages: c.messages.length, m365: Boolean(c.m365),
  pinned: Boolean(c.pinned), ...(c.archived_ms ? { archived_ms: c.archived_ms } : {}), answering: server.answering.has(c.id),
});
const full = (c) => ({ ...structuredClone(c), last_activity_ms: lastActivity(c), answering: server.answering.has(c.id) });
const latestFirst = (list) => [...list].sort((a, b) => lastActivity(b) - lastActivity(a)).map(summary);
const requests = [];
let routes = {};
let gate = Promise.resolve();
const served = (request) => {
  const listed = {
    "GET /api/chat/conversations": () => ({
      body: { conversations: latestFirst(server.atHand), kept: server.kept(), settings: server.settings, limits: server.limits },
    }),
    "GET /api/chat/archive": () => ({ body: { conversations: latestFirst(server.archived), kept: server.kept() } }),
    "GET /api/chat/settings": () => ({ body: { settings: server.settings, limits: server.limits, due: 0 } }),
    "GET /api/workiq/agents": () => ({ body: { agents: [] } }),
    "GET /api/chat/conversations/c1/messages/0/images/0": () => ({ bytes: PNG }),
  }[`${request.method} ${request.path}`];
  if (listed) return listed;
  const one = /^\/api\/chat\/conversations\/(\w+)$/.exec(request.path);
  const kept = one && request.method === "GET" ? server.find(one[1]) : null;
  return kept ? () => ({ body: full(kept) }) : null;
};

// ---------- the page ----------
const timers = [];
const toasts = [];
const tasks = [];
const sandbox = {
  document, Node, HTMLElement: Element, console, btoa, crypto: require("node:crypto").webcrypto,
  signIn: Promise.resolve(), authLost: false, token: "token", composerBusy: false, tracker: null,
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  localStorage: { getItem: () => null, setItem() {} },
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    await gate;
    const route = routes[`${request.method} ${p}`] ?? served(request);
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body, bytes } = route(request);
    return {
      ok: status < 400, status, statusText: "", json: async () => body,
      arrayBuffer: async () => new Uint8Array(bytes).buffer,
    };
  },
  state: {
    mode: "chat", tasks,
    me: { id: ME, name: "boss", providers: ["copilot"] },
    trusted: [{ id: BUILDER, name: "builder-one" }, { id: ALICE, name: "alice" }, { id: CAROL, name: "carol" }],
    peers: [
      { id: BUILDER, name: "builder-one", capabilities: ["copilot"], chat_context: true, shares: [{ name: "data" }] },
      { id: ALICE, name: "alice", capabilities: [], private_chat: true },
      { id: CAROL, name: "carol", capabilities: [], private_chat: true },
    ],
  },
  workiq: { signed_in: true, holder: "boss", line: "ada@contoso.com", cli: false, hint: "proofkin auth login workiq --profile boss" },
  // Timers run when a case says: a search once typing pauses, an Undo that expires.
  setTimeout: (fn, ms) => {
    const timer = { fn, ms, cleared: false };
    timers.push(timer);
    return timer;
  },
  clearTimeout: (timer) => {
    if (timer) timer.cleared = true;
  },
};
loadApp(sandbox, statement("const chat ="), statement("const PRIVATE_CHAT ="), statement("const chatOptionSignatures ="),
  statement("const chatList ="), statement("const CHAT_BUSY ="), statement("const CHAT_UNDO_MS ="), statement("const ICONS ="),
  statement("const undoOffers ="), statement("const andList ="), statement("const CHAT_MEMORY_KEY ="));
for (const file of ["chat-audience.js", "m365.js", "models.js", "markdown.js", "md-preview.js"]) {
  vm.runInContext(read(file), sandbox, { filename: file });
}
const $$ = (selector) => document.querySelectorAll(selector);
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  async loadWorkiq() {}, chatRefs: () => ({}),
  avatar: () => sandbox.el("span", { class: "avatar" }),
  // As the page does with a task from the live stream.
  upsertTask: (task) => {
    const i = tasks.findIndex((t) => t.id === task.id);
    if (i < 0) tasks.push(task);
    else tasks[i] = task;
    sandbox.syncAskTurn(task);
  },
  // The message box as app.js's updateComposer leaves it in Chat (checked against its source
  // below): the list beside the chat, and the feed of the conversation chosen.
  updateComposer() {
    const P = sandbox;
    const chatting = P.state.mode === "chat";
    const asking = chatting && P.chat.active === "ask";
    $("#chat-options").hidden = !chatting;
    $("#chat-list").hidden = !chatting;
    $("#chat-view").hidden = P.state.mode === "develop";
    $("#chat-ask").hidden = !asking;
    if (!asking) {
      P.showChatContext();
      $("#ask-feed").hidden = true;
    }
    const showPrivate = chatting && !asking && P.chat.active !== "all";
    const showing = !$("#private-feed").hidden;
    $("#private-feed").hidden = !showPrivate;
    $("#feed").hidden = showPrivate || !$("#ask-feed").hidden;
    if (showPrivate && !showing) P.renderPrivateFeed(true);
    if (chatting) {
      P.renderChatPicker();
      P.renderChatRecipients();
      P.updateChatAudience();
    }
  },
});
const P = vm.runInContext("({ chat, chatList })", sandbox);
sandbox.chat = P.chat;

mount(index, "main", 'class="main" id="main"');
mount(index, "section", 'class="card setting" aria-labelledby="setting-chat-retention-h"');
mount(index, "section", 'class="card setting" aria-labelledby="setting-chat-context-h"');
mount(index, "dialog", 'id="confirm-dialog"');
sandbox.initChatList();
// app.js's own wiring of the conversation picker and the responder (checked against init below).
$("#chat-conversation").addEventListener("change", (change) => sandbox.chooseChat(change.target.value));
$("#chat-responder").addEventListener("change", () => sandbox.updateChatAudience());
$("#chat-input").addEventListener("input", (edit) => sandbox.updateChatQuestion(true, edit.inputType));
sandbox.updateComposer();

const tick = async () => {
  for (let i = 0; i < 6; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
/** Runs the timers due now, as the browser would once their time comes. */
async function runTimers() {
  for (const timer of timers.splice(0)) if (!timer.cleared) await timer.fn();
  await tick();
}
const row = (id) => document.querySelector(`[data-conversation="${id}"]`);
const titles = (list = "#chat-conversations") => $(list).querySelectorAll(".chat-item-title").map((t) => t.textContent);
const meta = (id) => row(id).querySelector(".chat-item-meta").textContent;
const action = (id, text) => row(id).querySelectorAll(".chat-item-actions button").find((b) => b.textContent === text);
const actions = (id) => row(id).querySelectorAll(".chat-item-actions button").map((b) => b.textContent);
const badges = (id) => row(id).querySelectorAll(".badge").map((b) => b.textContent);
const focusKey = () => document.activeElement.getAttribute("data-focus");
const askFeed = () => $("#ask-feed").textContent;
const audience = () => $("#chat-audience").textContent;
const asked = () => requests.filter((r) => r.path === "/api/chat/ask").map((r) => r.body);
// A question's id, as the agent takes it: a ULID (#2064).
const ULID = /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/;

// ---------- the cases ----------
function layoutCases() {
  // Beside the chat: the list, then its feeds, in one row; a narrow conversation puts the list
  // above them. New conversation heads the list.
  const columns = index.slice(index.indexOf('class="chat-columns"'));
  assert.ok(columns.indexOf('id="chat-list"') < columns.indexOf('id="feed"'), "the list, then the conversation");
  for (const feed of ["feed", "private-feed", "ask-feed"]) assert.ok($(".chat-feeds").contains($(`#${feed}`)), feed);
  assert.match(css, /\.chat-columns \{[^}]*display: flex;/);
  assert.match(css, /\.chat-view \{[^}]*container-type: inline-size;/);
  assert.match(css, /@container \(max-width: 640px\) \{\s*\.chat-columns \{ flex-direction: column; \}/);
  assert.match(css, /\.feed-bar:has\(\+ \.chat-view #feed\[hidden\]\) \.feed-filter \{ display: none; \}/);
  const list = $("#chat-list");
  assert.deepEqual(list.children.slice(0, 2).map((c) => c.id), ["chat-list-h", "chat-new"]);
  assert.equal($("#chat-new").textContent, "New conversation");
  // The search's label is above it, its hint below.
  const search = $("#chat-search-form");
  assert.deepEqual(search.children.map((c) => c.localName), ["label", "input", "p"]);
  assert.equal(search.getAttribute("role"), "search");
  // Its retention is a setting, on the Settings page, which the list links to.
  assert.equal(list.querySelector('a[href="#settings/data/chat-retention"]').textContent, "Change how long conversations are kept");
  // The list shows in Chat only, and the page's updateComposer says so.
  const composer = take("updateComposer");
  assert.ok(composer.includes('$("#chat-list").hidden = !chatting || authLost;'));
  assert.ok(composer.includes('$("#chat-view").hidden = developing;'));
  const init = take("init");
  assert.ok(init.includes("initChatList();"));
  assert.ok(init.includes('$("#chat-conversation").addEventListener("change", (change) => chooseChat(change.target.value));'));
  assert.ok(!index.includes('id="chat-new-ask"'), "one New conversation, in the list");
  assert.ok(!list.hidden);
  sandbox.state.mode = "task";
  sandbox.updateComposer();
  assert.ok(list.hidden, "Run task shows the activity alone");
  sandbox.state.mode = "chat";
  sandbox.updateComposer();
  assert.ok(!list.hidden);
  assert.equal($("#chat-conversations").textContent, "Loading the conversations…");
}

async function listCases() {
  // A private chat chosen before the list comes (from the messages since the agent started)
  // shows its members' kept conversation once the list does.
  const alice = [ME, ALICE].sort().join(",");
  sandbox.chooseChat(alice);
  assert.equal($("#private-feed").textContent, "No messages in this private conversation yet.");
  await sandbox.loadChats();
  await tick();
  assert.equal(P.chat.privateShown.id, "c2");
  assert.deepEqual($("#private-feed").querySelectorAll(".md").map((m) => m.textContent), ["Lunch at noon?", "Sure, 12:30?"]);
  sandbox.chooseChat("all");
  // Pinned first, then the latest active; each with its title, who answers and when it was
  // last active.
  assert.deepEqual(titles(), ["Lunch at noon?", "Why does the parser fail on tabs?", "What changed in the launch plan?", "Old standup notes"]);
  assert.equal(meta("c1"), "With builder-one · active T500");
  assert.equal(meta("c2"), "Private with alice · active T400");
  assert.equal(meta("c3"), "With Microsoft 365 Copilot (Work IQ) · active T270");
  assert.equal(meta("c0"), "With this agent · active T25");
  assert.deepEqual(row("c1").querySelector(".chat-item-meta").querySelectorAll(".whole-word").map((w) => w.textContent),
    ["builder-one"], "a peer's name never wraps at its hyphen");
  assert.deepEqual(badges("c2"), ["Pinned"]);
  assert.deepEqual(badges("c3"), ["Answering", "Microsoft 365"]);
  assert.deepEqual(badges("c1"), []);
  assert.deepEqual(actions("c1"), ["Pin", "Rename", "Archive", "Delete"]);
  assert.equal(action("c2", "Unpin").getAttribute("aria-pressed"), "true");
  assert.equal(action("c1", "Rename").getAttribute("aria-describedby"), row("c1").querySelector(".chat-item-title").id);
  // One an answer is coming in can't be archived, and says why.
  assert.ok(action("c3", "Archive").disabled);
  assert.match(action("c3", "Archive").getAttribute("title"), /while an answer is coming/);
  // How conversations are kept: the oldest are archived, not deleted, and the retention is off.
  assert.equal($("#chat-kept").textContent,
    "Keeps 50 conversations here (4 now). Past that, the least recently active one that isn't pinned is archived, not deleted: 1 conversation archived so far. They stay until you delete them.");
  assert.equal($("#chat-archived").textContent, "Show archived conversations (1)");
  assert.equal($("#chat-archived").getAttribute("aria-expanded"), "false");
  // After a reload, the conversation an answer is coming in is Ask an agent's, its question
  // running: nothing else was open.
  assert.equal(P.chat.thread.id, "c3");
  assert.equal(P.chat.active, "all", "the chat stays on All Peers");
  assert.equal(row("c3").querySelector(".chat-item-open").getAttribute("aria-current"), null);
  assert.ok(!$("#feed").hidden);
  // Ask an agent shows it, its question running, asking the responder that answered it last:
  // Microsoft 365 isn't signed in on this page yet, and the line under the box says so.
  $("#chat-conversation").value = "ask";
  await fire($("#chat-conversation"), "change");
  await tick();
  assert.match(askFeed(), /Who moved it\?Microsoft 365 Copilot \(Work IQ\)Asking Microsoft 365 Copilot… 1sStop$/);
  assert.equal($("#chat-responder").value, "");
  assert.equal(audience(), "Microsoft 365 Copilot (Work IQ) answered here last and can't answer now. Choose a responder to go on.");
  assert.equal(row("c3").querySelector(".chat-item-open").getAttribute("aria-current"), "true");
}

async function askCases() {
  // Opening an Ask an agent conversation shows all of it: each question (with its image) and
  // how it was answered, as kept; and asks the responder that answered it last.
  await fire(row("c1").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.active, "ask");
  assert.equal(P.chat.thread.id, "c1");
  assert.equal(row("c1").querySelector(".chat-item-open").getAttribute("aria-current"), "true");
  assert.ok(row("c1").hasAttribute("data-open"));
  assert.equal($("#chat-new").getAttribute("aria-current"), null);
  assert.ok(!$("#ask-feed").hidden && $("#feed").hidden, "the conversation shows in place of the activity");
  const turns = $("#ask-feed").querySelectorAll(".ask-turn");
  assert.equal(turns.length, 2);
  assert.match(turns[0].textContent, /^You · T100Why does the parser fail on tabs\?builder-oneTabs are never stripped before the tokens\.Quote in question$/);
  assert.match(turns[1].textContent, /And on spaces\?builder-oneCancelled by you\.$/);
  assert.equal(turns[1].querySelectorAll("button").length, 0, "Try again is Microsoft 365's, Quote in question an answer's");
  const image = turns[0].querySelector("ul.image-thumbs img");
  assert.equal(image.getAttribute("alt"), "tabs.png");
  await tick();
  assert.equal(image.getAttribute("src"), `data:image/png;base64,${PNG.toString("base64")}`);
  assert.equal($("#chat-responder").value, `${BUILDER}:copilot`);
  // builder-one answered here: a follow-up to it carries its turns (#2061).
  assert.equal(audience(), "Follow-ups include your latest turns with builder-one that fit its context. Its answer shows here and under Tasks.");
  assert.equal($("#chat-conversation").value, "ask");

  // It goes on from there: the next question names the conversation, and shows at once with
  // its responder at work, then its answer.
  $("#chat-lookup").checked = false;
  sandbox.updateChatAudience();
  routes = {
    "POST /api/chat/ask": (r) => {
      server.find("c1").messages.push({ role: "owner", text: r.body.prompt, at_ms: 600, task: 13 });
      return { body: { id: 13, status: "running", prompt: r.body.prompt, target: "builder-one", started_ms: 600, context: { status: "skipped", excerpts: [] }, conversation: "c1", archived_conversation: null } };
    },
  };
  $("#chat-input").value = "What about CRLF?";
  await sandbox.submitComposer();
  await tick();
  const { question_id: questionId, ...sent } = asked().at(-1);
  assert.match(questionId, ULID, "each question goes with its own id (#2064)");
  assert.deepEqual(sent, {
    target: BUILDER, provider: "copilot", prompt: "What about CRLF?", model: null, effort: null,
    lookup_context: false, conversation: "c1",
  });
  assert.equal($("#chat-input").value, "");
  assert.match(askFeed(), /What about CRLF\?builder-oneAsking builder-one… 1sStop$/);
  assert.equal($("#ask-stop-13").getAttribute("aria-label"), "Stop this question");
  sandbox.upsertTask({ id: 13, status: "running", prompt: "What about CRLF?", target: "builder-one", started_ms: 600, progress: { text: "Working on it" } });
  assert.match(askFeed(), /Asking builder-one… 1sWorking on itStop$/);
  server.find("c1").messages.push({ role: "answer", text: "CRLF too: both are whitespace.", at_ms: 700, task: 13, by: BUILDER });
  sandbox.upsertTask({ id: 13, status: "done", prompt: "What about CRLF?", target: "builder-one", started_ms: 600, output: "CRLF too: both are whitespace." });
  assert.match(askFeed(), /What about CRLF\?builder-oneCRLF too: both are whitespace\.Quote in question$/);
  // The agent says the conversation changed: it is read again, as kept, and the list follows.
  routes = {};
  sandbox.onChatsEvent({ type: "chats", conversation: "c1" });
  await tick();
  assert.equal($("#ask-feed").querySelectorAll(".ask-turn").length, 3);
  assert.equal(meta("c1"), "With builder-one · active T700");
  assert.deepEqual(titles(), ["Lunch at noon?", "Why does the parser fail on tabs?", "What changed in the launch plan?", "Old standup notes"]);
}

async function m365Cases() {
  // A conversation holding Microsoft 365 content: Microsoft 365 goes on with its earlier turns,
  // and Composer help says a peer that answered none gets only the question (#2061).
  sandbox.syncChatWorkiq();
  await tick();
  await fire(row("c3").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c3");
  assert.equal($("#chat-responder").value, "workiq");
  assert.match(askFeed(), /The launch moved to May\.SourcesLaunch planResults withheld by Work IQ: 1\./);
  assert.match(askFeed(), /Who moved it\?Microsoft 365 Copilot \(Work IQ\)Asking Microsoft 365 Copilot… 1sStop$/);
  assert.equal(audience(), "Uses your Work IQ sign-in. Follow-ups include recent turns until you start a new conversation. No peer receives them.");
  assert.equal($("#send-btn").getAttribute("aria-disabled"), "true", "Microsoft 365 answers one question at a time");
  assert.equal($("#send-btn").disabled, false, "busy, Send keeps its focus (#2670)");
  $("#chat-responder").value = `${BUILDER}:copilot`;
  await fire($("#chat-responder"), "change");
  assert.equal(audience(), "builder-one gets only your question: the earlier turns came from Microsoft 365. To bring an answer along, use Quote in question under it.");
  assert.equal($("#chat-help-audience").textContent, audience());
  assert.deepEqual($("#chat-audience").querySelectorAll(".whole-word").map((w) => w.textContent), ["builder-one"]);
  assert.equal($("#send-btn").disabled, false);
  assert.equal($("#send-btn").getAttribute("aria-disabled"), null);
  // This agent's own model isn't a peer: its label policy allows every label on the owner's
  // agent, so it gets the latest turns that fit, Microsoft 365's among them (#2064).
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  assert.equal(audience(), "Follow-ups to This agent include this conversation's latest turns that fit its context, whoever answered them. Its answer shows here and under Tasks.");
  // A refusal shows in the agent's words, keeping what was typed.
  routes = {
    "POST /api/chat/ask": () => ({ status: 400, body: { error: "This conversation's Microsoft 365 answers came for another account. Start a new conversation." } }),
  };
  $("#chat-input").value = "Who reviews it?";
  await sandbox.submitComposer();
  assert.equal($("#chat-error").textContent, "This conversation's Microsoft 365 answers came for another account. Start a new conversation.");
  assert.equal($("#chat-error").getAttribute("role"), "alert");
  assert.equal($("#chat-input").value, "Who reviews it?");
  // Turned away because the agent restarts in a moment to finish its upgrade (#1800): its words
  // as a notice to ask again once it's back, not as a failure, keeping what was typed.
  const restarting = "This agent is restarting in a moment to finish its upgrade. Ask again once it's back.";
  routes = { "POST /api/chat/ask": () => ({ status: 503, body: { error: restarting, restarting: true } }) };
  await sandbox.submitComposer();
  const notice = $("#chat-error").querySelector(".restarting-notice");
  assert.ok(notice, "a notice, not an error");
  assert.equal(notice.textContent, restarting);
  assert.equal($("#chat-input").value, "Who reviews it?");
  routes = {};
  $("#chat-input").value = "";
}

async function newCases() {
  // New conversation: another Ask an agent conversation, the one open kept in the list.
  await fire($("#chat-new"), "click");
  assert.equal(P.chat.thread.id, null);
  assert.equal($("#chat-new").getAttribute("aria-current"), "true");
  assert.equal(document.activeElement, $("#chat-input"));
  assert.equal(askFeed(), "Ask a question to start a new conversation. It is kept with its answers, in the list of conversations.");
  assert.ok(row("c3") && row("c1"), "the others stay in the list");
  // With no earlier turns, this agent's model gets the question alone.
  $("#chat-responder").value = "local:copilot";
  sandbox.updateChatAudience();
  assert.equal(audience(), "Send only your question to This agent. Its answer shows here and under Tasks.");
  $("#chat-responder").value = `${BUILDER}:copilot`;
  sandbox.updateChatAudience();
  routes = {
    "POST /api/chat/ask": (r) => {
      // The least recently active one at hand goes to the archive, to make room.
      const room = server.find("c0");
      server.atHand = server.atHand.filter((c) => c.id !== "c0");
      server.archived.push(Object.assign(room, { archived_ms: 790 }));
      server.atHand.push(conversation("c6", r.body.prompt, ask(BUILDER, "builder-one"), [{ role: "owner", text: r.body.prompt, at_ms: 800, task: 31 }]));
      server.answering.add("c6");
      return { body: { id: 31, status: "running", prompt: r.body.prompt, target: "builder-one", started_ms: 800, context: { status: "skipped", excerpts: [] }, conversation: "c6", archived_conversation: "c0" } };
    },
  };
  $("#chat-input").value = "Is the release branch green?";
  await sandbox.submitComposer();
  await tick();
  assert.equal("conversation" in asked().at(-1), false, "a new conversation names none");
  assert.equal(P.chat.thread.id, "c6");
  assert.equal(row("c6").querySelector(".chat-item-open").getAttribute("aria-current"), "true");
  assert.deepEqual(badges("c6"), ["Answering"]);
  assert.equal(row("c0"), null);
  assert.equal(toasts.at(-1), "“Old standup notes” was archived to make room for this conversation");
  routes = {};
}

async function privateCases() {
  // A private chat's conversation shows what was said before the agent restarted, as kept.
  await fire(row("c2").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.active, [ME, ALICE].sort().join(","));
  assert.ok(!$("#private-feed").hidden && $("#ask-feed").hidden);
  const messages = $("#private-feed").querySelectorAll(".msg");
  assert.deepEqual(messages.map((m) => m.querySelector(".meta").textContent), ["You · T380", "alice · T400"]);
  assert.deepEqual(messages.map((m) => m.querySelector(".md").textContent), ["Lunch at noon?", "Sure, 12:30?"]);
  assert.equal(row("c2").querySelector(".chat-item-open").getAttribute("aria-current"), "true");
  assert.equal(audience(), "Private: you and alice.");
  // A message goes on in it; the feed shows it as the agent keeps it. It goes with its send_id
  // (#2670): a retry after a failure that may have reached the agent sends the same one, so it
  // goes once; the next message gets a new one. While it is sent, Send is busy: aria-disabled,
  // never disabled, so the focus stays on it, and a second Send does nothing.
  let during = null;
  routes = {
    "POST /api/private-chat": () => {
      const send = $("#send-btn");
      during = { aria: send.getAttribute("aria-disabled"), disabled: send.disabled, focused: document.activeElement === send };
      return { status: 503, body: { error: "The agent is restarting." } };
    },
  };
  $("#chat-input").value = "12:30 works.";
  $("#send-btn").focus();
  const sending = sandbox.submitComposer();
  await sandbox.submitComposer();
  await sending;
  await tick();
  assert.deepEqual(during, { aria: "true", disabled: false, focused: true });
  assert.equal(requests.filter((r) => r.path === "/api/private-chat").length, 1, "a second Send while busy sends nothing");
  assert.equal($("#send-btn").getAttribute("aria-disabled"), null, "done, Send is ready again");
  assert.equal($("#chat-input").value, "12:30 works.", "a failed message keeps what was typed");
  const failedId = requests.filter((r) => r.path === "/api/private-chat").at(-1).body.send_id;
  assert.match(failedId, /^[0-9A-HJKMNP-TV-Z]{26}$/);
  routes = {
    "POST /api/private-chat": (r) => {
      server.find("c2").messages.push({ role: "owner", text: r.body.text, at_ms: 900 });
      return { body: { sent: 1, item: { id: 1, ts: 900, from: ME, members: [ME, ALICE], text: r.body.text, conversation: "c2" } } };
    },
  };
  await sandbox.submitComposer();
  await tick();
  assert.deepEqual(requests.filter((r) => r.path === "/api/private-chat").at(-1).body,
    { text: "12:30 works.", recipients: [ALICE], send_id: failedId });
  assert.equal(P.chat.unsentMessage, null, "sent, its id is done with");
  assert.deepEqual($("#private-feed").querySelectorAll(".md").map((m) => m.textContent), ["Lunch at noon?", "Sure, 12:30?", "12:30 works."]);
  // The same words sent again are a new message, with a new id.
  $("#chat-input").value = "12:30 works.";
  await sandbox.submitComposer();
  await tick();
  const again = requests.filter((r) => r.path === "/api/private-chat").at(-1).body.send_id;
  assert.match(again, /^[0-9A-HJKMNP-TV-Z]{26}$/);
  assert.notEqual(again, failedId);

  // New private chat: the first message starts its members' conversation, which then shows.
  $("#chat-conversation").value = "new";
  await fire($("#chat-conversation"), "change");
  P.chat.selected.add(CAROL);
  sandbox.updateChatAudience();
  routes = {
    "POST /api/private-chat": (r) => {
      server.atHand.push(conversation("c5", r.body.text, privately(CAROL), [{ role: "owner", text: r.body.text, at_ms: 950 }], { named_by: "message" }));
      return { body: { sent: 1, item: { id: 2, ts: 950, from: ME, members: [ME, CAROL].sort(), text: r.body.text, conversation: "c5" } } };
    },
  };
  $("#chat-input").value = "Can you review the docs?";
  await sandbox.submitComposer();
  await sandbox.loadChats();
  await tick();
  assert.equal(P.chat.active, [ME, CAROL].sort().join(","));
  assert.equal(P.chat.privateShown.id, "c5");
  assert.deepEqual($("#private-feed").querySelectorAll(".md").map((m) => m.textContent), ["Can you review the docs?"]);
  assert.equal(row("c5").querySelector(".chat-item-open").getAttribute("aria-current"), "true");
  assert.equal(meta("c5"), "Private with carol · active T950");
  routes = {};
}

async function renameCases() {
  // Rename edits the title in place; Escape leaves it as it was.
  await fire(action("c1", "Rename"), "click");
  const input = () => row("c1").querySelector("input");
  assert.equal(input().value, "Why does the parser fail on tabs?");
  assert.equal(document.activeElement, input());
  assert.equal(row("c1").querySelector(`label[for="${input().id}"]`).textContent, "Title");
  assert.deepEqual(row("c1").querySelectorAll("button").map((b) => b.textContent), ["Cancel", "Save title"]);
  const before = requests.length;
  await fire(input(), "keydown", { key: "Escape" });
  assert.equal(requests.length, before);
  assert.equal(row("c1").querySelector("input"), null);
  assert.equal(focusKey(), "c1:rename");

  // A refused title shows under it in the agent's words, keeping what was typed.
  await fire(action("c1", "Rename"), "click");
  input().value = "   ";
  await fire(input(), "input");
  routes = { "POST /api/chat/conversations/c1/title": () => ({ status: 400, body: { error: "the title is empty" } }) };
  await fire(row("c1").querySelectorAll("button").find((b) => b.textContent === "Save title"), "click");
  const error = row("c1").querySelector(".form-error");
  assert.equal(error.textContent, "the title is empty");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(input().value, "   ");
  assert.equal(document.activeElement, input());

  // Enter saves; the button says so while it runs.
  input().value = "Parser: tabs";
  await fire(input(), "input");
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = {
    "POST /api/chat/conversations/c1/title": (r) => {
      assert.deepEqual(r.body, { title: "Parser: tabs" });
      Object.assign(server.find("c1"), { title: "Parser: tabs", named_by: "owner" });
      return { body: full(server.find("c1")) };
    },
  };
  const saving = fire(input(), "keydown", { key: "Enter" });
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(busyHeld(row("c1").querySelectorAll("button").find((b) => b.textContent === "Saving…")), "Save title says Saving…, keeping its focus (#2670)");
  open();
  await saving;
  gate = Promise.resolve();
  assert.equal(row("c1").querySelector(".chat-item-title").textContent, "Parser: tabs");
  assert.equal(focusKey(), "c1:rename");
  routes = {};
}

async function pinCases() {
  // Pin puts a conversation with the pinned ones at the top; the focus stays on its button.
  routes = {
    "POST /api/chat/conversations/c1/pin": (r) => {
      assert.deepEqual(r.body, { pinned: true });
      server.find("c1").pinned = true;
      return { body: full(server.find("c1")) };
    },
  };
  action("c1", "Pin").focus();
  await fire(action("c1", "Pin"), "click");
  // With the pinned ones at the top, the latest active first among them.
  assert.deepEqual(titles().slice(0, 2), ["Lunch at noon?", "Parser: tabs"]);
  assert.deepEqual(badges("c1"), ["Pinned"]);
  assert.equal(action("c1", "Unpin").getAttribute("aria-pressed"), "true");
  assert.equal(focusKey(), "c1:pin");
  // A refusal shows under the conversation.
  routes = { "POST /api/chat/conversations/c2/pin": () => ({ status: 400, body: { error: "the agent is busy" } }) };
  await fire(action("c2", "Unpin"), "click");
  assert.equal(row("c2").querySelector(".form-error").textContent, "the agent is busy");
  assert.deepEqual(badges("c2"), ["Pinned"]);
  routes = {};
}

async function archiveCases() {
  // Archive: the conversation leaves the list for the archived ones, and stays open, read only.
  await fire(row("c1").querySelector(".chat-item-open"), "click");
  await tick();
  routes = {
    "POST /api/chat/conversations/c1/archive": (r) => {
      assert.deepEqual(r.body, { archived: true });
      const c = server.find("c1");
      Object.assign(c, { archived_ms: 1000, pinned: false });
      server.atHand = server.atHand.filter((x) => x.id !== "c1");
      server.archived.push(c);
      return { body: { ...full(c), archived: null } };
    },
  };
  await fire(action("c1", "Archive"), "click");
  await tick();
  assert.equal(row("c1"), null);
  assert.equal(toasts.at(-1), "Conversation archived: restore it to go on in it");
  assert.equal(audience(), "This conversation is archived: restore it in the list of conversations to go on.");
  assert.equal($("#send-btn").disabled, true);
  assert.equal($("#chat-archived").textContent, "Show archived conversations (3)");
  assert.equal(document.activeElement, $("#chat-archived"));

  // Show archived lists them, each with Restore; one opens to be read.
  await fire($("#chat-archived"), "click");
  assert.equal($("#chat-archived").getAttribute("aria-expanded"), "true");
  assert.equal($("#chat-archived").textContent, "Hide archived conversations");
  assert.ok(!$("#chat-shelf").hidden);
  assert.deepEqual(titles("#chat-shelf-list"), ["Parser: tabs", "Old release notes", "Old standup notes"]);
  assert.deepEqual(actions("c4"), ["Rename", "Restore", "Delete"]);
  assert.deepEqual(badges("c4"), ["Archived"]);
  await fire(row("c4").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c4");
  assert.match(askFeed(), /Draft the release notesbuilder-oneHere they are\./);
  assert.equal(row("c4").querySelector(".chat-item-open").getAttribute("aria-current"), "true");
  assert.equal($("#send-btn").disabled, true, "an archived conversation is read only");

  // Restore brings it back at hand, and it goes on; one archived to make room is named.
  routes = {
    "POST /api/chat/conversations/c4/archive": (r) => {
      assert.deepEqual(r.body, { archived: false });
      const c = server.find("c4");
      delete c.archived_ms;
      server.archived = server.archived.filter((x) => x.id !== "c4");
      server.atHand.push(c);
      return { body: { ...full(c), archived: "c5" } };
    },
  };
  await fire(action("c4", "Restore"), "click");
  await tick();
  assert.equal(toasts.at(-1), "Conversation restored; “Can you review the docs?” was archived to make room");
  assert.ok(titles().includes("Old release notes"));
  assert.equal(audience(), "Follow-ups include your latest turns with builder-one that fit its context. Its answer shows here and under Tasks.");
  assert.equal($("#send-btn").disabled, false, "restored, it goes on");
  assert.equal(focusKey(), "c4:archive");
  await fire($("#chat-archived"), "click");
  assert.ok($("#chat-shelf").hidden);
  routes = {};
}

async function deleteCases() {
  // Delete removes the conversation at once and offers Undo, focused; the open one gives way
  // to a new one.
  timers.length = 0;
  routes = {
    "DELETE /api/chat/conversations/c4": () => {
      server.deleted.push(server.find("c4"));
      server.atHand = server.atHand.filter((c) => c.id !== "c4");
      return { body: { deleted: "c4", undo_ms: 600000, undo_until_ms: 600500 } };
    },
  };
  await fire(action("c4", "Delete"), "click");
  await tick();
  assert.equal(row("c4"), null);
  assert.equal(P.chat.thread.id, null);
  const undo = $("#chat-undo");
  assert.equal(undo.getAttribute("role"), "status");
  assert.equal(undo.querySelector("span").textContent, "“Old release notes” deleted: you can bring it back for 10 minutes.");
  assert.equal(document.activeElement, undo.querySelector("button"));
  assert.deepEqual(timers.filter((t) => !t.cleared).map((t) => t.ms), [600000]);

  // Undo brings it back where it was, open again.
  routes = {
    "POST /api/chat/conversations/c4/undelete": () => {
      server.atHand.push(server.deleted.pop());
      return { body: { ...full(server.find("c4")), archived: null } };
    },
  };
  await fire(undo.querySelector("button"), "click");
  await tick();
  assert.equal(undo.textContent, "");
  assert.equal(toasts.at(-1), "Conversation brought back");
  assert.equal(P.chat.thread.id, "c4");
  assert.equal(focusKey(), "c4:open");
  assert.ok(timers.every((t) => t.cleared), "its Undo no longer expires");

  // One an answer is coming in asks first: deleting it stops the question.
  routes = { "DELETE /api/chat/conversations/c6": () => ({ body: { deleted: "c6", undo_ms: 600000 } }) };
  const deleting = fire(action("c6", "Delete"), "click");
  await tick();
  assert.ok($("#confirm-dialog").open);
  assert.equal($("#confirm-h").textContent, "Delete “Is the release branch green?”?");
  assert.match($("#confirm-body").textContent, /deleting it stops that question/);
  $("#confirm-dialog").close();
  await deleting;
  assert.ok(row("c6"), "Cancel keeps it");
  assert.equal(requests.filter((r) => r.method === "DELETE").length, 1);

  // A refused Undo says why; once its time is over, Undo goes.
  routes = {
    "DELETE /api/chat/conversations/c2": () => {
      server.atHand = server.atHand.filter((c) => c.id !== "c2");
      return { body: { deleted: "c2", undo_ms: 600000 } };
    },
    "POST /api/chat/conversations/c2/undelete": () => ({
      status: 404, body: { error: "this conversation can't be brought back: a deleted conversation can be for 10 minutes" },
    }),
  };
  await fire(action("c2", "Delete"), "click");
  await tick();
  await fire(undo.querySelector("button"), "click");
  assert.match(undo.querySelector(".form-error").textContent, /can't be brought back/);
  assert.equal(document.activeElement, undo.querySelector("button"));
  await runTimers();
  assert.equal(undo.textContent, "");
  assert.equal(document.activeElement, $("#chat-new"));
  routes = {};
}

async function searchCases() {
  // A search runs once typing pauses, over titles and messages, archived ones too.
  const search = $("#chat-search");
  const found = {
    query: "parser",
    found: [
      { conversation: summary(server.find("c1")), in_title: true, messages: 1, latest: { at_ms: 100, role: "owner", snippet: "…the parser fail on tabs…" } },
      { conversation: summary(server.find("c4")), in_title: false, messages: 1, latest: { at_ms: 40, role: "owner", snippet: "…parser notes…" } },
    ],
    more: false,
  };
  routes = { "GET /api/chat/search?q=parser": () => ({ body: found }) };
  const before = requests.length;
  search.value = "parser";
  await fire(search, "input");
  assert.equal(requests.length, before, "not while typing");
  await runTimers();
  assert.deepEqual(requests.slice(before).map((r) => r.path), ["/api/chat/search?q=parser"]);
  assert.equal($("#chat-found").textContent, "2 conversations have “parser”.");
  assert.deepEqual(titles(), ["Parser: tabs", "Old release notes"]);
  assert.equal(row("c1").querySelector(".chat-item-found").textContent, "In its title · 1 message: …the parser fail on tabs…");
  assert.deepEqual(badges("c1"), ["Archived"]);
  assert.ok($("#chat-archived").hidden && $("#chat-shelf").hidden, "the search covers the archive");

  // Submitting searches at once; none found says so; the agent's refusal shows in its words.
  routes = { "GET /api/chat/search?q=nothing%20here": () => ({ body: { query: "nothing here", found: [], more: false } }) };
  search.value = "nothing here";
  await fire($("#chat-search-form"), "submit");
  assert.equal($("#chat-found").textContent, "No conversation has “nothing here”.");
  assert.deepEqual(titles(), []);
  routes = { "GET /api/chat/search?q=x": () => ({ status: 400, body: { error: "the search has 201 characters" } }) };
  search.value = "x";
  await fire($("#chat-search-form"), "submit");
  assert.equal($("#chat-list-error").textContent, "the search has 201 characters");

  // An empty box shows the conversations again.
  search.value = "";
  await fire(search, "input");
  assert.equal($("#chat-found").textContent, "");
  assert.equal($("#chat-list-error").textContent, "");
  assert.ok(titles().includes("Old release notes"));
  routes = {};
}

async function liveCases() {
  // Deleted elsewhere (another tab, the retention) while open: it closes, and the page says so.
  await fire(row("c4").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c4");
  server.atHand = server.atHand.filter((c) => c.id !== "c4");
  sandbox.onChatsEvent({ type: "chats", conversation: "c4", deleted: true });
  await tick();
  assert.equal(P.chat.thread.id, null);
  assert.equal(row("c4"), null);
  assert.equal(toasts.at(-1), "“Old release notes” was deleted");
}

async function retentionCases() {
  // Off by default: kept until deleted, nothing to save.
  await sandbox.loadChatSettings();
  const [off, on, days, save, cancel] = ["off", "on", "days", "save", "cancel"].map((k) => $(`#chat-retention-${k}`));
  assert.ok(off.checked && !on.checked);
  assert.ok(days.disabled && save.disabled && cancel.disabled);
  assert.equal($("#chat-retention-form").querySelector("legend").textContent, "Keep chat conversations");
  assert.equal($('label[for="chat-retention-days"]').textContent, "Days");
  assert.deepEqual(days.getAttribute("aria-describedby").split(" "), ["chat-retention-hint", "chat-retention-error"]);

  // A number of days: the field opens, and what saving would delete now shows before it is saved.
  on.checked = true;
  off.checked = false;
  await fire(on, "change");
  assert.equal(document.activeElement, days);
  assert.ok(!days.disabled);
  days.value = "30";
  await fire(days, "input");
  assert.equal($("#chat-retention-due").textContent, "Checking what it would delete…");
  routes = { "GET /api/chat/settings?retention_days=30": () => ({ body: { settings: server.settings, limits: server.limits, due: 2 } }) };
  await runTimers();
  assert.equal($("#chat-retention-due").textContent,
    "Saving deletes 2 conversations now; then each conversation is deleted once it has been archived or untouched for 30 days, unless it is pinned or an answer is coming in it.");
  assert.ok(!save.disabled && !cancel.disabled);

  // What isn't a number of days in range is refused under the field, which keeps it.
  days.value = "0";
  await fire(days, "input");
  await fire($("#chat-retention-form"), "submit");
  assert.equal($("#chat-retention-error").textContent, "Enter a whole number of days from 1 to 3,650.");
  assert.equal(days.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, days);
  assert.equal(days.value, "0");

  // Saving one that deletes conversations now saves at once (#2672): recoverable, it asks nothing,
  // and Save says so while it saves, still focusable. The conversations it deleted leave the
  // list, and one Undo, in the list and under the form, brings them back.
  days.value = "30";
  await fire(days, "input");
  const posts = () => requests.filter((r) => r.method === "POST" && r.path === "/api/chat/settings");
  let during = null;
  routes["POST /api/chat/settings"] = (r) => {
    during = { aria: save.getAttribute("aria-disabled"), disabled: save.disabled, text: save.textContent };
    server.settings = { retention_days: r.body.retention_days };
    server.atHand = server.atHand.filter((c) => !["c3", "c6"].includes(c.id));
    return { body: { settings: server.settings, limits: server.limits, deleted: ["c3", "c6"] } };
  };
  const saving = fire($("#chat-retention-form"), "submit");
  await tick();
  assert.ok(!$("#confirm-dialog").open, "no confirm");
  await saving;
  for (let i = 0; i < 20 && !toasts.at(-1)?.startsWith("Retention saved"); i += 1) await tick();
  assert.deepEqual(during, { aria: "true", disabled: false, text: "Saving…" });
  assert.deepEqual(posts().map((r) => r.body), [{ retention_days: 30 }]);
  assert.equal(save.getAttribute("aria-disabled"), null);
  assert.equal(toasts.at(-1), "Retention saved: 2 conversations deleted, which Undo brings back");
  assert.ok(on.checked && days.value === "30" && save.disabled, "the form shows what is saved");
  assert.equal($("#chat-retention-due").textContent, "");
  assert.equal(row("c3"), null);
  assert.equal($("#chat-undo").querySelector("span").textContent, "2 conversations deleted by the retention: you can bring them back for 10 minutes.");
  const formUndo = $("#chat-retention-form").querySelector(".undo-inline");
  assert.equal(formUndo.querySelector("span").textContent, "2 conversations deleted by the retention: Undo brings it back for 10 minutes.");
  assert.match($("#chat-kept").textContent, /Each is deleted once it has been archived or untouched for 30 days, unless it is pinned\.$/);
  routes = {
    "POST /api/chat/conversations/c3/undelete": () => ({ body: { ...full(server.find("c3") ?? conversation("c3", "What changed in the launch plan?", ask("workiq", "Microsoft 365 Copilot"), [])), archived: null } }),
    "POST /api/chat/conversations/c6/undelete": () => ({ body: { ...full(conversation("c6", "Is the release branch green?", ask(BUILDER, "builder-one"), [])), archived: null } }),
  };
  // The form's Undo brings them back, and the list's goes with it.
  await fire(formUndo.querySelector("button"), "click");
  await tick();
  assert.equal(toasts.at(-1), "2 conversations brought back");
  assert.equal($("#chat-undo").textContent, "");
  assert.equal($("#chat-retention-form").querySelector(".undo-inline"), null);

  // A refusal shows in the agent's words; Cancel shows what is saved again.
  days.value = "45";
  await fire(days, "input");
  routes = {
    "GET /api/chat/settings?retention_days=45": () => ({ body: { settings: server.settings, limits: server.limits, due: 0 } }),
    "POST /api/chat/settings": () => ({ status: 400, body: { error: "the retention must be from 1 to 3650 days, not 45" } }),
  };
  await fire($("#chat-retention-form"), "submit");
  assert.equal($("#chat-retention-error").textContent, "the retention must be from 1 to 3650 days, not 45");
  assert.equal(days.value, "45");
  await fire(cancel, "click");
  assert.equal(days.value, "30");
  assert.equal($("#chat-retention-error").textContent, "");
  assert.ok(save.disabled);
  routes = {};
}

async function followUpCases() {
  // #2061: Composer help says which turns a follow-up carries and how to bring an answer along.
  server.atHand.push(
    conversation("c7", "Analyze the TruGreen mail", ask(BUILDER, "builder-one"), [
      { role: "owner", text: "Analyze the TruGreen mail", at_ms: 2000, task: 41 },
      { role: "answer", id: mid(41), text: "The mail asks for a sync on Friday.\n\nSunrise wants a reply.", at_ms: 2010, task: 41,
        by: "workiq", m365: true, labels: ["Confidential", "Internal"], account: "acct" },
      { role: "owner", text: "Draft a reply to it", at_ms: 2020, task: 42 },
      { role: "answer", id: mid(42), text: "Friday works for us.", at_ms: 2030, task: 42, by: BUILDER },
    ], { m365: true }),
    conversation("c8", "Summarize our week", ask("local", "this agent"), [
      { role: "owner", text: "Summarize our week", at_ms: 2100, task: 51 },
      { role: "answer", text: "A quiet week.", at_ms: 2110, task: 51, by: "local" },
    ]),
  );
  await sandbox.loadChats();
  await tick();
  await fire(row("c7").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c7");
  assert.equal($("#chat-responder").value, `${BUILDER}:copilot`);
  assert.ok($("#chat-audience").hidden);
  assert.equal($("#chat-help-audience").textContent, audience());
  assert.equal(audience(),
    "Follow-ups include your latest turns with builder-one that fit its context, not the turns from Microsoft 365. To bring an answer along, use Quote in question under it.");
  // Turned off on the allowlist, it gets only the question.
  const builder = sandbox.state.trusted.find((t) => t.id === BUILDER);
  builder.follow_ups = false;
  sandbox.updateChatAudience();
  assert.equal(audience(),
    "builder-one gets only your question: on the allowlist, its follow-ups don't carry this conversation's turns. To bring an answer along, use Quote in question under it.");
  delete builder.follow_ups;
  // This agent's model gets every turn its label policy allows, whoever answered it (#2064).
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  assert.equal(audience(), "Follow-ups to This agent include this conversation's latest turns that fit its context, whoever answered them. Its answer shows here and under Tasks.");

  await quoteCases();
  await quotePolicyCases(builder);
  await quoteTrackingCases();

  // A peer that answered nothing here, where other responders did: the question alone.
  await fire(row("c8").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c8");
  $("#chat-responder").value = `${BUILDER}:copilot`;
  await fire($("#chat-responder"), "change");
  assert.equal(audience(),
    "builder-one gets only your question: other responders answered the earlier turns. To bring an answer along, use Quote in question under it.");
}

async function quoteCases() {
  const input = $("#chat-input");
  const button = $("#ask-quote-41");
  const mail = $("#ask-turn-41 .result .md p").childNodes[0];
  const reply = $("#ask-turn-42 .result .md p").childNodes[0];
  let selection;
  document.getSelection = () => selection;
  input.setSelectionRange = (start, end) => {
    input.selectionStart = start;
    input.selectionEnd = end;
    selection = null;
  };
  const preview = vm.runInContext(`mdPreview.attach($("#chat-input"), { name: "your message", shown: "chat", refs: chatRefs })`, sandbox);
  vm.runInContext(`mdPreview.attach($("#develop-input"), { name: "your message to the lead", shown: "chat", refs: chatRefs })`, sandbox);
  sandbox.ResizeObserver = class { observe() {} };
  sandbox.wireComposerFrame();
  assert.ok($(".composer-footer").contains(preview.previewOption));
  assert.ok($("#chat-help").contains($("#chat-input-md-hint")));
  assert.equal(button.textContent, "Quote in question");
  assert.match(button.getAttribute("title"), /selected text or the whole answer/);

  // A real click would clear the selection on mouse down, then move focus on click.
  input.value = "Turn that into a reply";
  selection = { anchorNode: mail, focusNode: mail, toString: () => "a sync on Friday" };
  if (!(await fire(button, "mousedown", { button: 0 })).defaultPrevented) selection = null;
  await fire(button, "click");
  const selected = "Turn that into a reply\n\n> a sync on Friday\n\n";
  assert.equal(input.value, selected);
  assert.ok(!$("#chat-audience").hidden, "a quote's sharing warning stays inline");
  assert.match(audience(), /Microsoft 365.*Confidential.*Internal.*This agent gets it/);
  assert.equal(document.activeElement, input);
  assert.deepEqual([input.selectionStart, input.selectionEnd], [selected.length, selected.length]);
  await fire(button, "click");
  assert.equal(input.value, selected, "the second click after focus moved still means the selection");
  // A single line wrapping in a narrow box needs room too.
  input.clientHeight = 116;
  input.scrollHeight = 216;
  sandbox.getComputedStyle = () => ({ lineHeight: "20px" });
  await fire(button, "click");
  assert.equal(input.rows, 10);
  assert.equal(input.scrollTop, input.scrollHeight);
  delete sandbox.getComputedStyle;
  delete input.clientHeight;
  delete input.scrollHeight;

  // Neither a selection across turns nor one in another answer belongs to this button.
  input.value = "";
  selection = { anchorNode: mail, focusNode: reply, toString: () => "on Friday ... Friday works" };
  await fire(button, "click");
  const whole = "> The mail asks for a sync on Friday.\n>\n> Sunrise wants a reply.\n\n";
  assert.equal(input.value, whole);
  assert.equal(input.rows, 5);
  selection = { anchorNode: mail, focusNode: mail, toString: () => "sync" };
  await fire($("#ask-quote-42"), "click");
  assert.equal(input.value, `${whole}> Friday works for us.\n\n`);
  assert.ok($("#send-btn").disabled, "a request can't name only one of two sources");
  assert.match(audience(), /Quote only one answer/);
  input.value += "Which Friday?";
  await fire(button, "click");
  assert.equal(input.value, `${whole}> Friday works for us.\n\nWhich Friday?`);
  assert.deepEqual([input.selectionStart, input.selectionEnd], [whole.length, whole.length]);

  // A long answer keeps the addresses in the block, not in the prose. Preview links the labels.
  const url = `https://outlook.example/mail?itemid=${"a".repeat(220)}`;
  const teams = `https://teams.example/message/${"b".repeat(160)}`;
  const detail = Array.from({ length: 13 }, (_, i) => `Day ${i + 1}`);
  const output = [`Read [mail](${url}) and [chat](${teams}). See [note][1].`, ...detail].join("\n");
  const turn = sandbox.askTurnNode({ name: "builder-one", answer: mid(43), task: { id: 43, status: "done", output, prompt: "Week?" } });
  $("#ask-feed").append(turn);
  input.value = "";
  await fire($("#ask-quote-43"), "click");
  const block = ["Read [mail][2] and [chat][3]. See [note][1].", ...detail, "", `[2]: ${url}`, `[3]: ${teams}`];
  const expected = block.map((line) => line ? `> ${line}` : ">").join("\n") + "\n\n";
  assert.equal(input.value, expected);
  assert.equal(input.rows, block.length + 2, "the fallback counts all lines; CSS caps the height");
  assert.equal(input.selectionStart, input.value.length);
  await fire($("#ask-quote-43"), "click");
  assert.equal(input.value, expected, "the whole quote is present once");
  await fire(preview.previewOption, "click");
  assert.deepEqual(preview.preview.querySelectorAll("a").map((a) => [a.textContent, a.getAttribute("href")]),
    [["mail", url], ["chat", teams]]);
  assert.match(preview.preview.textContent, /See \[note\]\[1\]/);
  assert.doesNotMatch(preview.preview.textContent, /itemid|teams\.example/);

  const link = turn.querySelector(".md-link");
  const label = link.childNodes[0];
  selection = { anchorNode: label, focusNode: label, containsNode: (node) => node === link, toString: () => label.textContent };
  await fire($("#ask-quote-43"), "click");
  assert.equal(preview.previewing(), false);
  assert.ok(input.value.endsWith(`\n\n> [mail][1]\n>\n> [1]: ${url}\n\n`));
  input.value = "";
  await fire(input, "input");
  assert.equal(input.rows, 1);
  delete document.getSelection;
}

async function quotePolicyCases(builder) {
  const input = $("#chat-input");
  const pick = async (key) => {
    $("#chat-responder").value = key;
    await fire($("#chat-responder"), "change");
  };
  const dialog = $("#confirm-dialog");
  const error = $("#chat-error");
  const initial = asked().length;
  const feed = askFeed();
  const refusal = "This responder can't receive Confidential content.";
  const accepted = ({ body }) => ({ body: {
    id: 44, status: "running", prompt: body.prompt, target: body.target, started_ms: 2040, conversation: "c7",
  } });
  routes = {
    "POST /api/chat/ask": () => ({ status: 403, body: { error: refusal, code: "quote_withheld" } }),
    "POST /api/chat/context-preview": () => ({ body: { words: ["reply"], peers: [] } }),
  };
  builder.own_peer = false;
  builder.other_person = true;
  input.value = "Draft a reply.";
  await fire($("#ask-quote-41"), "click");
  input.value += "Keep it short.";
  await fire(input, "input");
  const draft = input.value;
  await pick(`${BUILDER}:copilot`);
  assert.match(audience(), /Microsoft 365.*Confidential.*Internal.*builder-one gets it/);
  assert.doesNotMatch(audience(), /use Quote in question/);
  const cancelled = sandbox.submitComposer();
  assert.ok(dialog.open);
  assert.match($("#confirm-h").textContent, /builder-one/);
  assert.match($("#confirm-body").textContent, /Microsoft 365.*Confidential.*Internal/);
  assert.equal(document.activeElement, $("#confirm-cancel"));
  assert.equal(asked().length, initial, "nothing is sent before confirmation");
  dialog.close();
  await cancelled;
  assert.equal(input.value, draft);
  assert.equal(asked().length, initial);

  const submitting = sandbox.submitComposer();
  assert.ok(dialog.open);
  dialog.returnValue = "ok";
  dialog.close();
  await submitting;
  assert.equal(asked().length, initial + 1);
  assert.deepEqual(asked().at(-1).quote, { message: mid(41) }, "the agent looks up the labels");
  assert.equal(asked().at(-1).conversation, "c7");
  assert.equal(asked().at(-1).prompt, draft);
  assert.equal(input.value, draft);
  assert.equal(askFeed(), feed, "the refusal didn't add a turn");
  assert.ok(error.textContent.startsWith(refusal));
  assert.equal(error.querySelector("button").textContent, "Send without the quote");
  routes["POST /api/chat/ask"] = accepted;
  await fire(error.querySelector("button"), "click");
  assert.equal(asked().length, initial + 2);
  assert.equal(asked().at(-1).prompt, "Draft a reply.\n\nKeep it short.");
  assert.ok(!("quote" in asked().at(-1)));
  assert.equal(input.value, "");

  // An owner's peer (including a digital worker) needs no dialog. Preview the revised
  // lookup, not the old question with the quote, when sending without it.
  builder.own_peer = true;
  delete builder.other_person;
  $("#chat-lookup").checked = true;
  input.value = "Another reply?";
  const previews = () => requests.filter((r) => r.path === "/api/chat/context-preview");
  const beforeLookup = previews().length;
  await fire($("#ask-quote-41"), "click");
  input.value = input.value.replace("sync on", "sync  on");
  await fire(input, "input");
  assert.match(audience(), /Microsoft 365.*Confidential.*Internal/, "a spacing edit keeps the source");
  assert.ok($("#chat-lookup").disabled);
  assert.match($("#chat-lookup-preview").textContent, /aren't searched/);
  await runTimers();
  assert.equal(previews().length, beforeLookup);
  routes["POST /api/chat/ask"] = () => ({ status: 400, body: { error: refusal, code: "quote_withheld" } });
  const own = sandbox.submitComposer();
  assert.ok(!dialog.open);
  await own;
  assert.deepEqual(asked().at(-1).quote, { message: mid(41) });
  assert.equal(asked().at(-1).lookup_context, false);
  assert.equal(asked().length, initial + 3);
  routes["POST /api/chat/ask"] = accepted;
  await fire(error.querySelector("button"), "click");
  await runTimers();
  assert.equal(asked().length, initial + 4);
  assert.equal(asked().at(-1).prompt, "Another reply?");
  assert.equal(asked().at(-1).lookup_context, true);
  assert.equal(previews().at(-1).body.prompt, "Another reply?");
  assert.ok(!("quote" in asked().at(-1)));
  $("#chat-lookup").checked = false;
  delete builder.own_peer;

  // A Microsoft 365 answer with no label information still has a source.
  const message = server.find("c7").messages[1];
  delete message.labels;
  await sandbox.chatReloadThread();
  await pick("local:copilot");
  await fire($("#ask-quote-41"), "click");
  assert.match(audience(), /Microsoft 365 content without label information: This agent gets it/);
  const local = sandbox.submitComposer();
  assert.ok(!dialog.open);
  await local;
  assert.deepEqual(asked().at(-1).quote, { message: mid(41) });
  await pick("workiq");
  await fire($("#ask-quote-41"), "click");
  routes["POST /api/chat/ask"] = () => ({ status: 422, body: { error: refusal, code: "quote_withheld" } });
  const before = askFeed();
  await sandbox.submitComposer();
  assert.equal(asked().at(-1).target, "workiq");
  assert.deepEqual(asked().at(-1).quote, { message: mid(41) });
  assert.equal(askFeed(), before, "Work IQ doesn't show a refused quote as sent either");
  const attempts = asked().length;
  assert.equal(error.querySelector("button").textContent, "Remove the quote");
  await fire(error.querySelector("button"), "click");
  assert.equal(input.value, "");
  assert.equal(asked().length, attempts, "no empty question is sent");

  // A failed quoted Work IQ question can't be retried as plain text, live or after reload.
  const failed = { id: 45, prompt: draft, status: "failed", chat: { quote_labels: ["Confidential"] } };
  const live = { task: failed, name: "Copilot", target: "workiq" };
  const [kept] = sandbox.askTurnsOf({ messages: [
    { role: "owner", task: 45, text: draft, m365: true, labels: ["Confidential"] },
    { role: "answer", task: 45, by: "workiq", ended: "failed", text: "Failed" },
  ] });
  for (const turn of [live, kept]) {
    const node = sandbox.askTurnNode(turn);
    assert.equal(node.querySelector("#ask-retry-45"), null);
    assert.match(node.textContent, /quote the answer again/);
    sandbox.retryWorkiqAsk(turn);
  }
  await tick();
  assert.equal(asked().length, attempts);

  // The same words may already be pasted. Using the button now ties them to the answer.
  message.labels = ["no label information"];
  await sandbox.chatReloadThread();
  input.value = `> ${message.text.replace("\n\n", "\n>\n> ")}\n\n`;
  const pastedBlock = input.value;
  await fire($("#ask-quote-41"), "click");
  assert.equal(input.value, pastedBlock);
  assert.match(audience(), /Microsoft 365 content without label information/);
  input.value = "";
  await fire(input, "input");

  // Remove both parts after a refusal, even if the shorter passage occurs inside the longer.
  input.value = "Before";
  const firstLine = $("#ask-turn-41 .result .md p").childNodes[0];
  document.getSelection = () => ({ anchorNode: firstLine, focusNode: firstLine, toString: () => "The mail" });
  await fire($("#ask-quote-41"), "click");
  delete document.getSelection;
  input.value += "Between";
  input.setSelectionRange(input.value.length, input.value.length);
  await fire(input, "input");
  await fire($("#ask-quote-41"), "click");
  input.value = input.value.replace("> The mail", "> The  mail");
  await fire(input, "input");
  input.value += "After";
  await fire(input, "input");
  await sandbox.submitComposer();
  assert.deepEqual(asked().at(-1).quote, { message: mid(41) });
  assert.ok(asked().at(-1).prompt.includes("The  mail\n\nBetween\n\n> The mail"));
  routes["POST /api/chat/ask"] = accepted;
  await fire(error.querySelector("button"), "click");
  await tick();
  assert.equal(asked().at(-1).prompt, "Before\n\nBetween\n\nAfter");
  assert.ok(!("quote" in asked().at(-1)));

  // Removing the block forgets it. Even identical pasted text carries no quote.
  await pick(`${BUILDER}:copilot`);
  await fire($("#ask-quote-41"), "click");
  const copied = input.value;
  assert.match(audience(), /without label information/);
  input.value = "";
  await fire(input, "input");
  assert.match(audience(), /use Quote in question/);
  input.value = copied;
  await fire(input, "input");
  const pasted = sandbox.submitComposer();
  assert.ok(!dialog.open);
  await pasted;
  assert.equal(asked().at(-1).prompt, copied.trim());
  assert.ok(!("quote" in asked().at(-1)));
  routes = {};
}

/** The quote's source follows its words through edits, undo and other conversations. */
async function quoteTrackingCases() {
  const input = $("#chat-input");
  const error = $("#chat-error");
  const refused = () => ({ status: 400, body: { error: "Refused.", code: "quote_withheld" } });
  const first = "> The mail asks for a sync on Friday.";
  const whole = `${first}\n>\n> Sunrise wants a reply.`;
  const edit = async (value, caret = value.length, inputType = "insertText") => {
    input.value = value;
    input.setSelectionRange(caret, caret);
    await fire(input, "input", { inputType });
  };
  const quote = async (id, part = null) => {
    // Away from the last quote's end, where Quote in question would only return to it.
    input.setSelectionRange(0, 0);
    const line = $(`#ask-turn-${id} .result .md p`).childNodes[0];
    document.getSelection = () => part && { anchorNode: line, focusNode: line, toString: () => part };
    await fire($(`#ask-quote-${id}`), "click");
    delete document.getSelection;
  };
  const sources = () => Array.from(P.chat.quotes ?? [], (q) => [q.block, q.message]);
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  await edit("");

  // Undo brings the source back with the words, redo takes it away; a paste brings only words.
  await quote(41);
  const quoted = input.value;
  await edit("", 0, "deleteContentBackward");
  assert.deepEqual(sources(), []);
  await edit(quoted, quoted.length, "historyUndo");
  assert.deepEqual(sources(), [[whole, mid(41)]]);
  assert.match(audience(), /This agent gets it/);
  await edit("", 0, "historyRedo");
  assert.deepEqual(sources(), []);
  await edit(quoted, quoted.length, "insertFromPaste");
  assert.deepEqual(sources(), []);
  await edit("");

  // A deleted quote doesn't move to the same words inside another one.
  await quote(41, "The mail");
  await quote(41);
  assert.equal(input.value, `> The mail\n\n${whole}\n\n`);
  await edit(`${whole}\n\n`, 0, "deleteContentBackward");
  assert.deepEqual(sources(), [[whole, mid(41)]]);
  await edit("");

  // Bold across the draft and the quote's first line: that line stays part of the quote.
  await edit("Reply to this");
  await quote(41);
  await edit(`**Reply to this\n\n${first}**\n>\n> Sunrise wants a reply.\n\n`);
  assert.ok(P.chat.quotes[0].block.startsWith(first));
  routes = { "POST /api/chat/ask": refused };
  await sandbox.submitComposer();
  routes["POST /api/chat/ask"] = ({ body }) => ({ body: {
    id: 46, status: "running", prompt: body.prompt, target: body.target, started_ms: 2045, conversation: "c7",
  } });
  await fire(error.querySelector("button"), "click");
  await tick();
  assert.equal(asked().at(-1).prompt, "**Reply to this");
  assert.ok(!("quote" in asked().at(-1)));

  // Reworded across that edge, where it ends isn't known: only the owner can take it out.
  await edit("Reply to this");
  await quote(41);
  await edit("Reply: a sync, Friday\n>\n> Sunrise wants a reply.\n\n");
  routes["POST /api/chat/ask"] = refused;
  await sandbox.submitComposer();
  assert.deepEqual(asked().at(-1).quote, { message: mid(41) });
  assert.equal(error.textContent, "Refused. Remove the quote from your question to send the rest.");
  assert.equal(error.querySelector("button"), null);
  await edit("");

  // The same words from another answer: refused, with one source kept and Send still on.
  await quote(41, "Friday");
  const draft = input.value;
  await quote(42, "Friday");
  assert.equal(input.value, draft);
  assert.deepEqual(sources(), [["> Friday", mid(41)]]);
  assert.match(error.textContent, /already quotes these words from another answer/);
  assert.ok(!$("#send-btn").disabled);

  // A draft with a quote waits in its conversation; what is typed elsewhere goes after it.
  await fire(row("c8").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(input.value, "");
  assert.deepEqual(sources(), []);
  assert.equal(P.chat.quotedDrafts.size, 1);
  await edit("Which one?");
  await fire(row("c7").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(input.value, `${draft}Which one?`);
  assert.deepEqual(sources(), [["> Friday", mid(41)]]);

  // Left for the public chat first, it waits all the same.
  sandbox.chooseChat("all");
  await sandbox.chatOpenAsk("c8");
  await tick();
  assert.equal(input.value, "");
  await sandbox.chatOpenAsk("c7");
  await tick();
  assert.equal(input.value, `${draft}Which one?`);

  // Sent while another conversation is opened: it isn't there again on the way back.
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes["POST /api/chat/ask"] = ({ body }) => ({ body: {
    id: 47, status: "running", prompt: body.prompt, target: body.target, started_ms: 2046, conversation: "c7",
  } });
  // Reopened, it asks the peer that answered last, which would ask to confirm the quote first.
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  const sending = sandbox.submitComposer();
  const opening = sandbox.chatOpenAsk("c8");
  open();
  await Promise.all([sending, opening]);
  gate = Promise.resolve();
  await sandbox.chatOpenAsk("c7");
  await tick();
  assert.equal(input.value, "");
  assert.deepEqual(sources(), []);
  routes = {};
}

// ---------- #2064, part 3: receipts, question ids, history pages and the context limit ----------
/** Message `n`'s id, a ULID as the agent gives them. */
const mid = (n) => `01JZ${String(n).padStart(22, "0")}`;

async function pagingCases() {
  // A conversation opens at its latest page, read once: what it has in all says how many older
  // messages are left, above them.
  const turns = Array.from({ length: 120 }, (_, seq) => ({
    id: mid(seq), seq, role: seq % 2 ? "answer" : "owner", text: `m${seq}`, at_ms: 3000 + seq,
    task: 900 + Math.floor(seq / 2), ...(seq % 2 ? { by: "local" } : {}),
  }));
  const path = "/api/chat/conversations/c9";
  const page = (end, title = "A long one") => {
    const start = Math.max(0, end - 50);
    return {
      body: {
        ...conversation("c9", title, ask("local", "this agent"), turns.slice(start, end), { continued_from: "c8" }),
        more: start > 0, message_count: 120,
      },
    };
  };
  routes = {
    [`GET ${path}`]: () => page(120),
    [`GET ${path}?before=70`]: () => page(70),
    [`GET ${path}?before=20`]: () => page(20),
  };
  let since = requests.length;
  await sandbox.chatOpenAsk("c9");
  await tick();
  assert.deepEqual(requests.slice(since).map((r) => r.path), [path], "the latest page alone");
  assert.equal(P.chat.thread.turns.length, 25);
  const feed = $("#ask-feed");
  const older = () => $("#ask-older");
  assert.equal(feed.children[0].className, "chat-older", "it heads the conversation");
  assert.equal(older().textContent, "Show earlier messages (70 more)");
  assert.equal($("#ask-continued"), null, "the start isn't read yet");

  // Scrolled up near its top, the page before it is read, above it.
  feed.scrollTop = 900;
  await fire(feed, "scroll");
  assert.deepEqual(requests.slice(since).map((r) => r.path), [path], "not while far from the top");
  feed.scrollTop = 40;
  await fire(feed, "scroll");
  await tick();
  assert.deepEqual(requests.slice(since).map((r) => r.path), [path, `${path}?before=70`]);
  assert.equal(P.chat.thread.turns.length, 50);
  assert.equal(feed.querySelectorAll(".ask-question")[0].textContent, "m20");
  assert.equal(older().textContent, "Show earlier messages (20 more)");

  // From the keyboard: Show earlier messages says while it reads, and a failure says why in the
  // agent's words, keeping the button.
  routes[`GET ${path}?before=20`] = () => ({ status: 503, body: { error: "The agent is busy: try again." } });
  older().focus();
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  const reading = fire(older(), "click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(older().textContent, "Loading earlier messages…");
  assert.ok(busyHeld(older()), "busy, it keeps its focus (#2670)");
  assert.equal(document.activeElement, older());
  open();
  await reading;
  gate = Promise.resolve();
  await tick();
  assert.equal(feed.querySelector(".chat-older .form-error").textContent, "The agent is busy: try again.");
  assert.equal(feed.querySelector(".chat-older .form-error").getAttribute("role"), "alert");
  assert.equal(document.activeElement, older(), "the focus stays on it");
  // Read at last: its start shows the conversation it continues, and the focus goes to the
  // conversation, the button gone.
  routes[`GET ${path}?before=20`] = () => page(20);
  await fire(older(), "click");
  await tick();
  assert.equal(P.chat.thread.turns.length, 60);
  assert.equal(older(), null);
  assert.equal(document.activeElement, feed);
  assert.equal(feed.querySelectorAll(".ask-question")[0].textContent, "m0");
  assert.equal(feed.querySelector(".chat-continued").textContent,
    "Continued from “Summarize our week”, which reached its size limit.");

  // Renamed (as pinned, archived or brought back), the agent answers with the latest page: the
  // older ones read stay, and nothing is read again. Told it changed, it reads the latest page
  // alone, the older ones kept.
  since = requests.length;
  sandbox.chatChanged(page(120, "Renamed").body);
  assert.equal(P.chat.thread.turns.length, 60, "no older turn dropped");
  assert.equal(P.chat.thread.conversation.title, "Renamed");
  assert.equal(P.chatList.conversations.find((c) => c.id === "c9").messages, 120, "the list counts all of it");
  sandbox.onChatsEvent({ type: "chats", conversation: "c9" });
  await tick();
  assert.deepEqual(requests.slice(since).map((r) => r.path).filter((p) => p.startsWith(path)), [path]);
  assert.equal(P.chat.thread.turns.length, 60);
  assert.equal(P.chat.thread.conversation.more, false);

  // The link opens the conversation it continues.
  await fire($("#ask-continued"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c8");
  assert.match(askFeed(), /Summarize our week/);

  // Read again (told it changed) while an older page is read, it keeps that page once both are
  // read, though the latest page came after it.
  await sandbox.chatOpenAsk("c9");
  await tick();
  assert.equal(P.chat.thread.turns.length, 25);
  let release;
  gate = new Promise((resolve) => { release = resolve; });
  const earlier = sandbox.chatLoadOlder(P.chat.thread);
  const again = sandbox.chatReloadThread();
  release();
  await Promise.all([earlier, again]);
  gate = Promise.resolve();
  await tick();
  assert.equal(P.chat.thread.turns.length, 50, "the older page read meanwhile stays");
  assert.equal(older().textContent, "Show earlier messages (20 more)");

  // A private chat reads its older messages the same way.
  const alice = Array.from({ length: 60 }, (_, seq) => ({
    id: mid(500 + seq), seq, role: seq % 2 ? "peer" : "owner", text: `p${seq}`, at_ms: 4000 + seq, ...(seq % 2 ? { by: ALICE } : {}),
  }));
  const privatePath = "/api/chat/conversations/c10";
  const privatePage = (end) => ({
    body: { ...conversation("c10", "Lunch, again", privately(ALICE), alice.slice(Math.max(0, end - 50), end)), more: end > 50, message_count: 60 },
  });
  routes = { [`GET ${privatePath}`]: () => privatePage(60), [`GET ${privatePath}?before=10`]: () => privatePage(10) };
  sandbox.chatReopen(privatePage(60).body);
  await tick();
  const shown = () => $("#private-feed").querySelectorAll(".md").map((m) => m.textContent);
  assert.equal(shown().length, 50);
  assert.equal($("#private-older").textContent, "Show earlier messages (10 more)");
  await fire($("#private-older"), "click");
  await tick();
  assert.deepEqual(shown(), alice.map((m) => m.text));
  assert.equal($("#private-older"), null);
  routes = {};
  sandbox.chooseChat("ask");
  sandbox.resetAskConversation();
}

async function receiptCases() {
  // Under each answer, its Context chip: what went with its question, by name, with why, the
  // tokens of each part and the budget; none under one asked before receipts were kept.
  const ids = Array.from({ length: 8 }, (_, n) => mid(700 + n));
  const named = (seq, question) => ({ id: ids[seq], seq, question });
  const receipt = (answer, question, task, more) => ({
    answer, question, task, at_ms: 5000, tokens: { context: 0, question: 6, attachments: 0 },
    budget: { tokens: 8000, from: "fallback" }, rung: "whole", used: [], withheld: [], ...more,
  });
  server.atHand.push(conversation("c11", "Why does the build fail?", ask("local", "this agent"), [
    { id: ids[0], seq: 0, role: "owner", text: "Before receipts", at_ms: 5000, task: 60 },
    { id: ids[1], seq: 1, role: "answer", text: "An old answer.", at_ms: 5001, task: 60, by: "local" },
    { id: ids[2], seq: 2, role: "owner", text: "Why does the build fail?", at_ms: 5002, task: 61 },
    { id: ids[3], seq: 3, role: "answer", text: "A missing feature flag.", at_ms: 5003, task: 61, by: "local",
      receipt: receipt(ids[3], ids[2], 61, {
        withheld: [{ part: "turn", ids: ids.slice(0, 2), why: "labels", labels: ["Confidential"] }],
        shown: { used: [], withheld: [{ part: "turn", turn: named(0, "Before receipts"), why: "labels", labels: ["Confidential"] }] },
      }) },
    { id: ids[4], seq: 4, role: "owner", text: "And on Windows?", at_ms: 5004, task: 62 },
    { id: ids[5], seq: 5, role: "answer", text: "The path separator.", at_ms: 5005, task: 62, by: "local",
      receipt: receipt(ids[5], ids[4], 62, {
        budget: { tokens: 20000, window: 128000, from: "cap" }, tokens: { context: 1234, question: 4, attachments: 120 },
        rung: "left_out", used: [{ part: "turn", ids: ids.slice(2, 4), tokens: 1234 }],
        withheld: [{ part: "turn", ids: ids.slice(0, 2), why: "room" }],
        shown: {
          used: [{ part: "turn", turn: named(2, "Why does the build fail?"), tokens: 1234 }],
          withheld: [{ part: "turn", turn: named(0, "Before receipts"), why: "room" }],
        },
      }) },
    { id: ids[6], seq: 6, role: "owner", text: "And on macOS?", at_ms: 5006, task: 63 },
    { id: ids[7], seq: 7, role: "answer", text: "This question couldn't be answered.", at_ms: 5007, task: 63, by: "local", ended: "failed",
      receipt: receipt(ids[7], ids[6], 63, {
        budget: { tokens: 20000, window: 32000, from: "window" }, rung: "cut",
        used: [{ part: "turn", ids: ids.slice(4, 6), tokens: 900, cut: true }],
        withheld: [{ part: "turn", ids: ids.slice(2, 4), why: "follow_ups_off" }],
        shown: {
          used: [{ part: "turn", turn: named(4, "And on Windows?"), tokens: 900, cut: true }],
          withheld: [{ part: "turn", turn: named(2, "Why does the build fail?"), why: "follow_ups_off" }],
        },
      }) },
  ]));
  await sandbox.chatOpenAsk("c11");
  await tick();
  const turns = $("#ask-feed").querySelectorAll(".ask-turn");
  assert.equal(turns[0].querySelector(".ask-context"), null, "asked before receipts were kept");
  const chip = (answer) => $(`#ask-context-${answer}`);
  const panel = (answer) => $(`#ask-receipt-${answer}`);
  assert.equal(chip(ids[3]).textContent, "Context: 1 withheld");
  assert.equal(chip(ids[5]).textContent, "Context: 1 used, 1 withheld");
  assert.equal(chip(ids[7]).textContent, "Context: 1 used, 1 withheld", "a question that got no answer has one too");
  assert.match(chip(ids[5]).className, /(^| )chip( |$)/, "the page's chip");
  assert.equal(chip(ids[5]).localName, "button");
  assert.equal(chip(ids[5]).getAttribute("aria-expanded"), "false");
  assert.equal(chip(ids[5]).getAttribute("aria-controls"), `ask-receipt-${ids[5]}`);
  assert.ok(panel(ids[5]).hidden);

  // Opened, it lists the receipt, each turn by its question.
  await fire(chip(ids[5]), "click");
  assert.equal(chip(ids[5]).getAttribute("aria-expanded"), "true");
  assert.ok(!panel(ids[5]).hidden);
  const lines = (answer) => panel(answer).children.filter((n) => n.localName === "p").map((p) => p.textContent);
  assert.deepEqual(lines(ids[5]), [
    "What went with the question",
    "Budget: 20,000 tokens, your limit (the model window is 128,000 tokens).",
    "Tokens: context 1,234, question 4, attachments 120.",
    "Older turns were left out for room; the latest that fit went whole.",
    "Used", "Withheld",
    "The receipt keeps no words: these are the conversation's and its memory's, as this page last read them.",
  ]);
  const items = (answer) => panel(answer).querySelectorAll("li").map((li) => li.textContent);
  assert.deepEqual(items(ids[5]), [
    "Turn · 1,234 tokens: “Why does the build fail?”",
    "Turn · no room was left for it in the budget: “Before receipts”",
  ]);
  await fire(chip(ids[3]), "click");
  assert.deepEqual(lines(ids[3]).slice(1, 4), [
    "Budget: 8,000 tokens: the model window isn't known.", "Tokens: context 0, question 6.", "No earlier turn went with the question.",
  ]);
  assert.deepEqual(items(ids[3]), ["Turn · its sensitivity labels aren't allowed: Confidential: “Before receipts”"]);
  await fire(chip(ids[7]), "click");
  assert.deepEqual(lines(ids[7]).slice(1, 4), [
    "Budget: 20,000 tokens: the model window of 32,000 tokens, less room for the answer and instructions.",
    "Tokens: context 0, question 6.", "Not even the latest turn fit whole: its answer was cut to fit.",
  ]);
  assert.deepEqual(items(ids[7]), [
    "Turn · 900 tokens · cut to fit: “And on Windows?”",
    "Turn · you turned off carrying this peer's turns to its follow-ups: “Why does the build fail?”",
  ]);

  // Open stays open as the conversation is drawn again; Escape closes it, the focus on its chip.
  sandbox.renderAskConversation();
  assert.ok(!panel(ids[5]).hidden);
  assert.equal(chip(ids[5]).getAttribute("aria-expanded"), "true");
  await fire(panel(ids[5]).querySelector("li button"), "keydown", { key: "Escape" });
  assert.ok(panel(ids[5]).hidden);
  assert.equal(chip(ids[5]).getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, chip(ids[5]));
  await fire(chip(ids[3]), "click");
  await fire(chip(ids[7]), "click");
}

async function namedReceiptCases() {
  // #3687: a receipt lists each thing once, a memory item by its words and a turn by its question,
  // as links to the turn; what is gone, summed or withheld says so in words, and no id shows.
  const id = (seq) => mid(2000 + seq);
  const turn = (seq, more) => ({ id: id(seq), seq, question: `What about part ${seq}?`, ...more });
  const item = (n, kind, text, cites, status = "active") => ({ id: `i${n}`, kind, text, status, cites });
  const messages = Array.from({ length: 60 }, (_, seq) => ({
    id: id(seq), seq, role: seq % 2 ? "answer" : "owner", text: seq % 2 ? `Answer ${seq}.` : `What about part ${seq}?`,
    at_ms: 6000 + seq, task: 2000 + Math.floor(seq / 2), ...(seq % 2 ? { by: "local" } : {}),
  }));
  const answer = id(59);
  messages[59].receipt = {
    answer, question: id(58), task: 2029, at_ms: 6059, tokens: { context: 1292, question: 6, attachments: 0 },
    budget: { tokens: 8000, from: "fallback" }, rung: "cut",
    // As kept: the summed turns are withheld here, and one is used by a passage too, as is one left
    // out for room.
    used: [
      { part: "pinned", ids: ["i1"], tokens: 12 }, { part: "summary", ids: ["i2", "i3", "i4", "i5"], tokens: 300 },
      { part: "excerpt", ids: [id(9)], tokens: 40 }, { part: "excerpt", ids: [id(13)], tokens: 80 },
      { part: "turn", ids: [id(56), id(57)], tokens: 900, cut: true },
    ],
    withheld: [
      { part: "turn", ids: [id(14), id(15)], why: "labels", labels: ["Confidential", "Secret"] },
      { part: "turn", ids: [id(16), id(17)], why: "m365" }, { part: "turn", ids: [id(92), id(93)], why: "responder" },
      { part: "pinned", ids: ["i6"], why: "room" },
      ...[6, 8, 90].map((seq) => ({ part: "turn", ids: [id(seq), id(seq + 1)], why: "summarized" })),
      ...[12, 18].map((seq) => ({ part: "turn", ids: [id(seq), id(seq + 1)], why: "room" })),
    ],
    shown: {
      used: [
        { part: "pinned", items: [item(1, "fact", "Alice owns the launch budget.", [{ id: id(4), seq: 4, role: "owner" }])], tokens: 12 },
        { part: "summary", tokens: 300, items: [
          item(2, "decision", "Ship in May.", [{ id: id(21), seq: 21, role: "answer" }]),
          { id: "i3", gone: true },
          item(4, "instruction", "Answer in French.", [{ id: id(94) }, { id: id(22), seq: 22, role: "owner" }], "forgotten"),
          item(5, "goal", "Cut the build time.", [{ id: id(94) }]),
        ] },
        { part: "turn", turn: turn(6), summed: true },
        { part: "turn", turn: { id: id(90), deleted: true }, summed: true },
        { part: "excerpt", turn: turn(8), tokens: 40, summed: true },
        { part: "excerpt", turn: turn(12), tokens: 80, why: "room" },
        { part: "turn", turn: turn(56), tokens: 900, cut: true },
      ],
      withheld: [
        { part: "turn", turn: turn(14), why: "labels", labels: ["Confidential", "Secret"] },
        { part: "turn", turn: turn(16, { answer_deleted: true }), why: "m365" },
        { part: "turn", turn: { id: id(92), deleted: true }, why: "responder" },
        { part: "pinned", items: [item(6, "step", "Tell the press.", [{ id: id(24), seq: 24, role: "owner" }])], why: "room" },
        { part: "turn", turn: turn(18), why: "room" },
      ],
    },
  };
  const path = "/api/chat/conversations/c12";
  const page = (end) => ({ body: {
    ...conversation("c12", "The launch", ask("local", "this agent"), messages.slice(Math.max(0, end - 50), end)),
    more: end > 50, message_count: 60,
  } });
  routes = { [`GET ${path}`]: () => page(60), [`GET ${path}?before=10`]: () => page(10) };
  await sandbox.chatOpenAsk("c12");
  await tick();
  assert.ok(!P.chat.memory.open, "What it remembers is closed");

  const chip = () => $(`#ask-context-${answer}`);
  const panel = () => $(`#ask-receipt-${answer}`);
  assert.equal(chip().textContent, "Context: 7 used, 5 withheld", "it counts what the receipt lists");
  await fire(chip(), "click");
  const [used, withheld] = panel().children.filter((n) => n.localName === "ul");
  const [pinned, sum, ...turns] = used.children;
  assert.equal(pinned.textContent, "Pinned item · 12 tokens: Fact: Alice owns the launch budget.");
  assert.match(sum.textContent, /^Memory's sum · 300 tokens: Decision: /);
  assert.deepEqual(sum.querySelectorAll("li").map((li) => li.textContent), [
    "Decision: Ship in May.", "an item the memory no longer holds",
    "Instruction: Answer in French. (you forgot it since)", "Goal: Cut the build time.",
  ]);
  assert.deepEqual(turns.map((li) => li.textContent), [
    "Turn · as part of the memory's sum: “What about part 6?”",
    "Turn · as part of the memory's sum: a deleted message",
    "Excerpt · 40 tokens · as part of the memory's sum: “What about part 8?”",
    "Excerpt · 80 tokens · the rest stayed out: no room was left for it in the budget: “What about part 12?”",
    "Turn · 900 tokens · cut to fit: “What about part 56?”",
  ]);
  assert.deepEqual(withheld.children.map((li) => li.textContent), [
    "Turn · its sensitivity labels aren't allowed: Confidential, Secret: “What about part 14?”",
    "Turn · another responder answered it with Microsoft 365 content · its answer was deleted: “What about part 16?”",
    "Turn · another responder answered it: a deleted message",
    "Pinned item · no room was left for it in the budget: Step: Tell the press.",
    "Turn · no room was left for it in the budget: “What about part 18?”",
  ]);
  // What the conversation still holds is a link; a deleted message, or an item without one, isn't.
  const links = () => panel().querySelectorAll("button");
  assert.deepEqual(links().map((b) => b.textContent), [
    "Fact: Alice owns the launch budget.", "Decision: Ship in May.", "Instruction: Answer in French.",
    ...[6, 8, 12, 56, 14, 16].map((seq) => `“What about part ${seq}?”`), "Step: Tell the press.", "“What about part 18?”",
  ]);
  for (const node of [chip(), panel(), ...panel().querySelectorAll("*")]) {
    for (const said of [node.textContent, node.getAttribute("title"), node.getAttribute("aria-label")]) {
      assert.doesNotMatch(said ?? "", /\bi\d+\b|[0-7][0-9A-HJKMNP-TV-Z]{25}/, "no raw id");
    }
  }

  // Drawn again, the focus stays on its link. A link reads the older messages its turn is among,
  // then frames and focuses the turn, though What it remembers is closed.
  const link = (words) => links().find((b) => b.textContent === words);
  const framed = () => $("#ask-feed").querySelectorAll("[data-cited]").map((n) => n.id);
  link("Fact: Alice owns the launch budget.").focus();
  sandbox.renderAskConversation();
  assert.equal(document.activeElement, link("Fact: Alice owns the launch budget."));
  const since = requests.length;
  await fire(document.activeElement, "click");
  await tick();
  assert.deepEqual(requests.slice(since).map((r) => r.path), [`${path}?before=10`]);
  assert.equal(document.activeElement.id, "ask-turn-2002");
  assert.equal(document.activeElement.getAttribute("tabindex"), "-1", "it can take the focus");
  assert.deepEqual(framed(), ["ask-turn-2002"]);
  // An item's first message is deleted: its link shows the next one the conversation holds.
  await fire(link("Instruction: Answer in French."), "click");
  await tick();
  assert.deepEqual(framed(), ["ask-turn-2011"]);
  await fire(link("“What about part 14?”"), "click");
  await tick();
  assert.equal(document.activeElement.id, "ask-turn-2007");
  assert.deepEqual(framed(), ["ask-turn-2007"]);

  // Closed with Escape, the focus is back on the chip and the turn loses its frame.
  link("“What about part 14?”").focus();
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(panel().hidden);
  assert.equal(document.activeElement, chip());
  assert.deepEqual(framed(), []);

  // What it remembers, opened over an open receipt, keeps the turn framed, and so does the panel
  // alone; once both are closed, a receipt opened later doesn't frame it again.
  routes[`GET ${path}/memory`] = () => ({ body: { state: "kept", items: [], forgotten: [], corrections: [] } });
  await fire(chip(), "click");
  await fire(link("“What about part 14?”"), "click");
  await tick();
  sandbox.chatMemoryToggle();
  await tick();
  assert.deepEqual(framed(), ["ask-turn-2007"]);
  await fire(chip(), "click");
  sandbox.renderAskConversation();
  assert.deepEqual(framed(), ["ask-turn-2007"]);
  sandbox.chatMemoryToggle();
  assert.deepEqual(framed(), []);
  await fire(chip(), "click");
  sandbox.renderAskConversation();
  assert.deepEqual(framed(), []);

  // The panel counts as open while it is still read: closing the receipt meanwhile keeps the frame.
  sandbox.chatMemoryReset(null);
  await fire(link("“What about part 14?”"), "click");
  await tick();
  let read;
  gate = new Promise((resolve) => { read = resolve; });
  sandbox.chatMemoryToggle();
  await fire(chip(), "click");
  assert.equal(P.chat.memory.panel, null, "still read");
  assert.deepEqual(framed(), ["ask-turn-2007"]);
  sandbox.renderAskConversation();
  assert.deepEqual(framed(), ["ask-turn-2007"]);
  read();
  gate = Promise.resolve();
  await tick();
  assert.ok(P.chat.memory.panel);
  assert.deepEqual(framed(), ["ask-turn-2007"]);
  sandbox.chatMemoryToggle();
  assert.deepEqual(framed(), []);

  // An item cites the answer the page read starts with, its question on the page before: its link
  // reads that page, and shows the turn.
  sandbox.resetAskConversation();
  const cut = (from, to) => ({ body: { ...page(60).body, messages: messages.slice(from, to), more: from > 0 } });
  routes = { [`GET ${path}`]: () => cut(21, 60), [`GET ${path}?before=21`]: () => cut(11, 21) };
  await sandbox.chatOpenAsk("c12");
  await tick();
  if (panel().hidden) await fire(chip(), "click");
  const split = requests.length;
  await fire(link("Decision: Ship in May."), "click");
  await tick();
  assert.deepEqual(requests.slice(split).map((r) => r.path), [`${path}?before=21`], "only the page it needs");
  assert.equal(document.activeElement.id, "ask-turn-2010");
  assert.deepEqual(framed(), ["ask-turn-2010"]);
  await fire(chip(), "click");
  routes = {};
  sandbox.resetAskConversation();
}

async function questionIdCases() {
  // Each question gets a ULID when it is written. Sent again after a failure (which may have
  // reached the agent), it goes with the same id; the agent, which kept it, answers that it was
  // sent already, and it shows once, the box cleared.
  $("#chat-lookup").checked = false;
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  const input = $("#chat-input");
  const text = "Does it fail on Linux?";
  routes = { "POST /api/chat/ask": () => ({ status: 502, body: { error: "The agent can't be reached" } }) };
  input.value = text;
  await sandbox.submitComposer();
  assert.equal($("#chat-error").textContent, "The agent can't be reached");
  assert.equal(input.value, text, "what was typed stays");
  const first = asked().at(-1).question_id;
  assert.match(first, ULID);
  // It reached the agent after all, which kept it in the conversation.
  server.find("c11").messages.push({ id: first, seq: 8, role: "owner", text, at_ms: 5008, task: 64 });
  routes = {
    "POST /api/chat/ask": () => ({
      status: 409, body: { error: "This question was sent already: its answer shows in its conversation.", conversation: "c11", task: 64 },
    }),
  };
  const before = requests.length;
  await sandbox.submitComposer();
  await tick();
  assert.equal(asked().at(-1).question_id, first, "a retry sends the same id");
  assert.equal(asked().at(-1).conversation, "c11");
  assert.ok(requests.slice(before).some((r) => r.path === "/api/chat/conversations/c11"), "the conversation is read again");
  assert.equal($("#chat-error").textContent, "");
  assert.equal(input.value, "");
  assert.deepEqual($("#ask-feed").querySelectorAll(".ask-question").filter((q) => q.textContent === text).length, 1);

  // Another question gets another id.
  routes = { "POST /api/chat/ask": () => ({ status: 400, body: { error: "Refused." } }) };
  input.value = "And on BSD?";
  await sandbox.submitComposer();
  const next = asked().at(-1).question_id;
  assert.match(next, ULID);
  assert.notEqual(next, first);
  // The same words to another responder are another question, with another id.
  $("#chat-responder").value = `${BUILDER}:copilot`;
  await fire($("#chat-responder"), "change");
  await sandbox.submitComposer();
  const other = asked().at(-1);
  assert.equal(other.target, BUILDER);
  assert.match(other.question_id, ULID);
  assert.notEqual(other.question_id, next, "asked of another responder");
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  input.value = "";
  $("#chat-error").textContent = "";

  // Try again asks once more with a new id, even when the same words to the same responder just
  // failed to send: their id may be kept already, and the agent would refuse it as sent.
  const m365 = { target: "workiq", name: "Microsoft 365 Copilot" };
  await sandbox.askWorkiq(m365, "And on BSD?");
  const failed = asked().at(-1).question_id;
  sandbox.retryWorkiqAsk({ ...m365, task: { prompt: "And on BSD?" } });
  await tick();
  const retried = asked().at(-1);
  assert.equal(retried.prompt, "And on BSD?");
  assert.match(retried.question_id, ULID);
  assert.notEqual(retried.question_id, failed, "Try again isn't a resend");
  $("#chat-error").textContent = "";

  // A question shown while it is sent (as Microsoft 365's), which the conversation brings back
  // kept before the send answers (as after another tab asked it), shows once.
  const thread = P.chat.thread;
  thread.turns.push({ task: { id: null, prompt: "Who moved it?", status: "running", started_ms: 1, workiq: true }, name: "Microsoft 365 Copilot", target: "workiq", question: mid(800) });
  const kept = structuredClone(server.find("c11"));
  kept.messages.push({ id: mid(800), seq: 9, role: "owner", text: "Who moved it?", at_ms: 5009, task: 65 });
  sandbox.askThreadFrom(thread, kept);
  assert.equal(thread.turns.filter((t) => t.task.prompt === "Who moved it?").length, 1);
  routes = {};
  sandbox.resetAskConversation();
}

async function contextLimitCases() {
  // Settings › Data and retention sets the context's limit: 32,000 tokens unless set.
  await sandbox.loadChatSettings();
  const [field, save, cancel] = ["tokens", "save", "cancel"].map((k) => $(`#chat-context-${k}`));
  assert.equal(field.value, "32000");
  assert.ok(!field.disabled && save.disabled && cancel.disabled);
  assert.equal($('label[for="chat-context-tokens"]').textContent, "Most tokens of earlier turns");
  assert.deepEqual(field.getAttribute("aria-describedby").split(" "), ["chat-context-hint", "chat-context-error"]);
  const form = $("#chat-context-form");
  assert.deepEqual(form.querySelector(".form-actions").children.map((b) => b.textContent), ["Cancel", "Save limit"]);
  const posts = () => requests.filter((r) => r.method === "POST" && r.path === "/api/chat/settings").map((r) => r.body);
  const saved = posts().length;

  // Out of range: refused under the field, which keeps it.
  field.value = "500";
  await fire(field, "input");
  assert.ok(!save.disabled && !cancel.disabled);
  await fire(form, "submit");
  assert.equal($("#chat-context-error").textContent, "Enter a whole number of tokens from 1,000 to 1,000,000.");
  assert.equal(field.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, field);
  assert.equal(field.value, "500");
  assert.equal(posts().length, saved);

  // Saved: while it saves its button says so; then the form shows the limit saved.
  field.value = "50000";
  await fire(field, "input");
  assert.equal($("#chat-context-error").textContent, "");
  assert.equal(field.getAttribute("aria-invalid"), null);
  routes = {
    "POST /api/chat/settings": (r) => {
      server.settings = { ...server.settings, ...r.body };
      return { body: { settings: server.settings, limits: server.limits, deleted: [] } };
    },
  };
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  const saving = fire(form, "submit");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(save.textContent, "Saving…");
  assert.ok(save.disabled && field.disabled);
  open();
  await saving;
  gate = Promise.resolve();
  assert.deepEqual(posts().slice(saved), [{ context_tokens: 50000 }]);
  assert.equal(toasts.at(-1), "Context limit saved: 50,000 tokens");
  assert.equal(field.value, "50000");
  assert.ok(save.disabled && cancel.disabled);

  // The agent's refusal shows in its words, keeping what was typed; Cancel shows what is saved.
  routes = { "POST /api/chat/settings": () => ({ status: 400, body: { error: "the context limit must be from 1000 to 1000000 tokens, not 2000" } }) };
  field.value = "2000";
  await fire(field, "input");
  await fire(form, "submit");
  assert.equal($("#chat-context-error").textContent, "the context limit must be from 1000 to 1000000 tokens, not 2000");
  assert.equal(field.value, "2000");
  await fire(cancel, "click");
  assert.equal(field.value, "50000");
  assert.equal($("#chat-context-error").textContent, "");
  assert.ok(save.disabled);
  routes = {};
}

(async () => {
  layoutCases();
  await listCases();
  await askCases();
  await m365Cases();
  await newCases();
  await privateCases();
  await renameCases();
  await pinCases();
  await archiveCases();
  await deleteCases();
  await searchCases();
  await liveCases();
  await retentionCases();
  await followUpCases();
  await pagingCases();
  await namedReceiptCases();
  await receiptCases();
  await questionIdCases();
  await contextLimitCases();
  console.log("ok: the chat's kept conversations are listed beside it latest activity first, open at their latest page (older ones as they are scrolled up, and the conversation they continue) and go on, start anew, rename, pin, archive and restore, delete with an undo, search, say what a follow-up to a peer's agent carries, quote an answer in the question, show each answer's receipt under a Context chip by names that link to its turns, send each question once with its id, and keep their retention and context limit");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
