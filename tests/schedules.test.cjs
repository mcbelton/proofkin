"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { document, Node, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, slice, statement } = require("./app-loader.cjs");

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
  "let scheduleEditing", "let whenTimer", "let autoResumeEnabled", "let delegateSetting"].map(statement));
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

/** A run that proved nothing (#4569) reads apart from a passed and a failed one, by its words and
 * its icon and not only its color, as the last run, among the earlier ones and in the filter. */
async function unverified() {
  app.URLSearchParams = URLSearchParams;
  loadUi("pane-filter.js", "pane-sections.js");
  app.paneSectionsInit({ win: {
    location: { hash: "#tasks" }, history: { replaceState() {} },
    addEventListener() {}, setTimeout() {}, clearTimeout() {},
  } });
  const opened = [];
  app.openRun = (id, { verdict }) => opened.push([id, verdict]);
  const shown = [
    ["unverified", "done · nothing proven", "tag unverified", "○"],
    ["passed", "Passed", "tag done", "✓"],
    ["failed", "Failed", "tag failed", "✕"],
  ];
  const looks = (tag) => {
    const icon = tag.querySelector(".status-icon");
    assert.equal(icon.getAttribute("aria-hidden"), "true");
    return [tag.textContent, tag.className, icon.getAttribute("data-glyph")];
  };
  const recent = shown.map(([status], i) => ({ id: `old-${status}`, status, started_unix: next[0] - 86400 * (i + 2) }));
  const list = $("#schedule-list");
  app.renderSchedules([
    ...shown.map(([status]) => ({ ...schedule, name: status, last_status: status, last_run_id: `last-${status}`, recent_runs: recent })),
    ...["a", "b", "c"].map((name) => ({ ...schedule, name })),
  ], zone);
  for (const [status, ...look] of shown) {
    const card = $(`[data-schedule="${status}"]`);
    const [last, ...earlier] = card.querySelectorAll(".last-run .tag");
    assert.deepEqual(looks(last), look);
    assert.deepEqual(earlier.map(looks), shown.map(([, ...each]) => each));
    const buttons = card.querySelectorAll("button");
    await fire(buttons.find((b) => b.textContent === "Open run"), "click");
    const run = buttons.find((b) => b.textContent === look[0]);
    assert.ok(run.getAttribute("aria-label").startsWith(`Open run: ${look[0]} · `));
    await fire(run, "click");
    assert.deepEqual(opened.splice(0), [[`last-${status}`, look[0]], [`old-${status}`, look[0]]]);
  }
  for (const [status, label] of shown) {
    const chip = $(`#schedules-filter [data-param="last"][data-chip="${status}"]`);
    assert.equal(chip.textContent, label);
    await fire(chip, "click");
    assert.deepEqual(list.children.map((card) => card.getAttribute("data-schedule")), [status]);
    await fire(chip, "click");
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

const settled = () => new Promise(setImmediate);

/** Wires the dialog as the page does, with its discard guard (`asked` gets its questions). */
function wireDialog(asked = []) {
  $("#schedule-form").requestSubmit = () => $("#schedule-form").dispatchEvent(newEvent("submit"));
  app.confirmDialog = async ({ title }) => {
    asked.push(title);
    return false;
  };
  vm.runInContext(slice('onDialogReady("#schedule-dialog"', 'onDialogReady("#confirm-dialog"'), app);
  app.guardDialog(dialog);
}

const SIGNED = "note @worker Read README.md\nconfirm after note approve @me Is it right?";
const WAIT = "Step confirm waits for a person to approve it in every run.";
const TO_MODEL = "Step confirm goes to the boss's model: no person signs it off.";
/** An agent that holds a plan with `approve @me` until its waits are confirmed, unless it
 * `holds` none, and answers `delegated`; the bodies it was asked to save. */
function holdingAgent({ delegated, warnings, holds = true } = {}) {
  const sent = [];
  app.api = async (url, init) => {
    if (url === "/api/schedule-check") return {};
    if (url === "/api/schedule-preview") return { ok: true, time_zone: zone, parts, next };
    const body = JSON.parse(init.body);
    sent.push(body);
    if (body.name === "bad name") throw Object.assign(new Error("Not a name."), { status: 400, body: { field: "name" } });
    if (holds && (body.plan ?? schedule.plan).includes("approve @me") && !body.confirm_waits) {
      throw Object.assign(new Error("The plan waits for a person."), {
        status: 400, body: { waits: [{ step: "confirm", warning: WAIT }], delegated, warnings },
      });
    }
    return { schedules: [{ ...schedule, name: body.name ?? schedule.name }], delegated, warnings, time_zone: zone };
  };
  return sent;
}

async function waits() {
  const asked = [];
  wireDialog(asked);
  const box = $("#schedule-waits");
  const anyway = $("#schedule-anyway");
  const offered = () => !$("#schedule-anyway-field").hidden;
  const press = async (button) => {
    button.focus();
    await fire(button, "click");
    await settled();
  };
  const save = async () => {
    await fire($("#schedule-form"), "submit");
    await settled();
  };
  const open = async (plan, edit) => {
    composer.value = plan;
    app.openScheduleDialog(edit);
    await settled();
  };
  toasts.length = 0;
  drafts.length = 0;
  $("#when-repeat").value = "daily";
  $("#when-time").value = "09:00";

  // A plan with no such step is saved at once.
  let sent = holdingAgent();
  await open(schedule.plan);
  name.value = "plain";
  await save();
  assert.equal(dialog.open, false);
  assert.equal(sent.length, 1);
  assert.ok(!("confirm_waits" in sent[0]));

  // Held: the warning names the step, what was entered stays, and nothing is saved.
  sent = holdingAgent({ delegated: [{ step: "review", warning: "Step review goes to the boss's model." }], warnings: [WAIT, "away isn't connected."] });
  drafts.length = 0;
  await open(SIGNED);
  assert.ok(!offered());
  name.value = "nightly";
  await fire(name, "input");
  await save();
  assert.ok(dialog.open);
  assert.equal(name.value, "nightly");
  assert.deepEqual(box.querySelectorAll("li").map((li) => li.textContent), [WAIT, "Step review goes to the boss's model."]);
  assert.match(box.textContent, /isn't scheduled yet.*For your information, these don't wait for a person/);
  assert.equal($("#schedule-warning").textContent, "away isn't connected.", "a warning shows once");
  assert.equal($("#schedule-error").textContent, "");
  assert.deepEqual(drafts, []);
  // Announced, with its button outside what is announced, and described by it.
  assert.equal(box.getAttribute("role"), "alert");
  assert.ok(offered());
  assert.ok(!box.contains(anyway));
  assert.equal(anyway.localName, "button");
  assert.equal(anyway.getAttribute("type"), "button", "Enter in a field never confirms");
  assert.equal(anyway.getAttribute("aria-describedby"), box.id);
  assert.equal(anyway.textContent, "Schedule anyway");

  // Cancel asks before it drops what was held; Schedule asks for the confirmation again.
  await press($("#schedule-cancel"));
  assert.deepEqual(asked, ["Discard this schedule?"]);
  assert.ok(dialog.open);
  await save();
  assert.ok(sent.every((body) => !("confirm_waits" in body)));
  assert.ok(dialog.open && offered());

  // A changed plan asks again, though the last one's confirmation was on show.
  composer.value = `${SIGNED} Really?`;
  await press(anyway);
  assert.equal(sent.at(-1).plan, composer.value);
  assert.ok(!("confirm_waits" in sent.at(-1)));
  assert.ok(dialog.open && offered());

  // Another refusal shows as before, by its field, and leaves the confirmation.
  name.value = "bad name";
  await press(anyway);
  assert.equal($("#schedule-error").textContent, "Not a name.");
  assert.equal(document.activeElement, name);
  assert.ok(offered());

  // Only Schedule anyway confirms, once however often it is pressed.
  name.value = "nightly";
  const before = sent.length;
  const answer = app.api;
  let go;
  app.api = async (...args) => {
    await new Promise((resolve) => { go = resolve; });
    return answer(...args);
  };
  await press(anyway);
  assert.equal(anyway.textContent, "Saving…");
  await press(anyway);
  await press($("#schedule-submit"));
  await save();
  go();
  await settled();
  assert.equal(sent.length, before + 1);
  assert.equal(sent.at(-1).confirm_waits, true);
  assert.deepEqual(drafts, [`${SIGNED} Really?`]);
  assert.match($("#schedule-h").textContent, /^Scheduled 'nightly'/);
  assert.equal(box.textContent, "");
  assert.ok(!offered());
  await press($("#schedule-cancel"));
  assert.equal(dialog.open, false, "Done closes without asking");

  // Editing: the plan it is replaced with is held, and choosing the old plan again clears it.
  sent = holdingAgent();
  await open(SIGNED, schedule);
  $("#schedule-replan").checked = true;
  await fire($("#schedule-replan"), "change");
  await save();
  assert.match(box.textContent, /Your changes aren't saved yet/);
  assert.equal(anyway.textContent, "Save anyway");
  $("#schedule-replan").checked = false;
  await fire($("#schedule-replan"), "change");
  assert.equal(box.textContent, "");
  assert.ok(!offered());
  $("#schedule-replan").checked = true;
  await fire($("#schedule-replan"), "change");
  await save();
  assert.ok(!("confirm_waits" in sent.at(-1)), "a changed plan asks again");
  await press(anyway);
  assert.deepEqual(sent.at(-1), { when: "daily 09:00", plan: SIGNED, confirm_waits: true });
  assert.equal(dialog.open, false);
}

async function delegated() {
  wireDialog();
  const sent = holdingAgent({ delegated: [{ step: "confirm", warning: TO_MODEL }], holds: false });
  composer.value = SIGNED;
  app.openScheduleDialog();
  name.value = "nightly";
  await fire($("#schedule-form"), "submit");
  await settled();
  assert.equal(sent.length, 1);
  assert.ok(!("confirm_waits" in sent[0]));
  assert.match($("#schedule-h").textContent, /^Scheduled 'nightly'/);
  assert.equal($("#schedule-warning").textContent, TO_MODEL);
  assert.equal($("#schedule-warning").getAttribute("role"), "status");
  assert.ok($("#schedule-anyway-field").hidden);
  assert.equal($("#schedule-waits").textContent, "");
  assert.equal($("#schedule-cancel").textContent, "Done");
  dialog.close();
}

async function draft() {
  wireDialog();
  mount(index, "form", 'class="plan-describe" id="plan-describe"');
  for (const [tag, id] of [["textarea", "plan-editor-text"], ["section", "plan-editor-page"], ["button", "schedule-open"],
    ["h1", "plan-editor-h"], ["p", "plan-editor-what"], ["p", "plan-editor-error"], ["div", "plan-editor-check"]]) {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    document.body.append(node);
  }
  $("#plan-editor-page").hidden = true;
  Object.assign(app, { HTMLElement: Node, setInterval() {}, clearInterval() {}, Event: function Event(type) { return newEvent(type); } });
  vm.runInContext([...["let tracker = null;", "let planDrafting", "let draftListState", "let draftTree"].map(statement),
    slice('$("#plan-describe").addEventListener("submit"', '$("#plan-draft-cancel")'),
    slice('$("#plan-editor-page").addEventListener("close"', '$("#plan-editor-run").addEventListener')].join("\n"), app);
  loadUi("plan-text.js");
  const sent = [];
  Object.assign(app, {
    api: async (url, init) => {
      if (url === "/api/plans/draft/defaults") return { model: null, effort: "high", usual: [] };
      if (url !== "/api/plans/draft") return {};
      if (!init) return { providers: [{ provider: "copilot", model: "planner-1" }], tracker: null, github_signed_in: false };
      sent.push(JSON.parse(init.body));
      return { plan: schedule.plan, problems: [], provider: "copilot", model: "planner-1", effort: null, tries: 1 };
    },
    confirmDialog: async () => true,
    draftModelPicker: { selected: () => ({ model: "planner-1", effort: null }), runsAt: () => null },
    renderPlanDraftModels() {}, syncPlanDraftImages() {}, planDraftImages: () => null, showPlanHint() {},
    renderPlanExplain() {}, schedulePlanCheck() {}, syncEditorModels() {}, syncEditorKind() {},
    editorTrack: { sync() {} }, PLAN_SUGGEST_SOURCES: {},
    planBuilder: {
      view: () => "text", reset() {}, active: () => false,
      setView: (view, { focus = true } = {}) => { if (view === "describe") app.showPlanDescribe({ focus }); },
    },
  });
  const drafting = async () => {
    await settled();
    $("#plan-draft-goal").value = "Summarize the open issues";
    await fire($("#plan-describe"), "submit");
    return sent.at(-1);
  };

  composer.value = schedule.plan;
  // The fake page's dataset has no delete, which opening on an edited schedule before relies on.
  name.removeAttribute("data-edit");
  app.openScheduleDialog();
  assert.ok(!$("#schedule-draft-field").hidden);
  name.value = "nightly";
  await fire($("#schedule-draft"), "click");
  assert.equal(dialog.open, false);
  assert.equal($("#plan-editor-page").hidden, false);
  assert.equal($("#plan-draft-for-schedule").hidden, false);
  assert.equal((await drafting()).for_schedule, true);
  assert.equal((await drafting()).for_schedule, true, "drafted again before the editor closes");
  app.planEditorClose();
  assert.equal(document.activeElement, $("#schedule-open"));
  app.openScheduleDialog();
  assert.equal(name.value, "nightly");
  dialog.close();

  app.openPlanDraft();
  assert.equal($("#plan-draft-for-schedule").hidden, true);
  assert.ok(!("for_schedule" in await drafting()), "a draft started elsewhere isn't for a schedule");
  app.planEditorClose();
  app.openScheduleDialog(schedule);
  assert.ok($("#schedule-draft-field").hidden, "only a new schedule offers a draft");
  dialog.close();

  // The Graph view's own Describe drafts for a schedule too, in the same visit only.
  for (const id of ["plan-editor-body", "plan-editor-tip", "plan-editor-graph", "plan-view", "plan-builder"]) {
    const node = document.createElement("div");
    node.setAttribute("id", id);
    document.body.append(node);
  }
  let graph;
  const builder = loadApp({ document, Node, state: {}, planText: {}, localStorage: { setItem() {} },
    planDesigner: { problemsOn: () => [], mount: (_, how) => {
      graph = how;
      return { draw() {} };
    } } });
  Object.assign(builder, { api: app.api, planEditorViewShown() {}, checkPlan: async () => {} });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "plan-builder.js"), "utf8"), builder, { filename: "plan-builder.js" });
  vm.runInContext('planBuilder.setView("graph", { focus: false })', builder);
  builder.setPlanDraftForSchedule(true);
  await graph.describe("Summarize");
  assert.deepEqual(sent.at(-1), { goal: "Summarize", for_schedule: true });
  builder.setPlanDraftForSchedule(false);
  await graph.describe("Summarize");
  assert.deepEqual(sent.at(-1), { goal: "Summarize" });
}

/** What the panel says of the two plan settings, and where each part leads. */
async function settings() {
  const say = (resume, delegate) => {
    vm.runInContext(`autoResumeEnabled = ${resume}; delegateSetting = ${delegate}`, app);
    app.renderScheduleSettings();
  };
  const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
  const line = $("#schedule-settings");
  const skips = $("#schedule-signoffs-skip");
  const [resume, signoffs] = line.querySelectorAll("a");
  assert.equal(words(line), "Failed runs resume on their own: not known yet · Your sign-offs: not known yet");
  assert.ok(skips.hidden);
  assert.equal(words(skips), "A scheduled plan that waits for your sign-off skips its next runs until you answer.");
  assert.equal(line.querySelectorAll("a").length, 2);
  assert.equal(resume.getAttribute("href"), "#settings/agent/auto-resume");
  assert.equal(signoffs.getAttribute("href"), "#settings/agent/delegate");
  for (const link of [resume, signoffs]) assert.equal(link.getAttribute("aria-label"), null, "its words are its name");

  for (const [on, delegated] of [[true, true], [false, true], [true, false], [false, false]]) {
    say(on, delegated);
    assert.equal(words(resume), `Failed runs resume on their own: ${on ? "on" : "off"}`);
    assert.equal(words(signoffs), `Your sign-offs: answered by ${delegated ? "the boss's model" : "you"}`);
    assert.equal(words(line), `${words(resume)} · ${words(signoffs)}`);
    assert.equal(skips.hidden, delegated);
  }

  // One known: nothing is claimed of the other.
  say(true, undefined);
  assert.equal(words(line), "Failed runs resume on their own: on · Your sign-offs: not known yet");
  assert.ok(skips.hidden);

  // Drawn again, the same or changed, a focused link stays the element that has the focus.
  say(true, false);
  signoffs.focus();
  const value = signoffs.querySelector("strong").firstChild;
  say(true, false);
  assert.equal(signoffs.querySelector("strong").firstChild, value, "nothing changed, nothing is written");
  say(false, true);
  assert.equal(document.activeElement, signoffs);
  assert.ok(signoffs.isConnected);
}

/** Each of the panel's links opens Settings at its setting, and Back returns to that link. */
async function links() {
  const layout = document.createElement("div");
  layout.className = "layout";
  document.body.append(layout);
  const panel = $("#schedule-settings").closest("section");
  layout.append(panel);
  mount(index, "header", 'class="topbar"');
  mount(index, "section", 'class="settings-page" id="settings"');
  loadUi("settings.js");
  const scrolled = [];
  Object.getPrototypeOf(layout).scrollIntoView = function scrollIntoView() {
    scrolled.push(this.getAttribute("data-setting") ?? this.id);
  };
  const follows = [];
  const wrote = [];
  const write = (...entry) => wrote.push(entry);
  app.history = { pushState: write, replaceState: write };
  const win = {
    location: { hash: "" }, addEventListener: (_, fn) => follows.push(fn),
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
  };
  const go = (hash) => {
    win.location.hash = hash;
    for (const follow of follows) follow();
  };
  app.initSettings(win);
  const page = $("#settings");
  assert.ok(page.hidden && !layout.hidden);
  const marked = () => document.querySelectorAll("[data-linked]").map((n) => n.getAttribute("data-setting"));
  const all = panel.querySelectorAll("#schedule-settings a");
  assert.equal(all.length, 2);
  for (const [at, id] of ["auto-resume", "delegate"].entries()) {
    const link = all[at];
    link.focus();
    go(link.getAttribute("href"));
    const card = $(`[data-setting="${id}"]`);
    assert.ok(!page.hidden && layout.hidden && !card.closest("[hidden]"), `${id}'s card shows in Settings`);
    assert.deepEqual(scrolled.splice(0), [id], `${id}'s card scrolls into view`);
    assert.equal(document.activeElement, document.getElementById(card.getAttribute("aria-labelledby")), `${id}'s heading has the focus`);
    assert.deepEqual(marked(), [id], `only ${id}'s card is marked`);

    go("");
    assert.ok(page.hidden && !layout.hidden, "Back shows the main page");
    assert.equal(document.activeElement, link, "Back returns to the link in Schedules");
    assert.deepEqual([scrolled, marked()], [[], []]);
  }

  // The link is in a pane that no longer shows, or didn't open Settings: the gear takes the focus.
  all[0].focus();
  go(all[0].getAttribute("href"));
  panel.hidden = true;
  go("");
  assert.equal(document.activeElement, $("#settings-open"));
  panel.hidden = false;
  document.body.focus();
  go("#settings/agent/delegate");
  go("");
  assert.equal(document.activeElement, $("#settings-open"));
  assert.deepEqual(wrote, [], "the page adds and replaces no history entry");
}

(async () => {
  const sections = { times, live, focus, fields, check, claimless, unverified, waits, delegated, draft, settings, links };
  for (const section of process.argv[2] ? [process.argv[2]] : Object.keys(sections)) {
    await sections[section]();
    console.log(`ok: ${section}`);
  }
})();
