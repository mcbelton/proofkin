// #3976: the whole page, with the agent's requests and live task updates played here.
"use strict";
const assert = require("node:assert/strict");
const { $, Event, answer, context, document, load, pageErrors, requests, settle, version } = require("./whole-page.cjs");

const pull = { number: 7, url: "https://github.com/acme/app/pull/7" };
const file = ".proofkin/plan-conventions.md";
const threads = [
  { id: "T1", path: file, line: 12, url: `${pull.url}#discussion_r1`, why: "The workspace refused this edit.", comment: "C1" },
  { id: "T2", path: "src/lib.rs", line: null, url: `${pull.url}#discussion_r2`, why: "A comment followed the reply.", comment: "C2" },
];
// Beside what the wait asks for: the owner can still hold the merge before answering (#3976).
const holds = ["Pause step", "Hold merge"];
const mark = { action: "mark_handled", what: "Reply and resolve the threads you handled." };
const actions = [
  mark,
  { action: "address_comments", what: "Ask for another review round." },
  { action: "grant_file", file, what: "Allow this file for one round." },
  { action: "move", what: "Send this step to another peer." },
  { action: "cancel", what: "Stop the plan." },
];
const cause = "2 review threads need you: their rounds are used up";
const unclear = "Proofkin can't tell whether the reply agrees or disputes the fix.";
const needs = { cause, threads, actions, unclear };
const step = {
  id: 7, step: "ship", plan: 3, title: "Ship the work", status: "running", started_ms: 1,
  pull_request: true, pull, target: "worker:app", provider: "copilot",
};
const rejected = "git push failed: [rejected] 025b2c50 (non-fast-forward)";
const waiting = {
  phase: "pull_request", waiting: "person", address_reviews: true, retry: true,
  text: `waiting for a person; following the open pull request again: ${rejected}`,
};
answer("GET /api/state", {
  me: { name: "boss", profile: "boss", version, providers: [], accounts: [], models: {}, shares: [] },
  peers: [], trusted: [], squads: [], tasks: [{ ...step, progress: { ...waiting, head: "025b2c50" } }],
  ignored: [], approvals: [], feed: [], seq: 1,
});
const card = () => $("#task-7");
const words = (node) => node.textContent.trim();
const buttons = () => card().querySelectorAll("button");
const posts = () => requests.filter((r) => r.method === "POST");
async function click(label) {
  const button = buttons().find((b) => words(b) === label);
  assert.ok(button, label);
  button.focus();
  button.click();
  await settle();
}
async function progress(update, head = "780f682f") {
  const placement = update.needs ? { note: rejected, card: { placed: `Following again: ${rejected}` } } : {};
  context.applyEvent({ type: "task", task: { ...step, ...placement, progress: { ...update, head } } });
  await settle();
}

(async () => {
  await load();
  assert.match(words(card()), /git push failed/, "the earlier try reported the rejected push");
  await progress({ ...waiting, needs });
  const why = $("#needs-you-list .needs-you-why");
  assert.equal(why.textContent, cause);
  assert.equal(why.getAttribute("title"), cause);
  assert.doesNotMatch(words($("#needs-you-list")), /[\r\n]|rejected/);
  assert.doesNotMatch(words(card()), /rejected|git push failed/);
  assert.equal($("#plan-3 .step-chip").getAttribute("title"), cause);
  assert.ok(card().closest("#task-group-needs"));
  $("#plan-3 .plan-steps").open = false;
  $('[data-needs-you-go="task:7"]').click();
  assert.ok($("#plan-3 .plan-steps").open);
  assert.equal(document.activeElement, card());

  const listed = card().querySelectorAll(".review-threads li");
  assert.deepEqual(listed.map((n) => words(n.querySelector("a"))), [`${file}:12`, "src/lib.rs"]);
  assert.deepEqual(listed.map((n) => n.querySelector("a").getAttribute("href")), threads.map((t) => t.url));
  for (const [i, thread] of threads.entries()) assert.ok(words(listed[i]).includes(thread.why));
  assert.deepEqual(buttons().map(words),
    ["Mark handled…", "Address review comments", `Let a round change ${file}`, "Move to…", "Cancel plan", ...holds]);
  for (const [i, action] of actions.entries()) assert.ok(words(buttons()[i].parentElement).includes(action.what));
  assert.ok(words(buttons()[0].parentElement).includes(unclear));
  assert.equal(words(card()).split(unclear).length, 2);

  answer("POST /api/pr/address-reviews", { message: "Asked for a review round." });
  await click("Address review comments");
  await click(`Let a round change ${file}`);
  assert.deepEqual(posts().map(({ path, body }) => [path, body]), [
    ["/api/pr/address-reviews", { pr: pull.url }],
    ["/api/pr/address-reviews", { pr: pull.url, allow: [file] }],
  ]);
  answer("GET /api/plans/3/steps/ship/move", { running: false });
  await click("Move to…");
  assert.ok($("#move-dialog").open);
  assert.equal(words($("#move-h")), "Move step ship of plan 3");
  $("#move-cancel").click();
  await click("Cancel plan");
  assert.ok($("#cancel-plan-dialog").open);
  $("#cancel-plan-back").click();
  await progress({ ...waiting, needs: { ...needs, actions: [actions[1]] } });
  assert.deepEqual(buttons().map(words), ["Address review comments", ...holds]);
  assert.ok(!words(card()).includes(unclear), "the ambiguity belongs to Mark handled");
  await progress({ ...waiting, needs: { ...needs, actions: [mark] } });
  assert.deepEqual(buttons().map(words), ["Mark handled…", ...holds], "legacy flags don't add actions");
  await click("Mark handled…");
  assert.equal(document.activeElement, $("#mark-handled-cancel"));
  $("#mark-handled-dialog").dispatchEvent(new Event("keydown", { key: "Escape", bubbles: true }));
  assert.ok(!$("#mark-handled-dialog").open);
  assert.equal(posts().length, 2);

  const route = "POST /api/pr/mark-handled";
  answer(route, { status: 403, body: { error: "Only the plan owner can do this." } });
  await click("Mark handled…");
  const select = $("#mark-handled-threads");
  assert.deepEqual(select.options.map(words), ["All 2 listed threads", `1. ${file}:12`, "2. src/lib.rs"]);
  select.value = "T2";
  $("#mark-handled-note").value = "Fixed in 780f682f";
  $("#mark-handled-submit").click();
  await settle();
  assert.deepEqual(posts().at(-1).body,
    { pr: pull.url, threads: [{ id: "T2", comment: "C2" }], note: "Fixed in 780f682f" });
  assert.equal(words($("#mark-handled-error")), "Only the plan owner can do this.");
  assert.ok($("#mark-handled-dialog").open);
  assert.equal($("#mark-handled-note").value, "Fixed in 780f682f");
  assert.equal(select.value, "T2");

  // A successful request is not itself a new snapshot. Only drop what the agent resolved.
  const open = new Set(threads.map((t) => t.id));
  answer(route, ({ threads }) => {
    for (const { id } of threads) open.delete(id);
    return { message: "Marked handled." };
  });
  $("#mark-handled-submit").click();
  await settle();
  assert.ok(!$("#mark-handled-dialog").open);
  assert.deepEqual([...open], ["T1"]);
  const remaining = threads.filter((t) => open.has(t.id));
  await progress({ ...waiting, needs: { cause: "1 review thread needs you", threads: remaining, actions: [mark] } });
  assert.equal($("#needs-you-list .needs-you-why").textContent, "1 review thread needs you");
  assert.deepEqual(card().querySelectorAll(".review-threads a").map(words), [`${file}:12`]);

  // All means exactly the threads, and their comments, shown when the owner opened the dialog.
  const more = [{ ...threads[1], id: "T3", comment: "C3" }, { ...threads[1], id: "T4", comment: "C4" }];
  open.add("T3");
  await progress({ ...waiting, needs: { ...needs, threads: [...remaining, more[0]] } });
  await click("Mark handled…");
  assert.equal($("#mark-handled-note").value, "");
  open.add("T4");
  const commented = remaining.map((t) => ({ ...t, comment: "newer" }));
  await progress({ ...waiting, needs: { ...needs, threads: [...commented, ...more] } });
  $("#mark-handled-submit").click();
  await settle();
  assert.deepEqual(posts().at(-1).body,
    { pr: pull.url, threads: [{ id: "T1", comment: "C1" }, { id: "T3", comment: "C3" }], note: "" });
  assert.deepEqual([...open], ["T4"]);
  await progress({ ...waiting, needs: { cause: "1 review thread needs you", threads: [more[1]], actions: [mark] } });
  await click("Mark handled…");
  $("#mark-handled-submit").click();
  await settle();
  assert.deepEqual(posts().at(-1).body, { pr: pull.url, threads: [{ id: "T4", comment: "C4" }], note: "" });
  assert.equal(open.size, 0);
  await progress({ phase: "pull_request", waiting: "github", text: "Waiting for CI on 780f682f" });
  assert.ok($("#needs-you").hidden);
  assert.ok(!card().closest("#task-group-needs"));
  assert.match(words(card()), /Waiting for CI on 780f682f/);
  assert.doesNotMatch(words(card()), /Mark handled|rejected/);

  // Rust also sends structured waits without review threads. Keep their own ways out.
  const other = { phase: "pull_request", waiting: "person",
    needs: { cause: "Checks need you", threads: [], actions: actions.slice(-2) } };
  for (const [flag, label] of [["run_ci", "Run CI again"], ["merge_left", "Try the merge again"], ["retry", "Try another round"]]) {
    await progress({ ...other, [flag]: true });
    assert.ok(buttons().some((b) => words(b) === label), label);
    assert.doesNotMatch(words(card()), /Mark handled|Address review comments|Let a round/);
  }
  // What the boss says beside the wait stays on the card, without the text's older failures.
  const warnings = ["Copilot wasn't asked to review", "the boss left the declined comments to you"];
  await progress({ ...waiting, needs, warnings });
  for (const warning of warnings) assert.equal(words(card()).split(warning).length, 2, warning);
  assert.doesNotMatch(words(card()), /rejected|git push failed/);
  // Something else it waits for keeps its retry beside the threads. A newer worker's action is skipped.
  const retry = { action: "retry", what: "Ask for one more try at the failed check." };
  await progress({ ...waiting, needs: { ...needs, actions: [mark, retry, { action: "other" }] } });
  assert.deepEqual(buttons().map(words), ["Mark handled…", "Try another round", ...holds]);
  assert.ok(words(buttons()[1].parentElement).includes(retry.what));
  answer("POST /api/pr/retry", { message: "Asked for another round." });
  await click("Try another round");
  assert.deepEqual([posts().at(-1).path, posts().at(-1).body], ["/api/pr/retry", { pr: pull.url }]);
  await progress({ ...waiting, needs });
  answer("POST /api/pr/address-reviews", { status: 400, body: { error: "This head changed." } });
  await click(`Let a round change ${file}`);
  assert.match(words(card()), /This head changed/);
  await progress({ ...waiting, needs }, "8e380a98");
  assert.doesNotMatch(words(card()), /This head changed/);
  assert.deepEqual(pageErrors, []);
  console.log("ok: review waits show only their cause, threads and actions until the step moves on");
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
