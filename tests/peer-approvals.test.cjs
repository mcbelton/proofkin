// Cases for peers that approve pull requests (#1128), run by tests/ui.rs on ui/app.js's own
// functions:
//
//   node tests/peer-approvals.test.cjs <card|badge|approvals|audit>
//
// card:      a running pull request step's card has a line per approval asked of a peer:
//   "src/: belton-devbox approves automatically: reviewing, 2 min", then how it ended, with a
//   link to the approval or the reason it declined.
// badge:     the Peers card badges a peer that approves pull requests for this agent,
//   automatically ("approves PRs") or by asking its owner ("approves if asked").
// approvals: a peer's request to approve a pull request waits in the owner's Approvals with
//   what code checked and a link to it, and is answered with Approve or Decline (a note
//   optional, sent with a decline), while other requests still need a note to reject. An answer refused while the
//   agent restarts shows as a notice (#1800). Approve is busy while it is sent (aria-disabled,
//   never disabled) and sends an idempotency key, kept for a retry after a refusal (#2670).
// audit:     the approving peer's audit log shows each approval and decline, in words.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const PARTS = ["card", "badge", "approvals", "audit"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: peer-approvals.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(path.dirname(__dirname), "ui");

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
    this.listeners = {};
    this.value = "";
  }
  set textContent(text) { this.text = text; this.children = []; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  get childNodes() { return this.children; }
  append(...children) {
    for (const c of children) c.parentNode = this;
    this.children.push(...children);
  }
  replaceChildren(...children) { this.children = []; this.append(...children); this.text = ""; }
  setAttribute(name, value) { this.attrs[name] = value; }
  getAttribute(name) { return name in this.attrs ? this.attrs[name] : null; }
  removeAttribute(name) { delete this.attrs[name]; }
  hasAttribute(name) { return name in this.attrs; }
  addEventListener(type, fn) { (this.listeners[type] ??= []).push(fn); }
  removeEventListener(type, fn) { this.listeners[type] = (this.listeners[type] ?? []).filter((f) => f !== fn); }
  focus() {}
  async click() {
    const event = { currentTarget: this, preventDefault() {}, stopImmediatePropagation() {}, stopPropagation() {} };
    for (const fn of [...(this.listeners.click ?? [])]) await fn(event);
  }
}
const document = {
  createElement: (tag) => new Node(tag),
  createTextNode: (text) => new Node(null, text),
};
const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const findAll = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => findAll(c, test))];
const classes = (node) => node.className?.split(" ") ?? [];
const NOW = Date.UTC(2026, 2, 3, 10, 0);
const MIN = 60000;
const PR = "https://github.com/ada/app/pull/7";

function cardCases() {
  class FixedDate extends Date {
    static now() { return NOW; }
  }
  const links = [];
  const page = loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON ="),
    "const openRounds = new Set();");
  const card = Object.assign(page, {
      Node, Date: FixedDate, document,
      state: { tasks: [], runs: [] }, openPlans: new Map(),
      stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
      fromNow: () => "a while ago",
      promptNode: () => null, reviewText: () => "",
      resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
      planResumeParts: () => ({ actions: [], line: null }),
      externalLink: (href, text, label) => {
        links.push({ href, text, label });
        const a = new Node("a", text);
        a.attrs.href = href;
        return a;
      },
      renderMarkdown: (text) => new Node("markdown", text),
    }).taskNode;
  const step = (peer_approvals, more = {}) => ({
    id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
    pull_request: true, started_ms: 1, status: "running", progress: {
      phase: "pull_request", waiting: "github", text: "pull request #7: waiting for approvals", peer_approvals,
    }, ...more,
  });
  const lines = (t) => findAll(card(t), (n) => classes(n).includes("peer-approval"));

  // Asked now: what it approves, who, how, for how long; when it was asked in its title.
  const reviewing = { what: "src/", peer: "belton-devbox", mode: "auto", state: "reviewing", since_ms: NOW - 2 * MIN - 5000 };
  const [line] = lines(step([reviewing]));
  assert.ok(line, "the card shows the approval asked");
  assert.equal(line.tag, "p");
  assert.ok(classes(line).includes("task-progress"));
  assert.equal(line.textContent, "src/: belton-devbox approves automatically: reviewing, 2 min");
  assert.equal(line.attrs.title, `Since at ${reviewing.since_ms}`, "its time, through stamp()");

  // A peer that asks its owner; any approval or the last push; then how each ended.
  const url = `${PR}#pullrequestreview-21`;
  const [waiting, approved, declined, timedOut] = lines(step([
    { what: "approvals", peer: "carol-agent", mode: "ask", state: "waiting_owner", since_ms: NOW - 30000 },
    { what: "last push", peer: "belton-devbox", mode: "auto", state: "approved", since_ms: NOW, url },
    { what: "src/", peer: "dave-agent", mode: "auto", state: "declined", since_ms: NOW,
      reason: "required checks (condition 2): ci failed on this head" },
    { what: "src/", peer: "erin-agent", mode: "ask", state: "timed_out", since_ms: NOW,
      reason: "no answer within 15 min" },
  ]));
  assert.equal(waiting.textContent, "an approval: carol-agent approves if its owner agrees: waiting for its owner, under a minute");
  assert.equal(approved.textContent, "the last push: belton-devbox approves automatically: approved · approval");
  assert.equal(find(approved, (n) => n.tag === "a").attrs.href, url);
  assert.deepEqual(links.map((l) => l.label), ["belton-devbox's approval on GitHub"]);
  assert.ok(!classes(approved).includes("warn-text"));
  assert.equal(declined.textContent,
    "src/: dave-agent approves automatically: declined: required checks (condition 2): ci failed on this head");
  assert.equal(timedOut.textContent, "src/: erin-agent approves if its owner agrees: no answer: no answer within 15 min");
  for (const n of [declined, timedOut]) assert.ok(classes(n).includes("warn-text"), "a decline or timeout warns");

  // Not asked, as its machine isn't company-managed and the repository is a work one (#2311):
  // why, as placement says it.
  const [skipped] = lines(step([{ what: "approvals", peer: "belton-devbox-ai", mode: "auto", state: "skipped",
    since_ms: NOW, reason: "a personal machine; work repositories stay on managed machines" }]));
  assert.equal(skipped.textContent,
    "belton-devbox-ai skipped: a personal machine; work repositories stay on managed machines");
  assert.equal(skipped.attrs.title, `Since at ${NOW}`);
  assert.ok(!classes(skipped).includes("warn-text"), "a skip isn't a failure");

  // None asked, or the step no longer runs: no line.
  assert.equal(lines(step(undefined)).length, 0);
  assert.equal(lines(step([])).length, 0);
  assert.equal(lines(step([reviewing], { status: "done" })).length, 0);
  console.log("ok: a pull request step's card says who approves what, how, and how it stands");
}

async function badgeCases() {
  const fake = require("./fake-page.cjs");
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  fake.mount(index, "section", 'class="card" aria-labelledby="peers-h"');
  fake.mount(index, "section", 'class="card" aria-labelledby="trust-h"');
  const state = { me: { name: "release-boss" }, peers: [], trusted: [] };
  const sandbox = Object.assign(loadApp({}), {
    document: fake.document, Node: fake.Node, state,
    avatar: () => null,
    loadBadge: () => null,
    machineLine: () => null,
    providerLabel: (c) => c,
    peerReportsPause: () => false,
    deferWhileMenuOpen: () => false,
    hideResolvedRefusals() {},
    renderTaskOptions() {},
    syncEditorModels() {},
  });
  vm.runInContext(`"use strict";\n${slice("const peerUpgradePending =", "function resolvedRefusal(")}`, sandbox,
    { filename: "app.js" });
  const hex = (c) => c.repeat(64);
  const review = (repo, approve) => ({ host: "github.com", repo, engine: "code-review", model: null, login: "belton",
    label: "code-review", checks: false, approve });
  state.peers = [
    { id: hex("a"), short: "aaaa…aaaa", name: "belton-devbox", version: "0.40.0", capabilities: ["copilot"],
      reviews: [review("ada/app", "auto"), review("ada/site", "ask")] },
    { id: hex("b"), short: "bbbb…bbbb", name: "carol-agent", version: "0.40.0", capabilities: ["copilot"],
      reviews: [review("ada/app", "ask")] },
    { id: hex("c"), short: "cccc…cccc", name: "dave-agent", version: "0.40.0", capabilities: ["copilot"],
      reviews: [review("ada/app", "off")] },
    { id: hex("d"), short: "dddd…dddd", name: "builder", version: "0.40.0", capabilities: ["copilot"] },
  ];
  vm.runInContext("renderPeers()", sandbox);
  const card = (name) => fake.document.querySelectorAll("#peer-list li.peer")
    .find((c) => c.querySelector(".name").textContent === name);
  const auto = card("belton-devbox").querySelector(".peer-approves");
  assert.ok(auto, "a peer that approves automatically has its badge");
  assert.ok(card("belton-devbox").querySelector(".peer-head").contains(auto), "on its compact card, by its name");
  assert.deepEqual(auto.getAttribute("class").split(" "), ["badge", "peer-approves", "auto"]);
  assert.equal(auto.textContent, "approves PRs");
  assert.equal(auto.getAttribute("title"), "Approves pull requests for this agent: ada/app automatically, on its " +
    "owner's conditions; ada/site when its owner approves");
  const ask = card("carol-agent").querySelector(".peer-approves");
  assert.equal(ask.textContent, "approves if asked");
  assert.deepEqual(ask.getAttribute("class").split(" "), ["badge", "peer-approves", "ask"]);
  assert.ok(card("dave-agent").querySelector(".peer-reviews"), "a peer that only reviews keeps its review badge");
  assert.equal(card("dave-agent").querySelector(".peer-approves"), null, "but has no approve badge");
  assert.equal(card("builder").querySelector(".peer-approves"), null);
  console.log("ok: the Peers card badges peers that approve pull requests automatically or by asking");
}

async function approvalsCases() {
  const nodes = {
    "#approvals-list": new Node("ul"), "#approvals-panel": new Node("section"), "#approvals-count": new Node("span"),
  };
  const sent = [];
  const toasts = [];
  // What the agent answers instead, when set: the page's api() throws it.
  let refusal = null;
  // The Idempotency-Key each answer sent, and a request held until the test lets it go.
  const keys = [];
  let hold = null;
  const state = {
    approvals: [{
      id: 41, from: "boss", title: "Approve ada/app#7 for boss?", text: "What code checked on that head:\n\n- checks: ci passed",
      preview: null, plan_signoff: false, changes: false, pull_request: PR,
    }, {
      id: 42, from: "boss", title: "Run the migration?", text: "It changes the database.",
      preview: null, plan_signoff: false, changes: false,
    }],
  };
  const render = Object.assign(loadApp({}), {
    Node, document, state,
    $: (sel) => nodes[sel],
    api: async (url, options) => {
      keys.push(options.headers?.["Idempotency-Key"]);
      if (hold) await hold;
      if (refusal) throw refusal;
      sent.push({ url, body: JSON.parse(options.body) });
    },
    toast: (text) => toasts.push(text),
    // Records whether it was asked to draw the text as text from outside (#2624).
    renderMarkdown: (text, refs = {}) => Object.assign(new Node("markdown", text), { untrusted: refs.untrusted === true }),
    mdPreview: { attach: (note) => ({ box: note }) },
    externalLink: (href, text, label) => {
      const a = new Node("a", text);
      Object.assign(a.attrs, { href, "aria-label": label });
      return a;
    },
    approvalChanges: () => null, openPreview() {}, previewText: () => "",
  }).renderApprovals;
  render();
  const [pull, other] = nodes["#approvals-list"].children;
  const button = (item, text) => find(item, (n) => n.tag === "button" && n.textContent === text);

  // The peer's request: its title and asker, what code checked shown open, a link to the pull
  // request, and Approve or Decline (no Ask for changes).
  assert.ok(classes(pull).includes("pull-approval"));
  assert.equal(find(pull, (n) => classes(n).includes("task-title")).textContent, "Approve ada/app#7 for boss? · from boss");
  const details = find(pull, (n) => n.tag === "details");
  assert.ok("open" in details.attrs, "what code checked shows without a click");
  assert.equal(find(details, (n) => n.tag === "markdown").text, state.approvals[0].text);
  // What the peer wrote is drawn as text from outside (#2624): each link shows its host.
  assert.equal(find(details, (n) => n.tag === "markdown").untrusted, true);
  const link = find(pull, (n) => n.tag === "a");
  assert.deepEqual([link.attrs.href, link.attrs["aria-label"]], [PR, "The pull request boss asks you to approve"]);
  assert.ok(button(pull, "Approve") && button(pull, "Decline"));
  assert.equal(button(pull, "Reject"), undefined);
  assert.equal(button(pull, "Ask for changes"), undefined);
  assert.equal(find(pull, (n) => n.tag === "textarea").attrs.placeholder, "Note (optional, sent with a decline)");

  // Decline needs no note; Approve says what it posts.
  await button(pull, "Decline").click();
  assert.deepEqual(sent, [{ url: "/api/approvals/41", body: { approved: false, changes: false, note: "" } }]);
  assert.deepEqual(toasts, ["Declined: the boss asks someone else"]);
  await button(pull, "Approve").click();
  assert.deepEqual(sent[1], { url: "/api/approvals/41", body: { approved: true, changes: false, note: "" } });
  assert.equal(toasts[1], "Approved: it posts an approving review with its GitHub account");

  // Approve sends an idempotency key, so a retry can't approve twice; Decline needs none. While
  // its answer is sent, Approve is busy (#2670): aria-disabled, never disabled, saying so, and
  // the other answers do nothing; then it is as it was.
  assert.equal(keys[0], undefined, "Decline sends no key");
  assert.match(keys[1], /^[0-9a-f]{32}$/);
  const approve = button(pull, "Approve");
  let release;
  hold = new Promise((resolve) => { release = resolve; });
  const approving = approve.click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(approve.textContent, "Approving…");
  assert.equal(approve.getAttribute("aria-disabled"), "true");
  assert.ok(!approve.disabled, "never disabled: it keeps the focus");
  await button(pull, "Decline").click();
  assert.equal(keys.length, 3, "another answer while one is sent does nothing");
  release();
  await approving;
  hold = null;
  assert.equal(sent.length, 3);
  assert.notEqual(keys[2], keys[1], "a new answer after one went through has a new key");
  assert.equal(approve.textContent, "Approve");
  assert.equal(approve.getAttribute("aria-disabled"), null);

  // Other requests keep their rule: no link, Reject, and a note to reject.
  assert.ok(!classes(other).includes("pull-approval"));
  assert.equal(find(other, (n) => n.tag === "a"), undefined);
  assert.ok(!("open" in find(other, (n) => n.tag === "details").attrs));
  await button(other, "Reject").click();
  assert.equal(sent.length, 3, "nothing is sent without a note");
  assert.equal(find(other, (n) => classes(n).includes("form-error")).textContent, "Say why you reject it.");

  // Refused once the agent restarts in a moment to finish its upgrade (#1800): its words show as
  // a notice to answer again once it's back, not as a failure, and the note and Approve stay.
  const restarting = "This agent is restarting in a moment to finish its upgrade. Answer again once it's back: it asks you again then.";
  refusal = Object.assign(new Error(restarting), { status: 503, body: { error: restarting, restarting: true } });
  find(other, (n) => n.tag === "textarea").value = "Not yet";
  await button(other, "Approve").click();
  const error = find(other, (n) => classes(n).includes("form-error"));
  const notice = find(error, (n) => classes(n).includes("restarting-notice"));
  assert.ok(notice, "a notice, not an error");
  assert.equal(error.textContent, restarting);
  assert.equal(find(other, (n) => n.tag === "textarea").value, "Not yet");
  assert.equal(button(other, "Approve").disabled, undefined);
  assert.equal(button(other, "Approve").getAttribute("aria-disabled"), null);
  assert.equal(toasts.length, 3, "not answered");
  // A retry after a refusal sends the same key: the agent can tell it from a new answer.
  const refusedKey = keys.at(-1);
  // Another refusal is an error again.
  refusal = Object.assign(new Error("there is no open approval request 42"), { status: 400, body: {} });
  await button(other, "Approve").click();
  assert.equal(keys.at(-1), refusedKey);
  assert.equal(find(error, (n) => classes(n).includes("restarting-notice")), undefined);
  assert.equal(error.textContent, "there is no open approval request 42");
  console.log("ok: a peer's approval request waits in Approvals, answered with Approve or Decline");
}

async function auditCases() {
  const nodes = { "#audit-panel": new Node("section"), "#audit-list": new Node("ul"), "#audit-count": new Node("span") };
  const entries = [{
    ts_ms: NOW, peer_approval: "approved", requester: "boss", pull: PR, mode: "auto", head: "abc123",
    url: `${PR}#pullrequestreview-21`, login: "belton",
    peer_approval_text: `Approved ${PR} for boss automatically, as belton`,
  }, {
    ts_ms: NOW, peer_approval: "declined", requester: "boss", pull: PR, mode: "auto", head: "abc123",
    condition: 5, reason: ".github/workflows/ci.yml is never approved",
    peer_approval_text: `Declined approving ${PR} for boss: paths and size (condition 5): .github/workflows/ci.yml is never approved`,
  }];
  const loadAudit = Object.assign(loadApp({}), {
    Node, document,
    api: async () => ({ enabled: true, entries }),
    $: (sel) => nodes[sel],
    stamp: (ms) => `at ${ms}`,
    externalLink: (href, text, label) => {
      const a = new Node("a", text);
      Object.assign(a.attrs, { href, "aria-label": label });
      return a;
    },
  }).loadAudit;
  await loadAudit();
  const items = nodes["#audit-list"].children;
  assert.equal(items.length, 2);
  assert.ok(items.every((i) => classes(i).includes("audit-item")));
  assert.equal(items[0].textContent, `${entries[0].peer_approval_text}at ${NOW} · approval`);
  const link = find(items[0], (n) => n.tag === "a");
  assert.equal(link.attrs.href, entries[0].url);
  // Named with what it shows in it.
  assert.equal(link.attrs["aria-label"], "The approval on GitHub, an approving review");
  assert.ok(link.attrs["aria-label"].includes(link.textContent));
  assert.equal(items[1].textContent, `${entries[1].peer_approval_text}at ${NOW}`, "a decline has no link");
  assert.ok(classes(items[1]).includes("declined"));
  console.log("ok: the audit log records each approval and decline this agent did for a peer");
}

const cases = { card: cardCases, badge: badgeCases, approvals: approvalsCases, audit: auditCases };
Promise.resolve(cases[part]()).catch((err) => {
  console.error(err);
  process.exit(1);
});
