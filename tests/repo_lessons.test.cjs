// Cases for a linked repository's development lessons in the web UI (ui/repo-skill.js, #1550),
// run by tests/ui.rs. The GitHub card (ui/app/55-github.js) offers Lessons on each linked
// repository, which opens them: the switch that turns them on or off, who merges its lessons
// pull requests (#2462), whether the boss repairs them by itself (#2889), and the lessons waiting,
// in the open lessons pull request and rejected, each with its evidence, as GET and PUT
// /api/repos/{name}/lessons answer. The Merging card's row of an open lessons pull request and
// its worker picker (ui/app/35-plan-settings.js) name the light action first, and an approved
// one says only that (#3995); a compaction's row says why the boss doesn't follow it, and offers
// Follow it when its branch is this boss's (#4460). The cards and the dialogs load from
// ui/index.html on the small fake page of tests/fake-page.cjs, with app.js's own functions
// (tests/app-loader.cjs) and an API that records each request and answers as the agent would.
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
const lessonsState = ["let lessonsPulls;", "let lessonsPullsLoad", "let lessonsPullsError", "const lessonsActing",
  "const lessonsCheckErrors", "let lessonsRepairLimits", "const lessonsRepair ="].map(statement);
const sandbox = Object.assign(loadApp({}, statement("let github ="), ...lessonsState), {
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

/** #3995: what an open lessons pull request's row and worker picker say while its repair waits
 * for its owner, and the row right after they approve its merge. */
async function repairChoiceCases() {
  mount(index, "section", 'class="card setting" aria-labelledby="setting-merge-h" data-setting="merge"');
  mount(index, "dialog", 'id="lessons-repair-dialog"');
  const pulls = $("#lessons-pulls");
  const row = () => pulls.querySelector('[data-lessons-row="app"]');
  const wait = () => words(row().querySelector(".lessons-wait"));
  const address = () => row().querySelector("[data-repair-lessons]");
  const picker = $("#lessons-repair-dialog");
  const why = () => words($("#lessons-repair-why"));
  const peer = (name, more) => ({ name, id: name, folder: "app", eligible: false, confirm: false, misses: [], said: "isn't yours", ...more });
  const old = "0d".repeat(20);
  const head = "4e".repeat(20);
  const repair = { state: "waiting", worker: "bo", round: 1, tries: 0, at_unix: 100, head: old, retry_unix: 0 };
  const open = { ...pull, asking: false, repair_needed: true, waits_for_worker: true, repair };
  let current;
  const show = async (more, workers) => {
    current = { name: "app", repository: "acme/app", merge: "ask", repairs: "automatic", workers, pull_request: { ...open, ...more } };
    answer = () => ({ body: { pulls: [current], repair: { rounds: 5, tries: 3 } } });
    await sandbox.loadLessonsPulls();
    requests.length = 0;
  };
  /** That `said` names Address now… first and the trust change second, and not that none can. */
  const lightFirst = (said) => {
    const light = said.indexOf("Address now… runs one round on a worker you pick, such as bo");
    const trust = said.indexOf("mark a peer yours");
    assert.ok(light > 0 && trust > light, said);
    assert.match(said, /after you confirm/);
    assert.match(said, /also grants it Microsoft 365 as you/);
    assert.doesNotMatch(said, /no worker can repair it/);
  };
  const confirmable = [peer("cy", { said: "is offline" }), peer("bo", { confirm: true })];

  // The boss's words, then the same from words it saved before `bo` could be confirmed.
  const grants = "that also grants it Microsoft 365 as you, knowledge topics and MCP servers";
  for (const waiting of [
    `3 review threads open: none of your own workers can repair it by itself. Address now… runs one round on a worker you pick, such as bo, after you confirm; or mark a peer yours so repairs start by themselves (${grants})`,
    "3 review threads open; no worker can repair it: bo isn't yours",
  ]) {
    await show({ waiting }, confirmable);
    lightFirst(wait());
    assert.match(wait(), /^3 review threads open/);
    assert.doesNotMatch(words(row()), /next round/, "no round starts by itself while it waits for its owner");
    await fire(address(), "click");
    lightFirst(why());
    assert.equal(why(), `It waits: ${wait()}`);
    picker.close();
  }

  // The boss's warning of the skill's size stays after the words that replace its older ones.
  const size = ". Warning: the development skill exceeds 90% of its 65536 byte limit (60000 bytes now, counting CRLF as LF)";
  await show({ waiting: `checks failed; no worker can repair it: bo isn't yours${size}` }, confirmable);
  lightFirst(wait());
  assert.ok(wait().includes(`${grants})${size}`), wait());

  // With repairs set to ask or off, no repair starts by itself, so none is promised, whatever the
  // boss's saved words said under the setting it last looked with.
  const choice = (then) => `checks failed: none of your own workers can repair it by itself. Address now… runs one round on a worker you pick, such as bo, after you confirm; or mark a peer yours so ${then} (${grants})`;
  const itself = "repairs start by themselves";
  const asked = "Address now… needs no confirmation";
  for (const [repairs, then] of [["ask", asked], ["off", asked], ["automatic", itself]]) {
    for (const waiting of [choice(itself), choice(asked), "checks failed; no worker can repair it: bo isn't yours"]) {
      await show({ waiting }, confirmable);
      current.repairs = repairs;
      await sandbox.loadLessonsPulls();
      requests.length = 0;
      lightFirst(wait());
      assert.ok(wait().includes(`mark a peer yours so ${then} (${grants})`), `${repairs}: ${wait()}`);
      assert.ok(!wait().includes(then === itself ? asked : itself), `${repairs}: ${wait()}`);
    }
  }

  // With a worker of its owner's able to, the old words give way too, with no trust change.
  await show({ waiting: "checks failed; no worker can repair it: bo is offline", waits_for_worker: false }, [peer("bo", { eligible: true })]);
  assert.equal(wait(), "checks failed. Address now… runs one round on a worker you pick, such as bo");

  // None can run even a round its owner confirms: the row and the picker say so, and why.
  const none = "checks failed; no worker can repair it: cy is offline";
  await show({ waiting: none, waits_for_worker: false }, [confirmable[0]]);
  assert.equal(wait(), none);
  await fire(address(), "click");
  assert.equal(why(), `It waits: ${none}`);
  picker.close();

  // Approve merge…: the row then says only that it is approved, at the commit approved.
  const done = { waits_for_worker: false, repair_needed: false, repair: { ...repair, state: "ended" } };
  await show({ ...done, asking: true, asked: head, waiting: "ready: waiting for your approval" }, []);
  assert.match(words(row()), new RegExp(`waits for your approval at commit ${head.slice(0, 12)}`));
  sandbox.confirmDialog = async () => true;
  answer = (request) => {
    if (request.startsWith("POST")) {
      const { asked, ...rest } = current.pull_request;
      current.pull_request = { ...rest, asking: false, approved: asked, waiting: "approved: the boss checks it again before merging" };
      return { body: {} };
    }
    return { body: { pulls: [current], repair: { rounds: 5, tries: 3 } } };
  };
  await fire(row().querySelector("[data-approve-lessons]"), "click");
  assert.deepEqual(requests.splice(0), [`POST /api/repos/app/lessons/approve {"head":"${head}"}`, "GET /api/lessons/pulls"]);
  toasts.length = 0;
  assert.deepEqual([...row().querySelectorAll("p")].map(words),
    ["#40 · acme/app", `Approved at commit ${head.slice(0, 12)}: the boss checks it again before merging`],
    "no other approval, and no head from before it");

  // Once the head moved, the approval no longer covers it, and the row asks again.
  await show({ ...done, asking: true, asked: old, waiting: "ready: waiting for your approval" }, []);
  assert.doesNotMatch(words(row()), /Approved at/);
  assert.match(words(row()), /Approve merge…/);
}

/** #4460: the row of a compaction the boss only watches says why, and offers Follow it only when
 * its branch is this boss's; then it says the boss follows it, or why it can't. */
async function followCases() {
  const row = () => $("#lessons-pulls").querySelector('[data-lessons-row="app"]');
  const follow = () => row().querySelector("[data-follow-lessons]");
  const refusal = () => row().querySelector('[role="alert"]');
  const queue = "New lessons wait until it is merged, closed or declined, for at most 24 hours from its creation";
  const moved = `The branch is this boss's, but its head isn't the commit the boss pushed: review it on GitHub, or decline it here. ${queue}`;
  const foreign = `Another boss's compaction: its branch isn't the one this boss last pushed: review it on GitHub, or decline it here. ${queue}`;
  const own = { ...pull, compaction: true, asking: false, can_decline: true, can_follow: true, own_branch: true, unfollowed: "head_moved", waiting: moved };
  const other = { ...own, can_follow: undefined, own_branch: undefined, unfollowed: "other_boss", waiting: foreign };
  const followed = { ...pull, compaction: true, asking: false, own_branch: true, waiting: "Compaction: waiting for GitHub checks to finish" };
  let pulls;
  const list = (pull_request) => {
    pulls = pull_request ? [{ name: "app", repository: "acme/app", merge: "ask", repairs: "automatic", workers: [], pull_request }] : [];
  };
  let post = () => assert.fail("nothing was asked of the agent");
  answer = (request) => request.startsWith("POST") ? post() : { body: { pulls, repair: { rounds: 5, tries: 3 } } };
  const asked = [`POST /api/repos/app/lessons/follow {"url":"${pull.url}"}`, "GET /api/lessons/pulls"];
  /** The row still links the pull request on GitHub and offers Decline…. */
  const reviewed = () => {
    assert.equal(row().querySelector("a").getAttribute("href"), pull.url);
    assert.ok(row().querySelector("[data-decline-lessons]"));
  };
  toasts.length = 0;

  // Another boss's: the reason, with no Follow it.
  list(other);
  await sandbox.loadLessonsPulls();
  assert.equal(words(row().querySelector(".lessons-wait")), foreign);
  assert.equal(follow(), null);
  assert.doesNotMatch(words(row()), /Follow it/);
  reviewed();

  // This boss's: the reason, with Follow it, a button named by what it follows.
  list(own);
  await sandbox.loadLessonsPulls();
  assert.equal(words(row().querySelector(".lessons-wait")), moved);
  assert.equal(follow().localName, "button");
  assert.equal(words(follow()), "Follow it");
  assert.equal(follow().getAttribute("aria-label"), "Follow it: lessons compaction #40 of acme/app");
  assert.match(words(row()), /merges it only once you approve/);
  reviewed();
  requests.length = 0;

  // Refused: the row says why, in the agent's words, and Follow it keeps the focus.
  const why = "The branch is this boss's, but it shares no history with the linked branch: review it on GitHub, or decline it here";
  let release;
  post = () => new Promise((resolve) => { release = resolve; });
  follow().focus();
  const refused = fire(follow(), "click");
  await tick();
  assert.equal(words(follow()), "Following…");
  assert.equal(follow().getAttribute("aria-label"), "Following…: lessons compaction #40 of acme/app");
  assert.equal(follow().getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement, follow());
  await fire(follow(), "click");
  release({ status: 409, body: { error: why } });
  await refused;
  assert.deepEqual(requests.splice(0), asked, "a second press asks nothing");
  assert.equal(words(refusal()), why);
  assert.equal(document.activeElement, follow());
  assert.deepEqual(toasts, []);
  reviewed();

  // Followed: the row says so and takes the focus, and the refusal is gone.
  const notice = `The boss follows lessons compaction ${pull.url} again from c1c1c1c1c1c1, for its owner to approve`;
  post = () => { list(followed); return { body: { notice } }; };
  await fire(follow(), "click");
  assert.deepEqual(requests.splice(0), asked);
  assert.deepEqual(toasts.splice(0).map((t) => t.text), [notice]);
  assert.deepEqual([...row().querySelectorAll("p")].map(words),
    ["#40 · acme/app", "Merged by the boss, once you approve", "Compaction: waiting for GitHub checks to finish"]);
  assert.equal(follow(), null);
  assert.equal(row().querySelector("[data-decline-lessons]"), null);
  assert.equal(document.activeElement, row());

  // #4732: one it took over from its own peer names the peer, as text, and whose word that is.
  const peer = `<img src=x onerror=alert(1)> **laptop** [here](https://evil.example)`;
  list({ ...followed, own_branch: undefined, opened_by: peer });
  await sandbox.loadLessonsPulls();
  assert.deepEqual([...row().querySelectorAll("p")].map(words), ["#40 · acme/app",
    `Opened by your own peer ${peer}, on that peer's word`,
    "Merged by the boss, once you approve", "Compaction: waiting for GitHub checks to finish"]);
  assert.equal(row().querySelector("img"), null);
  assert.equal(row().querySelectorAll("a").length, 1, "only the pull request's own link");
  assert.equal(follow(), null);

  // #4732: one left to a boss its owner no longer marks as their own offers Follow it, no Decline.
  const left = "Compaction: left to desk, which you no longer mark as your own";
  list({ ...followed, can_follow: true, waiting: left });
  await sandbox.loadLessonsPulls();
  assert.equal(words(row().querySelector(".lessons-wait")), left);
  assert.match(words(row()), /Follow it has the boss check/);
  assert.doesNotMatch(words(row()), /Decline/);
  post = () => ({ status: 409, body: { error: why } });
  await fire(follow(), "click");
  assert.equal(words(refusal()), why);

  // The boss follows it by itself after a refusal: the row no longer says why it couldn't.
  list(own);
  await sandbox.loadLessonsPulls();
  post = () => ({ status: 409, body: { error: why } });
  await fire(follow(), "click");
  assert.equal(words(refusal()), why);
  list(followed);
  await sandbox.loadLessonsPulls();
  assert.equal(refusal(), null);

  // Refused as it was retargeted, which drops the row: the list says why.
  list(own);
  await sandbox.loadLessonsPulls();
  const gone = "Lessons compaction #40 no longer merges into main: left on GitHub";
  post = () => { list(null); return { status: 409, body: { error: gone } }; };
  await fire(follow(), "click");
  assert.equal(row(), null);
  assert.equal(words($("#lessons-pulls-error")), gone);
  requests.length = 0;
}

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
  const needing = { ...pull, repair_needed: true, waiting: "1 review thread open; no worker can repair it: old runs a release older than 0.56.22" };
  const workers = [
    { name: "laptop", eligible: true, misses: null, said: "may repair it, sharing app" },
    { name: "belton-devbox", confirm: true, misses: "not_yours", said: "shares app but isn't yours: mark it yours in Settings › Peers and allowlist" },
    { name: "old", misses: "older", said: "runs a release older than 0.56.22" },
    { name: "desktop", misses: "no_folder", said: "shares no folder linked to it" },
  ];
  answer = () => ({ body: listing({ pull_request: needing, lessons: proposed, workers }) });
  await fire(button(), "click");
  requests.length = 0;
  const peersOf = () => groups()[0].querySelector("[data-repo-lessons-workers]");
  assert.deepEqual(peersOf().querySelectorAll("li").map(words), [
    "laptop may repair it, sharing app",
    "belton-devbox shares app but isn't yours: Address now… runs one round on it, after you confirm; or mark it yours in Settings › Peers and allowlist",
    "old runs a release older than 0.56.22",
  ]);
  assert.equal(peersOf().querySelector("ul").getAttribute("aria-labelledby"), "repo-lessons-workers-h");
  // Why it waits agrees with the row (#3995): it can't say that no worker can, as laptop may.
  const said = $("#repo-lessons-list").textContent;
  assert.match(said, /Its merge: 1 review thread open\. Address now… runs one round on a worker you pick, such as laptop\./);
  assert.doesNotMatch(said, /no worker can repair it/);
  dialog.close();
  // While a round runs, and after the boss's last one, Address now… can't run: the list says
  // only how to make that peer its owner's (#3995).
  vm.runInContext("lessonsRepairLimits = { rounds: 5, tries: 3 }", sandbox);
  for (const repair of [{ state: "running", round: 1 }, { state: "waiting", round: 5 }]) {
    answer = () => ({ body: listing({ pull_request: { ...needing, repair }, lessons: proposed, workers }) });
    await fire(button(), "click");
    assert.equal(words(peersOf().querySelectorAll("li")[1]),
      "belton-devbox shares app but isn't yours: mark it yours in Settings › Peers and allowlist");
    dialog.close();
  }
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

  // #4732: failed attempts to make room in the development skill show over the lessons, with how
  // many failed, the last reason as plain text and when the next may start; without any, nothing.
  const noRoom = () => list.querySelectorAll("[data-repo-lessons-no-room]").map(words);
  const later = 4102444800;
  const too = "no pull request opened: <b>58983</b> bytes is over 90% of its limit";
  for (const [failures, said] of [
    [undefined, []],
    [{ failed: 1, why: "the boss's model didn't return a complete compaction", next_unix: later },
      [`Warning: The boss's last attempt to make room in the development skill failed. The reason: the boss's model didn't return a complete compaction. It tries again after at ${later * 1000}, or sooner if the skill changes on the linked branch.`]],
    [{ failed: 6, why: too, next_unix: later },
      [`Warning: The boss's last 6 attempts to make room in the development skill failed. The last reason: ${too}. It tries again after at ${later * 1000}, or sooner if the skill changes on the linked branch.`]],
    [{ failed: 2, why: "It timed out.", next_unix: 1000 },
      ["Warning: The boss's last 2 attempts to make room in the development skill failed. The last reason: It timed out. It tries again at its next check, or sooner if the skill changes on the linked branch."]],
  ]) {
    answer = () => ({ body: listing({ lessons: waiting, compaction_failures: failures }) });
    await fire(button(), "click");
    requests.length = 0;
    assert.deepEqual(noRoom(), said);
    assert.equal(list.querySelectorAll("b").length, 0);
    assert.deepEqual(headings(), ["Waiting (2)"]);
    dialog.close();
  }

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

  await repairChoiceCases();
  await followCases();

  console.log("ok: a linked repository's Lessons show its development lessons by state, each with its evidence as plain text and the open lessons pull request linked, and the switch turns them on or off, and the merge setting sets who merges their pull requests, and the repair setting whether the boss repairs them by itself, each saying so meanwhile and showing a refusal in the server's words");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
