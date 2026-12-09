// The activity feed's notices (ui/app.js): the GitHub issues, pull requests and evidence runs
// they name as short links (and no other links), commits shortened, long notices cut with Show
// more, and the All, Messages and Activity filter. tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const el = (tag, attrs = {}, ...children) => ({
  tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
  replaceChildren(...nodes) { this.children = nodes; },
  setAttribute(name, value) { this.attrs[name] = value; },
});
const text = (n) => typeof n === "string" ? n : n.textContent ?? (n.attrs.text ?? "") + n.children.map(text).join("");
const opened = [];
const stored = new Map();
const avatarsDrawn = [];
const feed = { children: [], append(...nodes) { this.children.push(...nodes); }, replaceChildren() { this.children = []; }, querySelector: () => null };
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
  markdownShown: { chat: (words) => el("div", { class: "bubble" }, words) }, chatRefs: () => ({}),
});
const page = vm.runInContext(
  `${slice("function feedNode(", "// ---------- chat conversations ----------")};({ feedNode, feedParts, shortText, setFeedShow })`,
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

console.log("ok: feed notices link GitHub and runs, cut long text and filter messages and activity; chat avatars are the sender's");
