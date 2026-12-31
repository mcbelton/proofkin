// A pull request step's card names the base branch's merge rules its pull request doesn't meet
// yet, GitHub's and Azure Repos', with links to the unresolved conversations, the approvals and
// code owners still needed, GitHub's merge queue, and the merge method the boss uses (#2496).
const assert = require("node:assert/strict");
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
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
}

const card = vm.runInContext(
  [statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds ="),
    "taskNode"].join(eol), Object.assign(loadApp({}), {
    Node,
    state: { tasks: [], runs: [] }, openPlans: new Map(),
    document: {
      createElement: (tag) => new Node(tag),
      createTextNode: (text) => new Node(null, text),
    },
    stamp: (ms) => `at ${ms}`, duration: () => "1 h", fromNow: () => "now", providerLabel: () => "Copilot",
    promptNode: () => null, reviewText: () => "",
    resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
    planResumeParts: () => ({ actions: [], line: null }),
    externalLink: (href, text, label = text) => Object.assign(new Node("a", text), { attrs: { href, "aria-label": label } }),
    renderMarkdown: (text) => new Node("markdown", text),
  }));

const all = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => all(c, test))];
const byClass = (node, name) => all(node, (n) => n.className?.split(" ").includes(name))[0];
const url = "https://github.com/acme/app/pull/7";
const step = (progress, more = {}) => ({
  id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
  pull_request: true, started_ms: 1, status: "running", progress, ...more,
});
const waiting = (reasons, more = {}) => ({
  phase: "pull_request", waiting: "person",
  text: `pull request #7: waiting for ${reasons.join("; ")} (${url})`, ...more,
});

// GitHub blocks the merge: the card names each rule instead of GitHub's required reviews or
// checks, the conversations linked, and the method the boss merges with.
const conversation = (path) => ({ url: `${url}#${path}`, label: path });
const rules = [
  { text: "2 unresolved conversations", links: [conversation("README.md:1"), conversation("src/lib.rs:4")] },
  { text: "writer to resolve 1 conversation", links: [conversation("src/a.rs:9")] },
  { text: "required check `test-windows` hasn't started: `.github/workflows/windows.yml` runs it when " +
    "the pull request has the `windows` label (add it to the folder's `pr_labels:`)" },
  { text: "needs signed commits" },
];
const blocked = card(step(waiting(rules.map((r) => r.text), {
  merge_rules: rules,
  merge_method: "squash",
  approvals: { required: 2, approved: ["carol"], decision: "REVIEW_REQUIRED", ready: false,
    paths: [{ pattern: "src/", owners: ["alice"] }] },
})));
assert.ok(!blocked.textContent.includes("GitHub's required reviews or checks"));
const line = byClass(blocked, "merge-rules");
assert.ok(line, "the card names the merge rules");
assert.equal(line.textContent,
  "Merge rules: 2 unresolved conversations (README.md:1, src/lib.rs:4) · writer to resolve 1 " +
  "conversation (src/a.rs:9) · required check `test-windows` hasn't started: " +
  "`.github/workflows/windows.yml` runs it when the pull request has the `windows` label (add it to " +
  "the folder's `pr_labels:`) · needs signed commits");
const links = all(line, (n) => n.tag === "a");
assert.deepEqual(links.map((a) => a.attrs.href), [`${url}#README.md:1`, `${url}#src/lib.rs:4`, `${url}#src/a.rs:9`]);
assert.deepEqual(links.map((a) => a.attrs["aria-label"]),
  ["README.md:1 on github.com", "src/lib.rs:4 on github.com", "src/a.rs:9 on github.com"]);
assert.equal(byClass(blocked, "approvals").textContent, "Approvals: 1 of 2 · src/: needs @alice");
assert.equal(byClass(blocked, "merge-method").textContent, "Merge method: squash");

// On Azure Repos: its policies, a conversation linked to Azure DevOps, and the merge type.
const azureUrl = "https://dev.azure.com/acme/app/_git/app/pullrequest/7?discussionId=3";
const azure = card(step(waiting(["1 unresolved conversation", "build validation `CI` is still running"], {
  merge_rules: [
    { text: "1 unresolved conversation", links: [{ url: azureUrl, label: "README.md:1" }] },
    { text: "build validation `CI` is still running" },
    { text: "required reviewer `Ada` to approve" },
  ],
  merge_method: "semi-linear merge",
})));
assert.equal(byClass(azure, "merge-rules").textContent,
  "Merge rules: 1 unresolved conversation (README.md:1) · build validation `CI` is still running · " +
  "required reviewer `Ada` to approve");
assert.equal(all(byClass(azure, "merge-rules"), (n) => n.tag === "a")[0].attrs["aria-label"],
  "README.md:1 on dev.azure.com");
assert.equal(byClass(azure, "merge-method").textContent, "Merge method: semi-linear merge");

// In GitHub's merge queue: the card says so, since when, and that the queue merges it.
const queued = card(step({
  phase: "pull_request", waiting: "merge",
  text: `pull request #7: ready to merge: boss merges it once it's green (${url})`,
  merge_queue: "in GitHub's merge queue", merge_queue_since_ms: 42, merge_method: "GitHub's merge queue",
}));
assert.equal(byClass(queued, "merge-queue").textContent, "in GitHub's merge queue");
assert.equal(byClass(queued, "merge-queue-since").textContent, "waiting since at 42");
assert.equal(byClass(queued, "merge-method").textContent, "Merge method: GitHub's merge queue");
assert.equal(byClass(queued, "merge-rules"), undefined, "no unmet rule: no rules line");

// No bypass: the card offers no button to merge past the rules.
for (const node of [blocked, azure, queued]) {
  assert.ok(!all(node, (n) => n.tag === "button").some((b) => /bypass/i.test(b.textContent)));
}

// No longer running: neither the rules nor the method.
const done = card(step(waiting(["needs signed commits"], {
  merge_rules: [{ text: "needs signed commits" }], merge_method: "squash",
}), { status: "done" }));
assert.equal(byClass(done, "merge-rules"), undefined);
assert.equal(byClass(done, "merge-method"), undefined);

console.log("ok: the step's card names the unmet merge rules, GitHub's merge queue and the merge method");
