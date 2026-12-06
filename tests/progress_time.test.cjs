// A step card's progress line says how long its text has gone on and, for a check, how long it
// usually takes on its member; past twice that and 10 minutes over, a warning (#1109).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(path.dirname(__dirname), "ui");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const eol = String.fromCharCode(10);
const declarations = ["el", "progressParts", "spanText", "progressTime", "progressTimeNode", "progressTimeOf",
  "taskActivityNode", "shownStatus", "waitKind", "taskWait", "waitingTitle", "statusNode", "taskStatusText",
  "lastRoundNode", "stepRetryChoice", "stepRetryNode", "taskNode"].map((name) => {
  const start = `function ${name}(`;
  const body = app.split(start)[1];
  assert.ok(body, `app.js defines ${name}`);
  return start + body.split(eol + "}")[0] + eol + "}";
});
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
  get dataset() {
    return Object.fromEntries(Object.entries(this.attrs).filter(([name]) => name.startsWith("data-"))
      .map(([name, value]) => [name.slice(5), String(value)]));
  }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
}
const page = vm.runInNewContext(
  [constant("STATUS_TEXT"), constant("WAITING_ON"), "const openRounds = new Set();", ...declarations,
    "({ taskNode, progressTime, progressTimeNode, progressTimeOf })"].join(eol), {
    Node,
    state: { tasks: [], runs: [] }, openPlans: new Map(),
    document: {
      createElement: (tag) => new Node(tag),
      createTextNode: (text) => new Node(null, text),
    },
    stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
    promptNode: () => null, reviewText: () => "",
    resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
    planResumeParts: () => ({ actions: [], line: null }),
    externalLink: (href, text) => new Node("a", text),
    renderMarkdown: (text) => new Node("markdown", text),
  });

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const MIN = 60_000;
const peer = "belton-devbox-office2";
const usual = { check: "claims", peer, millis: 14 * MIN };
const step = (progress) => ({
  id: 7, step: "wintests", plan: 163, provider: "copilot", target: `${peer}:proofkin`,
  started_ms: 1, status: "running", progress: { phase: "checking", ...progress },
});
const line = (progress) => byClass(page.taskNode(step(progress)), "task-progress");

// A check with its member's usual time: how long it has run, and how long it usually takes.
const now = Date.now();
const running = line({ text: "running check claims (3 of 3)", since_ms: now - 9 * MIN, usual });
assert.equal(running.textContent, `running check claims (3 of 3) for 9 min · usually 14 min on ${peer}`);
assert.equal(byClass(running, "long-run"), undefined, "no warning before the threshold");

// The fails-without-the-change phase runs the whole check again: the same usual time.
const again = line({ text: "checking whether claims fails without the change", since_ms: now - 5 * MIN,
  usual: { ...usual, again: true } });
assert.equal(again.textContent,
  `checking whether claims fails without the change for 5 min · the whole check again, usually 14 min on ${peer}`);

// Past twice the usual time and 10 minutes over it, the line warns, in the warning style.
const long = line({ text: "running check claims (3 of 3)", since_ms: now - 31 * MIN, usual });
const warning = byClass(long, "long-run");
assert.equal(warning.textContent, `longer than usual: 31 min, usually 14 min on ${peer}`);
assert.equal(long.textContent, `running check claims (3 of 3) · longer than usual: 31 min, usually 14 min on ${peer}`);
const at = (minutes, millis = 14 * MIN) => page.progressTime({ since_ms: 0, usual: { ...usual, millis } }, minutes * MIN);
assert.equal(at(28).long, false, "twice the usual time is not past it");
assert.equal(at(28.01).long, true);
assert.equal(at(5, 2 * MIN).long, false, "a short check must also run 10 minutes over");
assert.equal(at(12, 2 * MIN).long, true);

// No history: only how long it has run. A line the boss didn't time says nothing more.
assert.equal(line({ text: "running check claims", since_ms: now - 9 * MIN }).textContent,
  "running check claims for 9 min");
assert.equal(line({ text: "running check claims" }).textContent, "running check claims");

// The page's timer rebuilds the words from the node's data.
const node = byClass(long, "progress-time");
assert.equal(node.attrs["data-since"], now - 31 * MIN);
const redrawn = page.progressTimeNode(page.progressTimeOf(node), now + MIN);
assert.equal(redrawn.textContent, ` · longer than usual: 32 min, usually 14 min on ${peer}`);
const plain = page.progressTimeOf(byClass(running, "progress-time"));
assert.equal(plain.usual.again, false);
assert.equal(page.progressTimeNode(plain, now + MIN).textContent, ` for 10 min · usually 14 min on ${peer}`);

// The warning's color comes from the warning style.
const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
assert.match(css, /\.task-progress \.long-run \{[^}]*color: var\(--warn\)/);

console.log("ok: step progress lines say how long their check has run, usually takes, and when it runs long");
