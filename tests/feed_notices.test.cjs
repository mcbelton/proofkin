// The activity feed's notices (ui/app.js): the GitHub issues, pull requests and evidence runs
// they name as short links (and no other links), commits shortened, long notices cut with Show
// more, and the All, Messages and Activity filter. tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

// The feed and its nodes, with what a keyed list (reconcileList, #3184) moves them by.
function detach(node) {
  const at = node.parent ? node.parent.children.indexOf(node) : -1;
  if (at >= 0) node.parent.children.splice(at, 1);
  node.parent = null;
}
function insert(parent, at, node) {
  detach(node);
  node.parent = parent;
  parent.children.splice(at, 0, node);
}
const el = (tag, attrs = {}, ...children) => ({
  tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
  replaceChildren(...nodes) { this.children = nodes; },
  setAttribute(name, value) { this.attrs[name] = value; },
  getAttribute(name) { return this.attrs[name] ?? null; },
  addEventListener(type, fn) { this.attrs[`on${type}`] = fn; },
  remove() { detach(this); },
  after(node) { insert(this.parent, this.parent.children.indexOf(this) + 1, node); },
  get nextElementSibling() { return this.parent?.children[this.parent.children.indexOf(this) + 1] ?? null; },
});
const text = (n) => typeof n === "string" ? n : n.textContent ?? (n.attrs.text ?? "") + n.children.map(text).join("");
const opened = [];
const stored = new Map();
const avatarsDrawn = [];
const feed = {
  children: [],
  append(...nodes) { for (const node of nodes) insert(this, this.children.length, node); },
  prepend(node) { insert(this, 0, node); },
  get firstElementChild() { return this.children[0] ?? null; },
  contains(node) { return this.children.includes(node); },
  replaceChildren() { this.children = []; },
  querySelector: () => null,
};
const context = Object.assign(loadApp({}), {
  el, stamp: () => "now", state: { feed: [], ignored: [] },
  externalLink: (href, label, name) => el("a", { href, "aria-label": `${name} (opens a new tab)` }, label),
  openRun: (id) => opened.push(id),
  localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, value) },
  document: { querySelectorAll: () => [] },
  $: () => feed, getStartedNode: () => null, icon: () => null, ICONS: {},
  avatar: (who) => { avatarsDrawn.push(JSON.stringify(who)); return null; },
  keepAwakeAction: () => null, resolvedRefusal: () => true, refusalActions: () => null,
  // A message's bubble (tests/chat_markdown.test.cjs renders it for real).
  markdownShown: { chat: (words) => el("div", { class: "bubble" }, words) }, chatRefs: () => ({ mentions: new Map() }),
});
const page = vm.runInContext(
  `${slice("function feedNode(", "// ---------- chat conversations ----------")};({ feedNode, feedParts, shortText, setFeedShow, renderFeed, appendFeed, loadEarlierFeed })`,
  context,
);

// A merged pull request: its URL becomes a short link, its run opens in the page, its commit is short.
const merged = page.feedParts("The boss automatically merged https://github.com/acme/app/pull/712 for its owner " +
  "(step pr of run 20261202-042348-00642, head cb4b2ccf7e932bcb7c498b4af06d1effa8cfb9c5).");
assert.equal(merged.map(text).join(""),
  "The boss automatically merged acme/app#712 for its owner (step pr of run 20261202-042348-00642, head cb4b2ccf7e).");
const link = merged.find((part) => part.tag === "a");
assert.equal(link.attrs.href, "https://github.com/acme/app/pull/712");
assert.equal(link.attrs["aria-label"], "Pull request acme/app#712 on GitHub (opens a new tab)");
merged.find((part) => part.tag === "button").attrs.onclick();
assert.deepEqual(opened, ["20261202-042348-00642"]);
assert.equal(merged.find((part) => part.attrs?.class === "mono").attrs.title, "cb4b2ccf7e932bcb7c498b4af06d1effa8cfb9c5");

// "#492 (its URL)" is #492, linked.
const tracked = page.feedParts("Tracking the run on GitHub: issue #492 (https://github.com/acme/app/issues/492), a sub-issue per step");
assert.equal(tracked.map(text).join(""), "Tracking the run on GitHub: issue #492, a sub-issue per step");
assert.equal(tracked.find((part) => part.tag === "a").attrs.href, "https://github.com/acme/app/issues/492");
// Nothing else links: not another site, nor another kind of GitHub page.
const other = "See https://example.com/pull/1 and https://github.com/acme/app/blob/main/x.rs or https://github.com/acme/app/pull/7/files and https://github.com/acme/app/issues/8#issuecomment-1";
const unlinked = page.feedParts(other);
assert.equal(unlinked.map(text).join(""), other);
assert.ok(unlinked.every((part) => typeof part === "string" || part.attrs.class === "whole-word"), "nothing links");

// A step's and a peer's names stay whole on one line (#1395): each is a span the page keeps
// from wrapping at its hyphens, the words around them one text; a run over 48 characters
// without a space may still break.
const named = page.feedParts("Plan 3: step wire-passkey-sign-in started on builder-one:app after draft-login-form.");
assert.deepEqual([...named].map((part) => (typeof part === "string" ? part : [part.attrs.class, part.attrs.text])), [
  "Plan 3: step ", ["whole-word", "wire-passkey-sign-in"], " started on ", ["whole-word", "builder-one:app"],
  " after ", ["whole-word", "draft-login-form."],
]);
const longRun = `branch ${"x-".repeat(30)}end`;
assert.deepEqual([...page.feedParts(longRun)], [longRun]);

// A long notice shows its start, cut at a word, and Show more shows the rest.
assert.equal(page.shortText("alpha beta gamma", 12), "alpha beta…");
const long = `Plan step review · copilot: ${"Checked the patch in full and it only adds a note. ".repeat(8)}`;
const [body, time] = page.feedNode({ kind: "system", level: "info", id: 9, text: long, ts: 1 }).children;
const [words, more] = body.children;
assert.ok(text(words).endsWith("…") && text(words).length <= 241, text(words));
assert.deepEqual([text(more), more.attrs["aria-expanded"], text(time)], ["Show more", "false", "now"]);
more.attrs.onclick();
assert.deepEqual([text(words), more.textContent, more.attrs["aria-expanded"]], [long, "Show less", "true"]);

// The filter shows messages, activity or both, and is remembered.
const message = { kind: "chat", from: "worker", text: "hello", ts: 1 };
const joined = { kind: "system", level: "join", text: "worker connected", ts: 2 };
const shown = () => feed.children.map((node) => node.attrs.class);
context.state.feed = [message, joined];
page.setFeedShow("chat");
assert.deepEqual(shown(), ["msg"]);
assert.equal(stored.get("p2pagents-feed-show"), "chat");
page.setFeedShow("activity");
assert.deepEqual(shown(), ["sys"]);
page.setFeedShow("all");
assert.deepEqual(shown(), ["msg", "sys"]);
context.state.feed = [joined];
page.setFeedShow("chat");
assert.deepEqual(shown(), ["feed-empty"]);
assert.match(text(feed.children[0]), /No messages yet/);

// A public message's avatar is its sender's: the key it connected with, which a name can't copy.
// A name that isn't the one you allowlisted that peer as says so; private messages already use it.
context.state.trusted = [{ id: "key-worker3", name: "worker3" }, { id: "key-devbox", name: "belton-devbox" }];
// The message's meta line (its sender and time): the avatar is drawn separately, above.
const sender = (item) => text(page.feedNode({ kind: "chat", text: "hi", ts: 1, ...item }).children[0].children[0]);
assert.equal(sender({ from: "belton-devbox", from_id: "key-worker3" }), "belton-devbox (allowlisted as worker3) · now");
assert.equal(avatarsDrawn.pop(), JSON.stringify({ id: "key-worker3", key: "key-worker3" }));
assert.equal(sender({ from: "belton-devbox", from_id: "key-devbox" }), "belton-devbox · now");
assert.equal(sender({ from: "worker3 (boss)", from_id: "key-worker3", private: true }), "worker3 (boss) · now");
// A message from before agents said who sent it: the avatar of the peer allowlisted by that name.
assert.equal(sender({ from: "worker3" }), "worker3 · now");
assert.equal(avatarsDrawn.pop(), JSON.stringify({ id: "key-worker3", key: "key-worker3" }));

// A long feed draws its newest FEED_PAGE items (#3184), Show more atop. Drawn again, an item
// that didn't change keeps its element, a changed one alone is drawn again, and a new one is
// added at the bottom; Show more draws the earlier items the page holds, keeping the elements
// drawn, before it reads any from the agent (the test's page has no api to read with).
const joins = (from, to) => Array.from({ length: to - from }, (_, i) => ({
  id: from + i, kind: "system", level: "join", text: `peer-${from + i} connected`, ts: from + i,
}));
const keyOf = (node) => node.attrs["data-key"];
const drawnRows = () => new Map(feed.children.filter((n) => keyOf(n).startsWith("id:")).map((n) => [keyOf(n), n]));
context.state.feed = joins(1, 151);
context.state.feedNext = null;
page.setFeedShow("all");
assert.equal(keyOf(feed.children[0]), "more");
let rows = drawnRows();
assert.deepEqual([rows.size, [...rows.keys()][0], [...rows.keys()].at(-1)], [100, "id:51", "id:150"]);
// A new item is drawn at the next frame, once however many came meanwhile.
const flush = () => vm.runInContext("flushRedraws()", context);
page.appendFeed(joins(151, 152)[0]);
assert.equal(drawnRows().has("id:151"), false, "a new item waits for the frame");
flush();
const appended = drawnRows();
assert.deepEqual([appended.size, [...appended.keys()].at(-1)], [100, "id:151"]);
assert.ok([...appended].every(([key, node]) => key === "id:151" || rows.get(key) === node), "the rows drawn keep their elements");
context.state.feed[140] = { ...context.state.feed[140], text: "peer-141 reconnected" };
page.renderFeed();
rows = drawnRows();
assert.deepEqual([...rows].filter(([key, node]) => appended.get(key) !== node).map(([key]) => key), ["id:141"]);
page.loadEarlierFeed().then(() => {
  const all = drawnRows();
  assert.equal(all.size, 151);
  assert.notEqual(keyOf(feed.children[0]), "more", "nothing earlier is left");
  assert.ok([...rows].every(([key, node]) => all.get(key) === node), "Show more keeps the rows drawn");
  // Read away from the bottom, a new item adds to what is drawn; back at the bottom, the next
  // draws the newest page again, not all the items drawn meanwhile.
  Object.assign(feed, { scrollHeight: 5000, scrollTop: 0, clientHeight: 500 });
  page.appendFeed(joins(152, 153)[0]);
  flush();
  assert.equal(drawnRows().size, 152);
  Object.assign(feed, { scrollHeight: 0, scrollTop: 0, clientHeight: 0 });
  page.appendFeed(joins(153, 154)[0]);
  flush();
  const latest = drawnRows();
  assert.deepEqual([latest.size, [...latest.keys()][0], [...latest.keys()].at(-1)], [100, "id:54", "id:153"]);
  console.log("ok: feed notices link GitHub and runs, cut long text and filter messages and activity; chat avatars are the sender's; a long feed draws a page and keeps unchanged rows");
}).catch((err) => {
  console.error(err);
  process.exit(1);
});
