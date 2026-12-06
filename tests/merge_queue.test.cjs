// A queued pull request's plan card shows its place in its repository's merge queue, and the
// Settings page turns the merge queue on or off (#1093).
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
  "waitingTitle", "statusNode", "taskStatusText", "lastRoundNode", "stepRetryChoice", "stepRetryNode",
  "taskNode"];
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
    promptNode: () => null, reviewText: () => "",
    resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
    planResumeParts: () => ({ actions: [], line: null }),
    externalLink: (href, text) => new Node("a", text),
    renderMarkdown: (text) => new Node("markdown", text),
  });

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const url = "https://github.com/acme/app/pull/7";
const place = "2nd in the merge queue for acme/app, after #5";
const step = (progress, more = {}) => ({
  id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
  pull_request: true, started_ms: 1, status: "running", progress, ...more,
});
const ready = (more = {}) => ({
  phase: "pull_request", waiting: "merge",
  text: `pull request #7: ready to merge: boss merges it once it's green (${url})`, ...more,
});

// Queued: the card names its place, and the pull request ahead of it.
const queued = card(step(ready({ merge_queue: place })));
const line = byClass(queued, "merge-queue");
assert.ok(line, "the card shows the place in the queue");
assert.equal(line.tag, "p");
assert.equal(line.textContent, place);
assert.ok(byClass(queued, "task-progress").textContent.includes("ready to merge"));

// Waiting while main is merged in, it keeps its place, and says what it waits for since when.
const updating = "1st in the merge queue for acme/app: waiting for CI on the merge: the boss " +
  "merged main in through GitHub (its agent runs v0.50.0); it keeps its place. GitHub's Ready " +
  "to merge isn't enough: main moved since its CI ran";
const merging = card(step(ready({ merge_queue: updating, merge_queue_since_ms: 42 })));
assert.equal(byClass(merging, "merge-queue").textContent, updating);
assert.equal(byClass(merging, "merge-queue-since").textContent, "waiting since at 42");
assert.equal(byClass(queued, "merge-queue-since"), undefined);

// Not queued, or no longer running: no place.
assert.equal(byClass(card(step(ready())), "merge-queue"), undefined);
assert.equal(byClass(card(step(ready({ merge_queue: place }), { status: "done" })), "merge-queue"),
  undefined);

// The Settings page's Merge queue switch.
const page = {
  "#plan-merge-queue": { disabled: true, textContent: "Loading..." },
  "#plan-merge-queue-error": { textContent: "" },
};
const calls = [];
let answer = async () => ({ mode: "strict" });
const setting = vm.runInNewContext(
  ["let mergeQueueMode;", "let savingMergeQueue = false;",
    ...["renderMergeQueueSetting", "loadMergeQueueSetting", "changeMergeQueueSetting"].map(declaration),
    "({ load: loadMergeQueueSetting, change: changeMergeQueueSetting })"].join(eol), {
    $: (selector) => page[selector],
    api: (url, options) => {
      calls.push({ url, options });
      return answer(url, options);
    },
  });

(async () => {
  const button = page["#plan-merge-queue"];
  const error = page["#plan-merge-queue-error"];
  await setting.load();
  assert.equal(calls[0].url, "/api/plans/merge-queue");
  assert.equal(button.textContent, "Turn off the merge queue");
  assert.equal(button.disabled, false);

  // While it saves, the button is disabled and says so.
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  const saving = setting.change();
  assert.equal(button.textContent, "Saving…");
  assert.equal(button.disabled, true);
  assert.equal(calls.at(-1).options.method, "PUT");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { mode: "off" });
  release({ mode: "off" });
  await saving;
  assert.equal(button.textContent, "Turn on the merge queue");
  assert.equal(button.disabled, false);

  // A refusal shows inline in the server's words; the setting stays as it was.
  answer = async () => { throw new Error("profile 'boss' is busy"); };
  await setting.change();
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { mode: "strict" });
  assert.equal(error.textContent, "profile 'boss' is busy");
  assert.equal(button.textContent, "Turn on the merge queue");

  console.log("ok: the plan card shows the place in the merge queue; Settings turns the queue on or off");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
