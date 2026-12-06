// Cases for peers that review pull requests (#1127), run by tests/ui.rs on ui/app.js's own
// functions:
//
//   node tests/peer-reviews.test.cjs <card|badge|audit>
//
// card:  a running pull request step's card has a line per reviewing peer: "belton-devbox
//   reviewing (claude-opus-5.5, code-review), 3 min", then what it posted with a link to its
//   review, a re-review's round, or why it couldn't.
// badge: the Peers card badges a peer that reviews pull requests for this agent, with what it
//   reviews, how and as whom in its title.
// audit: the reviewing peer's audit log shows each review it did, in words, with its link.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const PARTS = ["card", "badge", "audit"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: peer-reviews.test.cjs <${PARTS.join("|")}>`);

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
  set textContent(text) { this.text = text; this.children = []; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; this.text = ""; }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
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

function cardCases() {
  const cardFunctions = ["el", "progressParts", "spanText", "progressTime", "progressTimeNode", "taskActivityNode",
    "shownStatus", "waitKind", "taskWait", "waitingTitle", "statusNode", "taskStatusText", "lastRoundNode",
    "approvalsNode", "reviewMinutes", "peerReviewNode", "stepRetryChoice", "stepRetryNode", "taskNode"];
  class FixedDate extends Date {
    static now() { return NOW; }
  }
  const links = [];
  const card = vm.runInNewContext(
    [constant("STATUS_TEXT"), constant("WAITING_ON"), "const openRounds = new Set();",
      ...cardFunctions.map(declaration), "taskNode"].join(eol), {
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
    });
  const step = (peer_reviews, more = {}) => ({
    id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
    pull_request: true, started_ms: 1, status: "running", progress: {
      phase: "pull_request", waiting: "github", text: "pull request #7: waiting for reviews", peer_reviews,
    }, ...more,
  });
  const lines = (t) => findAll(card(t), (n) => classes(n).includes("peer-review"));

  // Reviewing now: who, with what, for how long; the time it started in its title.
  const reviewing = { peer: "belton-devbox", state: "reviewing", engine: "code-review", model: "claude-opus-5.5",
    since_ms: NOW - 3 * MIN - 20000, round: 0 };
  const [line] = lines(step([reviewing]));
  assert.ok(line, "the card shows the peer's review");
  assert.equal(line.tag, "p");
  assert.ok(classes(line).includes("task-progress"));
  assert.equal(line.textContent, "belton-devbox reviewing (claude-opus-5.5, code-review), 3 min");
  assert.equal(line.attrs.title, `Since at ${reviewing.since_ms}`, "its start, through stamp()");
  assert.equal(lines(step([{ ...reviewing, since_ms: NOW - 20000 }]))[0].textContent,
    "belton-devbox reviewing (claude-opus-5.5, code-review), under a minute");

  // Done: what it posted, how many comments, and a link to its review; a re-review says its round.
  const url = "https://github.com/ada/app/pull/7#pullrequestreview-11";
  const [changes, commented, copilot] = lines(step([
    { ...reviewing, state: "changes_requested", url, findings: 2 },
    { peer: "carol-agent", state: "commented", engine: "security agent", since_ms: NOW, url, findings: 1, round: 2 },
    { peer: "dave-agent", state: "copilot_requested", engine: "Copilot code review", since_ms: NOW,
      url: "https://github.com/ada/app/pull/7" },
  ]));
  assert.equal(changes.textContent,
    "belton-devbox reviewed (claude-opus-5.5, code-review): changes requested, 2 comments · review");
  assert.equal(find(changes, (n) => n.tag === "a").attrs.href, url);
  assert.equal(commented.textContent, "carol-agent reviewed (security agent): commented, 1 comment · re-review 2 · review");
  assert.equal(copilot.textContent, "dave-agent asked GitHub's Copilot code review · pull request");
  assert.deepEqual(links.map((l) => l.label), ["belton-devbox's review on GitHub", "carol-agent's review on GitHub",
    "dave-agent's review on GitHub"]);
  assert.ok(!findAll(changes, (n) => /approv/i.test(n.text)).length, "a peer's review never approves");

  // It couldn't, or wouldn't: why, as a warning.
  const [failed, refused] = lines(step([
    { ...reviewing, state: "failed", error: "the model run timed out" },
    { peer: "erin-agent", state: "refused", engine: "code-review", since_ms: NOW,
      error: "it doesn't review ada/app's pull requests for boss" },
  ]));
  assert.equal(failed.textContent, "belton-devbox couldn't review (claude-opus-5.5, code-review): the model run timed out");
  assert.equal(refused.textContent, "erin-agent didn't review: it doesn't review ada/app's pull requests for boss");
  for (const n of [failed, refused]) assert.ok(classes(n).includes("warn-text"));

  // No reviews, or the step no longer runs: no line.
  assert.equal(lines(step(undefined)).length, 0);
  assert.equal(lines(step([])).length, 0);
  assert.equal(lines(step([reviewing], { status: "done" })).length, 0);
  assert.equal(lines(step([reviewing], { pull_request: false })).length, 0);
  console.log("ok: a pull request step's card shows each peer reviewing it, how long, and what it posted");
}

async function badgeCases() {
  const fake = require("./fake-page.cjs");
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const start = app.indexOf("const peerUpgradePending =");
  const end = app.indexOf("function resolvedRefusal(", start);
  assert.ok(start >= 0 && end > start, "app.js draws the connected peer cards");
  const el = /^function el\([\s\S]*?\r?\n\}\r?\n/m.exec(app);
  const dollar = /^const \$ = .*$/m.exec(app);
  fake.mount(index, "section", 'class="card" aria-labelledby="peers-h"');
  fake.mount(index, "section", 'class="card" aria-labelledby="trust-h"');
  const state = { me: { name: "release-boss" }, peers: [], trusted: [] };
  const sandbox = {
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
  };
  vm.createContext(sandbox);
  vm.runInContext(`"use strict";${eol}${dollar[0]}${eol}${el[0]}${eol}${app.slice(start, end)}`, sandbox, { filename: "app.js" });
  const hex = (c) => c.repeat(64);
  state.peers = [
    { id: hex("a"), short: "aaaa…aaaa", name: "belton-devbox", version: "0.40.0", capabilities: ["copilot"],
      reviews: [
        { host: "github.com", repo: "ada/app", engine: "code-review", model: "claude-opus-5.5", login: "belton",
          label: "code-review", checks: true },
        { host: "github.com", repo: "ada/site", engine: "Copilot code review", model: null, login: "belton",
          label: "Copilot code review", checks: false },
      ] },
    { id: hex("b"), short: "bbbb…bbbb", name: "builder", version: "0.40.0", capabilities: ["copilot"] },
  ];
  vm.runInContext("renderPeers()", sandbox);
  const card = (name) => fake.document.querySelectorAll("#peer-list li.peer")
    .find((c) => c.querySelector(".name").textContent === name);
  const badge = card("belton-devbox").querySelector(".peer-reviews");
  assert.ok(badge, "a peer that reviews has its badge");
  assert.ok(card("belton-devbox").querySelector(".peer-head").contains(badge), "on its compact card, by its name");
  assert.ok(badge.getAttribute("class").split(" ").includes("badge"));
  assert.equal(badge.textContent, "reviews PRs");
  assert.equal(badge.getAttribute("title"), "Reviews pull requests for this agent: ada/app (claude-opus-5.5, " +
    "code-review) as @belton, runs its checks; ada/site (Copilot code review) as @belton");
  assert.equal(card("builder").querySelector(".peer-reviews"), null, "a peer that doesn't review has none");
  console.log("ok: the Peers card badges a peer that reviews pull requests, with what and as whom");
}

async function auditCases() {
  const nodes = { "#audit-panel": new Node("section"), "#audit-list": new Node("ul"), "#audit-count": new Node("span") };
  const entries = [{
    ts_ms: NOW, peer_review: "changes_requested", requester: "boss", pull: "https://github.com/ada/app/pull/7",
    review_url: "https://github.com/ada/app/pull/7#pullrequestreview-11", engine: "skill:code-review",
    model: "claude-opus-5.5", findings: 2,
    peer_review_text: "Reviewed https://github.com/ada/app/pull/7 for boss (skill:code-review, claude-opus-5.5): changes requested, 2 comments",
  }, {
    ts_ms: NOW, peer_review: "refused", requester: "mallory", pull: "https://github.com/ada/app/pull/8",
    engine: "skill:code-review", error: "it doesn't review ada/app for mallory",
    peer_review_text: "Refused to review https://github.com/ada/app/pull/8 for mallory: it doesn't review ada/app for mallory",
  }];
  const loadAudit = vm.runInNewContext([declaration("el"), declaration("loadAudit"), "loadAudit"].join(eol), {
    Node, document,
    api: async () => ({ enabled: true, entries }),
    $: (sel) => nodes[sel],
    stamp: (ms) => `at ${ms}`,
    externalLink: (href, text, label) => {
      const a = new Node("a", text);
      Object.assign(a.attrs, { href, "aria-label": label });
      return a;
    },
  });
  await loadAudit();
  const items = nodes["#audit-list"].children;
  assert.equal(items.length, 2);
  assert.ok(items.every((i) => i.className === "audit-item"));
  assert.equal(items[0].textContent, `${entries[0].peer_review_text}at ${NOW} · review`);
  const link = find(items[0], (n) => n.tag === "a");
  assert.equal(link.attrs.href, entries[0].review_url);
  assert.equal(link.attrs["aria-label"], "The review on GitHub");
  assert.equal(items[1].textContent, `${entries[1].peer_review_text}at ${NOW}`, "no review, no link");
  console.log("ok: the audit log records each review this agent did for a peer, with its link");
}

const cases = { card: cardCases, badge: badgeCases, audit: auditCases };
Promise.resolve(cases[part]()).catch((err) => {
  console.error(err);
  process.exit(1);
});
