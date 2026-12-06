const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(path.join(path.dirname(__dirname), "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const declarations = ["el", "shownStatus", "waitKind", "taskWait", "waitingTitle", "statusNode", "taskStatusText",
  "reviewText", "teamResult", "progressParts", "spanText", "progressTime", "progressTimeNode", "usageText", "taskActivityNode",
  "stepRetryChoice", "stepRetryNode", "taskNode", "resultContent", "planTitle", "planNode", "planWaitParts", "planIssueLinks",
  "pausedLine", "pauseButton"].map((name) => {
  const start = `function ${name}(`;
  return start + app.split(start)[1].split(eol + "}")[0] + eol + "}";
});
const statuses = "const STATUS_TEXT = " + app.split("const STATUS_TEXT = ")[1].split("};")[0] + "};"
  + eol + "const WAITING_ON = " + app.split("const WAITING_ON = ")[1].split("};")[0] + "};";

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
    this.style = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, fn) { this.listeners[name] = fn; }
}

const shown = [];
const planNode = vm.runInNewContext([statuses, ...declarations, "planNode"].join(eol), {
  Node,
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  state: { runs: [] }, openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: () => "now", duration: () => "1s", providerLabel: () => "Copilot",
  showStep: (id) => shown.push(id),
  promptNode: () => null, resumeOffer: () => ({}), resumeCardLine: () => null,
  planResumeParts: () => ({ actions: [], line: null }),
  ICONS: {}, icon: () => null,
  renderMarkdown: (text) => new Node(null, text),
});

const find = (node, predicate) => predicate(node) ? node
  : node.children.map((c) => find(c, predicate)).find(Boolean);
const hasClass = (node, name) => node.className?.split(" ").includes(name);
const byClass = (node, name) => find(node, (n) => hasClass(n, name));
const [whileRedoing, askedAgain] = JSON.parse(process.argv[2]);
function render(tasks) {
  const fix = tasks.find((t) => t.step === "fix");
  const signoff = tasks.find((t) => t.step === "review");
  const plan = planNode(fix.plan, tasks);
  const card = (task) => find(plan, (n) => n.attrs["data-task"] === task.id);
  const chip = (task) => find(plan, (n) => n.attrs["aria-label"]?.startsWith(`Step ${task.step}: `));
  return { plan, fix: card(fix), signoff: card(signoff), fixChip: chip(fix), signoffChip: chip(signoff) };
}

const { plan, fix, signoff, fixChip, signoffChip } = render(whileRedoing);
const redo = "Redoing for review (round 1 of 3)";
const waiting = "asks you again once fix is redone (round 1 of 3)";
const progress = fix.children.filter((n) => hasClass(n, "task-progress"));
assert.equal(progress[0].textContent, `${redo}: Add a <changelog> line · Sign-off review`);
assert.match(progress[1].textContent, /^attempt 1 of 3:/);
assert.doesNotMatch(fix.textContent, /More detail on the second line/);
const link = find(progress[0], (n) => n.tag === "a");
assert.equal(link.attrs.href, `#${signoff.attrs.id}`);
link.listeners.click({ preventDefault() {} });
assert.deepEqual(shown, [signoff.attrs["data-task"]]);
assert.equal(byClass(fix, "evidence").textContent, "Signed (earlier result)");
assert.equal(find(fix, (n) => n.tag === "summary").textContent, "Earlier result");
assert.match(byClass(fix, "result").textContent, /built it/);
assert.equal(byClass(signoff, "status").textContent, "Waiting");
assert.equal(byClass(signoff, "task-progress").textContent, waiting);
assert.doesNotMatch(signoff.textContent, /Running/i);
assert.equal(byClass(signoff, "spinner"), undefined);
assert.equal(byClass(plan, "plan-bar").attrs["aria-valuetext"], "0 of 2 steps done · 1 running · 1 waiting");
assert.equal(byClass(fixChip, "chip-review").textContent, redo);
assert.equal(byClass(signoffChip, "chip-review").textContent, `Waiting · ${waiting}`);
assert.doesNotMatch(signoffChip.attrs["aria-label"], /Running/i);

const again = render(askedAgain);
assert.equal(byClass(again.signoff, "status").textContent, "Waiting for you");
assert.equal(byClass(again.signoffChip, "chip-review").textContent, "Waiting for you");
assert.doesNotMatch(again.signoff.textContent, /Running/i);
assert.equal(byClass(again.fix, "evidence").textContent, "Signed ✓");
assert.equal(find(again.fix, (n) => n.tag === "summary").textContent, "Result");
assert.match(byClass(again.fix, "result").textContent, /changed it/);
assert.equal(byClass(again.fixChip, "chip-review"), undefined);
console.log("ok: the plan card separates a review redo from its waiting sign-off");
