// Cases for a release's card in Tasks (ui/app/27-needs-you.js, #4743), run by tests/ui.rs one
// section at a time in node: the tasks pane and the confirm dialog load from ui/index.html on
// the fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and
// an API that records each request. Each prints "ok: <section>".
// - `states`: what the card says while the release goes on, is paused for a fix, by hand or both
//   ways, needs you, is held, is unfinished or replaces one that is, and after a deploy that
//   went back, and that Pause and Resume show only where the agent takes them;
// - `buttons`: what Pause and Resume send, what they say meanwhile, where the focus goes, and
//   that an error shows on the card that was acted on until the release changes;
// - `resume`: a release whose fix isn't in asks first: Cancel sends nothing, and the action sends
//   the token of what was shown, asked again if what failed changed meanwhile.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
mount(index, "p", 'class="visually-hidden" id="needs-you-status"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
let answer = null;
/// Answers the request under way: with the card as it is after it, or as the agent refuses it.
const reply = async (status, body) => {
  const now = answer;
  answer = null;
  now({ status, body });
  await settle();
};
const settle = () => new Promise((resolve) => setImmediate(resolve));

const revealed = [];
const toasts = [];
const sandbox = Object.assign(loadApp({}, statement("const state")), {
  document, Node, HTMLElement: Element, console,
  stamp: (ms) => `at ${ms}`,
  toast: (text) => toasts.push(text),
  taskGroupsReveal: (key) => revealed.push(key),
  async api(url, options) {
    requests.push([options.method, url, options.body ? JSON.parse(options.body) : null]);
    const { status, body } = await new Promise((resolve) => { answer = resolve; });
    if (status === 200) return body;
    throw Object.assign(new Error(body.error), { body, status });
  },
});
const run = (code) => vm.runInContext(code, sandbox);
$("#confirm-cancel").addEventListener("click", () => $("#confirm-dialog").close());

// ---------- the cards ----------
const pastTag = "release v1.2.4 of acme/app is past its tag";
/// A card as GET /api/state sends it, going on at its checks.
const going = {
  folder: "app", repo: "acme/app", stage: "checks", entered_ms: 1000, version: "1.2.4", plan_id: 42, run: "run-42",
  pull_request: null, commit: "abc", hold: null, held_ms: null, status: "running", paused_by_hand: null,
  paused_for_fix: null, failed_jobs_rerun: false, repairs: 0, tried: [], check_again: null, succeeded_by: null,
  replaces: null, pause_refused: null, resume_refused: "release v1.2.4 of acme/app isn't paused", resume_confirm: null,
};
const byHand = {
  ...going, status: "paused_by_hand", paused_by_hand: { by: "mona", from: "the command line", since_ms: 5000 },
  pause_refused: "release v1.2.4 of acme/app is already paused", resume_refused: null,
};
const forFix = {
  ...going, status: "paused_for_fix", resume_refused: null, failed_jobs_rerun: true, repairs: 1,
  tried: ["Ran the failed jobs again"],
  paused_for_fix: {
    stage: "checks", what: "windows failed on the merge commit", since_ms: 6000,
    fixed_by: { kind: "pull_request", number: 88, url: "https://github.com/acme/app/pull/88" },
    waits_for: "pull request #88 to merge",
  },
  resume_confirm: { text: "windows failed and isn't fixed yet. The failed check must run again.", token: "t1" },
};
const bothWays = { ...forFix, ...byHand, paused_for_fix: forFix.paused_for_fix, resume_confirm: forFix.resume_confirm };
const held = (stage, hold, more = {}) => ({
  ...going, stage, hold, held_ms: 7000, status: "needs_you", pause_refused: pastTag, resume_refused: pastTag, ...more,
});

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const show = (...releases) => {
  sandbox.applyEvent({ type: "release-flows", releases });
  run("flushRedraws()");
};
const card = (folder = "app") => $("#release-flow-list").querySelector(`[data-release="${folder}"]`);
const chip = () => card().querySelector(".status") && words(card().querySelector(".status"));
const button = (name, folder) => card(folder).querySelector(`[data-focus="${name}"]`);
const controls = () => ["pause", "resume"].filter((name) => button(name));
const needsYou = () => [...$("#needs-you").querySelectorAll(".needs-you-why")].map(words);
const says = (...parts) => {
  for (const part of parts) assert.ok(words(card()).includes(part), `${part}: ${words(card())}`);
};

const sections = {
  async states() {
    show(going);
    assert.equal(chip(), null, "going on");
    assert.deepEqual(controls(), ["pause"]);
    assert.doesNotMatch(words(card()), /[Pp]aused|hold|Tried|null|undefined/);

    show(forFix);
    assert.equal(chip(), "Paused", "the chip keeps to the closed set");
    says("Paused: being fixed · at 6000", "What failed: windows failed on the merge commit",
      "Being fixed by: pull request #88", "Waits for: pull request #88 to merge", "Tried so far (1 repair): Ran the failed jobs again");
    assert.doesNotMatch(words(card()), /by hand|On hold/);
    assert.equal(button("fixer").getAttribute("href"), "https://github.com/acme/app/pull/88");
    assert.deepEqual(needsYou(), [], "what is being fixed doesn't need you");
    assert.deepEqual(controls(), ["pause", "resume"]);

    // An issue without its address still links to it; a plan opens in Tasks; nothing says so.
    const fixedBy = (fixed_by) => show({ ...forFix, paused_for_fix: { ...forFix.paused_for_fix, fixed_by } });
    fixedBy({ kind: "issue", number: 9, url: null });
    assert.equal(button("fixer").getAttribute("href"), "https://github.com/acme/app/issues/9");
    fixedBy({ kind: "issue", number: 9, url: "javascript:alert(1)" });
    assert.equal(button("fixer").getAttribute("href"), "https://github.com/acme/app/issues/9");
    fixedBy({ kind: "plan", number: 51, url: null });
    button("fixer").click();
    assert.equal(revealed.pop(), "plan:51");
    fixedBy(null);
    says("Being fixed by: nothing yet");

    show(byHand);
    assert.equal(chip(), "Paused");
    says("Paused by hand by mona from the command line · at 5000", "once you resume it");
    assert.doesNotMatch(words(card()), /being fixed|What failed/);
    assert.deepEqual(controls(), ["resume"]);

    show(bothWays);
    says("Paused by hand by mona", "it still waits for you to resume it", "Paused: being fixed", "What failed: windows failed");
    assert.deepEqual(controls(), ["resume"]);

    // The boss can't see on GitHub that the fix is in: that needs you, unless you paused it.
    const signIn = { hold: "sign in to GitHub again", held_ms: 7000 };
    show({ ...forFix, ...signIn, status: "needs_you" });
    assert.equal(chip(), "Needs you");
    says("Paused: being fixed", "On hold: sign in to GitHub again");
    assert.equal(needsYou().length, 1);
    show({ ...bothWays, ...signIn });
    assert.equal(chip(), "Paused");

    const tried = ["Ran the failed jobs again", "Pull request #88", "Pull request #90"];
    show(held("checks", "windows failed after two repairs", {
      repairs: 2, tried, pause_refused: null, resume_refused: going.resume_refused,
    }));
    assert.equal(chip(), "Needs you");
    says("On hold: windows failed after two repairs", "Tried so far (2 repairs):");
    assert.deepEqual([...card().querySelectorAll("ol li")].map(words), tried);
    assert.deepEqual(needsYou(), [`windows failed after two repairs. Tried so far: ${tried.join("; ")}`]);
    assert.deepEqual(controls(), ["pause"]);

    // The agent's hold can say what was tried itself: it isn't said twice.
    const told = `windows failed. Its fix failed. Tried: ${tried.join("; ")}`;
    show(held("checks", told, { repairs: 2, tried }));
    assert.equal(card().querySelector("ol"), null);
    assert.deepEqual(needsYou(), [told]);

    show(held("publish", "release.yml failed at v1.2.4 too", { replaces: "1.2.3", tried: ["Released v1.2.4 in place of v1.2.3"] }));
    assert.equal(chip(), "Needs you");
    says("Publishing", "release.yml failed at v1.2.4 too", "Tried so far: Released v1.2.4 in place of v1.2.3", "Replaces v1.2.3");
    assert.deepEqual(controls(), [], "past its tag");

    show(held("publish", "SHA256SUMS is missing from its assets"));
    assert.equal(chip(), "Needs you");
    says("On hold: SHA256SUMS is missing from its assets");
    assert.doesNotMatch(words(card()), /Tried|Replaces|Unfinished/);
    assert.deepEqual(controls(), []);

    show({ ...held("publish", null), status: "running", succeeded_by: "1.2.5" });
    says("Unfinished: v1.2.5 takes its place");
    show({ ...going, version: "1.2.5", replaces: "1.2.4" });
    says("Replaces v1.2.4, which wasn't finished");

    show(held("deploy", "v1.2.4 didn't start, so the boss went back to v1.2.3"));
    assert.equal(chip(), "Needs you");
    says("Upgrading the boss", "went back to v1.2.3");
    assert.deepEqual(controls(), []);

    show({ ...going, status: "check_again", check_again: { stage: "checks", what: "windows failed", since_ms: 8000 } });
    assert.equal(chip(), "Waiting");
    says("Resumed without its fix: windows failed. The failed check must run again");
    show({ ...going, status: "check_again", check_again: { stage: "checks", what: "windows failed", since_ms: 8000, after_fix: true } });
    says("Its fix is in: windows failed. The failed check must run again");
    assert.doesNotMatch(words(card()), /without its fix/, "nobody resumed it");
  },

  async buttons() {
    const web = { ...going, folder: "my web", repo: "acme/web", version: null, plan_id: null };
    show(going, web);
    const pause = button("pause", "my web");
    assert.equal(pause.localName, "button", "the keyboard presses it");
    assert.equal(pause.getAttribute("aria-label"), "Pause the next release of acme/web");
    pause.focus();
    pause.click();
    await settle();
    assert.deepEqual(requests.splice(0), [["POST", "/api/repos/my%20web/release/pause", null]]);
    let busy = button("pause", "my web");
    assert.equal(words(busy), "Pausing…");
    assert.equal(busy.getAttribute("aria-disabled"), "true");
    assert.equal(words(button("pause")), "Pause", "the other release's button is its own");
    assert.equal(document.activeElement, busy);
    // A live update meanwhile keeps it busy, and a second press sends nothing.
    show({ ...going }, { ...web });
    busy = button("pause", "my web");
    assert.equal(words(busy), "Pausing…");
    busy.click();
    await settle();
    assert.deepEqual(requests, []);
    await reply(200, { message: "Paused it", release: { ...web, ...byHand, folder: "my web", repo: "acme/web", version: null } });
    assert.deepEqual(toasts.splice(0), ["Paused it"]);
    show(going, { ...byHand, folder: "my web", repo: "acme/web", version: null });
    const resume = button("resume", "my web");
    assert.equal(document.activeElement, resume, "Pause went: the focus is on Resume");
    assert.equal(resume.getAttribute("aria-label"), "Resume the next release of acme/web");

    // One paused only by hand resumes without asking, and its answer is drawn at once.
    resume.click();
    await settle();
    assert.ok(!$("#confirm-dialog").open);
    assert.deepEqual(requests.splice(0), [["POST", "/api/repos/my%20web/release/resume", null]]);
    assert.equal(words(button("resume", "my web")), "Resuming…");
    await reply(200, { message: "Resumed it", release: web });
    assert.equal(document.activeElement, button("pause", "my web"));

    // An error stays on the card that was acted on until its release changes.
    button("pause").focus();
    button("pause").click();
    await settle();
    await reply(500, { error: "The disk is full" });
    const alert = card().querySelector('[role="alert"]');
    assert.equal(words(alert), "The disk is full");
    assert.equal(card("my web").querySelector('[role="alert"]'), null);
    assert.equal(words(button("pause")), "Pause");
    assert.equal(document.activeElement, button("pause"));
    show({ ...going, entered_ms: 1001 });
    assert.ok(card().querySelector('[role="alert"]'), "an update that changes nothing about it keeps it");
    // The tag was made meanwhile: neither button works any more, so the card has the focus.
    show({ ...going, stage: "publish", pause_refused: pastTag, resume_refused: pastTag });
    assert.equal(card().querySelector('[role="alert"]'), null);
    assert.equal(document.activeElement, card());
  },

  async resume() {
    const dialog = $("#confirm-dialog");
    requests.length = 0;
    show(bothWays);
    button("resume").focus();
    button("resume").click();
    await settle();
    assert.ok(dialog.open);
    assert.equal(words($("#confirm-h")), "Resume release v1.2.4 of acme/app without its fix?");
    assert.equal(words($("#confirm-body")), bothWays.resume_confirm.text);
    assert.equal(words($("#confirm-ok")), "Resume v1.2.4 without its fix");
    assert.equal(document.activeElement, $("#confirm-cancel"));
    // The card is drawn again under the dialog: Cancel still gives the focus back to Resume.
    show({ ...bothWays, entered_ms: 1001 });
    $("#confirm-cancel").click();
    await settle();
    assert.deepEqual(requests, [], "Cancel sends nothing");
    assert.equal(document.activeElement, button("resume"));
    says("Paused by hand", "Paused: being fixed");

    const agree = async () => {
      dialog.returnValue = "ok";
      dialog.close();
      await settle();
    };
    button("resume").click();
    await settle();
    await agree();
    assert.deepEqual(requests.splice(0), [["POST", "/api/repos/app/release/resume", { confirm: "t1" }]]);
    // What failed changed since it was drawn: the new words are asked about, with their token.
    await reply(409, { error: "tests failed too", confirm: { text: "tests failed too and isn't fixed yet.", token: "t2" } });
    assert.ok(dialog.open);
    assert.match(words($("#confirm-body")), /changed since you were asked\. tests failed too/);
    assert.equal(card().querySelector('[role="alert"]'), null);
    await agree();
    assert.deepEqual(requests.splice(0), [["POST", "/api/repos/app/release/resume", { confirm: "t2" }]]);
    await reply(200, {
      message: "Resumed it",
      release: { ...going, status: "check_again", check_again: { stage: "checks", what: "tests failed too", since_ms: 8000 } },
    });
    assert.ok(!dialog.open);
    assert.equal(chip(), "Waiting");
    says("Resumed without its fix: tests failed too");
    assert.doesNotMatch(words(card()), /Paused/, "both pauses ended");
  },
};

(async () => {
  const section = process.argv[2];
  for (const name of section ? [section] : Object.keys(sections)) {
    assert.ok(sections[name], `no section ${name}`);
    await sections[name]();
    console.log(`ok: ${name}`);
  }
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
