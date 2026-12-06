// A running pull request step's card says what its pull request still needs approved, and by
// whom (#1126): "Approvals: 1 of 2 · src/: needs @alice or @bob (asked 12 minutes ago) ·
// docs/: ✓ @carol", with when each was asked as a time whose title is its stamp.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(path.dirname(__dirname), "ui");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const eol = String.fromCharCode(10);
const declaration = (name) => {
  const start = app.includes(`async function ${name}(`) ? `async function ${name}(` : `function ${name}(`;
  const body = app.split(start)[1];
  assert.ok(body, `app.js defines ${name}`);
  return start + body.split(eol + "}")[0] + eol + "}";
};
const constant = (name) => {
  const start = `const ${name} = `;
  assert.ok(app.includes(start), `app.js defines ${name}`);
  return start + app.split(start)[1].split(eol + "};")[0] + eol + "};";
};

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
}

const cardFunctions = ["el", "progressParts", "spanText", "progressTime", "progressTimeNode", "taskActivityNode", "shownStatus", "waitKind", "taskWait",
  "waitingTitle", "statusNode", "taskStatusText", "lastRoundNode", "approvalsNode", "stepRetryChoice", "stepRetryNode",
  "taskNode"];
const fromNowAsked = [];
const card = vm.runInNewContext(
  [constant("STATUS_TEXT"), constant("WAITING_ON"), "const openRounds = new Set();",
    ...cardFunctions.map(declaration), "taskNode"].join(eol), {
    Node,
    state: { tasks: [], runs: [] }, openPlans: new Map(),
    document: {
      createElement: (tag) => new Node(tag),
      createTextNode: (text) => new Node(null, text),
    },
    stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
    fromNow: (unix) => { fromNowAsked.push(unix); return "12 minutes ago"; },
    promptNode: () => null, reviewText: () => "",
    resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
    planResumeParts: () => ({ actions: [], line: null }),
    externalLink: (href, text) => new Node("a", text),
    renderMarkdown: (text) => new Node("markdown", text),
  });

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const asked = Date.UTC(2025, 0, 2, 9, 0);
const step = (approvals, more = {}) => ({
  id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
  pull_request: true, started_ms: 1, status: "running", progress: {
    phase: "pull_request", waiting: "person",
    text: "pull request #7: waiting for approvals: 1 of 2; src/ needs @alice or @bob",
    approvals,
  }, ...more,
});
const missing = {
  required: 2,
  approved: ["carol"],
  decision: "REVIEW_REQUIRED",
  paths: [
    { pattern: "src/", owners: ["alice", "bob"], asked_ms: asked },
    { pattern: "docs/", owners: ["acme/writers"], approved_by: "carol" },
  ],
  ready: false,
};

// What it still needs, whose, and when they were asked.
const line = byClass(card(step(missing)), "approvals");
assert.ok(line, "the card shows its approvals");
assert.equal(line.tag, "p");
assert.ok(line.className.split(" ").includes("task-progress"));
assert.equal(line.textContent,
  "Approvals: 1 of 2 · src/: needs @alice or @bob (asked 12 minutes ago) · docs/: ✓ @carol");
const time = find(line, (n) => n.tag === "time");
assert.equal(time.attrs.title, `at ${asked}`, "the absolute time is its title, through stamp()");
assert.equal(time.attrs.datetime, new Date(asked).toISOString());
assert.deepEqual(fromNowAsked, [asked / 1000]);

// Stale approvals, the last push, who couldn't be asked and what couldn't be read.
const more = byClass(card(step({
  ...missing,
  paths: [],
  approved: [],
  stale: ["alice", "bob"],
  last_push: { pusher: "dave", approved: false },
  not_asked: ["@erin: Reviews may only be requested from collaborators"],
  unreadable: ["classic branch protection: Not Found (HTTP 404)"],
})), "approvals");
assert.equal(more.textContent,
  "Approvals: 0 of 2 · stale after a push: @alice, @bob · last push by @dave: needs someone " +
  "else's approval · couldn't ask @erin: Reviews may only be requested from collaborators · " +
  "couldn't read classic branch protection: Not Found (HTTP 404)");

// A policy it couldn't read: GitHub's decision says it.
const decided = (decision) => byClass(card(step({ required: 0, decision, ready: decision === "APPROVED" })),
  "approvals");
assert.equal(decided("REVIEW_REQUIRED").textContent, "Approvals: 0, GitHub requires more");
assert.equal(decided("CHANGES_REQUESTED").textContent, "Approvals: changes requested");
const approved = decided("APPROVED");
assert.equal(approved.textContent, "Approvals: ✓ approved");
assert.ok(approved.className.split(" ").includes("ready"));
assert.equal(byClass(card(step({ required: 0, ready: true })), "approvals").textContent,
  "Approvals: none required");

// Before the step has read them, or once it no longer runs: no line.
assert.equal(byClass(card(step(undefined)), "approvals"), undefined);
assert.equal(byClass(card(step(missing, { status: "done" })), "approvals"), undefined);
assert.equal(byClass(card(step(missing, { pull_request: false })), "approvals"), undefined);

console.log("ok: a pull request step's card says what it still needs approved, by whom and when they were asked");
