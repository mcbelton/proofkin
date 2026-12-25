const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, slice, statement } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");
const eol = String.fromCharCode(10);
// New conversation is the list's (tests/chat_conversations.test.cjs), for every responder.
assert(app.includes('$("#chat-new").addEventListener("click", newAskConversation);'));
// The elapsed time of a running question goes on counting, and the live stream updates its turn.
assert(app.includes('document.querySelectorAll(".ask-elapsed[data-start]")'));
assert(/renderTasks\(\);\s+syncAskTurn\(task\);/.test(app));

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
    this.value = "";
    this.parentElement = {};
    this.parent = null;
    this.root = false;
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  get isConnected() { return this.root || Boolean(this.parent?.isConnected); }
  append(...children) {
    for (const child of children) child.parent = this;
    this.children.push(...children);
  }
  replaceChildren(...children) {
    for (const child of this.children) child.parent = null;
    // As in a browser, a string is a text of its own.
    children = children.map((child) => (typeof child === "string" ? new Node(null, child) : child));
    for (const child of children) child.parent = this;
    this.children = children;
  }
  replaceWith(node) {
    const siblings = this.parent.children;
    siblings[siblings.indexOf(this)] = node;
    node.parent = this.parent;
    this.parent = null;
  }
  setAttribute(name, value) { this.attrs[name] = value; }
  getAttribute(name) { return name in this.attrs ? this.attrs[name] : null; }
  hasAttribute(name) { return name in this.attrs; }
  removeAttribute(name) { delete this.attrs[name]; }
  addEventListener(type, listener) { this.listeners[type] = listener; }
  click() { this.listeners.click?.({ currentTarget: this, preventDefault() {} }); }
  querySelector(tag) {
    for (const child of this.children) {
      if (child.tag === tag) return child;
      const found = child.querySelector(tag);
      if (found) return found;
    }
    return null;
  }
  focus() { this.focused = true; }
}

const [signedOut, signedIn, agents, peer, answers] = JSON.parse(process.argv[2]);
const sendLabel = new Node("span");
const nodes = new Map();
const $ = (selector) => {
  if (!nodes.has(selector)) {
    const node = new Node(selector);
    node.root = true;
    nodes.set(selector, node);
  }
  return nodes.get(selector);
};
$("#send-btn").append(sendLabel);
// Busy, Send says so and stays enabled, so that it keeps the focus (#2670).
const sendBusy = () => $("#send-btn").getAttribute("aria-disabled") === "true" && !$("#send-btn").disabled;
$("#ask-feed").hidden = true;
$("#chat-lookup").checked = true; // Work IQ must not honor the model responder's lookup checkbox.
const state = {
  mode: "chat", me: { providers: ["copilot"] }, tasks: [], runs: [],
  trusted: [{ id: peer, name: "Teammate" }],
  peers: [{ id: peer, capabilities: ["copilot"], chat_context: true, shares: [{ name: "data" }] }],
};
const chat = { active: "ask", lookup: null, m365: { account: null, agents: [] }, thread: { id: null, conversation: null, turns: [] } };
const posted = [];
const deleted = [];
// What POST /api/chat/ask answers, in order: a task, or a promise of one.
const replies = [];
let listings = 0;
// The conversations the agent keeps each question in, with how it ended (#1744): each ask's
// conversation, task, question and responder; GET /api/chat/conversations/{id} answers with them.
const asks = [];
let started = 0;
const keptView = (id) => {
  const mine = asks.filter((a) => a.conversation === id);
  const messages = [];
  let answering = false;
  for (const { task, prompt, target } of mine) {
    messages.push({ role: "owner", text: prompt, at_ms: 1, task });
    const t = state.tasks.find((x) => x.id === task);
    if (!t || t.status === "running") {
      answering = true;
      continue;
    }
    messages.push({
      role: "answer", by: target, task, at_ms: 2, text: t.output ?? "",
      ...(t.status === "done" ? { account: "owner", m365: true } : { ended: t.status }),
      ...(t.workiq_ask ? { sources: t.workiq_ask.sources, withheld: t.workiq_ask.withheld } : {}),
    });
  }
  const latest = mine.at(-1)?.target;
  // Named as the agent names the responder asked.
  const name = latest === "workiq" ? "Microsoft 365 Copilot" : `Work IQ agent ${latest?.slice("workiq:".length)}`;
  return { id, title: mine[0]?.prompt, with: { kind: "ask", target: latest, name }, messages, m365: true, answering };
};
const page = loadApp({
  Node, state, chat, workiq: signedOut, authLost: false, composerBusy: false, openResults: new Map(),
  crypto: require("node:crypto").webcrypto,
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  ICONS: {}, renderMarkdown: (text) => new Node(null, text),
}, statement("const STATUS_TEXT ="), statement("const WAITING_ON ="),
slice("function chatAskTargets()", "function showChatContext("));
Object.assign(page, {
  $, stamp: () => "now", duration: () => "1s", providerLabel: () => "Copilot", promptNode: () => null,
  icon: () => null,
  showChatContext() {}, async loadWorkiq() {}, toast(text) { throw new Error(`unexpected toast: ${text}`); },
  updateComposer: () => page.renderChatAsk(), updateChatAudience: () => page.renderChatAsk(),
  // The list of conversations beside the chat (tests/chat_conversations.test.cjs) isn't on this page.
  renderChatList() {}, async loadChats() {},
  // As the page does with a task from the live stream.
  upsertTask: (task) => {
    const i = state.tasks.findIndex((t) => t.id === task.id);
    if (i < 0) state.tasks.push(task);
    else state.tasks[i] = task;
    page.syncAskTurn(task);
  },
  api: async (route, request) => {
    if (route === "/api/workiq/agents") { listings++; return agents; }
    const kept = /^\/api\/chat\/conversations\/(\w+)$/.exec(route);
    if (kept && !request) return keptView(kept[1]);
    if (request.method === "DELETE") {
      deleted.push(route);
      return { cancelled: Number(route.split("/").pop()) };
    }
    assert.equal(route, "/api/chat/ask");
    assert.equal(request.method, "POST");
    // The question is already shown and the box cleared while the request is sent.
    assert.equal($("#chat-input").value, "");
    assert.equal(sendLabel.textContent, "Asking…");
    assert(sendBusy(), "busy, Send stays focusable (#2670)");
    const body = JSON.parse(request.body);
    posted.push(body);
    // Kept in the conversation it goes on in, or in a new one.
    const conversation = body.conversation ?? `c${++started}`;
    return Promise.resolve(replies.shift()).then((task) => {
      asks.push({ conversation, task: task.id, prompt: body.prompt, target: body.target });
      return { ...task, conversation, archived_conversation: null };
    });
  },
});
const scripts = ["m365.js", "models.js"].map((file) => fs.readFileSync(path.join(ui, file), "utf8"));
vm.runInContext(scripts.join(eol), page);

const tick = () => new Promise((resolve) => setImmediate(resolve));
const feed = () => $("#ask-feed").textContent;
const buttons = (node) => node.tag === "button" ? [node] : node.children.flatMap(buttons);
const button = (text) => {
  const found = buttons($("#ask-feed")).filter((b) => b.textContent === text);
  assert.equal(found.length, 1, `${text}: ${feed()}`);
  return found[0];
};
const running = (task, extra = {}) => ({
  ...task, status: "running", output: null, workiq_ask: null, progress: null, finished_ms: null, ...extra,
});

async function check() {
  const responder = $("#chat-responder");
  const options = () => responder.children.map(({ attrs, textContent }) => [attrs.value, textContent]);
  page.syncChatWorkiq();
  assert.equal(listings, 0);
  assert(!options().some(([value]) => value.startsWith("workiq")));
  assert.match($("#chat-workiq-hint").textContent, /proofkin auth login workiq --profile owner/);
  // Its command's words whole on one line (#1676): never -- / profile, as the UX check saw it.
  assert.deepEqual($("#chat-workiq-hint").children.filter((part) => part.className === "whole-word")
    .map((part) => part.textContent), ["--profile", "--cli."]);

  page.workiq = signedIn;
  page.syncChatWorkiq();
  await tick();
  assert.equal(listings, 1);
  assert.deepEqual(options().slice(-3), [
    ["workiq", "Microsoft 365 Copilot (Work IQ)"],
    ["workiq:sales:1", "Sales (Work IQ)"],
    ["workiq:hr", "People help (Work IQ)"],
  ]);
  assert.deepEqual(options().filter(([value]) => value.includes(peer)), [[`${peer}:copilot`, "Teammate (Copilot)"]]);
  responder.value = "workiq:sales:1";
  page.renderChatAsk();
  assert($("#chat-model").parentElement.hidden && $("#chat-effort").parentElement.hidden);
  assert($("#chat-lookup-options").hidden);
  assert($("#chat-audience").hidden);
  assert.match($("#chat-help-audience").textContent, /Follow-ups include recent turns/);
  assert(!$("#ask-feed").hidden && $("#feed").hidden);
  assert.equal(sendLabel.textContent, "Ask Microsoft 365");

  const send = async (prompt) => {
    $("#chat-input").value = prompt;
    await page.submitComposer();
    assert(!$("#chat-error").textContent, $("#chat-error").textContent);
  };

  // The question shows at once, with what is happening, the elapsed time and Stop.
  const [first, next, restart] = answers;
  let answer;
  replies.push(new Promise((resolve) => { answer = resolve; }));
  await send(first.prompt);
  assert.equal($("#chat-input").value, "");
  assert.equal($("#chat-input").rows, 1);
  assert(feed().includes(first.prompt), feed());
  assert(feed().includes("Asking Sales… 1s"), feed());
  // The line isn't a live region, so its counts aren't read out as they change; the turn's own
  // polite status says what a screen reader hears (#2757, tests/ask_status.test.cjs).
  const asking = $("#ask-feed").children[0];
  assert.equal(asking.querySelector("span").attrs.role, undefined);
  assert.equal(asking.children.find((part) => part.className === "ask-heard visually-hidden").attrs.role, "status");
  assert.equal(button("Stop").disabled, true); // Until the server names the task.
  // Named with what it says first (WCAG 2.5.3).
  assert.equal(button("Stop").attrs["aria-label"], "Stop this question");
  assert(sendBusy() && sendLabel.textContent === "Asking…");
  // Not kept yet: the agent names the conversation it keeps the question in.
  assert.equal(chat.thread.id, null);
  answer(running(first));
  await tick();
  assert.equal(button("Stop").disabled, false);
  assert.deepEqual(state.tasks.map((t) => [t.id, t.status]), [[first.id, "running"]]);
  assert.equal(chat.thread.id, "c1");
  assert.equal(chat.thread.conversation.answering, true);

  // Then each step Work IQ reports, the answer as it arrives, and the answer.
  page.upsertTask(running(first, { progress: { text: "Searching your mail" } }));
  assert(feed().includes("Asking Sales… 1sSearching your mail"), feed());
  page.upsertTask(running(first, { progress: { text: "Writing the answer" }, output: "The launch moved" }));
  assert(feed().includes("Writing the answerThe launch moved"), feed());
  assert(!feed().includes("Searching your mail"), feed());
  page.upsertTask(first);
  assert.match(feed(), /The launch moved to May.*Launch plan.*Results withheld by Work IQ: 1/);
  assert(!feed().includes("Asking Sales"), feed());
  // An answer offers Quote in question, to bring it along to whoever is asked next (#2061).
  assert.deepEqual(buttons($("#ask-feed")).map((b) => b.textContent), ["Quote in question"]);
  assert.equal(chat.thread.id, "c1");
  assert(!sendBusy() && !$("#send-btn").disabled && sendLabel.textContent === "Ask Microsoft 365");
  const card = page.taskNode(state.tasks[0]);
  assert.match(card.textContent, /The launch moved to May.*Launch plan/);
  const links = (node) => node.tag === "a" ? [node.attrs.href] : node.children.flatMap(links);
  assert.deepEqual(links(card), [first.workiq_ask.sources[0].link]);
  assert.deepEqual(links($("#ask-feed")), links(card));
  assert(!card.textContent.includes("Step undefined"));
  page.syncAskTurns([{ id: first.id, title: "First question", status: "done", has_output: true }]);
  page.renderAskConversation();
  assert.match(feed(), /The launch moved to May.*Launch plan/);
  assert.deepEqual(links($("#ask-feed")), links(card));

  // A follow-up continues the conversation; one answered before the reply shows at once.
  replies.push(next);
  await send(next.prompt);
  await tick();
  assert.match(feed(), /The launch moved to May.*The source file confirms May/);
  assert.equal(chat.thread.id, "c1");

  // Stop: the turn says it was stopped, and the earlier turns stay.
  const slow = { id: 900, prompt: "Slowly: who moved it?", target: next.target, workiq: true, started_ms: 1 };
  replies.push(running(slow));
  await send(slow.prompt);
  await tick();
  button("Stop").click();
  assert.deepEqual(deleted, ["/api/tasks/900"]);
  assert.equal(button("Stopping…").disabled, true);
  assert.equal(button("Stopping…").attrs["aria-label"], "Stopping this question");
  await tick();
  page.upsertTask({ ...slow, status: "cancelled", output: "Stopped by you before Microsoft 365 answered." });
  assert.match(feed(), /The launch moved to May.*The source file confirms May.*Slowly: who moved it\?/);
  assert(feed().includes("Stopped by you before Microsoft 365 answered."), feed());
  assert.equal(chat.thread.id, "c1");
  assert(!sendBusy() && !$("#send-btn").disabled);

  // Try again asks once more, named as it says, what it does in its tooltip: the stopped turn
  // stays, as the conversation keeps it. Past the limit, the new turn says it took too long.
  assert.deepEqual([button("Try again").attrs["aria-label"], button("Try again").attrs.title], [undefined, "Ask this question again"]);
  replies.push(running({ ...slow, id: 901 }));
  button("Try again").click();
  await tick();
  assert.match(feed(), /Stopped by you before Microsoft 365 answered\.Try again.*Slowly: who moved it\?.*Asking Sales…/);
  const tooLong = "Microsoft 365 took too long to answer: no answer in 3 minutes.";
  page.upsertTask({ ...slow, id: 901, status: "failed", output: tooLong });
  assert(feed().includes(tooLong), feed());
  assert.equal(buttons($("#ask-feed")).filter((b) => b.textContent === "Try again").length, 2);
  const failed = $("#ask-feed").children.at(-1).children.find((n) => n.textContent === tooLong);
  assert.equal(failed.attrs.role, "alert");
  assert.match(feed(), /The launch moved to May.*The source file confirms May/);

  // After a reload, the conversation comes back whole, as the agent keeps it, and a question
  // still running in it comes back as a running turn.
  asks.push({ conversation: "c1", task: 902, prompt: slow.prompt, target: slow.target });
  state.tasks.push(running({ ...slow, id: 902 }, { progress: { text: "Searching your mail" } }));
  chat.thread = { id: "c1", conversation: null, turns: [] };
  await page.chatReloadThread();
  assert.match(feed(), /The launch moved to May.*The source file confirms May.*Stopped by you before Microsoft 365 answered\..*took too long/);
  assert(feed().includes("Slowly: who moved it?Sales (Work IQ)Asking Sales… 1sSearching your mail"), feed());
  assert.equal(button("Stop").disabled, false);
  assert(sendBusy());
  // The answer came while the stream was down. Only the conversation has its text.
  state.tasks[state.tasks.length - 1] = { ...slow, id: 902, status: "done", output: "Answered while disconnected." };
  page.syncAskTurns([{ id: 902, title: slow.prompt, status: "done", has_output: true }]);
  await tick();
  assert.match(feed(), /Answered while disconnected\./);
  assert(!sendBusy());

  // New conversation: the next question starts another, and the agent keeps it apart.
  page.newAskConversation();
  assert(!feed().includes(first.prompt));
  replies.push(restart);
  await send(restart.prompt);
  await tick();
  assert(feed().includes(restart.output), feed());
  assert.equal(chat.thread.id, "c2");
  const asked = (task, conversation) => ({
    target: task.target, prompt: task.prompt, ...(conversation === undefined ? {} : { conversation }),
  });
  // Each question goes with its own id (#2064), Try again's too: it asks once more.
  const ids = posted.map((body) => body.question_id);
  for (const id of ids) assert.match(id, /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
  assert.equal(new Set(ids).size, ids.length, "each question its own id");
  assert.deepEqual(posted.map(({ question_id: _, ...body }) => body), [
    asked(first), asked(next, "c1"), asked(slow, "c1"), asked(slow, "c1"), asked(restart),
  ]);
  page.workiq = signedOut;
  page.syncChatWorkiq();
  assert(!options().some(([value]) => value.startsWith("workiq")));
  // The conversation stays, as it is kept; its responder can't answer now, and the line says so.
  assert(!$("#ask-feed").hidden && feed().includes(restart.output), feed());
  assert.equal(responder.value, "");
  assert.equal($("#chat-audience").hidden, false, "an unavailable responder is announced outside Help");
  assert.equal($("#chat-audience").textContent,
    "Microsoft 365 agent sales:1 (Work IQ) answered here last and can't answer now. Choose a responder to go on.");
  console.log("ok: Microsoft 365 Ask shows the question at once, its progress, Stop and Try again, in the conversation the agent keeps");
}

check().catch((error) => { console.error(error); process.exitCode = 1; });
