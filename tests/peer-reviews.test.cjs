// Cases for peers that review pull requests (#1127), run by tests/ui.rs on ui/app.js's own
// functions:
//
//   node tests/peer-reviews.test.cjs <card|badge|audit|models|requesters|repositories|retry|edit>
//
// card:  a running pull request step's card has a line per reviewing peer: "belton-devbox
//   reviewing (claude-opus-5.5, code-review), 3 min", then what it posted with a link to its
//   review, a re-review's round, or why it couldn't.
// badge: the Peers card badges a peer that reviews pull requests for this agent, with what it
//   reviews, how and as whom in its title. Its Details say for each repository it offers to
//   review (#4770) that it does, or that it can't yet and what is missing, as text.
// audit: the reviewing peer's audit log shows each review it did, in words, with its link.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const PARTS = ["card", "badge", "audit", "models", "requesters", "repositories", "retry", "edit"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: peer-reviews.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(path.dirname(__dirname), "ui");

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

  // It went away before it checked a later head (#4770): the step waits for it, which isn't a failure.
  const [away] = lines(step([{ ...reviewing, state: "away", round: 1 }]));
  assert.equal(away.textContent,
    "waiting for belton-devbox, which isn't connected, to check what changed since its review · re-review 1");
  assert.ok(!classes(away).includes("warn-text"));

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
  // Each link's name has what it shows in it: its review, or the pull request Copilot reviews.
  assert.deepEqual(links.map((l) => [l.text, l.label]), [
    ["review", "belton-devbox's review on GitHub"], ["review", "carol-agent's review on GitHub"],
    ["pull request", "pull request on GitHub, where Copilot reviews it"],
  ]);
  for (const l of links) assert.ok(l.label.includes(l.text), `"${l.label}" says "${l.text}"`);
  assert.ok(!findAll(changes, (n) => /approv/i.test(n.text)).length, "a peer's review never approves");

  // It posted its review but couldn't tell whether a fix is right (#5216): the line says so.
  const [unchecked] = lines(step([{ ...reviewing, state: "commented", url, round: 1,
    error: "the fix at src/lib.rs:667 wasn't checked: No helper shown." }]));
  assert.equal(unchecked.textContent, "belton-devbox reviewed (claude-opus-5.5, code-review): commented · re-review 1 · " +
    "the fix at src/lib.rs:667 wasn't checked: No helper shown. · review");

  // It couldn't, or wouldn't: why, as a warning.
  const [failed, refused] = lines(step([
    { ...reviewing, state: "failed", error: "the model run timed out" },
    { peer: "erin-agent", state: "refused", engine: "code-review", since_ms: NOW,
      error: "it doesn't review ada/app's pull requests for boss" },
  ]));
  assert.equal(failed.textContent, "belton-devbox couldn't review (claude-opus-5.5, code-review): the model run timed out");
  assert.equal(refused.textContent, "erin-agent didn't review: it doesn't review ada/app's pull requests for boss");
  for (const n of [failed, refused]) assert.ok(classes(n).includes("warn-text"));

  // Not asked, as its machine isn't company-managed and the repository is a work one (#2311):
  // why, as placement says it.
  const [skipped] = lines(step([{ peer: "belton-devbox-ai", state: "skipped", engine: "", since_ms: NOW,
    error: "a personal machine; work repositories stay on managed machines" }]));
  assert.equal(skipped.textContent,
    "belton-devbox-ai skipped: a personal machine; work repositories stay on managed machines");
  assert.ok(!classes(skipped).includes("warn-text"), "a skip isn't a failure");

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

  // An older agent's state has no review_offers (#4770), and a peer may offer none: no line.
  const offers = (name) => card(name).querySelectorAll(".peer-details .peer-review-offers li");
  const blocked = (name) => card(name).querySelector(".peer-meta .peer-review-blocked");
  assert.equal(offers("belton-devbox").length, 0);
  assert.equal(blocked("belton-devbox"), null);
  state.peers[1].review_offers = [];
  vm.runInContext("renderPeers()", sandbox);
  assert.equal(card("builder").querySelector(".peer-review-offers"), null);

  // Each repository: reviewed, or not yet and why. What the peer names stays text.
  const missing = "builder hasn't proven its GitHub account: run <b>proofkin peers verify</b> there.";
  state.peers[1].review_offers = [
    { repo: "ada/app", usable: true, missing: null },
    { repo: "ada/<img src=x>", usable: false, missing },
  ];
  vm.runInContext("renderPeers()", sandbox);
  assert.deepEqual(offers("builder").map((n) => n.textContent), [
    "Reviews pull requests of ada/app",
    `Can't review pull requests of ada/<img src=x> yet: ${missing}`,
  ]);
  assert.deepEqual(offers("builder").map((n) => n.className.includes("warn-text")), [false, true]);
  assert.equal(card("builder").querySelectorAll("img, b").length, 0, "a peer's text is never markup");
  assert.equal(blocked("builder").textContent, " · can't review some pull requests yet", "said without opening Details");

  // Once nothing is missing, the card says so without a reload.
  state.peers[1].review_offers = [{ repo: "ada/app", usable: true, missing: null }];
  vm.runInContext("renderPeers()", sandbox);
  assert.equal(offers("builder").length, 1);
  assert.equal(blocked("builder"), null);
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
  assert.ok(items.every((i) => i.className === "audit-item"));
  assert.equal(items[0].textContent, `${entries[0].peer_review_text}at ${NOW} · review`);
  const link = find(items[0], (n) => n.tag === "a");
  assert.equal(link.attrs.href, entries[0].review_url);
  assert.equal(link.attrs["aria-label"], "The review on GitHub");
  assert.equal(items[1].textContent, `${entries[1].peer_review_text}at ${NOW}`, "no review, no link");
  console.log("ok: the audit log records each review this agent did for a peer, with its link");
}

async function reviewForm() {
  const { document, Node, $, mount, fire } = require("./fake-page.cjs");
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  mount(index, "section", 'class="settings-page" id="settings"');
  mount(index, "section", 'class="card" aria-labelledby="peers-h"');
  const week = 7 * 24 * 60 * MIN;
  const trusted = [
    { name: "recent", id: "a1", away_since_ms: NOW - week + 1 },
    { name: "long-away", id: "b2", away_since_ms: NOW - week - 1 },
    { name: "online", id: "c3", connected: true },
    { name: "unknown", id: "d4", away_since_ms: null },
  ];
  const me = {
    providers: ["copilot", "claude"], models: { copilot: { default: "standard" } },
    offers: { copilot: [{ id: "standard" }, { id: "fast", multiplier: 2 }], claude: [{ id: "other-provider" }] },
    // As without --serve: the folders come from the reviews' own data.
    shares: [],
  };
  const github = { account: { host: "github.com" }, repos: [
    { name: "app", slug: "org/app" }, { name: "copy", slug: "Org/App" },
    { name: "lib", slug: "org/library" }, { name: "site", slug: "Org/Site" },
  ].map((r) => ({ ...r, host: "github.com" })) };
  const state = { me, trusted, peers: [trusted[2]], tasks: [] };
  const info = {
    serving: true, login: "bot", peers: trusted.map((p) => p.name),
    folders: [...github.repos.map((r) => r.name), "unlinked"],
    folder_access: { app: "workspace-write", copy: "read-only", lib: "full", site: "read-only", unlinked: "full" },
    offers: [{ repo: "org/site", folder: false, requesters: ["recent"], engine: "skill:code-review",
      engine_label: "code-review", model: "retired" }],
  };
  const posts = [];
  const failures = new Map();
  const page = loadApp({ document, Node, state, github, Date: class extends Date { static now() { return NOW; } } },
    statement("const ACCESS_SHORT ="),
    statement("let peerReviews ="), statement("let savingPeerReviews"), statement("const PEER_REVIEW_HOW"),
    statement("const peerPausePending"));
  for (const file of ["models.js", "menu.js", "settings.js"]) {
    vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), page, { filename: file });
  }
  const appApi = page.api;
  Object.assign(page, {
    api: async (path, options) => {
      assert.equal(path, "/api/reviews");
      if (options?.method === "POST") {
        const body = JSON.parse(options.body);
        posts.push(body);
        if (failures.has(body.repo)) throw Object.assign(new Error(failures.get(body.repo)), { status: 400 });
        const offer = info.offers.find((o) => o.repo === body.repo);
        if (!offer) info.offers.push({ ...body, folder: !body.repo.includes("/"), engine_label: body.engine });
        else if (body.model !== undefined) offer.model = body.model || null;
      }
      return structuredClone(info);
    },
    stamp: (ms) => `at ${ms}`, toast() {}, settingReaders: () => ({}),
    deferWhileMenuOpen: () => false, drawPeerList() {}, hideResolvedRefusals() {},
    renderTaskOptions() {}, syncEditorModels() {}, avatar: () => null, icon: () => null, ICONS: {},
  });
  const field = (id) => $(`#peer-reviews-${id}`);
  const box = (name) => field("peers").querySelectorAll("input").find((i) => i.value === name);
  const folder = (name) => field("folders").querySelector(`input[value="${name}"]`);
  const edit = (repo) => fire(field("list").querySelector(`button[aria-label="Edit reviews for ${repo}"]`), "click");
  // Get started can read reviews and a peers event can arrive before Settings first opens.
  page.whenSettingsReady(page.initPeerReviews);
  await page.loadPeerReviews();
  page.renderPeers();
  assert.equal(field("form"), null);
  page.settingsApply("#settings/agent");
  field("form").reset = () => {
    for (const input of field("form").querySelectorAll("input")) {
      if (input.getAttribute("type") === "checkbox") input.checked = input.hasAttribute("checked");
      else input.value = "";
    }
    for (const option of field("form").querySelectorAll("option")) option.selected = option.hasAttribute("selected");
  };
  return { page, state, info, document, field, box, folder, edit, fire, posts, failures, appApi };
}

async function modelCases() {
  const { page, state, info, document, field, box, folder, edit, fire, posts } = await reviewForm();
  const model = field("model");
  assert.equal(model.localName, "select");
  assert.deepEqual(model.querySelectorAll("option").map((o) => [o.value, o.textContent]), [
    ["", "Default (this agent's default: standard)"],     ["fast", "fast · 2x"], ["*other*", "Another model…"],
  ]);
  folder("app").checked = box("online").checked = true;
  await fire(field("form"), "submit");
  assert.deepEqual(posts[0], { repo: "app", requesters: ["online"], on: true, engine: "skill:code-review" });
  await edit("app");
  box("online").checked = true;
  model.value = "fast";
  await fire(model, "change");
  await fire(field("form"), "submit");
  assert.equal(posts[1].model, "fast");
  await edit("org/site");
  box("online").checked = true;
  assert.equal(model.value, "retired");
  assert.match(model.querySelector('option[value="retired"]').textContent, /not offered now/);
  field("engine").value = "copilot-review";
  await fire(field("engine"), "change");
  assert.equal(field("model-field").hidden, true);
  field("engine").value = "code-review";
  await fire(field("engine"), "change");
  assert.equal(model.value, "retired");
  await fire(field("form"), "submit");
  assert.equal(posts[2].model, "retired");
  await edit("app");
  assert.equal(model.value, "fast");
  model.focus();
  const fast = model.querySelector('option[value="fast"]');
  await page.loadPeerReviews();
  assert.equal(document.activeElement, model);
  assert.equal(model.querySelector('option[value="fast"]'), fast, "an unchanged menu stays open");
  model.value = "";
  await fire(model, "change");
  box("online").checked = true;
  await fire(field("form"), "submit");
  assert.equal(posts[3].model, "", "Default explicitly clears the model saved on the offer");
  await edit("app");
  assert.equal(model.value, "");
  model.value = "fast";
  state.me.models.copilot.allowed = ["standard", "fast"];
  state.me.offers.copilot.pop();
  page.renderPeerReviews();
  assert.equal(model.value, "fast");
  assert.match(model.querySelector('option[value="fast"]').textContent, /not offered now/);
  state.me.offers.copilot = [{ id: "<b>model</b>" }];
  state.me.models.copilot.allowed = [];
  page.renderPeerReviews();
  assert.match(model.textContent, /<b>model<\/b>/);
  assert.equal(model.querySelector("b"), null);

  // Claude doesn't list its models: any may be named, and a saved one isn't called unavailable.
  await fire(field("cancel"), "click");
  Object.assign(state.me, { providers: ["claude"], models: { claude: { default: "opus" } }, offers: {} });
  info.offers.find((o) => o.repo === "org/site").model = "sonnet";
  await page.loadPeerReviews();
  const options = () => model.querySelectorAll("option").map((o) => o.textContent);
  assert.deepEqual(options(), ["Default (this agent's default: opus)", "Another model…"]);
  await edit("org/site");
  assert.equal(model.value, "sonnet");
  assert.deepEqual(options(), ["Default (this agent's default: opus)", "sonnet", "Another model…"]);
  assert.ok(field("model-name-field").hidden);
  box("online").checked = true;
  model.value = "*other*";
  await fire(model, "change");
  assert.ok(!field("model-name-field").hidden);
  assert.equal(document.activeElement, field("model-name"));
  await fire(field("form"), "submit");
  assert.equal(posts.length, 4, "a missing name must not clear the saved model");
  assert.match(field("model-name-problem").textContent, /Name the model/);
  field("model-name").value = " haiku ";
  await page.loadPeerReviews();
  assert.deepEqual([model.value, field("model-name").value], ["*other*", " haiku "], "a refresh keeps the name");
  await fire(field("form"), "submit");
  assert.equal(posts[4].model, "haiku");
  assert.ok(field("model-name-field").hidden);
  await edit("org/site");
  assert.equal(model.value, "haiku");
  model.value = "*other*";
  await fire(model, "change");
  field("model-name").value = "sonnet";
  assert.equal(document.activeElement, field("model-name"));
  state.me.models.claude.allowed = ["opus"];
  page.renderPeerReviews();
  assert.ok(field("model-name-field").hidden);
  assert.equal(document.activeElement, model, "the hidden name hands its focus to the list");
  assert.deepEqual(options(), ["Default (this agent's default: opus)", "sonnet (not offered now)"]);
  assert.equal(model.value, "sonnet", "a new limit doesn't turn a typed name into Default");
  console.log("ok: reviews save the chosen model, omit Default and keep unavailable choices");
}

async function requesterCases() {
  const { page, state, document, field, box, folder, fire, posts } = await reviewForm();
  const list = field("peers");
  const names = () => list.querySelectorAll("input").map((i) => i.value);
  const status = (name) => box(name).closest("label").textContent;
  assert.deepEqual(names(), ["online", "recent", "long-away", "unknown"]);
  assert.match(list.textContent, /online.*Connected.*Not connected.*recent/);
  assert.ok(status("recent").includes(`Away since at ${state.trusted[0].away_since_ms}`));
  assert.match(status("long-away"), /Not seen for over 7 days/);
  assert.doesNotMatch(status("unknown"), /since|7 days/);
  const link = list.querySelector("a");
  assert.equal(link.getAttribute("href"), "#settings/peers/b2");
  assert.equal(list.querySelectorAll("a").length, 1);
  folder("app").checked = true;
  field("model").value = "fast";
  box("online").checked = box("recent").checked = true;
  box("recent").focus();
  state.peers = [state.trusted[0]];
  state.trusted[0].connected = true;
  state.trusted[2].connected = false;
  page.renderPeers();
  assert.deepEqual(names(), ["recent", "long-away", "online", "unknown"]);
  assert.equal(document.activeElement, box("recent"));
  assert.equal(box("recent").checked, true);
  assert.equal(box("online").checked, true);
  assert.equal(field("model").value, "fast");
  await fire(field("form"), "submit");
  assert.deepEqual(posts[0].requesters, ["recent", "online"]);
  page.settingsApply(link.getAttribute("href"));
  assert.equal(document.activeElement.closest("#trust-list .peer").querySelector(".name").textContent, "long-away");
  assert.match(document.activeElement.textContent, /Offline/, "the allowlist keeps its original wording");
  page.renderPeers();
  assert.equal(document.activeElement, document.getElementById("trust-peer-b2"));
  page.settingsApply("#settings/agent");
  list.querySelector("a").focus();
  state.peers.push(state.trusted[1]);
  state.trusted[1].connected = true;
  page.renderPeers();
  assert.equal(list.querySelector("a"), null);
  assert.equal(document.activeElement, box("long-away"), "when the focused link disappears, focus stays with its peer");
  state.peerNames = { online: "<b>online</b>" };
  page.renderPeers();
  assert.match(status("online"), /<b>online<\/b>/);
  assert.equal(list.querySelector("b"), null);
  console.log("ok: Review for groups peers by connection, links long absences and keeps choices and focus");
}

async function repositoryCases() {
  const { page, info, document, field, box, folder, fire, posts } = await reviewForm();
  const group = field("repo");
  assert.equal(group.localName, "fieldset");
  assert.equal(group.querySelector("legend").textContent, "Repository");
  assert.equal(group.querySelector("datalist"), null);
  assert.equal(folder("unlinked"), null);
  assert.match(folder("app").closest("label").textContent, /app \(Edit files, org\/app\)/);
  assert.match(folder("copy").closest("label").textContent, /copy \(Read only, Org\/App\)/);
  assert.match(folder("lib").closest("label").textContent, /lib \(Full, org\/library\)/);
  assert.match(folder("site").closest("label").textContent, /already review/i);
  assert.ok(folder("site").disabled, "the diff-only offer covers this linked repository");
  box("online").checked = box("recent").checked = true;
  await fire(field("form"), "submit");
  assert.deepEqual(posts, []);
  assert.match(field("repo-problem").textContent, /choose.*repository/i);
  assert.equal(document.activeElement, group);

  // The fake page doesn't perform native Space activation. Supply its default only
  // for a focusable checkbox whose key wasn't intercepted.
  async function space(name) {
    const input = folder(name);
    assert.ok(input.matches('input[type="checkbox"]:not([disabled])'));
    assert.notEqual(input.getAttribute("tabindex"), "-1");
    input.focus();
    assert.ok(!(await fire(document.activeElement, "keydown", { key: " " })).defaultPrevented);
    input.checked = !input.checked;
    await fire(input, "change");
  }
  await space("copy");
  assert.equal(field("repo-problem"), null);
  await space("app");
  assert.ok(folder("app").checked && !folder("copy").checked, "one folder per repository");
  await space("lib");
  const github = page.github;
  page.github = null;
  page.renderPeerReviews();
  assert.ok(folder("app").checked && folder("lib").checked);
  assert.equal(document.activeElement, folder("lib"));
  assert.match(folder("lib").closest("label").textContent, /Link unavailable/);
  await fire(field("form"), "submit");
  assert.deepEqual(posts, [], "missing link metadata cannot produce a partial or misdirected save");
  page.github = github;
  folder("lib").focus();
  page.renderPeerReviewFolders();
  assert.equal(document.activeElement, folder("lib"));
  field("engine").value = "agent";
  field("name").value = "security";
  field("model").value = "fast";
  field("approve").value = "ask";
  field("max-lines").value = "200";
  await fire(field("form"), "submit");
  assert.deepEqual(posts, ["app", "lib"].map((repo) => ({
    repo, requesters: ["online", "recent"], on: true, engine: "agent:security", model: "fast",
    approve: "ask", max_lines: 200,
  })));
  assert.ok(folder("app").disabled && folder("copy").disabled && folder("lib").disabled);
  assert.equal(group.querySelectorAll("input:checked").length, 0);
  const name = "<b>folder</b>";
  info.folder_access[name] = "full";
  github.repos.push({ name, slug: "org/extra", host: "github.com" });
  info.folders.push(name);
  await page.loadPeerReviews();
  assert.ok(field("folders").textContent.includes(name));
  assert.equal(field("folders").querySelector("b"), null);

  // A reviewed folder on Azure DevOps can't be one of GitHub's: it doesn't block a save.
  github.repos.push({ name: "boards", slug: "acme/shop/_git/web", host: "dev.azure.com" },
    { name: "web", slug: "org/web", host: "github.com" });
  info.folders.push("boards", "web");
  info.folder_access.web = info.folder_access.boards = "full";
  info.offers.push({ repo: "boards", folder: true, requesters: ["recent"], engine: "skill:code-review",
    engine_label: "code-review" });
  await page.loadPeerReviews();
  page.github = null;
  field("other").value = "org/typed";
  box("online").checked = true;
  await fire(field("form"), "submit");
  assert.match(field("other-problem").textContent, /until the linked repositories load/);
  assert.equal(posts.length, 2);
  page.github = github;
  page.renderPeerReviewFolders();
  folder("web").checked = true;
  await fire(field("form"), "submit");
  assert.deepEqual(posts.slice(2).map((p) => p.repo), ["web", "org/typed"]);

  // The agent ignores case in an offer's name: a second folder would change the first's offer.
  github.repos.push({ name: "zed", slug: "org/zed", host: "github.com" },
    { name: "Tool", slug: "org/tool-one", host: "github.com" }, { name: "tool", slug: "org/tool-two", host: "github.com" });
  info.folders.push("zed", "Tool", "tool");
  await page.loadPeerReviews();
  folder("Tool").checked = folder("tool").checked = box("online").checked = true;
  await fire(field("form"), "submit");
  assert.equal(posts.length, 4, "neither of two chosen folders that clash is saved");
  assert.match(field("repo-problem").textContent, /both Tool and tool: .*only in capitals/);
  folder("tool").checked = false;
  await fire(field("form"), "submit");
  assert.equal(posts[4].repo, "Tool");
  folder("tool").checked = box("online").checked = true;
  await fire(field("form"), "submit");
  assert.equal(posts.length, 5, "a folder that clashes with a saved offer isn't saved");
  assert.match(field("repo-problem").textContent, /both Tool and tool/);

  // Another client adds the clashing offer while this save runs.
  const saved = info.offers.find((o) => o.repo === "Tool");
  info.offers = info.offers.filter((o) => o !== saved);
  await page.loadPeerReviews();
  const { api } = page;
  page.api = (path, options) => {
    if (options?.method === "POST") info.offers.push(saved);
    return api(path, options);
  };
  folder("zed").checked = true;
  await fire(field("form"), "submit");
  assert.deepEqual(posts.slice(5).map((p) => p.repo), ["zed"]);
  assert.match(field("error").textContent, /Saved: zed .*Not saved: Can't review both Tool and tool/);
  console.log("ok: Repository validates, supports Space and saves one offer per linked repository");
}

async function retryCases() {
  const { page, info, document, field, folder, box, failures, fire, posts } = await reviewForm();
  const other = field("other");
  assert.match(other.closest("label").textContent, /Another repository \(owner\/repo\), diff only/);
  folder("app").checked = box("online").checked = true;
  field("model").value = "fast";
  other.value = "  org/tools  ";
  failures.set("app", "folder is unavailable");
  other.focus();
  await fire(field("form"), "submit");
  assert.equal(document.activeElement, field("save"), "Enter in a field that saving disables keeps the focus");
  assert.deepEqual(posts.map((p) => p.repo), ["app", "org/tools"]);
  const api = page.api;
  page.api = async () => { throw new Error("Could not refresh"); };
  await page.loadPeerReviews();
  assert.match(field("load-error").textContent, /Could not refresh/);
  assert.match(field("error").textContent, /Saved: org\/tools/);
  page.api = api;
  await page.loadPeerReviews();
  assert.equal(field("load-error").textContent, "");
  assert.match(field("error").textContent, /Saved: org\/tools/);
  assert.match(field("error").textContent, /Not saved: .*org\/app.*folder is unavailable/);
  assert.equal(other.value, "");
  assert.ok(folder("app").checked && box("online").checked);
  failures.clear();
  await fire(field("form"), "submit");
  assert.deepEqual(posts.slice(2), [posts[0]]);
  assert.equal(field("error").textContent, "");

  folder("lib").checked = box("online").checked = true;
  other.value = "org/docs";
  failures.set(other.value, "not found");
  await fire(field("form"), "submit");
  assert.match(field("error").textContent, /Saved: .*org\/library.*Not saved: org\/docs.*not found/s);
  assert.ok(!folder("lib").checked && folder("lib").disabled);
  assert.equal(other.value, "org/docs");
  failures.clear();
  await fire(field("form"), "submit");
  assert.deepEqual(posts.slice(3).map((p) => p.repo), ["lib", "org/docs", "org/docs"]);
  page.api = async (path, options) => {
    const reply = await api(path, options);
    if (options?.method === "POST") throw new Error("Reply lost");
    return reply;
  };
  box("online").checked = true;
  other.value = "org/extra";
  await fire(field("form"), "submit");
  assert.match(field("error").textContent, /Reply lost/);
  page.api = api;
  await fire(field("form"), "submit");
  assert.match(field("error").textContent, /Already reviewing org\/extra/);
  assert.equal(posts.filter((p) => p.repo === "org/extra").length, 1);

  // The first reply is lost, though its offer was saved; the second reply lists both.
  await fire(field("cancel"), "click");
  page.github.repos.push({ name: "web", slug: "org/web", host: "github.com" });
  info.folders.push("web");
  info.folder_access.web = "full";
  await page.loadPeerReviews();
  page.api = async (path, options) => {
    const reply = await api(path, options);
    if (options?.method === "POST" && JSON.parse(options.body).repo === "web") throw new Error("Reply lost.");
    return reply;
  };
  folder("web").checked = box("online").checked = true;
  other.value = "org/last";
  await fire(field("form"), "submit");
  assert.equal(field("error").textContent,
    "Saved: org/last. Not confirmed, check the existing reviews before trying again: web (org/web): Reply lost.");
  assert.ok(folder("web").disabled, "the later reply shows it as reviewed");
  console.log("ok: partial saves name each outcome and retry only the failed folder or typed repository");
}

async function editCases() {
  const { page, info, document, field, folder, box, edit, fire, posts, appApi } = await reviewForm();
  field("list").querySelector("button").focus();
  info.offers[0].requesters.push("online");
  await page.loadPeerReviews();
  assert.equal(document.activeElement, field("list").querySelector("button"), "Edit keeps focus on a changed row");
  box("online").checked = true;
  field("other").value = "ORG/site";
  await fire(field("form"), "submit");
  assert.deepEqual(posts, []);
  assert.match(field("other-problem").textContent, /already review/i);
  folder("app").checked = true;
  field("other").value = "Org/App";
  await fire(field("form"), "submit");
  assert.deepEqual(posts, [], "a linked folder and its diff-only form are mutually exclusive");
  await edit("org/site");
  assert.match(field("editing").textContent, /org\/site/);
  assert.ok(field("choices").hidden);
  box("online").checked = true;
  await fire(field("form"), "submit");
  assert.deepEqual(posts, [{
    repo: "org/site", on: true, requesters: ["online"], engine: "skill:code-review", model: "retired",
  }]);
  assert.ok(!field("choices").hidden);
  folder("app").checked = box("online").checked = true;
  await fire(field("form"), "submit");
  field("other").value = "ORG/App";
  box("online").checked = true;
  await fire(field("form"), "submit");
  assert.equal(posts.length, 2, "typing the slug cannot duplicate a folder offer");
  const github = page.github;
  page.github = null;
  page.renderPeerReviews();
  await fire(field("form"), "submit");
  assert.equal(posts.length, 2, "a folder offer cannot be checked against typed names until GitHub loads");
  assert.match(field("other-problem").textContent, /linked repositories/i);
  page.github = github;
  page.renderPeerReviewFolders();
  assert.ok(folder("copy").disabled);
  await edit("app");
  await fire(field("cancel"), "click");
  assert.ok(!field("choices").hidden && field("editing").hidden);

  // Two tools events overlap. An old read must not undo a more recent offer.
  const api = page.api;
  const pending = [];
  page.api = () => new Promise((resolve) => pending.push(resolve));
  const older = page.loadPeerReviews();
  const newer = page.loadPeerReviews();
  page.api = api;
  pending[0](structuredClone(info));
  await older;
  info.offers.push({ repo: "org/library", folder: false, requesters: ["recent"], engine: "skill:code-review",
    engine_label: "code-review" });
  pending[1](structuredClone(info));
  await newer;
  assert.ok(folder("lib").disabled, "the older reply must not prevent the newer offer from showing");

  // Another client's change comes after the last POST's reply was made, and its read overlaps
  // the save: it shows once the save ends, whether that read ends during the save or after it.
  const elsewhere = (repo) => info.offers.push({ repo, folder: false, requesters: ["recent"],
    engine: "skill:code-review", engine_label: "code-review" });
  page.api = async (path, options) => {
    const reply = await api(path, options);
    if (options?.method === "POST") {
      elsewhere("org/during");
      await page.loadPeerReviews();
    }
    return reply;
  };
  box("online").checked = true;
  field("other").value = "org/mine";
  await fire(field("form"), "submit");
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(field("list").textContent.includes("org/mine"));
  assert.ok(field("list").textContent.includes("org/during"));

  let release;
  page.api = async (path, options) => {
    const reply = await api(path, options);
    if (!options && !release) await new Promise((resolve) => { release = resolve; });
    return reply;
  };
  const slow = page.loadPeerReviews();
  await new Promise((resolve) => setImmediate(resolve));
  box("online").checked = true;
  field("other").value = "org/second";
  await fire(field("form"), "submit");
  elsewhere("org/after");
  release();
  await slow;
  assert.ok(field("list").textContent.includes("org/second"));
  assert.ok(field("list").textContent.includes("org/after"));

  // While the page loads, api() shares reads: the one after the save must not get the answer of
  // a read made during it, before the agent saved the offer.
  Object.assign(page, {
    api: appApi, signIn: null, authLost: false, token: "token",
    limitedFetch: async (path, options) => {
      const post = options.method === "POST";
      if (post) await page.loadPeerReviews();
      const body = await api(path, post ? options : undefined);
      return { ok: true, status: 200, json: async () => body };
    },
  });
  page.beginLoad();
  box("online").checked = true;
  field("other").value = "org/loading";
  await fire(field("form"), "submit");
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(field("list").textContent.includes("org/loading"), "a shared read doesn't undo the save");
  console.log("ok: a saved offer is edited alone, not duplicated via its slug or another folder");
}

const cases = { card: cardCases, badge: badgeCases, audit: auditCases, models: modelCases, requesters: requesterCases,
  repositories: repositoryCases, retry: retryCases, edit: editCases };
Promise.resolve(cases[part]()).catch((err) => {
  console.error(err);
  process.exit(1);
});
