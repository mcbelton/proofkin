// The pull request step's card offers "Try the merge again" only while the boss left its
// merge to its owner (#1132), and the button asks the boss through POST /api/pr/merge.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const pull = { url: ["https:", "", "github.com", "acme", "app", "pull", "1115"].join("/"), number: 1115 };
const live = { id: 9, plan: 1, step: "ship", status: "running", pull_request: true, pull };
const head = "c".repeat(40);
const ready = { phase: "pull_request", waiting: "merge", pull, ready_pull_request: { ...pull, head } };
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
  icon: () => ({ tag: "svg" }),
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
  // It asks for the head the card shows (#2623): the boss refuses it once the head moved on.
  assert.deepEqual(choice(live, left, []), {
    kind: "merge", url: "/api/pr/merge", body: { pr: pull.url, head },
  });
  // A step that also waits for a round still offers the merge first.
  assert.equal(choice(live, { ...left, retry: true }, []).kind, "merge");

  const merge = stepRetryChoice(live, left, []);
  const button = stepRetryNode(live, merge).children[0];
  assert.equal(button.tag, "button");
  assert.equal(button.children[0], "Try the merge again");
  assert.equal(button.attrs.title, "Ask the boss to check the pull request and merge it again");
  assert.equal(button.attrs["aria-disabled"], undefined);
  // Under it, what it approves (#2623): exactly the head the card shows, words and an icon, in a
  // label of its own that the button's description names.
  const bound = stepRetryNode(live, merge).children[2];
  assert.equal(bound.attrs["data-trust"], "bound");
  assert.equal(bound.children[0].tag, "svg");
  const said = bound.children[1].children;
  assert.deepEqual([said[0], said[1].attrs.text, said[2]], ["Approves exactly head ", head, ": a newer push needs a new look"]);
  assert.equal(bound.attrs.id, `step-merge-bound-${live.id}`);
  assert.equal(button.attrs["aria-describedby"], bound.attrs.id);
  const unbound = stepRetryNode(live, { ...merge, body: { pr: pull.url } });
  assert.equal(unbound.children[2], null, "no head, nothing it is bound to");
  assert.equal(unbound.children[0].attrs["aria-describedby"], null);

  const asked = retryStep(live, merge);
  assert.deepEqual(requests, [["/api/pr/merge", "POST", { pr: pull.url, head }]]);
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

  // A head that moved on since the card showed it is refused as changed (#2623): the card says
  // so in the boss's words, which start with it, and the next try is a request of its own.
  const moved = `Changed since you looked — review again: pull request #1115's head is ${"d".repeat(40)} now, not ${head}`;
  const stale = retryStep(live, merge);
  fail(Object.assign(new Error(moved), { status: 409, body: { error: moved, reason: "changed" } }));
  await stale;
  assert.equal(stepRetryErrors.get(live.id), moved);
  const anew = retryStep(live, merge);
  send({ message: "merged" });
  await anew;
  assert.notEqual(keys[4], keys[3], "a merge refused as changed doesn't lend its key to the next");
  console.log("ok: Try the merge again shows only on a merge left to its owner, says the head it approves, asks the boss, and says when the head changed since");
}
cases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
