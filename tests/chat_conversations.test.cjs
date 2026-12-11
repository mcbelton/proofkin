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
  document, Node, HTMLElement: Element, console, btoa,
  signIn: Promise.resolve(), authLost: false, token: "token", composerBusy: false, tracker: null,
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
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
  statement("const chatList ="), statement("const CHAT_BUSY ="), statement("const CHAT_UNDO_MS ="), statement("const ICONS ="));
for (const file of ["chat-audience.js", "m365.js", "models.js"]) vm.runInContext(read(file), sandbox, { filename: file });
const $$ = (selector) => document.querySelectorAll(selector);
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  async loadWorkiq() {}, chatRefs: () => ({}),
  avatar: () => sandbox.el("span", { class: "avatar" }),
  renderMarkdown: (text) => sandbox.el("div", { class: "md", text }),
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }) },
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
mount(index, "dialog", 'id="confirm-dialog"');
sandbox.initChatList();
// app.js's own wiring of the conversation picker and the responder (checked against init below).
$("#chat-conversation").addEventListener("change", (change) => sandbox.chooseChat(change.target.value));
$("#chat-responder").addEventListener("change", () => sandbox.updateChatAudience());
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
  assert.equal(list.querySelector('a[href="#settings/data"]').textContent, "Change how long conversations are kept");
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
  assert.equal(audience(), "Follow-ups include your last 6 turns with builder-one. Its answer shows here and under Tasks.");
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
  assert.deepEqual(asked().at(-1), {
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
  // and a peer that answered none of them gets only the question, as the line under the box
  // says, with how to bring an answer along (#2061).
  sandbox.syncChatWorkiq();
  await tick();
  await fire(row("c3").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c3");
  assert.equal($("#chat-responder").value, "workiq");
  assert.match(askFeed(), /The launch moved to May\.SourcesLaunch planResults withheld by Work IQ: 1\./);
  assert.match(askFeed(), /Who moved it\?Microsoft 365 Copilot \(Work IQ\)Asking Microsoft 365 Copilot… 1sStop$/);
  assert.equal(audience(), "Uses your Work IQ sign-in. Follow-ups include recent turns until you start a new conversation. No peer receives them.");
  assert.equal($("#send-btn").disabled, true, "Microsoft 365 answers one question at a time");
  $("#chat-responder").value = `${BUILDER}:copilot`;
  await fire($("#chat-responder"), "change");
  assert.equal(audience(), "builder-one gets only your question: the earlier turns came from Microsoft 365. To bring an answer along, use Quote in question under it.");
  assert.deepEqual($("#chat-audience").querySelectorAll(".whole-word").map((w) => w.textContent), ["builder-one"]);
  assert.equal($("#send-btn").disabled, false);
  // This agent's own model isn't a peer: it gets the question alone too, as any responder does.
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  assert.equal(audience(), "Send only your question to This agent. Its answer shows here and under Tasks.");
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
  // A message goes on in it; the feed shows it as the agent keeps it.
  routes = {
    "POST /api/private-chat": (r) => {
      server.find("c2").messages.push({ role: "owner", text: r.body.text, at_ms: 900 });
      return { body: { sent: 1, item: { id: 1, ts: 900, from: ME, members: [ME, ALICE], text: r.body.text, conversation: "c2" } } };
    },
  };
  $("#chat-input").value = "12:30 works.";
  await sandbox.submitComposer();
  await tick();
  assert.deepEqual(requests.filter((r) => r.path === "/api/private-chat").at(-1).body, { text: "12:30 works.", recipients: [ALICE] });
  assert.deepEqual($("#private-feed").querySelectorAll(".md").map((m) => m.textContent), ["Lunch at noon?", "Sure, 12:30?", "12:30 works."]);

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
  assert.ok(row("c1").querySelectorAll("button").find((b) => b.textContent === "Saving…")?.disabled, "Save title says Saving…");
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
  assert.equal(audience(), "Follow-ups include your last 6 turns with builder-one. Its answer shows here and under Tasks.");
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

  // Saving one that deletes conversations now asks first; Cancel saves nothing.
  days.value = "30";
  await fire(days, "input");
  const posts = () => requests.filter((r) => r.method === "POST" && r.path === "/api/chat/settings");
  let saving = fire($("#chat-retention-form"), "submit");
  await tick();
  assert.ok($("#confirm-dialog").open);
  assert.equal($("#confirm-h").textContent, "Delete 2 chat conversations now?");
  assert.match($("#confirm-body").textContent, /archived or untouched for 30 days.*2 conversations now.*10 minutes/);
  assert.equal($("#confirm-ok").textContent, "Save retention");
  $("#confirm-dialog").close();
  await saving;
  assert.deepEqual(posts(), []);

  // Confirmed: saved; the conversations it deleted leave the list, and one Undo brings them back.
  routes["POST /api/chat/settings"] = (r) => {
    server.settings = { retention_days: r.body.retention_days };
    server.atHand = server.atHand.filter((c) => !["c3", "c6"].includes(c.id));
    return { body: { settings: server.settings, limits: server.limits, deleted: ["c3", "c6"] } };
  };
  saving = fire($("#chat-retention-form"), "submit");
  await tick();
  $("#confirm-dialog").returnValue = "ok";
  $("#confirm-dialog").close();
  await saving;
  await tick();
  assert.deepEqual(posts().map((r) => r.body), [{ retention_days: 30 }]);
  assert.equal(toasts.at(-1), "Retention saved: 2 conversations deleted, which Undo in the list of conversations brings back");
  assert.ok(on.checked && days.value === "30" && save.disabled, "the form shows what is saved");
  assert.equal($("#chat-retention-due").textContent, "");
  assert.equal(row("c3"), null);
  assert.equal($("#chat-undo").querySelector("span").textContent, "2 conversations deleted by the retention: you can bring them back for 10 minutes.");
  assert.match($("#chat-kept").textContent, /Each is deleted once it has been archived or untouched for 30 days, unless it is pinned\.$/);
  routes = {
    "POST /api/chat/conversations/c3/undelete": () => ({ body: { ...full(server.find("c3") ?? conversation("c3", "What changed in the launch plan?", ask("workiq", "Microsoft 365 Copilot"), [])), archived: null } }),
    "POST /api/chat/conversations/c6/undelete": () => ({ body: { ...full(conversation("c6", "Is the release branch green?", ask(BUILDER, "builder-one"), [])), archived: null } }),
  };
  await fire($("#chat-undo").querySelector("button"), "click");
  await tick();
  assert.equal(toasts.at(-1), "2 conversations brought back");
  assert.equal($("#chat-undo").textContent, "");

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
  // #2061: the line under the box says what a follow-up to a peer's agent carries. It answered
  // here: its own turns go, not Microsoft 365's, and the line says how to bring an answer along.
  server.atHand.push(
    conversation("c7", "Analyze the TruGreen mail", ask(BUILDER, "builder-one"), [
      { role: "owner", text: "Analyze the TruGreen mail", at_ms: 2000, task: 41 },
      { role: "answer", text: "The mail asks for a sync on Friday.\n\nSunrise wants a reply.", at_ms: 2010, task: 41,
        by: "workiq", m365: true, account: "acct" },
      { role: "owner", text: "Draft a reply to it", at_ms: 2020, task: 42 },
      { role: "answer", text: "Friday works for us.", at_ms: 2030, task: 42, by: BUILDER },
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
  assert.equal(audience(),
    "Follow-ups include your last 6 turns with builder-one, not the turns from Microsoft 365. To bring an answer along, use Quote in question under it.");
  // Turned off on the allowlist, it gets only the question.
  const builder = sandbox.state.trusted.find((t) => t.id === BUILDER);
  builder.follow_ups = false;
  sandbox.updateChatAudience();
  assert.equal(audience(),
    "builder-one gets only your question: on the allowlist, its follow-ups don't carry this conversation's turns. To bring an answer along, use Quote in question under it.");
  delete builder.follow_ups;
  // This agent's model gets the question alone.
  $("#chat-responder").value = "local:copilot";
  await fire($("#chat-responder"), "change");
  assert.equal(audience(), "Send only your question to This agent. Its answer shows here and under Tasks.");

  // Quote in question copies an answer into the box as a quote, after what is typed there, and
  // leaves the caret in the box.
  const input = $("#chat-input");
  input.value = "";
  await fire($("#ask-quote-41"), "click");
  assert.equal(input.value, "> The mail asks for a sync on Friday.\n>\n> Sunrise wants a reply.\n\n");
  assert.equal(document.activeElement, input);
  assert.equal($("#ask-quote-41").textContent, "Quote in question");
  assert.equal($("#ask-quote-41").getAttribute("title"), "Copy this answer into the question box, as a quote");
  input.value = "Turn that into a reply";
  await fire($("#ask-quote-42"), "click");
  assert.equal(input.value, "Turn that into a reply\n\n> Friday works for us.\n\n");
  input.value = "";

  // A peer that answered nothing here, where other responders did: the question alone.
  await fire(row("c8").querySelector(".chat-item-open"), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c8");
  $("#chat-responder").value = `${BUILDER}:copilot`;
  await fire($("#chat-responder"), "change");
  assert.equal(audience(),
    "builder-one gets only your question: other responders answered the earlier turns. To bring an answer along, use Quote in question under it.");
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
  console.log("ok: the chat's kept conversations are listed beside it latest activity first, open whole and go on, start anew, rename, pin, archive and restore, delete with an undo, search, say what a follow-up to a peer's agent carries, quote an answer in the question, and keep their retention");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
