// The first load's budget (#3182), run by tests/ui.rs against a real agent on the performance
// fixture (e2e/perf/fixture.mjs) at today's volume and at ten times it:
//
//   node tests/load-budget.test.cjs SCALE BASE TOKEN
//
// The whole page as a browser loads it (tests/whole-page.cjs), each request it sends answered
// by the agent at BASE, signed in with TOKEN. The stream opens as the agent opens it (`opened`
// with the seq of the state the page read), and once nothing is left to answer, the first view
// must have sent at most 15 requests (e2e/perf/budgets.json's cold-requests) whose answers weigh
// at most 300,000 bytes in all (cold-api-bytes), each answered, with no error shown. It prints
// "ok: ..." then what it sent, as JSON: each request's method, path, status and bytes.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { EventSource, context, idle, load, pageErrors, requests, serveFrom, toasts } = require("./whole-page.cjs");

const MAX_REQUESTS = 15;
const MAX_BYTES = 300_000;
const [scale, base, token] = process.argv.slice(2);
assert.ok(scale && base && token, "usage: node tests/load-budget.test.cjs SCALE BASE TOKEN");
serveFrom(base, token);
// A wait nothing ends (no timer or request left) mustn't pass as a run that ended well.
process.on("exit", (code) => {
  if (code === 0 && !finished) {
    console.error("the test ended before its checks ran");
    process.exitCode = 1;
  }
});
let finished = false;

(async () => {
  const started = Date.now();
  await load();
  const seq = await vm.runInContext("stateRead", context);
  assert.ok(Number.isFinite(seq), `the page read the state's seq: ${seq}`);
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq }, "opened");
  await idle();
  const ms = Date.now() - started;
  const sent = requests.map(({ method, path, status, bytes }) => ({ method, path, status, bytes }));
  const bytes = sent.reduce((sum, r) => sum + r.bytes, 0);
  const list = sent.map((r) => `${r.method} ${r.path} ${r.status} ${r.bytes}`).join("; ");
  assert.deepEqual(sent.filter((r) => r.status !== 200 && r.status !== 304).map((r) => `${r.method} ${r.path} ${r.status}`), [],
    "the agent answers each request");
  assert.ok(sent.length <= MAX_REQUESTS, `the first view sends at most ${MAX_REQUESTS} requests, not ${sent.length}: ${list}`);
  assert.ok(bytes <= MAX_BYTES, `the first view reads at most ${MAX_BYTES} bytes, not ${bytes}: ${list}`);
  assert.deepEqual(toasts().filter((t) => t.includes("error")), [], "the page shows no error");
  assert.deepEqual(pageErrors.map(String), []);
  console.log(`ok: at scale ${scale}, the first view sent ${sent.length} requests reading ${bytes} bytes, in ${ms} ms`);
  console.log(JSON.stringify(sent));
  finished = true;
  process.exit(0);
})().catch((err) => {
  console.error(err);
  console.error(JSON.stringify(requests.map(({ method, path, status, bytes }) => ({ method, path, status, bytes }))));
  process.exit(1);
});
