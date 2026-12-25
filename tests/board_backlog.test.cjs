// Board items > Backlog against the API shapes of src/ui/backlog.rs.
"use strict";
const assert = require("node:assert/strict");
const { $, Event, answer, context, document, load, navigations, pageErrors, requests, settle, useVirtualClock, version } = require("./whole-page.cjs");

const clock = useVirtualClock(Date.UTC(2026, 11, 24, 12));
const root = "/api/tracker/backlog";
const repo = "acme/app";
const path = (suffix = "") => `${root}${suffix}?repo=acme%2Fapp`;
const writes = () => requests.filter((r) => r.path.startsWith(root) && r.method !== "GET");
const settings = {
  enabled: false, paused: false, order: "priority", manual: [], next: [], set_size: 5,
  gap_secs: 60, wait_for_release: false, grace_secs: 2700, auto_draft: true,
};
const run = { repo, settings, current: [], awaiting_release: false, next: [], waiting: [] };
const refused = { repository: `github.com/${repo}`, number: 8, why: "C-1 will end unverified", run: null };
answer("GET /api/state", {
  me: { name: "boss", profile: "boss", version, providers: [], accounts: [], models: {}, shares: [] },
  peers: [], trusted: [], squads: [], tasks: [], ignored: [], approvals: [], feed: [], seq: 1,
  counts: { needs_you: 1 }, backlog_needs_you: [refused],
});
const type = (selector, value) => {
  const input = $(selector);
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
};
const click = async (selector) => {
  const button = $(selector);
  assert.ok(button && !button.closest("[hidden]"), `${selector} is shown`);
  button.focus();
  button.click();
  await settle();
};
const escape = async () => {
  document.activeElement.dispatchEvent(new Event("keydown", { key: "Escape", bubbles: true }));
  await settle();
};

async function controls() {
  answer("GET /api/tracker/items", { repo, items: [], board: { title: "Roadmap" } });
  answer(`GET ${path()}`, run);
  const save = (change) => {
    Object.assign(settings, change);
    return { repo, settings };
  };
  answer(`PUT ${path()}`, save);
  await context.openTrackerItems();
  assert.ok(!requests.some((r) => r.path.startsWith(root)), "listing the Board doesn't start grace clocks");
  await click("#tracker-backlog");
  assert.match($("#backlog-status").textContent, /acme\/app · Off/);
  assert.ok($("#backlog-pause").hidden);
  await click("#backlog-settings");
  assert.equal(document.activeElement, $("#backlog-enabled"));
  assert.equal($("#backlog-size").value, "5");
  assert.equal($("#backlog-grace").value, "2700");
  await click("#backlog-enabled");
  type("#backlog-order", "manual");
  type("#backlog-manual", "#9, 8, 7");
  type("#backlog-first", "7, 0");
  type("#backlog-gap", "90");
  type("#backlog-grace", "600");
  await click("#backlog-draft");
  await click("#backlog-release");
  for (const size of ["0", "11", "1.5"]) {
    type("#backlog-size", size);
    await click("#backlog-save");
    assert.equal($("#backlog-size").getAttribute("aria-invalid"), "true");
    assert.equal($("#backlog-first").getAttribute("aria-invalid"), "true");
    assert.equal(writes().length, 0);
  }
  type("#backlog-first", "7");
  type("#backlog-size", "10");
  await click("#backlog-save");
  assert.deepEqual(writes().at(-1).body, {
    enabled: true, order: "manual", manual: [9, 8, 7], next: [7], set_size: 10,
    gap_secs: 90, wait_for_release: true, grace_secs: 600, auto_draft: false,
  });
  assert.ok(!$("#backlog-settings-dialog").open);
  let finishPause;
  answer(`PUT ${path()}`, new Promise((resolve) => { finishPause = resolve; }));
  await click("#backlog-pause");
  assert.deepEqual(writes().at(-1).body, { paused: true });
  assert.equal($("#backlog-pause").getAttribute("aria-disabled"), "true");
  assert.equal($("#backlog-pause").textContent, "Pausing…");
  finishPause(save(writes().at(-1).body));
  await settle();
  answer(`PUT ${path()}`, save);
  assert.equal($("#backlog-pause").textContent, "Resume");
  await click("#backlog-pause");
  assert.deepEqual(writes().at(-1).body, { paused: false });
  await click("#backlog-settings");
  type("#backlog-first", "");
  type("#backlog-size", "1");
  await click("#backlog-enabled");
  await click("#backlog-save");
  assert.deepEqual(writes().at(-1).body, { enabled: false, next: [], set_size: 1 });

  const other = "acme/lib";
  answer(`GET ${root}?repo=acme%2Flib`, { ...run, repo: other, settings: { ...settings, enabled: true } });
  type("#backlog-repo", other);
  assert.ok($("#backlog-run").hidden);
  await click("#backlog-refresh");
  await click("#backlog-settings");
  assert.match($("#backlog-settings-h").textContent, /acme\/lib/);
  type("#backlog-order", "severity");
  answer(`PUT ${root}?repo=acme%2Flib`, { status: 400, body: { error: "Couldn't save this repository." } });
  await click("#backlog-save");
  assert.equal(writes().at(-1).path, `${root}?repo=acme%2Flib`);
  assert.deepEqual(writes().at(-1).body, { order: "severity" });
  assert.equal($("#backlog-settings-error").textContent, "Couldn't save this repository.");
  assert.equal($("#backlog-order").value, "severity");
  await escape();
  assert.equal(document.activeElement, $("#confirm-cancel"));
  await click("#confirm-ok");
  assert.ok(!$("#backlog-settings-dialog").open);
}

async function attention() {
  const list = $("#needs-you-list");
  assert.match(list.textContent, /Backlog #8.*github.com\/acme\/app.*C-1 will end unverified/);
  assert.equal($("#tasks-pane-needs-you-count").textContent, "1 needs you");
  const update = async (items) => {
    context.applyEvent({ type: "backlog-needs-you", backlog_needs_you: items });
    await clock.advance(100);
  };
  await update([refused, { ...refused, number: 7, why: "step failed", run: "run-7" }]);
  assert.match(list.textContent, /Backlog #7.*step failed/);
  const open = context.openRun;
  let opened;
  context.openRun = (id) => { opened = id; };
  await click('[data-needs-you-go="backlog:github.com/acme/app#7"]');
  assert.equal(opened, "run-7");
  context.openRun = open;
  answer(`GET ${path()}`, run);
  answer(`GET ${path("/8/plan")}`, { plan: null });
  await click('[data-needs-you-go="backlog:github.com/acme/app#8"]');
  assert.equal($("#backlog-item-h").textContent, "Plan and blockers for acme/app#8");
  await click("#backlog-item-cancel");
  await click("#backlog-close");
  await update([]);
  assert.ok($("#needs-you").hidden && $("#tasks-pane-needs-you").hidden);
}

async function status() {
  const until = clock.now() / 1000 + 2700;
  Object.assign(run, {
    current: [1, 2], awaiting_release: true,
    next: [{ number: 3, title: "Build", action: "start" }, { number: 4, title: "Write", action: "draft" }],
    waiting: [
      { number: 5, title: "Ship", reason: "blocked_by", issues: [{ number: 1 }, { number: 2, repo: "acme/lib" }] },
      { number: 6, title: "Test", reason: "person", until_unix: until },
      { number: 7, title: "Docs", reason: "person", until_unix: null },
      { number: 8, title: "Retry", reason: "draft_refused", why: "<b>claim will end unverified</b>" },
      { number: 9, title: "Wait", reason: "gap", until_unix: until - 2650 },
      ...["set", "release", "off", "paused", "drafting", "approval"].map((reason, i) => ({ number: 10 + i, title: "Later", reason })),
      { number: 16, title: "Together", reason: "combined", items: 3 },
    ],
  });
  type("#backlog-repo", repo);
  await click("#backlog-refresh");
  assert.match($("#backlog-current").textContent, /#1, #2 · Waiting for the release/);
  assert.match($("#backlog-next").textContent, /#3 Build.*Start the approved plan.*#4 Write.*Draft a plan/);
  const waiting = $("#backlog-waiting");
  const reasons = [/Blocked by #1, acme\/lib#2/, /a person.*45m 0s left/, /no deadline/,
    /Draft refused: <b>claim will end unverified<\/b>/, /Gap.*50s left/, /place in the set/,
    /Waiting for the release/, /Backlog is off/, /Backlog is paused/, /Drafting a plan now/,
    /Waiting for approval/, /Combined plan needs 3 places/];
  const rows = waiting.querySelectorAll("li");
  assert.equal(rows.length, reasons.length);
  reasons.forEach((reason, i) => assert.match(rows[i].textContent, reason));
  assert.equal(waiting.querySelector("b"), null);
  const reads = () => requests.filter((r) => r.path === path()).length;
  const before = reads();
  await clock.advance(2000);
  assert.match(waiting.textContent, /44m 58s left/);
  assert.match(waiting.textContent, /48s left/);
  assert.equal(reads(), before);
}

async function item() {
  const planPath = path("/5/plan");
  const blockPath = path("/5/blocked-by");
  answer(`GET ${planPath}`, { plan: null });
  answer(`PUT ${blockPath}`, (body) => ({ repo, number: 5, ...body }));
  await click('#backlog-waiting [data-issue="5"]');
  assert.match($("#backlog-blockers").textContent, /#1, acme\/lib#2/);
  type("#backlog-blocker", "acme/lib#2");
  await click("#backlog-remove");
  assert.equal(document.activeElement, $("#confirm-cancel"));
  await click("#confirm-cancel");
  assert.ok(!writes().some((r) => r.path === blockPath));
  await click("#backlog-remove");
  await click("#confirm-ok");
  assert.equal(writes().at(-1).path, blockPath);
  assert.deepEqual(writes().at(-1).body, { blocker: { repo: "acme/lib", number: 2 }, blocked: false });
  type("#backlog-blocker", "#11");
  await click("#backlog-add");
  await click("#confirm-ok");
  assert.deepEqual(writes().at(-1).body, { blocker: 11, blocked: true });

  const text = " build @alice:app Ship it\n";
  const plan = { text, check: [], approved: false };
  type("#backlog-plan", "bad");
  answer(`PUT ${planPath}`, { plan: { ...plan, text: "bad", check: [{ message: "will end unverified", error: false }] } });
  await click("#backlog-plan-save");
  assert.match($("#backlog-findings").textContent, /will end unverified/);
  assert.ok($("#backlog-approve").hidden);
  type("#backlog-plan", text);
  answer(`PUT ${planPath}`, { plan });
  await click("#backlog-plan-save");
  assert.deepEqual(writes().at(-1).body, { text });
  const approvePath = path("/5/plan/approve");
  answer(`POST ${approvePath}`, { status: 400, body: { error: "the plan changed; review it again" } });
  await click("#backlog-approve");
  assert.deepEqual(writes().at(-1).body, { text });
  assert.equal($("#backlog-plan-error").textContent, "the plan changed; review it again");
  assert.equal($("#backlog-plan").value, text);
  type("#backlog-plan", `${text}again`);
  assert.ok($("#backlog-approve").hidden, "an edit cannot approve the previous text");
  await click("#backlog-item-cancel");
  assert.equal(document.activeElement, $("#confirm-cancel"));
  await click("#confirm-ok");
  const fromFile = { ...plan, text: text.replace("\n", "\r\n") };
  answer(`GET ${planPath}`, { plan: fromFile });
  type("#backlog-number", "5");
  await click("#backlog-find button");
  assert.equal($("#backlog-plan").value.replace("\r\n", "\n"), text);
  answer(`POST ${approvePath}`, { plan: { ...fromFile, approved: true } });
  await click("#backlog-approve");
  assert.deepEqual(writes().at(-1).body, { text: fromFile.text });
  assert.match($("#backlog-plan-status").textContent, /Approved/);
  assert.ok($("#backlog-approve").hidden);
  type("#backlog-plan", text + "edit");
  assert.ok($("#backlog-approve").hidden);
  answer(`PUT ${planPath}`, { plan: { ...plan, text: text + "edit" } });
  await click("#backlog-plan-save");
  assert.match($("#backlog-plan-status").textContent, /Not yet approved/);
  await click("#backlog-item-cancel");
  assert.ok(!$("#backlog-item-dialog").open);

  let finish;
  answer(`GET ${planPath}`, new Promise((resolve) => { finish = resolve; }));
  await click("#backlog-find button");
  await click("#backlog-item-cancel");
  type("#backlog-number", "22");
  answer(`GET ${path("/22/plan")}`, { status: 500, body: { error: "Can't read this plan." } });
  await click("#backlog-find button");
  assert.match($("#backlog-plan-error").textContent, /Can't read this plan/);
  assert.ok($("#backlog-plan").readOnly && $("#backlog-plan-save").hidden);
  answer(`GET ${path("/22/plan")}`, { plan: null });
  await click("#backlog-plan-retry");
  type("#backlog-plan", "new issue");
  finish({ plan });
  await settle();
  assert.equal($("#backlog-plan").value, "new issue", "a previous read can't replace this issue's edits");
}

(async () => {
  await load();
  await controls();
  await click("#backlog-close");
  await attention();
  await click("#tracker-backlog");
  await status();
  await item();
  assert.deepEqual(navigations, []);
  assert.deepEqual(pageErrors, []);
  console.log("ok: Board backlog controls, waits, blockers and ready plans");
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
