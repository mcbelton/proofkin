// Cases for a linked repository's development lessons in the web UI (ui/repo-skill.js, #1550),
// run by tests/ui.rs. The GitHub card (ui/app/55-github.js) offers Lessons on each linked
// repository, which opens them: the switch that turns them on or off, who merges its lessons
// pull requests (#2462), whether the boss repairs them by itself (#2889), and the lessons waiting,
// in the open lessons pull request and rejected, each with its evidence, as GET and PUT
// /api/repos/{name}/lessons answer. The card and the dialog load from ui/index.html on the small
// fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an API
// that records each request and answers as the agent would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { app, loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="card" aria-labelledby="github-h"');
mount(index, "dialog", 'id="repo-lessons-dialog"');

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}${options.body ? ` ${options.body}` : ""}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`);
  if (status >= 400) throw new Error(answered.error);
  return JSON.parse(JSON.stringify(answered));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}, statement("let github =")), {
  document, Node, HTMLElement: Element, console, api,
  CSS: { escape: (s) => s },
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => `at ${ms}`,
});
vm.runInContext(read("repo-skill.js"), sandbox, { filename: "repo-skill.js" });
vm.runInContext('onDialogReady("#repo-lessons-dialog", initRepoLessons); guardDialog($("#repo-lessons-dialog"));', sandbox);
const S = vm.runInContext("({ loadGithub, openRepoLessons })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const dialog = $("#repo-lessons-dialog");
const toggle = $("#repo-lessons-on");
const list = $("#repo-lessons-list");
const state = () => words($("#repo-lessons-on-state"));
const groups = () => list.querySelectorAll("section.repo-lessons-group");
const headings = () => groups().map((group) => words(group.querySelector("h3")));
/** What a group says of its lessons, under its heading. */
const note = (group) => words(group.querySelector("p"));
const lessonsOf = (group) => group.querySelectorAll("li.repo-lesson");
/** A listed lesson's lines: its text, its evidence and, rejected, where and why. */
const lines = (li) => li.querySelectorAll("p").map(words);
const button = () => $('#github [data-repo-lessons="app"]');
const deferred = () => {
  let release;
  const answered = new Promise((resolve) => { release = resolve; });
  answer = () => answered;
  return (value) => release(value);
};

const r = {
  name: "app", slug: "acme/app", host: "github.com", branch: "main", branches: [],
  skill: null, skill_draft: null, no_ci: false,
};
const github = {
  account: { user: "ada", host: "github.com" }, accounts: [], repos: [r], serving: true,
  copilot_review: false, flow: null,
};
const commit = "c1".repeat(20);
const fix = "0a".repeat(20);
const marked = "Run `cargo fmt --check` before pushing: **CI** fails <img src=x onerror=alert(1)> otherwise.";
const waiting = [
  {
    id: "a1", state: "waiting", text: marked, run: "run-1", at_unix: 3000,
    evidence: [{ pull_request: 12, round: "ci-1", commit }, { pull_request: 14, round: "review-2", commit: fix }],
  },
  {
    id: "a2", state: "waiting", text: "Name each test for what it proves.", run: "run-2", at_unix: 1000,
    evidence: [{ pull_request: 15, round: "check-1" }],
  },
];
const pull = {
  number: 40, url: "https://github.com/acme/app/pull/40", branch: "proofkin/lessons-2000",
  file: ".proofkin/skills/app-dev.md", at_unix: 2000,
};
const proposed = [{
  id: "b1", state: "in_pull_request", text: "Keep line endings LF.", run: "run-3", at_unix: 500,
  evidence: [{ pull_request: 16, round: "ci-2", commit }], pull_request: pull.url,
}];
const rejected = [
  {
    id: "c1", state: "rejected", text: "Always rebase.", run: "run-4", at_unix: 400,
    evidence: [{ pull_request: 8, round: "review-1", commit: fix }],
    pull_request: "https://github.com/acme/app/pull/9", why: "its line was removed in review",
  },
  {
    id: "c2", state: "rejected", text: "Never squash.", run: "run-5", at_unix: 300,
    evidence: [{ pull_request: 7, round: "ci-1", commit }],
    pull_request: "javascript:alert(1)//github.com/acme/app/pull/7", why: "its pull request closed without merging",
  },
];
const all = [...waiting, ...proposed, ...rejected];
const listing = (more = {}) => ({
  name: "app", repository: "acme/app", on: true, merge: "ask", repairs: "automatic", skills: true, pull_request: null, lessons: [], ...more,
});

(async () => {
  // The switch is named by its setting, and reads out its state, why and what each choice does.
  assert.equal(toggle.localName, "button");
  assert.equal(toggle.getAttribute("role"), "switch");
  assert.equal(words(toggle), "Development lessons");
  const described = toggle.getAttribute("aria-describedby").split(" ");
  assert.deepEqual(described, ["repo-lessons-on-state", "repo-lessons-on-why", "repo-lessons-on-hint"]);
  for (const id of described) assert.ok(dialog.contains(document.getElementById(id)), `#${id} is in the dialog`);
  assert.match($("#repo-lessons-on-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.equal(
    words($("#repo-lessons-on-hint")),
    "On: once one of its pull requests merges, your model reads what had to be fixed in it (its CI-fix and review rounds, and checks fixed between attempts, redacted) and keeps the lessons here. The repository gets them only by a pull request you merge. Off: its merged pull requests aren't gathered or sent to a model, and nothing is proposed. The lessons kept stay.",
  );
  assert.equal($("#repo-lessons-error").getAttribute("role"), "alert");
  // The lessons scroll in a box of their own, which the keyboard reaches.
  assert.equal(list.getAttribute("role"), "region");
  assert.equal(list.getAttribute("tabindex"), "0");
  // The page sets the dialog up with the others.
  assert.ok(app.includes('onDialogReady("#repo-lessons-dialog", initRepoLessons);'), "app.js sets up the lessons dialog");

  // The GitHub card offers Lessons on each linked repository.
  answer = () => ({ body: github });
  await S.loadGithub();
  assert.deepEqual(requests.splice(0), ["GET /api/github"]);
  assert.equal(words(button()), "Lessons");
  assert.equal(button().getAttribute("aria-label"), "Lessons of acme/app");
  assert.ok(button().closest(".repo-actions"), "with the repository's other actions");

  // It opens them: while they load, the switch can't change, and says so.
  let release = deferred();
  const opened = fire(button(), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ["GET /api/repos/app/lessons"]);
  assert.ok(dialog.open);
  assert.equal(words($("#repo-lessons-h")), "Development lessons of acme/app");
  assert.equal(toggle.disabled, true);
  assert.equal(state(), "Loading…");
  assert.equal(words(list), "Loading the lessons…");
  release({ body: listing({ pull_request: pull, lessons: all }) });
  await opened;

  // Loaded: on, and the lessons by state, each group named with how many it has.
  assert.equal(toggle.disabled, false);
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(state(), "On");
  assert.equal(words($("#repo-lessons-on-why")), "");
  assert.equal(document.activeElement, toggle);
  assert.deepEqual(headings(), ["Waiting (2)", "In the open pull request (1)", "Rejected (2)"]);
  for (const group of groups()) {
    assert.equal(group.getAttribute("aria-labelledby"), group.querySelector("h3").getAttribute("id"));
  }
  const [waitingGroup, pullGroup, rejectedGroup] = groups();

  // Waiting, each with its evidence: its pull request, round and commit (its first 10
  // characters, the whole commit in the tooltip). A lesson's text is plain text, neither markup
  // nor Markdown.
  assert.equal(note(waitingGroup), "They wait until pull request #40 merges or closes: one lessons pull request is open at a time.");
  const [first, second] = lessonsOf(waitingGroup);
  assert.equal(first.querySelector(".repo-lesson-text").textContent, marked);
  for (const tag of ["img", "b", "strong", "code", "em", "script"]) {
    assert.deepEqual(dialog.querySelectorAll(tag), [], `no <${tag}>`);
  }
  assert.deepEqual(lines(first), [
    marked.replace(/\s+/g, " "),
    "Evidence: #12 CI-fix round 1, commit c1c1c1c1c1; #14 review round 2, commit 0a0a0a0a0a. Kept at 3000000.",
  ]);
  assert.deepEqual(first.querySelectorAll("span.mono").map((span) => span.getAttribute("title")), [commit, fix]);
  assert.deepEqual(lines(second), [
    "Name each test for what it proves.",
    "Evidence: #15 check 1 fixed between attempts. Kept at 1000000.",
  ]);

  // In the open pull request, with a link to it that opens a new tab and says so.
  const link = pullGroup.querySelector("a");
  assert.equal(link.getAttribute("href"), pull.url);
  assert.equal(link.getAttribute("target"), "_blank");
  assert.equal(link.getAttribute("rel"), "noopener");
  assert.equal(link.getAttribute("aria-label"), "Pull request #40 of acme/app on GitHub (opens a new tab)");
  assert.equal(
    note(pullGroup),
    "Pull request #40 adds them to .proofkin/skills/app-dev.md, opened at 2000000. Review it on GitHub: edit a line to keep its lesson in your words, or remove it to reject the lesson. Closing it without merging rejects them all.",
  );
  assert.deepEqual(lessonsOf(pullGroup).map(lines), [
    ["Keep line endings LF.", "Evidence: #16 CI-fix round 2, commit c1c1c1c1c1. Kept at 500000."],
  ]);

  // Rejected, never proposed again: where and why, the pull request linked only when it is a
  // web address.
  assert.equal(note(rejectedGroup), "They are never proposed again.");
  assert.deepEqual(lessonsOf(rejectedGroup).map(lines), [
    ["Always rebase.", "Evidence: #8 review round 1, commit 0a0a0a0a0a. Kept at 400000.", "Rejected in #9: its line was removed in review."],
    ["Never squash.", "Evidence: #7 CI-fix round 1, commit c1c1c1c1c1. Kept at 300000.", "Rejected: its pull request closed without merging."],
  ]);
  const nine = lessonsOf(rejectedGroup)[0].querySelector("a");
  assert.equal(nine.getAttribute("href"), "https://github.com/acme/app/pull/9");
  assert.equal(nine.getAttribute("aria-label"), "Pull request #9 of acme/app on GitHub (opens a new tab)");
  assert.deepEqual(dialog.querySelectorAll("a").map((a) => a.getAttribute("href")), [pull.url, "https://github.com/acme/app/pull/9"]);

  // Off: the switch sends it and says so meanwhile, disabled; then it shows off, and nothing
  // waiting is proposed. Focus that left the switch while it was disabled goes back to it.
  release = deferred();
  let switched = fire(toggle, "click");
  await tick();
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"on":false}']);
  assert.equal(state(), "Saving…");
  assert.equal(toggle.disabled, true);
  document.activeElement = body;
  release({ body: listing({ on: false, pull_request: pull, lessons: all }) });
  await switched;
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  assert.equal(state(), "Off");
  assert.equal(toggle.disabled, false);
  assert.equal(document.activeElement, toggle);
  assert.equal(note(groups()[0]), "Nothing is proposed while development lessons are off.");

  // A refusal shows under the switch in the server's words; the switch stays as it was.
  answer = () => ({ status: 500, body: { error: "reading repo-lessons/app.json: permission denied" } });
  await fire(toggle, "click");
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"on":true}']);
  assert.equal(words($("#repo-lessons-error")), "reading repo-lessons/app.json: permission denied");
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  assert.equal(state(), "Off");
  assert.equal(toggle.disabled, false);
  assert.deepEqual(toasts, []);

  // On again, with no lessons pull request open: those waiting go in one once 5 wait, or once
  // one has waited a week.
  answer = () => ({ body: listing({ lessons: waiting }) });
  await fire(toggle, "click");
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"on":true}']);
  assert.equal(words($("#repo-lessons-error")), "");
  assert.equal(state(), "On");
  assert.deepEqual(headings(), ["Waiting (2)"]);
  assert.equal(
    note(groups()[0]),
    "The boss proposes them in one pull request once 5 wait, or once one has waited a week: the oldest was kept at 1000000.",
  );

  // Who merges its lessons pull requests (#2462): labeled above, its hint below, as saved.
  const merge = $("#repo-lessons-merge");
  const mergeState = () => words($("#repo-lessons-merge-state"));
  assert.equal(merge.localName, "select");
  assert.equal(words(dialog.querySelector('label[for="repo-lessons-merge"]')), "Who merges its lessons pull requests");
  assert.deepEqual(merge.querySelectorAll("option").map((o) => [o.value, words(o)]), [
    ["ask", "The boss, once I approve"],
    ["auto", "The boss, after an hour ready"],
    ["off", "I do, on GitHub"],
  ]);
  for (const id of merge.getAttribute("aria-describedby").split(" ")) {
    assert.ok(dialog.contains(document.getElementById(id)), `#${id} is in the dialog`);
  }
  assert.match($("#repo-lessons-merge-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.equal($("#repo-lessons-merge-error").getAttribute("role"), "alert");
  assert.equal(merge.disabled, false);
  assert.equal(merge.value, "ask");
  // Auto: it sends it and says so meanwhile, disabled; then it shows what is saved.
  release = deferred();
  merge.value = "auto";
  const changed = fire(merge, "change");
  await tick();
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"merge":"auto"}']);
  assert.equal(mergeState(), "Saving…");
  assert.equal(merge.disabled, true);
  release({ body: listing({ merge: "auto", lessons: waiting }) });
  await changed;
  assert.equal(merge.value, "auto");
  assert.equal(mergeState(), "");
  assert.equal(merge.disabled, false);
  // A refusal shows under it in the server's words, and it goes back to what is saved.
  answer = () => ({ status: 400, body: { error: "unknown variant `never`" } });
  merge.value = "off";
  await fire(merge, "change");
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"merge":"off"}']);
  assert.equal(words($("#repo-lessons-merge-error")), "unknown variant `never`");
  assert.equal(merge.value, "auto");
  assert.equal(state(), "On", "the switch stays as it was");
  // The open pull request says why it waits to merge.
  answer = () => ({ body: listing({ merge: "ask", pull_request: { ...pull, asking: true, waiting: "waiting for your approval" }, lessons: proposed }) });
  merge.value = "ask";
  await fire(merge, "change");
  requests.length = 0;
  assert.equal(words($("#repo-lessons-merge-error")), "");
  assert.match(note(groups()[0]), /Closing it without merging rejects them all\. Its merge: waiting for your approval\.$/);

  // Whether the boss repairs its lessons pull requests by itself (#2889): Automatic (the
  // default), Ask me or Off, labeled above, its hint below, as saved.
  const repairs = $("#repo-lessons-repairs");
  const repairsState = () => words($("#repo-lessons-repairs-state"));
  const asked = listing({ pull_request: { ...pull, asking: true, waiting: "waiting for your approval" }, lessons: proposed });
  assert.equal(repairs.localName, "select");
  assert.equal(words(dialog.querySelector('label[for="repo-lessons-repairs"]')), "Repairs of its lessons pull requests");
  assert.deepEqual(repairs.querySelectorAll("option").map((o) => [o.value, words(o)]), [
    ["automatic", "Automatic"],
    ["ask", "Ask me"],
    ["off", "Off"],
  ]);
  for (const id of repairs.getAttribute("aria-describedby").split(" ")) {
    assert.ok(dialog.contains(document.getElementById(id)), `#${id} is in the dialog`);
  }
  assert.match($("#repo-lessons-repairs-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.match(words($("#repo-lessons-repairs-hint")), /Ask me: nothing runs until you choose Address now on its row, on Settings › Merging, and pick the worker\./);
  assert.equal($("#repo-lessons-repairs-error").getAttribute("role"), "alert");
  assert.equal(repairs.disabled, false);
  assert.equal(repairs.value, "automatic");
  // Ask me: it sends it and says so meanwhile, disabled; then it shows what is saved.
  release = deferred();
  repairs.value = "ask";
  const repairing = fire(repairs, "change");
  await tick();
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"repairs":"ask"}']);
  assert.equal(repairsState(), "Saving…");
  assert.equal(repairs.disabled, true);
  assert.equal(merge.disabled, false, "who merges it doesn't wait for it");
  release({ body: { ...asked, repairs: "ask" } });
  await repairing;
  assert.equal(repairs.value, "ask");
  assert.equal(repairsState(), "");
  assert.equal(repairs.disabled, false);
  // A refusal shows under it in the server's words, and it goes back to what is saved.
  answer = () => ({ status: 400, body: { error: "unknown variant `never`, expected one of `automatic`, `ask`, `off`" } });
  repairs.value = "off";
  await fire(repairs, "change");
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"repairs":"off"}']);
  assert.equal(words($("#repo-lessons-repairs-error")), "unknown variant `never`, expected one of `automatic`, `ask`, `off`");
  assert.equal(repairs.value, "ask");
  assert.equal(merge.value, "ask", "who merges it stays as it was");
  assert.equal(words($("#repo-lessons-merge-error")), "");
  // Off saves, and the refusal goes.
  answer = () => ({ body: { ...asked, repairs: "off" } });
  repairs.value = "off";
  await fire(repairs, "change");
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"repairs":"off"}']);
  assert.equal(words($("#repo-lessons-repairs-error")), "");
  assert.equal(repairs.value, "off");

  // Who merges it and its repairs save at once, and their answers come back out of order: once
  // both ended, it shows what is saved then, not the older answer that came last.
  const pending = [];
  answer = () => new Promise((resolve) => pending.push(resolve));
  merge.value = "auto";
  const savingMerge = fire(merge, "change");
  repairs.value = "automatic";
  const savingRepairs = fire(repairs, "change");
  await tick();
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/app/lessons {"merge":"auto"}', 'PUT /api/repos/app/lessons {"repairs":"automatic"}']);
  const [mergeSaved, repairsSaved] = pending.splice(0);
  repairsSaved({ body: { ...asked, merge: "auto", repairs: "automatic" } });
  await tick();
  assert.deepEqual(requests.splice(0), [], "the merge setting still saves");
  mergeSaved({ body: { ...asked, merge: "auto", repairs: "off" } });
  await tick();
  assert.deepEqual(requests.splice(0), ["GET /api/repos/app/lessons"]);
  pending.shift()({ body: { ...asked, merge: "auto", repairs: "automatic" } });
  await Promise.all([savingMerge, savingRepairs]);
  assert.equal(merge.value, "auto");
  assert.equal(repairs.value, "automatic");
  assert.equal(repairsState(), "");
  assert.equal(mergeState(), "");

  // Escape closes it, back to the button that opened it: drawn again meanwhile, found by its
  // repository.
  answer = () => ({ body: github });
  const old = button();
  await S.loadGithub();
  requests.length = 0;
  assert.notEqual(button(), old);
  await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, button());

  // With 5 waiting, they go at the boss's next check.
  const five = [0, 1, 2, 3, 4].map((i) => ({ ...waiting[1], id: `w${i}`, text: `Lesson ${i}.` }));
  answer = () => ({ body: listing({ lessons: five }) });
  await fire(button(), "click");
  assert.deepEqual(requests.splice(0), ["GET /api/repos/app/lessons"]);
  assert.deepEqual(headings(), ["Waiting (5)"]);
  assert.equal(note(groups()[0]), "Enough wait: the boss proposes them in one pull request at its next check.");
  dialog.close();

  // While its open pull request needs a repair (#2854), the dialog names each connected peer
  // that shares a folder linked to it, with whether it may or the first condition it misses, in
  // the agent's words; peers sharing no linked folder are left out. With none, it says so.
  const needing = { ...pull, repair_needed: true, waiting: "an open review thread needs to be resolved" };
  const workers = [
    { name: "laptop", misses: null, said: "may repair it, sharing app" },
    { name: "belton-devbox", misses: "not_yours", said: "shares app but isn't yours: mark it yours in Settings › Peers and allowlist" },
    { name: "old", misses: "older", said: "runs a release older than 0.56.22" },
    { name: "desktop", misses: "no_folder", said: "shares no folder linked to it" },
  ];
  answer = () => ({ body: listing({ pull_request: needing, lessons: proposed, workers }) });
  await fire(button(), "click");
  requests.length = 0;
  const peersOf = () => groups()[0].querySelector("[data-repo-lessons-workers]");
  assert.deepEqual(peersOf().querySelectorAll("li").map(words), [
    "laptop may repair it, sharing app",
    "belton-devbox shares app but isn't yours: mark it yours in Settings › Peers and allowlist",
    "old runs a release older than 0.56.22",
  ]);
  assert.equal(peersOf().querySelector("ul").getAttribute("aria-labelledby"), "repo-lessons-workers-h");
  dialog.close();
  answer = () => ({ body: listing({ pull_request: needing, lessons: proposed, workers: [workers[3]] }) });
  await fire(button(), "click");
  requests.length = 0;
  assert.match(words(peersOf()), /^No connected peer shares a folder linked to it/);
  dialog.close();
  // Needing no repair, it names none.
  answer = () => ({ body: listing({ pull_request: pull, lessons: proposed, workers }) });
  await fire(button(), "click");
  requests.length = 0;
  assert.equal(peersOf(), null);
  dialog.close();

  // With nothing to list, it says what fills it, as the repository is: on, off, or keeping no
  // skills, which it says why under the switch.
  for (const [shown, empty, why] of [
    [listing(), "No lessons yet. Once one of this repository's pull requests merges after a CI-fix or review round, or a check fixed between attempts, your model keeps what it teaches here, with its evidence.", ""],
    [listing({ on: false }), "No lessons. Turn development lessons on for your model to learn from this repository's merged pull requests.", ""],
    [listing({ skills: false }), "No lessons yet.", "This repository keeps no skills in .proofkin/skills/ yet, so nothing is gathered: lessons go into its development skill. Propose one first, from Learn this repository."],
  ]) {
    answer = () => ({ body: shown });
    await fire(button(), "click");
    assert.deepEqual(requests.splice(0), ["GET /api/repos/app/lessons"]);
    assert.deepEqual(groups(), []);
    assert.equal(words(list), empty);
    assert.equal(words($("#repo-lessons-on-why")), why);
    // Close closes it, back to the button.
    await fire($("#repo-lessons-close"), "click");
    assert.equal(dialog.open, false);
    assert.equal(document.activeElement, button());
  }
  answer = () => ({ body: listing({ skills: false, lessons: waiting }) });
  await fire(button(), "click");
  requests.length = 0;
  assert.equal(note(groups()[0]), "Nothing is proposed while the repository keeps no development skill.");
  dialog.close();

  // A load that fails says why in the server's words, and the switch can't change.
  answer = () => ({ status: 404, body: { error: "no linked repository 'app'" } });
  await fire(button(), "click");
  assert.deepEqual(requests.splice(0), ["GET /api/repos/app/lessons"]);
  assert.equal(words($("#repo-lessons-error")), "no linked repository 'app'");
  assert.equal(toggle.disabled, true);
  assert.equal(state(), "");
  assert.equal(words(list), "");
  await fire(toggle, "click");
  assert.deepEqual(requests, [], "nothing is switched");
  dialog.close();

  // An answer for a repository the dialog no longer shows is dropped.
  const web = { ...r, name: "web", slug: "acme/web" };
  const late = deferred();
  const stale = S.openRepoLessons(r, button());
  await tick();
  dialog.close();
  answer = () => ({ body: listing({ name: "web", repository: "acme/web", on: false }) });
  await S.openRepoLessons(web, button());
  late({ body: listing({ lessons: waiting }) });
  await stale;
  requests.length = 0;
  assert.equal(words($("#repo-lessons-h")), "Development lessons of acme/web");
  assert.equal(state(), "Off");
  assert.deepEqual(groups(), []);

  // A refusal that comes once the dialog is closed shows as a toast: nothing else would say it.
  const refused = deferred();
  switched = fire(toggle, "click");
  await tick();
  assert.deepEqual(requests.splice(0), ['PUT /api/repos/web/lessons {"on":true}']);
  dialog.close();
  refused({ status: 403, body: { error: "the web UI's session ended" } });
  await switched;
  assert.deepEqual(toasts.splice(0), [{ text: "the web UI's session ended", kind: "error" }]);

  console.log("ok: a linked repository's Lessons show its development lessons by state, each with its evidence as plain text and the open lessons pull request linked, and the switch turns them on or off, and the merge setting sets who merges their pull requests, and the repair setting whether the boss repairs them by itself, each saying so meanwhile and showing a refusal in the server's words");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
