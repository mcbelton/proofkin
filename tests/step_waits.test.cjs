// A pull request step's card (taskNode in ui/app.js) says whether its peer works on it or it
// waits for something outside the peer (#713): the badge, the status line, the activity line
// only while a model works and "waiting since" while it waits, and its last round's report.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(path.join(path.dirname(__dirname), "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const declarations = ["el", "progressParts", "taskActivityNode", "shownStatus", "waitingTitle", "statusNode",
  "taskStatusText", "lastRoundNode", "stepRetryChoice", "stepRetryNode", "taskNode"].map((name) => {
  const start = `function ${name}(`;
  const body = app.split(start)[1];
  assert.ok(body, `app.js defines ${name}`);
  return start + body.split(eol + "}")[0] + eol + "}";
});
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
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
}
const card = vm.runInNewContext(
  [constant("STATUS_TEXT"), constant("WAITING_ON"), "const openRounds = new Set();", ...declarations, "taskNode"].join(eol), {
    Node,
    state: { runs: [] },
    document: {
      createElement: (tag) => new Node(tag),
      createTextNode: (text) => new Node(null, text),
    },
    stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
    promptNode: () => null, reviewText: () => "",
    externalLink: (href, text) => new Node("a", text),
    renderMarkdown: (text) => new Node("markdown", text),
  });

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const badge = (node) => byClass(node, "status");
const url = "https://github.com/acme/app/pull/711";
const step = (progress, more = {}) => card({
  id: 7, step: "open-pr", plan: 3, provider: "copilot", target: "belton-devbox:proofkin",
  pull_request: true, started_ms: 1, status: "running", progress, ...more,
});
const activity = { tool_calls: 3, files: ["src/ci.rs"], edits: 2, idle_secs: 4 };

// A CI fix's model at work: Running, its round and failed check named, and what the model does.
const fixing = step({
  phase: "running", activity,
  text: "CI fix 2 of 2 · attempt 1 of 2: the model is fixing failed check `test`",
});
assert.equal(badge(fixing).className, "status running");
assert.match(badge(fixing).textContent, /Running$/);
assert.equal(badge(fixing).attrs.title, undefined);
assert.equal(byClass(fixing, "task-progress").textContent,
  "CI fix 2 of 2 · attempt 1 of 2: the model is fixing failed check `test`");
assert.equal(byClass(fixing, "task-activity").textContent, "1 file changed (2 edits) · active 4\u00a0s ago");

// After its push, the step waits for GitHub's checks on that commit: Waiting, since when, and
// the round's report folded away. A model's last activity doesn't show on a wait.
const report = "Fixed CI: `test`. Changed files: `src/ci.rs`.\n\nReason: the test used a stale fixture.";
const pushed = step({
  phase: "pull_request", waiting: "github", activity,
  text: `pull request #711: waiting for GitHub checks on \`000ee40\` (Fix CI: \`test\`) (${url})`,
}, { waiting_since_ms: 1700000000000, last_round: report });
assert.equal(badge(pushed).className, "status waiting");
assert.equal(badge(pushed).textContent, "Waiting");
assert.equal(badge(pushed).attrs.title, "Waiting on GitHub: its checks, a review or what it reports");
// Under way that long, not running.
assert.equal(byClass(pushed, "elapsed").textContent, "1 h so far");
assert.equal(byClass(fixing, "elapsed").textContent, "running 1 h");
assert.equal(byClass(pushed, "task-activity").textContent, "waiting since at 1700000000000");
assert.ok(!find(pushed, (n) => n.className === "task-activity" && /tool call|changed/.test(n.textContent)),
  "no model activity while it waits");
const round = byClass(pushed, "task-round");
assert.equal(round.tag, "details");
assert.equal(round.attrs.open, undefined, "the report starts folded");
assert.equal(round.children[0].textContent, "Last maintenance round");
assert.equal(find(round, (n) => n.tag === "markdown").textContent, report);

// Ready: whoever merges it, the step waits for the merge.
const ready = step({ phase: "pull_request", waiting: "merge",
  text: `pull request #711: ready to merge: boss merges it once it's green (${url})` });
assert.equal(badge(ready).textContent, "Waiting");
assert.equal(badge(ready).attrs.title, "Waiting for the pull request to be merged");
assert.equal(byClass(ready, "task-activity"), undefined, "no since line without a start");

// A person or a sign-off; a kind from a newer peer still waits.
assert.equal(badge(step({ phase: "pull_request", waiting: "person", text: "waiting for a person to fix CI" })).attrs.title,
  "Waiting for a person");
assert.equal(badge(step({ phase: "pull_request", waiting: "signoff", text: "waiting for its owner" })).attrs.title,
  "Waiting for a sign-off");
assert.equal(badge(step({ phase: "pull_request", waiting: "other", text: "waiting" })).attrs.title,
  "Waiting for something outside its peer");

// A peer that doesn't say what it waits for shows Running, as before; so does a finished step.
const older = step({ phase: "pull_request", text: `pull request #711: waiting for GitHub checks to pass (${url})` });
assert.equal(badge(older).className, "status running");
// A step queued for a free task slot on its peer isn't running yet either.
const queued = step({ phase: "queued", text: "waiting for a free slot on belton-devbox (next in line)" });
assert.equal(badge(queued).textContent, "Waiting");
assert.equal(badge(queued).attrs.title, "Waiting for a free task slot on its peer");
const done = step(null, { status: "done", last_round: report });
assert.equal(badge(done).className, "status done");
assert.equal(byClass(done, "task-round"), undefined, "the last round shows only while it runs");

console.log("ok: pull request step cards say running or waiting, since when, and their last round");
