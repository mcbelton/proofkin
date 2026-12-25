// Cases for what a conversation remembers (#2067, ui/app/23-chat-memory.js), run by tests/ui.rs:
// the panel "What this conversation remembers" beside an Ask an agent conversation, shown and
// hidden with What it remembers (this browser keeps the choice, hidden at first, and nothing is
// read while it is hidden); its items, each with its kind, what was done to it and the turns it
// comes from, which show that turn in the conversation, older pages read first; Edit, Pin, Forget
// with Restore, and the forgotten items; Mark as correction under each answer while it shows, and
// the items an update changed once it ends; Keep this, only on the owner's click, to a knowledge
// topic or their decisions, and the items offered at the end of a long conversation, none kept on
// its own; its empty, loading and error states. The page is ui/index.html's markup and app.js's
// own code on the small fake page of tests/fake-page.cjs, the agent played by a fake fetch that
// answers the panel's routes as src/ui/chat_memory.rs does, and timers the cases run themselves.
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
const ME = "a".repeat(64);
const BUILDER = "1".repeat(64);
const ALICE = "2".repeat(64);
const ask = (target, name) => ({ kind: "ask", target, name });
/** A turn's messages: the owner's question `q` and the answer `a`, as message `n` of the
 * conversation and the next (its ids Q<n> and A<n+1>), asked as task `task`. */
const turn = (n, task, q, a, more = {}) => [
  { id: `Q${n}`, seq: n, role: "owner", text: q, at_ms: 100 + n, task },
  { id: `A${n + 1}`, seq: n + 1, role: "answer", text: a, at_ms: 101 + n, task, by: BUILDER, ...more },
];
const conversation = (id, title, withWhom, messages, more = {}) => ({
  id, title, named_by: "answer", with: withWhom, created_ms: 10, updated_ms: 10, messages, ...more,
});
// A long conversation, read a page at a time: its latest 20 messages first.
const longTurns = Array.from({ length: 22 }, (_, i) => turn(2 * i, 40 + i, `Step ${i + 1} of the rollout?`, `Do step ${i + 1} next.`)).flat();
const server = {
  settings: { retention_days: null, memory_model: null, memory_chars: 2000 },
  limits: { memory_chars: 20000, memory_chars_min: 500, memory_chars_default: 2000 },
  conversations: [
    conversation("m1", "Plan the launch review", ask(BUILDER, "builder-one"), [
      ...turn(0, 11, "Which room is free for the launch review on Thursday?", "Room 4 is free from 2 to 5 PM."),
      ...turn(2, 12, "Book Room 4 at 3 PM and tell the team.", "Booked Room 4 at 3 PM, and the note went to the team.", { labels: ["Confidential"], m365: true }),
      ...turn(4, 13, "Actually the review is at 4 PM, not 3.", "Moved the booking to 4 PM."),
    ]),
    conversation("m2", "Roll out the release", ask(BUILDER, "builder-one"), longTurns),
    conversation("m3", "Nothing yet", ask(BUILDER, "builder-one"), turn(0, 61, "Hello?", "Hello.")),
    conversation("p1", "Lunch at noon?", { kind: "private", members: [ME, ALICE].sort() }, [
      { id: "P0", seq: 0, role: "owner", text: "Lunch at noon?", at_ms: 380 },
    ]),
  ],
  // Each conversation's working memory as the agent keeps it: its items (forgotten ones too), the
  // answers marked as corrections, and what the panel says of it.
  memory: {
    m1: {
      state: "kept", revision: 3, chars: 180, light_model: true, behind: { turns: 0, ms: 0 }, corrections: [], candidates: [],
      items: [
        { id: "i1", kind: "goal", text: "Hold the launch review on Thursday", sources: ["Q0", "A1"], revision: 1, status: "active", confidence: 0.9 },
        { id: "i2", kind: "decision", text: "Book Room 4 for the review", sources: ["Q2", "A3"], revision: 2, status: "active", pinned: true, confidence: 0.9 },
        { id: "i3", kind: "fact", text: "The review is at 3 PM", sources: ["A5"], revision: 3, status: "active", confidence: 0.8 },
        { id: "i4", kind: "step", text: "Send the team a note after booking", sources: ["A3"], revision: 2, status: "active", confidence: 0.7, labels: ["Confidential"] },
        { id: "i5", kind: "entity", text: "The launch deck", sources: ["Z9"], revision: 1, status: "resolved", confidence: 0.6 },
        { id: "i6", kind: "entity", text: "Room 2", sources: ["A1"], revision: 1, status: "forgotten", confidence: 0.6, by_owner: { forgot: { at_ms: 50, was: "active" } } },
      ],
    },
    m2: {
      state: "kept", revision: 1, chars: 40, light_model: true, behind: { turns: 2, ms: 9000 }, corrections: [], candidates: [],
      items: [{ id: "i1", kind: "step", text: "Start with step 1", sources: ["A1"], revision: 1, status: "active", confidence: 0.9 }],
    },
    m3: { state: "missing", revision: 0, chars: 0, light_model: true, corrections: [], candidates: [], items: [] },
  },
  knowledge: ["launch-notes", "owner-decisions", "runbooks"],
  kept: [],
  find(id) {
    return this.conversations.find((c) => c.id === id);
  },
};
const lastActivity = (c) => Math.max(c.created_ms, ...c.messages.map((m) => m.at_ms));
const summary = (c) => ({
  id: c.id, title: c.title, named_by: c.named_by, with: c.with, created_ms: c.created_ms,
  last_activity_ms: lastActivity(c), messages: c.messages.length, m365: false, pinned: false, answering: false,
});
/** Conversation `c` as GET /api/chat/conversations/{id} answers with it: m2 a page of 20 messages
 * at a time, before `before` (its latest page without). */
function page(c, before) {
  const all = c.messages.filter((m) => before == null || m.seq < before);
  const shown = c.id === "m2" ? all.slice(-20) : all;
  return {
    ...structuredClone({ ...c, messages: shown }), last_activity_ms: lastActivity(c), answering: false,
    more: shown.length < all.length, message_count: c.messages.length,
  };
}
/** What the panel shows of conversation `id`'s working memory (src/chats/memory/owner.rs): its
 * items and its forgotten ones apart, each with the messages it cites, by their place when the
 * conversation holds them, and the answers marked as corrections. */
function panelOf(id) {
  const c = server.find(id);
  const memory = server.memory[id];
  const held = (mid) => c.messages.find((m) => m.id === mid);
  const shown = (item) => ({
    ...structuredClone(item),
    cites: item.sources.map((mid) => (held(mid) ? { id: mid, seq: held(mid).seq, role: held(mid).role } : { id: mid })),
  });
  return {
    state: memory.state, ...(memory.why ? { why: memory.why } : {}), revision: memory.revision,
    items: memory.items.filter((i) => i.status !== "forgotten").map(shown),
    forgotten: memory.items.filter((i) => i.status === "forgotten").map(shown),
    corrections: memory.corrections.map((x) => ({ ...x, seq: held(x.answer)?.seq })),
    chars: memory.chars, limit: server.settings.memory_chars, behind: memory.behind ?? { turns: 0, ms: 0 }, long: Boolean(memory.long),
    candidates: structuredClone(memory.candidates), conversation: id, updating: Boolean(memory.updating),
    light_model: memory.light_model,
  };
}
const refused = (error) => ({ status: 400, body: { error } });
/** The panel's routes, as the agent answers them. */
function memoryRoute(request) {
  const route = /^\/api\/chat\/conversations\/(\w+)\/(memory(?:\/items\/(\w+)(\/pin|\/forget|\/keep)?)?|messages\/(\w+)\/correction)$/
    .exec(request.path);
  if (!route) return null;
  const [, id, , itemId, action, answer] = route;
  const memory = server.memory[id];
  if (!memory) return () => ({ status: 404, body: { error: "there is no such conversation" } });
  if (request.method === "GET" && !itemId && !answer) return () => ({ body: panelOf(id) });
  if (request.method !== "POST") return null;
  return () => {
    const body = request.body;
    if (answer) {
      const c = server.find(id);
      const at = c.messages.findIndex((m) => m.id === answer);
      if (body.correction) {
        if (c.messages[at]?.role !== "answer") return refused("only an answer can be marked as a correction");
        memory.corrections = memory.corrections.filter((x) => x.answer !== answer);
        memory.corrections.push({ question: c.messages[at - 1].id, answer, at_ms: 900, pending: true });
        memory.updating = true;
      } else {
        if (!memory.corrections.some((x) => x.answer === answer)) return refused("that answer isn't marked as a correction");
        memory.corrections = memory.corrections.filter((x) => x.answer !== answer);
      }
      memory.revision += 1;
      return { body: panelOf(id) };
    }
    const item = memory.items.find((i) => i.id === itemId);
    if (!item) return refused(`the working memory has no item ${itemId}`);
    const forgotten = item.status === "forgotten";
    if (action === "/forget" && !body.forgotten) {
      if (!forgotten) return refused(`item ${itemId} isn't forgotten`);
      item.status = item.by_owner.forgot.was;
      delete item.by_owner.forgot;
    } else if (forgotten) {
      return refused(`item ${itemId} is forgotten: restore it first`);
    } else if (action === "/forget") {
      item.by_owner = { ...item.by_owner, forgot: { at_ms: 800, was: item.status } };
      item.status = "forgotten";
    } else if (action === "/pin") {
      item.pinned = body.pinned;
    } else if (action === "/keep") {
      if (body.to === "decisions" && item.labels?.length) {
        return refused(`item ${itemId} holds Microsoft 365 content labeled ${item.labels.join(", ")}, and the owner's decisions carry no label: keep it in a knowledge topic, which carries its labels`);
      }
      if (body.to === "topic" && !/^[A-Za-z0-9_][A-Za-z0-9._-]{0,63}$/.test(body.topic ?? "")) {
        return refused(body.topic ? `"${body.topic}" can't name a topic: use letters, digits, '-', '_' or '.'` : "name the knowledge topic to keep it in");
      }
      const topic = body.to === "decisions" ? "owner-decisions" : body.topic;
      server.kept.push({ conversation: id, item: itemId, topic, scope: body.scope ?? null });
      item.by_owner = { ...item.by_owner, kept: [...(item.by_owner?.kept ?? []), { topic, at_ms: 700 }] };
      memory.candidates = memory.candidates.filter((c) => c.item !== itemId);
      memory.revision += 1;
      return { body: { ...panelOf(id), kept: { topic, at_ms: 700 } } };
    } else {
      const text = String(body.text ?? "").replace(/\s+/g, " ").trim();
      if (!text) return refused("an item can't say nothing: forget it instead");
      item.text = text;
      if (body.kind) item.kind = body.kind;
      item.by_owner = { ...item.by_owner, edited_ms: 600 };
    }
    memory.revision += 1;
    return { body: panelOf(id) };
  };
}
const requests = [];
let routes = {};
let gate = Promise.resolve();
const served = (request) => {
  const listed = {
    "GET /api/chat/conversations": () => ({
      body: { settings: structuredClone(server.settings), limits: server.limits,
        conversations: server.conversations.map(summary), kept: { how: "archive", at_hand: 4, most_at_hand: 50, archived: 0, most_archived: 1000, undo_ms: 600000 } },
    }),
    "GET /api/chat/settings": () => ({ body: { settings: structuredClone(server.settings), limits: server.limits, due: 0 } }),
    "POST /api/chat/settings": ({ body }) => {
      server.settings = { ...server.settings, ...body };
      for (const memory of Object.values(server.memory)) memory.light_model = Boolean(server.settings.memory_model);
      return { body: { settings: structuredClone(server.settings), limits: server.limits, deleted: [] } };
    },
    "GET /api/workiq/agents": () => ({ body: { agents: [] } }),
  }[`${request.method} ${request.path}`];
  if (listed) return listed;
  const memory = memoryRoute(request);
  if (memory) return memory;
  const one = /^\/api\/chat\/conversations\/(\w+)(?:\?before=(\d+))?$/.exec(request.path);
  const kept = one && request.method === "GET" ? server.find(one[1]) : null;
  return kept ? () => ({ body: page(kept, one[2] == null ? null : Number(one[2])) }) : null;
};

// ---------- the page ----------
const timers = [];
const toasts = [];
const tasks = [];
const stored = new Map();
const sandbox = {
  document, Node, HTMLElement: Element, console, btoa, crypto: require("node:crypto").webcrypto,
  signIn: Promise.resolve(), authLost: false, token: "token", composerBusy: false, tracker: null,
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, String(value)) },
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    await gate;
    const route = routes[`${request.method} ${p}`] ?? served(request);
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  state: {
    mode: "chat", tasks,
    me: { id: ME, name: "boss", providers: ["copilot"] },
    trusted: [{ id: BUILDER, name: "builder-one" }, { id: ALICE, name: "alice" }],
    peers: [
      { id: BUILDER, name: "builder-one", capabilities: ["copilot"], chat_context: true, shares: [{ name: "data" }] },
      { id: ALICE, name: "alice", capabilities: [], private_chat: true },
    ],
    knowledge: server.knowledge.map((name) => ({ name, chars: 10 })),
  },
  workiq: { signed_in: false },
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
  statement("const chatActions ="), statement("const CHAT_MEMORY_KEY ="), statement("const andList ="), statement("const undoOffers ="));
for (const file of ["chat-audience.js", "m365.js", "models.js", "settings.js"]) vm.runInContext(read(file), sandbox, { filename: file });
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  async loadWorkiq() {}, chatRefs: () => ({}),
  avatar: () => sandbox.el("span", { class: "avatar" }),
  renderMarkdown: (text) => sandbox.el("div", { class: "md", text }),
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }) },
  // The message box as app.js's updateComposer leaves it in Chat (tests/chat_conversations.test.cjs
  // checks it against its source): the list beside the chat, the feed of the conversation chosen,
  // and What it remembers.
  updateComposer() {
    const P = sandbox;
    const chatting = P.state.mode === "chat";
    const asking = chatting && P.chat.active === "ask";
    $("#chat-list").hidden = !chatting;
    $("#chat-ask").hidden = !asking;
    if (!asking) $("#ask-feed").hidden = true;
    const showPrivate = chatting && !asking && P.chat.active !== "all";
    const showing = !$("#private-feed").hidden;
    $("#private-feed").hidden = !showPrivate;
    $("#feed").hidden = showPrivate || !$("#ask-feed").hidden;
    if (showPrivate && !showing) P.renderPrivateFeed(true);
    P.renderChatMemory();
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
mount(index, "section", 'class="settings-page"');
for (const id of ["chat-memory-model-dialog", "chat-memory-chars-dialog"]) {
  mount(index, "dialog", `id="${id}"`, { ready: false });
  sandbox.guardDialog($(`#${id}`));
}
mount(index, "dialog", 'id="confirm-dialog"');
sandbox.initChatList();
$("#chat-conversation").addEventListener("change", (change) => sandbox.chooseChat(change.target.value));
$("#chat-responder").addEventListener("change", () => sandbox.updateChatAudience());
sandbox.initChatMemory();
sandbox.initChatMemorySettings();
sandbox.updateComposer();

const tick = async () => {
  for (let i = 0; i < 8; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
/** Holds the agent's answers until the returned function lets them through. */
function hold() {
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  return () => {
    open();
    gate = Promise.resolve();
  };
}
const panel = () => $("#chat-memory");
const toggle = () => $("#chat-memory-toggle");
const memoryReads = (id) => requests.filter((r) => r.method === "GET" && r.path === `/api/chat/conversations/${id}/memory`).length;
const posts = (part) => requests.filter((r) => r.method === "POST" && r.path.includes(part));
const item = (id, list = "#chat-memory-items") => $(list).querySelector(`[data-memory-item="${id}"]`);
const itemIds = (list = "#chat-memory-items") => $(list).querySelectorAll(".chat-memory-item").map((n) => n.getAttribute("data-memory-item"));
const action = (row, text) => row.querySelectorAll(".chat-memory-actions button").find((b) => b.textContent === text);
const focusKey = () => document.activeElement.getAttribute("data-focus");
const correction = (task) => $(`#ask-correction-${task}`);
async function open(id) {
  await fire($(`[data-conversation="${id}"] .chat-item-open`), "click");
  await tick();
}

// ---------- the cases ----------
function layoutCases() {
  // A column beside the conversation's turns, after them, as the list of conversations is before
  // them; above the composer, What it remembers shows and hides it.
  const columns = index.slice(index.indexOf('class="chat-columns"'));
  assert.ok(columns.indexOf('class="chat-feeds"') < columns.indexOf('id="chat-memory"'), "the turns, then what they remember");
  assert.ok($(".chat-columns").contains(panel()));
  assert.equal(panel().localName, "section", "a section of the conversation, not a landmark of its own inside it");
  assert.equal(panel().getAttribute("aria-labelledby"), "chat-memory-h");
  assert.equal($("#chat-memory-h").textContent, "What this conversation remembers");
  assert.equal($("#chat-memory-h").getAttribute("tabindex"), "-1");
  assert.equal($("#chat-memory-items").getAttribute("aria-labelledby"), "chat-memory-h");
  assert.ok($("#feed-bar").contains(toggle()));
  assert.ok($("#chat-card").contains($("#chat-input")));
  assert.ok(!$("#composer").contains(panel()), "memory stays with the feed, outside the growing composer");
  assert.equal(toggle().textContent, "What it remembers");
  assert.equal(toggle().getAttribute("aria-controls"), "chat-memory");
  assert.equal($("#chat-memory-status").getAttribute("role"), "status");
  assert.equal($("#chat-memory-error").getAttribute("role"), "alert");
  assert.equal($("#chat-memory-undo").getAttribute("role"), "status");
  assert.equal($("#chat-memory-forgotten-toggle").getAttribute("aria-controls"), "chat-memory-forgotten");
  // A third of the room at most, scrolling in itself; under the turns when their room is narrow.
  assert.match(css, /\.chat-memory \{[^}]*flex: none; width: clamp\(240px, 32%, 360px\);[^}]*border-inline-start: 1px solid var\(--border\); overflow-y: auto;/);
  assert.match(css, /\.chat-memory\[hidden\][^{]*\{ display: none; \}/);
  assert.match(css, /@container \(max-width: 640px\) \{[^}]*\}[^}]*\}\s*\.chat-memory \{ width: auto; max-height: 40%;/);
  assert.match(css, /\.ask-turn\[data-cited\] \{ outline: 2px solid var\(--accent\);/);
  // The page wires it: shown with the conversation, read again on its live updates and as the
  // stream opens, forgotten as the session ends.
  assert.ok(take("init").includes("initChatMemory();"));
  assert.ok(take("updateComposer").includes("renderChatMemory();"));
  assert.ok(take("renderAskConversation").includes("renderChatMemory();"));
  assert.ok(take("applyEvent").includes('else if (msg.type === "chat-memory") onChatMemoryEvent(msg);'));
  assert.ok(take("loadState").includes("loadChatMemory()"));
  assert.ok(take("forgetChatList").includes("forgetChatMemory();"));
  assert.ok(!/style=|innerHTML|outerHTML|insertAdjacentHTML|document\.write/.test(read(path.join("app", "23-chat-memory.js"))));
  // Nothing shows on All Peers, and nothing is read.
  assert.ok(toggle().hidden && panel().hidden);
  assert.equal(requests.length, 0);
}

async function toggleCases() {
  await sandbox.loadChats();
  await tick();
  // A private chat has no working memory: no What it remembers.
  await open("p1");
  assert.equal(P.chat.active, [ME, ALICE].sort().join(","));
  assert.ok(toggle().hidden);
  // An Ask an agent conversation offers it, hidden at first: nothing is read, and its answers
  // offer only what they did.
  await open("m1");
  assert.equal(P.chat.thread.id, "m1");
  assert.ok(!toggle().hidden);
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.ok(panel().hidden);
  assert.equal(memoryReads("m1"), 0, "nothing is read while it is hidden");
  assert.equal(correction(11), null);
  assert.equal($("#ask-turn-11").getAttribute("data-question"), "Q0");
  assert.equal($("#ask-turn-11").getAttribute("data-answer"), "A1");

  // Shown, it says while it reads what the conversation remembers, then lists it.
  const release = hold();
  await fire(toggle(), "click");
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(!panel().hidden);
  assert.equal(stored.get("proofkin-chat-memory"), "open", "this browser keeps the choice");
  assert.equal($("#chat-memory-status").textContent, "Reading what this conversation remembers…");
  release();
  await tick();
  assert.equal(memoryReads("m1"), 1);
  assert.equal($("#chat-memory-status").textContent, "5 items, 180 of 2,000 characters.");
  assert.deepEqual(itemIds(), ["i1", "i2", "i3", "i4", "i5"]);
  const top = (id) => item(id).querySelector(".chat-memory-item-top").textContent;
  assert.equal(top("i1"), "Goal");
  assert.equal(top("i2"), "DecisionPinned");
  assert.equal(top("i5"), "EntityResolved");
  assert.equal(item("i1").querySelector(".chat-memory-text").textContent, "Hold the launch review on Thursday");
  // Each item links to the turns it comes from, by their questions' words: a question and its
  // answer are one turn. A message the conversation doesn't hold isn't linked.
  assert.equal(item("i1").querySelector(".chat-memory-from").textContent, "From “Which room is free for the launch review on Thursday?”");
  assert.equal(item("i1").querySelectorAll(".chat-memory-from button").length, 1);
  assert.equal(item("i3").querySelector(".chat-memory-from").textContent, "From “Actually the review is at 4 PM, not 3.”");
  assert.equal(item("i5").querySelector(".chat-memory-from").textContent, "From a message this conversation doesn't hold");
  assert.equal(item("i5").querySelectorAll(".chat-memory-from button").length, 0);
  // The Microsoft 365 labels of what it cites, which keeping it carries.
  assert.equal(item("i4").querySelector(".chat-memory-labels").textContent, "Microsoft 365 content labeled Confidential");
  // Its actions, each described by its words.
  const pin = action(item("i2"), "Unpin");
  assert.deepEqual(item("i1").querySelectorAll(".chat-memory-actions button").map((b) => b.textContent), ["Edit", "Pin", "Forget", "Keep this…"]);
  assert.equal(pin.getAttribute("aria-pressed"), "true");
  assert.equal(pin.getAttribute("aria-describedby"), "chat-memory-i2-t");
  assert.equal($("#chat-memory-i2-t").textContent, "Book Room 4 for the review");
  assert.equal($("#chat-memory-forgotten-toggle").textContent, "Show forgotten items (1)");
  assert.ok($("#chat-memory-forgotten").hidden);
  assert.ok($("#chat-memory-offer").hidden, "a short conversation offers nothing to keep");
  // While it shows, each answer offers Mark as correction.
  assert.equal(correction(11).textContent, "Mark as correction");
  assert.equal(correction(11).getAttribute("aria-pressed"), "false");
  assert.deepEqual($("#ask-feed").querySelectorAll(".ask-turn")[0].querySelectorAll(".task-actions button").map((b) => b.textContent),
    ["Quote in question", "Mark as correction"]);

  // Hidden again: the answers offer only what they did; shown again, it is read again.
  await fire(toggle(), "click");
  assert.ok(panel().hidden);
  assert.equal(stored.get("proofkin-chat-memory"), "closed");
  assert.equal(correction(11), null);
  await fire(toggle(), "click");
  await tick();
  assert.equal(memoryReads("m1"), 2);
  assert.ok(correction(11));
  // On All Peers, neither shows; back in the conversation, the panel shows as left, read again: it
  // may have changed meanwhile.
  sandbox.chooseChat("all");
  assert.ok(toggle().hidden && panel().hidden);
  sandbox.chooseChat("ask");
  await tick();
  assert.ok(!toggle().hidden && !panel().hidden);
  assert.equal(memoryReads("m1"), 3);
}

async function citeCases() {
  // An item's link shows its turn in the conversation: the turn takes the focus, and stays framed
  // while the panel shows.
  await fire(item("i1").querySelector(".chat-memory-from button"), "click");
  await tick();
  assert.equal(document.activeElement, $("#ask-turn-11"));
  assert.equal($("#ask-turn-11").getAttribute("data-cited"), "true");
  assert.equal($("#ask-turn-11").getAttribute("tabindex"), "-1");
  assert.equal($("#ask-turn-12").getAttribute("data-cited"), null);
  assert.equal($("#ask-turn-12").getAttribute("tabindex"), null, "only the turn shown takes the focus");

  // In a long conversation, a turn among its older pages is read first, then shown.
  await open("m2");
  assert.equal(memoryReads("m2"), 1, "opened with the panel shown, it reads what that one remembers");
  assert.equal($("#chat-memory-status").textContent, "1 item, 40 of 2,000 characters. The latest 2 turns aren't taken in yet.");
  const link = item("i1").querySelector(".chat-memory-from button");
  assert.equal(link.textContent, "An earlier answer");
  assert.equal($("#ask-feed").querySelectorAll(".ask-turn").length, 10);
  await fire(link, "click");
  await tick();
  assert.deepEqual(requests.filter((r) => r.path.startsWith("/api/chat/conversations/m2?")).map((r) => r.path),
    ["/api/chat/conversations/m2?before=24", "/api/chat/conversations/m2?before=4"]);
  assert.equal($("#ask-feed").querySelectorAll(".ask-turn").length, 22);
  assert.equal(document.activeElement, $("#ask-turn-40"));
  assert.equal($("#ask-turn-40").getAttribute("data-cited"), "true");
  assert.equal(item("i1").querySelector(".chat-memory-from button").textContent, "“Step 1 of the rollout?”");
  await open("m1");
  assert.equal(memoryReads("m1"), 4);
  assert.equal($("#ask-turn-11").getAttribute("data-cited"), null, "a link of another conversation's frames nothing here");
}

async function editCases() {
  // Edit: the item's words and kind in a form in its place, the words focused; Escape cancels.
  await fire(action(item("i1"), "Edit"), "click");
  const text = $("#chat-memory-i1-text");
  assert.equal(document.activeElement, text);
  assert.equal(text.value, "Hold the launch review on Thursday");
  const form = text.closest("form");
  assert.deepEqual(form.querySelectorAll("label").map((l) => l.textContent), ["What it says", "Kind"]);
  assert.equal(form.querySelectorAll("label")[0].getAttribute("for"), "chat-memory-i1-text");
  assert.equal(text.getAttribute("aria-describedby"), "chat-memory-i1-text-hint chat-memory-i1-form-error");
  assert.equal($("#chat-memory-i1-text-hint").textContent, "In your words, on one line: no later update changes them. Enter saves.");
  assert.equal($("#chat-memory-i1-kind").value, "goal");
  assert.deepEqual($("#chat-memory-i1-kind").querySelectorAll("option").map((o) => o.textContent),
    ["Goal", "Decision", "Fact", "Open question", "Entity", "Instruction", "Step"]);
  assert.deepEqual(form.querySelectorAll(".chat-memory-form-buttons button").map((b) => b.textContent), ["Cancel", "Save item"]);
  await fire(text, "keydown", { key: "Escape" });
  assert.equal($("#chat-memory-i1-text"), null);
  assert.equal(focusKey(), "i1:edit");
  // Unchanged, Save item sends nothing.
  await fire(action(item("i1"), "Edit"), "click");
  await fire($("#chat-memory-i1-text").closest("form"), "submit");
  assert.equal(posts("/memory/items/i1").length, 0);
  assert.equal($("#chat-memory-i1-text"), null);

  // The agent refuses words that say nothing: its words show under the form, which keeps what was
  // typed and the focus.
  await fire(action(item("i1"), "Edit"), "click");
  $("#chat-memory-i1-text").value = "   ";
  await fire($("#chat-memory-i1-text"), "input");
  await fire($("#chat-memory-i1-text"), "keydown", { key: "Enter" });
  await tick();
  assert.equal($("#chat-memory-i1-form-error").textContent, "an item can't say nothing: forget it instead");
  assert.equal($("#chat-memory-i1-form-error").getAttribute("role"), "alert");
  assert.equal($("#chat-memory-i1-text").value, "   ");
  assert.equal(document.activeElement, $("#chat-memory-i1-text"));

  // Saved in the owner's words and kind (Enter saves), saying so while it saves; the item shows them,
  // marked Edited, and the focus goes back to Edit.
  $("#chat-memory-i1-text").value = "Hold the launch review on Thursday at 4 PM";
  await fire($("#chat-memory-i1-text"), "input");
  $("#chat-memory-i1-kind").value = "decision";
  await fire($("#chat-memory-i1-kind"), "change");
  const release = hold();
  await fire($("#chat-memory-i1-text"), "keydown", { key: "Enter" });
  const save = item("i1").querySelector('button[type="submit"]');
  assert.equal(save.textContent, "Saving…");
  assert.ok(busyHeld(save), "busy, it keeps its focus (#2670)");
  release();
  await tick();
  assert.deepEqual(posts("/memory/items/i1").at(-1).body, { text: "Hold the launch review on Thursday at 4 PM", kind: "decision" });
  assert.equal(item("i1").querySelector(".chat-memory-text").textContent, "Hold the launch review on Thursday at 4 PM");
  assert.equal(item("i1").querySelector(".chat-memory-item-top").textContent, "DecisionEdited");
  assert.equal(focusKey(), "i1:edit");
  // Only the words changed: the kind isn't sent again.
  await fire(action(item("i3"), "Edit"), "click");
  $("#chat-memory-i3-text").value = "The review is at 3 PM sharp";
  await fire($("#chat-memory-i3-text"), "input");
  await fire($("#chat-memory-i3-text").closest("form"), "submit");
  await tick();
  assert.deepEqual(posts("/memory/items/i3").at(-1).body, { text: "The review is at 3 PM sharp" });

  // Words typed survive a switch to another view and back: the panel is read again, and its form
  // keeps them.
  await fire(action(item("i2"), "Edit"), "click");
  $("#chat-memory-i2-text").value = "Book Room 4 and the coffee";
  await fire($("#chat-memory-i2-text"), "input");
  const reads = memoryReads("m1");
  sandbox.chooseChat("all");
  sandbox.chooseChat("ask");
  await tick();
  assert.equal(memoryReads("m1"), reads + 1);
  assert.equal($("#chat-memory-i2-text").value, "Book Room 4 and the coffee");
  await fire($("#chat-memory-i2-text"), "keydown", { key: "Escape" });
  assert.equal(posts("/memory/items/i2").length, 0);
}

async function pinForgetCases() {
  // Pin and Unpin: pressed while pinned, the focus kept on it.
  await fire(action(item("i1"), "Pin"), "click");
  await tick();
  assert.deepEqual(posts("/memory/items/i1/pin").at(-1).body, { pinned: true });
  assert.equal(action(item("i1"), "Unpin").getAttribute("aria-pressed"), "true");
  assert.match(item("i1").querySelector(".chat-memory-item-top").textContent, /Pinned/);
  assert.equal(focusKey(), "i1:pin");
  const release = hold();
  const unpinning = fire(action(item("i2"), "Unpin"), "click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(item("i2").querySelector('[data-focus="i2:pin"]').textContent, "Unpinning…");
  assert.ok(busyHeld(action(item("i2"), "Edit")), "nothing else runs for it meanwhile");
  release();
  await unpinning;
  await tick();
  assert.deepEqual(posts("/memory/items/i2/pin").at(-1).body, { pinned: false });
  assert.equal(action(item("i2"), "Pin").getAttribute("aria-pressed"), "false");

  // Forget: it leaves the items for the forgotten ones; a line says no question takes it now, its
  // Restore focused.
  await fire(action(item("i3"), "Forget"), "click");
  await tick();
  assert.deepEqual(posts("/memory/items/i3/forget").at(-1).body, { forgotten: true });
  assert.deepEqual(itemIds(), ["i1", "i2", "i4", "i5"]);
  assert.equal($("#chat-memory-undo").textContent, "“The review is at 3 PM sharp” forgotten: no question takes it now.Restore");
  assert.equal(focusKey(), "undo");
  assert.equal($("#chat-memory-forgotten-toggle").textContent, "Show forgotten items (2)");
  // Restored from that line: back as it was, the focus on its Forget.
  await fire($("#chat-memory-undo").querySelector("button"), "click");
  await tick();
  assert.deepEqual(posts("/memory/items/i3/forget").at(-1).body, { forgotten: false });
  assert.deepEqual(itemIds(), ["i1", "i2", "i3", "i4", "i5"]);
  assert.equal($("#chat-memory-undo").textContent, "");
  assert.equal(focusKey(), "i3:forget");

  // The forgotten items, shown on request: each with Restore.
  await fire($("#chat-memory-forgotten-toggle"), "click");
  assert.equal($("#chat-memory-forgotten-toggle").getAttribute("aria-expanded"), "true");
  assert.equal($("#chat-memory-forgotten-toggle").textContent, "Hide forgotten items");
  assert.ok(!$("#chat-memory-forgotten").hidden);
  assert.deepEqual(itemIds("#chat-memory-forgotten-list"), ["i6"]);
  const room = item("i6", "#chat-memory-forgotten-list");
  assert.equal(room.getAttribute("data-status"), "forgotten");
  assert.deepEqual(room.querySelectorAll(".chat-memory-actions button").map((b) => b.textContent), ["Restore"]);
  await fire(action(room, "Restore"), "click");
  await tick();
  assert.deepEqual(itemIds(), ["i1", "i2", "i3", "i4", "i5", "i6"]);
  assert.ok($("#chat-memory-forgotten-toggle").hidden, "none is forgotten now");
  assert.ok($("#chat-memory-forgotten").hidden);
  assert.equal(focusKey(), "i6:forget");

  // A refusal shows under the item, in the agent's words.
  routes = { "POST /api/chat/conversations/m1/memory/items/i6/forget": () => refused("the working memory can't be changed until it is rebuilt from the turn log: expected value") };
  await fire(action(item("i6"), "Forget"), "click");
  await tick();
  assert.equal($("#chat-memory-i6-error").textContent, "the working memory can't be changed until it is rebuilt from the turn log: expected value");
  assert.equal($("#chat-memory-i6-error").getAttribute("role"), "alert");
  assert.equal(focusKey(), "i6:forget");
  routes = {};
  assert.deepEqual(itemIds(), ["i1", "i2", "i3", "i4", "i5", "i6"]);
}

async function correctionCases() {
  // Marking an answer a correction: pressed, and the panel says the next update reads its turn
  // again, then shows what that update changed once it ends.
  const before = memoryReads("m1");
  await fire(correction(13), "click");
  await tick();
  assert.deepEqual(posts("/messages/A5/correction").at(-1), {
    method: "POST", path: "/api/chat/conversations/m1/messages/A5/correction", body: { correction: true },
  });
  assert.equal(correction(13).textContent, "Unmark correction");
  assert.equal(correction(13).getAttribute("aria-pressed"), "true");
  assert.equal(document.activeElement, correction(13));
  assert.equal($("#chat-memory-status").textContent, "6 items, 180 of 2,000 characters. Updating from the latest answers…");
  assert.ok(!$("#chat-memory-marked").hidden);
  const marked = $("#chat-memory-corrections").querySelector('[data-correction="A5"]');
  assert.equal(marked.textContent, "“Actually the review is at 4 PM, not 3.”The next update reads it again.Unmark");
  // The update ends: the agent says so, and the panel shows the item it corrected.
  const memory = server.memory.m1;
  Object.assign(memory.items[2], { text: "The review is at 4 PM, not 3 PM", correction: true, revision: 9 });
  memory.corrections[0].pending = false;
  memory.updating = false;
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m1" });
  await tick();
  assert.equal(memoryReads("m1"), before + 1);
  assert.equal(item("i3").querySelector(".chat-memory-text").textContent, "The review is at 4 PM, not 3 PM");
  assert.equal(item("i3").querySelector(".chat-memory-item-top").textContent, "FactCorrectionEdited");
  assert.equal($("#chat-memory-corrections").textContent, "“Actually the review is at 4 PM, not 3.”Marked T900, and read again.Unmark");
  assert.equal($("#chat-memory-status").textContent, "6 items, 180 of 2,000 characters.");
  // Another conversation's update reads nothing here.
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m2" });
  await tick();
  assert.equal(memoryReads("m1"), before + 1);
  // A new answer in it (the conversation's own update) reads it again: an update is queued.
  sandbox.onChatsEvent({ type: "chats", conversation: "m1" });
  await tick();
  assert.equal(memoryReads("m1"), before + 2);

  // Unmarked from the panel: the list goes, the answer offers Mark as correction again, and the
  // focus goes to the panel's title.
  await fire($("#chat-memory-corrections").querySelector('[data-focus="A5:unmark"]'), "click");
  await tick();
  assert.deepEqual(posts("/messages/A5/correction").at(-1).body, { correction: false });
  assert.ok($("#chat-memory-marked").hidden);
  assert.equal(correction(13).textContent, "Mark as correction");
  assert.equal(document.activeElement, $("#chat-memory-h"));
  // A refusal shows under the answer, in the agent's words.
  routes = { "POST /api/chat/conversations/m1/messages/A1/correction": () => refused("this answer's question was deleted: its turn is in no working memory") };
  await fire(correction(11), "click");
  await tick();
  const turnError = $("#ask-turn-11").querySelector(".form-error");
  assert.equal(turnError.textContent, "this answer's question was deleted: its turn is in no working memory");
  assert.equal(turnError.getAttribute("role"), "alert");
  assert.equal(correction(11).textContent, "Mark as correction");
  routes = {};

  // An update while an item is edited keeps what was typed and the focus; one that drops the item
  // closes its form, the focus going to the panel's title.
  await fire(action(item("i5"), "Edit"), "click");
  $("#chat-memory-i5-text").value = "The launch deck, version 2";
  await fire($("#chat-memory-i5-text"), "input");
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m1" });
  await tick();
  assert.equal($("#chat-memory-i5-text").value, "The launch deck, version 2");
  assert.equal(document.activeElement, $("#chat-memory-i5-text"));
  const dropped = memory.items.find((i) => i.id === "i5");
  memory.items = memory.items.filter((i) => i !== dropped);
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m1" });
  await tick();
  assert.equal($("#chat-memory-i5-text"), null);
  assert.equal(P.chat.memory.editing, null);
  assert.equal(document.activeElement, $("#chat-memory-h"));
  memory.items.splice(4, 0, dropped);
}

async function keepCases() {
  // Showing the panel keeps nothing.
  assert.deepEqual(server.kept, []);
  assert.equal(posts("/keep").length, 0);
  // Keep this: a form under the item, a topic first, its field offering the owner's topics.
  await fire(action(item("i2"), "Keep this…"), "click");
  const form = item("i2").querySelector("form.chat-memory-keep");
  assert.ok(form);
  assert.equal(form.querySelector("legend").textContent, "Keep it in");
  assert.deepEqual(form.querySelectorAll(".chat-memory-to label").map((l) => l.textContent), ["A knowledge topic", "Your decisions"]);
  assert.equal(focusKey(), "i2:to-topic");
  assert.ok($("#chat-memory-i2-to-topic").checked);
  assert.equal($("#chat-memory-i2-topic").getAttribute("list"), "chat-memory-i2-topics");
  assert.deepEqual($("#chat-memory-i2-topics").querySelectorAll("option").map((o) => o.getAttribute("value")), ["launch-notes", "runbooks"]);
  assert.ok(!$("#chat-memory-i2-private").checked);
  assert.equal(form.querySelector('button[type="submit"]').textContent, "Keep in topic");
  assert.equal(posts("/keep").length, 0, "opening it keeps nothing");
  // Escape cancels, keeping nothing.
  await fire($("#chat-memory-i2-topic"), "keydown", { key: "Escape" });
  assert.equal(item("i2").querySelector("form"), null);
  assert.equal(focusKey(), "i2:keep");
  assert.equal(posts("/keep").length, 0);

  // In the owner's decisions: the button says so, and they get it on the click.
  await fire(action(item("i2"), "Keep this…"), "click");
  $("#chat-memory-i2-to-decisions").focus();
  $("#chat-memory-i2-to-decisions").checked = true;
  await fire($("#chat-memory-i2-to-decisions"), "change");
  assert.equal($("#chat-memory-i2-topic"), null);
  assert.equal(item("i2").querySelector('button[type="submit"]').textContent, "Keep as a decision");
  assert.equal(focusKey(), "i2:to-decisions");
  const release = hold();
  await fire(item("i2").querySelector("form"), "submit");
  assert.equal(item("i2").querySelector('button[type="submit"]').textContent, "Keeping…");
  release();
  await tick();
  assert.deepEqual(posts("/keep").map((r) => r.body), [{ to: "decisions" }]);
  assert.deepEqual(server.kept, [{ conversation: "m1", item: "i2", topic: "owner-decisions", scope: null }]);
  assert.equal(toasts.at(-1), "Kept in your decisions");
  assert.match(item("i2").querySelector(".chat-memory-item-top").textContent, /Kept in your decisions$/);
  assert.equal(focusKey(), "i2:keep");

  // An item of labeled Microsoft 365 content: not in the decisions, which carry no label, and in a
  // topic kept private unless the owner says otherwise.
  await fire(action(item("i4"), "Keep this…"), "click");
  assert.ok($("#chat-memory-i4-to-decisions").disabled);
  assert.equal($("#chat-memory-i4-to-decisions").getAttribute("aria-describedby"), "chat-memory-i4-to-why");
  assert.equal($("#chat-memory-i4-to-why").textContent,
    "Your decisions carry no sensitivity label: an item from labeled Microsoft 365 content goes in a topic, which carries its labels.");
  assert.ok($("#chat-memory-i4-private").checked);
  // A name that can't be a topic's: the agent's words show in the form, which keeps it, and the
  // field takes the focus.
  $("#chat-memory-i4-topic").value = "launch notes";
  await fire($("#chat-memory-i4-topic"), "input");
  await fire(item("i4").querySelector("form"), "submit");
  await tick();
  assert.equal($("#chat-memory-i4-keep-error").textContent, "\"launch notes\" can't name a topic: use letters, digits, '-', '_' or '.'");
  assert.equal($("#chat-memory-i4-topic").value, "launch notes");
  assert.equal(document.activeElement, $("#chat-memory-i4-topic"));
  assert.equal(server.kept.length, 1);
  $("#chat-memory-i4-topic").value = "launch-notes";
  await fire($("#chat-memory-i4-topic"), "input");
  await fire(item("i4").querySelector("form"), "submit");
  await tick();
  assert.deepEqual(posts("/keep").at(-1).body, { to: "topic", topic: "launch-notes", scope: "private" });
  assert.equal(toasts.at(-1), "Kept in launch-notes");
  assert.match(item("i4").querySelector(".chat-memory-item-top").textContent, /Kept in launch-notes$/);
}

async function offerCases() {
  // At the end of a long conversation, its corrections and procedures are offered to keep, each
  // saying why; offering them keeps nothing.
  const memory = server.memory.m1;
  memory.long = true;
  memory.items.push({ id: "i7", kind: "step", text: "Check the room an hour before", sources: ["A5"], revision: 9, status: "active", confidence: 0.8 });
  memory.candidates = [{ item: "i3", why: "correction", to: "topic" }, { item: "i7", why: "procedure", to: "decisions" }];
  const kept = server.kept.length;
  const keeps = posts("/keep").length;
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m1" });
  await tick();
  assert.ok(!$("#chat-memory-offer").hidden);
  assert.equal($("#chat-memory-offer-h").textContent, "Worth keeping");
  const offered = $("#chat-memory-candidates").querySelectorAll(".chat-memory-offered");
  assert.deepEqual(offered.map((n) => n.getAttribute("data-memory-offer")), ["i3", "i7"]);
  assert.equal(offered[0].textContent, "A correction you markedFact: The review is at 4 PM, not 3 PMKeep this…");
  assert.equal(offered[1].textContent, "A step of a procedureStep: Check the room an hour beforeKeep this…");
  assert.equal(server.kept.length, kept);
  assert.equal(posts("/keep").length, keeps, "offering them keeps nothing");
  // Keep this on one: the form, under it, starts where it is offered to go.
  await fire(offered[1].querySelector("button"), "click");
  const form = $("#chat-memory-candidates").querySelector('[data-memory-offer="i7"] form');
  assert.ok(form);
  assert.ok($("#chat-memory-offer-i7-to-decisions").checked);
  assert.equal(item("i7").querySelector("form"), null, "the form shows once, where it was opened");
  await fire(form, "submit");
  await tick();
  assert.deepEqual(posts("/keep").at(-1), {
    method: "POST", path: "/api/chat/conversations/m1/memory/items/i7/keep", body: { to: "decisions" },
  });
  assert.deepEqual($("#chat-memory-candidates").querySelectorAll(".chat-memory-offered").map((n) => n.getAttribute("data-memory-offer")), ["i3"]);
  assert.equal(focusKey(), "i7:keep", "the focus goes to the item it kept");
}

async function memorySettingsCases() {
  const choose = $("#chat-memory-choose");
  const off = () => {
    assert.match($("#chat-memory-status").textContent, /Memory is off because no light model is selected/);
    assert.equal(choose.hidden, false);
    assert.equal(choose.textContent, "Choose a light model…");
  };
  off();
  const me = sandbox.state.me;
  me.models = { copilot: { default: "unavailable" } };
  me.offers = { copilot: [] };
  await fire(choose, "click");
  const dialog = $("#chat-memory-model-dialog");
  const select = $("#chat-memory-model");
  const save = () => fire($("#chat-memory-model-form"), "submit");
  assert.ok($("#chat-memory-model-save").disabled, "an empty account list offers no configured default");
  await fire($("#chat-memory-model-cancel"), "click");

  me.providers = ["copilot", "claude"];
  const copilot = [{ id: "large" }, { id: "tiny", name: "Luna" }, { id: "gpt-mini" }, { id: "Flash" }];
  me.offers = {};
  me.models = { claude: { allowed: ["opus", "Haiku"] } };
  routes = { "GET /api/models": () => ({ body: { listed: { copilot: [...copilot, { id: "blocked", policy: "disabled" }] } } }) };
  sandbox.state.peers[0].offers = { copilot: [{ id: "peer-mini" }] };
  assert.equal($("#settings-chat"), null, "no visit to Settings is needed");
  await fire(choose, "click");
  await tick();
  const label = (value) => $(`#chat-memory-labels input[value="${value}"]`);
  const checked = () => $("#chat-memory-labels").querySelectorAll("input:checked").map((n) => n.value);
  assert.ok(dialog.open);
  assert.equal(document.activeElement, select);
  assert.match(dialog.textContent, /one short question to this model after each answer/);
  assert.equal(select.value, "");
  assert.deepEqual(select.querySelectorAll("option").map((o) => o.value),
    ["", "copilot:tiny", "copilot:gpt-mini", "copilot:Flash", "claude:Haiku", "copilot:large", "claude:opus"]);
  assert.deepEqual(checked(), ["General", "unlabeled"]);
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, choose);
  assert.equal(posts("/api/chat/settings").length, 0);
  me.offers = { copilot };
  routes = {};
  await fire(choose, "click");
  await save();
  assert.equal(posts("/api/chat/settings").length, 0, "Save without a choice never turns memory on");
  select.value = "claude:Haiku";
  label("unlabeled").checked = false;
  label("Public").checked = true;
  $("#chat-memory-other-labels").value = " Staff ";
  const unavailable = "This agent has no model Haiku on claude";
  routes = { "POST /api/chat/settings": () => refused(unavailable) };
  await save();
  assert.equal($("#chat-memory-model-error").textContent, unavailable);
  assert.ok(dialog.open);
  assert.equal(select.value, "claude:Haiku");
  assert.equal($("#chat-memory-other-labels").value, " Staff ");
  off();
  routes = {};
  const release = hold();
  const saving = save();
  assert.ok(busyHeld($("#chat-memory-model-save")));
  assert.ok(busyHeld(choose), "the panel's button is held, never disabled, while it saves (#2670)");
  await save();
  release();
  await saving;
  await tick();
  assert.equal(choose.getAttribute("aria-disabled"), null);
  const model = { provider: "claude", model: "Haiku", labels: ["General", "Public", "Staff"] };
  assert.deepEqual(posts("/api/chat/settings").map((r) => r.body), [{ memory_model: model }, { memory_model: model }]);
  assert.ok(!dialog.open && choose.hidden);
  assert.equal(document.activeElement, $("#chat-memory-h"));
  assert.match($("#chat-memory-items").textContent, /^Nothing remembered yet/);

  // Keep the next answer, then let the chosen fake model finish and notify the page.
  const memory = server.memory.m3;
  const messages = turn(2, 62, "Where will we launch?", "The launch is in Lisbon.", { labels: ["Staff"] });
  server.find("m3").messages.push(...messages);
  memory.updating = true;
  sandbox.onChatsEvent({ type: "chats", conversation: "m3" });
  await tick();
  assert.match($("#chat-memory-status").textContent, /Updating/);
  const light = server.settings.memory_model;
  const answer = messages[1];
  if (light.model === "Haiku" && answer.labels.every((l) => light.labels.includes(l))) {
    memory.items.push({ id: "fact", kind: "fact", text: answer.text, sources: [answer.id], status: "active" });
    Object.assign(memory, { state: "kept", chars: answer.text.length, updating: false });
  }
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m3" });
  await tick();
  assert.equal(item("fact").querySelector(".chat-memory-text").textContent, "The launch is in Lisbon.");
  assert.match(item("fact").querySelector(".chat-memory-from").textContent, /Where will we launch/);

  // An agent with only Claude and no model configured offers the provider's own default, never
  // chosen for the owner. Before any visit to Settings, a save whose retention deletes a
  // conversation still ends: Undo is in the list, and in the retention's form once it is there.
  const { models, providers } = me;
  Object.assign(me, { models: {}, providers: ["claude"] });
  await fire($("#chat-memory-panel-off"), "click");
  await tick();
  await fire(choose, "click");
  assert.deepEqual(select.querySelectorAll("option").map((o) => [o.value, o.textContent]),
    [["", "Choose a model"], ["claude:", "Default model (claude)"]]);
  assert.equal(select.value, "");
  assert.ok(!$("#chat-memory-model-save").disabled);
  select.value = "claude:";
  routes = {
    "POST /api/chat/settings": (request) => {
      const { body } = served(request)(request);
      return { body: { ...body, deleted: ["m2"] } };
    },
  };
  await save();
  await tick();
  routes = {};
  assert.deepEqual(posts("/api/chat/settings").at(-1).body, { memory_model: { provider: "claude", labels: ["General", "unlabeled"] } });
  assert.ok(!dialog.open && choose.hidden, "the picker closes and the panel is read again");
  assert.equal(toasts.at(-1), "Light model saved");
  assert.match($("#chat-undo").textContent, /1 conversation deleted by the retention/);
  assert.equal($("#chat-retention-form"), null);

  sandbox.settingsApply("#settings/chat");
  await tick();
  assert.ok($("#chat-retention-form").querySelector('[data-undo="chat-retention"]'));
  await fire($("#chat-memory-model-change"), "click");
  assert.equal(select.value, "claude:", "the saved default is the one chosen");
  await fire($("#chat-memory-model-cancel"), "click");
  Object.assign(me, { models, providers });
  await sandbox.saveChatMemorySetting("panel-off", { memory_model: model });
  await tick();
  assert.ok(!$("#settings-chat").hidden);
  const now = (kind) => $(`#setting-chat-memory-${kind}-value .setting-now-value`).textContent;
  assert.match(now("model"), /Haiku/);
  assert.equal(now("chars"), "2,000 characters (the default)");
  await fire($("#chat-memory-model-change"), "click");
  assert.equal(select.value, "claude:Haiku");
  assert.deepEqual(checked(), model.labels);
  select.value = "copilot:gpt-mini";
  label("Staff").checked = false;
  const refusal = "This agent has no model gpt-mini on copilot";
  routes = { "POST /api/chat/settings": () => refused(refusal) };
  await save();
  assert.equal($("#chat-memory-model-error").textContent, refusal);
  assert.ok(dialog.open);
  assert.equal(select.value, "copilot:gpt-mini");
  assert.deepEqual(checked(), ["General", "Public"]);
  assert.match(now("model"), /Haiku/);
  routes = {};
  await save();
  assert.deepEqual(posts("/api/chat/settings").at(-1).body, {
    memory_model: { provider: "copilot", model: "gpt-mini", labels: ["General", "Public"] },
  });
  assert.equal(now("model"), "gpt-mini (Copilot)");

  await fire($("#chat-memory-chars-change"), "click");
  const chars = $("#chat-memory-chars");
  assert.equal(document.activeElement, chars);
  assert.equal(chars.value, "2000");
  chars.value = "499";
  const count = posts("/api/chat/settings").length;
  await fire($("#chat-memory-chars-form"), "submit");
  assert.equal(posts("/api/chat/settings").length, count);
  assert.match($("#chat-memory-chars-error").textContent, /500.*20,000/);
  chars.value = "4000";
  const limitRefusal = "the working memory's limit must be from 500 to 3000 characters, not 4000";
  routes = { "POST /api/chat/settings": () => refused(limitRefusal) };
  await fire($("#chat-memory-chars-form"), "submit");
  assert.equal($("#chat-memory-chars-error").textContent, limitRefusal);
  assert.equal(chars.value, "4000");
  assert.ok($("#chat-memory-chars-dialog").open);
  routes = {};
  await fire($("#chat-memory-chars-form"), "submit");
  await tick();
  assert.deepEqual(posts("/api/chat/settings").at(-1).body, { memory_chars: 4000 });
  assert.equal(now("chars"), "4,000 characters");
  assert.match($("#chat-memory-status").textContent, /of 4,000 characters/);
  await fire($("#chat-memory-chars-change"), "click");
  assert.equal(chars.value, "4000");
  await fire($("#chat-memory-chars-cancel"), "click");
  assert.ok(!$("#chat-memory-chars-dialog").open);

  const turnOff = $("#chat-memory-off");
  assert.ok(!turnOff.hidden);
  turnOff.focus();
  await fire(turnOff, "click");
  await tick();
  assert.deepEqual(posts("/api/chat/settings").at(-1).body, { memory_model: null });
  assert.equal(now("model"), "Off");
  assert.ok(turnOff.hidden);
  assert.equal(document.activeElement, $("#chat-memory-model-change"));
  sandbox.settingsApply("");
  off();
  assert.ok(item("fact"), "turning off updates does not erase existing items");

  await fire(choose, "click");
  select.value = "copilot:gpt-mini";
  await save();
  await tick();
  const panelOff = $("#chat-memory-panel-off");
  assert.ok(!panelOff.hidden);
  const sent = posts("/api/chat/settings").length;
  panelOff.focus();
  await fire(panelOff, "click");
  await tick();
  assert.deepEqual(posts("/api/chat/settings").slice(sent).map((r) => r.body), [{ memory_model: null }]);
  off();
  assert.equal(document.activeElement, choose);
  assert.ok(item("fact"));
}

/** A memory model saved while another chat setting saves: whichever answer comes last, though it
 * is the older, both changes stay. */
async function overlappingSavesCases() {
  const before = structuredClone(server.settings);
  routes = { "GET /api/chat/settings?retention_days=30": () => ({ body: { due: 0 } }) };
  const model = { provider: "copilot", model: "gpt-mini", labels: ["General"] };
  const saves = {
    memory_model: () => sandbox.saveChatMemorySetting("panel-off", { memory_model: model }),
    context_tokens: () => {
      P.chatList.context.typed = "50000";
      return sandbox.saveChatContextLimit();
    },
    retention_days: () => {
      Object.assign(P.chatList.retention, { choice: "days", days: "30" });
      return sandbox.saveChatRetention();
    },
  };
  for (const [first, second] of [["context_tokens", "memory_model"], ["retention_days", "memory_model"], ["memory_model", "context_tokens"]]) {
    server.settings = structuredClone(before);
    await sandbox.loadChatSettings();
    let release;
    const held = new Promise((resolve) => { release = resolve; });
    routes["POST /api/chat/settings"] = (request) => {
      const { body } = served(request)(request);
      return { body: first in request.body ? held.then(() => body) : body };
    };
    const older = saves[first]();
    await tick();
    await saves[second]();
    release();
    await older;
    await tick();
    for (const key of [first, second]) {
      assert.notDeepEqual(server.settings[key], before[key]);
      assert.deepEqual(JSON.parse(JSON.stringify(P.chatList.settings[key])), server.settings[key], `${key} after ${first}'s answer came last`);
    }
  }
  routes = {};
  server.settings = before;
  await sandbox.loadChatSettings();
}

async function stateCases() {
  // Nothing remembered yet: what fills it, as there is a light model to, or not.
  await open("m3");
  assert.equal($("#chat-memory-items").textContent,
    "Nothing remembered yet. After each answer, the light model on this agent notes this conversation's goals, decisions, facts and steps here, each with the turns it comes from.");
  assert.equal($("#chat-memory-status").textContent, "");
  server.memory.m3.light_model = false;
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m3" });
  await tick();
  await memorySettingsCases();
  await overlappingSavesCases();
  // One that can't be read says why, and that the next update makes it again.
  Object.assign(server.memory.m3, { state: "corrupt", why: "expected value at line 1 column 1", light_model: true, items: [] });
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m3" });
  await tick();
  const corrupt = $("#chat-memory-items").querySelector(".chat-memory-empty");
  assert.equal(corrupt.textContent, "What it remembered can't be read (expected value at line 1 column 1): the next update makes it again from this conversation.");
  assert.match(corrupt.className, /warn-text/);
  // A read that fails says why in the agent's words, with Try again.
  routes = { "GET /api/chat/conversations/m3/memory": () => ({ status: 503, body: { error: "The agent is busy: try again." } }) };
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m3" });
  await tick();
  assert.ok(!$("#chat-memory-failed").hidden);
  assert.equal($("#chat-memory-error").textContent, "The agent is busy: try again.");
  routes = {};
  Object.assign(server.memory.m3, { state: "missing", why: null });
  const reads = memoryReads("m3");
  await fire($("#chat-memory-retry"), "click");
  await tick();
  assert.equal(memoryReads("m3"), reads + 1);
  assert.ok($("#chat-memory-failed").hidden);
  assert.match($("#chat-memory-items").textContent, /^Nothing remembered yet\. /);

  // Not shown, an update is read once it shows again; the session's end forgets it all.
  sandbox.chooseChat("all");
  sandbox.onChatMemoryEvent({ type: "chat-memory", conversation: "m3" });
  assert.equal(memoryReads("m3"), reads + 1, "nothing is read while it isn't shown");
  sandbox.chooseChat("ask");
  await tick();
  assert.equal(memoryReads("m3"), reads + 2);
  sandbox.forgetChatList();
  assert.equal(P.chat.memory.panel, null);
  assert.equal($("#chat-memory-items").children.length, 0);
}

(async () => {
  layoutCases();
  await toggleCases();
  await citeCases();
  await editCases();
  await pinForgetCases();
  await correctionCases();
  await keepCases();
  await offerCases();
  await stateCases();
  console.log("ok: what a conversation remembers shows beside it on request (kept by this browser, nothing read while hidden): its items with their kinds, badges, labels and the turns they come from, which show those turns, older pages read first; Edit, Pin, Forget with Restore and the forgotten items; Mark as correction under each answer and the items its update changed; Keep this to a topic or the decisions only on the owner's click, and the items a long conversation offers, none kept on its own; its empty, unreadable and failed states");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
