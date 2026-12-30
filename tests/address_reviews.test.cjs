// A pull request step's card offers "Address review comments" while its handling of the review
// threads doesn't go on by itself (#1388): the step says so with address_reviews, as when it
// waits for a person, its rounds stopped or the boss's judgment of a decline failed. The
// button asks the step through POST /api/pr/address-reviews, beside the card's other action.
const assert = require("node:assert/strict");
const { loadApp } = require("./app-loader.cjs");

const pull = { url: ["https:", "", "github.com", "acme", "app", "pull", "1388"].join("/"), number: 1388 };
const live = { id: 12, plan: 1, step: "ship", status: "running", pull_request: true, pull };
const waiting = { phase: "pull_request", waiting: "person", retry: true, address_reviews: true, pull };
let send;
let fail;
const requests = [];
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
    requests.push([url, opts.method, JSON.parse(opts.body)]);
    return new Promise((resolve, reject) => { send = resolve; fail = reject; });
  },
});
const { addressReviewsChoice, stepRetryChoice, stepRetryNode, retryStep, stepRetryErrors } = scope;
const choice = (...args) => JSON.parse(JSON.stringify(addressReviewsChoice(...args)));

async function cases() {
  // Offered only on a running pull request step of a plan that says its handling stopped.
  assert.deepEqual(choice(live, waiting), {
    kind: "reviews", url: "/api/pr/address-reviews", body: { pr: pull.url },
  });
  assert.equal(choice(live, { ...waiting, address_reviews: false }), null);
  assert.equal(choice(live, { phase: "pull_request", waiting: "github", pull }), null);
  assert.equal(choice({ ...live, pull_request: false }, waiting), null);
  assert.equal(choice({ ...live, plan: null }, waiting), null);
  assert.equal(choice({ ...live, status: "failed", run: "old" }, waiting), null);
  assert.equal(choice({ ...live, pull: undefined }, { ...waiting, pull: undefined }), null);
  // Reply and address (#4455) is the same request with the owner's note for one thread. It
  // doesn't need address_reviews: a bot's thread alone is none a round can take yet.
  const reply = { action: "reply", thread: "T1", note: "Fix it." };
  assert.deepEqual(choice(live, { ...waiting, address_reviews: false }, reply), {
    kind: "reviews", url: "/api/pr/address-reviews",
    body: { pr: pull.url, reply: { thread: "T1", note: "Fix it." } },
  });
  assert.equal(choice({ ...live, status: "failed" }, waiting, reply), null);
  assert.equal(choice({ ...live, plan: null }, waiting, reply), null);
  // The card's other action stays: Try another round is offered beside it.
  assert.equal(stepRetryChoice(live, waiting, []).kind, "round");

  const reviews = addressReviewsChoice(live, waiting);
  const round = stepRetryChoice(live, waiting, []);
  const button = stepRetryNode(live, reviews).children[0];
  assert.equal(button.tag, "button");
  assert.equal(button.children[0], "Address review comments");
  assert.match(button.attrs.title, /every open review thread, the declined ones included/);
  assert.equal(button.attrs["aria-disabled"], undefined);

  const asked = retryStep(live, reviews);
  assert.deepEqual(requests, [["/api/pr/address-reviews", "POST", { pr: pull.url }]]);
  const pending = stepRetryNode(live, reviews).children[0];
  // Busy, it stays focusable (#2670): aria-disabled, never disabled.
  assert.deepEqual([pending.attrs["aria-disabled"], pending.attrs.disabled], ["true", undefined]);
  assert.equal(pending.children[0], "Asking…");
  // Its own request: the other button isn't busy meanwhile.
  assert.equal(stepRetryNode(live, round).children[0].children[0], "Try another round");
  send({ message: "Asked the pull request step for #1388 to address its review comments." });
  await asked;
  assert.deepEqual(toasts, ["Asked the pull request step for #1388 to address its review comments."]);
  assert.equal(stepRetryNode(live, reviews).children[0].children[0], "Address review comments");

  // The server's refusal shows inline under its button, in its words, not under the other.
  const refusal = "the pull request step for #1388 isn't running: resume its run first";
  const refused = retryStep(live, reviews);
  fail(new Error(refusal));
  await refused;
  const error = stepRetryNode(live, reviews).children[1];
  assert.equal(error.attrs.role, "alert");
  assert.equal(error.attrs.text, refusal);
  assert.equal(stepRetryNode(live, round).children[1].attrs.text, undefined);
  assert.equal(stepRetryErrors.get(live.id), undefined);
  console.log("ok: Address review comments shows while the step's review handling stopped and asks the step");
}
cases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
