// Cases for chat messages shown as Markdown (ui/markdown.js through feedNode in ui/app.js), in
// six sections that tests/ui.rs runs one by one (or all, with no argument):
// - feed: peers' messages (and yours, public and private) show as Markdown in their bubble, a
//   peer's as text from outside (its links show their host, its hidden characters show).
// - chips: @name of a peer the page knows is a chip in its avatar's hue, other @names are
//   text; the chips meet WCAG AA in both themes, and messages redraw when names change.
// - issues: #N is a link to issue N of the linked tracker, and nothing else links.
// - html: HTML in a message stays text: the only elements are those renderMarkdown builds.
// - preview: the chat composer's preview is the feed's bubble, chips and links alike.
// - recipients: mentions leave who gets a message as it was.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement, take } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");

// A small DOM: what el, mdEl, avatar, renderMarkdown and md-preview.js use.
class Node {
  constructor() {
    this.parentNode = null;
    this.childNodes = [];
  }
}
class Text extends Node {
  constructor(data) {
    super();
    this.data = String(data);
  }
  get textContent() { return this.data; }
}
class Element extends Node {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.attrs = new Map();
    this.listeners = new Map();
    this.className = "";
    this.properties = new Map();
    this.style = {
      setProperty: (name, value) => this.properties.set(name, value),
    };
    this.hidden = false;
    this.scrollTop = 0;
    this.scrollLeft = 0;
    this.scrollHeight = 0;
    this.clientHeight = 0;
    this.offsetHeight = 0;
  }
  get id() { return this.attrs.get("id") ?? ""; }
  set id(value) { this.attrs.set("id", String(value)); }
  setAttribute(name, value) {
    if (name === "hidden") this.hidden = true;
    else if (name === "class") this.className = String(value);
    else this.attrs.set(name, String(value));
  }
  getAttribute(name) { return this.attrs.has(name) ? this.attrs.get(name) : null; }
  hasAttribute(name) { return this.attrs.has(name); }
  removeAttribute(name) { this.attrs.delete(name); }
  get children() { return this.childNodes.filter((n) => n instanceof Element); }
  get firstChild() { return this.childNodes[0] ?? null; }
  get lastChild() { return this.childNodes.at(-1) ?? null; }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(text) {
    this.replaceChildren();
    if (text !== "") this.append(String(text));
  }
  insertAt(index, nodes) {
    for (const n of nodes.map((x) => (x instanceof Node ? x : new Text(x)))) {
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
  addEventListener(type, listener) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(listener);
  }
  fire(type, init = {}) {
    const event = {
      type, target: this, currentTarget: this, defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true; }, ...init,
    };
    for (const listener of this.listeners.get(type) ?? []) listener.call(this, event);
    return event;
  }
  focus() { this.ownerDocument.activeElement = this; }
}
class TextArea extends Element {
  constructor() {
    super("textarea");
    this.text = "";
    this.selectionStart = 0;
    this.selectionEnd = 0;
    this.selectionDirection = "none";
  }
  get value() { return this.text; }
  set value(v) {
    this.text = String(v);
    this.selectionStart = this.selectionEnd = this.text.length;
  }
  setSelectionRange(start, end, direction = "none") {
    [this.selectionStart, this.selectionEnd, this.selectionDirection] = [start, end, direction];
  }
}

const walk = (node, test, found = []) => {
  if (test(node)) found.push(node);
  for (const child of node.childNodes) walk(child, test, found);
  return found;
};
const find = (node, test) => walk(node, test)[0];
const elements = (node) => walk(node, (n) => n instanceof Element);
const tags = (node) => node.children.map((c) => c.tagName.toLowerCase());
/// A node's shape: its tags, classes, attributes and text, to compare two renderings.
const shape = (n) => n instanceof Text ? JSON.stringify(n.data)
  : `<${n.tagName.toLowerCase()}${n.className ? "." + n.className.split(/\s+/).join(".") : ""}`
    + [...n.attrs].filter(([k]) => k !== "id").sort().map(([k, v]) => ` ${k}=${JSON.stringify(v)}`).join("")
    + `${n.hidden ? " hidden" : ""}>${n.childNodes.map(shape).join("")}</>`;

// Endpoint ids as agents have them: 64 hex characters.
const ids = { me: "a".repeat(64), alice: "1".repeat(64), bob: "2".repeat(64), carol: "3".repeat(64) };

/// The page's feed and chat composer, with the page's scripts loaded in their order
/// (markdown.js, md-preview.js, avatars.js, then app.js's code under test).
function page({ trusted = [], peers = [], tracker = null } = {}) {
  const document = { activeElement: null, body: null };
  document.createElement = (tag) => Object.assign(tag === "textarea" ? new TextArea() : new Element(tag), { ownerDocument: document });
  document.createElementNS = (_ns, tag) => document.createElement(tag);
  document.createTextNode = (text) => new Text(text);
  const h = (tag, attrs = {}, ...children) => {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    node.append(...children);
    return node;
  };
  document.body = h("body", {},
    h("div", { id: "feed" }), h("div", { id: "private-feed" }),
    h("form", { id: "composer" },
      h("div", { class: "input-row" }, h("textarea", { id: "chat-input" }), h("button", { id: "send-btn" }, "Send"))),
    h("textarea", { id: "plan-draft-goal" }), h("textarea", { id: "plan-draft-note" }));
  const $ = (selector) => find(document.body, (n) => n instanceof Element && `#${n.id}` === selector) ?? null;
  const drawn = { feed: 0, private: 0 };
  const context = loadApp({
    Node, document, console,
    state: { me: { id: ids.me, name: "me-agent" }, trusted, peers, feed: [] },
  });
  Object.assign(context, {
    $,
    stamp: () => "now",
    // The feeds, drawn as renderFeed and renderPrivateFeed draw them: from the top, scrolled down.
    renderFeed: () => { drawn.feed++; $("#feed").scrollTop = $("#feed").scrollHeight; },
    renderPrivateFeed: () => { drawn.private++; },
  });
  for (const file of ["markdown.js", "md-preview.js", "avatars.js"]) vm.runInContext(read(file), context, { filename: file });
  vm.runInContext(`let tracker = ${JSON.stringify(tracker)};${statement("let chatRefsDrawn")}`, context, { filename: "page" });
  const run = (code) => vm.runInContext(code, context);
  return {
    document, $, run, h, drawn,
    state: run("state"),
    setTracker: (value) => run(`tracker = ${JSON.stringify(value)}`),
    ...run("({ feedNode, chatRefs, redrawChats, markdownBoxes, markdownShown, renderMarkdown, mdPreview, avatars })"),
  };
}

const allowlist = [{ id: ids.alice, name: "alice" }, { id: ids.bob, name: "bob" }];
const linked = { linked: true, signed_in: true, tracker: { repo: "acme/app" } };
/// A message's bubble in the feed: from a peer (`from`), or yours.
const bubble = (p, text, item = { from: "alice", from_id: ids.alice }) => {
  const node = p.feedNode({ kind: "chat", ts: 1, text, ...item });
  return find(node, (n) => n.className === "bubble");
};
const hueOf = (p, id) => String(p.avatars.design(id).from[0]);

function feedCases() {
  const p = page({ trusted: allowlist });
  const text = "**Ship** it with `make check`\nthen tell me.\n\n- first\n- second\n\n```sh\nmake <all>\n```";
  let checked = 0;
  for (const item of [
    { from: "alice", from_id: ids.alice },
    { from: "alice", from_id: ids.alice, private: true },
    { from: "me-agent", from_id: ids.me, self: true },
    { from: "alice" },
  ]) {
    const message = p.feedNode({ kind: "chat", ts: 1, text, ...item });
    assert.equal(message.className, item.self ? "msg self" : "msg");
    const b = find(message, (n) => n.className === "bubble");
    assert.ok(b, "the message has its bubble");
    assert.equal(b.parentNode.className, "msg-body");
    // The bubble holds the message rendered as Markdown: renderMarkdown's block.
    assert.deepEqual(tags(b), ["div"]);
    const md = b.firstChild;
    assert.equal(md.className, "md");
    assert.deepEqual(tags(md), ["p", "ul", "pre"]);
    const [para, list, pre] = md.children;
    assert.deepEqual(tags(para), ["strong", "code"]);
    assert.equal(para.children[0].textContent, "Ship");
    assert.equal(para.children[1].textContent, "make check");
    // A message's own line breaks stay (the bubble shows them), unlike task text's.
    assert.equal(para.textContent, "Ship it with make check\nthen tell me.");
    assert.deepEqual(list.children.map((li) => li.textContent), ["first", "second"]);
    assert.equal(pre.textContent, "make <all>");
    // The same as markdownShown.chat draws it, the preview's renderer.
    assert.equal(shape(b), shape(p.markdownShown.chat(text, p.chatRefs())));
    checked++;
  }
  assert.equal(p.renderMarkdown("one\ntwo").textContent, "one two", "other Markdown text joins its lines");
  // A message with no text (an old one) is an empty bubble, not an error.
  assert.equal(bubble(p, undefined).textContent, "");
  // A peer's message is text from outside (#2624): its links show their host and its hidden
  // characters show; yours shows as you wrote it.
  const sly = "See [the docs](https://evil.example/docs)\u200B";
  const theirs = bubble(p, sly);
  assert.deepEqual(walk(theirs, (n) => n.tagName === "A").map((a) => a.textContent), ["the docs (evil.example)"]);
  assert.deepEqual(walk(theirs, (n) => n.className === "md-hidden").map((m) => m.textContent), ["⟨U+200B⟩"]);
  const mine = bubble(p, sly, { from: "me-agent", from_id: ids.me, self: true });
  assert.deepEqual(walk(mine, (n) => n.tagName === "A").map((a) => a.textContent), ["the docs"]);
  assert.deepEqual(walk(mine, (n) => n.className === "md-hidden"), []);
  // feedNode draws a message's bubble only through markdownShown.chat, with the page's refs (a
  // peer's as text from outside); the page never builds a bubble from a message's text itself.
  assert.match(take("feedNode"),
    /markdownShown\.chat\(item\.text \?\? "", item\.self \? chatRefs\(\) : \{ \.\.\.chatRefs\(\), untrusted: true \}\)/);
  assert.doesNotMatch(app, /class: "bubble"/);
  for (const file of ["markdown.js", "md-preview.js"]) {
    assert.doesNotMatch(read(file), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|DOMParser/, file);
  }
  return `feed (${checked} messages)`;
}

/// The page's CSS rules by selector, and its theme tokens in each theme.
function stylesheet() {
  const css = read("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  const declarations = (body) => Object.fromEntries([...body.matchAll(/([a-z-][\w-]*)\s*:\s*([^;{}]+)/gi)].map(([, k, v]) => [k, v.trim()]));
  const rules = [...css.matchAll(/([^{}]+)\{((?:[^{}]|\{[^{}]*\})*)\}/g)].map(([, sel, body]) => ({ sel: sel.trim(), body }));
  const bySelector = new Map();
  for (const { sel, body } of rules.filter((r) => !r.sel.startsWith("@"))) {
    for (const s of sel.split(",").map((x) => x.trim())) bySelector.set(s, { ...bySelector.get(s), ...declarations(body) });
  }
  const inMedia = (media, sel) => {
    for (const r of rules.filter((x) => x.sel === media)) {
      for (const [, s, body] of r.body.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        if (s.split(",").map((x) => x.trim()).includes(sel)) return declarations(body);
      }
    }
    return {};
  };
  const rule = (sel) => bySelector.get(sel) ?? {};
  const light = rule(":root");
  const themes = {
    light,
    dark: { ...light, ...rule(':root[data-theme="dark"]') },
    "dark by the system": { ...light, ...inMedia("@media (prefers-color-scheme: dark)", ":root:not([data-theme])") },
  };
  return { rule, inMedia, themes, rules };
}
const luminance = (rgb) => rgb.map((x) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4))
  .reduce((sum, x, i) => sum + x * [0.2126, 0.7152, 0.0722][i], 0);
const ratio = (a, b) => {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};
const hsl = (h, s, l) => {
  const a = (s / 100) * Math.min(l / 100, 1 - l / 100);
  const f = (n) => {
    const k = (n + h / 30) % 12;
    return l / 100 - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
  };
  return [f(0), f(8), f(4)];
};

function chipCases() {
  const p = page({
    trusted: allowlist,
    // A connected peer is known by the name the allowlist gives it and by its own, both in
    // its avatar's hue; one the allowlist doesn't list by its own.
    peers: [{ id: ids.alice, name: "alice-laptop" }, { id: ids.carol, name: "carol" }],
  });
  const refs = p.chatRefs();
  assert.deepEqual([...refs.mentions.keys()], ["alice", "bob", "alice-laptop", "carol", "me-agent"]);
  // Each chip's hue is the one its avatar starts with (avatars.js, from the endpoint id).
  for (const [name, id] of [["alice", ids.alice], ["bob", ids.bob], ["alice-laptop", ids.alice], ["carol", ids.carol], ["me-agent", ids.me]]) {
    assert.equal(String(refs.mentions.get(name)), hueOf(p, id), name);
  }
  // The allowlist's name wins over a name a connected peer gives itself.
  const taken = page({ trusted: allowlist, peers: [{ id: ids.carol, name: "bob" }] }).chatRefs();
  assert.equal(String(taken.mentions.get("bob")), hueOf(p, ids.bob));
  const b = bubble(p, "Hi @alice and @bob, ask @dave or @alice-laptop. Mail bob@alice.dev, see @carol.\n"
    + "@me-agent: **@bob** and `@alice` and @alice.bob and @bob_");
  const chips = walk(b, (n) => n.className === "mention");
  assert.deepEqual(chips.map((c) => [c.tagName, c.textContent, c.getAttribute("data-hue")]), [
    ["SPAN", "@alice", hueOf(p, ids.alice)], ["SPAN", "@bob", hueOf(p, ids.bob)],
    ["SPAN", "@alice-laptop", hueOf(p, ids.alice)],
    ["SPAN", "@carol", hueOf(p, ids.carol)], ["SPAN", "@me-agent", hueOf(p, ids.me)],
    ["SPAN", "@bob", hueOf(p, ids.bob)], ["SPAN", "@bob", hueOf(p, ids.bob)],
  ]);
  // The name stays text in the chip (color never says it alone), and nothing else changes.
  assert.equal(b.textContent, "Hi @alice and @bob, ask @dave or @alice-laptop. Mail bob@alice.dev, see @carol.\n"
    + "@me-agent: @bob and @alice and @alice.bob and @bob_");
  assert.ok(chips.every((c) => c.childNodes.length === 1 && c.firstChild instanceof Text), "a chip holds only its name");
  // In bold it is a chip too; in code, as written.
  assert.equal(chips[5].parentNode.tagName, "STRONG");
  assert.equal(find(b, (n) => n.tagName === "CODE").textContent, "@alice");
  // Without known peers, @names are text.
  assert.equal(walk(p.renderMarkdown("Hi @alice"), (n) => n.className === "mention").length, 0);
  const none = page();
  none.state.me = null;
  assert.equal(walk(bubble(none, "Hi @alice"), (n) => n.className === "mention").length, 0);

  // Messages are drawn again when a peer's name comes or goes, and only then, where the feed
  // was scrolled to.
  const feed = p.$("#feed");
  Object.assign(feed, { scrollHeight: 1000, clientHeight: 200, scrollTop: 300 });
  p.redrawChats();
  assert.deepEqual(p.drawn, { feed: 1, private: 1 });
  assert.equal(feed.scrollTop, 300, "the feed stays where it was read");
  p.redrawChats();
  assert.deepEqual(p.drawn, { feed: 1, private: 1 }, "nothing changed, nothing drawn");
  p.state.trusted = [...allowlist, { id: ids.carol, name: "carol-renamed" }];
  feed.scrollTop = 790;
  p.redrawChats();
  assert.deepEqual(p.drawn, { feed: 2, private: 2 });
  assert.equal(feed.scrollTop, 1000, "at the bottom, it stays at the bottom");
  const events = app.split("function applyEvent(msg) {")[1].split("// ---------- wiring ----------")[0];
  for (const kind of ['msg.type === "peers"', 'msg.type === "me"']) {
    assert.match(events.split(kind)[1].split("else if")[0], /redrawChats\(\);/, kind);
  }

  // Chips meet WCAG AA: their text on their own background, for each hue an avatar can
  // start with, in the light theme, the dark theme and the system's dark theme.
  const { rule, inMedia, themes, rules } = stylesheet();
  const hues = new Set(Array.from({ length: 4000 }, (_, i) => p.avatars.design(`key ${i}`).from[0]));
  assert.equal(hues.size, 16, "every avatar hue is drawn");
  for (const hue of hues) {
    assert.equal(rule(`.mention[data-hue="${hue}"]`)["--mention-hue"], String(hue), `hue ${hue} has its chip color`);
  }
  const chip = {
    light: rule(".mention"),
    dark: { ...rule(".mention"), ...rule(':root[data-theme="dark"] .mention') },
    "dark by the system": { ...rule(".mention"), ...inMedia("@media (prefers-color-scheme: dark)", ":root:not([data-theme]) .mention") },
  };
  const color = (value) => {
    const m = /^hsl\(var\(--mention-hue\) (\d+)% (\d+)%\)$/.exec(value ?? "");
    assert.ok(m, `${value} is a color of the chip's hue`);
    return (hue) => hsl(hue, Number(m[1]), Number(m[2]));
  };
  let pairs = 0;
  let lowest = Infinity;
  for (const [theme, decl] of Object.entries(chip)) {
    const [fg, bg] = [color(decl.color), color(decl.background)];
    for (const hue of hues) {
      const r = ratio(fg(hue), bg(hue));
      assert.ok(r >= 4.5, `${theme}: a chip of hue ${hue} is ${r.toFixed(2)}:1, needs 4.5:1`);
      lowest = Math.min(lowest, r);
      pairs++;
    }
  }
  assert.notEqual(chip.light.background, chip.dark.background, "the dark theme has its own chips");
  assert.equal(chip.dark.background, chip["dark by the system"].background);
  // A chip is marked by its edge too, also in forced colors.
  assert.match(chip.light.border ?? "", /^1px solid /);
  assert.ok(rules.some((r) => r.sel === "@media (forced-colors: active)" && /\.mention\s*\{[^}]*border-color: CanvasText/.test(r.body)));

  // A message's Markdown in your own bubble (the accent) keeps WCAG AA: its text, code,
  // tables' heads, folded sections and links; in a peer's, its links.
  const hex = (value, tokens) => {
    let v = value;
    for (let i = 0; i < 5 && v?.startsWith("var("); i++) v = tokens[v.slice(4, -1)];
    assert.match(v ?? "", /^#[0-9a-f]{6}$/i, `${value} is a theme color`);
    return v.slice(1).match(/../g).map((x) => parseInt(x, 16) / 255);
  };
  const meets = (what, fg, bg) => {
    for (const [theme, tokens] of Object.entries(themes)) {
      const r = ratio(hex(fg, tokens), hex(bg, tokens));
      assert.ok(r >= 4.5, `${theme}: ${what} is ${fg} on ${bg}: ${r.toFixed(2)}:1, needs 4.5:1`);
      pairs++;
    }
  };
  const own = rule(".msg.self .bubble");
  meets("your message", own.color, own.background);
  for (const part of ["code", "pre", "th"]) {
    const r = rule(`.msg.self .md ${part}`);
    meets(`${part} in your message`, r.color, r.background);
  }
  for (const part of ["summary", "a.md-issue"]) meets(`${part} in your message`, rule(`.msg.self .md ${part}`).color, own.background);
  const link = rule(".md a.md-issue");
  meets("an issue link in a peer's message", link.color, rule(".msg .bubble").background);
  meets("an issue link in the preview", link.color, rule(".md-preview").background);
  assert.equal(link["text-decoration"], "underline", "a link is more than its color");
  return `chips (${chips.length} chips, ${pairs} color pairs, lowest ${lowest.toFixed(2)}:1)`;
}

function issueCases() {
  const p = page({ trusted: allowlist, tracker: linked });
  const text = "Fixes #12 and #7, see #12. Not acme/other#3, &#38;, #12abc, x#4, ##5, #0 or `#9`.";
  // A peer's message is text from outside (#2624): each link shows its host, github.com.
  const b = bubble(p, text);
  const links = walk(b, (n) => n.tagName === "A");
  assert.deepEqual(links.map((a) => [a.textContent, a.getAttribute("href")]), [
    ["#12 (github.com)", "https://github.com/acme/app/issues/12"],
    ["#7 (github.com)", "https://github.com/acme/app/issues/7"],
    ["#12 (github.com)", "https://github.com/acme/app/issues/12"],
  ]);
  for (const a of links) {
    assert.equal(a.className, "md-issue");
    assert.equal(a.getAttribute("target"), "_blank");
    assert.equal(a.getAttribute("rel"), "noopener");
    assert.equal(a.getAttribute("aria-label"), `Issue ${a.firstChild.textContent} (github.com) of acme/app (opens a new tab)`);
  }
  assert.equal(b.textContent, text.replace("`#9`", "#9").replace(/#(12|7)\b/g, "#$1 (github.com)"), "the text stays as written");
  // Yours links each #N as itself, named for the issue on GitHub.
  const own = walk(bubble(p, text, { from: "me-agent", from_id: ids.me, self: true }), (n) => n.tagName === "A");
  assert.deepEqual(own.map((a) => [a.textContent, a.getAttribute("aria-label")]), [
    ["#12", "Issue #12 of acme/app on GitHub (opens a new tab)"],
    ["#7", "Issue #7 of acme/app on GitHub (opens a new tab)"],
    ["#12", "Issue #12 of acme/app on GitHub (opens a new tab)"],
  ]);
  // In a heading, a list and a table too.
  const blocks = bubble(p, "### About #3\n\n- #4\n\n| a |\n|---|\n| #5 |");
  assert.deepEqual(walk(blocks, (n) => n.tagName === "A").map((a) => a.firstChild.textContent), ["#3", "#4", "#5"]);
  // A tracker on another GitHub host has its issues there (#4430), not github.com's of that number.
  p.setTracker({ linked: true, tracker: { repo: "acme/app", host: "corp.ghe.com" } });
  assert.deepEqual(walk(bubble(p, "Fixes #12"), (n) => n.tagName === "A").map((a) => [a.textContent, a.getAttribute("href")]),
    [["#12 (corp.ghe.com)", "https://corp.ghe.com/acme/app/issues/12"]]);
  // No tracker, one not linked, or a name that isn't a GitHub repository: #N is text.
  for (const tracker of [null, { linked: false, signed_in: true, tasks: { repo: "acme/tasks" } },
    { linked: false, signed_in: true, tracker: { repo: "acme/app" } },
    { linked: true, tracker: { repo: "acme/app", host: "evil.com/x?y" } },
    { linked: true, tracker: { repo: "javascript:alert(1)//x" } }, { linked: true, tracker: { repo: "evil.com/x?y" } },
    { linked: true, tracker: {} }]) {
    p.setTracker(tracker);
    assert.equal(walk(bubble(p, "Fixes #12"), (n) => n.tagName === "A").length, 0, JSON.stringify(tracker));
  }
  // Linking a tracker (or changing it) draws the messages again; loadTracker says so.
  p.setTracker(null);
  p.redrawChats();
  const before = p.drawn.feed;
  p.setTracker(linked);
  p.redrawChats();
  assert.equal(p.drawn.feed, before + 1);
  assert.match(take("loadTracker"), /tracker = answer;\s+\/\/[^\n]*\n\s+redrawChats\(\);/);
  // Other Markdown (task text, results) links nothing.
  assert.equal(walk(p.renderMarkdown("Fixes #12 for @alice"), (n) => n.tagName !== "DIV" && n.tagName !== "P" && n instanceof Element).length, 0);
  return `issues (${links.length} links)`;
}

function htmlCases() {
  const p = page({ trusted: allowlist, tracker: linked });
  const hostile = '<img src=x onerror="alert(1)"> <script>steal()</script> <a href="javascript:alert(1)">@alice</a>\n'
    + '**<b>bold</b>** `<i>code</i>` #12"><svg onload=alert(1)> @bob<style>*{}</style>\n\n'
    + "- <iframe src=//x></iframe>\n\n| <u>a</u> |\n|---|\n| <em>b</em> |\n\n<details><summary><b>s</b></summary>\n<img src=y>\n</details>";
  for (const item of [{ from: "alice", from_id: ids.alice }, { from: "me-agent", from_id: ids.me, self: true }]) {
    const b = bubble(p, hostile, item);
    // Only the elements renderMarkdown builds, with only the attributes it sets.
    const built = new Set(["DIV", "P", "STRONG", "CODE", "SPAN", "A", "UL", "LI", "TABLE", "THEAD", "TBODY", "TR", "TH", "TD", "DETAILS", "SUMMARY"]);
    for (const n of elements(b)) {
      assert.ok(built.has(n.tagName), `${n.tagName} isn't one renderMarkdown builds`);
      for (const [name, value] of n.attrs) {
        assert.ok(["data-hue", "href", "target", "rel", "aria-label", "scope"].includes(name), `${n.tagName} has ${name}`);
        if (name === "href") assert.ok(value.startsWith("https://github.com/acme/app/issues/"), value);
        assert.doesNotMatch(value, /[<>"]/, `${name} is clean`);
      }
      // A peer's #12 shows its host (#2624) in a span inside its link.
      if (n.tagName === "SPAN") assert.equal(n.className, n.parentNode.tagName === "A" ? "md-host" : "mention");
      if (n.tagName === "A") assert.equal(n.className, "md-issue");
    }
    // The markup shows as the text it is.
    const shown = b.textContent;
    for (const part of ['<img src=x onerror="alert(1)">', "<script>steal()</script>", '<a href="javascript:alert(1)">',
      "</a>", "<b>bold</b>", "<i>code</i>", '"><svg onload=alert(1)>', "<style>*{}</style>", "<iframe src=//x></iframe>",
      "<u>a</u>", "<em>b</em>", "<b>s</b>", "<img src=y>"]) {
      assert.ok(shown.includes(part), `${part} is text`);
    }
    assert.deepEqual(walk(b, (n) => n.className === "mention").map((c) => c.textContent), ["@alice", "@bob"]);
    assert.deepEqual(walk(b, (n) => n.tagName === "A").map((a) => a.textContent), [item.self ? "#12" : "#12 (github.com)"]);
  }
  return "html (2 bubbles)";
}

function previewCases() {
  const p = page({ trusted: allowlist, tracker: linked });
  p.markdownBoxes();
  const input = p.$("#chat-input");
  const c = p.mdPreview.attach(input, {});
  const text = "**Ready** for @alice and @bob:\nfixes #12, not @dave.\n\n- `make check`\n- tell #qa";
  input.value = text;
  c.previewOption.fire("click");
  assert.ok(c.previewing());
  // The preview is a message from a peer: its body and its bubble, the feed's own.
  const msg = c.preview.firstChild;
  assert.equal(msg.className, "msg");
  assert.equal(msg.firstChild.className, "msg-body");
  const previewed = msg.firstChild.firstChild;
  assert.equal(previewed.className, "bubble");
  // Your message as the feed shows it (a peer's shows its links' hosts, #2624).
  const self = { from: "me-agent", from_id: ids.me, self: true };
  assert.equal(shape(previewed), shape(bubble(p, text, self)), "the preview is the message as the feed shows it");
  assert.equal(walk(previewed, (n) => n.className === "mention").length, 2);
  assert.equal(walk(previewed, (n) => n.tagName === "A").length, 1);
  // The preview asks the page what messages link when it is drawn: a peer allowlisted
  // meanwhile is a chip in it, as it is in the feed.
  c.writeOption.fire("click");
  p.state.trusted = [...allowlist, { id: ids.carol, name: "dave" }];
  c.previewOption.fire("click");
  const again = c.preview.firstChild.firstChild.firstChild;
  assert.deepEqual(walk(again, (n) => n.className === "mention").map((n) => n.textContent), ["@alice", "@bob", "@dave"]);
  assert.equal(shape(again), shape(bubble(p, text, self)));
  assert.match(take("markdownBoxes"), /mdPreview\.attach\(\$\("#chat-input"\), \{ name: "your message", shown: "chat", refs: chatRefs, mentions: true \}\);/);
  return "preview (the composer's and the feed's bubbles alike)";
}

async function recipientCases() {
  // The real submitComposer and private audience, sending a message that mentions peers.
  const posted = [];
  const nodes = new Map();
  const $ = (selector) => {
    if (!nodes.has(selector)) {
      nodes.set(selector, { value: "", textContent: "", disabled: false, checked: false, focus() {}, hasAttribute: () => false });
    }
    return nodes.get(selector);
  };
  const context = loadApp({
    console, crypto: require("node:crypto").webcrypto,
    state: {
      mode: "chat", me: { id: ids.me, name: "me-agent" },
      trusted: [...allowlist, { id: ids.carol, name: "carol" }],
      peers: [ids.alice, ids.bob, ids.carol].map((id) => ({ id, private_chat: true })),
    },
    chat: { active: "all", selected: new Set(), history: new Map(), lookup: null },
    authLost: false, composerBusy: false,
    planTrack: { ready: () => true },
  });
  Object.assign(context, {
    $,
    updateComposer() {}, chooseChat() {}, rememberPrivate() {}, toast() {}, showChatContext() {},
    chatAskTargets: () => new Map(),
    api: async (route, request) => {
      posted.push({ route, body: JSON.parse(request.body) });
      return route === "/api/chat" ? { sent: 2 } : { item: { members: [ids.me, ...JSON.parse(request.body).recipients] } };
    },
  });
  vm.runInContext(read("chat-audience.js"), context);
  vm.runInContext(statement("const PRIVATE_CHAT ="), context);
  const send = async (active, text, selected = []) => {
    context.chat.active = active;
    context.chat.selected = new Set(selected);
    $("#chat-input").value = text;
    posted.length = 0;
    await vm.runInContext("submitComposer()", context);
    assert.equal(posted.length, 1, `${text} is sent once`);
    // Each message goes with its own send_id (#2670), which these cases leave aside.
    const { send_id: sendId, ...body } = posted[0].body;
    assert.match(sendId, /^[0-9A-HJKMNP-TV-Z]{26}$/);
    return { route: posted[0].route, body };
  };
  const mentions = "Hi @alice, @bob and @carol: see #12";
  // Public: to all connected, allowlisted peers, as before; the message says only its text.
  assert.deepEqual(await send("all", mentions), { route: "/api/chat", body: { text: mentions } });
  // Private: to the conversation's members, not those it mentions.
  assert.deepEqual(await send(`${ids.alice},${ids.me}`, mentions),
    { route: "/api/private-chat", body: { text: mentions, recipients: [ids.alice] } });
  assert.deepEqual(await send("new", "@carol @bob look", [ids.alice]),
    { route: "/api/private-chat", body: { text: "@carol @bob look", recipients: [ids.alice] } });
  // A mention of a peer you can't send to doesn't stop the message either.
  assert.deepEqual(await send(`${ids.bob},${ids.me}`, "@dave @someone"),
    { route: "/api/private-chat", body: { text: "@dave @someone", recipients: [ids.bob] } });
  // Sending never reads what a message links.
  assert.doesNotMatch(take("submitComposer"), /chatRefs|mention/i);
  assert.doesNotMatch(read("chat-audience.js"), /chatRefs|mention|@/);
  return "recipients (4 messages)";
}

const sections = {
  feed: feedCases, chips: chipCases, issues: issueCases, html: htmlCases, preview: previewCases, recipients: recipientCases,
};
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
(async () => {
  const done = [];
  for (const name of chosen) {
    assert.ok(sections[name], `no section ${name}`);
    done.push(await sections[name]());
  }
  console.log(`ok: chat messages as Markdown: ${done.join(", ")}`);
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
