const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(path.dirname(__dirname), "ui");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const eol = String.fromCharCode(10);
const composer = app.slice(app.indexOf("function chatAskTargets()"), app.indexOf("function showChatContext("));
const declarations = ["el", "chatName", "externalLink", "async submitComposer", "shownStatus", "waitKind", "taskWait",
  "waitingTitle", "statusNode", "taskStatusText", "reviewText", "stepRetryChoice", "stepRetryNode",
  "taskNode", "resultContent"].map((name) => {
  const start = name.startsWith("async ") ? `async function ${name.slice(6)}(` : `function ${name}(`;
  return start + app.split(start)[1].split(eol + "}")[0] + eol + "}";
});
const statuses = "const STATUS_TEXT = " + app.split("const STATUS_TEXT = ")[1].split("};")[0] + "};"
  + eol + "const WAITING_ON = " + app.split("const WAITING_ON = ")[1].split("};")[0] + "};";
assert(app.includes('$("#chat-new-ask").addEventListener("click", newWorkiqConversation)'));
// The elapsed time of a running question goes on counting, and the live stream updates its turn.
assert(app.includes('document.querySelectorAll(".ask-elapsed[data-start]")'));
assert(/renderTasks\(\);\s+syncWorkiqTurn\(task\);/.test(app));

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
$("#ask-feed").hidden = true;
$("#chat-lookup").checked = true; // Work IQ must not honor the model responder's lookup checkbox.
const state = {
  mode: "chat", me: { providers: ["copilot"] }, tasks: [], runs: [],
  trusted: [{ id: peer, name: "Teammate" }],
  peers: [{ id: peer, capabilities: ["copilot"], chat_context: true, shares: [{ name: "data" }] }],
};
const chat = { active: "ask", lookup: null, m365: { account: null, agents: [] }, thread: { id: null, turns: [] } };
const posted = [];
const deleted = [];
// What POST /api/chat/ask answers, in order: a task, or a promise of one.
const replies = [];
let listings = 0;
const page = {
  $, Node, state, chat, workiq: signedOut, authLost: false, composerBusy: false, openResults: new Map(),
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  stamp: () => "now", duration: () => "1s", providerLabel: () => "Copilot", promptNode: () => null,
  ICONS: {}, icon: () => null, renderMarkdown: (text) => new Node(null, text),
  showChatContext() {}, async loadWorkiq() {}, toast(text) { throw new Error(`unexpected toast: ${text}`); },
  updateComposer: () => page.renderChatAsk(), updateChatAudience: () => page.renderChatAsk(),
  // As the page does with a task from the live stream.
  upsertTask: (task) => {
    const i = state.tasks.findIndex((t) => t.id === task.id);
    if (i < 0) state.tasks.push(task);
    else state.tasks[i] = task;
    page.syncWorkiqTurn(task);
  },
  api: async (route, request) => {
    if (route === "/api/workiq/agents") { listings++; return agents; }
    if (request.method === "DELETE") {
      deleted.push(route);
      return { cancelled: Number(route.split("/").pop()) };
    }
    assert.equal(route, "/api/chat/ask");
    assert.equal(request.method, "POST");
    // The question is already shown and the box cleared while the request is sent.
    assert.equal($("#chat-input").value, "");
    assert.equal(sendLabel.textContent, "Asking…");
    assert($("#send-btn").disabled);
    posted.push(JSON.parse(request.body));
    return replies.shift();
  },
};
const scripts = ["m365.js", "models.js"].map((file) => fs.readFileSync(path.join(ui, file), "utf8"));
vm.runInNewContext([...scripts, statuses, composer, ...declarations].join(eol), page);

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
  assert($("#chat-model").parentElement.hidden && $("#chat-lookup-options").hidden);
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
  assert(feed().includes(first.prompt), feed());
  assert(feed().includes("Asking Sales… 1s"), feed());
  assert.equal($("#ask-feed").children[0].querySelector("span").attrs.role, "status");
  assert.equal(button("Stop").disabled, true); // Until the server names the task.
  assert($("#send-btn").disabled && sendLabel.textContent === "Asking…");
  assert.equal($("#chat-new-ask").disabled, true);
  answer(running(first));
  await tick();
  assert.equal(button("Stop").disabled, false);
  assert.deepEqual(state.tasks.map((t) => [t.id, t.status]), [[first.id, "running"]]);

  // Then each step Work IQ reports, the answer as it arrives, and the answer.
  page.upsertTask(running(first, { progress: { text: "Searching your mail" } }));
  assert(feed().includes("Asking Sales… 1sSearching your mail"), feed());
  page.upsertTask(running(first, { progress: { text: "Writing the answer" }, output: "The launch moved" }));
  assert(feed().includes("Writing the answerThe launch moved"), feed());
  assert(!feed().includes("Searching your mail"), feed());
  page.upsertTask(first);
  assert.match(feed(), /The launch moved to May.*Launch plan.*Results withheld by Work IQ: 1/);
  assert(!feed().includes("Asking Sales"), feed());
  assert.equal(buttons($("#ask-feed")).length, 0);
  assert.equal(chat.thread.id, first.id);
  assert(!$("#send-btn").disabled && sendLabel.textContent === "Ask Microsoft 365");
  assert.equal($("#chat-new-ask").disabled, false);
  const card = page.taskNode(state.tasks[0]);
  assert.match(card.textContent, /The launch moved to May.*Launch plan/);
  const links = (node) => node.tag === "a" ? [node.attrs.href] : node.children.flatMap(links);
  assert.deepEqual(links(card), [first.workiq_ask.sources[0].link]);
  assert.deepEqual(links($("#ask-feed")), links(card));
  assert(!card.textContent.includes("Step undefined"));

  // A follow-up continues the conversation; one answered before the reply shows at once.
  replies.push(next);
  await send(next.prompt);
  await tick();
  assert.match(feed(), /The launch moved to May.*The source file confirms May/);
  assert.equal(chat.thread.id, next.id);

  // Stop: the turn says it was stopped, and the earlier turns stay.
  const slow = { id: 900, prompt: "Slowly: who moved it?", target: next.target, workiq: true, started_ms: 1 };
  replies.push(running(slow));
  await send(slow.prompt);
  await tick();
  button("Stop").click();
  assert.deepEqual(deleted, ["/api/tasks/900"]);
  assert.equal(button("Stopping…").disabled, true);
  await tick();
  page.upsertTask({ ...slow, status: "cancelled", output: "Stopped by you before Microsoft 365 answered." });
  assert.match(feed(), /The launch moved to May.*The source file confirms May.*Slowly: who moved it\?/);
  assert(feed().includes("Stopped by you before Microsoft 365 answered."), feed());
  assert.equal(chat.thread.id, next.id);
  assert(!$("#send-btn").disabled);

  // Try again asks once more; past the limit, the turn says it took too long.
  replies.push(running({ ...slow, id: 901 }));
  button("Try again").click();
  await tick();
  assert(!feed().includes("Stopped by you"), feed());
  assert(feed().includes("Asking Sales…"), feed());
  const tooLong = "Microsoft 365 took too long to answer: no answer in 3 minutes.";
  page.upsertTask({ ...slow, id: 901, status: "failed", output: tooLong });
  assert(feed().includes(tooLong), feed());
  button("Try again");
  const failed = $("#ask-feed").children.at(-1).children.find((n) => n.textContent === tooLong);
  assert.equal(failed.attrs.role, "alert");
  assert.match(feed(), /The launch moved to May.*The source file confirms May/);

  // After a reload, a question still running comes back as a running turn.
  chat.thread = { id: null, turns: [] };
  state.tasks.push(running({ ...slow, id: 902 }, { progress: { text: "Searching your mail" } }));
  page.syncWorkiqTurns();
  assert(feed().includes("Slowly: who moved it?Sales (Work IQ)Asking Sales… 1sSearching your mail"), feed());
  assert.equal(button("Stop").disabled, false);
  assert($("#send-btn").disabled);
  page.upsertTask({ ...slow, id: 902, status: "cancelled", output: "Stopped by you before Microsoft 365 answered." });

  page.newWorkiqConversation();
  assert(!feed().includes(first.prompt));
  replies.push(restart);
  await send(restart.prompt);
  await tick();
  assert(feed().includes(restart.output), feed());
  const asked = (task, conversation) => ({
    target: task.target, prompt: task.prompt, ...(conversation === undefined ? {} : { conversation }),
  });
  assert.deepEqual(posted, [
    asked(first), asked(next, first.id), asked(slow, next.id), asked(slow, next.id), asked(restart),
  ]);
  page.workiq = signedOut;
  page.syncChatWorkiq();
  assert(!options().some(([value]) => value.startsWith("workiq")));
  assert($("#ask-feed").hidden);
  console.log("ok: Microsoft 365 Ask shows the question at once, its progress, Stop and Try again");
}

check().catch((error) => { console.error(error); process.exitCode = 1; });
