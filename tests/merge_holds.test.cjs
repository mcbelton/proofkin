// A pull request step's card holds its merge, says who held it, since when and whether it is
// ready, and releases it from that notice after asking, not in Hold merge's place next to Pause
// step (#1125, #1198); when every merge is held, every card says so.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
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

const calls = [];
let answer = async () => ({ message: "done" });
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
  confirmDialog: async (ask) => {
    shared.asked.push(ask);
    return shared.confirms;
  },
  asked: [], confirms: true,
  toasts: [],
  renderTasks: () => {},
  api: (url, options) => {
    calls.push({ url, options });
    return answer(url, options);
  },
});
shared.toast = (text, kind) => shared.toasts.push({ text, kind });

const card = vm.runInContext(
  [statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds ="),
    statement("const pauseRequests ="), statement("const mergeReleases ="), statement("const MOVE_WAITING_PHASES ="),
    "({ taskNode, pauseRequests, mergeReleases })"].join(eol), shared);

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
    pull: { number: 7, url },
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
  assert.equal(button(open, "Release hold…"), undefined);
  assert.ok(button(open, "Pause step"), "pausing the step stays beside it");

  // Holding asks the step's hold, and the button says so while it does.
  let finish;
  answer = () => new Promise((resolve) => { finish = resolve; });
  const holding = hold.listeners.click();
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/hold");
  assert.equal(calls.at(-1).options.method, "POST");
  const busy = button(card.taskNode(step(), true), "Holding…");
  assert.ok(busy, "the button says Holding… while it asks");
  // Busy, it stays focusable (#2670): aria-disabled, never disabled.
  assert.deepEqual([busy.attrs["aria-disabled"], busy.attrs["data-busy"], busy.attrs.disabled],
    ["true", "", undefined]);
  finish({ message: "Held the merge of step ship of plan 3" });
  await holding;
  assert.equal(card.pauseRequests.size, 0);
  assert.equal(shared.toasts.at(-1).text, "Held the merge of step ship of plan 3");

  // Held and ready: who held it and since when, and Release hold… in that notice (#1198), not
  // in Hold merge's place next to Pause step. It says the boss merges it once the hold is
  // released and CI is green, never that it merges it once it's green (#2424), and that the time
  // it stays held doesn't count against the step's timeout (#2607). Its chip says it needs
  // whoever holds it to release the hold (#2620).
  const ready = card.taskNode(step({ paused: holdBy }), true);
  const [chip] = findAll(ready, (n) => n.className?.split(" ").includes("status"));
  assert.equal(chip.attrs["data-status"], "needs_you");
  assert.match(ready.textContent, /Needs you for the merge hold to be released/);
  assert.doesNotMatch(ready.textContent, /merges it once it's green/);
  const [line] = held(ready);
  assert.equal(line.textContent,
    "Merge held: pull request #7 is ready to merge. Held by you since at 1000. The boss merges it once the hold is released and CI is green. "
      + "The time it stays held doesn't count against the step's timeout.Release hold…");
  assert.equal(button(ready, "Hold merge"), undefined);
  const release = button(line, "Release hold…");
  assert.ok(release, "the notice of the hold offers Release hold…");
  // Named with what it says first.
  assert.equal(release.attrs["aria-label"], "Release hold on step ship");
  const actions = find(ready, (n) => n.className === "task-actions");
  assert.ok(button(actions, "Pause step"), "Pause step stays in the step's actions");
  assert.equal(button(actions, "Release hold…"), undefined, "the release isn't next to Pause step");
  assert.deepEqual(findAll(actions, (n) => n.tag === "button").map((b) => b.textContent), ["Pause step"],
    "nothing takes Hold merge's place next to Pause step");

  // One left to its owner to merge stays theirs once released: no promise that the boss does.
  const owners = step({ paused: holdBy });
  owners.progress.merge_owner = true;
  const [ownersLine] = held(card.taskNode(owners, true));
  assert.equal(ownersLine.textContent,
    "Merge held: pull request #7 is ready for you to merge. Held by you since at 1000. Releasing the hold leaves the merge to you. "
      + "The time it stays held doesn't count against the step's timeout.Release hold…");
  assert.equal(button(ownersLine, "Release hold…").attrs.title, "Asks first: the merge stays yours to make");

  // Release hold… asks first; Cancel releases nothing.
  const before = calls.length;
  shared.confirms = false;
  await release.listeners.click();
  assert.equal(calls.length, before, "a cancelled release asks nothing of the agent");
  const [asked] = shared.asked;
  assert.equal(asked.title, "Release the hold on #7?");
  assert.equal(asked.body, "The boss merges it as soon as it's ready: CI passed and sign-offs "
    + "approved. Once it is merged it can't be held again; the step and its plan go on as they are.");
  assert.equal(asked.confirm, "Release hold on #7");
  assert.equal(asked.irreversible, true);
  // Confirmed, it releases that step's hold, and the button says so while it does.
  shared.confirms = true;
  answer = () => new Promise((resolve) => { finish = resolve; });
  const releasing = release.listeners.click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(shared.asked.length, 2);
  assert.equal(calls.length, before + 1);
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/release");
  assert.equal(calls.at(-1).options.method, "POST");
  const busyRelease = button(held(card.taskNode(step({ paused: holdBy }), true))[0], "Releasing…");
  assert.ok(busyRelease, "it says Releasing… while it asks");
  assert.deepEqual([busyRelease.attrs["aria-disabled"], busyRelease.attrs.disabled], ["true", undefined]);
  assert.equal(busyRelease.attrs["aria-label"], "Releasing the hold on step ship");
  finish({ message: "Released the merge hold of step ship of plan 3" });
  await releasing;
  assert.equal(card.mergeReleases.size, 0);
  assert.equal(shared.toasts.at(-1).text, "Released the merge hold of step ship of plan 3");
  // A plan that isn't going offers no release.
  assert.equal(button(card.taskNode(step({ paused: holdBy }), false), "Release hold…"), undefined);

  // Held and not ready yet: it says so, and that once ready the time held doesn't count (#2607).
  const notReady = step({ paused: holdBy, progress: { phase: "pull_request", text: "fixing CI" } });
  assert.equal(held(card.taskNode(notReady, true))[0].textContent,
    "Merge held: waits for you once its pull request is ready. Held by you since at 1000. Its progress says what it "
      + "waits for; once ready, the time it stays held doesn't count against the step's timeout.Release hold…");
  // Nor is it due while a sign-off holds it too, which the server's state says (#4575).
  const unsigned = card.taskNode(step({ paused: holdBy, state: "waiting" }), true);
  assert.match(held(unsigned)[0].textContent, /^Merge held: waits for you once its pull request is ready\./);
  assert.match(unsigned.textContent, /Waiting for a sign-off/);
  assert.doesNotMatch(unsigned.textContent, /merge hold to be released/);
  // Nor while main is failing, which releasing the hold doesn't change.
  const failing = step({ paused: holdBy, state: "waiting" });
  failing.progress.main_failing = 3;
  const failingCard = card.taskNode(failing, true);
  assert.match(failingCard.textContent, /Waiting to merge/);
  assert.doesNotMatch(failingCard.textContent, /merge hold to be released|Waiting for a sign-off/);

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

  console.log("ok: the pull request card holds its merge, and releases it from the notice after asking");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
