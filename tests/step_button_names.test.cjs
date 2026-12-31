// A plan card's step buttons say "step" once in their accessible names: "Hold step review",
// not "Hold step step review"; Hold merge stays "Hold merge step ship" (#2540).
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
    this.listeners = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, f) { this.listeners[name] = f; }
}

const shared = Object.assign(loadApp({}), {
  Node,
  state: { tasks: [], runs: [], mergeFreeze: null }, openPlans: new Map(),
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: () => null,
  },
  CSS: { escape: (text) => text },
  stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "",
  resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
  planResumeParts: () => ({ actions: [], line: null }),
  externalLink: (href, text) => new Node("a", text),
  renderMarkdown: (text) => new Node("markdown", text),
  confirmDialog: async () => true,
  renderTasks: () => {}, toast: () => {},
  api: async () => ({}),
});

const card = vm.runInContext(
  [statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds ="),
    statement("const pauseRequests ="), statement("const mergeReleases ="), statement("const MOVE_WAITING_PHASES ="),
    "({ taskNode })"].join(eol), shared);

const findAll = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => findAll(c, test))];
const names = (node) => findAll(node, (n) => n.tag === "button" && n.attrs["data-pause"])
  .map((b) => [b.textContent, b.attrs["aria-label"]]);
const task = (more) => ({ id: 1, plan: 3, provider: "copilot", target: "belton-devbox:app", started_ms: 1, ...more });
const url = "https://github.com/acme/app/pull/7";

// Waiting: Hold step.
assert.deepEqual(names(card.taskNode(task({ step: "review", status: "waiting" }), true)),
  [["Hold step", "Hold step review"]]);
// Running: Stop step.
assert.deepEqual(names(card.taskNode(task({ step: "fix", status: "running" }), true)),
  [["Stop step", "Stop step fix"]]);
// A running pull request step: Pause step, and Hold merge beside it.
const ship = task({
  step: "ship", status: "running", pull_request: true,
  progress: { phase: "pull_request", waiting: "merge", text: `pull request #7: ready to merge (${url})`, pull: { number: 7, url } },
});
assert.deepEqual(names(card.taskNode(ship, true)),
  [["Pause step", "Pause step ship"], ["Hold merge", "Hold merge step ship"]]);
// Paused: Resume step.
const paused = task({ step: "docs", status: "waiting", paused: { step: { by: "you", at_ms: 1000 } } });
assert.deepEqual(names(card.taskNode(paused, true)), [["Resume step", "Resume step docs"]]);

for (const t of [task({ step: "review", status: "waiting" }), task({ step: "fix", status: "running" }), ship, paused]) {
  for (const [, name] of names(card.taskNode(t, true))) assert.doesNotMatch(name, /step step/);
}

console.log("ok: the plan card's step buttons say step once in their accessible names");
