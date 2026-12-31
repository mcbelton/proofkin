// Fix main first in the web UI (#1879), run by tests/ui.rs:
//
//   node tests/fix_main_cards.test.cjs <health|held|plan>
//
// health: the Health card says "main is failing (#7): plan 41, 2 pull requests held" for a
//   repository whose main is failing and "flaky: #8" for a flaky issue, each with its issue.
// held:   a held pull request's card says "held: main is failing (#7)" and offers its owner Merge
//   anyway…, which asks first, says "Releasing…" while it releases, and then that it was
//   released; a refusal shows in the agent's words. Another's or an unheld one has none. One a
//   setting keeps with its owner is released at the head its card shows, and offered again at
//   another (#4620).
// plan:   a plan drafted from a P0 issue links that issue on its card, first, once, saying
//   whether main is failing, its tests failed without a change, or a person labeled it P0.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

const PARTS = ["health", "held", "plan"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: fix_main_cards.test.cjs <${PARTS.join("|")}>`);
const eol = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.on = {};
    this.style = {};
    this.classList = { toggle() {} };
  }
  set textContent(text) {
    this.text = text;
    this.children = [];
  }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(type, handler) { this.on[type] = handler; }
}

const requests = [];
// The Idempotency-Key each request sent.
const keys = [];
const asked = [];
const toasts = [];
let confirmed = true;
let answer = async () => ({ message: "Released pull request #12" });
let drawn = 0;
const page = {};
const context = Object.assign(loadApp({}), {
  Node,
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: () => null,
  },
  CSS: { escape: (s) => String(s) },
  $: (selector) => (page[selector] ??= new Node("div")),
  // Whether every merge is held, read already (the page reads it as a card first asks, #3182).
  state: { tasks: [], runs: [], projects: [], mergeFreeze: null },
  openPlans: new Map(),
  stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", ICONS: {}, icon: () => null,
  renderMarkdown: (text) => new Node("markdown", text),
  loadReceivedKnowledge: async () => {},
  confirmDialog: async (options) => {
    asked.push(options);
    return confirmed;
  },
  api: async (url, options = {}) => {
    requests.push({ url, method: options.method ?? "GET", body: options.body && JSON.parse(options.body) });
    keys.push(options.headers?.["Idempotency-Key"]);
    return answer(url);
  },
  toast: (text, kind) => toasts.push({ text, kind }),
  renderTasks: () => { drawn += 1; },
});
vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "plan-text.js"), "utf8"), context, { filename: "plan-text.js" });
vm.runInContext([statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds ="),
  statement("const mergeAnyways ="), statement("const pauseRequests ="), statement("const mergeReleases =")].join(eol),
  context, { filename: "app.js" });

const find = (node, test) => (test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean));
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));

async function healthCases() {
  const ops = {
    open_incidents: 0, monitors: [], tasks: { total: 0 }, runs: { total: 0 }, incidents: [], knowledge: [],
    fix_main: [
      { repo: "acme/app", issue: 7, url: "https://github.com/acme/app/issues/7", verdict: "real", plan: 41, held: 2,
        text: "main is failing (#7): plan 41, 2 pull requests held" },
      { repo: "acme/lib", issue: 8, url: "https://github.com/acme/lib/issues/8", verdict: "flaky", plan: 42,
        text: "flaky: #8" },
    ],
  };
  answer = async () => ops;
  await context.loadOps();
  const health = page["#health"];
  const list = byClass(health, "fix-main-list");
  assert.ok(list, "the Health card lists the mains");
  assert.equal(health.children[0], list, "first, before the monitors");
  assert.equal(list.attrs["aria-label"], "Fix main first");
  assert.deepEqual(list.children.map((li) => li.className), ["fix-main real", "fix-main flaky"]);
  assert.deepEqual(list.children.map((li) => li.textContent), [
    "acme/appmain is failing (#7): plan 41, 2 pull requests heldIssue #7",
    "acme/libflaky: #8Issue #8",
  ]);
  const link = find(list.children[0], (n) => n.tag === "a");
  assert.equal(link.attrs.href, "https://github.com/acme/app/issues/7");
  assert.equal(link.attrs["aria-label"], "Issue #7 of acme/app, on GitHub (opens a new tab)");

  // Nothing failing: no list.
  answer = async () => ({ ...ops, fix_main: [] });
  await context.loadOps();
  assert.equal(byClass(page["#health"], "fix-main-list"), undefined);
}

async function heldCases() {
  const url = "https://github.com/acme/app/pull/12";
  const held = (more = {}) => ({
    id: 5, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app", pull_request: true,
    started_ms: 1, status: "running",
    progress: {
      phase: "pull_request", waiting: "merge", pull: { number: 12, url },
      text: "pull request #12: ready to merge; held: main is failing (#7)",
      merge_queue: "held: main is failing (#7)", main_failing: 7,
    },
    ...more,
  });
  const card = (t, going = true) => context.taskNode(t, going);
  const button = (node) => find(node, (n) => n.attrs["data-merge-anyway"]);
  const line = (node) => byClass(node, "merge-queue");

  // Its card says why it is held, with Merge anyway… for its owner.
  const node = card(held());
  assert.equal(line(node).children[0].textContent, "held: main is failing (#7)");
  const offer = button(node);
  assert.ok(line(node).children.includes(offer), "on the held line");
  assert.equal(offer.textContent, "Merge anyway…");
  assert.equal(offer.attrs["aria-label"], "Merge #12 anyway");
  assert.equal(offer.attrs.disabled, undefined);

  // None on a pull request that isn't held, a peer's, or one whose plan doesn't run.
  const unheld = held();
  delete unheld.progress.main_failing;
  unheld.progress.merge_queue = "1st in the merge queue for acme/app";
  assert.equal(button(card(unheld)), undefined);
  assert.equal(button(card(held({ for_peer: "carol" }))), undefined);
  assert.equal(button(card(held(), false)), undefined);

  // It asks first; Cancel sends nothing.
  confirmed = false;
  await offer.on.click();
  assert.equal(asked.length, 1);
  assert.equal(asked[0].title, "Merge #12 anyway?");
  assert.match(asked[0].body, /^Main is failing \(#7\): the boss holds the other pull requests until it passes\./);
  assert.match(asked[0].body, /Only this pull request goes on\.$/);
  assert.equal(asked[0].confirm, "Merge #12 anyway");
  assert.equal(asked[0].danger, true);
  assert.equal(asked[0].irreversible, true);
  assert.equal(requests.length, 0);

  // Confirmed, it releases that pull request, saying "Releasing…" meanwhile, then that it was.
  confirmed = true;
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  const going = offer.on.click();
  await new Promise((resolve) => setImmediate(resolve));
  const busy = button(card(held()));
  assert.equal(busy.textContent, "Releasing…");
  // Busy, it stays focusable (#2670): aria-disabled, never disabled.
  assert.deepEqual([busy.attrs["aria-disabled"], busy.attrs.disabled], ["true", undefined]);
  assert.deepEqual(requests, [{ url: "/api/pr/merge-anyway", method: "POST", body: { pr: url } }]);
  // It sends an idempotency key, so that a retry can't merge twice (#2670).
  const sentKey = keys.at(-1);
  assert.match(sentKey, /^[0-9a-f]{32}$/);
  release({ message: "Released pull request #12: the boss merges it once it is ready, though main is failing (#7)." });
  await going;
  assert.equal(toasts.at(-1).text, "Released pull request #12: the boss merges it once it is ready, though main is failing (#7).");
  const done = card(held());
  assert.equal(button(done), undefined);
  assert.equal(byClass(done, "merge-anyway-done").textContent, "Released: it merges once it's ready");
  assert.ok(drawn >= 2, "the cards are drawn again");

  // Once the boss no longer holds it, that release is used: held again, it is offered again.
  assert.equal(byClass(card(held()), "merge-anyway-done").textContent, "Released: it merges once it's ready");
  card(unheld);
  assert.equal(button(card(held())).textContent, "Merge anyway…");

  // One a setting keeps with its owner (#4620) is offered again, though it was released before
  // that, and is merged at the head its card shows, and no other: a new push offers it again.
  const kept = held();
  kept.progress.merge_by = { who: "owner", from: "project", why: "Its project keeps merges." };
  kept.progress.ready_pull_request = { number: 12, url, head: "c".repeat(40) };
  answer = async () => ({ message: "Released pull request #12" });
  await button(card(kept)).on.click();
  assert.match(asked.at(-1).body, /at commit ccccccc, and asks again after a new push\.$/);
  assert.deepEqual(requests.at(-1).body, { pr: url, head: "c".repeat(40) });
  assert.equal(button(card(kept)), undefined);
  kept.progress.ready_pull_request.head = "d".repeat(40);
  assert.equal(button(card(kept)).textContent, "Merge anyway…");

  // The boss drops the release once the setting changes, or another issue holds the merge: back
  // at its owner's, or at the issue it was for, it is offered again.
  for (const change of [
    (progress) => { progress.merge_by = { who: "boss", from: "boss", why: "The boss merges." }; },
    (progress) => { progress.main_failing = 8; },
  ]) {
    await button(card(kept)).on.click();
    assert.equal(button(card(kept)), undefined);
    const changed = structuredClone(kept);
    change(changed.progress);
    assert.equal(button(card(changed)).textContent, "Merge anyway…");
    assert.equal(button(card(kept)).textContent, "Merge anyway…");
  }

  // So it is once its card has left the merge queue meanwhile, as for a CI-fix round.
  await button(card(kept)).on.click();
  assert.equal(button(card(kept)), undefined);
  const fixing = structuredClone(kept);
  for (const gone of ["merge_queue", "main_failing", "ready_pull_request"]) delete fixing.progress[gone];
  assert.equal(line(card(fixing)), undefined);
  assert.equal(button(card(kept)).textContent, "Merge anyway…");

  // A refusal shows in the agent's words, and Merge anyway… stays.
  answer = async () => {
    throw new Error("pull request #13 was already released to merge anyway");
  };
  const other = held({ id: 6, step: "docs" });
  other.progress.pull = { number: 13, url: "https://github.com/acme/app/pull/13" };
  await button(card(other)).on.click();
  assert.deepEqual(toasts.at(-1), { text: "pull request #13 was already released to merge anyway", kind: "error" });
  assert.equal(button(card(other)).textContent, "Merge anyway…");
  // Another pull request has its own key; a retry after the refusal sends the same one.
  const refusedKey = keys.at(-1);
  assert.notEqual(refusedKey, sentKey);
  await button(card(other)).on.click();
  assert.equal(keys.at(-1), refusedKey);
}

async function planCases() {
  const p0 = { repo: "acme/app", issue: 7, url: "https://github.com/acme/app/issues/7", verdict: "real" };
  const record = { number: 996, url: "https://github.com/acme/app/issues/996" };
  // The fix's step names the issue too (issue=acme/app#7): linked once, as its P0 issue.
  const links = context.planIssueLinks([
    { step: "find", plan_run: { p0_issue: p0 }, plan_issue: record },
    { step: "fix", plan_run: { p0_issue: p0 }, plan_issue: record, shape: { named_issue: true },
      issue: { number: 7, url: "https://github.com/Acme/App/issues/7" } },
  ]);
  assert.deepEqual(Array.from(links, (a) => a.textContent), ["P0 issue #7", "Plan record #996"]);
  assert.equal(links[0].attrs.href, p0.url);
  assert.equal(links[0].attrs["aria-label"],
    "P0 issue #7: main is failing in acme/app, the issue this plan fixes, on GitHub (opens a new tab)");
  // A flaky issue's plan says so.
  const flaky = context.planIssueLinks([{ step: "a", plan_run: { p0_issue: { ...p0, issue: 8, url: "https://github.com/acme/app/issues/8", verdict: "flaky" } } }]);
  assert.deepEqual(Array.from(flaky, (a) => a.textContent), ["P0 issue #8"]);
  assert.match(flaky[0].attrs["aria-label"], /^P0 issue #8: its tests failed without a change in acme\/app/);
  // A person's urgent issue, which shows no failed run on main, doesn't say main is failing.
  const urgent = context.planIssueLinks([{ step: "a", plan_run: { p0_issue: { ...p0, issue: 9, url: "https://github.com/acme/app/issues/9", verdict: "urgent" } } }]);
  assert.deepEqual(Array.from(urgent, (a) => a.textContent), ["P0 issue #9"]);
  assert.match(urgent[0].attrs["aria-label"], /^P0 issue #9: labeled P0 by a person in acme\/app/);
  // Other plans: as before.
  assert.deepEqual(Array.from(context.planIssueLinks([{ step: "a", plan_issue: record }]), (a) => a.textContent), ["Issue #996"]);
}

const cases = { health: healthCases, held: heldCases, plan: planCases };
cases[part]().then(
  () => console.log(`ok: Fix main first's ${part} cases pass`),
  (err) => {
    console.error(err);
    process.exit(1);
  },
);
