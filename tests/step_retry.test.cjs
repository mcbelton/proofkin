const assert = require("node:assert/strict");
const { loadApp } = require("./app-loader.cjs");

const pull = { url: ["https:", "", "example.test", "repo", "pull", "646"].join("/"), number: 646 };
const live = { plan: 1, step: "ship", status: "running", pull_request: true, pull };
const failed = { ...live, status: "failed", run: "old" };
const old = { id: "old" };
const state = { runs: [old], tasks: [] };
let send;
const requests = [];
const toasts = [];
const scope = Object.assign(loadApp({}), {
  state, stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  document: {},
  el: (tag, attrs, ...children) => ({ tag, attrs, children }),
  renderTasks() {},
  loadRuns: async () => {},
  toast: (text) => toasts.push(text),
  api: (url, opts) => {
    requests.push([url, opts.method, JSON.parse(opts.body)]);
    return new Promise((resolve) => { send = resolve; });
  },
});
const { stepRetryChoice, stepRetryNode, retryStep } = scope;
const choice = (...args) => JSON.parse(JSON.stringify(stepRetryChoice(...args)));

async function cases() {
  for (const phase of ["running", "checking", "pull_request"]) {
    assert.equal(choice(live, { phase, pull }, []), null);
  }
  const person = { phase: "pull_request", waiting: "person", pull };
  // The agent offers a CI retry independently of the two counts, including when
  // fixes remain. Only it knows if the head already had its extra retry.
  for (const counts of [
    "review rounds 3 of 3, CI fixes 0 of 2",
    "review rounds 2 of 3, CI fixes 2 of 2",
    "review rounds 3 of 3, CI fixes 1 of 2, and 1 for a review round's head",
    "review rounds 3 of 3, CI fixes 2 of 2",
  ]) {
    const text = `waiting for a person to fix CI on \`abc1234\`: \`test\` (${counts})`;
    assert.equal(choice(live, { ...person, text }, []), null);
    const retry = stepRetryChoice(live, { ...person, text, retry: true }, []);
    assert.equal(stepRetryNode(live, retry).children[0].children[0], "Try another round");
  }
  const waiting = { ...person, retry: true,
    text: "waiting for a person: its rounds are used up (review rounds 3 of 3, CI fixes 2 of 2) and `test` failed on `abc1234`" };
  const round = stepRetryChoice(live, waiting, []);
  assert.equal(round.kind, "round");
  assert.equal(round.url, "/api/pr/retry");
  assert.equal(round.body.pr, pull.url);
  assert.equal(stepRetryNode(live, round).children[0].children[0], "Try another round");
  assert.equal(choice({ ...live, pull_request: false }, waiting, []), null);

  const stopped = { ...failed, pull_request: false };
  assert.deepEqual(choice(stopped, null, [old]), {
    kind: "resume", url: "/api/runs/old/resume", body: {},
  });
  assert.match(choice({ ...failed, planGoing: true }, null, []).reason, /still going/);
  assert.match(choice(failed, null, []).reason, /no saved record/);
  assert.equal(choice({ ...failed, status: "cancelled" }, null, [old]).kind, "resume");
  assert.equal(choice({ ...failed, plan: null }, null, [old]), null);

  const resume = stepRetryChoice(failed, null, state.runs);
  assert.equal(stepRetryNode(failed, resume).children[0].children[0], "Try again");
  const asked = retryStep(failed, resume);
  assert.deepEqual(requests, [["/api/pr/retry", "POST", { run: "old" }]]);
  const pending = stepRetryNode(failed, resume).children[0];
  // Busy, it stays focusable (#2670): aria-disabled, never disabled.
  assert.deepEqual([pending.attrs["aria-disabled"], pending.attrs.disabled], ["true", undefined]);
  assert.equal(pending.children[0], "Resuming…");
  send({ run: "new", plan: 2 });
  await asked;
  const resumed = stepRetryChoice(failed, null, state.runs);
  assert.equal(resumed.kind, "resumed");
  assert.equal(resumed.outcome, null);
  const line = stepRetryNode(failed, resumed);
  assert.equal(line.children[0], "Resumed in ");
  assert.equal(line.children[1].tag, "a");
  assert.equal(line.children[1].attrs.href, "#plan-2");
  assert.equal(line.children[1].children[0], "plan 2");
  assert.ok(line.children.every((part) => part?.tag !== "button"));

  const saved = [{ ...old, resumed_by: ["new"] }, { id: "new", step_outcomes: { ship: "pull request #646 merged" } }];
  for (const status of ["failed", "cancelled"]) {
    const ended = choice({ ...failed, status }, null, saved);
    assert.deepEqual(ended, {
      kind: "resumed", run: "new", plan: null, outcome: "pull request #646 merged",
    });
    const line = stepRetryNode(failed, ended);
    assert.equal(line.children[1].attrs.href, "#run-new");
    assert.equal(line.children[1].children[0], "run new");
    assert.equal(line.children[2], " · pull request #646 merged");
  }

  // CI that didn't start on the head (#1367): Run CI again asks the step, through
  // POST /api/pr/run-ci, to push an empty commit; it comes before another round.
  const unstarted = { phase: "pull_request", waiting: "person", run_ci: true, retry: true, pull };
  assert.deepEqual(choice(live, unstarted, []), {
    kind: "ci", url: "/api/pr/run-ci", body: { pr: pull.url },
  });
  assert.equal(choice({ ...live, pull_request: false }, unstarted, []), null);
  const ci = stepRetryChoice(live, unstarted, []);
  const runCi = stepRetryNode(live, ci).children[0];
  assert.equal(runCi.children[0], "Run CI again");
  assert.match(runCi.attrs.title, /empty commit/);
  requests.length = 0;
  const ran = retryStep(live, ci);
  assert.deepEqual(requests, [["/api/pr/run-ci", "POST", { pr: pull.url }]]);
  assert.equal(stepRetryNode(live, ci).children[0].children[0], "Asking…");
  send({ message: "Asked the pull request step for #646 to run CI again." });
  await ran;
  assert.deepEqual(toasts, ["Asked the pull request step for #646 to run CI again."]);

  // A failed review told to change nothing (#2531): beside Try again, which says it only runs
  // the same review again, Fix with these findings resumes the run sending them back.
  const review = { plan: 3, step: "review", status: "failed", run: "rv", shape: { changes_nothing: true } };
  const runs = [{ id: "rv" }];
  const url = "/api/runs/rv/resume";
  const sendBack = { steps: { review: { how: "send_back" } } };
  assert.deepEqual(choice(review, null, runs), {
    kind: "resume", url, body: {}, findings: { kind: "resume", url, body: sendBack, fix: true },
  });
  assert.equal(choice({ ...review, status: "cancelled" }, null, runs).findings, undefined);
  assert.equal(choice({ ...review, shape: {} }, null, runs).findings, undefined);
  const fixable = stepRetryChoice(review, null, runs);
  let [again, fix] = stepRetryNode(review, fixable).children;
  assert.equal(again.children[0], "Try again");
  assert.match(again.attrs.title, /same review again/);
  assert.equal(fix.tag, "button");
  assert.equal(fix.children[0], "Fix with these findings");
  requests.length = 0;
  const fixing = retryStep(review, fixable.findings);
  assert.deepEqual(requests, [[url, "POST", sendBack]]);
  [again, fix] = stepRetryNode(review, fixable).children;
  assert.deepEqual([again.attrs["aria-disabled"], again.children[0]], ["true", "Try again"]);
  assert.deepEqual([fix.attrs["aria-disabled"], fix.children[0]], ["true", "Resuming…"]);
  send({ run: "rv2", plan: 4 });
  await fixing;
  assert.equal(scope.stepRetryRequests.size, 0);
  assert.equal(stepRetryChoice(review, null, state.runs).kind, "resumed");

  // A stopped step whose saved run is past the pages of runs read (#3505): the state's
  // saved_runs has it, so the page knows it once and offers Try again; without it, it doesn't.
  const older = { plan: 5, step: "ship", status: "failed", run: "older" };
  scope.state = { runs: [{ id: "new" }], runLinks: [{ id: "new", resumes: "x" }], savedRuns: ["new", "older"] };
  assert.deepEqual([...scope.runsKnown().map((r) => r.id)], ["new", "new", "older"]);
  assert.deepEqual(choice(older, null, scope.runsKnown()), { kind: "resume", url: "/api/runs/older/resume", body: {} });
  scope.state = { runs: [], savedRuns: [] };
  assert.match(choice(older, null, scope.runsKnown()).reason, /no saved record/);
  scope.state = state;
  console.log("ok: step retry choices, loading and resumed links follow the run's state");
}
cases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
