const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");
const branches = fs.readFileSync(path.join(ui, "branches.js"), "utf8");
const lf = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
    this.isConnected = true;
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  set innerHTML(_) { assert.fail("patch markup must stay text"); }
  setAttribute(name, value) { this.attrs[name] = value; }
  hasAttribute(name) { return Object.hasOwn(this.attrs, name); }
  querySelectorAll(tag) {
    return this.children.flatMap((c) => [...(c.tag === tag ? [c] : []), ...c.querySelectorAll(tag)]);
  }
  addEventListener(name, fn) { (this.listeners[name] ??= []).push(fn); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  async fire(name, event = {}) {
    for (const fn of this.listeners[name] ?? []) await fn({ currentTarget: this, ...event });
  }
  focus() { this.focused = true; }
  showModal() { this.open = true; }
  async close() { this.open = false; await this.fire("close"); }
  remove() { body.children = body.children.filter((c) => c !== this); }
}

const body = new Node("body");
const elements = Object.fromEntries(["#approvals-list", "#approvals-count", "#approvals-panel"]
  .map((id) => [id, new Node("div")]));
const approvals = [{ id: 21, plan_signoff: true, text: "Review it" }, { id: 22, text: "Peer's request" }];
const find = (node, predicate) => predicate(node) ? node
  : node.children.map((c) => find(c, predicate)).find(Boolean);
const added = "+<b>& new</b>";
const removed = "-old";
const patch = ["diff --git a/foo.txt b/foo.txt", "--- a/foo.txt", "+++ b/foo.txt",
  "@@ -1 +1 @@", removed, added, ""].join(lf);
const steps = [
  { step: "impl", peer: "worker", files: [{ path: "foo.txt", added: 1, removed: 1 }], verified: true, patch },
  { step: "other", peer: "elsewhere", files: [{ path: "bar.txt", added: null, removed: null }],
    verified: false, patch: "+Not the signed text", reason: "the patch isn't the one its peer signed" },
  { step: "big", peer: "worker", files: [], verified: true, patch: null, reason: "too large to send: see the branch" },
];
const calls = [];
const render = vm.runInContext([branches, "renderApprovals"].join(lf), Object.assign(loadApp({}), {
  Node, state: { approvals }, $: (id) => elements[id],
  document: { body, createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  renderMarkdown: (text) => new Node(null, text),
  mdPreview: { attach: (input) => ({ box: input }) },
  api: async (target) => { calls.push(target); return { steps }; },
}));

async function cases() {
  render();
  const [owner, peer] = elements["#approvals-list"].children;
  const details = (card) => find(card, (n) => n.tag === "details");
  assert.equal(details(owner).children[0].textContent, "What you're approving");
  assert.deepEqual(calls, [], "no patch is fetched before the card is opened");
  details(peer).open = true;
  await details(peer).fire("toggle");
  assert.deepEqual(calls, [], "peer approvals are unchanged");
  const shown = details(owner);
  shown.open = true;
  await shown.fire("toggle");
  assert.deepEqual(calls, ["/api/approvals/21/changes"]);
  for (const text of ["impl · worker", "foo.txt +1 −1", "other · elsewhere", "bar.txt",
    "the patch isn't the one its peer signed", "too large to send: see the branch"]) {
    assert.ok(shown.textContent.includes(text), text);
  }
  const button = find(shown, (n) => n.tag === "button" && n.textContent === "Changes");
  assert.ok(button);
  assert.equal(find(shown, (n) => n.tag === "button" && n !== button), undefined);
  await button.fire("click");
  const dialog = body.children[0];
  assert.equal(dialog.tag, "dialog");
  assert.equal(dialog.open, true);
  const diff = find(dialog, (n) => n.tag === "pre" && n.className === "diff");
  assert.deepEqual(diff.children.map((c) => [c.className, c.textContent]),
    [["diff-hunk", "@@ -1 +1 @@"], ["diff-del", removed], ["diff-add", added]]);
  assert.equal(find(diff, (n) => n.tag === "b"), undefined);
  assert.equal(find(dialog, (n) => n.tag === "button").textContent, "Close");
  await dialog.fire("keydown", { key: "Escape", preventDefault() {} });
  assert.equal(body.children.length, 0);
  assert.equal(button.focused, true);
  console.log("ok: owner sign-off changes stay read-only and render as text");
}
cases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
