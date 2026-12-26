"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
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
    toLocaleTimeString(_, options) { return super.toLocaleTimeString("en-US", options); }
  },
}, ...["const relative", "const andList", "const DAY_KEYS", "const LAST_STATUS",
  "let scheduleEditing", "let whenTimer"].map(statement));
Object.assign(app, {
  toast: (message) => toasts.push(message), planDraftDone: (text) => drafts.push(text),
});
const loaded = new Set();
/** Loads the page's scripts `files` (in ui/), each once however many sections run. */
function loadUi(...files) {
  for (const file of files.filter((f) => !loaded.has(f))) {
    vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8"), app, { filename: file });
    loaded.add(file);
  }
}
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
  const at = /\b9:00\sAM America\/New_York/g;
  assert.equal(card.textContent.match(at).length, 4, card.textContent);
  assert.match(card.textContent, /today 9:00/);
  assert.match(card.querySelector(".last-run").textContent, /Skipped.*Mar 6.*\b9:00.*: the run before was still going/);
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
  assert.match(toasts[0], /next run today 9:00.*America\/New_York/);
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
  assert.match($("#when-preview").textContent, /Mar 7.*\b9:00/);
  await submit();
  assert.equal(dialog.open, false);
  assert.match(toasts.at(-1), /next run .*\b9:00/);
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
  assert.match($("#when-preview").textContent, /^Every hour\. Next runs: today 9:00.*America\/New_York/);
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
    assert.match(card.textContent, /Started .*Mar 5.*\b9:00.*America\/New_York/);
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

  const history = [
    { id: "saved72", started_unix: running.last_run_unix, status: "passed" },
    { id: "saved60", started_unix: unix("2026-03-04T14:00Z"), status: "failed" },
    { id: "saved50", started_unix: unix("2026-03-03T14:00Z"), status: "cancelled" },
  ];
  const all = [];
  app.showScheduleRuns = (name) => all.push(name);
  app.renderSchedules([{ ...schedule, last_run_id: "saved72", last_status: "passed", recent_runs: history }], zone);
  assert.equal(list.querySelectorAll("button").filter((b) => b.textContent === "Passed").length, 0);
  assert.match(button(list, "Failed").getAttribute("title"), /Mar 4.*\b9:00.*America\/New_York/);
  await fire(button(list, "Failed"), "click");
  await fire(button(list, "Cancelled"), "click");
  await fire(button(list, "All runs"), "click");
  assert.deepEqual(all, ["daily"]);
  // The agent has saved this run but is still working on its retrospective.
  app.renderSchedules([{ ...running, last_run_id: "saved72", recent_runs: history }], zone);
  assert.ok(!button(list, "Open run"));
  assert.ok(!button(list, "Passed"));
  assert.ok(button(list, "Failed"));
  app.renderSchedules([{ ...running, recent_runs: history }], zone);
  assert.ok(!button(list, "Open run"));
  await fire(button(list, "Passed"), "click");
  assert.deepEqual(opened.slice(1), [
    ["saved60", "daily", "Failed"], ["saved50", "daily", "Cancelled"], ["saved72", "daily", "Passed"],
  ]);

  // A list read while a change is still being checked can finish first, without the change.
  // The change's own late reply shows until the list is read again.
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
  assert.match(list.textContent, /Started .*Mar 5.*\b9:00.*America\/New_York/);
  assert.ok(!button(list, "Show in Tasks"));
  assert.ok(!button(list, "Open run"));

  // In the agent's zone, too, show the actual clock time without needing a hover.
  app.renderSchedules([running], { name: "America/Los_Angeles", offset_seconds: -28800 });
  assert.match(list.textContent, /Started .*Mar 5.*\b6:00/);
  assert.doesNotMatch(list.textContent, /Los_Angeles/);
}

async function claimless() {
  app.URLSearchParams = URLSearchParams;
  loadUi("pane-filter.js", "pane-sections.js");
  const win = {
    location: { hash: "#tasks" }, history: { replaceState() {} },
    addEventListener() {}, setTimeout() {}, clearTimeout() {},
  };
  app.paneSectionsInit({ win });
  // Six schedules make the toolbar visible.
  app.renderSchedules([
    { ...schedule, name: "backup", last_status: "failed", last_result: "NO CLAIMS: 0/1 steps done" },
    { ...schedule, name: "sync", last_status: "passed", last_result: "NO CLAIMS: 1/1 steps done" },
    ...["a", "b", "c", "d"].map((name) => ({ ...schedule, name })),
  ], zone);
  const last = (value) => $(`#schedules-filter [data-param="last"][data-chip="${value}"]`);
  assert.equal($("#schedules-filter-host").hidden, false);
  assert.equal(last("no-claims"), null);
  for (const [status, label, cls, name, count] of [
    ["failed", "Failed", "failed", "backup", "0/1"],
    ["passed", "Passed", "done", "sync", "1/1"],
  ]) {
    assert.equal(last(status).textContent, label);
    await fire(last(status), "click");
    const list = $("#schedule-list");
    assert.deepEqual(list.children.map((card) => card.getAttribute("data-schedule")), [name]);
    const tag = list.querySelector(".last-run .tag");
    assert.equal(tag.textContent, label);
    assert.ok(tag.className.split(/\s+/).includes(cls));
    assert.ok(list.textContent.includes(`NO CLAIMS: ${count} steps done`));
    await fire(last(status), "click");
  }
}

async function focus() {
  const card = (key) => $(`[data-schedule="${key}"]`);
  const button = (key, label) => card(key).querySelectorAll("button").find((b) => b.textContent === label);
  const press = async (key, label) => {
    const action = button(key, label);
    action.focus();
    await fire(action, "click");
  };
  let rows = ["one", "two", "three"].map((name) => ({ ...schedule, name }));
  app.confirmDialog = async () => true;
  app.api = async (url, init) => {
    const key = url.split("/").at(-1);
    if (init?.method === "PATCH") {
      rows = rows.map((s) => s.name === key ? { ...s, ...JSON.parse(init.body) } : s).reverse();
    } else if (init?.method === "DELETE") {
      rows = rows.filter((s) => s.name !== key);
    }
    return { schedules: rows, time_zone: zone };
  };
  await app.loadSchedules();
  await press("one", "Pause");
  assert.equal(document.activeElement, button("one", "Resume"));
  await app.loadSchedules();
  assert.equal(document.activeElement, button("one", "Resume"));
  await press("one", "Resume");
  assert.equal(document.activeElement, button("one", "Pause"));
  await press("two", "Delete");
  assert.equal(document.activeElement, card("three"));
  assert.equal(card("three").getAttribute("tabindex"), "-1");
  await press("three", "Delete");
  assert.equal(document.activeElement, card("one"));
  await press("one", "Delete");
  assert.equal(document.activeElement, $("#schedules-h"));
  assert.equal($("#schedules-h").getAttribute("tabindex"), "-1");

  app.renderSchedules([schedule]);
  const pending = press("daily", "Pause");
  composer.focus();
  await pending;
  assert.equal(document.activeElement, composer, "a late reply doesn't take focus back");

  // With a find on, only the cards it shows count: "miss" cards are drawn but hidden.
  mount(index, "div", 'class="pane-find" id="pane-find"');
  app.URLSearchParams = URLSearchParams;
  loadUi("pane-filter.js", "pane-find.js");
  app.findWin = {
    location: { hash: "#tasks?q=is%3Aactive+hit", pathname: "/", search: "" }, history: { replaceState() {} },
    addEventListener() {}, setTimeout() {}, clearTimeout() {},
  };
  rows = ["miss-1", "hit-1", "miss-2", "hit-2", "miss-3", "hit-3"].map((name) => ({ ...schedule, name }));
  await app.loadSchedules();
  vm.runInContext("paneFindOnPage = paneFind({ win: findWin, storage: null })", app);
  await press("hit-1", "Delete");
  assert.equal(document.activeElement, card("hit-2"));
  // Paused, it no longer matches is:active.
  await press("hit-2", "Pause");
  assert.equal(document.activeElement, card("hit-3"));
  await press("hit-3", "Delete");
  assert.equal(document.activeElement, $("#schedules-h"));
  app.paneFindClear();
}

async function fields() {
  const error = $("#schedule-error");
  const time = $("#when-time");
  const repeat = $("#when-repeat");
  const custom = $("#when-custom");
  const invalid = (field) => {
    assert.equal(document.activeElement, field);
    assert.equal(field.getAttribute("aria-invalid"), "true");
    assert.ok(field.getAttribute("aria-describedby").split(" ").includes(error.id));
  };
  const badName = "Use letters, digits, '-', '_' or '.' in the schedule's name.";
  const spaced = "mon, wed 17:00";
  const sent = [];
  app.api = async (url, init) => {
    if (url === "/api/schedule-check") return {};
    const body = JSON.parse(init.body);
    if (url === "/api/schedule-preview") {
      if (body.when !== spaced) return { ok: false, error: "Not a day." };
      return { ok: true, parts: { days: ["mon", "wed"], time: "17:00" }, next: [], time_zone: zone };
    }
    if (body.name === "qa bad name") throw Object.assign(new Error(badName), { body: { field: "name" } });
    if (body.when !== spaced) throw Object.assign(new Error("Not a day."), { body: { field: "when" } });
    sent.push(body);
    return { schedules: [{ ...schedule, ...body }], time_zone: zone };
  };
  composer.value = schedule.plan;
  name.value = "";
  repeat.value = "daily";
  app.openScheduleDialog();
  assert.equal(dialog.getAttribute("aria-describedby"), "schedule-desc");
  assert.ok($("#schedule-desc").textContent);
  assert.equal(time.closest("label").textContent.trim(), "Time");
  await submit();
  invalid(name);
  assert.equal(error.textContent, "Give the schedule a name.");
  name.value = "qa bad name";
  await fire(name, "input");
  assert.ok(!name.hasAttribute("aria-invalid"));
  $("#schedule-submit").focus();
  await submit();
  invalid(name);
  assert.equal(error.textContent, badName);
  assert.equal(name.value, "qa bad name");

  name.value = "qa";
  time.value = "";
  await submit();
  invalid(time);
  assert.ok(!name.hasAttribute("aria-describedby"));
  assert.match(time.getAttribute("aria-describedby"), /when-zone/);
  repeat.value = "days";
  app.syncWhenPicker();
  await submit();
  invalid($("#when-days input"));
  assert.equal(time.getAttribute("aria-describedby"), "when-zone");
  repeat.value = "interval";
  $("#when-every").value = "";
  app.syncWhenPicker();
  await submit();
  invalid($("#when-every"));
  repeat.value = "custom";
  custom.value = "never";
  app.syncWhenPicker();
  await preview();
  assert.match(custom.getAttribute("aria-describedby"), /when-preview/);
  await submit();
  invalid(custom);
  assert.equal(custom.getAttribute("aria-describedby"), "when-zone when-custom-hint schedule-error");
  custom.value = spaced;
  app.previewWhen();
  await preview();
  assert.equal(custom.getAttribute("aria-describedby"), "when-zone when-custom-hint");
  assert.ok(!custom.hasAttribute("aria-invalid"));
  assert.match($("#when-preview").textContent, /Monday and Wednesday at 5:00\sPM/);
  await submit();
  assert.equal(sent[0].when, spaced);
  assert.equal(dialog.open, false);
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
  assert.ok(!dialog.querySelector('[aria-invalid="true"]'), "plan errors don't blame schedule fields");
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
  for (const section of process.argv[2] ? [process.argv[2]] : ["times", "live", "focus", "fields", "check", "claimless"]) {
    await ({ times, live, focus, fields, check, claimless })[section]();
    console.log(`ok: ${section}`);
  }
})();
