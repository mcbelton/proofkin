// A pull request step whose merge the boss leaves to its owner because it changes .proofkin/
// (#3040, #3366): its card names the head and base, shows the files and diff as text, and offers Merge as owner…,
// which asks in its own dialog naming the files, then POSTs the files and the diff's hash to
// the step's merge-as-owner route; a refusal shows on the card in the agent's words. Approved,
// the card says it waits its turn in the merge queue; an approval dropped for a new diff shows
// it and asks again. While it waits, the plan is under Needs you. A pull request step's card also
// says who merges and why, from its `merge_by` (#4620). app.js's taskNode and
// task-groups.js run on the small fake page of tests/fake-page.cjs, the page's dialog mounted
// from ui/index.html, with the agent's answers played by a fake fetch. tests/ui.rs runs this
// with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const requests = [];
const toasts = [];
let answer = () => assert.fail("no request was expected");
const list = document.createElement("ol");
const sandbox = Object.assign(loadApp({},
  statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds ="),
  statement("const pauseRequests ="), statement("const mergeReleases ="), statement("const MOVE_WAITING_PHASES ="),
  statement("const ownerMerges =")), {
  document, Node, HTMLElement: Element, CSS: { escape: (s) => s },
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    requests.push({ method: options.method ?? "GET", path: p, body: options.body });
    const { status = 200, body } = answer();
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: (text) => toasts.push(text),
  state: { tasks: [], runs: [], peers: [], mergeFreeze: null },
  openResults: new Map(), openPlans: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
  planGoing: true,
  renderTasks: () => list.replaceChildren(...sandbox.state.tasks.map((t) => sandbox.taskNode(t, sandbox.planGoing))),
});
vm.runInContext(fs.readFileSync(path.join(ui, "task-groups.js"), "utf8"), sandbox, { filename: "task-groups.js" });
mount(index, "dialog", 'id="owner-merge-dialog"');
document.body.append(list);
sandbox.guardDialog($("#owner-merge-dialog"));

const url = "https://github.com/acme/app/pull/7";
const diff = "--- a/.proofkin/x.md\n+++ b/.proofkin/x.md\n@@ -1 +1 @@\n-Old rule\n+New rule\n";
const ownerMerge = (more = {}) => ({
  files: [".proofkin/x.md"], diff, diff_hash: "h1", head: "abc1234def",
  base: "main", base_commit: "123456789a", approved: false, ...more,
});
function show(om) {
  sandbox.state.tasks = [{
    id: 7, step: "ship", plan: 3, provider: "copilot", target: "belton-devbox:app",
    pull_request: true, started_ms: 1, status: "running",
    progress: {
      phase: "pull_request", waiting: "merge", merge_left: true,
      text: `pull request #7: ready to merge (${url})`,
      ready_pull_request: { head: om.head, base: om.base, base_commit: om.base_commit }, pull: { number: 7, url },
      owner_merge: om,
    },
  }];
  sandbox.renderTasks();
}
const card = () => document.getElementById("task-7");
const words = (node) => node?.textContent.replace(/\s+/g, " ").trim();
const button = (label) => card().querySelectorAll("button").find((b) => words(b) === label);
const dialog = () => $("#owner-merge-dialog");
/// Clicks Merge as owner…, which asks first, answers its dialog with `choose`, and waits for the
/// card's handler to end.
async function ask(choose) {
  const clicked = fire(button("Merge as owner…"), "click");
  assert.ok(dialog().open, "Merge as owner… asks first");
  await choose();
  await clicked;
}

(async () => {
  // Waiting for its owner: the files and their diff, and Merge as owner….
  show(ownerMerge());
  assert.match(words(card()), /Left to you: the boss never merges a \.proofkin\/ change on its own/);
  assert.match(words(card()), /Approval is for this change at head abc1234 on base branch main \(1234567\)/);
  assert.doesNotMatch(words(card()), /dropped your approval/);
  assert.deepEqual(card().querySelectorAll(".owner-merge-files li").map(words), [".proofkin/x.md"]);
  const pre = card().querySelector("pre.owner-merge-diff");
  assert.equal(pre.textContent, diff, "the diff as written");
  assert.equal(pre.getAttribute("tabindex"), "0");
  assert.equal(pre.getAttribute("role"), "region");
  assert.match(pre.getAttribute("aria-label"), /diff of step ship/);
  const merge = button("Merge as owner…");
  assert.ok(merge, "it offers Merge as owner…");
  assert.equal(merge.getAttribute("aria-label"), "Merge as owner… step ship");

  // While it waits, the plan is under Needs you, with Merge as owner… as its action.
  const [step] = sandbox.state.tasks;
  assert.equal(sandbox.statusOfTask(step), "needs_you");
  assert.equal(sandbox.taskGroupOf(sandbox.state.tasks), "needs");
  assert.deepEqual({ ...sandbox.needsYouTaskWhy(step) },
    { rank: 0, why: "Its .proofkin/ change waits for you: Merge as owner…", since_ms: 1 });

  // It asks first, in its dialog naming the files, on Cancel; Cancel and Escape send nothing.
  let clicked = fire(merge, "click");
  assert.ok(dialog().open, "Merge as owner… asks first");
  assert.equal(words($("#owner-merge-h")), "Merge #7 as its owner?");
  assert.deepEqual($("#owner-merge-files").querySelectorAll("li").map(words), [".proofkin/x.md"]);
  assert.match(words(dialog()), /Confirming approves this \.proofkin\/ change at head abc1234 on base branch main \(1234567\)/);
  assert.equal($("#owner-merge-details").getAttribute("tabindex"), "0");
  assert.match(words(dialog()), /The pull request then merges through the merge queue like any other\./);
  assert.equal(words($("#owner-merge-ok")), "Merge #7 as owner");
  assert.equal(document.activeElement, $("#owner-merge-cancel"), "it starts on Cancel: it leads to a merge");
  document.scrolledTo = null;
  await fire($("#owner-merge-cancel"), "click");
  await clicked;
  assert.ok(!dialog().open);
  assert.equal(document.activeElement, merge, "Cancel returns focus to the approval button");
  assert.equal(document.scrolledTo, null, "the page behind it stays where it was (#4551)");
  await ask(() => fire(dialog(), "keydown", { key: "Escape" }));
  assert.ok(!dialog().open, "Escape closes it");
  assert.deepEqual(requests, [], "a cancelled confirmation sends nothing");

  // Confirmed, it sends the files and the diff's hash the card showed to the step's route.
  answer = () => ({ body: { message: "Approved the .proofkin/ change of step ship" } });
  await ask(() => fire($("#owner-merge-ok"), "click"));
  assert.equal(requests.length, 1);
  assert.equal(requests[0].method, "POST");
  assert.equal(requests[0].path, "/api/plans/3/steps/ship/merge-as-owner");
  assert.deepEqual(JSON.parse(requests[0].body), { files: [".proofkin/x.md"], diff_hash: "h1" });
  assert.equal(toasts.at(-1), "Approved the .proofkin/ change of step ship");
  assert.equal(card().querySelector(".owner-merge .form-error"), null);

  // A refusal shows on the card, as text in the agent's words.
  answer = () => ({ status: 409, body: { error: "the .proofkin/ change changed since you saw it" } });
  await ask(() => fire($("#owner-merge-ok"), "click"));
  assert.equal(requests.length, 2);
  const error = card().querySelector(".owner-merge .form-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(words(error), "the .proofkin/ change changed since you saw it");
  assert.ok(button("Merge as owner…"), "it can be asked again");

  // A newer diff reached the card before the refusal came back: the refusal still shows, until
  // the diff changes again.
  answer = () => {
    show(ownerMerge({ diff_hash: "h1b" }));
    return { status: 409, body: { error: "the .proofkin/ change of step ship differs from the one you looked at" } };
  };
  await ask(() => fire($("#owner-merge-ok"), "click"));
  assert.equal(JSON.parse(requests.at(-1).body).diff_hash, "h1", "it sent the change it asked about");
  assert.equal(words(card().querySelector(".owner-merge .form-error")),
    "the .proofkin/ change of step ship differs from the one you looked at");
  show(ownerMerge({ diff_hash: "h1c" }));
  assert.equal(card().querySelector(".owner-merge .form-error"), null, "it goes with the next change");
  show(ownerMerge());

  // Approved: it waits its turn in the merge queue, with nothing to merge and no diff.
  show(ownerMerge({ approved: true }));
  assert.equal(words(card().querySelector(".owner-merge-approved")),
    "Approved Your approval covers this .proofkin/ change at head abc1234 on base branch main (1234567) in .proofkin/x.md. The pull request waits its turn in the merge queue like any other.");
  assert.equal(button("Merge as owner…"), undefined);
  assert.equal(card().querySelector("pre.owner-merge-diff"), null);
  assert.equal(sandbox.needsYouTaskWhy(sandbox.state.tasks[0]).why, "The boss left its merge to you",
    "the step's other wait stays as it was");
  assert.notEqual(sandbox.taskGroupOf(sandbox.state.tasks), "needs");

  // An identical diff on a different base stays approved and names the new base.
  const release = { base: "release/v2", base_commit: "def5678abc" };
  show(ownerMerge({ ...release, approved: true }));
  assert.match(words(card().querySelector(".owner-merge-approved")), /head abc1234 on base branch release\/v2 \(def5678\)/);
  assert.doesNotMatch(words(card()), /dropped your approval/);
  assert.equal(button("Merge as owner…"), undefined);

  // A base commit moved and the boss dropped the approval. Even on a fresh page the card
  // explains why, shows the new diff and asks for approval of that diff.
  const newer = "+++ b/.proofkin/x.md\n+Newer rule\n";
  show(ownerMerge({ ...release, base_commit: "7654321def", diff: newer, diff_hash: "h2",
    approval_dropped_on_base_change: true }));
  assert.match(words(card()), /The base changed\..*dropped your approval.*approve it again/);
  assert.match(words(card()), /head abc1234 on base branch release\/v2 \(7654321\)/);
  assert.equal(sandbox.taskGroupOf(sandbox.state.tasks), "needs");
  assert.equal(card().querySelector("pre.owner-merge-diff").textContent, newer);
  assert.equal(card().querySelector(".owner-merge .form-error"), null);
  answer = () => ({ body: {} });
  await ask(() => {
    assert.match(words(dialog()), /head abc1234 on base branch release\/v2 \(7654321\)/);
    assert.equal(document.activeElement, $("#owner-merge-cancel"));
    return fire($("#owner-merge-ok"), "click");
  });
  assert.deepEqual(JSON.parse(requests.at(-1).body), { files: [".proofkin/x.md"], diff_hash: "h2" });
  assert.equal(document.activeElement, button("Merge as owner…"), "returns focus after the card redraws");

  // A head-only update or an older card without a base doesn't blame a retarget.
  show(ownerMerge({ head: "7654321def", diff: newer, diff_hash: "h3" }));
  assert.doesNotMatch(words(card()), /The base changed/);
  show(ownerMerge({ base: undefined, base_commit: undefined }));
  assert.match(words(card()), /Waiting for the boss to check/);
  assert.equal(button("Merge as owner…"), undefined, "an old card can't confirm an unknown base");
  assert.doesNotMatch(words(card()), /base branch|undefined/);

  // HTML in the branch, diff or a file's name shows as written and makes no element.
  const html = '<img src="x" onerror="alert(1)"><script>alert(2)</script>';
  show(ownerMerge({ base: "release/<b>v2</b>", files: ['.proofkin/<b onclick="x()">y</b>.md'], diff: html }));
  assert.ok(words(card()).includes("release/<b>v2</b>"));
  const shown = card().querySelector("pre.owner-merge-diff");
  assert.equal(shown.textContent, html);
  assert.equal(shown.children.length, 0, "the diff is one text node");
  assert.deepEqual(card().querySelectorAll(".owner-merge-files li").map(words), ['.proofkin/<b onclick="x()">y</b>.md']);
  await ask(() => {
    assert.ok(words(dialog()).includes("release/<b>v2</b>"));
    assert.deepEqual($("#owner-merge-files").querySelectorAll("li").map(words), ['.proofkin/<b onclick="x()">y</b>.md']);
    return fire($("#owner-merge-cancel"), "click");
  });
  assert.equal(document.querySelectorAll("img, script, b").length, 0, "no element from the diff or the file names");

  // Who merges and why (#4620), in the boss's words, on a card that is otherwise as it was.
  const mergeBy = () => card().querySelectorAll(".merge-by").map(words);
  const showBy = (by, more = {}) => {
    show(ownerMerge());
    Object.assign(sandbox.state.tasks[0], { merge_by: by }, more);
    sandbox.renderTasks();
  };
  show(ownerMerge());
  assert.deepEqual(mergeBy(), [], "a step without it has no line");
  const squeezed = (text) => text.replace(/\s+/g, "");
  const before = squeezed(words(card()));
  const unread = { who: "owner", from: "project", why: "The owner merges: project shop's setting couldn't be read." };
  for (const [by, line] of [
    [{ who: "owner", from: "project", why: "The owner merges: project shop keeps merges with the owner." },
      "The owner merges: project shop keeps merges with the owner."],
    [{ who: "boss", from: "boss", why: "The boss merges: its setting lets it." }, "The boss merges: its setting lets it."],
    [unread, unread.why],
    [{ who: "owner", from: "repository", why: "the repositories' settings couldn't be read" },
      "The owner merges: the repositories' settings couldn't be read"],
    [{ who: "owner", from: "step" }, "The owner merges."],
  ]) {
    showBy(by);
    assert.deepEqual(mergeBy(), [line]);
    assert.equal(squeezed(words(card())).replace(squeezed(line), ""), before, "the rest of the card is as it was");
    assert.equal(button("Merge as owner…").getAttribute("aria-label"), "Merge as owner… step ship");
  }
  // Also from the step's progress, and while it waits; not once it is done, nor on another step.
  showBy(undefined);
  sandbox.state.tasks[0].progress.merge_by = unread;
  sandbox.renderTasks();
  assert.deepEqual(mergeBy(), [unread.why]);
  showBy(unread, { status: "waiting", progress: undefined });
  assert.deepEqual(mergeBy(), [unread.why]);
  for (const more of [{ status: "done", finished_ms: 2 }, { pull_request: false }]) {
    showBy(unread, more);
    assert.deepEqual(mergeBy(), []);
  }
  // HTML in it, such as in a project's name, shows as written and makes no element.
  const marked = 'The owner merges: project <b onclick="x()">shop</b> keeps merges with the owner.';
  showBy({ who: "owner", from: "project", why: marked });
  assert.deepEqual(mergeBy(), [marked]);
  assert.equal(card().querySelectorAll("b").length, 0);

  // A plan that isn't going offers no merge.
  sandbox.planGoing = false;
  show(ownerMerge());
  assert.equal(button("Merge as owner…"), undefined);
  assert.ok(card().querySelector("pre.owner-merge-diff"), "it still shows the change");

  console.log("ok: a .proofkin/ change left to its owner shows its files and diff, and merges as owner after asking");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
