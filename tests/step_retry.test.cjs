const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(path.join(path.dirname(__dirname), "ui", "app.js"), "utf8");
const lf = String.fromCharCode(10);
const helper = (name, prefix = "function") => {
  const start = `${prefix} ${name}(`;
  return start + app.split(start)[1].split(lf + "}")[0] + lf + "}";
};

const pull = { url: ["https:", "", "example.test", "repo", "pull", "646"].join("/"), number: 646 };
const live = { plan: 1, step: "ship", status: "running", pull_request: true, pull };
const failed = { ...live, status: "failed", run: "old" };
const old = { id: "old" };
const state = { runs: [old], tasks: [] };
let send;
const requests = [];
const scope = {
  state, stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  el: (tag, attrs, ...children) => ({ tag, attrs, children }),
  renderTasks() {},
  loadRuns: async () => {},
  api: (url, opts) => {
    requests.push([url, opts.method, JSON.parse(opts.body)]);
    return new Promise((resolve) => { send = resolve; });
  },
};
const { stepRetryChoice, stepRetryNode, retryStep } = vm.runInNewContext([
  ...["stepRetryChoice", "stepRetryKey", "stepRetryNode"].map((name) => helper(name)),
  helper("retryStep", "async function"),
  "({ stepRetryChoice, stepRetryNode, retryStep })",
].join(lf), scope);
const choice = (...args) => JSON.parse(JSON.stringify(stepRetryChoice(...args)));

async function cases() {
  for (const phase of ["running", "checking", "pull_request"]) {
    assert.equal(choice(live, { phase, pull }, []), null);
  }
  const waiting = { phase: "pull_request", retry: true, pull };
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
  assert.equal(pending.attrs.disabled, true);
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
  console.log("ok: step retry choices, loading and resumed links follow the run's state");
}
cases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
