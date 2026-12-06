const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(path.join(path.dirname(__dirname), "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const declarations = ["el", "progressParts", "spanText", "progressTime", "progressTimeNode", "taskActivityNode", "shownStatus", "waitKind", "taskWait",
  "stepRetryChoice", "stepRetryNode", "taskNode", "planTitle", "planNode", "planWaitParts", "planIssueLinks", "pausedLine", "pauseButton"].map((name) => {
  const start = `function ${name}(`;
  const body = app.split(start)[1];
  assert.ok(body, `app.js defines ${name}`);
  return start + body.split(eol + "}")[0] + eol + "}";
});

class Node {
  constructor(tag, textContent) {
    this.tag = tag;
    this.textContent = textContent;
    this.children = [];
    this.style = {};
  }
  append(...children) { this.children.push(...children); }
  setAttribute() {}
  addEventListener() {}
}
const { taskNode: card, planNode } = vm.runInNewContext(`${declarations.join(eol)}; ({ taskNode, planNode })`, {
  Node,
  state: { runs: [] },
  openPlans: new Map(), pauseRequests: new Map(),
  resumeOffer: () => ({}), resumeCardLine: () => null,
  planResumeParts: () => ({ actions: [], line: null }),
  icon: () => null, ICONS: {},
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
  },
  stamp: () => "now", duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, statusNode: () => null, taskStatusText: () => "Running", reviewText: () => "",
});

const step = { id: 1, step: "build", plan: "plan", provider: "copilot", target: "worker",
  started_ms: 1, status: "running", progress: { text: "attempt 1 of 3: the model is working" } };
const activity = {
  tool_calls: 50, files: Array(9).fill("file"), edits: 41, idle_secs: 20,
  checks: [{ name: "fmt", status: "passed" }, { name: "clippy", status: "failed" },
    { name: "claims", status: "running" }],
  note: "Working with <markup> stays text",
};
const render = (summary, status = "running") => card({ ...step, status,
  progress: { ...step.progress, activity: summary } }).children;
const activityLine = (nodes) => nodes.find((node) => node.className?.startsWith("task-activity"));

const nodes = render(activity);
const line = activityLine(nodes);
assert.equal(line.tag, "p");
assert.equal(line.className, "task-activity");
assert.equal(nodes[nodes.indexOf(line) - 1].className.trim(), "task-progress");
assert.equal(line.textContent,
  "9 files changed (41 edits) · checks: fmt ✓, clippy ✗, claims … · active 20\u00a0s ago");
assert.equal(line.children.length, 0);
// What the model said last: on its own line, after the activity, as text.
const note = nodes[nodes.indexOf(line) + 1];
assert.equal(note.className, "task-note");
assert.equal(note.textContent, "Working with <markup> stays text");
assert.equal(note.children.length, 0);

assert.equal(activityLine(render({ ...activity, idle_secs: 599 })).className, "task-activity");
assert.equal(activityLine(render({ ...activity, idle_secs: 600 })).className, "task-activity idle");
const idle = activityLine(render({ tool_calls: 162, files: [], edits: 0, idle_secs: 720 }));
assert.equal(idle.textContent, "162 tool calls · no activity for 12\u00a0min");
assert.equal(idle.className, "task-activity idle");
assert.equal(activityLine(render(undefined)), undefined);
assert.equal(activityLine(render(activity, "done")), undefined);

function findClass(node, name) {
  if (node.className?.split(" ").includes(name)) return node;
  for (const child of node.children) {
    const found = findClass(child, name);
    if (found) return found;
  }
}

function availabilityStepCardsNameTheActionAndPeer() {
  const target = "belton-devbox";
  for (const [state, now, action] of [
    ["online", false, "Bring online"],
    ["paused", false, "Pause"],
    ["offline", false, "Take offline"],
    ["offline", true, "Take offline now"],
  ]) {
    for (const status of ["waiting", "running", "done"]) {
      const plan = planNode(2, [{ ...step, id: 2, plan: 2, step: "night", target, status,
        availability: { state, now }, progress: null }]);
      const title = findClass(findClass(plan, "task"), "task-title");
      assert.equal(title.textContent, `Step night · ${action} → ${target}`);
      assert.equal(findClass(plan, "chip-who").textContent, target);
    }
  }
}
availabilityStepCardsNameTheActionAndPeer();
console.log("ok: live activity, idle warnings, and availability step titles and chips");
