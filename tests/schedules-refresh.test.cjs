// Live schedule reads and actions on the whole page (#4019).
"use strict";
const assert = require("node:assert/strict");
const { before, beforeEach, afterEach, test } = require("node:test");
const vm = require("node:vm");
const { $, Event, EventSource, answer, context, document, load, navigate, pageErrors, requests, settle, toasts,
  useVirtualClock, version } = require("./whole-page.cjs");

useVirtualClock(Date.UTC(2025, 0, 1));
answer("GET /api/state", {
  me: { name: "boss", short: "abc123", id: "abc123def456", profile: "boss", version,
    providers: ["copilot"], accounts: [], models: {}, shares: [], ui_hosts: [], ui_hosts_link_only: [] },
  peers: [], trusted: [], squads: [], tasks: [], feed: [], ignored: [], approvals: [], seq: 1,
});
const path = "/api/schedules";
const get = `GET ${path}`;
const list = (changes, name = "Europe/Paris") => ({
  schedules: [{ name: "daily", enabled: true, running: false, when: "daily 09:00",
    when_parts: { days: [], time: "09:00" }, steps: 1, plan: "note @worker Read README.md", ...changes }],
  time_zone: { name, offset_seconds: name === "UTC" ? 0 : 3600 },
});
const active = list({}, "UTC");
const paused = list({ enabled: false });
const running = list({ running: true, last_status: "running" }, "UTC");
const finished = list({ last_status: "passed", last_run_id: "run-42" });
const reads = () => requests.filter((r) => r.method === "GET" && r.path === path).length;
const card = () => $("#schedule-list [data-schedule=daily]");
const button = (label) => card().querySelectorAll("button").find((b) => b.textContent === label);
const state = () => vm.runInContext("state", context);
const plansPath = "/api/plans/settings";
const plans = { "auto-resume": { enabled: true }, delegate: { enabled: true }, "keep-awake": { mode: "off", status: "off" } };
const planReads = () => requests.filter((r) => r.method === "GET" && r.path === plansPath).length;
const says = () => $("#schedule-settings").textContent.replace(/\s+/g, " ").trim();
/** Checks what the panel says of the two settings, and that its sign-off sentence fits. */
function checkSettings(resume, delegated) {
  assert.equal(says(), `Failed runs resume on their own: ${resume ? "on" : "off"} · `
    + `Your sign-offs: answered by ${delegated ? "the boss's model" : "you"}`);
  assert.equal($("#schedule-signoffs-skip").hidden, delegated);
}
/** The agent's settings change elsewhere: its next answer has them, and its event says so. */
async function settingsChange(resume, delegated) {
  plans["auto-resume"] = { enabled: resume };
  plans.delegate = { enabled: delegated };
  const from = planReads();
  EventSource.last.send({ type: "plan-settings" });
  await settle();
  assert.equal(planReads(), from + 1, "one refresh");
}
const visible = (shown) => {
  $("#schedules-h").closest("section").listInView = shown;
  context.readsShown();
};
function events(count = 1) {
  for (let i = 0; i < count; i++) EventSource.last.send({ type: "schedules" });
}

// Queue each reply separately, including any read that tries to get ahead of the held one.
function hold(key = get) {
  const pending = [];
  answer(key, () => new Promise((resolve) => pending.push(resolve)));
  return async (value) => {
    assert.equal(pending.length, 1, `one ${key} in flight`);
    pending.shift()(value);
    await settle();
  };
}

function checkPaused() {
  assert.equal(card().querySelector(".task-top .tag").textContent, "Paused");
  assert.ok(button("Resume") && !button("Resume").disabled);
  assert.notEqual(button("Resume").getAttribute("aria-disabled"), "true");
  assert.equal(button("Pause"), undefined);
  assert.equal(state().schedules[0].enabled, false);
  assert.equal(state().scheduleZone.name, "Europe/Paris");
}

function checkFinished() {
  assert.equal(card().querySelector(".task-top .tag").textContent, "Active");
  assert.equal(card().querySelector(".last-run .tag")?.textContent, "Passed");
  assert.ok(button("Open run"));
  assert.equal(button("Run now").disabled, false);
  assert.ok(!context.buttonBusy(button("Run now")));
  assert.equal(state().schedules[0].running, false);
  assert.equal(state().schedules[0].last_status, "passed");
  assert.equal(state().schedules[0].last_run_id, "run-42");
  assert.equal(state().scheduleZone.name, "Europe/Paris");
}

async function checkOpenRun() {
  const from = requests.length;
  answer("GET /api/runs/run-42", { verdict: "Passed", summary: { passed: true }, signatures: [], report: "Evidence" });
  button("Open run").click();
  await settle();
  assert.equal($("#run-h").textContent, "Evidence run run-42");
  assert.equal($("#run-verdict").textContent, "Passed");
  assert.deepEqual(requests.slice(from).filter((r) => r.path.startsWith("/api/runs/"))
    .map((r) => `${r.method} ${r.path}`), ["GET /api/runs/run-42"]);
  $("#run-dialog").close();
}

before(async () => {
  await load();
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq: 1 }, "opened");
  await settle();
  assert.equal(reads(), 0);
  assert.equal(planReads(), 0, "the settings wait until the panel shows");
  answer(get, active);
  // The settings' first read fails: the panel claims nothing until one answers.
  answer(`GET ${plansPath}`, { status: 503, body: { error: "Busy" } });
  answer("GET /api/runs", { runs: [], resuming: [], auto_resumes: [], run_links: [] });
  answer("GET /api/workers", { workers: [], folders: [], profile: "boss" });
  visible(true);
  await settle();
  assert.equal(reads(), 1);
  assert.equal(planReads(), 1);
  assert.equal(says(), "Failed runs resume on their own: not known yet · Your sign-offs: not known yet");
  assert.ok($("#schedule-signoffs-skip").hidden);
  answer(`GET ${plansPath}`, () => structuredClone(plans));
  await context.loadState();
  await settle();
  assert.equal(planReads(), 2, "the page's next refresh reads them again");
  checkSettings(true, true);
});
beforeEach(async () => {
  answer(get, active);
  events();
  await settle();
  assert.ok(button("Pause"));
});
afterEach(() => {
  assert.deepEqual(pageErrors.map(String), []);
  assert.deepEqual(requests.filter((r) => r.path.startsWith(path) && r.status === null), []);
});

test("an old Active read cannot undo Pause, even before reconciliation", async () => {
  const reply = hold();
  events();
  await settle();
  answer(`PATCH ${path}/daily`, paused);
  button("Pause").click();
  await settle();
  checkPaused();
  await reply(active);
  checkPaused();
  await reply(paused);
  checkPaused();
});

test("Pause shows at once when its own event starts a read before its reply", async () => {
  const pause = hold(`PATCH ${path}/daily`);
  const reply = hold();
  button("Pause").click();
  await settle();
  events();
  await settle();
  await pause(paused);
  checkPaused();
  await reply(active);
  checkPaused();
  await reply(paused);
  checkPaused();
});

test("a read from before Pause applied cannot suppress its later reply", async () => {
  const other = { ...active.schedules[0], name: "other" };
  const both = (daily, changes) => ({ ...daily, schedules: [daily.schedules[0], { ...other, ...changes }] });
  answer(get, both(list({}), { running: true, last_status: "running" }));
  events();
  await settle();
  const pause = hold(`PATCH ${path}/daily`);
  const reply = hold();
  button("Pause").click();
  await settle();
  events();
  await settle();
  // This read has the other schedule's finish, but not the pause.
  await reply(both(list({}), { last_status: "passed", last_run_id: "run-7" }));
  assert.ok(button("Pause"));
  await pause(both(paused, { running: true, last_status: "running" }));
  checkPaused();
  assert.equal(state().schedules[1].last_run_id, "run-7", "the reply cannot hide the other finish");
  await reply(paused);
  checkPaused();
});

test("a finished run shows while a save started after its read is still checking", async () => {
  const save = hold(`PUT ${path}/daily`);
  const reply = hold();
  events();
  await settle();
  answer("POST /api/schedule-check", {});
  button("Edit").click();
  await settle();
  $("#schedule-form").dispatchEvent(new Event("submit"));
  await settle();
  await reply(finished);
  checkFinished();
  const edited = list({ when: "daily 11:00", last_status: "passed", last_run_id: "run-42" });
  await save(edited);
  checkFinished();
  assert.equal(state().schedules[0].when, "daily 11:00");
  await reply(edited);
  checkFinished();
});

test("events arriving during every read cannot freeze the list", async () => {
  const reply = hold();
  events();
  await settle();
  events();
  await reply(running);
  events();
  await reply(finished);
  checkFinished();
  await reply(finished);
  checkFinished();
});

test("a Running read arriving after Resume cannot hide a finished run", async () => {
  answer(`PATCH ${path}/daily`, paused);
  button("Pause").click();
  await settle();
  checkPaused();
  const reply = hold();
  events();
  await settle();
  answer(`PATCH ${path}/daily`, finished);
  button("Resume").click();
  await settle();
  checkFinished();
  await reply(running);
  checkFinished();
  await checkOpenRun();
  await reply(finished);
});

test("a late Run now reply cannot hide the verdict or redirect Open run", async (t) => {
  const started = hold(`POST ${path}/daily/run`);
  const reply = hold();
  const load = context.beginLoad();
  t.after(() => context.endLoad(load));
  button("Run now").click();
  await settle();
  events();
  await settle();
  // The finish arrives during the first read, with the action reply still on its way.
  events();
  await reply(running);
  await reply(finished);
  checkFinished();
  await started(running);
  checkFinished();
  assert.ok(toasts().some((t) => t.includes("Started 'daily'")));
  await checkOpenRun();
  await reply(finished);
  checkFinished();
});

test("a late Delete cannot remove a replacement with the same name", async () => {
  const deleted = hold(`DELETE ${path}/daily`);
  const reply = hold();
  button("Delete").click();
  $("#confirm-ok").click();
  await settle();
  assert.ok(context.buttonBusy(button("Delete")));
  events();
  await settle();
  await reply(paused);
  await deleted({ schedules: [], time_zone: active.time_zone });
  checkPaused();
  assert.ok(!context.buttonBusy(button("Delete")));
  await reply(paused);
});

test("a late Delete leaves an identical recreated schedule for the fresh read to confirm", async () => {
  const none = { schedules: [], time_zone: active.time_zone };
  for (const [fresh, count] of [[active, 1], [none, 0]]) {
    const deleted = hold(`DELETE ${path}/daily`);
    const reply = hold();
    button("Delete").click();
    $("#confirm-ok").click();
    await settle();
    events();
    await settle();
    await reply(active);
    await deleted(none);
    assert.ok(card(), "the late Delete reply cannot hide the row the newer read shows");
    assert.ok(!context.buttonBusy(button("Delete")));
    await reply(fresh);
    assert.equal(state().schedules.length, count);
    assert.equal(Boolean(card()), count === 1, "the fresh read decides");
  }
});

test("a skipped read's finished run shows if its follow-up fails, but never replaces newer rows", async () => {
  answer(get, running);
  events();
  await settle();
  const reply = hold();
  const failed = { status: 503, body: { error: "Follow-up failed" } };
  events();
  await settle();
  events();
  await reply(finished);
  assert.equal(card().querySelector(".task-top .tag").textContent, "Running", "the follow-up is to draw");
  await reply(failed);
  checkFinished();
  await checkOpenRun();

  // This time the follow-up succeeds, so a later failure has nothing to fall back to.
  // A read is skipped only after one that drew.
  events();
  await settle();
  await reply(finished);
  events();
  await settle();
  events();
  await reply(running);
  checkFinished();
  await reply(finished);
  checkFinished();
  events();
  await settle();
  await reply(failed);
  checkFinished();
});

test("a page read after invalidation cannot share the pending pre-change answer", async (t) => {
  const load = context.beginLoad();
  t.after(() => context.endLoad(load));
  const from = reads();
  const reply = hold();
  context.loadSchedules();
  await settle();
  context.loadChanged();
  context.loadSchedules();
  context.loadSchedules();
  await settle();
  assert.equal(reads(), from + 1);
  await reply(running);
  assert.equal(reads(), from + 2);
  assert.equal(card().querySelector(".task-top .tag").textContent, "Active");
  await reply(paused);
  checkPaused();
  await context.loadSchedules();
  assert.equal(reads(), from + 2);
  checkPaused();
});

test("50 events during a read need only one fresh follow-up", async () => {
  const from = reads();
  const reply = hold();
  context.loadSchedules();
  await settle();
  events(50);
  await settle();
  assert.equal(reads() - from, 1);
  await reply(running);
  assert.equal(reads() - from, 2);
  await reply(finished);
  assert.equal(reads() - from, 2);
  checkFinished();
});

test("hidden changes wait for either view, including changes during a follow-up", async () => {
  const from = reads();
  const reply = hold();
  visible(false);
  events(50);
  await settle();
  assert.equal(reads(), from);
  navigate("#start");
  await settle();
  await reply(paused);
  checkPaused();
  assert.equal(reads(), from + 1);
  events();
  await settle();
  events();
  await reply(active);
  assert.equal(reads(), from + 3);
  events(50);
  navigate("#");
  await settle();
  await reply(running);
  assert.equal(reads(), from + 3);
  visible(true);
  await settle();
  await reply(finished);
  checkFinished();
  navigate("#start");
  await settle();
  navigate("#");
  await settle();
  assert.equal(reads(), from + 4, "the other gate has no second read waiting");
});

test("showing Get started before the first read settles keeps exactly one follow-up", async () => {
  const from = reads();
  const reply = hold();
  events();
  await settle();
  visible(false);
  events(50);
  await settle();
  assert.equal(reads(), from + 1);
  navigate("#start");
  await settle();
  assert.equal(reads(), from + 1);
  await reply(running);
  assert.equal(reads(), from + 2);
  await reply(finished);
  checkFinished();
  navigate("#");
  visible(true);
  await settle();
  assert.equal(reads(), from + 2);
});

test("a failed read reports once, retains later changes and does not retry on its own", async (t) => {
  const load = context.beginLoad();
  t.after(() => context.endLoad(load));
  const from = reads();
  const reply = hold();
  events();
  await settle();
  events(50);
  await reply({ status: 503, body: { error: "Schedules busy" } });
  await reply({ status: 503, body: { error: "Schedules unavailable" } });
  assert.equal(reads() - from, 2);
  for (const message of ["Schedules busy", "Schedules unavailable"]) {
    assert.equal(toasts().filter((t) => t.includes(message)).length, 1);
  }
  answer(get, finished);
  await Promise.all([context.loadSchedules(), context.loadSchedules()]);
  await context.loadSchedules();
  assert.equal(reads() - from, 3, "normal reads share the new answer, not the failed one");
  checkFinished();
});

test("overlapping actions reconcile in server order after both settle", async () => {
  const from = reads();
  const save = hold(`PUT ${path}/daily`);
  const pause = hold(`PATCH ${path}/daily`);
  const reply = hold();
  button("Pause").click();
  answer("POST /api/schedule-check", {});
  button("Edit").click();
  await settle();
  $("#when-time").value = "11:00";
  $("#schedule-form").dispatchEvent(new Event("submit"));
  await settle();
  const edited = { when: "daily 11:00", when_parts: { days: [], time: "11:00" } };
  await save({ ...list(edited), warnings: ["Worker offline"] });
  assert.equal($("#schedule-warning").textContent, "Worker offline");
  assert.equal($("#schedule-cancel").textContent, "Done");
  assert.ok(!context.buttonBusy($("#schedule-submit")));
  $("#schedule-cancel").click();
  assert.equal(reads(), from);
  await pause(paused);
  assert.equal(state().schedules[0].when, "daily 11:00");
  checkPaused();
  await reply(list({ ...edited, enabled: false }));
  checkPaused();
  assert.equal(state().schedules[0].when, "daily 11:00");
});

test("each setting changed elsewhere shows within one refresh, and a focused link keeps the focus", async () => {
  assert.ok($("#settings-template")?.content, "Settings hasn't been opened yet");
  const [resume, signoffs] = $("#schedule-settings").querySelectorAll("a");
  for (const [link, off] of [[resume, [false, true]], [signoffs, [true, false]]]) {
    link.focus();
    await settingsChange(...off);
    checkSettings(...off);
    assert.equal(document.activeElement, link);
    await settingsChange(...off);
    assert.equal(document.activeElement, link, "nothing changed");
    await settingsChange(true, true);
    checkSettings(true, true);
    assert.equal(document.activeElement, link);
  }
  // A change made with the command line sends no event: the page's own refresh shows it.
  plans["auto-resume"] = { enabled: false };
  await context.loadState();
  await settle();
  checkSettings(false, true);
  await settingsChange(true, true);
});

test("a read that fails keeps what the panel last knew", async () => {
  await settingsChange(true, false);
  answer(`GET ${plansPath}`, { status: 503, body: { error: "Busy" } });
  EventSource.last.send({ type: "plan-settings" });
  await settle();
  checkSettings(true, false);
  answer(`GET ${plansPath}`, () => structuredClone(plans));
  await settingsChange(true, true);
  checkSettings(true, true);
});

test("each setting changed on this page's Settings shows in the panel once saved", async () => {
  navigate("#settings/agent");
  await settle();
  for (const [name, button, off] of [["auto-resume", "#plan-auto-resume", [false, true]], ["delegate", "#plan-delegate", [true, false]]]) {
    answer(`PUT /api/plans/${name}`, (sent) => {
      plans[name] = sent;
      return sent;
    });
    for (const now of [off, [true, true]]) {
      const from = planReads();
      $(button).click();
      await settle();
      checkSettings(...now);
      assert.equal(planReads(), from, "the save's own answer is enough");
    }
  }
  navigate("#");
  await settle();
});

async function startSave() {
  answer("POST /api/schedule-check", {});
  button("Edit").click();
  await settle();
  $("#schedule-form").dispatchEvent(new Event("submit"));
  await settle();
}

test("a skipped read drawn for its failed follow-up keeps what action replies showed", async () => {
  const none = { schedules: [], time_zone: active.time_zone };
  const failed = { status: 503, body: { error: "Follow-up failed" } };
  const reply = hold();
  events();
  await settle();
  await reply(running);

  // A Pause overlapping the skipped read shows with that read's verdict.
  const pause = hold(`PATCH ${path}/daily`);
  events();
  await settle();
  button("Pause").click();
  await settle();
  events();
  await reply(finished);
  await pause(list({ enabled: false, running: true, last_status: "running" }));
  assert.ok(button("Resume"));
  await reply(failed);
  checkPaused();
  assert.equal(card().querySelector(".last-run .tag")?.textContent, "Passed");
  await reply(active);

  // A save sent after the skipped read arrived is newer, even if it changes nothing on screen.
  const save = hold(`PUT ${path}/daily`);
  events();
  await settle();
  events();
  await reply(paused);
  await startSave();
  await save(active);
  await reply(failed);
  assert.ok(button("Pause"), "the older read cannot undo the save's reply");
  await reply(active);

  // The skipped read was sent before the save, so it can't remove the row the save's reply has.
  events();
  await settle();
  await startSave();
  events();
  await reply(none);
  await save(active);
  await reply(failed);
  assert.ok(card(), "the older read cannot hide the row the save's reply shows");
  await reply(none);
  assert.equal(card(), null, "the fresh read confirms the deletion");
});

test("a save confirming what is on screen keeps it over an overlapping skipped read", async () => {
  const at = (hour) => ({ when: `daily ${hour}:00`, when_parts: { days: [], time: `${hour}:00` } });
  const reply = hold();
  const save = hold(`PUT ${path}/daily`);
  events();
  await settle();
  await startSave();
  events();
  await reply(list({ ...at("11"), plan: "note @worker Read SECURITY.md", last_status: "passed", last_run_id: "run-42" }));
  await save(list(at("09")));
  await reply({ status: 503, body: { error: "Follow-up failed" } });
  assert.equal(state().schedules[0].when, "daily 09:00", "the older read cannot undo the save");
  assert.equal(state().schedules[0].plan, "note @worker Read SECURITY.md", "the save did not set the plan");
  checkFinished();
  await reply(active);
});

test("a schedule created before the first list shows when that list's read is skipped", async () => {
  delete state().schedules;
  delete state().scheduleZone;
  const create = hold(`POST ${path}`);
  const reply = hold();
  answer("POST /api/schedule-check", {});
  $("#composer-input").value = "note @worker Read README.md";
  context.openScheduleDialog();
  $("#schedule-name").value = "daily";
  $("#when-repeat").value = "daily";
  $("#when-time").value = "09:00";
  $("#schedule-form").dispatchEvent(new Event("submit"));
  await settle();
  events();
  await settle();
  events();
  await reply(list({ name: "other" }));
  assert.equal(state().schedules, undefined, "the first list is left to the follow-up");
  await create(list({}));
  assert.equal($("#schedule-error").textContent, "");
  assert.ok(!$("#schedule-dialog").open);
  assert.ok(card());
  assert.equal(state().scheduleZone.name, "Europe/Paris");
  $("#composer-input").value = "";
  await reply(active);
  // The create overlapped the follow-up too, so the list is read once more.
  await reply(active);
});

test("a late Pause reply shows with the same schedule's newer verdict", async () => {
  answer(get, running);
  events();
  await settle();
  const pause = hold(`PATCH ${path}/daily`);
  const reply = hold();
  button("Pause").click();
  await settle();
  events();
  await settle();
  await reply(finished);
  checkFinished();
  await pause(list({ enabled: false, running: true, last_status: "running" }, "UTC"));
  checkPaused();
  assert.equal(card().querySelector(".last-run .tag")?.textContent, "Passed");
  await checkOpenRun();
  await reply(list({ enabled: false, last_status: "passed", last_run_id: "run-42" }));
  checkPaused();
});

test("a save started after a read cannot hide the verdict that read showed", async () => {
  answer(get, running);
  events();
  await settle();
  const reply = hold();
  events();
  await settle();
  const save = hold(`PUT ${path}/daily`);
  await startSave();
  await reply(finished);
  checkFinished();
  await save(list({ when: "daily 11:00", running: true, last_status: "running" }));
  checkFinished();
  assert.equal(state().schedules[0].when, "daily 11:00");
  await reply(list({ when: "daily 11:00", last_status: "passed", last_run_id: "run-42" }));
});

test("a save started after Pause cannot undo it or keep the next run", async () => {
  const pause = hold(`PATCH ${path}/daily`);
  const save = hold(`PUT ${path}/daily`);
  const reply = hold();
  button("Pause").click();
  await startSave();
  await pause(paused);
  checkPaused();
  await save(list({ when: "daily 11:00", next_unix: 1735725600, next_runs: [1735725600] }));
  checkPaused();
  assert.equal(state().schedules[0].when, "daily 11:00");
  assert.equal(state().schedules[0].next_unix, null);
  await reply(list({ when: "daily 11:00", enabled: false }));
});

test("a late Pause reply cannot undo a later Resume", async () => {
  const pause = hold(`PATCH ${path}/daily`);
  const reply = hold();
  button("Pause").click();
  await settle();
  events();
  await settle();
  await reply(paused);
  checkPaused();
  answer(`PATCH ${path}/daily`, list({}));
  button("Resume").click();
  await settle();
  assert.ok(button("Pause"));
  await pause(paused);
  assert.ok(button("Pause"), "the switch looks as it did at first, but changed twice since");
  await reply(list({}));
});

test("a merged next run keeps its offset across a clock change", async () => {
  const at = (iso) => Date.parse(iso) / 1000;
  const next = at("2025-03-31T07:00Z");
  const last = at("2024-12-31T08:00Z");
  const time = (unix) => card().querySelectorAll("time")
    .find((t) => t.getAttribute("datetime") === new Date(unix * 1000).toISOString());
  const zone = (offset_seconds, offsets) => ({ name: "Europe/Paris", offset_seconds, offsets });
  for (const [then, now] of [
    [zone(3600, { [next]: 7200 }), zone(3600, {})],
    // The clocks changed between the replies, so the late one's current offset isn't the shown one.
    [zone(7200, { [last]: 3600 }), zone(3600, {})],
  ]) {
    answer(get, running);
    events();
    await settle();
    const save = hold(`PUT ${path}/daily`);
    const reply = hold();
    await startSave();
    events();
    await settle();
    await reply({ ...list({ last_status: "passed", last_run_id: "run-42", last_run_unix: last }), time_zone: now });
    const saved = { when: "mon 09:00", when_parts: { days: ["mon"], time: "09:00" }, next_unix: next, last_run_unix: last };
    await save({ ...list({ ...saved, running: true, last_status: "running" }), time_zone: then });
    checkFinished();
    assert.match(time(next).textContent, /\b0?9:00\b/);
    assert.match(time(last).getAttribute("title"), /\b0?9:00\b/);
    assert.equal(state().scheduleZone.offset_seconds, 3600);
    await reply({ ...list({ ...saved, last_status: "passed", last_run_id: "run-42" }), time_zone: then });
  }
});

test("an unchanged save overlapping a skipped read still shows the clock change both report", async () => {
  const last = Date.parse("2024-12-31T08:00Z") / 1000;
  const at = (offset_seconds, offsets) => ({ ...list({ last_status: "passed", last_run_id: "run-42",
    last_run_unix: last }), time_zone: { name: "Europe/Paris", offset_seconds, offsets } });
  answer(get, at(3600));
  events();
  await settle();
  const save = hold(`PUT ${path}/daily`);
  const reply = hold();
  await startSave();
  events();
  await settle();
  events();
  await reply(at(7200, { [last]: 3600 }));
  await save(at(7200, { [last]: 3600 }));
  await reply({ status: 503, body: { error: "Follow-up failed" } });
  assert.equal(state().scheduleZone.offset_seconds, 7200);
  assert.match(card().querySelector("time").getAttribute("title"), /\b0?9:00\b/, "the earlier run keeps its own offset");
  button("Edit").click();
  await settle();
  assert.match($("#when-zone").textContent, /UTC\+02:00/);
  $("#schedule-cancel").click();
  await reply(active);
});

test("a refused edit releases both buttons and still reconciles an earlier Pause", async () => {
  const pause = hold(`PATCH ${path}/daily`);
  const save = hold(`PUT ${path}/daily`);
  const reply = hold();
  const from = reads();
  button("Pause").click();
  answer("POST /api/schedule-check", {});
  button("Edit").click();
  await settle();
  $("#schedule-form").dispatchEvent(new Event("submit"));
  await settle();
  await pause(paused);
  assert.ok(!context.buttonBusy(button("Pause")));
  assert.equal(reads(), from);
  await save({ status: 400, body: { error: "Invalid schedule", warnings: ["Worker offline"] } });
  assert.ok($("#schedule-dialog").open);
  assert.equal($("#schedule-error").textContent, "Invalid schedule");
  assert.equal($("#schedule-warning").textContent, "Worker offline");
  assert.ok(!context.buttonBusy($("#schedule-submit")));
  await reply(paused);
  checkPaused();
  assert.equal(reads(), from + 1);
  $("#schedule-cancel").click();
});

test("a superseded save still finishes the dialog and shows its warning", async () => {
  const save = hold(`PUT ${path}/daily`);
  const reply = hold();
  answer("POST /api/schedule-check", {});
  button("Edit").click();
  await settle();
  $("#schedule-form").dispatchEvent(new Event("submit"));
  await settle();
  events();
  await settle();
  await reply(finished);
  const saved = list({ next_unix: 1735722000 }, "UTC");
  await save({ ...saved, warnings: ["Check this schedule"] });
  checkFinished();
  assert.equal($("#schedule-warning").textContent, "Check this schedule");
  assert.equal($("#schedule-h").textContent, `Saved 'daily'; next run ${context.when(1735722000, saved.time_zone)}`);
  assert.equal($("#schedule-cancel").textContent, "Done");
  assert.ok(!context.buttonBusy($("#schedule-submit")));
  $("#schedule-cancel").click();
  await reply(finished);
  checkFinished();
});
