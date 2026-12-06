// A pull request step's card holds and releases its merge, and says who held it, since when
// and whether it is ready; the Plans card holds every merge, and every card says so (#1125).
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
    this.listeners = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, f) { this.listeners[name] = f; }
}

const calls = [];
let answer = async () => ({ message: "done" });
const shared = {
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
  toasts: [],
  renderTasks: () => {},
  api: (url, options) => {
    calls.push({ url, options });
    return answer(url, options);
  },
};
shared.toast = (text, kind) => shared.toasts.push({ text, kind });

const cardFunctions = ["el", "progressParts", "spanText", "progressTime", "progressTimeNode",
  "taskActivityNode", "shownStatus", "waitKind", "taskWait",
  "waitingTitle", "statusNode", "taskStatusText", "lastRoundNode", "stepRetryChoice", "stepRetryNode",
  "pausedLine", "pauseButton", "setPause", "taskNode"];
const card = vm.runInNewContext(
  [constant("STATUS_TEXT"), constant("WAITING_ON"), "const openRounds = new Set();",
    "const pauseRequests = new Map();", ...cardFunctions.map(declaration),
    "({ taskNode, pauseRequests })"].join(eol), shared);

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const findAll = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => findAll(c, test))];
const held = (node) => findAll(node, (n) => n.className?.split(" ").includes("merge-held"));
const button = (node, label) => find(node, (n) => n.tag === "button" && n.textContent === label);
const url = "https://github.com/acme/app/pull/7";
const step = (more = {}) => ({
  id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
  pull_request: true, started_ms: 1, status: "running",
  progress: {
    phase: "pull_request", waiting: "merge",
    text: `pull request #7: ready to merge (${url})`,
    ready_pull_request: { head: "abc" },
  },
  ...more,
});
const holdBy = { merge: { by: "you", at_ms: 1000 } };

(async () => {
  // Not held: the card offers Hold merge, and says nothing of a hold.
  const open = card.taskNode(step(), true);
  assert.deepEqual(held(open), []);
  const hold = button(open, "Hold merge");
  assert.ok(hold, "a running pull request step offers Hold merge");
  assert.equal(hold.attrs["aria-label"], "Hold merge step ship");
  assert.equal(button(open, "Release hold"), undefined);
  assert.ok(button(open, "Pause step"), "pausing the step stays beside it");

  // Holding asks the step's hold, and the button says so while it does.
  let finish;
  answer = () => new Promise((resolve) => { finish = resolve; });
  const holding = hold.listeners.click();
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/hold");
  assert.equal(calls.at(-1).options.method, "POST");
  const busy = button(card.taskNode(step(), true), "Holding…");
  assert.ok(busy, "the button says Holding… while it asks");
  assert.equal(busy.attrs.disabled, "");
  finish({ message: "Held the merge of step ship of plan 3" });
  await holding;
  assert.equal(card.pauseRequests.size, 0);
  assert.equal(shared.toasts.at(-1).text, "Held the merge of step ship of plan 3");

  // Held and ready: who held it and since when, and Release hold.
  const ready = card.taskNode(step({ paused: holdBy }), true);
  const [line] = held(ready);
  assert.equal(line.textContent,
    "Merge held Ready, held by you since at 1000. The boss merges it once you release the hold.");
  assert.equal(button(ready, "Hold merge"), undefined);
  const release = button(ready, "Release hold");
  assert.ok(release, "a held step offers Release hold");
  answer = async () => ({ message: "Released" });
  await release.listeners.click();
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/release");

  // Held and not ready yet: it says so.
  const notReady = step({ paused: holdBy, progress: { phase: "pull_request", text: "fixing CI" } });
  assert.match(held(card.taskNode(notReady, true))[0].textContent, /^Merge held Held by you since at 1000\. Not ready yet/);

  // A refusal shows in the server's words.
  answer = async () => { throw new Error("step ship's merge is already held"); };
  await button(card.taskNode(step(), true), "Hold merge").listeners.click();
  assert.deepEqual(shared.toasts.at(-1), { text: "step ship's merge is already held", kind: "error" });

  // Every merge held: each open pull request step's card says so and by whom; single holds stay.
  shared.state.mergeFreeze = { by: "you", at_ms: 2000 };
  const frozen = held(card.taskNode(step(), true));
  assert.equal(frozen.length, 1);
  assert.equal(frozen[0].textContent,
    "All merges held By you since at 2000: the boss merges no pull request until they are released.");
  assert.equal(held(card.taskNode(step({ paused: holdBy }), true)).length, 2);
  // Not on a step that isn't a pull request step, or one that ended.
  assert.deepEqual(held(card.taskNode(step({ pull_request: false }), true)), []);
  assert.deepEqual(held(card.taskNode(step({ status: "done", finished_ms: 5 }), true)), []);
  // A plan that isn't going offers no hold.
  assert.equal(button(card.taskNode(step(), false), "Hold merge"), undefined);
  shared.state.mergeFreeze = null;

  // The Plans card's Hold all merges.
  const page = {
    "#plan-merge-freeze": { disabled: true, textContent: "Loading…" },
    "#plan-merge-freeze-state": { textContent: "" },
    "#plan-merge-freeze-error": { textContent: "" },
  };
  const settings = { mergeFreeze: undefined };
  let drawn = 0;
  const setting = vm.runInNewContext(
    ["let savingMergeFreeze = false;",
      ...["renderMergeFreezeSetting", "loadMergeFreezeSetting", "changeMergeFreezeSetting"].map(declaration),
      "({ load: loadMergeFreezeSetting, change: changeMergeFreezeSetting })"].join(eol), {
      $: (selector) => page[selector],
      state: settings,
      stamp: (ms) => `at ${ms}`,
      renderTasks: () => { drawn += 1; },
      api: (url, options) => {
        calls.push({ url, options });
        return answer(url, options);
      },
    });
  const freeze = page["#plan-merge-freeze"];
  const said = page["#plan-merge-freeze-state"];
  const error = page["#plan-merge-freeze-error"];
  answer = async () => ({ freeze: null });
  await setting.load();
  assert.equal(calls.at(-1).url, "/api/plans/merge-freeze");
  assert.equal(freeze.textContent, "Hold all merges");
  assert.equal(freeze.disabled, false);
  assert.equal(said.textContent, "");
  assert.ok(drawn > 0, "the cards are drawn again");

  // While it saves, the button is disabled and says so.
  answer = () => new Promise((resolve) => { finish = resolve; });
  const saving = setting.change();
  assert.equal(freeze.textContent, "Holding…");
  assert.equal(freeze.disabled, true);
  assert.equal(calls.at(-1).options.method, "PUT");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { frozen: true });
  finish({ freeze: { by: "you", at_ms: 3000 } });
  await saving;
  assert.equal(freeze.textContent, "Release all merges");
  assert.equal(said.textContent,
    "All merges held by you since at 3000. Releasing them keeps pull requests held one by one held.");
  assert.deepEqual(settings.mergeFreeze, { by: "you", at_ms: 3000 });

  // A refusal shows inline in the server's words; the setting stays as it was.
  answer = async () => { throw new Error("merges aren't all held"); };
  await setting.change();
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { frozen: false });
  assert.equal(error.textContent, "merges aren't all held");
  assert.equal(freeze.textContent, "Release all merges");

  console.log("ok: the pull request card holds and releases its merge; the Plans card holds all merges");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
