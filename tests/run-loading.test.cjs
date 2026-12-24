// The real run card and dialog, with each GET held until the test answers it (#3691).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { loadApp, statement } = require("./app-loader.cjs");
const { body, document, fire, mount, Node } = require("./fake-page.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "dialog", 'id="run-dialog"', { ready: false });
const app = loadApp({ document, Node, state: { runs: [] } }, statement("let shownTopic"));
const calls = [];
Object.assign(app, {
  api: (url) => new Promise((resolve, reject) => calls.push({ url, resolve, reject })),
  stamp: () => "Today",
  renderRunResume() {},
  renderMarkdown: (text) => document.createTextNode(text),
  toast: (text) => assert.fail(text),
});
const $ = app.$;
const dialog = $("#run-dialog");
const row = { id: "r1", title: "Check the build", claims: 2, proven: 1, passed: false, steps_done: 2, steps: 3 };
const details = { verdict: "One claim failed", summary: row, signatures: [], report: "The full report" };

async function loading() {
  body.append(app.runCard(row));
  const button = $(".run-open");
  const start = performance.now();
  const first = fire(button, "click");
  // Synchronous, before even the first microtask, with the response still outstanding.
  assert.ok(dialog.open, "pressing the card opens the dialog immediately");
  const status = dialog.querySelector('[role="status"]');
  assert.equal(status.textContent, "Loading the run…");
  assert.equal(dialog.getAttribute("aria-describedby"), status.id);
  assert.equal(status.closest('[aria-busy="true"]'), null, "loading is announced outside the busy report");
  assert.equal($("#run-report").getAttribute("aria-busy"), "true");
  assert.ok(performance.now() - start < 100, "the loading state appears within 100 ms");
  assert.match(dialog.textContent, /Check the build/);
  assert.match(dialog.textContent, /Fail/);
  assert.match(dialog.textContent, /2\/3 steps done/);
  assert.ok($("#run-download").hidden);
  button.focus();
  const again = fire(button, "click");
  assert.equal(document.activeElement, $("#run-close"));
  dialog.close();
  const reopened = app.openRun("r1");
  assert.ok(dialog.open);
  assert.deepEqual(calls.map((c) => c.url), ["/api/runs/r1"]);
  calls[0].resolve(details);
  await Promise.all([first, again, reopened]);
  assert.equal(calls.length, 1);
  assert.equal(dialog.querySelector("[aria-busy]"), null);
  assert.equal(dialog.getAttribute("aria-describedby"), null);
  assert.doesNotMatch(dialog.textContent, /Loading the run/);
  assert.equal($("#run-report").textContent, details.report);
  assert.equal($("#run-verdict").textContent, details.verdict);
  assert.ok(!$("#run-download").hidden);
}

async function retry() {
  app.state.runs = [{ ...row, id: "r2", title: "Second run" }];
  const opening = app.openRun("r2");
  assert.match(dialog.textContent, /Second run/);
  assert.doesNotMatch(dialog.textContent, /The full report|One claim failed/);
  calls.at(-1).reject(new Error("The agent didn't answer."));
  await opening;
  assert.ok(dialog.open);
  assert.equal(dialog.querySelector("[aria-busy]"), null);
  assert.equal($("#run-loading"), null);
  assert.match($('#run-report .form-error[role="alert"]').textContent, /The agent didn't answer\./);
  const retry = dialog.querySelectorAll("button").find((b) => b.textContent === "Try again");
  const trying = fire(retry, "click");
  assert.ok(dialog.querySelector('[aria-busy="true"]'));
  assert.equal(calls.length, 3);
  assert.equal(calls.at(-1).url, "/api/runs/r2");
  calls.at(-1).resolve(details);
  await trying;
  assert.equal($("#run-report").textContent, details.report);
  assert.doesNotMatch(dialog.textContent, /didn't answer/);
}

async function switchBack() {
  const before = calls.length;
  const fromLink = app.openRun(row.id);
  const other = app.openRun("other", { title: "Nightly" });
  const fromCard = fire($(".run-open"), "click");
  assert.match(dialog.textContent, /Check the build · Fail · 1\/2 claims proven · 2\/3 steps done/);
  assert.deepEqual(calls.slice(before).map((c) => c.url), ["/api/runs/r1", "/api/runs/other"]);
  calls[before + 1].resolve({ ...details, report: "Other report" });
  await other;
  assert.equal($("#run-report").getAttribute("aria-busy"), "true");
  assert.doesNotMatch(dialog.textContent, /Other report/);
  calls[before].resolve(details);
  await Promise.all([fromLink, fromCard]);
  assert.equal($("#run-report").textContent, details.report);
}

async function lateReplies() {
  const older = app.openRun("older", { title: "Nightly build", verdict: "Passed" });
  assert.match(dialog.textContent, /Nightly build · Passed/);
  const oldRead = calls.at(-1);
  const newer = app.openRun("newer");
  assert.doesNotMatch(dialog.textContent, /Nightly build/);
  calls.at(-1).resolve({ ...details, e2e: 1, perf: 1 });
  await new Promise((resolve) => setImmediate(resolve));
  const e2e = calls.find((c) => c.url === "/api/runs/newer/e2e");
  const perf = calls.find((c) => c.url === "/api/runs/newer/perf");
  assert.equal($("#run-report").textContent, details.report, "the report doesn't wait for performance tests");
  assert.equal(dialog.querySelector("[aria-busy]"), null);
  oldRead.reject(new Error("Older run failed"));
  await older;
  assert.doesNotMatch(dialog.textContent, /Older run failed/);
  app.runDialogFor("Skill: build");
  e2e.resolve({ reports: [{ check: "Old check", tests: [] }] });
  perf.reject(new Error("Old performance error"));
  await newer;
  assert.doesNotMatch(dialog.textContent, /Old check|Old performance error/);
  const closed = app.openRun("closed");
  dialog.close();
  calls.at(-1).resolve(details);
  await closed;
  assert.ok(!dialog.open, "a late answer never reopens the dialog");
}

loading().then(retry).then(switchBack).then(lateReplies).then(() => {
  console.log("ok: the evidence run opens immediately and shares a pending read");
}).catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
