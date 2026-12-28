// Cases for writing a chat message (and the other Markdown text boxes): @ and # suggestions
// in the chat composer (ui/plan-suggest.js's list, ui/plan-text.js mentionAt, app.js's
// CHAT_SUGGEST_SOURCES) and the Markdown shortcuts that come with Write / Preview
// (ui/md-preview.js), in sections that tests/ui.rs runs one by one (or all, with no argument):
// - mentions: @ suggests the peers (online first) and this agent, the names a message shows
//   as chips, wherever a word starts but not in an e-mail address or code.
// - hashes: # suggests the squads and the issues the page knows, #N in the linked tracker's
//   repository.
// - choosing: the list is a combobox; Enter, Tab or a click types the choice in (undo takes it
//   back) and never sends the message; Esc closes it; closed, Enter sends as before.
// - bold, italic: Ctrl+B and Ctrl+I wrap the selection in ** and * and unwrap it again.
// - link: Ctrl+K makes the selection a link, its address selected to type over.
// - paste: pasting a web address over selected text makes the text a link to it.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement, take } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const eol = String.fromCharCode(10);
const slice = (source, from, to) => {
  const at = source.indexOf(from);
  assert.ok(at >= 0 && source.indexOf(to, at) > at, `has ${from}`);
  return source.slice(at, source.indexOf(to, at) + to.length);
};
const line = (source, re) => {
  const found = re.exec(source);
  assert.ok(found, `has ${re}`);
  return found[0];
};

// ---------- a small page: what the scripts use of the DOM ----------
class Text {
  constructor(data) {
    this.data = String(data);
    this.parentNode = null;
  }
  get textContent() { return this.data; }
}
class Element {
  constructor(tag, document) {
    this.localName = tag;
    this.tagName = tag.toUpperCase();
    this.ownerDocument = document;
    this.parentNode = null;
    this.childNodes = [];
    this.attrs = new Map();
    this.listeners = [];
    this.style = {};
    this.hidden = false;
    this.className = "";
    for (const k of ["scrollTop", "scrollLeft", "scrollHeight", "clientHeight", "offsetHeight"]) this[k] = 0;
  }
  get id() { return this.attrs.get("id") ?? ""; }
  set id(v) { this.attrs.set("id", String(v)); }
  get classList() {
    const names = () => this.className.split(/\s+/).filter(Boolean);
    const set = (list) => { this.className = [...new Set(list)].join(" "); };
    return {
      add: (...c) => set([...names(), ...c]),
      remove: (...c) => set(names().filter((n) => !c.includes(n))),
      contains: (c) => names().includes(c),
      toggle: (c, on) => ((on ?? !names().includes(c)) ? set([...names(), c]) : set(names().filter((n) => n !== c))),
    };
  }
  setAttribute(k, v) {
    if (k === "class") this.className = String(v);
    else this.attrs.set(k, String(v));
  }
  getAttribute(k) { return this.attrs.has(k) ? this.attrs.get(k) : null; }
  removeAttribute(k) { this.attrs.delete(k); }
  get children() { return this.childNodes.filter((n) => n instanceof Element); }
  get options() { return this.children; }
  get firstChild() { return this.childNodes[0] ?? null; }
  get lastChild() { return this.childNodes.at(-1) ?? null; }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(v) { this.replaceChildren(...(v === "" ? [] : [String(v)])); }
  insertAt(index, nodes) {
    for (const n of nodes.map((x) => (x instanceof Element || x instanceof Text ? x : new Text(x)))) {
      if (n.parentNode) n.parentNode.removeChild(n);
      n.parentNode = this;
      this.childNodes.splice(index++, 0, n);
    }
  }
  removeChild(node) {
    this.childNodes.splice(this.childNodes.indexOf(node), 1);
    node.parentNode = null;
  }
  append(...nodes) { this.insertAt(this.childNodes.length, nodes); }
  replaceChildren(...nodes) {
    for (const n of [...this.childNodes]) this.removeChild(n);
    this.append(...nodes);
  }
  replaceWith(...nodes) {
    const parent = this.parentNode;
    const at = parent.childNodes.indexOf(this);
    parent.removeChild(this);
    parent.insertAt(at, nodes);
  }
  addEventListener(type, f, capture = false) { this.listeners.push({ type, f, capture: Boolean(capture) }); }
  dispatchEvent(e) { return dispatch(this, e); }
  focus() { this.ownerDocument.activeElement = this; }
}

/// Dispatches `e` as a browser does: capture from the top, the target, bubbling up;
/// stopPropagation ends it.
function dispatch(target, e) {
  const event = Object.assign(e, {
    target,
    defaultPrevented: false,
    stopped: false,
    preventDefault() { this.defaultPrevented = true; },
    stopPropagation() { this.stopped = true; },
  });
  const up = [];
  for (let n = target.parentNode; n; n = n.parentNode) up.unshift(n);
  const run = (node, phase) => {
    for (const l of node.listeners) {
      if (event.stopped) return;
      if (l.type === event.type && (phase === "target" || l.capture === (phase === "capture"))) l.f.call(node, event);
    }
  };
  for (const n of up) if (!event.stopped) run(n, "capture");
  if (!event.stopped) run(target, "target");
  for (const n of [...up].reverse()) if (!event.stopped) run(n, "bubble");
  return !event.defaultPrevented;
}

// A text box: its text, its selection and the browser's editing.
class TextArea extends Element {
  constructor(document) {
    super("textarea", document);
    this.text = "";
    this.selectionStart = 0;
    this.selectionEnd = 0;
    this.selectionDirection = "none";
    this.readOnly = false;
    this.disabled = false;
  }
  get value() { return this.text; }
  set value(v) {
    this.text = String(v);
    this.selectionStart = this.selectionEnd = this.text.length;
  }
  get offsetTop() { return 40; }
  get offsetLeft() { return 10; }
  get offsetWidth() { return 600; }
  get clientWidth() { return 598; }
  setSelectionRange(a, b, direction = "none") {
    [this.selectionStart, this.selectionEnd, this.selectionDirection] = [a, b, direction];
  }
  setRangeText(text, from, to, mode) {
    this.value = this.value.slice(0, from) + text + this.value.slice(to);
    if (mode === "end") this.setSelectionRange(from + text.length, from + text.length);
  }
}

const walk = (node, test, found = []) => {
  if (test(node)) found.push(node);
  for (const child of node.childNodes ?? []) walk(child, test, found);
  return found;
};
const find = (node, test) => walk(node, test)[0];

// Endpoint ids as agents have them: 64 hex characters.
const ids = { me: "a".repeat(64), alice: "1".repeat(64), bob: "2".repeat(64), carol: "3".repeat(64), scribe: "4".repeat(64) };
// What the page knows: alice online, scribe (a digital worker of yours) online, carol offline
// at your request, bob on the allowlist only; the squads; plans in Tasks with their issues.
const KNOWN = {
  trusted: ["alice", "bob", "carol", "scribe"].map((name) => ({ id: ids[name], name })),
  peers: [
    { id: ids.alice, name: "alice", capabilities: ["copilot"], shares: [{ name: "data", access: "full" }, { name: "app", access: "full" }] },
    { id: ids.carol, name: "carol", capabilities: ["claude"], availability: { standby: true, pause: "at_your_request" } },
    { id: ids.scribe, name: "scribe", owner: "me-agent", capabilities: ["copilot"] },
  ],
  squads: [
    { name: "any", built_in: true, members: [{ name: "alice", online: true }, { name: "bob", online: false }] },
    { name: "dev", members: [{ name: "alice", online: true }, { name: "carol", online: false }] },
  ],
  tasks: [
    { id: 1, plan: 7, step: "notes", run: "r-7", prompt: "Write the notes", issue: { number: 3, url: "https://github.com/acme/docs/issues/3" },
      plan_issue: { number: 2, url: "https://github.com/acme/docs/issues/2" } },
    { id: 2, plan: 9, step: "fix", run: "r-9", prompt: "Fix the parser", issue: { number: 41, url: "https://github.com/acme/app/issues/41" },
      plan_issue: { number: 40, url: "https://github.com/acme/app/issues/40" } },
    { id: 3, plan: 9, step: "ok", run: "r-9", approval: true, prompt: "Is it right?", issue: { number: 42, url: "https://github.com/acme/app/issues/42" },
      plan_issue: { number: 40, url: "https://github.com/acme/app/issues/40" } },
  ],
  runs: [{ id: "r-9", title: "The parser handles every plan" }, { id: "r-7", title: "Release notes" }],
};
const linked = { linked: true, signed_in: true, tracker: { repo: "acme/app" } };

/// The chat composer and the plan editor's Describe tab, with the page's scripts loaded in
/// their order and app.js's own code that wires them (markdownBoxes, then init's line that
/// turns on the chat's suggestions, then its Enter that sends).
function page({ editing = true, tracker = linked } = {}) {
  const document = { activeElement: null, body: null };
  document.createElement = (tag) => (tag === "textarea" ? new TextArea(document) : new Element(tag, document));
  document.createElementNS = (_ns, tag) => document.createElement(tag);
  document.createTextNode = (data) => new Text(data);
  const undo = [];
  if (editing) {
    // The browser's own editing: what it types, its undo can take back.
    document.execCommand = (command, _ui, text) => {
      const box = document.activeElement;
      if (!(box instanceof TextArea) || !["insertText", "delete"].includes(command)) return false;
      undo.push({ box, value: box.value, at: [box.selectionStart, box.selectionEnd] });
      box.setRangeText(command === "delete" ? "" : text, box.selectionStart, box.selectionEnd, "end");
      dispatch(box, { type: "input", inputType: command, isComposing: false });
      return true;
    };
  }
  const h = (tag, attrs = {}, ...children) => {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    node.append(...children);
    return node;
  };
  document.body = h("body", {},
    h("form", { id: "composer" },
      h("div", { class: "input-row" },
        h("label", { for: "chat-input", class: "visually-hidden", id: "chat-label" }, "Message"),
        h("textarea", { id: "chat-input", rows: "2", "aria-describedby": "chat-audience" }),
        h("button", { id: "send-btn" }, "Send"))),
    h("div", { class: "field" }, h("label", { for: "plan-draft-goal" }, "What should the plan do?"), h("textarea", { id: "plan-draft-goal" })),
    h("div", { class: "field" }, h("label", { for: "plan-draft-note" }, "What should change?"), h("textarea", { id: "plan-draft-note" })));
  const $ = (selector) => find(document.body, (n) => n instanceof Element && `#${n.id}` === selector) ?? null;
  const sent = [];
  const warned = [];
  const context = loadApp({
    document, console: { ...console, warn: (...args) => warned.push(args.join(" ")) },
    getComputedStyle: () => ({ lineHeight: "20px", fontSize: "13px", paddingRight: "12px", borderLeftWidth: "1px", borderRightWidth: "1px" }),
    Event: class {
      constructor(type, init = {}) { Object.assign(this, { type, ...init }); }
    },
    innerHeight: 800,
    state: { me: { id: ids.me, name: "me-agent" }, feed: [], mode: "chat", ...structuredClone(KNOWN) },
    workerState: { owner: null, list: [{ id: ids.scribe, name: "scribe" }] },
  });
  Object.assign(context, {
    $,
    // What sending does is the page's (tests/chat_markdown.test.cjs); here, that it happened.
    submitComposer: (e) => {
      e.preventDefault();
      sent.push($("#chat-input").value);
    },
  });
  for (const file of ["markdown.js", "md-preview.js", "avatars.js", "plan-text.js", "models.js", "plan-suggest.js"]) {
    vm.runInContext(read(file), context, { filename: file });
  }
  const init = take("init");
  vm.runInContext([
    `let tracker = ${JSON.stringify(tracker)};`, "const trackLookups = new Map();",
    statement("const ACCESS_SHORT ="), statement("const PLAN_SUGGEST_SOURCES ="),
    statement("const CHAT_SUGGEST_SOURCES ="),
    // As init does: the switches, then the chat's suggestions, then the chat's Enter.
    "markdownBoxes();",
    line(init, /planSuggestions\(\)\?\.on\(\$\("#chat-input"\), true, CHAT_SUGGEST_SOURCES, \{ prose: true \}\);/),
    slice(init, '$("#chat-input").addEventListener("keydown", (press) => {', eol + "  });"),
  ].join(eol), context, { filename: "page" });
  const run = (code) => vm.runInContext(code, context);
  const input = $("#chat-input");
  /// Presses key `k` in `box` (with `more`, e.g. ctrlKey) as a browser does: keydown, keyup.
  const key = (k, more = {}, box = input) => {
    const e = {
      type: "keydown", key: k, code: /^[a-z]$/i.test(k) ? `Key${k.toUpperCase()}` : k,
      ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, isComposing: false, ...more,
    };
    dispatch(box, e);
    dispatch(box, { ...e, type: "keyup" });
    return e;
  };
  /// Types `s` at the caret as a person does: the text, then an input event.
  const type = (s, box = input) => {
    box.focus();
    const at = box.selectionStart;
    box.value = box.value.slice(0, at) + s + box.value.slice(box.selectionEnd);
    box.setSelectionRange(at + s.length, at + s.length);
    dispatch(box, { type: "input", inputType: "insertText", isComposing: false });
  };
  /// Writes `text` in `box`, "|" marking the caret or two of them the selection.
  const write = (text, box = input) => {
    box.focus();
    const [a, b] = [text.indexOf("|"), text.lastIndexOf("|")];
    box.value = text.replace(/\|/g, "");
    if (a < 0) return;
    box.setSelectionRange(a, a === b ? a : b - 1);
  };
  /// The box's text with its selection marked as write takes it.
  const shown = (box = input) => {
    const [a, b, v] = [box.selectionStart, box.selectionEnd, box.value];
    return a === b ? `${v.slice(0, a)}|${v.slice(a)}` : `${v.slice(0, a)}|${v.slice(a, b)}|${v.slice(b)}`;
  };
  const undoLast = () => {
    const last = undo.pop();
    last.box.value = last.value;
    last.box.setSelectionRange(...last.at);
  };
  const list = () => find(input.parentNode, (n) => n.localName === "ul" && n.getAttribute("role") === "listbox");
  const labels = () => list().options.map((o) => o.textContent);
  return {
    document, $, run, input, key, type, write, shown, undoLast, undo, sent, warned, list, labels,
    state: run("state"), trackLookups: run("trackLookups"),
    ...run("({ mdPreview, planSuggest, planText, chatRefs, CHAT_SUGGEST_SOURCES })"),
  };
}

/// What the box's preview shows (Write / Preview's own switch), then back to writing.
function previewOf(p, box = p.input) {
  const c = p.mdPreview.attach(box, {});
  c.previewOption.dispatchEvent({ type: "click" });
  assert.ok(c.previewing());
  const shownNow = c.preview.firstChild;
  c.writeOption.dispatchEvent({ type: "click" });
  return shownNow;
}

// ---------- @ ----------
async function mentionCases() {
  const p = page();
  p.write("Hi ");
  p.type("@");
  const list = p.list();
  assert.equal(list.hidden, false, "@ opens the list");
  // The peers, online first, each saying whether it is online in words, and whether it is a
  // digital worker; then this agent. Not folders, @workiq or @me: a message mentions agents.
  assert.deepEqual(p.labels(), [
    "@alice online",
    "@scribe online · digital worker",
    "@carol offline at your request",
    "@bob offline",
    "@me-agent this agent",
  ]);
  assert.match(p.run("document.body").textContent, /5 suggestions for the peer or agent to mention: Up and Down to choose, Enter or Tab to insert, Esc to close\./);
  // Each is a name a message shows as a chip.
  const refs = p.chatRefs();
  for (const label of p.labels()) assert.ok(refs.mentions.has(label.split(" ")[0].slice(1)), `${label} is a chip`);
  // Typing narrows it, case aside.
  p.type("S");
  assert.deepEqual(p.labels(), ["@scribe online · digital worker"]);
  // From what the page knows when asked: a peer allowlisted meanwhile is suggested.
  p.state.trusted.push({ id: "5".repeat(64), name: "sam" });
  p.type("a");
  assert.deepEqual(p.labels(), ["@sam offline"]);

  // Where a word starts, anywhere in the message; not in an e-mail address, code, a fenced
  // block or after another @ or #.
  const at = (withCaret) => {
    const pos = withCaret.indexOf("|");
    return p.planText.mentionAt(withCaret.replace("|", ""), pos);
  };
  assert.deepEqual({ ...at("Ask (@al|ice, then") }, { what: "mention", from: 5, to: 11, typed: "@al", next: "," });
  assert.deepEqual({ ...at("@|") }, { what: "mention", from: 0, to: 1, typed: "@", next: "" });
  assert.equal(at("Line one\nand @bo|b.").to, "Line one\nand @bob".length, "a sentence's full stop stays");
  for (const none of ["mail bob@al|", "`@al|", "```\n@al|", "@@al|", "#@al|", "x@|", "@alice |"]) {
    assert.equal(at(none), null, none);
  }
  assert.ok(at("```\ncode\n```\n@al|"), "after a fenced block");
  assert.ok(at("`a` @al|"), "after inline code");
  // In the message's text the list follows the caret: elsewhere, closed.
  p.write("mail bob@al|");
  p.type("i");
  assert.equal(list.hidden, true);
  await peopleCases();
  return "mentions";
}

async function peopleCases() {
  const { Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
  mount(read("index.html"), "main", 'class="main" id="main"');
  const state = { ...structuredClone(KNOWN), mode: "chat", me: { name: "ana-bot", id: ids.me, providers: ["copilot"] } };
  state.peers[0].chat_context = true;
  state.trusted.push({ name: "anabel", id: "5".repeat(64) });
  const timers = new Set();
  const runTimers = () => Promise.all([...timers].map((fn) => { timers.delete(fn); return fn(); }));
  const workiq = { signed_in: true, own: true, changes: true, people_search: true };
  const p = loadApp({
    Node, document, state, workiq, console, tracker: null, composerBusy: false, authLost: false,
    Event: newEvent, setTimeout(fn) { timers.add(fn); return fn; }, clearTimeout(fn) { timers.delete(fn); },
  }, statement("const chat ="), statement("const chatOptionSignatures ="), statement("const ACCESS_SHORT ="),
  statement("const PLAN_SUGGEST_SOURCES ="), statement("const CHAT_SUGGEST_SOURCES ="), "const trackLookups = new Map();");
  for (const file of ["markdown.js", "md-preview.js", "avatars.js", "plan-text.js", "models.js", "plan-suggest.js"]) {
    vm.runInContext(read(file), p, { filename: file });
  }
  const searches = [];
  const posts = [];
  const previews = [];
  const ana = { name: "Ana Ruiz", title: "Design lead", address: "ana@contoso.com" };
  const reply = { available: true, people: [ana] };
  let answer = () => reply;
  Object.assign(p, {
    api: async (url, options) => {
      if (url === "/api/workiq/people") {
        searches.push([url, options.method, options.cache, JSON.parse(options.body)]);
        return answer();
      }
      if (url === "/api/chat/context-preview") {
        previews.push(JSON.parse(options.body));
        return { peers: [ids.alice], words: ["review"] };
      }
      posts.push([url, JSON.parse(options.body)]);
      return { id: posts.length, conversation: "c1" };
    },
    renderAskConversation() {}, askAsked() {}, upsertTask() {}, syncComposerImages() {},
    updateComposer: () => p.updateChatAudience(),
  });
  const input = $("#chat-input");
  input.setSelectionRange = (a, b) => { input.selectionStart = a; input.selectionEnd = b; };
  input.setRangeText = (text, a, b) => { input.value = input.value.slice(0, a) + text + input.value.slice(b); };
  const init = take("init");
  vm.runInContext([
    'chat.active = "ask"; chat.m365 = { account: "owner", agents: [{ id: "sales", name: "Sales" }] };',
    line(take("markdownBoxes"), /mdPreview\.attach\(\$\("#chat-input".+;/),
    line(init, /planSuggestions\(\)\?\.on\(\$\("#chat-input".+;/),
    line(init, /\$\("#composer"\).addEventListener\("submit", submitComposer\);/),
    slice(init, 'for (const id of ["chat-responder",', eol + "  }"),
    slice(init, '$("#chat-input").addEventListener("input",', eol + "  });"),
    slice(init, '$("#chat-input").addEventListener("keydown",', eol + "  });"),
    "wireChatPeople(); renderChatAsk();",
  ].join(eol), p);
  const list = $("#chat-input-suggestions");
  const responder = $("#chat-responder");
  const local = "local:copilot";
  const peer = `${ids.alice}:copilot`;
  const choose = async (key) => {
    responder.value = key;
    await fire(responder, "change");
  };
  const type = async (text) => {
    input.focus();
    input.value = text;
    input.setSelectionRange(text.length, text.length);
    await fire(input, "input", { inputType: "insertText" });
  };
  const key = (key) => fire(input, "keydown", { key });
  const submit = () => fire($("#composer"), "submit");
  const options = () => list.querySelectorAll('[role="option"]').map((o) => o.textContent);
  const peers = ["@anabel offline", "@ana-bot this agent"];
  $("#chat-lookup").checked = false;
  await choose(local);
  for (const flag of ["people_search", "signed_in", "own", "changes"]) {
    workiq[flag] = false;
    await type("@Ana");
    await runTimers();
    assert.deepEqual(options(), peers);
    assert.equal(searches.length, 0, flag);
    workiq[flag] = true;
  }
  await choose(peer);
  await type("@Ana");
  await runTimers();
  assert.deepEqual(options(), peers);
  await choose(local);
  await type("Please ask @alice, with @Ana");
  await runTimers();
  assert.deepEqual(options(), peers);
  assert.equal(searches.length, 0);

  await type("@A");
  await runTimers();
  assert.equal(searches.length, 0, "one letter is too short to search for");
  await type("@An");
  await type("@Ana");
  assert.deepEqual(options(), peers);
  assert.equal(searches.length, 0);
  await runTimers();
  assert.deepEqual(searches, [["/api/workiq/people", "POST", "no-store", { q: "Ana" }]]);
  assert.deepEqual(options(), [...peers, "Ana Ruiz Design lead · ana@contoso.com"]);
  await choose(peer);
  assert.deepEqual(options(), peers, "changing responder removes people immediately");
  await choose(local);
  workiq.user = "owner@contoso.com";
  await type("@Ana");
  await runTimers();
  p.renderChatAsk();
  assert.equal(options().length, 3, "reloading the same account keeps its people");
  workiq.user = "other@contoso.com";
  p.renderChatAsk();
  assert.deepEqual(options(), peers, "changing account removes the previous account's people");
  await type("@Ana");
  await runTimers();
  assert.equal(options().length, 3);
  workiq.user = "owner@contoso.com";
  await key("ArrowUp");
  await key("Enter");
  assert.equal(input.value, "@Ana", "a person from the previous account can't be picked");
  searches.length = 1;
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  await type("@Ana");
  const slow = runTimers();
  await type("@Ann");
  await runTimers();
  assert.equal(searches.length, 2, "only one in flight");
  answer = () => ({ available: false, people: [] });
  release(reply);
  await slow;
  assert.equal(searches.length, 3);
  assert.deepEqual(searches.at(-1)[3], { q: "Ann" });
  assert.ok(!list.textContent.includes(ana.address), "a late answer for different text is discarded");
  await type("@Anne");
  await runTimers();
  assert.equal(searches.length, 3, "a disabled reply stops further requests until Work IQ reloads");
  workiq.people_search = true;
  answer = () => new Promise((resolve) => { release = resolve; });
  await type("@Ana");
  const late = runTimers();
  await choose(peer);
  release(reply);
  await late;
  assert.deepEqual(options(), peers);
  await choose(local);
  await type("@Ana");
  const dismissed = runTimers();
  await key("Escape");
  release(reply);
  await dismissed;
  assert.equal(list.textContent, "", "a closed list never reopens for a reply");
  answer = () => { throw new Error("offline"); };
  await type("@Ana");
  await runTimers();
  assert.deepEqual(options(), peers);
  await key("Enter");
  assert.equal(input.value, "@anabel ");
  answer = () => reply;
  await type("@Zoë");
  await runTimers();
  assert.deepEqual(searches.at(-1)[3], { q: "Zoë" });
  await key("Escape");
  for (const target of ["workiq", "workiq:sales", local]) {
    await choose(target);
    await type("Set up a review with @Ana");
    await runTimers();
    assert.match(list.textContent, /PeopleAna Ruiz Design lead · ana@contoso.com/);
    await key("Escape");
    assert.equal(list.textContent, "");
  }

  const question = "Set up a review with Ana Ruiz <ana@contoso.com>";
  async function pick() {
    await choose(local);
    await type("Set up a review with @Ana");
    await runTimers();
    await key("ArrowUp");
    await key("Enter");
    assert.equal(responder.value, local);
    assert.equal(input.value, `${question} `);
    assert.equal($(".md-person").getAttribute("title"), ana.address);
    assert.equal(list.textContent, "");
    assert.equal(posts.length, 0);
  }
  await pick();
  $("#chat-lookup").checked = true;
  await submit();
  assert.equal(posts.length, 1);
  const [url, body] = posts.pop();
  assert.equal(url, "/api/chat/ask");
  assert.equal(body.target, "local");
  assert.equal(body.prompt, question);
  assert.equal(body.picked_people, true);
  assert.equal(body.lookup_context, false);
  assert.equal($(".md-person"), null);
  $("#chat-lookup").checked = false;

  for (const mention of [false, true]) {
    for (const here of [false, true]) {
      await pick();
      const extra = `,  cc joana@contoso.com\nplease.${mention ? " @alice" : ""}`;
      const draft = question + extra;
      if (mention) {
        await type(draft.slice(0, -3));
        await key("Tab");
        assert.ok($("#chat-address-hold"), "choosing a peer mention holds the question");
      } else {
        await type(draft);
        await choose(peer);
      }
      await key("Enter");
      await submit();
      await p.submitComposer(); // Attachments and retries also call it directly.
      assert.equal(posts.length, 0);
      assert.equal(input.value, mention ? `${draft} ` : draft);
      const hold = $("#chat-address-hold");
      assert.equal(hold.hidden, false);
      assert.equal(hold.getAttribute("role"), "alert");
      assert.match(hold.textContent, /addresses .*would go to alice/);
      assert.match(input.getAttribute("aria-describedby"), /chat-address-hold/);
      const buttons = hold.querySelectorAll("button");
      assert.equal(document.activeElement, buttons[0]);
      assert.match(buttons[0].textContent, /Remove addresses/);
      assert.match(buttons[1].textContent, /Ask this agent instead/);
      await fire(buttons[here ? 1 : 0], "click");
      assert.equal(posts.length, 1);
      const [, sent] = posts.pop();
      assert.equal(sent.target, here ? "local" : ids.alice);
      assert.equal(Boolean(sent.picked_people), here);
      assert.equal(sent.prompt, here ? draft : `Set up a review with Ana Ruiz${extra}`);
      assert.ok(hold.hidden);
    }
  }
  await pick();
  await choose(peer);
  await type("Set up a review with Ana Ruiz");
  assert.ok($("#chat-address-hold").hidden);
  await submit();
  assert.equal(posts.pop()[1].target, ids.alice);

  // A different address that contains the picked one is neither held nor cut; the picked
  // one still is when quoted or possessive.
  await pick();
  await choose(peer);
  const others = "Ask o'ana@contoso.com and ana@contoso.com.équipe";
  await type(others);
  assert.ok($("#chat-address-hold").hidden);
  await type(`${others}, not 'ana@contoso.com' or ana@contoso.com's team`);
  assert.equal($("#chat-address-hold").hidden, false);
  await fire($("#chat-address-hold button"), "click");
  assert.equal(posts.pop()[1].prompt, `${others}, not '' or 's team`);

  // The default shared-notes lookup must not pass the picks to peers either. Once
  // removed, only the remaining text goes through the lookup and send.
  await pick();
  $("#chat-lookup").checked = true;
  answer = () => ({ available: true, people: [{ name: "Raj", title: "PM", address: "raj+pm@contoso.com" }] });
  await type(`${question} and @Raj`);
  await runTimers();
  await key("Tab");
  assert.equal(document.querySelectorAll(".md-person").length, 2);
  await type(`${question} and Raj <raj+pm@contoso.com>, or ana@contoso.com.`);
  await choose(peer);
  await runTimers();
  assert.ok($("#chat-lookup").disabled);
  assert.equal(previews.length, 0);
  await choose(local);
  assert.ok($("#chat-address-hold").hidden);
  await choose(peer);
  await fire($("#chat-address-hold button"), "click");
  assert.equal(posts.length, 0, "waiting for the preview");
  await runTimers();
  const remaining = "Set up a review with Ana Ruiz and Raj, or .";
  assert.deepEqual(previews, [{ target: ids.alice, prompt: remaining }]);
  assert.equal(posts.pop()[1].prompt, remaining);

  // The shared textarea can belong to All Peers by the time a Microsoft 365 send fails.
  $("#chat-lookup").checked = false;
  answer = () => reply;
  await pick();
  await choose("workiq");
  let fail;
  p.toast = () => {};
  p.api = () => new Promise((resolve, reject) => { fail = reject; });
  await submit();
  assert.equal(input.value, "");
  const chat = vm.runInContext("chat", p);
  chat.active = "all";
  fail(new Error("offline"));
  await new Promise(setImmediate);
  assert.equal(input.value, "", "never restore a failed question in the public box");
  assert.equal(chat.drafts.get("ask"), question);
  chat.active = "ask";
  input.value = chat.drafts.get("ask");
  await choose(peer);
  assert.equal($("#chat-address-hold").hidden, false, "the restored pick still holds a peer send");
}

// ---------- # ----------
function hashCases() {
  const p = page();
  // GitHub's title for an issue Track on GitHub looked up.
  p.trackLookups.set("acme/app#41", { data: { issue: { url: "https://github.com/acme/app/issues/41", title: "Parser crash on empty plans", open: false } } });
  p.write("See ");
  p.type("#");
  // The squads (not #any's folders), then the issues of the plans in Tasks, the newest plan
  // first, #N in the linked tracker's repository and owner/repo#N in another.
  assert.deepEqual(p.labels(), [
    "#any 1/2 online · any peer on your allowlist, in its data folder",
    "#dev 1/2 online · any online member",
    "#40 The parser handles every plan · the plan's issue: steps fix, ok",
    "#41 Parser crash on empty plans · step fix's issue · closed",
    "#42 Sign-off: Is it right? · step ok's issue",
    "acme/docs#2 Release notes · the plan's issue: steps notes · in acme/docs",
    "acme/docs#3 Write the notes · step notes's issue · in acme/docs",
  ]);
  assert.match(p.run("document.body").textContent, /7 suggestions for the squad or issue to mention:/);
  // Narrowed by the number, or by words of the title.
  p.type("4");
  assert.deepEqual(p.labels().map((l) => l.split(" ")[0]), ["#40", "#41", "#42"]);
  p.write("See #");
  p.type("crash");
  assert.deepEqual(p.labels().map((l) => l.split(" ")[0]), ["#41"]);
  p.key("Enter");
  assert.equal(p.input.value, "See #41 ");
  // The issue it inserts is one the message links, in the linked tracker's repository.
  const link = find(previewOf(p), (n) => n.tagName === "A");
  assert.equal(link.getAttribute("href"), "https://github.com/acme/app/issues/41");

  // Without a linked tracker, every issue is written with its repository (#N links nothing).
  const unlinked = page({ tracker: null });
  unlinked.write("See ");
  unlinked.type("#");
  assert.deepEqual(unlinked.labels().map((l) => l.split(" ")[0]),
    ["#any", "#dev", "acme/app#40", "acme/app#41", "acme/app#42", "acme/docs#2", "acme/docs#3"]);
  // Not a heading, an HTML entity or owner/repo#N being typed.
  for (const none of ["# |", "&#|", "acme/app#|", "x#|"]) {
    const pos = none.indexOf("|");
    assert.equal(p.planText.mentionAt(none.replace("|", ""), pos), null, none);
  }
  return "hashes";
}

// ---------- choosing ----------
function choosingCases() {
  const p = page();
  const { input } = p;
  const list = p.list();
  // The suggestions sit in the box's wrapper, with its Write / Preview switch.
  const box = p.mdPreview.boxOf(input);
  assert.equal(input.parentNode, box);
  assert.equal(list.parentNode, box);
  assert.ok(box.classList.contains("ps-host"));
  // The box is the combobox, its list collapsed; what describes it still does.
  assert.equal(input.getAttribute("role"), "combobox");
  assert.equal(input.getAttribute("aria-autocomplete"), "list");
  assert.equal(input.getAttribute("aria-controls"), "chat-input-suggestions");
  assert.equal(input.getAttribute("aria-expanded"), "false");
  assert.equal(input.getAttribute("aria-describedby"), "chat-audience chat-input-md-hint");

  p.write("Thanks ");
  p.type("@");
  assert.equal(input.getAttribute("aria-expanded"), "true");
  assert.equal(input.getAttribute("aria-activedescendant"), "chat-input-suggestions-0");
  // Down moves; Enter types the active one in, with a space, and doesn't send.
  p.key("ArrowDown");
  assert.equal(input.getAttribute("aria-activedescendant"), "chat-input-suggestions-1");
  p.key("Enter");
  assert.equal(p.shown(), "Thanks @scribe |");
  assert.deepEqual(p.sent, [], "Enter chose: the message isn't sent");
  assert.equal(list.hidden, true);
  assert.equal(input.getAttribute("aria-expanded"), "false");
  // The box's undo takes it back: it was typed with the browser's own editing.
  p.undoLast();
  assert.equal(input.value, "Thanks @");
  // Closed, Enter sends as before.
  p.write("Thanks @scribe for it|");
  p.key("Enter");
  assert.deepEqual(p.sent, ["Thanks @scribe for it"]);
  p.sent.length = 0;

  // Tab types it in too; in the middle of a name, the whole name; before punctuation, no space.
  p.write("Ask @c|aro, then");
  p.type("a");
  p.key("Tab");
  assert.equal(p.shown(), "Ask @carol|, then");
  // A click picks one, the box keeping the focus.
  p.write("cc |");
  p.type("@b");
  const option = p.list().options[0];
  const down = { type: "mousedown" };
  dispatch(option, down);
  assert.ok(down.defaultPrevented, "pressing it leaves the focus in the box");
  dispatch(option, { type: "click" });
  assert.equal(p.shown(), "cc @bob |");
  // Esc closes it and does nothing else; closed, Enter sends.
  p.type("#d");
  assert.equal(list.hidden, false);
  p.key("Escape");
  assert.equal(list.hidden, true);
  assert.equal(input.value, "cc @bob #d");
  p.key("Enter");
  assert.deepEqual(p.sent, ["cc @bob #d"]);
  // Keys while an input method composes are its own.
  p.write("Hi |");
  p.type("@a");
  p.key("Enter", { isComposing: true });
  assert.equal(input.value, "Hi @a");
  assert.equal(list.hidden, false);
  p.key("Enter");
  // What it typed in shows as a chip, as the feed will show it.
  const chips = walk(previewOf(p), (n) => n.className === "mention").map((n) => n.textContent);
  assert.deepEqual(chips, ["@alice"]);
  // The composer's Plan and Task box keeps its own suggestions (a plan's), the chat's free text.
  assert.ok(app.includes("planSuggestions()?.on(input, plan, PLAN_SUGGEST_SOURCES);"));
  return "choosing";
}

// ---------- the Markdown shortcuts ----------
/// Every box with Write / Preview, as the page makes them: the chat composer and the plan
/// editor's Describe tab here (markdownBoxes), a sign-off's note and the skill editor where
/// they are drawn (they attach the same way).
function boxesOf(p) {
  assert.match(app, /mdPreview\.attach\(note, \{ name: `the note for request \$\{a\.id\}`, shown: "note" \}\)/);
  assert.match(read("tools.js"), /mdPreview\.attach\(text, \{ name: "the skill", shown: "skill" \}\);/);
  const drawn = p.document.createElement("textarea");
  p.document.body.append(drawn);
  p.mdPreview.attach(drawn, { name: "the note", shown: "note" });
  return [["the chat composer", p.input], ["the Describe tab's goal", p.$("#plan-draft-goal")],
    ["the Describe tab's note", p.$("#plan-draft-note")], ["a sign-off's note", drawn]];
}

function boldCases() {
  return emphasisCases("b", "**", "STRONG");
}

function italicCases() {
  const done = emphasisCases("i", "*", "EM");
  // Bold and italic together: each key takes its own marks.
  const p = page();
  p.write("Ship ***|now|***");
  p.key("i", { ctrlKey: true });
  assert.equal(p.shown(), "Ship **|now|**");
  p.key("i", { ctrlKey: true });
  assert.equal(p.shown(), "Ship ***|now|***");
  p.key("b", { ctrlKey: true });
  assert.equal(p.shown(), "Ship *|now|*");
  // Stars between words aren't italics.
  assert.equal(walk(previewOf(p, (p.write("2 * 3 * 4 and a*b*c"), p.input)), (n) => n.tagName === "EM").length, 0);
  return done;
}

function emphasisCases(letter, mark, tag) {
  const p = page();
  let checked = 0;
  for (const [what, box] of boxesOf(p)) {
    const press = (more = {}) => p.key(letter, { ctrlKey: true, ...more }, box);
    assert.match(box.getAttribute("aria-keyshortcuts") ?? "", new RegExp(`Control\\+${letter.toUpperCase()}`), `${what} names its keys`);
    // The selection is wrapped, the words still selected; the browser's own key doesn't run.
    p.write("Please |ship| it", box);
    const e = press();
    assert.ok(e.defaultPrevented, `${what}: the browser's own Ctrl+${letter.toUpperCase()} doesn't run`);
    assert.equal(p.shown(box), `Please ${mark}|ship|${mark} it`, what);
    // It shows as the text will: the preview has it.
    const shownNow = previewOf(p, box);
    assert.equal(find(shownNow, (n) => n.tagName === tag)?.textContent, "ship", `${what}: rendered`);
    // Again: unwrapped.
    press();
    assert.equal(p.shown(box), "Please |ship| it", what);
    // Undo takes each back.
    p.undoLast();
    assert.equal(box.value, `Please ${mark}ship${mark} it`, what);
    p.undoLast();
    assert.equal(box.value, "Please ship it", what);
    // The space a double click takes stays outside.
    p.write("Please |ship |it", box);
    press();
    assert.equal(p.shown(box), `Please ${mark}|ship|${mark} it`, what);
    // The marks selected with the words: unwrapped.
    p.write(`Please |${mark}ship${mark}| it`, box);
    press();
    assert.equal(p.shown(box), "Please |ship| it", what);
    // Nothing selected: the marks, the caret between; again, gone.
    p.write("Say |", box);
    press();
    assert.equal(p.shown(box), `Say ${mark}|${mark}`, what);
    press();
    assert.equal(p.shown(box), "Say |", what);
    // Cmd on a Mac, and another keyboard's letter in the same place.
    p.write("a |b| c", box);
    press({ ctrlKey: false, metaKey: true });
    assert.equal(box.value, `a ${mark}b${mark} c`, `${what}: Cmd+${letter.toUpperCase()}`);
    p.write("a |b| c", box);
    press({ key: letter === "b" ? "и" : "ш", code: `Key${letter.toUpperCase()}` });
    assert.equal(box.value, `a ${mark}b${mark} c`, `${what}: by its place in another script`);
    // Other keys and modifiers, an input method's keys, and a read-only box: as before.
    for (const other of [{ shiftKey: true }, { altKey: true }, { ctrlKey: false }, { metaKey: true }, { isComposing: true },
      { key: "x", code: `Key${letter.toUpperCase()}` }]) {
      p.write("a |b| c", box);
      const pressed = press(other);
      assert.equal(box.value, "a b c", `${what}: ${JSON.stringify(other)}`);
      if (!other.isComposing && !other.key) assert.equal(pressed.defaultPrevented, false, `${what}: ${JSON.stringify(other)}`);
      checked++;
    }
    p.write("a |b| c", box);
    box.readOnly = true;
    press();
    assert.equal(box.value, "a b c", `${what}: read only (a message being sent)`);
    box.readOnly = false;
    checked++;
  }
  // Without the browser's editing, the text all the same, and the page hears of it.
  const plain = page({ editing: false });
  const heard = [];
  plain.input.addEventListener("input", () => heard.push(plain.input.value));
  plain.write("Please |ship| it");
  plain.key(letter, { ctrlKey: true });
  assert.equal(plain.shown(), `Please ${mark}|ship|${mark} it`);
  assert.equal(heard.at(-1), `Please ${mark}ship${mark} it`);
  // The switch's own Ctrl+Shift+P still switches.
  const c = p.mdPreview.attach(p.input, {});
  p.write("Some text");
  p.key("p", { ctrlKey: true, shiftKey: true });
  assert.ok(c.previewing());
  return `${letter === "b" ? "bold" : "italic"} (${checked} other presses)`;
}

function linkCases() {
  const p = page();
  let checked = 0;
  for (const [what, box] of boxesOf(p)) {
    const press = (more = {}) => p.key("k", { ctrlKey: true, ...more }, box);
    assert.match(box.getAttribute("aria-keyshortcuts") ?? "", /Control\+K/, what);
    // Text: a link, its address selected to type over.
    p.write("Read |the docs| now", box);
    assert.ok(press().defaultPrevented, `${what}: the browser's own Ctrl+K doesn't run`);
    assert.equal(p.shown(box), "Read [the docs](|url|) now", what);
    box.ownerDocument.execCommand("insertText", false, "https://example.com/docs");
    assert.equal(box.value, "Read [the docs](https://example.com/docs) now", what);
    const a = find(previewOf(p, box), (n) => n.tagName === "A");
    assert.deepEqual([a.textContent, a.className, a.getAttribute("href"), a.getAttribute("target"), a.getAttribute("rel"), a.getAttribute("aria-label")],
      ["the docs", "md-link", "https://example.com/docs", "_blank", "noopener noreferrer", "the docs (opens a new tab)"], what);
    // Undo takes it back, a step at a time.
    p.undoLast();
    p.undoLast();
    assert.equal(box.value, "Read the docs now", what);
    // An address: a link to it, the caret where its text goes.
    p.write("See |https://example.com/a| ", box);
    press();
    assert.equal(p.shown(box), "See [|](https://example.com/a) ", what);
    // Nothing selected: the link's parts, the caret where its text goes.
    p.write("See |", box);
    press();
    assert.equal(p.shown(box), "See [|](url)", what);
    // Text a link's text can't hold stays as it is.
    for (const held of ["a |b\nc| d", "a |[b]| c"]) {
      p.write(held, box);
      press();
      assert.equal(box.value, held.replace(/\|/g, ""), `${what}: ${JSON.stringify(held)}`);
      checked++;
    }
    p.write("a |b| c", box);
    press({ shiftKey: true });
    assert.equal(box.value, "a b c", `${what}: Ctrl+Shift+K isn't it`);
    checked++;
  }
  // Only web addresses link: anything else in a link's place stays text.
  for (const text of ["[x](javascript:alert(1))", "[x](data:text/html,hi)", "[x](//evil.example)", "[x]( https://a.example)", "[x](https://a.example/<b>)"]) {
    assert.equal(walk(p.run("renderMarkdown")(text), (n) => n.tagName === "A").length, 0, text);
    checked++;
  }
  return `link (${checked} other cases)`;
}

function pasteCases() {
  const p = page();
  const url = "https://example.com/docs?page=2#top";
  let checked = 0;
  const paste = (box, data) => {
    const e = { type: "paste", clipboardData: { getData: (kind) => (kind === "text/plain" ? data : "") } };
    dispatch(box, e);
    return e;
  };
  for (const [what, box] of boxesOf(p)) {
    // An address over selected text: the text a link to it, the caret after it.
    p.write("Read |the docs| now", box);
    const e = paste(box, ` ${url}\n`);
    assert.ok(e.defaultPrevented, `${what}: the browser doesn't paste it as well`);
    assert.equal(p.shown(box), `Read [the docs](${url})| now`, what);
    assert.equal(find(previewOf(p, box), (n) => n.tagName === "A")?.getAttribute("href"), url, what);
    p.undoLast();
    assert.equal(box.value, "Read the docs now", `${what}: undo takes it back`);
    // Otherwise the browser pastes as ever: not an address, nothing selected, over an address,
    // where a link's address goes, over text a link can't hold, in a read-only box.
    for (const [text, data] of [["Read |the docs| now", "the manual"], ["Read |the docs| now", "javascript:alert(1)"],
      ["Read | now", url], ["Read |https://old.example| now", url], ["[docs](|url|)", url], ["a |b\nc| d", url]]) {
      p.write(text, box);
      assert.equal(paste(box, data).defaultPrevented, false, `${what}: ${JSON.stringify([text, data])}`);
      assert.equal(box.value, text.replace(/\|/g, ""));
      checked++;
    }
    p.write("Read |the docs| now", box);
    box.readOnly = true;
    assert.equal(paste(box, url).defaultPrevented, false);
    box.readOnly = false;
    checked++;
  }
  return `paste (${checked} pastes left to the browser)`;
}

const sections = {
  mentions: mentionCases, hashes: hashCases, choosing: choosingCases,
  bold: boldCases, italic: italicCases, link: linkCases, paste: pasteCases,
};
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
Promise.all(chosen.map((name) => {
  assert.ok(sections[name], `no section ${name}`);
  return sections[name]();
})).then((done) => console.log(`ok: writing a chat message: ${done.join(", ")}`));
