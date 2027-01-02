// A step's activity log in the web UI (#2783): its card shows the latest 3 events, newest last,
// while it runs and after it ended, with an Activity… button that opens the whole log by round
// and attempt. Only the newest attempt starts open, showing its newest 20 lines, its earlier
// ones folded behind a control that counts them and those left out over the 200-line cap; an
// older attempt folds to its summary. Drawn again as the log grows, the dialog keeps the folds
// you opened and the one you were on, with no live region; closed, the focus goes back to the
// button, found again on its redrawn card. A silent step's Restart attempt (#4360) keeps the
// focus through live updates, sends one request, and hands the focus to its card as it goes.
// A step whose activity only says how long its machine slept shows no count of tool calls.
// A failed command's line in the dialog opens to why it failed (#4447).
// app.js's taskNode and the dialog run on the small fake page of tests/fake-page.cjs.
// tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");

const sandbox = Object.assign(loadApp({},
  statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("let activityShown"),
  statement("const ACTIVITY_OPEN_LINES"), statement("const ACTIVITY_MAX_LINES"),
  statement("const pauseRequests ="), statement("const mergeReleases ="), statement("const MOVE_WAITING_PHASES ="),
  statement("const RESTART_ATTEMPT_SILENT_SECS ="), statement("const openRounds =")), {
  document, Node, HTMLElement: Element, CSS: { escape: (s) => s },
  toast: () => {},
  state: { tasks: [], runs: [], mergeFreeze: null },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "5 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
});
mount(index, "dialog", 'id="activity-dialog"');
document.body.append(sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
$("#activity-close").addEventListener("click", () => $("#activity-dialog").close());

// ---------- the log ----------
const line = (at, text, more = {}) => ({ at_ms: at, kind: "command", text, ...more });
/** Attempt `attempt`'s lines, numbered from `from`. */
const lines = (count, from = 1) => Array.from({ length: count }, (_, i) => line(1000 + from + i, `edited src/file-${from + i}.rs (+1/−0)`, { kind: "edit" }));
const older = {
  attempt: 1, peer: "w1", started_ms: 100, summary: "5 edits, 1 check failed", left_out: 0,
  lines: [...lines(4), line(1005, "check test failed", { kind: "check", ok: false })],
};
const newest = {
  attempt: 2, peer: "w1", started_ms: 2000, summary: "200 edits, 1 command", left_out: 30,
  lines: [...lines(199, 2001), line(9000, "ran `cargo test`: ok", { ok: true })],
};
const latest = newest.lines.slice(-3);
const step = (more) => ({
  id: 7, step: "build", plan: 3, provider: "copilot", target: "w1:app", started_ms: 1,
  card: { activity: { latest, rounds: [older, newest] } }, ...more,
});
const texts = (nodes) => nodes.map((n) => n.textContent);

// ---------- the card ----------
const running = sandbox.taskNode(step({ status: "running", progress: { phase: "checking", text: "running check test" } }));
const shown = running.querySelector(".step-log-latest");
assert.equal(shown.getAttribute("aria-label"), "Latest activity of step build");
assert.deepEqual(texts(shown.querySelectorAll("li")), [
  "T3198edited src/file-2198.rs (+1/−0)", "T3199edited src/file-2199.rs (+1/−0)", "T9000✓ran `cargo test`: ok",
]);
// How it ended is in its words: the mark is only for the eye.
assert.equal(shown.querySelector(".activity-mark").getAttribute("aria-hidden"), "true");
const button = running.querySelector("button[data-activity]");
assert.equal(button.textContent, "Activity…");
assert.equal(button.getAttribute("aria-label"), "Activity log of step build");
// It stays once the step ended, and says a failure as one.
const failedLatest = [line(5, "check test failed", { kind: "check", ok: false })];
const ended = sandbox.taskNode(step({ status: "failed", finished_ms: 9, card: { activity: { latest: failedLatest, rounds: [] } } }));
assert.equal(ended.querySelector(".activity-line").className, "activity-line failed");
assert.equal(ended.querySelector(".activity-mark").textContent, "✗");
assert.ok(ended.querySelector("button[data-activity]"));
// A call skipped because another of its batch was refused (#4456) says so on the card and in
// the dialog, not as a failure, also when an older worker logged it as one. The refused call, and
// a command that failed with those words in it, stay failures.
const skippedWords = "skipped: another call in its batch was refused";
const batch = [
  line(1, "ran `git grep x`: failed", { ok: false }),
  line(2, `tool view ${skippedWords}`, { kind: "other" }),
  line(3, "tool view failed: This tool call was not run because the user rejected another tool call in the same batch. User feedback: denied by proofkin: \\ is…",
    { kind: "tool", ok: false }),
  line(4, `ran \`echo ${skippedWords}\`: failed`, { ok: false }),
];
for (const node of [
  sandbox.taskNode(step({ status: "running", card: { activity: { latest: batch, rounds: [] } } })),
  sandbox.activityRoundNode({ attempt: 1, lines: batch }, true),
]) {
  const drawn = node.querySelectorAll(".activity-line");
  assert.deepEqual(texts(drawn), [
    "T1✗ran `git grep x`: failed",
    `T2»tool view ${skippedWords}`, `T3»tool view ${skippedWords}`,
    `T4✗ran \`echo ${skippedWords}\`: failed`,
  ]);
  assert.deepEqual(drawn.map((n) => n.className), [
    "activity-line failed", "activity-line skipped", "activity-line skipped", "activity-line failed",
  ]);
}
// A command's bare -- stays on one line, as its words with a hyphen do.
const dashed = sandbox.taskNode(step({ status: "running",
  card: { activity: { latest: [line(1, "ran `npm test -- pass-key`: ok", { ok: true })], rounds: [] } } }));
assert.equal(dashed.querySelector(".activity-text").textContent, "ran `npm test -- pass-key`: ok");
assert.deepEqual(texts(dashed.querySelectorAll(".activity-text .whole-word")), ["--", "pass-key`:"]);
// Before it logged anything, nothing shows.
assert.equal(sandbox.taskNode(step({ status: "running", card: {} })).querySelector(".step-log"), null);
assert.equal(sandbox.taskNode(step({ status: "running", card: undefined })).querySelector(".step-log"), null);

// A step that only waited while its machine slept (#4360) has no model's work to count: its card
// doesn't say "0 tool calls". One whose model works says what it did, asleep or not.
const activityLine = (activity) => sandbox.taskNode(step({
  status: "running", card: {},
  progress: { phase: "running", text: "waiting for its checks", activity: { files: [], edits: 0, idle_secs: 0, ...activity } },
})).querySelector(".task-activity")?.textContent;
assert.equal(activityLine({ tool_calls: 0, slept_secs: 3600 }), undefined);
assert.equal(activityLine({ tool_calls: 0 }), "0 tool calls · active 0\u00a0s ago");
assert.equal(activityLine({ tool_calls: 2, slept_secs: 3600 }), "2 tool calls · active 0\u00a0s ago");
assert.equal(activityLine({ tool_calls: 0, slept_secs: 3600, idle_secs: 900 }), "0 tool calls · no activity for 15\u00a0min");

const upgrade = "waits for w1 to upgrade to v0.40.0 (1 step still runs there)";
const pinned = sandbox.taskNode(step({ status: "waiting", title: "Build", card: {},
  progress: { phase: "peer_paused", waiting: "upgrade", text: upgrade } }));
assert.equal(pinned.querySelector(".task-progress").textContent, upgrade);
assert.equal(pinned.querySelector(".status").textContent, "Waiting");
assert.doesNotMatch(pinned.textContent, /Paused|Starting…/);

// The CI fix's own check, not the peer's current default or an earlier attempt.
const clippy = line(8, "check clippy passed", {
  kind: "check", ok: true, toolchain: { rustc: "1.100.1", clippy: "0.1.100" },
});
const fix = { round: "CI fix 1 of 2", peer: "w1", ci_rustc: "1.101.0", lines: [clippy] };
const ship = (round, events = round.lines) => step({
  status: "running", title: "Ship it", pull_request: true, progress: { retry: true, waiting: "person" },
  card: { activity: { latest: events, rounds: [fix, round] } },
});
const previous = { round: "review", lines: [
  line(5, "git push failed: rejected", { kind: "push", ok: false }),
  line(6, "following again: rejected", { kind: "placement" }),
] };
const following = ship(previous);
following.pull = { number: 4170, url: "https://github.com/acme/app/pull/4170" };
following.progress = { head: "new", waiting: "github", text: "Waiting for CI" };
const followingCard = sandbox.taskNode(following);
assert.match(followingCard.querySelector(".task-title").textContent, /Pull request #4170/);
assert.doesNotMatch(followingCard.textContent, /rejected/);
assert.ok(followingCard.querySelector("button[data-activity]"));
assert.match(sandbox.activityRoundNode(previous, true).textContent, /git push failed: rejected/);
// The current try's failed push stays on the card until a later push, or a head someone else pushed.
const failedPush = previous.lines[0];
for (const [events, hidden] of [
  [[line(4, "following again", { kind: "placement" }), failedPush], false],
  [[failedPush, line(6, "pushed 780f682f", { kind: "push" })], true],
  [[{ ...failedPush, head: "new" }], false],
  [[{ ...failedPush, head: "old" }], true],
]) {
  const current = ship(previous, events);
  current.progress = following.progress;
  assert.equal(!/git push failed/.test(sandbox.taskNode(current).textContent), hidden);
  // Once it ended, the log says which head it followed.
  const over = { ...current, status: "done", finished_ms: 9, progress: null };
  over.card.activity.head = "new";
  assert.equal(!/git push failed/.test(sandbox.taskNode(over).textContent), hidden);
}
const mismatch = ship(fix);
const card = sandbox.taskNode(mismatch);
assert.equal(card.querySelector(".activity-line").textContent,
  "T8✓check clippy passed · rustc 1.100.1, clippy 0.1.100");
const why = sandbox.needsYouItems([mismatch], [], null)[0].why;
assert.match(why, /CI ran rustc 1\.101\.0, this worker 1\.100\.1.*Clippy.*lints/);
assert.ok(card.textContent.includes(why));
assert.ok(sandbox.taskNode(ship(fix, latest)).textContent.includes(why), "even after the check scrolls off");
assert.ok(sandbox.activityRoundNode(fix, true).querySelector("summary").textContent.includes(why));
const matched = ship({ ...fix, lines: [{ ...clippy, toolchain: { rustc: fix.ci_rustc } }] });
const rustNote = "CI ran rustc 1.101.0, this worker 1.100.1; left to CI: `clippy`";
const later = { ...clippy, text: "check fmt passed", toolchain: { rustc: fix.ci_rustc } };
const mixed = ship({ ...fix, rust_note: rustNote, lines: [later] });
assert.ok(sandbox.taskNode(mixed).textContent.includes(rustNote));
assert.equal(sandbox.needsYouTaskWhy(mixed).why, rustNote);
assert.doesNotMatch(sandbox.taskNode(ship({ ...fix, rust_note: "" })).textContent, /CI ran rustc/);
for (const task of [matched, ship(older)]) {
  assert.doesNotMatch(sandbox.taskNode(task).textContent, /CI ran rustc/);
  assert.match(sandbox.needsYouTaskWhy(task).why, /maintenance round/);
}
// When no check ran, use this folder's Rust, not the first share's, and don't imply a pass.
sandbox.state.peers = [{ name: "w1", rust_toolchains: [
  { share: "other", rustc: "1.101.0" }, { share: "app", rustc: "1.100.1" },
] }];
const left = line(9, "check clippy left to CI", { kind: "check", ok: true });
const deferred = { ...fix, lines: [left], summary: "1 check (passed)" };
const skipped = sandbox.taskNode(ship(deferred));
assert.ok(skipped.textContent.includes(why));
assert.equal(skipped.querySelector(".activity-line").textContent, "T9check clippy left to CI");
assert.doesNotMatch(sandbox.activityRoundNode(deferred, true).textContent, /passed|✓/);
assert.doesNotMatch(sandbox.taskNode(matched).textContent, /CI ran rustc/);
const signed = sandbox.taskNode(step({
  status: "done", card: {
    checks: [{ name: "clippy", passed: true, toolchain: clippy.toolchain }],
    left_to_ci: ["clippy", "test"], activity: { latest: [clippy], rounds: [] },
  },
}));
assert.match(signed.textContent, /check clippy left to CI/);
assert.match(signed.textContent, /Checks left to CI: test/);
assert.doesNotMatch(signed.textContent, /passed|✓/);
const results = sandbox.taskNode(step({
  status: "failed", card: {
    checks: [{ name: "fmt", passed: false, toolchain: { rustc: "1.99.0" } },
      { name: "clippy", passed: true, toolchain: clippy.toolchain }],
    activity: { latest: [clippy], rounds: [] },
  },
}));
assert.match(results.textContent, /check fmt failed · rustc 1\.99\.0/);
assert.equal(results.textContent.match(/check clippy passed/g).length, 1);
const warning = "Not run: the tests in `tests/x/y.rs`, which no Cargo target is known to hold.";
for (const passed of [true, false]) {
  const checks = [{ name: "changed", passed, warning }];
  const node = sandbox.taskNode(step({ status: passed ? "done" : "failed", card: { checks } }));
  assert.ok(node.textContent.includes(`check changed ${passed ? "passed" : "failed"}; ${warning}`));
}
const partial = line(10, `check changed passed; ${warning}`, { kind: "check", ok: true });
// Left to CI, with its activity line gone and then still there.
const unrunCard = { left_to_ci: ["changed", "test"], left_to_ci_warning: warning };
const unrun = sandbox.taskNode(step({ status: "done", card: unrunCard }));
assert.ok(unrun.textContent.includes(`check changed left to CI; ${warning}`), unrun.textContent);
assert.match(unrun.textContent, /Checks left to CI: test/);
assert.doesNotMatch(unrun.textContent, /passed|✓/);
const unrunLogged = sandbox.taskNode(step({ status: "done", card: { ...unrunCard, activity: { latest: [partial], rounds: [] } } }));
assert.equal(unrunLogged.textContent.split(warning).length, 2);
assert.equal(sandbox.activityCheckResult(partial, ["changed"]).text, `check changed left to CI; ${warning}`);
sandbox.state.peers = [];

// ---------- the dialog ----------
async function dialogCases() {
  sandbox.state.tasks = [step({ status: "running" })];
  document.body.append(running);
  await fire(button, "click");
  const dialog = $("#activity-dialog");
  const body = $("#activity-body");
  assert.ok(dialog.open);
  assert.equal(document.activeElement, body);
  assert.equal($("#activity-h").textContent, "Activity of step build");
  const rounds = () => body.querySelectorAll(".activity-round");
  // Newest first: its title, what it did in a line, open.
  const [last, first] = rounds();
  const summary = (round) => texts(round.querySelector("summary").children);
  assert.deepEqual(summary(last), ["Attempt 2 · on w1 · started T2000", "200 edits, 1 command"]);
  assert.ok(last.open);
  // Its newest 20 lines show; the 180 before them fold behind a control that counts them and
  // the 30 left out.
  const recent = last.querySelectorAll(".activity-lines").at(-1).querySelectorAll("li");
  assert.equal(recent.length, 20);
  assert.equal(recent.at(-1).textContent, "T9000✓ran `cargo test`: ok");
  const earlier = last.querySelector(".activity-earlier");
  assert.ok(!earlier.open);
  assert.equal(earlier.querySelector("summary").textContent,
    "Show 180 earlier lines (30 older lines left out: each attempt keeps its newest 200)");
  assert.equal(earlier.querySelectorAll("li").length, 180);
  // The older attempt folds to its summary.
  assert.deepEqual(summary(first), ["Attempt 1 · on w1 · started T100", "5 edits, 1 check failed"]);
  assert.ok(!first.open);
  assert.equal(first.querySelectorAll("li").length, 5);
  assert.equal(first.querySelector(".activity-earlier"), null);
  // Nothing in it announces each edit.
  assert.deepEqual(dialog.querySelectorAll("[aria-live]"), []);

  // You open the older attempt and stay on it; the log grows: drawn again, it keeps both.
  first.open = true;
  await fire(first, "toggle");
  first.querySelector("summary").focus();
  const grown = { ...newest, lines: [...newest.lines.slice(1), line(9100, "pushed abc123 to work/build", { kind: "push" })] };
  sandbox.state.tasks = [step({ status: "running", card: { activity: { latest, rounds: [older, grown] } } })];
  sandbox.drawActivityDialog();
  const [last2, first2] = rounds();
  assert.notEqual(first2, first, "drawn again");
  assert.ok(first2.open);
  assert.ok(last2.open);
  assert.equal(document.activeElement, first2.querySelector("summary"));
  assert.equal(last2.querySelectorAll(".activity-lines").at(-1).querySelectorAll("li").at(-1).textContent,
    "T9100pushed abc123 to work/build");
  // As it was, it isn't drawn again.
  sandbox.drawActivityDialog();
  assert.equal(rounds()[1], first2);

  // Closed, the focus goes back to its button, found again on the card drawn since.
  running.remove();
  const redrawn = sandbox.taskNode(step({ status: "done", finished_ms: 9 }));
  document.body.append(redrawn);
  await fire($("#activity-close"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, redrawn.querySelector("button[data-activity]"));
  // Opened again, only the newest attempt is open.
  await fire(redrawn.querySelector("button[data-activity]"), "click");
  assert.deepEqual(rounds().map((r) => r.open), [true, false]);
  await fire($("#activity-close"), "click");

  // A summary in the state (#3505) keeps only its latest events: its card shows them, and
  // Activity… reads its task for the whole log, then again as those events change.
  const reads = [];
  let detail = step({ status: "running", prompt: "Build it" });
  sandbox.api = async (url) => {
    reads.push(url);
    return detail;
  };
  const settled = () => new Promise((resolve) => setImmediate(resolve));
  const summed = (activity) => step({ status: "running", title: "Build it", card: { activity } });
  sandbox.state.tasks = [summed({ latest, rounds: [] })];
  redrawn.remove();
  const card = sandbox.taskNode(sandbox.state.tasks[0]);
  document.body.append(card);
  assert.deepEqual(texts(card.querySelectorAll(".step-log-latest li")), texts(shown.querySelectorAll("li")));
  assert.equal(card.querySelector(".task-details .step-log"), null);
  await fire(card.querySelector("button[data-activity]"), "click");
  assert.equal(body.textContent, "Loading its activity log…");
  await settled();
  assert.deepEqual(reads, ["/api/tasks/7"]);
  assert.deepEqual(rounds().map((r) => r.querySelector(".activity-round-title").textContent),
    ["Attempt 2 · on w1 · started T2000", "Attempt 1 · on w1 · started T100"]);
  // Drawn again with the same latest events, it doesn't read the task again.
  sandbox.drawActivityDialog();
  assert.equal(reads.length, 1);
  const pushed = line(9100, "pushed abc123 to work/build", { kind: "push" });
  detail = step({ status: "running", prompt: "Build it", card: { activity: { latest, rounds: [older, grown] } } });
  sandbox.state.tasks = [summed({ latest: [...latest.slice(1), pushed], rounds: [] })];
  sandbox.drawActivityDialog();
  await settled();
  assert.equal(reads.length, 2);
  assert.equal(rounds()[0].querySelectorAll(".activity-lines").at(-1).querySelectorAll("li").at(-1).textContent,
    "T9100pushed abc123 to work/build");
  // The signed record can arrive without changing the events in the open dialog.
  const activity = { latest: [clippy], rounds: [{ ...fix, summary: "1 check (passed)" }] };
  sandbox.state.tasks = [step({ status: "running", card: { activity } })];
  sandbox.drawActivityDialog();
  assert.match(body.textContent, /check clippy passed/);
  sandbox.state.tasks = [step({ status: "done", card: { activity, left_to_ci: ["clippy"] } })];
  sandbox.drawActivityDialog();
  assert.match(body.textContent, /check clippy left to CI/);
  assert.doesNotMatch(body.textContent, /passed|✓/);
  await fire($("#activity-close"), "click");
}

// ---------- why a command failed (#4447) ----------
/** Presses `key` on `summary` as a browser does: unless the page took the key, Enter and Space
 * click it, and the click opens or closes its details. */
async function press(summary, key) {
  assert.equal(summary.localName, "summary");
  assert.equal(summary.parentNode.localName, "details");
  assert.equal(summary.parentNode.firstElementChild, summary);
  assert.notEqual(summary.getAttribute("tabindex"), "-1");
  summary.focus();
  if ((await fire(summary, "keydown", { key })).defaultPrevented) return;
  if ((await fire(summary, "click")).defaultPrevented) return;
  summary.parentNode.open = !summary.parentNode.open;
  await fire(summary.parentNode, "toggle");
}

async function failedCommandCases() {
  const command = "$null = New-Item -ItemType Directory out\ncargo test --locked --test agents a_very_long_name";
  const output = "running 1 test\n  <img src=x onerror=alert(1)> **bold** [a](https://example.com)\ntest result: FAILED";
  const error = "denied by proofkin:\n<script>alert(1)</script> is outside the workspace";
  const exited = line(3000, "ran `$null = New-Item…`: failed (exit code 101)", { ok: false, command, exit_code: 101, output });
  const refused = line(3001, "ran `git grep x`: failed", { ok: false, command: "git grep x ..", error });
  const old = line(3002, "ran `make`: failed (exit code 2)", { ok: false });
  const passed = line(3003, "ran `ls`: ok", { ok: true, command: "ls" });
  const events = [exited, refused, old, passed];
  const draw = (list) => {
    sandbox.state.tasks = [step({ status: "running",
      card: { activity: { latest: list.slice(0, 3), rounds: [{ attempt: 1, peer: "w1", started_ms: 1, lines: list }] } } })];
    sandbox.drawActivityDialog();
  };
  draw(events);
  const card = sandbox.taskNode(sandbox.state.tasks[0]);
  document.body.append(card);
  assert.equal(card.querySelector(".step-log-latest details"), null, "only the dialog's lines open");
  await fire(card.querySelector("button[data-activity]"), "click");
  const body = $("#activity-body");
  const row = (at) => body.querySelectorAll(".activity-line").find((n) => n.textContent.startsWith(`T${at}`));
  const fold = (at) => row(at).querySelector("details");
  const blocks = (at) => fold(at).querySelectorAll("pre");
  const labels = (at) => texts(fold(at).querySelectorAll("p"));

  // Closed, it reads as before; its tooltip has the whole command.
  assert.ok(!fold(3000).open);
  assert.equal(fold(3000).querySelector("summary").textContent, exited.text);
  assert.equal(row(3000).className, "activity-line failed");
  assert.equal(row(3000).querySelector(".activity-mark").textContent, "✗");
  assert.equal(row(3000).getAttribute("title"), command);
  assert.equal(row(3001).getAttribute("title"), refused.command);

  // A non-zero exit: the whole command, the exit code, and the output as its last lines.
  assert.deepEqual(labels(3000), ["Whole command", "Exit code 101", "Last lines of its output"]);
  assert.deepEqual(texts(blocks(3000)), [command, output]);
  // A failed or refused call: the whole command, then the tool's error.
  assert.deepEqual(labels(3001), ["Whole command", "Error"]);
  assert.deepEqual(texts(blocks(3001)), [refused.command, error]);
  // Markup in any of it is text: one text node, no element.
  for (const block of [...blocks(3000), ...blocks(3001)]) {
    assert.deepEqual(block.childNodes.map((n) => n.nodeType), [3]);
    assert.equal(block.getAttribute("tabindex"), "0", "a block that scrolls is reached with the keyboard");
  }
  assert.equal(body.querySelector("img"), null);
  assert.equal(body.querySelector("script"), null);
  assert.equal(body.querySelector("button"), null, "no Full output");

  // An older peer's line, and a command that passed, are as they were: no fold and no tooltip.
  for (const [at, text] of [[3002, `T3002✗${old.text}`], [3003, `T3003✓${passed.text}`]]) {
    assert.equal(row(at).textContent, text);
    assert.equal(fold(at), null);
    assert.equal(row(at).getAttribute("title"), null);
    assert.deepEqual(row(at).children.map((n) => n.className), ["activity-when", "activity-mark", "activity-text"]);
  }
  // Any one of the fields is enough.
  const only = (more) => sandbox.activityRoundNode({ attempt: 1, lines: [line(1, "ran `x`: failed", { ok: false, ...more })] }, true)
    .querySelector(".activity-line details");
  assert.deepEqual(texts(only({ exit_code: 1 }).querySelectorAll("p")), ["Exit code 1"]);
  assert.deepEqual(texts(only({ error: "no shell" }).querySelectorAll("p")), ["Error"]);

  // What the sandbox blocked (#4915) is in the row's own words, on the card and in the dialog,
  // and its output is only the command's: the Copilot runtime's text is in neither.
  const unreached = line(1, "ran `curl x`: failed (exit code 6). The sandbox has no network: couldn't reach example.com", {
    ok: false, command: "curl x", exit_code: 6, blocked: "network",
    output: "curl: (6) Could not resolve host: example.com",
  });
  const activity = { latest: [unreached], rounds: [] };
  const onCard = sandbox.taskNode(step({ status: "running", card: { activity } })).querySelector(".step-log-latest");
  assert.equal(onCard.querySelector(".activity-text").textContent, unreached.text);
  const inDialog = sandbox.activityRoundNode({ attempt: 1, lines: [unreached] }, true);
  assert.equal(inDialog.querySelector(".activity-line summary").textContent, unreached.text);
  assert.deepEqual(texts(inDialog.querySelectorAll("pre")), [unreached.command, unreached.output]);
  for (const node of [onCard, inDialog]) assert.doesNotMatch(node.textContent, /sandbox is active/);

  // The keyboard opens and closes it.
  await press(fold(3000).querySelector("summary"), "Enter");
  assert.ok(fold(3000).open);
  await press(fold(3000).querySelector("summary"), " ");
  assert.ok(!fold(3000).open);
  await press(fold(3000).querySelector("summary"), "Enter");

  // Drawn again with new activity, it stays open with the focus, and the others stay closed.
  const before = fold(3000);
  draw([...events, line(3100, "edited a.rs (+1/−0)", { kind: "edit" })]);
  assert.notEqual(fold(3000), before, "drawn again");
  assert.ok(fold(3000).open);
  assert.ok(!fold(3001).open);
  assert.equal(document.activeElement, fold(3000).querySelector("summary"));
  // Reading its output, you stay on it, where it scrolled to.
  blocks(3000)[1].focus();
  blocks(3000)[1].scrollTop = 40;
  draw([...events, line(3101, "edited b.rs (+1/−0)", { kind: "edit" })]);
  assert.equal(document.activeElement, blocks(3000)[1]);
  assert.equal(blocks(3000)[1].scrollTop, 40);
  // 20 newer lines on, it is among the earlier ones, which open to keep it in view.
  draw([...events, ...lines(20, 3200)]);
  assert.ok(fold(3000).open);
  assert.ok(body.querySelector(".activity-earlier").open);
  assert.ok(body.querySelector(".activity-earlier").contains(fold(3000)));
  assert.equal(document.activeElement, blocks(3000)[1]);

  // Closed by you, they stay closed as the log grows, until another line you opened moves in.
  const earlier = () => body.querySelector(".activity-earlier");
  const grown = (count) => [...events, ...lines(20, 3200), { ...exited, at_ms: 5000 }, ...lines(count, 5001)];
  await press(earlier().querySelector("summary"), "Enter");
  assert.ok(!earlier().open);
  draw(grown(1));
  assert.ok(!earlier().open);
  await press(fold(5000).querySelector("summary"), "Enter");
  blocks(5000)[1].focus();
  draw(grown(19));
  assert.ok(!earlier().open);
  draw(grown(20));
  assert.ok(earlier().open);
  assert.ok(earlier().contains(fold(5000)));
  assert.equal(document.activeElement, blocks(5000)[1]);
  await press(earlier().querySelector("summary"), "Enter");
  draw(grown(21));
  assert.ok(!earlier().open);

  // Two alike logged in the same millisecond open apart.
  draw([exited, exited]);
  assert.deepEqual(body.querySelectorAll(".activity-line details").map((n) => n.open), [true, false]);
  await fire($("#activity-close"), "click");
  card.remove();
}

// ---------- Restart attempt (#4360) ----------
/** A silent step's Restart attempt through live updates, in the list Tasks draws. */
async function restartCases() {
  document.body.replaceChildren(sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }), sandbox.el("ol", { id: "task-list" }));
  const list = $("#task-list");
  const silent = (silent_secs, more = {}) => step({
    status: "running", card: {}, progress: { phase: "running", text: "attempt 1", activity: { tool_calls: 1, idle_secs: silent_secs, silent_secs } }, ...more,
  });
  // As a live update draws them: through app.js's own drawTaskList, a plan's card only its steps'.
  for (const file of ["plan-family.js", "task-clear.js"]) {
    vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8"), sandbox, { filename: file });
  }
  sandbox.renderTaskClearHead = sandbox.renderTaskClearBar = () => {};
  sandbox.planNode = (id, steps) => sandbox.el("li", { id: `plan-${id}` }, sandbox.el("ol", {}, steps.map((t) => sandbox.taskNode(t, true))));
  const draw = (...tasks) => {
    if (tasks.length) sandbox.state.tasks = tasks;
    sandbox.taskCards().epoch += 1;
    sandbox.drawTaskList();
  };
  sandbox.renderTasks = () => draw();
  const restart = () => list.querySelector('[data-move^="restart:"]');
  const card = () => document.getElementById("task-7");
  const posts = [];
  let answer;
  sandbox.api = (url, options) => {
    posts.push([url, JSON.parse(options.body)]);
    return new Promise((resolve, reject) => { answer = { resolve, reject }; });
  };
  const asked = [];
  sandbox.confirmDialog = async (ask) => asked.push(ask) > 0;

  // Drawn again by an update, it keeps the focus; its step active again, its card has it.
  draw(silent(700));
  const first = restart();
  first.focus();
  draw(silent(705));
  assert.notEqual(restart(), first, "drawn again");
  assert.equal(document.activeElement, restart());
  draw(silent(2));
  assert.equal(restart(), null);
  assert.equal(document.activeElement, card());
  // The same once it ended; focus elsewhere stays where it is.
  draw(silent(700));
  restart().focus();
  draw(silent(700, { status: "done", finished_ms: 9 }));
  assert.equal(document.activeElement, card());
  draw(silent(700));
  $("#tasks-h").focus();
  draw(silent(2));
  assert.equal(document.activeElement, $("#tasks-h"));

  // Asked for, it is busy and keeps the focus through an update; pressed again, it sends nothing.
  draw(silent(700));
  restart().focus();
  const sending = fire(restart(), "click");
  await new Promise((resolve) => setImmediate(resolve));
  draw(silent(710));
  assert.equal(document.activeElement, restart());
  assert.equal(restart().textContent, "Restarting…");
  assert.equal(restart().getAttribute("aria-label"), "Restarting…: step build");
  assert.equal(restart().getAttribute("aria-disabled"), "true");
  await fire(restart(), "click");
  assert.equal(asked.length, 1);
  // Refused, it can be pressed again, with the focus, beside the reason.
  answer.reject(new Error("w1 isn't connected"));
  await sending;
  assert.equal(document.activeElement, restart());
  assert.equal(restart().getAttribute("aria-disabled"), null);
  assert.equal(card().querySelector(".form-error").textContent, "w1 isn't connected");
  assert.equal(asked[0].focusFallback(), restart(), "the redrawn button, once the question closes");
  // Accepted, it goes, and an update that still tells of the stopped attempt doesn't bring it back.
  const again = fire(restart(), "click");
  await new Promise((resolve) => setImmediate(resolve));
  answer.resolve({ message: "Restarting step build" });
  await again;
  draw(silent(720));
  assert.equal(restart(), null);
  assert.equal(document.activeElement, card());
  assert.deepEqual(posts, Array(2).fill(["/api/plans/3/steps/build/move", { to: "@w1", when: "now" }]));
}

dialogCases().then(failedCommandCases).then(restartCases).then(() => {
  console.log("ok: a step's card shows its latest events, Activity… shows its whole log by round and attempt and why a command failed, and Restart attempt keeps the focus");
}, (err) => {
  console.error(err);
  process.exit(1);
});
