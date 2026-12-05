// The audit log (loadAudit in ui/app.js): a delegated sign-off's note, which can run to
// pages, is folded and stays open across reloads; an automatic merge is one, not a peer's
// task, including entries from before it was flagged.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(path.join(path.dirname(__dirname), "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const section = (start, end) => {
  const from = app.indexOf(start);
  assert.ok(from >= 0 && app.indexOf(end, from) > from, `app.js has ${start}`);
  return app.slice(from, app.indexOf(end, from));
};
const fn = (name) => {
  const start = `function ${name}(`;
  return start + app.split(start)[1].split(eol + "}")[0] + eol + "}";
};

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, listener) { this.listeners[name] = listener; }
}
const elements = { "#audit-panel": new Node("section"), "#audit-list": new Node("ul"), "#audit-count": new Node("span") };
let entries = [];
const markdown = [];
const page = vm.runInNewContext(
  [fn("el"), section("const FEED_LINKS = ", "function feedParts("), fn("feedParts"),
    section("// ---------- audit log ----------", "// ---------- composer ----------"), "({ loadAudit })"].join(eol), {
    Node,
    document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
    $: (selector) => elements[selector],
    api: async () => ({ enabled: true, entries }),
    stamp: (ms) => `at ${ms}`, duration: (ms) => `${ms} ms`, providerLabel: () => "Copilot",
    usageText: () => "", ACCESS_SHORT: { full: "Full", "read-only": "Read only" },
    externalLink: (href, text) => Object.assign(new Node("a", text), { href }),
    openRun: () => {},
    renderMarkdown: (text) => { markdown.push(text); return new Node("markdown", text); },
    markdownShown: { note: (text) => { markdown.push(text); return new Node("markdown", text); } },
  });

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const items = () => elements["#audit-list"].children;
const signoff = {
  ts_ms: 5, peer: "boss", task_id: 603, provider: "copilot", model: "claude-opus-5.5", outcome: "done",
  access: "read-only", duration_ms: 394000, prompt_chars: 48568, prompt_sha256: "dfffb6ba49".repeat(4),
  origin: "Delegated sign-off review of run 20261201-023341-552dc: asked for changes",
  approval_note: "**What needs to change**\n1. **Run the tests**: only `fmt` and `clippy` ran.",
};
const url = "https://github.com/mcbelton/proofkin/pull/688";
const head = "d6724df6e3f8e19a14d10515b85f5af8833af140";
const merge = {
  ts_ms: 6, peer: "boss", task_id: 724, provider: "copilot", outcome: "done", access: "full",
  duration_ms: 33000, prompt_chars: 125, prompt_sha256: "bdbe542f94".repeat(4), automatic_merge: true,
  origin: `The boss automatically merged ${url} for its owner (step open-pr of run 20261201-221316-979d9, head ${head}, GitHub account mcbelton).`,
};
const task = { ...merge, automatic_merge: undefined, task_id: 9, peer: "worker2", origin: "step fix of run 20261202-000000-00000" };

async function check() {
  entries = [signoff, merge, { ...merge, automatic_merge: undefined, ts_ms: 7 }, task];
  await page.loadAudit();
  const [review, merged, older, other] = items();

  // The model's note is folded, rendered as Markdown (text only), under the entry's origin.
  const note = find(review, (n) => n.className === "audit-note");
  assert.equal(note.tag, "details");
  assert.equal(note.attrs.open, undefined, "folded at first");
  assert.equal(note.children[0].textContent, "What the model said");
  assert.deepEqual(markdown, [signoff.approval_note]);
  assert.ok(review.textContent.includes(signoff.origin));
  // Opened, it stays open when the log reloads.
  note.open = true;
  note.listeners.toggle();
  await page.loadAudit();
  assert.equal(find(items()[0], (n) => n.className === "audit-note").attrs.open, "");

  // An automatic merge: what happened, its pull request linked in short, its run opening in
  // the page, its head shortened, and no task details.
  for (const entry of [merged, older]) {
    assert.equal(entry.children[0].textContent, "Automatic merge");
    const link = find(entry, (n) => n.tag === "a");
    assert.deepEqual([link.href, link.textContent], [url, "mcbelton/proofkin#688"]);
    assert.equal(find(entry, (n) => n.tag === "button").textContent, "20261201-221316-979d9");
    assert.equal(find(entry, (n) => n.attrs.title === head).textContent, head.slice(0, 10));
    assert.ok(!entry.textContent.includes("Part of"), entry.textContent);
    assert.ok(!entry.textContent.includes("Copilot") && !entry.textContent.includes("chars"), entry.textContent);
  }
  // A peer's task still says what it was part of.
  assert.ok(other.textContent.includes(`Part of ${task.origin} on worker2`), other.textContent);
  console.log("ok: the audit log folds sign-off notes and shows automatic merges as merges");
}
check().catch((error) => { console.error(error); process.exit(1); });
