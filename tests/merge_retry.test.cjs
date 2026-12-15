// The pull request step's card offers "Try the merge again" only while the boss left its
// merge to its owner (#1132), and the button asks the boss through POST /api/pr/merge.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const pull = { url: ["https:", "", "github.com", "acme", "app", "pull", "1115"].join("/"), number: 1115 };
const live = { id: 9, plan: 1, step: "ship", status: "running", pull_request: true, pull };
const ready = { phase: "pull_request", waiting: "merge", pull };
const left = { ...ready, waiting: "person", merge_left: true };
let send;
let fail;
const requests = [];
const keys = [];
const toasts = [];
const scope = Object.assign(loadApp({}), {
  state: { runs: [], tasks: [] },
  stepRetryRequests: new Set(),
  stepRetryErrors: new Map(),
  document: {},
  el: (tag, attrs, ...children) => ({ tag, attrs, children }),
  renderTasks() {},
  loadRuns: async () => {},
  toast: (text) => toasts.push(text),
  api: (url, opts) => {
    keys.push(opts.headers?.["Idempotency-Key"]);
    requests.push([url, opts.method, JSON.parse(opts.body)]);
    return new Promise((resolve, reject) => { send = resolve; fail = reject; });
  },
});
const { stepRetryChoice, stepRetryNode, retryStep, stepRetryErrors } = scope;
const choice = (...args) => JSON.parse(JSON.stringify(stepRetryChoice(...args)));

async function cases() {
  // Only a merge the boss left to its owner offers it: not one that is ready, merging or held.
  assert.equal(choice(live, ready, []), null);
  assert.equal(choice(live, { ...ready, merge_queue: "1st in the merge queue" }, []), null);
  assert.equal(choice({ ...live, pull_request: false }, left, []), null);
  assert.equal(choice({ ...live, status: "failed", run: "old" }, left, [])?.kind, "unavailable");
  assert.deepEqual(choice(live, left, []), {
    kind: "merge", url: "/api/pr/merge", body: { pr: pull.url },
  });
  // A step that also waits for a round still offers the merge first.
  assert.equal(choice(live, { ...left, retry: true }, []).kind, "merge");

  const merge = stepRetryChoice(live, left, []);
  const button = stepRetryNode(live, merge).children[0];
  assert.equal(button.tag, "button");
  assert.equal(button.children[0], "Try the merge again");
  assert.equal(button.attrs.title, "Ask the boss to check the pull request and merge it again");
  assert.equal(button.attrs["aria-disabled"], undefined);

  const asked = retryStep(live, merge);
  assert.deepEqual(requests, [["/api/pr/merge", "POST", { pr: pull.url }]]);
  const pending = stepRetryNode(live, merge).children[0];
  // Busy, it stays focusable (#2670): aria-disabled, never disabled.
  assert.deepEqual([pending.attrs["aria-disabled"], pending.attrs.disabled], ["true", undefined]);
  assert.equal(pending.children[0], "Merging…");
  send({ message: "Asked the boss to check pull request #1115 and merge it again." });
  await asked;
  assert.deepEqual(toasts, ["Asked the boss to check pull request #1115 and merge it again."]);
  assert.equal(stepRetryNode(live, merge).children[0].children[0], "Try the merge again");

  // The server's refusal shows inline, in its words.
  const refused = retryStep(live, merge);
  fail(new Error("the boss hasn't left the merge of step ship to you"));
  await refused;
  assert.equal(stepRetryErrors.get(live.id), "the boss hasn't left the merge of step ship to you");
  const error = stepRetryNode(live, merge).children[1];
  assert.equal(error.attrs.role, "alert");
  assert.equal(error.attrs.text, "the boss hasn't left the merge of step ship to you");

  // Each merge it asks for has its own idempotency key (#2670), and asking again after a failure
  // sends the same one, so the boss can tell a retry from a second merge.
  const again = retryStep(live, merge);
  send({ message: "merged" });
  await again;
  assert.match(keys[0], /^[0-9a-f]{32}$/);
  assert.notEqual(keys[1], keys[0], "a merge that worked doesn't lend its key to the next");
  assert.equal(keys[2], keys[1], "a retry after a failure sends the same key");
  console.log("ok: Try the merge again shows only on a merge left to its owner and asks the boss");
}
cases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
