// A waiting plan's card says what it waits for, and lists the running plans and open pull
// requests that change the same files, each with Run after it, which adds the wait (#1094).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");
const eol = String.fromCharCode(10);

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
const context = Object.assign(loadApp({}), {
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
});
const card = vm.runInContext(
  ["const waitRequests = new Map();", "const openOverlaps = new Set();",
    "({ parts: planWaitParts })"].join(eol), context);
// The page draws the cards again on each change: here, the parts of plan 9's card.
let steps = [];
context.renderTasks = () => { drawn = card.parts(9, steps); };

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const all = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => all(c, test))];
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const button = (node, label) => find(node, (n) => n.tag === "button" && n.textContent === label);
const buttons = (nodes) => [...nodes].flatMap((node) => all(node, (n) => n.tag === "button")).map((b) => b.textContent);
// What the boss says plan 9 can be told now (#5226): here, all its card's parts offer.
const everything = ["run_after", "start_without_waiting", "not_overlap"];
const step = (paused, actions = everything) => ({ id: 10, step: "a", plan: 9, status: "waiting", paused, plan_run: { actions } });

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

  // The overlap warning: one line, whose View shared files lists each running plan or open
  // pull request, with Run after it when the plan can wait for it.
  const overlaps = [
    { files: ["ui/app.js"], plan: 175, pull: 1082, wait: "plan 175", sure: { "ui/app.js": 1 },
      message: "Shares 1 file with plan 175 (open pull request #1082)" },
    { files: ["README.md"], pull: 1090, sure: { "README.md": 1 },
      message: "Shares 1 file with open pull request #1090 (Docs)" },
  ];
  steps = [step({ overlaps })];
  context.renderTasks();
  assert.equal(drawn.length, 1);
  const list = find(drawn[0], (n) => n.tag === "ul");
  assert.equal(list.className, "plan-overlaps");
  assert.ok(list.attrs["aria-label"]);
  const items = list.children;
  assert.equal(items.length, 2);
  assert.ok(items[0].textContent.includes("Shares 1 file with plan 175 (open pull request #1082)."));
  const runAfter = button(items[0], "Run after it");
  assert.ok(runAfter);
  assert.equal(runAfter.attrs["aria-label"], "Run after it: wait for plan 175");
  assert.equal(button(items[1], "Run after it"), undefined, "a pull request outside the tracker repository");

  // Run after it adds the wait: while it does, its button is busy (aria-disabled, never
  // disabled, #2670) and says so.
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  const adding = runAfter.on.click();
  assert.equal(calls.at(-1).url, "/api/plans/9/waits");
  assert.equal(calls.at(-1).options.method, "POST");
  assert.equal(calls.at(-1).options.headers["X-Proofkin-From"], "web_ui");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { wait: "plan 175" });
  const busy = find(drawn[0], (n) => n.tag === "button" && n.attrs["data-wait-for"] === "9:plan 175");
  assert.equal(busy.textContent, "Adding…");
  assert.deepEqual([busy.attrs["aria-disabled"], busy.attrs.disabled], ["true", undefined]);
  // A second click while it runs sends nothing.
  await busy.on.click();
  assert.equal(calls.length, 1);
  release({ message: "Plan 9 waits for plan 175" });
  await adding;
  assert.deepEqual(toasts.at(-1), { text: "Plan 9 waits for plan 175", kind: undefined });
  assert.equal(button(drawn[0], "Run after it").attrs["aria-disabled"], undefined);

  // A refusal shows in the server's words.
  answer = async () => { throw new Error("plan 175 waits for plan 9: waiting for it would never end"); };
  await button(drawn[0], "Run after it").on.click();
  assert.deepEqual(toasts.at(-1), { text: "plan 175 waits for plan 9: waiting for it would never end", kind: "error" });

  // #5226: its last step starts while Run after it is being sent: the button goes at once, not
  // left busy, and the line says what its pull request may conflict with. The boss's refusal shows.
  const last = (paused) => [{ ...step(paused, ["cancel"]), status: "running" }];
  let refuse;
  answer = () => new Promise((resolve, reject) => { refuse = reject; });
  const late = button(drawn[0], "Run after it").on.click();
  assert.deepEqual(buttons(drawn), ["Adding…"]);
  steps = last({ overlaps });
  context.renderTasks();
  const conflict = () => [...drawn].map((box) => box.children[0].textContent);
  assert.deepEqual(conflict(), ["WarningIts pull request may conflict with plan 175 and #1090."]);
  assert.deepEqual(buttons(drawn), []);
  refuse(new Error("plan 9 has no step left to start"));
  await late;
  assert.deepEqual(toasts.at(-1), { text: "plan 9 has no step left to start", kind: "error" });
  assert.deepEqual(buttons(drawn), []);
  // The files stay behind View shared files, without what Run after it would do.
  const shared = find(drawn[0], (n) => n.tag === "details");
  assert.deepEqual(shared.children.map((n) => n.tag), ["summary", "ul"]);
  assert.equal(shared.children[0].textContent, "View shared files");
  assert.deepEqual(all(shared, (n) => n.tag === "code").map((n) => n.textContent), ["ui/app.js", "README.md"]);
  // Only those left are named, each once; with none left, the warning goes.
  const third = { ...overlaps[1], pull: 1091 };
  for (const [left, said] of [
    [[overlaps[1], overlaps[0], third], "#1090, plan 175 and #1091"],
    [[overlaps[0], { ...overlaps[0], pull: 1083 }], "plan 175"],
    [[overlaps[1]], "#1090"],
  ]) {
    steps = last({ overlaps: left });
    context.renderTasks();
    assert.deepEqual(conflict(), [`WarningIts pull request may conflict with ${said}.`]);
  }
  steps = last({ overlaps: [] });
  context.renderTasks();
  assert.equal(drawn.length, 0);

  // What it can do differs for its waits and its overlaps: each button goes by its own action.
  const both = { waits: [{ wait: "plan 3", text: "Waiting for plan 3", files: ["a.rs"] }], overlaps: [overlaps[0]] };
  for (const [actions, offered] of [
    [everything, ["Not a real overlap", "Start without waiting", "Run after it"]],
    [["run_after"], ["Run after it"]],
    [["start_without_waiting"], ["Start without waiting"]],
    [["not_overlap"], ["Not a real overlap"]],
    [[], []],
  ]) {
    steps = [step(both, actions)];
    context.renderTasks();
    assert.deepEqual(buttons(drawn), offered);
  }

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

  // #4172: a wait for an overlap that ended before the plan it was for did says why, with no
  // button; a wait whose plan is done says nothing here.
  const over = "No longer waits for plan 7: plan 7's pull request #5 merged; its remaining step `live` changes no files";
  steps = [{ ...step(undefined), plan_run: { waits: [
    { wait: "plan 3", state: "met", text: "plan 3 is done" },
    { wait: "plan 7", state: "met", text: over, why: over.slice("No longer waits for plan 7: ".length) },
  ] } }];
  context.renderTasks();
  assert.equal(drawn.length, 1);
  assert.equal(drawn[0].className, "task-meta plan-waits");
  assert.equal(byClass(drawn[0], "badge").textContent, "Wait over");
  assert.ok(drawn[0].textContent.includes(`${over}.`), drawn[0].textContent);
  assert.equal(find(drawn[0], (n) => n.tag === "button"), undefined);

  // #2577: an urgent plan that waits for overlapping work says so in its first line, that the
  // plan conventions add the wait when a plan starts, with Start without waiting, which its
  // wait lines then leave out. Without priority urgent, or a wait for an overlap, it has none.
  vm.runInContext(fs.readFileSync(path.join(ui, "plan-priority.js"), "utf8"), context,
    { filename: "plan-priority.js" });
  const urgentLine = vm.runInContext("planUrgentWaitLine", context);
  const overlapWait = { wait: "plan 1879", text: "Waiting for plan 1879 (Inbox) to merge: both change src/x.rs", files: ["src/x.rs"] };
  const urgent = (waits) => [{ ...step({ waits }), plan_run: { priority: "urgent", actions: everything } }];
  steps = urgent([overlapWait, { wait: "#1037", text: waitText }, { ...overlapWait, wait: "plan 1880" }]);
  const first = urgentLine(9, steps);
  assert.equal(first.className, "task-meta plan-waits plan-urgent-wait");
  assert.equal(byClass(first, "badge").textContent, "Urgent, waiting");
  assert.ok(first.textContent.includes("This urgent plan waits for plan 1879 and plan 1880, which change the same files: "
    + "the plan conventions add this wait when a plan starts (wait: overlapping), whatever its priority."), first.textContent);
  assert.ok(button(first, "Start without waiting"));
  context.renderTasks();
  assert.equal(drawn.filter((p) => button(p, "Start without waiting")).length, 0, "offered once, in the first line");
  answer = async () => ({ message: "Plan 9 starts without waiting." });
  await button(first, "Start without waiting").on.click();
  assert.equal(calls.at(-1).url, "/api/plans/9/waits");
  assert.equal(calls.at(-1).options.method, "DELETE");
  assert.equal(urgentLine(9, urgent([{ wait: "#1037", text: waitText }])), null, "a wait: line of its own");
  assert.equal(urgentLine(9, [{ ...steps[0], plan_run: { priority: "urgent", actions: ["cancel"] } }]), null, "nothing to start");
  steps = [step({ waits: [overlapWait] })];
  assert.equal(urgentLine(9, steps), null, "a normal plan");
  context.renderTasks();
  assert.ok(button(drawn[0], "Start without waiting"));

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

  // #2577: Run without waiting, beside Run after it, replaces the plan's wait: lines with
  // wait: off; Run after it on a plan with wait: off replaces that line.
  const withoutWaiting = [{ do: "set_header", header: "wait", value: null }, { do: "set_header", header: "wait", value: null },
    { do: "add_header", header: "wait", value: "off" }];
  const off = planText.applyFix(planText.applyFix(fixed, [{ do: "add_header", header: "wait", value: "#1082" }]), withoutWaiting);
  assert.equal(off, "tracker: acme/app\nwait: off\nclaim: C-1 Works\na @w:app Fix ui/app.js");
  assert.equal(planText.applyFix(off, [{ do: "set_header", header: "wait", value: null }, ...fix]),
    "tracker: acme/app\nwait: plan 175\nclaim: C-1 Works\na @w:app Fix ui/app.js");
  assert.ok(planText.formatPlan(planText.parsePlan(off)).text.includes("wait: off"));

  console.log("ok: a waiting plan's card says what it waits for; overlaps offer Run after it, which adds the wait");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
