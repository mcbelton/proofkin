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

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.value = "";
    this.parentElement = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
  querySelector() { return sendLabel; }
  focus() { this.focused = true; }
}

const [signedOut, signedIn, agents, peer, answers] = JSON.parse(process.argv[2]);
const sendLabel = new Node("span");
const nodes = new Map();
const $ = (selector) => {
  if (!nodes.has(selector)) nodes.set(selector, new Node(selector));
  return nodes.get(selector);
};
$("#ask-feed").hidden = true;
$("#chat-lookup").checked = true; // Work IQ must not honor the model responder's lookup checkbox.
const state = {
  mode: "chat", me: { providers: ["copilot"] }, tasks: [], runs: [],
  trusted: [{ id: peer, name: "Teammate" }],
  peers: [{ id: peer, capabilities: ["copilot"], chat_context: true, shares: [{ name: "data" }] }],
};
const chat = { active: "ask", lookup: null, m365: { account: null, agents: [] }, thread: { id: null, turns: [] } };
const posted = [];
let listings = 0;
const page = {
  $, Node, state, chat, workiq: signedOut, authLost: false, composerBusy: false, openResults: new Map(),
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  stamp: () => "now", duration: () => "1s", providerLabel: () => "Copilot", promptNode: () => null,
  ICONS: {}, icon: () => null, renderMarkdown: (text) => new Node(null, text),
  showChatContext() {}, async loadWorkiq() {},
  updateComposer: () => page.renderChatAsk(), updateChatAudience: () => page.renderChatAsk(),
  upsertTask: (task) => state.tasks.push(task),
  api: async (route, request) => {
    if (route === "/api/workiq/agents") { listings++; return agents; }
    assert.equal(route, "/api/chat/ask");
    assert.equal(request.method, "POST");
    assert.equal(sendLabel.textContent, "Asking…");
    assert($("#send-btn").disabled);
    posted.push(JSON.parse(request.body));
    return answers[posted.length - 1];
  },
};
const scripts = ["m365.js", "models.js"].map((file) => fs.readFileSync(path.join(ui, file), "utf8"));
vm.runInNewContext([...scripts, statuses, composer, ...declarations].join(eol), page);

async function check() {
  const responder = $("#chat-responder");
  const options = () => responder.children.map(({ attrs, textContent }) => [attrs.value, textContent]);
  page.syncChatWorkiq();
  assert.equal(listings, 0);
  assert(!options().some(([value]) => value.startsWith("workiq")));
  assert.match($("#chat-workiq-hint").textContent, /proofkin auth login workiq --profile owner/);

  page.workiq = signedIn;
  page.syncChatWorkiq();
  await new Promise((resolve) => setImmediate(resolve));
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

  const send = async (task) => {
    $("#chat-input").value = task.prompt;
    await page.submitComposer();
    assert(!$("#chat-error").textContent, $("#chat-error").textContent);
  };
  await send(answers[0]);
  assert.match($("#ask-feed").textContent, /The launch moved to May.*Launch plan.*Results withheld by Work IQ: 1/);
  const card = page.taskNode(state.tasks[0]);
  assert.match(card.textContent, /The launch moved to May.*Launch plan/);
  const links = (node) => node.tag === "a" ? [node.attrs.href] : node.children.flatMap(links);
  assert.deepEqual(links(card), [answers[0].workiq_ask.sources[0].link]);
  assert.deepEqual(links($("#ask-feed")), links(card));
  assert(!card.textContent.includes("Step undefined"));
  await send(answers[1]);
  assert.match($("#ask-feed").textContent, /The source file confirms May/);
  assert.equal($("#chat-new-ask").disabled, false);
  page.newWorkiqConversation();
  assert(!$("#ask-feed").textContent.includes(answers[0].prompt));
  assert.equal(state.tasks.length, 2);
  await send(answers[2]);
  assert.deepEqual(posted, answers.map((task, i) => ({
    target: task.target, prompt: task.prompt, ...(i === 1 ? { conversation: answers[0].conversation } : {}),
  })));
  page.workiq = signedOut;
  page.syncChatWorkiq();
  assert(!options().some(([value]) => value.startsWith("workiq")));
  assert($("#ask-feed").hidden);
  console.log("ok: private Microsoft 365 Ask and follow-ups");
}

check().catch((error) => { console.error(error); process.exitCode = 1; });
