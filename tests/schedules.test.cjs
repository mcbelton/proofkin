"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { document, Node, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

process.env.TZ = "America/Los_Angeles";
const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "textarea", 'id="composer-input"');
mount(index, "section", 'class="runs-panel" aria-labelledby="schedules-h"');
mount(index, "dialog", 'id="schedule-dialog"');
const dialog = $("#schedule-dialog");
const name = $("#schedule-name");
const composer = $("#composer-input");
const toasts = [];
const drafts = [];
let preview;
const app = loadApp({
  document, Node, state: {}, setTimeout: (fn) => (preview = fn),
  Date: class extends Date {
    // Already Saturday in New York, still Friday in Los Angeles.
    static now() { return Date.parse("2026-03-07T06:00:00Z"); }
  },
}, ...["const relative", "const andList", "const DAY_KEYS", "const LAST_STATUS",
  "let scheduleEditing", "let whenTimer"].map(statement));
Object.assign(app, {
  toast: (message) => toasts.push(message), planDraftDone: (text) => drafts.push(text),
});
const submit = () => app.submitSchedule({ preventDefault() {} });
const parts = { days: [], time: "09:00" };
const unix = (iso) => Date.parse(iso) / 1000;
const next = ["2026-03-07T14:00Z", "2026-03-08T13:00Z", "2026-03-09T13:00Z"].map(unix);
const zone = { name: "America/New_York", offset_seconds: -18000, offsets: { [next[1]]: -14400, [next[2]]: -14400 } };
const schedule = { name: "daily", when: "daily 09:00", when_parts: parts, plan: "note @worker Read README.md",
  steps: 1, enabled: true, next_unix: next[0] };

async function times() {
  const saved = { ...schedule, last_status: "passed", last_run_id: "run1", last_result: "passed",
    last_run_unix: unix("2026-03-05T14:00Z"),
    last_skip: { due_unix: unix("2026-03-06T14:00Z"), reason: "the run before was still going" } };
  app.api = async (url, options) => {
    if (url === "/api/schedule-check") return {};
    if (url === "/api/schedule-preview") return { ok: true, time_zone: zone, parts, next };
    return { schedules: options ? [schedule] : [saved], time_zone: zone };
  };
  await app.loadSchedules();
  const card = $("#schedule-list").firstElementChild;
  const at = /09:00(?:\sAM)? America\/New_York/g;
  assert.equal(card.textContent.match(at).length, 4, card.textContent);
  assert.match(card.textContent, /today 09:00/);
  assert.match(card.querySelector(".last-run").textContent, /Skipped.*Mar 6.*09:00.*: the run before was still going/);
  assert.match(card.textContent, /Previous runPassed.*Open run/);
  for (const time of card.querySelectorAll("time")) assert.match(time.getAttribute("title"), /America\/New_York/);
  app.renderSchedules([{ ...saved, running: true, last_status: "running" }]);
  assert.match($("#schedule-list").textContent, /Skipped.*the run before was still going/);

  composer.value = schedule.plan;
  app.openScheduleDialog();
  await preview();
  assert.equal($("#when-time").value, "09:00");
  assert.match($("#when-zone").textContent, /America\/New_York \(now UTC−05:00\)/);
  const text = $("#when-preview").textContent;
  assert.equal(text.match(at).length, 4, text);
  name.value = schedule.name;
  await submit();
  assert.equal(dialog.open, false);
  assert.match(toasts[0], /next run today 09:00.*America\/New_York/);
  assert.deepEqual(drafts, [schedule.plan]);

  const local = { name: "America/Los_Angeles", offset_seconds: -28800 };
  const localNext = unix("2026-03-07T17:00Z");
  app.api = async () => ({ ok: true, time_zone: local, parts, next: [localNext],
    schedules: [{ ...schedule, next_unix: localNext }] });
  app.renderSchedules([], local);
  app.openScheduleDialog();
  await preview();
  assert.match($("#when-zone").textContent, /America\/Los_Angeles/);
  assert.doesNotMatch($("#when-preview").textContent, /Los_Angeles|UTC|today/);
  assert.match($("#when-preview").textContent, /Mar 7.*09:00/);
  await submit();
  assert.equal(dialog.open, false);
  assert.match(toasts.at(-1), /next run .*09:00/);
  assert.doesNotMatch(toasts.at(-1), /Los_Angeles|UTC/);
  assert.doesNotMatch($("#schedule-list").textContent, /Los_Angeles|UTC/);

  const interval = { ...schedule, when: "every 60m", when_parts: { every_minutes: 60 } };
  app.api = async (url, init) => {
    if (url === "/api/schedule-check") return {};
    assert.deepEqual(JSON.parse(init.body), { when: "every 1h", editing: "daily" });
    return { ok: true, time_zone: zone, parts: interval.when_parts, next };
  };
  app.openScheduleDialog(interval);
  await preview();
  assert.match($("#when-preview").textContent, /^Every hour\. Next runs: today 09:00.*America\/New_York/);
  dialog.close();
}

async function live() {
  const running = { ...schedule, running: true, last_status: "running", last_run_unix: unix("2026-03-05T14:00Z"),
    last_skip: { due_unix: unix("2026-03-06T14:00Z"), reason: "the run before was still going" } };
  const calls = [];
  const revealed = [];
  const opened = [];
  app.state.tasks = [{ plan: 31 }, { plan: 72 }];
  app.api = async (url) => {
    calls.push(url);
    return { time_zone: zone, schedules: [
      { ...running, live_plan_id: 72 },
      { ...running, name: "also-daily", live_plan_id: 31 },
    ] };
  };
  app.taskGroupsReveal = (key) => revealed.push(key);
  app.openRun = (id, { title, verdict }) => opened.push([id, title, verdict]);
  await app.loadSchedules();
  const list = $("#schedule-list");
  const button = (card, label) => card.querySelectorAll("button").find((b) => b.textContent === label);
  for (const card of list.children) {
    assert.match(card.textContent, /Started .*Mar 5.*09:00.*America\/New_York/);
    assert.match(card.textContent, /Skipped.*Mar 6.*the run before was still going/);
    assert.ok(!button(card, "Open run"));
    await fire(button(card, "Show in Tasks"), "click");
  }
  assert.deepEqual(revealed, ["plan:72", "plan:31"]);
  assert.deepEqual(calls, ["/api/schedules"]);

  let reply;
  app.api = () => new Promise((resolve) => { reply = resolve; });
  const slow = app.loadSchedules();
  app.api = async () => ({ time_zone: zone, schedules: [
    { ...running, running: false, live_plan_id: null, last_status: "passed", last_run_id: "saved72" },
  ] });
  await app.loadSchedules();
  reply({ time_zone: zone, schedules: [{ ...running, live_plan_id: 72 }] });
  await slow;
  assert.ok(!button(list, "Show in Tasks"));
  assert.match(list.textContent, /Passed/);
  await fire(button(list, "Open run"), "click");
  assert.deepEqual(opened, [["saved72", "daily", "Passed"]]);

  // A list read while a change is still being checked can finish first, without the change.
  // The change's own late reply isn't shown; the list is read again.
  const idle = { ...schedule, plan: "note @worker Old" };
  const overtaken = async (change) => {
    let stored = [idle];
    let finish;
    app.api = async (url, init) => {
      if (url === "/api/schedule-check") return {};
      if (!init) return { time_zone: zone, schedules: stored };
      await new Promise((resolve) => { finish = resolve; });
      stored = [{ ...schedule, plan: "note @worker New" }];
      return { time_zone: zone, schedules: [{ ...schedule, plan: "note @worker Late reply" }] };
    };
    app.renderSchedules([idle]);
    const changing = change();
    await app.loadSchedules();
    assert.match(list.textContent, /note @worker Old/);
    finish();
    await changing;
    await new Promise(setImmediate);
    assert.match(list.textContent, /note @worker New/);
  };
  await overtaken(() => {
    app.openScheduleDialog(schedule);
    return submit();
  });
  assert.equal(dialog.open, false);
  await overtaken(() => fire(button(list, "Run now"), "click"));

  // Same name, plan and start second, but no known live plan for this schedule.
  app.renderSchedules([{ ...running, live_plan_id: null }]);
  assert.match(list.textContent, /Started .*Mar 5.*09:00.*America\/New_York/);
  assert.ok(!button(list, "Show in Tasks"));
  assert.ok(!button(list, "Open run"));

  // In the agent's zone, too, show the actual clock time without needing a hover.
  app.renderSchedules([running], { name: "America/Los_Angeles", offset_seconds: -28800 });
  assert.match(list.textContent, /Started .*Mar 5.*06:00/);
  assert.doesNotMatch(list.textContent, /Los_Angeles/);
}

async function check() {
  drafts.length = 0;
  toasts.length = 0;
  const refusal = "step note: no-such-peer is not connected";
  const warning = "step note: away isn't connected now: each run waits up to an hour for it.";
  composer.value = "note @no-such-peer Read README.md";
  const calls = [];
  const offline = "note @away Read README.md";
  app.api = async (url, init) => {
    const body = JSON.parse(init.body);
    calls.push([url, init.method, body]);
    if (url === "/api/schedule-check") {
      if (body.text === offline) return { warnings: [warning] };
      return body.text === schedule.plan ? {} : { error: refusal };
    }
    if (body.plan !== offline) throw Object.assign(new Error(refusal), { body: { warnings: [warning] } });
    return { schedules: [{ ...schedule, plan: offline }], warnings: [warning], time_zone: zone };
  };
  app.openScheduleDialog();
  await new Promise(setImmediate);
  assert.equal($("#schedule-error").textContent, refusal);
  assert.equal(calls[0][2].text, composer.value);
  name.value = "daily";
  await submit();
  assert.equal(calls.at(-1)[1], "POST");
  assert.ok(dialog.open);
  assert.equal(name.value, "daily");
  assert.equal($("#schedule-error").textContent, refusal);
  assert.equal($("#schedule-warning").textContent, warning);
  assert.deepEqual(drafts, []);
  assert.deepEqual(toasts, []);
  dialog.close();
  app.openScheduleDialog(schedule);
  assert.equal(calls.at(-1)[2].text, schedule.plan);
  $("#schedule-replan").checked = true;
  await app.checkSchedulePlan();
  assert.equal($("#schedule-error").textContent, refusal);
  $("#when-time").value = "11:30";
  await submit();
  assert.deepEqual(calls.at(-1), ["/api/schedules/daily", "PUT", { plan: composer.value, when: "daily 11:30" }]);
  assert.ok(dialog.open);
  assert.equal($("#when-time").value, "11:30");
  assert.equal($("#schedule-error").textContent, refusal);
  dialog.close();
  composer.value = offline;
  app.openScheduleDialog(schedule);
  $("#schedule-replan").checked = true;
  await app.checkSchedulePlan();
  assert.equal($("#schedule-warning").textContent, warning);
  await submit();
  assert.ok(dialog.open);
  assert.equal($("#schedule-error").textContent, "");
  assert.match($("#schedule-h").textContent, /^Saved 'daily'/);
  assert.equal($("#schedule-warning").textContent, warning);
  assert.equal($("#schedule-cancel").textContent, "Done");
  const count = calls.length;
  await submit();
  assert.equal(calls.length, count, "acknowledging a saved warning cannot save twice");
  dialog.close();

  // Changing "Also replace its plan" during a save doesn't take the dialog from the save.
  app.openScheduleDialog(schedule);
  await new Promise(setImmediate);
  const answer = app.api;
  let settle;
  app.api = (url, init) => new Promise((resolve, reject) => {
    calls.push([url, init.method, JSON.parse(init.body)]);
    settle = { resolve, reject };
  });
  let saving = submit();
  let sent = calls.length;
  app.scheduleReplanChanged();
  assert.equal(calls.length, sent, "no check during a save");
  settle.reject(new Error(refusal));
  await saving;
  assert.equal($("#schedule-error").textContent, refusal);
  app.scheduleReplanChanged();
  assert.equal(calls.at(-1)[0], "/api/schedule-check", "a refused save lets the plan be checked again");
  saving = submit();
  sent = calls.length;
  app.scheduleReplanChanged();
  settle.resolve({ schedules: [schedule], warnings: [warning], time_zone: zone });
  await saving;
  assert.match($("#schedule-h").textContent, /^Saved 'daily'/);
  assert.equal($("#schedule-warning").textContent, warning);
  app.scheduleReplanChanged();
  assert.equal(calls.length, sent, "nor once the save's warnings wait to be acknowledged");
  assert.equal($("#schedule-warning").textContent, warning);
  app.api = answer;
  dialog.close();
  composer.value = schedule.plan;
  app.openScheduleDialog();
  assert.equal($("#schedule-warning").textContent, "");
  assert.equal($("#schedule-cancel").textContent, "Cancel");
  assert.equal($("#schedule-form").hasAttribute("data-saved"), false);
}

(async () => {
  for (const section of process.argv[2] ? [process.argv[2]] : ["times", "live", "check"]) {
    await ({ times, live, check })[section]();
    console.log(`ok: ${section}`);
  }
})();
