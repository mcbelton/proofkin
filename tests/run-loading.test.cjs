// The real run card and dialog, with each GET held until the test answers it (#3691).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { body, document, fire, mount, Node } = require("./fake-page.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "dialog", 'id="run-dialog"', { ready: false });
mount(index, "dialog", 'id="resume-dialog"');
const app = loadApp({ document, Node, state: { runs: [] } }, statement("let shownTopic"));
vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "resume.js"), "utf8"), app, { filename: "resume.js" });
app.initResumeDialog();
const pageApi = app.api;
const calls = [];
Object.assign(app, {
  api: (url) => new Promise((resolve, reject) => calls.push({ url, resolve, reject })),
  stamp: (ms) => `T${ms}`,
  renderMarkdown: (text) => document.createTextNode(text),
  toast: (text) => assert.fail(text),
});
const $ = app.$;
$("#resume-form").reset = () => { $("#resume-note").value = ""; };
const dialog = $("#run-dialog");
const row = { id: "r1", title: "Check the build", claims: 2, proven: 1, passed: false, steps_done: 2, steps: 3 };
const details = { verdict: "One claim failed", summary: row, signatures: [], report: "The full report", can_resume: true };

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

async function releasedWaits() {
  const opening = app.openRun("r3");
  const now = { action: "start_now", by: "peer sam", from: "command_line", ts_ms: 300 };
  calls.at(-1).resolve({ ...details, released_waits: [
    { wait: "plan 3480", action: "not_overlap", by: "lead session 2", from: "lead", ts_ms: 100 },
    { wait: "plan 3480", action: "start_without_waiting", by: "you", from: "web_ui", ts_ms: 200 },
    { ...now, wait: "plan 3490" },
    { ...now, wait: "owner/repo#123" },
    { wait: "plan 3500", action: "start_without_waiting", by: "a token", from: "api", ts_ms: 400 },
  ] });
  await opening;
  const list = $("#run-released-waits");
  assert.deepEqual(list.querySelectorAll("li").map((li) => li.textContent), [
    "Not a real overlap: stopped waiting for plan 3480 (by lead session 2, lead, T100)",
    "Started without waiting for plan 3480 (by you, web UI, T200)",
    "Start now: skipped the wait for plan 3490 (by peer sam, CLI, T300)",
    "Start now: skipped the wait for owner/repo#123 (by peer sam, CLI, T300)",
    "Started without waiting for plan 3500 (by a token, API, T400)",
  ]);
  assert.equal($("#run-report").textContent, details.report);
  const next = app.openRun("r4");
  assert.equal(list.children.length, 0, "the previous run's waits clear before the next read finishes");
  calls.at(-1).resolve({ ...details, released_waits: [] });
  await next;
  assert.equal(list.children.length, 0);
  assert.equal($("#run-report").textContent, details.report);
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

async function resumePreview() {
  const button = $("#run-resume button");
  assert.equal(button.textContent, "Resume…");
  const resume = $("#resume-dialog");
  const submit = $("#resume-submit");
  const preview = {
    steps: [{ step: "build", status: "done" }, { step: "ship", status: "cancelled" }],
    reused: ["build"], runs: ["ship"], failed: [],
  };
  function open() {
    const before = calls.length;
    const opening = fire(button, "click");
    assert.equal(calls.length, before + 1);
    assert.equal(calls.at(-1).url, "/api/runs/r1/resume-preview");
    assert.ok(resume.open && !$("#resume-loading").hidden);
    assert.equal(submit.getAttribute("aria-disabled"), "true");
    assert.equal($("#resume-error").textContent, "");
    assert.equal($("#resume-lists").textContent, "");
    return opening;
  }
  const first = open();
  calls.at(-1).resolve(preview);
  await first;
  assert.ok($("#resume-loading").hidden);
  assert.match($("#resume-lists").textContent, /Reused \(1\).*build.*Runs \(1\).*ship/);
  assert.ok(!submit.hasAttribute("aria-disabled"));
  assert.equal(document.activeElement, $("#resume-cancel"), "a loaded preview leaves the focus on Cancel");
  document.scrolledTo = null;
  await fire($("#resume-cancel"), "click");
  assert.equal(document.activeElement, button);
  assert.equal(document.scrolledTo, null, "the page behind it stays where it was (#4551)");

  const pending = open();
  const older = calls.at(-1);
  await fire($("#resume-form"), "submit");
  assert.equal(calls.at(-1), older, "can't submit the previous preview while loading");
  await fire($("#resume-cancel"), "click");
  const reopened = open();
  const refused = "step build of run r1 doesn't check out: its signature doesn't match its record";
  calls.at(-1).resolve({ refused });
  await reopened;
  older.resolve(preview);
  await pending;
  assert.ok($("#resume-loading").hidden);
  assert.equal($("#resume-error").textContent, refused);
  assert.equal(submit.getAttribute("aria-disabled"), "true");
  assert.equal($("#resume-lists").textContent, "", "a late preview can't replace a new refusal");
  const before = calls.length;
  await fire($("#resume-form"), "submit");
  assert.equal(calls.length, before);
  await fire($("#resume-cancel"), "click");

  const failed = open();
  calls.at(-1).reject(new Error("The agent didn't answer."));
  await failed;
  assert.ok(resume.open && $("#resume-loading").hidden);
  assert.equal($("#resume-error").textContent, "The agent didn't answer.");
  assert.equal(submit.getAttribute("aria-disabled"), "true");
  await fire($("#resume-cancel"), "click");
  assert.equal($("#run-report").textContent, details.report);

  const split = { ...preview, placements_pending: true, failed: [{
    step: "ship", cancelled: true, on: "@w1:app", movable: true, send_back: [],
  }] };
  const opening = open();
  calls.at(-1).resolve(split);
  await opening;
  const stale = calls.at(-1);
  assert.equal(stale.url, "/api/runs/r1/resume-preview/placements");
  assert.match($("#resume-lists").textContent, /Reused \(1\).*build.*Runs \(1\).*ship/);
  assert.ok(!submit.hasAttribute("aria-disabled"));
  await fire($("#resume-cancel"), "click");
  const next = open();
  calls.at(-1).resolve(split);
  await next;
  const timeout = $("#resume-timeout-ship");
  timeout.value = "3h";
  timeout.focus();
  await fire(timeout, "input");
  stale.resolve({ failed: [{ step: "ship", places: ["@old:app"] }] });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal($("#resume-on-ship"), null);
  calls.at(-1).resolve({ failed: [{ step: "ship", places: ["@new:app"] }] });
  await new Promise((resolve) => setImmediate(resolve));
  assert.match($("#resume-on-ship").textContent, /@new:app/);
  assert.equal(document.activeElement, timeout);
  assert.equal($("#resume-timeout-ship").value, "3h");
  await fire($("#resume-cancel"), "click");

  const changed = open();
  calls.at(-1).resolve(split);
  await changed;
  const checking = calls.at(-1);
  const starting = fire($("#resume-form"), "submit");
  assert.equal(calls.at(-1).url, "/api/runs/r1/resume");
  checking.resolve({ refused });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal($("#resume-lists").textContent, "");
  assert.ok($("#resume-failed fieldset").disabled);
  calls.at(-1).reject(new Error("The start timed out."));
  await starting;
  assert.equal($("#resume-error").textContent, refused);
  assert.equal(submit.getAttribute("aria-disabled"), "true");
  const last = calls.length;
  await fire($("#resume-form"), "submit");
  assert.equal(calls.length, last);
  await fire($("#resume-cancel"), "click");

  // The start has the choices as they were: none can be edited until it fails, not even the
  // places that arrive meanwhile.
  const held = open();
  calls.at(-1).resolve(split);
  await held;
  const places = calls.at(-1);
  const edited = $("#resume-timeout-ship");
  edited.focus();
  const posting = fire($("#resume-form"), "submit");
  const post = calls.at(-1);
  assert.equal(post.url, "/api/runs/r1/resume");
  assert.equal(document.activeElement, submit, "the focus isn't left on a disabled field");
  places.resolve({ failed: [{ step: "ship", places: ["@new:app"] }] });
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok($("#resume-on-ship").closest("fieldset").disabled);
  assert.ok($("#resume-note").readOnly);
  post.reject(new Error("The start timed out."));
  await posting;
  assert.equal($("#resume-error").textContent, "The start timed out.");
  assert.ok(!$("#resume-on-ship").closest("fieldset").disabled);
  assert.ok(!$("#resume-note").readOnly);
  assert.equal(document.activeElement, edited);
  await fire($("#resume-cancel"), "click");

  const pull = open();
  calls.at(-1).resolve({ ...split, failed: [{ ...split.failed[0], pull_request: 7 }] });
  await pull;
  calls.at(-1).resolve({ failed: [{ step: "ship", places: [], original_online: true }] });
  await new Promise((resolve) => setImmediate(resolve));
  assert.match($("#resume-failed").textContent, /follows the open pull request from its previous peer/);
  await fire($("#resume-cancel"), "click");
}

async function moveWaitingStep() {
  app.confirmDialog = async () => true;
  const button = $("#run-resume button");
  const ship = {
    step: "ship", peer: "w1", on: "@w1:app", movable: true, places: ["@w2:app"], send_back: [], timeout_secs: null, timed_out: null,
  };
  const preview = {
    steps: [{ step: "build", status: "done" }, { step: "ship", status: "cancelled" }],
    reused: ["build"], runs: ["ship"], failed: [ship],
  };
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  for (const [split, moved] of [[false, false], [false, true], [true, false], [true, true]]) {
    const moving = app.resumeWaitingStep({ id: 7, plan: 3, step: "ship" }, button);
    await settle();
    assert.equal(calls.at(-1).url, "/api/tasks/7");
    calls.at(-1).resolve({ run: "r1" });
    await settle();
    assert.equal(calls.at(-1).url, "/api/runs/r1/resume-preview");
    if (!split && moved) $("#resume-submit").focus();
    calls.at(-1).resolve(split ? { ...preview, placements_pending: true, failed: [{ ...ship, places: [] }] } : preview);
    if (split) {
      await settle();
      assert.equal(calls.at(-1).url, "/api/runs/r1/resume-preview/placements");
      assert.equal(document.activeElement, $("#resume-cancel"));
      if (moved) $("#resume-submit").focus();
      calls.at(-1).resolve({ failed: [ship] });
      await settle();
    }
    await moving;
    assert.equal(document.activeElement, moved ? $("#resume-submit") : document.getElementById("resume-on-ship"));
    await fire($("#resume-cancel"), "click");
  }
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

async function reopenDuringRefresh() {
  let reads = 0;
  Object.assign(app, {
    api: pageApi, signIn: Promise.resolve(), authLost: false, token: "token",
    fetch: async () => {
      reads++;
      const check = { step: "build", ok: reads === 1, text: reads === 1 ? "intact" : "invalid signature" };
      return { ok: true, status: 200, json: async () => ({ ...details, signatures: [check] }) };
    },
  });
  const refresh = app.beginLoad();
  await app.openRun(row.id);
  assert.match($("#run-signatures").textContent, /intact/);
  dialog.close();
  await app.openRun(row.id);
  app.endLoad(refresh);
  assert.equal(reads, 2);
  assert.match($("#run-signatures").textContent, /invalid signature/);
}

loading().then(retry).then(releasedWaits).then(switchBack).then(resumePreview).then(moveWaitingStep).then(lateReplies).then(reopenDuringRefresh).then(() => {
  console.log("ok: the evidence run opens immediately and shares a pending read");
}).catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
