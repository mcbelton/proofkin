// Cases for what the Inbox's handlers did with each request (ui/inbox.js, #2188), run by
// tests/ui.rs. The Tasks pane's Inbox panel and the confirmation dialog load from ui/index.html on
// the small fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs)
// and an API that records each request and answers as the agent's GET /api/inbox, GET
// /api/inbox/runs and GET /api/inbox/follows would, and as its answers to a proposal (POST
// /api/inbox/runs/{run}/proposals/{n}/{grade,edit,sign-off,decline,undo}) and to a follow (POST
// /api/inbox/follows/{id}/{extend,stop}) would, and as its answer to a request's Context choice
// (POST /api/inbox/requests/{id}/context, #2826) would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="inbox-page" id="inbox-page"');
mount(index, "dialog", 'id="inbox-repo-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
/** The Idempotency-Key of each request that sent one, in order (#2670). */
const keys = [];
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}${options.body ? ` ${options.body}` : ""}`);
  if (options.headers?.["Idempotency-Key"]) keys.push(options.headers["Idempotency-Key"]);
  const { status = 200, body: answered } = await answer(`${method} ${p}`, options.body ? JSON.parse(options.body) : null);
  if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
  return JSON.parse(JSON.stringify(answered));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console, api, crypto: globalThis.crypto,
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => `at ${ms}`,
});
vm.runInContext(read("markdown.js"), sandbox, { filename: "markdown.js" });
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
vm.runInContext('initInbox(); guardDialog($("#confirm-dialog"));', sandbox);
const S = vm.runInContext("({ loadInbox, inboxState })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const panel = $("#inbox-panel");
const rowOf = (id) => panel.querySelector(`[data-request="${id}"]`);
const control = (key) => panel.querySelector(`[data-inbox-focus="${key}"]`);
const card = (key) => panel.querySelector(`[data-proposal="${key}"]`);
const followCard = (id) => panel.querySelector(`[data-follow="${id}"]`);
/// A card's status chip's word and, after " · ", the inbox's own words beside it, if any.
const chip = (node) => {
  const detail = node.querySelector(".status-detail");
  return detail ? `${words(node.querySelector(".status"))} · ${words(detail)}` : words(node.querySelector(".status"));
};
const lines = (node) => node.querySelectorAll("p").filter((p) => p.textContent).map(words);
const buttons = (node) => node.querySelector(".inbox-answer-buttons")?.children.map(words) ?? [];
const deferred = () => {
  let release;
  const answered = new Promise((resolve) => { release = resolve; });
  answer = () => answered;
  return (value) => release(value);
};
/// Answers the confirmation dialog open now: `yes` confirms.
function confirmWith(yes) {
  const dialog = $("#confirm-dialog");
  assert.ok(dialog.open, "a confirmation is asked");
  if (yes) dialog.returnValue = "ok";
  dialog.close();
}
async function type(input, text) {
  input.value = text;
  await fire(input, "input");
}

// ---------- what the agent has ----------
const triage = {
  verdict: "act", kind: "review", repo: "github.com/acme/app", missing: [], confidence: 80, summary: "", why: "Bob asks for a review.",
  at_ms: 5000, model: null, by: "rules", current: true,
};
const asked = {
  id: "a1b2c3d4", state: "waiting", revision: 1, asked_ms: 9000, headline: "Review the passkey sign-in", from: "Bob Example", item_count: 1,
  places: [{ source: "github", source_name: "GitHub", where: "github.com/acme/app", link: "https://github.com/acme/app/pull/12", at_ms: 9000 }],
  link: "https://github.com/acme/app/pull/12", refs: ["github.com/acme/app#12"], account: "github.com/acme/app", triage, graded: null, grades: [],
};
const other = {
  ...asked, id: "b2c3d4e5", asked_ms: 8000, headline: "When does the login page ship?", link: null,
  places: [{ source: "teams", source_name: "Teams", where: "19:design@thread.v2", link: null, at_ms: 8000 }],
  triage: { ...triage, kind: null, repo: null },
};
const inbox = { on: true, requests: [asked, other], counts: { waiting: 2, new: 0, triaged: 0, ignored: 0 }, tallies: {} };

const APP = "github.com/acme/app";
const label = "Ada Lovelace's stand-in (AI)";
const change = (action, target, repo, at, text, title) => ({ action, target, ...(repo ? { repo } : {}), at, ...(title ? { title } : {}), text });
// A practice draft of a comment, for the owner to grade.
const draft = {
  action: "comment", target: `issue ${APP}#3`, repo: APP, policy: "practice", text: "The release notes need the new date.",
  acted: {
    status: "practice", policy: "practice", at: 9, digest: "d1",
    change: change("comment", `issue ${APP}#3`, APP, { repo: APP, issue: 3, label }, "The release notes need the new date."),
  },
};
// A reply in the Teams thread, which auto would have posted but asks, the owner not being away.
const reply = {
  action: "reply", target: "the Teams thread of item 1", policy: "auto", text: "I'll review it today.",
  acted: {
    status: "asking", policy: "ask", at: 9, digest: "d2", posts_as: "Ada Lovelace (ada@acme.test)",
    why: "you aren't away, and this handler acts on its own only while you are: it asks you",
    change: change("reply", "the Teams thread of item 1", null, { chat: "19:design@thread.v2", message: "1700000000001", label }, "I'll review it today."),
  },
};
// An approval made on its own, which can be undone.
const approval = {
  action: "approve", target: `pull request ${APP}#12`, repo: APP, policy: "auto", text: "Approved: the passkey sign-in works.",
  acted: {
    status: "done", policy: "auto", at: 9, digest: "d3",
    change: change("approve", `pull request ${APP}#12`, APP, { repo: APP, pull: 12, head: "4f2a9c1", label }, "Approved: the passkey sign-in works."),
    ended: { at: 10, text: "Done", link: "https://github.com/acme/app/pull/12#pullrequestreview-7" }, undo: { can: true },
  },
};
// A review posted on GitHub, which keeps it, and whose link isn't one.
const posted = {
  action: "review", target: `pull request ${APP}#12`, repo: APP, policy: "ask", text: "Add a test for the email fallback.",
  acted: {
    status: "done", policy: "ask", at: 9, digest: "d4", signed_off: { digest: "d4", at: 10 },
    change: change("review", `pull request ${APP}#12`, APP, { repo: APP, pull: 12, head: "4f2a9c1", label }, "Add a test for the email fallback."),
    ended: { at: 11, text: "Done", link: "javascript:alert(1)" }, undo: { can: false, why: "GitHub keeps a review once it is posted" },
  },
};
// An issue to file, with its title, waiting for the owner's sign-off.
const issue = {
  action: "file", target: `the repository ${APP}`, repo: APP, policy: "ask", title: "Passkey sign-in fails on Safari", text: "Steps to reproduce: sign in on Safari 17.",
  acted: {
    status: "asking", policy: "ask", at: 9, digest: "d5",
    bound: { kind: "send", text: "Steps to reproduce: sign in on Safari 17.", destination: `the repository ${APP} (repo ${APP})`, audience: [], digest: "d5" },
    change: change("file", `the repository ${APP}`, APP, { repo: APP, label }, "Steps to reproduce: sign in on Safari 17.", "Passkey sign-in fails on Safari"),
  },
};
const run = {
  id: "0c1d2e3f", handler: "review", request: "a1b2c3d4", revision: 1, triaged: 5, at: 9, at_ms: 9000, outcome: "proposed",
  proposals: [draft, reply, approval, posted, issue], dropped: ["a merge: the handler may not take it"],
  summary: "review the change and reply", why: "Bob asks Ada to review pull request 12.", model: "copilot/gpt-5", model_calls: 1, workiq_calls: 0,
};
/// `run` with proposal `n` (from 1) acted on as `acted`.
const actedAs = (from, n, acted) => ({ ...from, proposals: from.proposals.map((p, at) => (at === n - 1 ? { ...p, acted } : p)) });
const follow = {
  id: "5e6f7a8b", handler: "review", request: "a1b2c3d4", thing: { kind: "pull-request", repo: APP, number: 12 },
  until: "pull-request-approved", every_mins: 15, max_runs: 10, started: 1, deadline: 2000, status: "following", runs: 1, looks: 3,
  what: `pull request ${APP}#12`, until_shown: "its pull request is approved", started_ms: 1000, deadline_ms: 2000000,
  next_ms: 5000, looked_ms: 4000, ended_ms: null,
};
const done = {
  ...follow, id: "6f7a8b9c", status: "done", runs: 2, looks: 4, why: "what it waited for came", evidence: "approved: yes",
  next_ms: null, ended_ms: 3000,
};
const agent = { runs: [run], follows: [follow, done] };
const listing = (call) => {
  if (call === "GET /api/inbox?limit=50") return { body: inbox };
  if (call === "GET /api/inbox/runs") return { body: { runs: agent.runs } };
  if (call === "GET /api/inbox/follows") return { body: { follows: agent.follows } };
  return assert.fail(`no answer for ${call}`);
};
/// The agent's answer to a proposal of `changed`, number `n`, which it keeps.
const kept = (changed, n) => {
  agent.runs = [changed];
  return { body: { proposal: changed.proposals[n - 1], run: changed } };
};

(async () => {
  answer = listing;
  await S.loadInbox();
  assert.deepEqual(requests.splice(0), ["GET /api/inbox?limit=50", "GET /api/inbox/runs", "GET /api/inbox/follows"]);
  // What waits for the owner counts in the panel's head.
  assert.equal(words($("#inbox-count")), "2 waiting · 2 to sign off · 1 draft to grade");
  // The request still offers only its own four buttons, in its reading pane (#2893); what its
  // handlers did shows under them.
  const select = (id) => rowOf(id).querySelector(".inbox-row-open").click();
  select("b2c3d4e5");
  assert.ok(rowOf("b2c3d4e5").querySelector(".inbox-reading"));
  assert.equal(rowOf("b2c3d4e5").querySelector(".inbox-handled"), null, "nothing for a request no handler did anything with");
  select("a1b2c3d4");
  const row = rowOf("a1b2c3d4");
  assert.deepEqual(row.querySelector(".task-actions").children.map(words), ["Open", "Snooze…", "Ignore", "Triage again", "Mark done", "Archive", "Delete", "Grade…"]);
  assert.equal(words(row.querySelector(".inbox-handled-h")), "What your handlers did");

  // ---------- its follows ----------
  // Where each stands, with its runs and looks, its next look and its deadline, or how it ended.
  let following = followCard("5e6f7a8b");
  assert.equal(words(following.querySelector(".inbox-follow-what")), `review follows pull request ${APP}#12 until its pull request is approved`);
  assert.equal(chip(following), "Waiting · Following");
  assert.equal(following.querySelector(".status").getAttribute("data-status"), "waiting");
  assert.deepEqual(lines(following), ["1 of 10 runs · 3 looks · looks next at 5000 · last looked at 4000 · stops by at 2000000"]);
  assert.deepEqual(buttons(following), ["Extend…", "Stop"]);
  const ended = followCard("6f7a8b9c");
  assert.equal(chip(ended), "Done");
  assert.deepEqual(lines(ended), ["2 of 10 runs · 4 looks · ended at 3000", "What it waited for came.", "What showed it: approved: yes."]);
  assert.deepEqual(buttons(ended), [], "an ended follow can't be stopped or extended");
  // FWD-2 (#2384): one that falls back to looking says so and why, in the agent's words; one
  // that listens says that instead of when it looks next.
  const followNode = vm.runInContext("inboxFollowNode", sandbox);
  const noExtension = "gh has no webhook extension (gh extension install cli/gh-webhook)";
  const instead = `It looks every 15 minutes instead of listening to its pull request's events: ${noExtension}`;
  const fellBack = followNode({ ...follow, listening: { on: false, connects: 1, shared: 1, why: noExtension }, looks_instead: instead });
  assert.deepEqual(lines(fellBack), [
    "1 of 10 runs · 3 looks · looks next at 5000 · last looked at 4000 · stops by at 2000000",
    `${instead}.`,
  ]);
  const listens = followNode({ ...follow, listening: { on: true, since: 1, connects: 1, shared: 2 }, looks_instead: null });
  assert.deepEqual(lines(listens), ["1 of 10 runs · 3 looks · listens to its events · last looked at 4000 · stops by at 2000000"]);

  // ---------- its runs ----------
  // A run: its handler, when it ran and how it ended, its summary and why, its model and calls,
  // what it dropped or left out, folded, then its proposals.
  const ran = row.querySelector('[data-run="0c1d2e3f"]');
  assert.deepEqual(ran.children.filter((c) => c.localName === "p").map(words), [
    "review ran at 9000: it proposed what it would do.",
    "Review the change and reply.",
    "Why: Bob asks Ada to review pull request 12.",
    "by copilot/gpt-5 · 1 model call · 0 Work IQ calls",
  ]);
  assert.equal(words(ran.querySelector(".inbox-run-notes summary")), "What it dropped or left out (1)");
  assert.deepEqual(ran.querySelectorAll(".inbox-run-notes li").map(words), ["Dropped: a merge: the handler may not take it"]);
  // A practice draft: that it only practices, is a draft and carries the AI label, each a label
  // of its own (#2623), what it would post, as plain text, its exact change folded with its
  // SHA-256, and Grade….
  let drafted = card("0c1d2e3f-1");
  assert.equal(words(drafted.querySelector(".inbox-proposal-title")), "Comment");
  assert.equal(chip(drafted), "Needs you · Waits for your grade");
  assert.equal(drafted.querySelector(".status").getAttribute("data-status"), "needs_you");
  assert.deepEqual(lines(drafted), [
    `Issue ${APP}#3 · in ${APP}`,
    "Policy practice.",
    "PRACTICE – nothing is sent",
    `Draft – nothing sent · to issue ${APP}#3`,
    "AI draft: it posts with the label Ada Lovelace's stand-in (AI)",
    "A practice draft: nothing was made. Your grade tells how this handler would do.",
  ]);
  assert.deepEqual(drafted.querySelectorAll(".trust-label").map((l) => [l.getAttribute("data-trust"), l.children[0].localName]),
    [["practice", "svg"], ["draft", "svg"], ["ai", "svg"]], "each label has words and an icon");
  assert.equal(drafted.querySelector("pre.inbox-proposal-text").textContent, "The release notes need the new date.");
  assert.equal(drafted.querySelector("pre.inbox-proposal-text").getAttribute("tabindex"), "0", "a long text scrolls from the keyboard");
  assert.equal(words(drafted.querySelector(".inbox-proposal-exact summary")), "Exact change");
  const exact = drafted.querySelector(".inbox-proposal-exact pre").textContent;
  assert.match(exact, /^comment on issue github\.com\/acme\/app#3, in github\.com\/acme\/app\nrepo: github\.com\/acme\/app\nissue: 3\nlabel: Ada Lovelace's stand-in \(AI\)\n\nThe release notes need the new date\.\n\nSHA-256 of the change: d1$/);
  assert.deepEqual(buttons(drafted), ["Grade…"]);
  // A change that waits for the owner's sign-off, auto having asked: live, posting as the account
  // named (#2623); Edit…, Decline, and the button that signs it off, named for what it does.
  let signing = card("0c1d2e3f-2");
  assert.equal(words(signing.querySelector(".inbox-proposal-title")), "Reply in Teams");
  assert.equal(chip(signing), "Needs you · Waits for your sign-off");
  assert.equal(signing.querySelector(".status").getAttribute("data-status"), "needs_you");
  assert.deepEqual(lines(signing), [
    "The Teams thread of item 1",
    "Policy ask, not its own auto: you aren't away, and this handler acts on its own only while you are: it asks you",
    "LIVE – posts as Ada Lovelace (ada@acme.test)",
    "Draft – nothing sent · to the Teams thread of item 1",
    "AI draft: it posts with the label Ada Lovelace's stand-in (AI)",
    "Nothing is made until you sign it off: then exactly this change is made, once.",
  ]);
  assert.deepEqual(buttons(signing), ["Edit…", "Decline", "Post the reply"]);
  assert.match(control("0c1d2e3f-2-sign").className, /\bprimary\b/);
  assert.equal(control("0c1d2e3f-2-sign").getAttribute("aria-describedby"), "inbox-p-0c1d2e3f-2-h");
  // A change made that its host lets be undone; one it doesn't, saying why, its link no link.
  assert.equal(chip(card("0c1d2e3f-3")), "Done");
  assert.equal(words(card("0c1d2e3f-3").querySelector(".inbox-proposal-said")), "Done. Open");
  assert.equal(words(card("0c1d2e3f-3").querySelector('[data-trust="ai"]')), "Posted by Ada Lovelace's stand-in (AI) for you, at 10000");
  assert.equal(card("0c1d2e3f-3").querySelector(".inbox-proposal-said a").getAttribute("href"), "https://github.com/acme/app/pull/12#pullrequestreview-7");
  assert.deepEqual(buttons(card("0c1d2e3f-3")), ["Undo"]);
  assert.deepEqual(lines(card("0c1d2e3f-4")).slice(3), ["Done.", "It can't be undone: GitHub keeps a review once it is posted."]);
  assert.equal(card("0c1d2e3f-4").querySelector("a"), null);
  assert.deepEqual(buttons(card("0c1d2e3f-4")), []);
  // An issue to file: its title too, and what its sign-off approves exactly (#2623), which its
  // button names too.
  assert.equal(words(card("0c1d2e3f-5").querySelector(".inbox-proposal-change-title")), "Title: Passkey sign-in fails on Safari");
  assert.equal(words($("#inbox-p-0c1d2e3f-5-bound")), `Approves exactly this text, to the repository ${APP} (repo ${APP}): any change needs a new look`);
  assert.equal(control("0c1d2e3f-5-sign").getAttribute("aria-describedby"), "inbox-p-0c1d2e3f-5-h inbox-p-0c1d2e3f-5-bound");
  assert.deepEqual(buttons(card("0c1d2e3f-5")), ["Edit…", "Decline", "File it"]);
  // One bound to a pull request's head names it; one whose handler practices now is never
  // signed off, and says why.
  const asNode = vm.runInContext("inboxProposalNode", sandbox);
  const headBound = {
    ...approval, policy: "ask",
    acted: { ...approval.acted, status: "asking", policy: "ask", ended: null, undo: null, bound: { kind: "head", head: "4f2a9c1", digest: "d3" } },
  };
  assert.equal(words(asNode(run, headBound, 9).querySelector('[data-trust="bound"]')), "Approves exactly head 4f2a9c1: a newer push needs a new look");
  const practicing = asNode(run, { ...headBound, acted: { ...headBound.acted, practice: true } }, 9);
  assert.equal(words(practicing.querySelector('[data-trust="practice"]')), "PRACTICE – nothing is sent");
  assert.equal(practicing.querySelector('[data-trust="live"]'), null);
  assert.equal(practicing.querySelector('[data-trust="bound"]'), null);
  assert.equal(words(practicing.querySelector(".inbox-proposal-said")), "Its handler practices now, so nothing of it is sent: take the handler live to sign it off.");
  assert.equal(practicing.querySelector(".inbox-sign-off").disabled, true);

  // A refresh that changes nothing draws nothing.
  const before = card("0c1d2e3f-1");
  await S.loadInbox();
  requests.length = 0;
  assert.equal(card("0c1d2e3f-1"), before);

  // ---------- grading a practice draft ----------
  // Grade… opens its form under it, as the stand-in's practice answers are graded.
  await fire(control("0c1d2e3f-1-grade"), "click");
  const form = () => $("#inbox-p-0c1d2e3f-1-grade");
  assert.ok(card("0c1d2e3f-1").contains(form()));
  assert.equal(control("0c1d2e3f-1-grade").getAttribute("aria-expanded"), "true");
  assert.equal(control("0c1d2e3f-1-grade").getAttribute("aria-controls"), "inbox-p-0c1d2e3f-1-grade");
  assert.deepEqual(form().querySelectorAll("label.check").map(words), [
    "Good: right as it was", "Small edits: right once I edit it", "Wrong: it shouldn't have done this",
  ]);
  assert.equal(document.activeElement, $("#inbox-p-0c1d2e3f-1-grade-good"));
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-text").closest(".field").hidden, true);
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-note").closest(".field").hidden, true);
  assert.deepEqual(form().querySelector(".form-actions").children.map(words), ["Cancel", "Save grade"]);
  // No grade picked: said inline, and nothing is sent.
  await fire(form(), "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-p-0c1d2e3f-1-grade-error")), "Pick a grade: good, small edits or wrong.");
  // Small edits: its text, as drafted, to edit; wrong: a note.
  $("#inbox-p-0c1d2e3f-1-grade-wrong").checked = true;
  await fire($("#inbox-p-0c1d2e3f-1-grade-wrong"), "change");
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-note").closest(".field").hidden, false);
  $("#inbox-p-0c1d2e3f-1-grade-small-edits").checked = true;
  await fire($("#inbox-p-0c1d2e3f-1-grade-small-edits"), "change");
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-note").closest(".field").hidden, true);
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-text").closest(".field").hidden, false);
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-text").value, "The release notes need the new date.");
  const edited = "The release notes need the new date: 12 December.";
  await type($("#inbox-p-0c1d2e3f-1-grade-text"), edited);
  // Saving says so; a refusal shows in the form, in the agent's words, keeping what was typed.
  let release = deferred();
  let submitted = fire(form(), "submit");
  await tick();
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/runs/0c1d2e3f/proposals/1/grade ${JSON.stringify({ grade: "small-edits", text: edited })}`]);
  const saving = form().querySelector('button[type="submit"]');
  assert.equal(words(saving), "Saving…");
  assert.equal(saving.getAttribute("aria-disabled"), "true");
  release({ status: 400, body: { error: "the text has at most 4000 characters, not 4100", field: "text" } });
  await submitted;
  assert.equal(words($("#inbox-p-0c1d2e3f-1-grade-error")), "the text has at most 4000 characters, not 4100");
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-text").value, edited);
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-small-edits").checked, true);
  assert.equal(document.activeElement, $("#inbox-p-0c1d2e3f-1-grade-text"));
  // Graded: the form closes, and the card shows the grade.
  const graded = actedAs(run, 1, { ...draft.acted, graded: { grade: "small-edits", at: 12, text: edited } });
  answer = () => kept(graded, 1);
  await fire(form(), "submit");
  assert.equal(requests.splice(0).length, 1);
  assert.equal(form(), null);
  drafted = card("0c1d2e3f-1");
  assert.equal(chip(drafted), "Done · Graded");
  assert.equal(words(drafted.querySelector(".inbox-proposal-said")), `Your grade: small edits, at 12000; as you edited it: ${edited}`);
  assert.equal(document.activeElement, control("0c1d2e3f-1-grade"));
  assert.equal(control("0c1d2e3f-1-grade").getAttribute("aria-expanded"), "false");
  assert.deepEqual(toasts.splice(0), [{ text: "Graded the draft: small edits", kind: undefined }]);
  assert.equal(words($("#inbox-count")), "2 waiting · 2 to sign off");
  // Grade… again opens it with that grade; Escape closes it, sending nothing.
  await fire(control("0c1d2e3f-1-grade"), "click");
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-small-edits").checked, true);
  assert.equal($("#inbox-p-0c1d2e3f-1-grade-text").value, edited);
  await fire(form(), "keydown", { key: "Escape" });
  assert.equal(form(), null);
  assert.equal(document.activeElement, control("0c1d2e3f-1-grade"));
  assert.deepEqual(requests, []);

  // ---------- editing, then signing off ----------
  // Edit…: its text in its place, the sign-off disabled meanwhile; a reply has no title.
  await fire(control("0c1d2e3f-2-edit"), "click");
  const editForm = () => $("#inbox-p-0c1d2e3f-2-edit");
  assert.ok(card("0c1d2e3f-2").contains(editForm()));
  assert.equal(document.activeElement, $("#inbox-p-0c1d2e3f-2-edit-text"));
  assert.equal($("#inbox-p-0c1d2e3f-2-edit-title"), null);
  assert.equal(card("0c1d2e3f-2").querySelector("pre.inbox-proposal-text"), null);
  assert.equal(control("0c1d2e3f-2-sign").disabled, true, "nothing is signed off while it is edited");
  assert.match(words(editForm()), /Once saved, it is the change you sign off: its SHA-256 changes with it\./);
  // Nothing changed: nothing is sent, and the form closes.
  await fire(editForm(), "submit");
  assert.deepEqual(requests, []);
  assert.equal(editForm(), null);
  assert.equal(document.activeElement, control("0c1d2e3f-2-edit"));
  // Edited and saved: the card shows its new text, whose SHA-256 the button signs off next.
  await fire(control("0c1d2e3f-2-edit"), "click");
  await type($("#inbox-p-0c1d2e3f-2-edit-text"), "I'll review it this afternoon.");
  const rewritten = actedAs(graded, 2, { ...reply.acted, digest: "d2b", change: { ...reply.acted.change, text: "I'll review it this afternoon." } });
  release = deferred();
  submitted = fire(editForm(), "submit");
  await tick();
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/runs/0c1d2e3f/proposals/2/edit ${JSON.stringify({ text: "I'll review it this afternoon." })}`]);
  assert.equal(words(editForm().querySelector('button[type="submit"]')), "Saving…");
  release(kept(rewritten, 2));
  await submitted;
  assert.equal(editForm(), null);
  assert.equal(card("0c1d2e3f-2").querySelector("pre.inbox-proposal-text").textContent, "I'll review it this afternoon.");
  assert.equal(document.activeElement, control("0c1d2e3f-2-edit"));
  // A sign-off the agent refuses, its change having changed in another tab, says so (#2623) on
  // the card, which shows the change as it is now: nothing was made.
  const elsewhere = actedAs(rewritten, 2, { ...rewritten.proposals[1].acted, digest: "d2c", change: { ...reply.acted.change, text: "I'll review it tomorrow." } });
  agent.runs = [elsewhere];
  const changed = "this isn't the change that waits for your sign-off: it changed since you were shown it, so check it, then sign it off again";
  answer = (call) => (call.startsWith("POST") ? { status: 409, body: { error: changed, reason: "changed" } } : listing(call));
  control("0c1d2e3f-2-sign").focus();
  await fire(control("0c1d2e3f-2-sign"), "click");
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/2/sign-off {"digest":"d2b"}', "GET /api/inbox/runs"]);
  assert.equal(words($("#inbox-p-0c1d2e3f-2-error")), `Changed since you looked — review again: ${changed}`);
  assert.equal(control("0c1d2e3f-2-retry"), null, "no Retry of a sign-off whose change changed");
  assert.equal(card("0c1d2e3f-2").querySelector("pre.inbox-proposal-text").textContent, "I'll review it tomorrow.");
  assert.equal(document.activeElement, control("0c1d2e3f-2-sign"));
  // One the agent refuses as changed though the card's digest is still the change's, what it
  // is bound to having moved (#2623), offers no Retry either: the owner looks again first.
  const moved = "the pull request changed since this approval was drafted: its head is 9f8e7d6c5b4a, not 4f2a9c1d3e5b, so nothing was approved";
  answer = (call) => (call.startsWith("POST") ? { status: 409, body: { error: moved, reason: "changed" } } : listing(call));
  await fire(control("0c1d2e3f-2-sign"), "click");
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/2/sign-off {"digest":"d2c"}', "GET /api/inbox/runs"]);
  assert.equal(words($("#inbox-p-0c1d2e3f-2-error")), `Changed since you looked — review again: ${moved}`);
  assert.equal(control("0c1d2e3f-2-retry"), null, "no Retry of a sign-off refused as changed");
  // Signed off as shown: the button says so while the change is made, once; then the card says
  // how it ended, where focus goes, and its Undo.
  const posting = actedAs(elsewhere, 2, {
    ...elsewhere.proposals[1].acted, status: "done", signed_off: { digest: "d2c", at: 13 }, undo: { can: true },
    ended: { at: 13, text: "Done", link: "https://teams.microsoft.com/l/message/19:design@thread.v2/1700000000002" },
  });
  release = deferred();
  const clicked = fire(control("0c1d2e3f-2-sign"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/2/sign-off {"digest":"d2c"}']);
  assert.equal(words(control("0c1d2e3f-2-sign")), "Posting…");
  assert.equal(control("0c1d2e3f-2-sign").getAttribute("aria-disabled"), "true");
  assert.equal(control("0c1d2e3f-2-sign").disabled, false, "it keeps its focus while it posts");
  assert.equal(control("0c1d2e3f-2-decline").getAttribute("aria-disabled"), "true");
  release(kept(posting, 2));
  await clicked;
  signing = card("0c1d2e3f-2");
  assert.equal(chip(signing), "Done");
  assert.equal(words($("#inbox-p-0c1d2e3f-2-error")), "");
  assert.deepEqual(buttons(signing), ["Undo"]);
  assert.equal(document.activeElement, signing.querySelector(".inbox-proposal-said"));
  assert.equal(words($("#inbox-count")), "2 waiting · 1 to sign off");

  // ---------- an issue's title, and declining ----------
  await fire(control("0c1d2e3f-5-edit"), "click");
  assert.equal(document.activeElement, $("#inbox-p-0c1d2e3f-5-edit-title"));
  assert.equal($("#inbox-p-0c1d2e3f-5-edit-title").value, "Passkey sign-in fails on Safari");
  await fire($("#inbox-p-0c1d2e3f-5-edit"), "keydown", { key: "Escape" });
  assert.equal($("#inbox-p-0c1d2e3f-5-edit"), null);
  const declined = actedAs(posting, 5, { ...issue.acted, status: "declined", ended: { at: 14, text: "Declined by you: nothing was made" } });
  control("0c1d2e3f-5-decline").focus();
  // One that fails, the agent being busy, says why and offers Retry, which sends the same
  // answer again and says so meanwhile.
  answer = (call) => (call.startsWith("POST") ? { status: 503, body: { error: "the agent is busy: try again in a minute" } } : listing(call));
  keys.length = 0;
  await fire(control("0c1d2e3f-5-decline"), "click");
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/runs/0c1d2e3f/proposals/5/decline", "GET /api/inbox/runs"]);
  assert.equal(keys.length, 1, "the answer carries an Idempotency-Key");
  assert.equal(words($("#inbox-p-0c1d2e3f-5-error")), "the agent is busy: try again in a minute");
  assert.equal(words(control("0c1d2e3f-5-retry")), "Retry");
  assert.equal(control("0c1d2e3f-5-retry").getAttribute("aria-describedby"), "inbox-p-0c1d2e3f-5-error");
  control("0c1d2e3f-5-retry").focus();
  release = deferred();
  const retried = fire(control("0c1d2e3f-5-retry"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/runs/0c1d2e3f/proposals/5/decline"]);
  const [failedKey, retriedKey] = keys.splice(0);
  assert.equal(retriedKey, failedKey, "Retry sends the failed answer's key again, so the agent acts on it once");
  assert.equal(words(control("0c1d2e3f-5-retry")), "Retrying…");
  assert.equal(control("0c1d2e3f-5-retry").getAttribute("aria-disabled"), "true");
  assert.equal(words($("#inbox-p-0c1d2e3f-5-error")), "");
  release(kept(declined, 5));
  await retried;
  assert.equal(control("0c1d2e3f-5-retry"), null);
  assert.equal(chip(card("0c1d2e3f-5")), "Cancelled · Declined");
  assert.equal(words(card("0c1d2e3f-5").querySelector(".inbox-proposal-said")), "Declined by you: nothing was made.");
  assert.deepEqual(buttons(card("0c1d2e3f-5")), []);
  assert.equal(document.activeElement, card("0c1d2e3f-5").querySelector(".inbox-proposal-said"));
  assert.equal(words($("#inbox-count")), "2 waiting");

  // ---------- undoing ----------
  // Undo asks first, saying what it undoes; Cancel sends nothing.
  control("0c1d2e3f-3-undo").focus();
  let undoing = fire(control("0c1d2e3f-3-undo"), "click");
  await tick();
  assert.equal(words($("#confirm-h")), `Undo: Approve, pull request ${APP}#12?`);
  assert.equal(words($("#confirm-body")), "It withdraws the approval: it dismisses the review on GitHub, or resets your vote and deletes its comment on Azure Repos. It is undone once, and never made again.");
  assert.equal(words($("#confirm-ok")), "Undo change");
  confirmWith(false);
  await undoing;
  assert.deepEqual(requests, []);
  assert.equal(document.activeElement, control("0c1d2e3f-3-undo"));
  const undone = actedAs(declined, 3, { ...approval.acted, status: "undone", undone: { at: 15, text: "Undone" } });
  answer = () => kept(undone, 3);
  undoing = fire(control("0c1d2e3f-3-undo"), "click");
  await tick();
  confirmWith(true);
  await undoing;
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/runs/0c1d2e3f/proposals/3/undo"]);
  assert.equal(chip(card("0c1d2e3f-3")), "Cancelled · Undone");
  assert.equal(words(card("0c1d2e3f-3").querySelector(".inbox-proposal-said")), "Undone.");
  assert.deepEqual(buttons(card("0c1d2e3f-3")), []);

  // ---------- extending a follow ----------
  await fire(control("f-5e6f7a8b-extend"), "click");
  const extend = () => $("#inbox-f-5e6f7a8b-extend");
  assert.ok(followCard("5e6f7a8b").contains(extend()));
  assert.equal(control("f-5e6f7a8b-extend").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, $("#inbox-f-5e6f7a8b-hours"));
  assert.deepEqual(extend().querySelectorAll("label").map(words), ["More hours", "More runs"]);
  assert.deepEqual(extend().querySelectorAll(".field .muted").map(words), [
    "At most 335: never past at 1209601000, 14 days after it started.",
    "At most 90: it has 10, and a follow runs 100 times at most.",
  ]);
  assert.equal($("#inbox-f-5e6f7a8b-hours").getAttribute("max"), "335");
  assert.equal($("#inbox-f-5e6f7a8b-runs").getAttribute("max"), "90");
  // Nothing to add: said inline, and nothing is sent.
  await fire(extend(), "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-f-5e6f7a8b-extend-error")), "Give the hours or the runs to add.");
  // More than it can have: said as it is typed, on the field, and again on submit, sending
  // nothing; a value within it clears that at once.
  await type($("#inbox-f-5e6f7a8b-hours"), "24");
  assert.equal(words($("#inbox-f-5e6f7a8b-extend-error")), "", "typing, no value asked for yet");
  await type($("#inbox-f-5e6f7a8b-runs"), "95");
  assert.equal(words($("#inbox-f-5e6f7a8b-extend-error")), "It can have 90 more runs at most.");
  assert.equal($("#inbox-f-5e6f7a8b-runs").getAttribute("aria-invalid"), "true");
  assert.equal($("#inbox-f-5e6f7a8b-hours").hasAttribute("aria-invalid"), false);
  await fire(extend(), "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-f-5e6f7a8b-extend-error")), "It can have 90 more runs at most.");
  assert.equal(document.activeElement, $("#inbox-f-5e6f7a8b-runs"));
  await type($("#inbox-f-5e6f7a8b-runs"), "9");
  assert.equal(words($("#inbox-f-5e6f7a8b-extend-error")), "");
  assert.equal($("#inbox-f-5e6f7a8b-runs").hasAttribute("aria-invalid"), false);
  // Sent: a refusal shows in the form, in the agent's words, keeping what was typed.
  release = deferred();
  submitted = fire(extend(), "submit");
  await tick();
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/follows/5e6f7a8b/extend {"hours":24,"runs":9}']);
  assert.equal(words(extend().querySelector('button[type="submit"]')), "Extending…");
  release({ status: 400, body: { error: "a follow runs at most 100 times: it can have 5 more runs at most", field: "runs" } });
  await submitted;
  assert.equal(words($("#inbox-f-5e6f7a8b-extend-error")), "a follow runs at most 100 times: it can have 5 more runs at most");
  assert.equal($("#inbox-f-5e6f7a8b-hours").value, "24");
  assert.equal(document.activeElement, $("#inbox-f-5e6f7a8b-runs"));
  // Extended: the card shows its new runs and deadline.
  await type($("#inbox-f-5e6f7a8b-runs"), "5");
  const extended = { ...follow, max_runs: 15, deadline_ms: 88400000 };
  agent.follows = [extended, done];
  answer = () => ({ body: { follow: extended } });
  await fire(extend(), "submit");
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/follows/5e6f7a8b/extend {"hours":24,"runs":5}']);
  assert.equal(extend(), null);
  following = followCard("5e6f7a8b");
  assert.deepEqual(lines(following), ["1 of 15 runs · 3 looks · looks next at 5000 · last looked at 4000 · stops by at 88400000"]);
  assert.equal(document.activeElement, control("f-5e6f7a8b-extend"));
  assert.deepEqual(toasts.splice(0), [{ text: `Extended the follow of pull request ${APP}#12`, kind: undefined }]);

  // ---------- stopping a follow ----------
  // Stop asks first; confirmed, it says so while it stops, then the follow shows it stopped, and
  // focus goes to what it followed.
  control("f-5e6f7a8b-stop").focus();
  release = deferred();
  const stopping = fire(control("f-5e6f7a8b-stop"), "click");
  await tick();
  assert.equal(words($("#confirm-h")), `Stop following pull request ${APP}#12?`);
  assert.equal(words($("#confirm-ok")), "Stop following request");
  confirmWith(true);
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/follows/5e6f7a8b/stop"]);
  assert.equal(words(control("f-5e6f7a8b-stop")), "Stopping…");
  assert.equal(control("f-5e6f7a8b-stop").getAttribute("aria-disabled"), "true");
  const stopped = { ...extended, status: "stopped", why: "stopped by you", next_ms: null, ended_ms: 20000 };
  agent.follows = [stopped, done];
  release({ body: { follow: stopped } });
  await stopping;
  following = followCard("5e6f7a8b");
  assert.equal(chip(following), "Cancelled · Stopped");
  assert.deepEqual(lines(following), ["1 of 15 runs · 3 looks · ended at 20000", "Stopped by you."]);
  assert.deepEqual(buttons(following), []);
  assert.equal(document.activeElement, following.querySelector(".inbox-follow-what"));

  // ---------- a failed Approve ----------
  // A sign-off the agent couldn't take, busy, while the change still waits as it was shown,
  // offers Retry, which signs off the same SHA-256 again.
  const approving = {
    ...run, id: "1e2f3a4b", at: 16, at_ms: 16000, dropped: [],
    proposals: [{ ...approval, policy: "ask", acted: { status: "asking", policy: "ask", at: 16, digest: "d6", change: approval.acted.change } }],
  };
  agent.runs = [agent.runs[0], approving];
  answer = listing;
  await S.loadInbox();
  requests.length = 0;
  assert.deepEqual(buttons(card("1e2f3a4b-1")), ["Edit…", "Decline", "Approve"]);
  const busy = "the agent is busy: try again in a minute";
  answer = (call) => (call.startsWith("POST") ? { status: 503, body: { error: busy } } : listing(call));
  control("1e2f3a4b-1-sign").focus();
  await fire(control("1e2f3a4b-1-sign"), "click");
  const signOff = 'POST /api/inbox/runs/1e2f3a4b/proposals/1/sign-off {"digest":"d6"}';
  assert.deepEqual(requests.splice(0), [signOff, "GET /api/inbox/runs"]);
  assert.equal(words($("#inbox-p-1e2f3a4b-1-error")), busy);
  assert.equal(words(control("1e2f3a4b-1-retry")), "Retry");
  // Retried, it is tried, once, and fails there: the agent keeps it failed, never tried again,
  // so the card offers no Retry, and says why and what to do instead.
  const notMade = "Not made: GitHub refused the approval (HTTP 422): the pull request is closed";
  const failedApproval = actedAs(approving, 1, {
    ...approving.proposals[0].acted, status: "failed", signed_off: { digest: "d6", at: 17 }, ended: { at: 17, text: notMade },
  });
  release = deferred();
  const retriedApproval = fire(control("1e2f3a4b-1-retry"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), [signOff], "the same sign-off, by the same SHA-256");
  assert.equal(words(control("1e2f3a4b-1-retry")), "Retrying…");
  agent.runs = [agent.runs[0], failedApproval];
  release({ body: { proposal: failedApproval.proposals[0], run: failedApproval } });
  await retriedApproval;
  const failedCard = card("1e2f3a4b-1");
  assert.equal(chip(failedCard), "Failed");
  assert.equal(control("1e2f3a4b-1-retry"), null, "a change tried once is never tried again");
  assert.deepEqual(buttons(failedCard), []);
  assert.equal(words($("#inbox-p-1e2f3a4b-1-error")), "");
  assert.deepEqual(lines(failedCard).slice(2), [
    `${notMade}.`,
    "Proofkin never tries it again, so nothing retries it: if it is still wanted, check where it acts, then make it yourself there.",
  ]);
  // One whose handler runs on the request again says that instead.
  const proposalNode = vm.runInContext("inboxProposalNode", sandbox);
  const again = proposalNode({ ...failedApproval, again: 17 }, failedApproval.proposals[0], 1);
  assert.equal(words(again.querySelector("[data-inbox-next]")),
    "Proofkin never tries it again: its handler runs on the request again, and anything it proposes then waits here for you.");
  // A handler drafts from what other people wrote (#2624): a zero-width or text direction
  // character in its text shows as a marker, in the text and in the exact change signed off.
  const sly = "I approve\u202E the change\u200B.";
  const hiding = proposalNode(run, { ...reply, text: sly, acted: { ...reply.acted, change: { ...reply.acted.change, text: sly } } }, 2);
  assert.equal(hiding.querySelector("pre.inbox-proposal-text").textContent, "I approve⟨U+202E⟩ the change⟨U+200B⟩.");
  assert.match(hiding.querySelector(".inbox-proposal-exact pre").textContent, /\nI approve⟨U\+202E⟩ the change⟨U\+200B⟩\.\n/);
  assert.deepEqual(hiding.querySelectorAll(".md-hidden").map((m) => m.getAttribute("title")), [
    "Hidden text direction control U+202E", "Hidden invisible character U+200B",
    "Hidden text direction control U+202E", "Hidden invisible character U+200B",
  ]);
  agent.runs = [agent.runs[0]];
  answer = listing;
  await S.loadInbox();
  requests.length = 0;
  // ---------- what a reply's draft reads (#2826) ----------
  // A reply's draft says what it used, and Context… lists what its request's drafts can read,
  // each source a box, a source it couldn't read saying why under them.
  const sources = [
    { key: "thread", kind: "thread", label: "This thread: 3 messages (none after the question)", on: true, default_on: true },
    { key: "topic:release", kind: "topic", label: "The topic release: 2 entries", on: true, default_on: true, why: "it couldn't be read: the topic's file is missing" },
  ];
  const used = "Used: This thread: 3 messages (none after the question). No new messages since the question.";
  const reading = { ...run, id: "2f3a4b5c", at: 18, at_ms: 18000, dropped: [], proposals: [{ ...reply, context: { line: used, sources } }] };
  agent.runs = [agent.runs[0], reading];
  await S.loadInbox();
  requests.length = 0;
  assert.equal(words(card("2f3a4b5c-1").querySelector(".inbox-proposal-used")), used);
  assert.deepEqual(buttons(card("2f3a4b5c-1")), ["Edit…", "Decline", "Post the reply", "Context…"]);
  assert.ok(!buttons(card("0c1d2e3f-2")).includes("Context…"), "a draft that read nothing around it offers none");
  assert.ok(!buttons(card("0c1d2e3f-4")).includes("Context…"), "nor one made");
  await fire(control("2f3a4b5c-1-context"), "click");
  const contextForm = () => $("#inbox-p-2f3a4b5c-1-context");
  const boxes = () => contextForm().querySelectorAll(".draft-context-list input");
  assert.deepEqual(contextForm().querySelectorAll(".draft-context-list label").map(words), sources.map((s) => s.label));
  assert.deepEqual(boxes().map((b) => b.checked), [true, true]);
  assert.equal(words($("#inbox-p-2f3a4b5c-1-context-hint")), "The topic release: 2 entries: it couldn't be read: the topic's file is missing.");
  assert.equal(document.activeElement, boxes()[0]);
  assert.equal(control("2f3a4b5c-1-context").getAttribute("aria-expanded"), "true");
  assert.deepEqual(contextForm().querySelector(".form-actions").children.map(words), ["Cancel", "Draft again"]);
  // A refusal shows in the form in the agent's words, keeping what was ticked.
  boxes()[0].checked = false;
  await fire(boxes()[0], "change");
  const refusal = "each of off is a key or an ID of 1 to 300 characters";
  answer = (call) => (call.startsWith("POST") ? { status: 400, body: { error: refusal, field: "context" } } : listing(call));
  await fire(contextForm(), "submit");
  assert.equal(words($("#inbox-p-2f3a4b5c-1-context-error")), refusal);
  assert.deepEqual(boxes().map((b) => b.checked), [false, true]);
  assert.equal(document.activeElement, boxes()[0]);
  // Saved with the request, which its handlers draft again with; Draft again says "Saving…".
  const choice = { off: ["thread"], left_out: [], added: [] };
  release = deferred();
  const choosing = fire(contextForm(), "submit");
  await tick();
  assert.equal(words(control("2f3a4b5c-1-context-save")), "Saving…");
  release({ body: { request: { ...asked, context: { off: ["thread"] } }, tallies: {} } });
  await choosing;
  assert.deepEqual(requests.splice(0), [
    `POST /api/inbox/requests/a1b2c3d4/context ${JSON.stringify(choice)}`, `POST /api/inbox/requests/a1b2c3d4/context ${JSON.stringify(choice)}`,
  ]);
  assert.equal(contextForm(), null);
  assert.deepEqual(toasts.splice(0), [{ text: "Saved what its replies read: its handlers draft them again", kind: undefined }]);
  assert.equal(document.activeElement, control("2f3a4b5c-1-context"));
  // Opened again, it is ticked as the request chose; Escape closes it, sending nothing.
  answer = listing;
  await fire(control("2f3a4b5c-1-context"), "click");
  assert.deepEqual(boxes().map((b) => b.checked), [false, true]);
  await fire(boxes()[1], "keydown", { key: "Escape" });
  assert.equal(contextForm(), null);
  assert.equal(document.activeElement, control("2f3a4b5c-1-context"));
  assert.deepEqual(requests, []);
  inbox.requests = [asked, other];
  agent.runs = [agent.runs[0]];
  await S.loadInbox();
  requests.length = 0;
  // ---------- what can't be read ----------
  answer = (call) => (call === "GET /api/inbox/runs" ? { status: 500, body: { error: "parsing inbox/runs.json: expected value" } } : listing(call));
  await S.loadInbox();
  requests.length = 0;
  assert.equal(words($("#inbox-error")), "What your handlers did can't be read: parsing inbox/runs.json: expected value");
  assert.ok(card("0c1d2e3f-1"), "the runs last read stay");
  assert.deepEqual(toasts, []);

  console.log("ok: under each request, the Inbox panel shows its handlers' follows with Extend… and Stop, and their runs, each proposal with what became of it: a practice draft to grade, a change to edit, sign off by its SHA-256 or decline, and Undo where its host allows; a reply's draft says what it used, and Context… saves what its request's drafts read");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
