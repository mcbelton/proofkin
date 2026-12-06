// A waiting plan's card says what it waits for, and lists the running plans and open pull
// requests that change the same files, each with Run after it, which adds the wait (#1094).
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

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.on = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(type, handler) { this.on[type] = handler; }
}

const calls = [];
const toasts = [];
let answer = async () => ({});
let drawn = [];
const context = {
  Node,
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: () => null,
  },
  CSS: { escape: (text) => text },
  api: (url, options) => {
    calls.push({ url, options });
    return answer(url, options);
  },
  toast: (text, kind) => toasts.push({ text, kind }),
};
const card = vm.runInNewContext(
  ["const waitRequests = new Map();", "const openOverlaps = new Set();",
    ...["el", "planWaitParts", "overlapWho", "planOverlaps", "waitButton", "setWait"].map(declaration),
    "({ parts: planWaitParts })"].join(eol), context);
// The page draws the cards again on each change: here, the parts of plan 9's card.
let steps = [];
context.renderTasks = () => { drawn = card.parts(9, steps); };

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const all = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => all(c, test))];
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const button = (node, label) => find(node, (n) => n.tag === "button" && n.textContent === label);
const step = (paused) => ({ id: 10, step: "a", plan: 9, status: "waiting", paused });

(async () => {
  // Waiting: what for, in the boss's words, with Start without waiting.
  const waitText = "Waiting for #1037 (Settings page) to merge";
  steps = [step({ waits: [{ wait: "#1037", text: waitText }] }), step({ waits: [{ wait: "#1037", text: waitText }] })];
  context.renderTasks();
  assert.equal(drawn.length, 1);
  const waiting = drawn[0];
  assert.equal(waiting.tag, "p");
  assert.equal(waiting.className, "task-meta plan-waits");
  const badge = byClass(waiting, "badge");
  assert.equal(badge.className, "badge neutral");
  assert.equal(badge.textContent, "Waiting");
  assert.ok(waiting.textContent.includes(`${waitText}.`), waiting.textContent);
  assert.ok(button(waiting, "Start without waiting"));

  // A dependency that failed: the plan waits for its owner, and says why.
  const why = "Waiting for you: plan 187 (Parser) failed: step test failed";
  steps = [step({ waits: [{ wait: "#1037", text: waitText }, { wait: "plan 187", text: why, blocked: true }] })];
  context.renderTasks();
  assert.equal(drawn.length, 2);
  assert.equal(byClass(drawn[1], "badge").className, "badge warn");
  assert.equal(byClass(drawn[1], "badge").textContent, "Waits for you");
  assert.ok(drawn[1].textContent.includes(why));
  assert.equal(button(drawn[0], "Start without waiting"), undefined, "one Start without waiting, after the last");
  assert.ok(button(drawn[1], "Start without waiting"));

  // The overlap warning: one line, whose Details list each running plan or open pull request,
  // with Run after it when the plan can wait for it.
  const overlaps = [
    { files: ["ui/app.js"], plan: 175, pull: 1082, wait: "plan 175", sure: { "ui/app.js": 1 },
      message: "This plan changes ui/app.js, like plan 175 (open pull request #1082)" },
    { files: ["README.md"], pull: 1090, sure: { "README.md": 1 },
      message: "This plan changes README.md, like open pull request #1090 (Docs)" },
  ];
  steps = [step({ overlaps })];
  context.renderTasks();
  assert.equal(drawn.length, 1);
  const list = find(drawn[0], (n) => n.tag === "ul");
  assert.equal(list.className, "plan-overlaps");
  assert.ok(list.attrs["aria-label"]);
  const items = all(list, (n) => n.tag === "li");
  assert.equal(items.length, 2);
  assert.ok(items[0].textContent.includes("This plan changes ui/app.js, like plan 175 (open pull request #1082)."));
  const runAfter = button(items[0], "Run after it");
  assert.ok(runAfter);
  assert.equal(runAfter.attrs["aria-label"], "Run after it: wait for plan 175");
  assert.equal(button(items[1], "Run after it"), undefined, "a pull request outside the tracker repository");

  // Run after it adds the wait: while it does, its button is disabled and says so.
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  const adding = runAfter.on.click();
  assert.equal(calls.at(-1).url, "/api/plans/9/waits");
  assert.equal(calls.at(-1).options.method, "POST");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { wait: "plan 175" });
  const busy = find(drawn[0], (n) => n.tag === "button" && n.attrs["data-wait-for"] === "9:plan 175");
  assert.equal(busy.textContent, "Adding…");
  assert.equal(busy.attrs.disabled, "");
  // A second click while it runs sends nothing.
  await busy.on.click();
  assert.equal(calls.length, 1);
  release({ message: "Plan 9 waits for plan 175" });
  await adding;
  assert.deepEqual(toasts.at(-1), { text: "Plan 9 waits for plan 175", kind: undefined });
  assert.equal(button(drawn[0], "Run after it").attrs.disabled, undefined);

  // A refusal shows in the server's words.
  answer = async () => { throw new Error("plan 175 waits for plan 9: waiting for it would never end"); };
  await button(drawn[0], "Run after it").on.click();
  assert.deepEqual(toasts.at(-1), { text: "plan 175 waits for plan 9: waiting for it would never end", kind: "error" });

  // Start without waiting stops the waits.
  steps = [step({ waits: [{ wait: "plan 187", text: why, blocked: true }] })];
  context.renderTasks();
  answer = async () => ({ message: "Plan 9 starts without waiting." });
  await button(drawn[0], "Start without waiting").on.click();
  assert.equal(calls.at(-1).url, "/api/plans/9/waits");
  assert.equal(calls.at(-1).options.method, "DELETE");

  // Nothing to wait for or warn of: nothing shown.
  steps = [step(undefined)];
  context.renderTasks();
  assert.equal(drawn.length, 0);

  // The plan check's Run after it fix adds the wait: line once, after the other headers.
  const planText = vm.runInNewContext(`${fs.readFileSync(path.join(ui, "plan-text.js"), "utf8")}\n;planText`, {});
  const fix = [{ do: "add_header", header: "wait", value: "plan 175" }];
  const plan = "tracker: acme/app\nclaim: C-1 Works\na @w:app Fix ui/app.js";
  const fixed = planText.applyFix(plan, fix);
  assert.equal(fixed, "tracker: acme/app\nwait: plan 175\nclaim: C-1 Works\na @w:app Fix ui/app.js");
  assert.equal(planText.applyFix(fixed, fix), fixed, "the same wait isn't added twice");
  assert.equal(planText.applyFix(fixed, [{ do: "add_header", header: "wait", value: "#1082" }]),
    "tracker: acme/app\nwait: plan 175\nwait: #1082\nclaim: C-1 Works\na @w:app Fix ui/app.js");
  assert.equal(planText.applyFix("a @w:app Fix ui/app.js", fix), "wait: plan 175\na @w:app Fix ui/app.js");
  // The plan builder keeps the line.
  assert.ok(planText.formatPlan(planText.parsePlan(fixed)).text.includes("wait: plan 175"));

  console.log("ok: a waiting plan's card says what it waits for; overlaps offer Run after it, which adds the wait");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
