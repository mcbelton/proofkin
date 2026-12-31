// A step's chip says its status from the one set, and beside it what it waits for (#764,
// #2620); the pull request card also
// says when the wait started and shows its last round's report (#713), and lists the review
// threads its rounds leave for a person (#1213), both round budgets (#3614) and known
// flakes that got a free re-run (#3617).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
}
const openPlans = new Map();
const { taskNode: card, planNode } = Object.assign(
  loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON ="),
    "const openRounds = new Set();", "const openResults = new Map();"), {
    Node,
    state: { tasks: [], runs: [] }, openPlans, pauseRequests: new Map(),
    document: {
      createElement: (tag) => new Node(tag),
      createTextNode: (text) => new Node(null, text),
    },
    stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
    promptNode: () => null, reviewText: () => "",
    resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
    planResumeParts: () => ({ actions: [], line: null }),
    externalLink: (href, text) => new Node("a", text),
    renderMarkdown: (text) => new Node("markdown", text),
  });

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const byClass = (node, name) => find(node, (n) => n.className?.split(" ").includes(name));
const badge = (node) => byClass(node, "status");
const url = "https://github.com/acme/app/pull/711";
const step = (progress, more = {}) => ({
  id: 7, step: "open-pr", plan: 3, provider: "copilot", target: "belton-devbox:proofkin",
  pull_request: true, started_ms: 1, status: "running", progress, ...more,
});
const activity = { tool_calls: 3, files: ["src/ci.rs"], edits: 2, idle_secs: 4 };

// A wait for someone outside its peer is Waiting; one for the owner, Needs you. Either way
// the chip says only its status, and what it waits for shows beside it, in neutral words.
function waitingStep(t, key, text, title) {
  const plan = planNode(t.plan, [t]);
  const task = byClass(plan, "task");
  const status = badge(task);
  const chip = byClass(plan, "step-chip");
  assert.equal(status.className, `status ${key}`);
  assert.match(chip.className, new RegExp(`^step-chip ${key}(?: |$)`));
  assert.equal(status.attrs["data-status"], key);
  assert.equal(status.attrs["data-wait"], undefined, "no second look for one status");
  assert.equal(chip.attrs["data-wait"], undefined, "no second look for one status");
  assert.equal(status.textContent, { waiting: "Waiting", needs_you: "Needs you" }[key]);
  const detail = text.replace(/^Waiting(?:: | (?=on |to |for ))/, "");
  assert.equal(byClass(task, "status-detail")?.textContent,
    text === "Waiting" || detail === "for you" ? undefined : detail);
  assert.equal(status.attrs.title, title);
  // The chip is named with what it shows first (its step, its peer and, waiting for an
  // approval, that wait), then what it waits for.
  assert.equal(chip.textContent, `${t.step} ${t.target}${t.approval_wait ? ` ${text}` : ""}`);
  const shown = t.approval_wait ? `${t.step}, ${t.target}, ${text}` : `${t.step}, ${t.target}: ${text}`;
  assert.ok(chip.attrs["aria-label"].startsWith(shown), `"${chip.attrs["aria-label"]}" starts with "${shown}"`);
  return task;
}

// A CI fix's model at work: Running, its round and failed check named, and what the model does.
const budgets = "review rounds 3 of 3, CI fixes 2 of 2";
const extra = `${budgets}, and 1 for a review round's head`;
const fixing = card(step({
  phase: "running", activity,
  text: `CI fix (${extra}) · attempt 1 of 2: the model is fixing failed check \`test\``,
}));
assert.equal(badge(fixing).className, "status running");
assert.match(badge(fixing).textContent, /Running$/);
assert.equal(badge(fixing).attrs.title, undefined);
assert.equal(byClass(fixing, "task-progress").textContent,
  `CI fix (${extra}) · attempt 1 of 2 · fixing \`test\``);
assert.equal(byClass(fixing, "round-budgets").textContent, extra);
assert.equal(byClass(fixing, "task-activity").textContent, "1 file changed (2 edits) · active 4\u00a0s ago");

// After its push, the step waits for GitHub's checks on that commit: Waiting, since when, and
// the round's report folded away. A model's last activity doesn't show on a wait.
const report = "Fixed CI: `test`. Changed files: `src/ci.rs`.\n\nReason: the test used a stale fixture.";
const pushedStep = step({
  phase: "pull_request", waiting: "github", activity,
  text: `pull request #711: waiting for GitHub checks on \`000ee40\` (Fix CI: \`test\`) (${url})`,
}, { waiting_since_ms: 1700000000000, last_round: report });
const pushed = waitingStep(pushedStep, "waiting", "Waiting on GitHub",
  "Waiting on GitHub: its checks, a review or what it reports");
// Under way that long, not running.
assert.equal(byClass(pushed, "elapsed").textContent, "1 h so far");
assert.equal(byClass(fixing, "elapsed").textContent, "running 1 h");
assert.equal(byClass(pushed, "task-activity").textContent, "waiting since at 1700000000000");
assert.ok(!find(pushed, (n) => n.className === "task-activity" && /tool call|changed/.test(n.textContent)),
  "no model activity while it waits");
const round = byClass(pushed, "task-round");
assert.equal(round.tag, "details");
assert.equal(round.attrs.open, undefined, "the report starts folded");
assert.equal(round.children[0].textContent, "Last maintenance round");
assert.equal(find(round, (n) => n.tag === "markdown").textContent, report);

// A re-run is not a maintenance round, so it leaves the last one's report. Its sources show
// once while the progress line says them, and remain visible when the step moves on.
const partial = "review rounds 3 of 3, CI fixes 0 of 2";
const rerun = "re-ran `test`: it failed only on a known flake: `ui::opens` (#42); "
  + "re-ran `windows`: it failed only on known flakes: `agents::reconnects` (.proofkin/plan-conventions.md), `ui::opens` (#42)";
const rerunning = card(step({
  phase: "pull_request", waiting: "github", text: `pull request #711: ${rerun}; ${partial} (${url})`,
}, { rerun, last_round: report }));
assert.equal(byClass(rerunning, "round-budgets").textContent, partial);
assert.equal(find(rerunning, (n) => n.tag === "a").textContent, url);
const afterRerun = card(step({
  phase: "pull_request", waiting: "merge", text: `pull request #711: ready to merge; ${partial} (${url})`,
}, { rerun, last_round: report }));
for (const task of [rerunning, afterRerun]) {
  assert.equal(find(byClass(task, "task-round"), (n) => n.tag === "markdown").textContent, report);
  assert.equal(task.textContent.split("re-ran `test`").length, 2);
  assert.ok(task.textContent.includes("re-ran `test` once without using a CI fix: it failed only on a known flake: `ui::opens` (#42)"));
  assert.ok(task.textContent.includes("re-ran `windows` once without using a CI fix: it failed only on known flakes: "
    + "`agents::reconnects` (.proofkin/plan-conventions.md), `ui::opens` (#42)"));
}

// Ready: whoever merges it, the step waits for the merge.
const ready = waitingStep(
  step({ phase: "pull_request", waiting: "merge",
    text: `pull request #711: ready to merge: boss merges it once it's green (${url})` }),
  "waiting", "Waiting to merge", "Waiting for the pull request to be merged",
);
assert.equal(byClass(ready, "task-activity"), undefined, "no since line without a start");

// Other waits that go on by themselves: a retry, a peer finishing, or a free slot.
waitingStep(step({ phase: "pull_request", waiting: "retry" }), "waiting", "Waiting to retry", "Waiting to try again");
waitingStep(step({ waiting: "peer" }), "waiting", "Waiting for its peer", "Waiting for the peer to finish its work");
waitingStep(step({ phase: "queued", text: "waiting for a free slot on belton-devbox (next in line)" }),
  "waiting", "Queued for a slot", "Waiting for a free task slot on its peer");
// Held by its peer's machine, it says so in the words of the peer's badge (#4247); its progress
// line keeps what was measured.
for (const [round, said, words, text] of [
  ["", "waiting for memory: 4.7 GiB available, the floor is 6.4 GiB", "waiting for memory", "Waiting for memory"],
  ["CI fix 1 of 3: ", "waiting for disk space: 8.2 GiB free, the floor is 10 GiB", "waiting for disk", "Waiting for disk"],
  ["", "waiting for the processors: 95% busy over the last minute, the ceiling is 90%", "waiting for CPU", "Waiting for CPU"],
  ["", "waiting for a check slot on this machine", "waiting for a check slot", "Waiting for a check slot"],
  ["", "waiting for a free slot on this machine: 5 of 5 in use", "machine at 5 of 5", "Waiting: machine at 5 of 5"],
]) {
  const task = waitingStep(step({ phase: "queued", text: `${round}${said} (next in line)` }),
    "waiting", text, `Held by its peer's machine: ${words}`);
  assert.ok(byClass(task, "task-progress").textContent.includes(said), byClass(task, "task-progress").textContent);
}
// A squad step whose member's folder is busy (#1286): waiting for a folder, not running.
waitingStep(step({ phase: "queued", waiting: "folder",
  text: "waiting for worker3's proofkin folder: plan 402's build is using it (next in line)" }),
  "waiting", "Waiting for a folder", "Waiting for a free folder: it runs as many tasks as it may");

// What its owner can do while a step waits for the peer holding its branch shows on the run's
// card too, its Steps closed (#4013).
const hint = "worker is offline: it holds this step's branch; start its machine, or Resume later";
const held = step({ phase: "peer_paused", waiting: "holder", hint,
  text: "waiting for worker to reconnect: it holds the branch from step review" }, { status: "waiting" });
openPlans.set(held.plan, false);
const closed = planNode(held.plan, [held]);
assert.equal(byClass(closed, "task"), undefined, "its steps aren't drawn");
assert.equal(byClass(closed, "plan-hint").textContent, `Step open-pr: ${hint}`);
assert.equal(byClass(planNode(held.plan, [{ ...held, status: "done" }]), "plan-hint"), undefined,
  "only while the step waits");
openPlans.delete(held.plan);

// Even with Steps closed, the chip explains why a pinned model step hasn't started (#4163).
const reason = "waits for worker to upgrade to v0.40.0 (2 steps still run there)";
const pinned = step({ phase: "peer_paused", waiting: "upgrade", text: reason },
  { status: "waiting", step: "build", target: "worker:app", pull_request: false });
openPlans.set(pinned.plan, false);
const chip = byClass(planNode(pinned.plan, [pinned]), "step-chip");
assert.equal(chip.attrs.title, reason);
assert.ok(chip.attrs["aria-label"].includes(reason));
openPlans.delete(pinned.plan);

// Why a plan's wait for an overlap ended early (#4172) stays on its card once the plan has
// ended, without a wait's buttons.
const over = "No longer waits for plan 7: plan 7's pull request #5 merged; its remaining step `live` changes no files";
const finished = planNode(3, [step(null, { status: "done", plan_run: { waits: [
  { wait: "plan 3", state: "met", text: "plan 3 is done" },
  { wait: "plan 7", state: "met", text: over, why: over.slice("No longer waits for plan 7: ".length) },
] } })]);
const overLine = byClass(finished, "plan-waits");
assert.equal(overLine?.textContent, `Wait over${over}.`);
assert.equal(find(finished, (n) => n.tag === "button" && n.textContent === "Start without waiting"), undefined);

// A wait for a person is the owner's: Needs you. A sign-off its peer waits for is that peer's
// owner's, and one the asked reviewer gives, theirs: Waiting, with whom it waits for.
waitingStep(step({ phase: "pull_request", waiting: "person", text: "waiting for a person to fix CI" }),
  "needs_you", "Waiting for a person", "Waiting for a person");
waitingStep(step({ phase: "pull_request", waiting: "signoff", text: "waiting for its owner" }),
  "waiting", "Waiting for a sign-off", "Waiting for a sign-off");

// Review threads with comments from collaborators its rounds don't act on wait for a person
// (#1213): the card lists each by file and line, with whose comments they are.
const heldReviews = [
  { location: "src/lib.rs:2", authors: ["carol"] },
  { location: "README.md", authors: ["dave", "erin"] },
];
const holding = waitingStep(step({
  phase: "pull_request", waiting: "person", held_reviews: heldReviews,
  text: `pull request #711: waiting for a person: 2 unresolved review threads (${url})`,
}), "needs_you", "Waiting for a person", "Waiting for a person");
const heldLine = byClass(holding, "held-reviews");
assert.equal(heldLine.tag, "p");
assert.equal(heldLine.textContent,
  "Review comments for you to act on: src/lib.rs:2 from @carol · README.md from @dave, @erin");
assert.equal(byClass(card(step({ phase: "pull_request", waiting: "person", held_reviews: [] })), "held-reviews"),
  undefined, "none held, no line");
assert.equal(byClass(card(step({ waiting: "person", held_reviews: heldReviews }, { status: "done" })), "held-reviews"),
  undefined, "only while the step runs");
for (const [owner, target, key, text] of [[true, "you", "needs_you", "Waiting for you"], [false, "reviewer", "waiting", "Waiting for reviewer"]]) {
  waitingStep(step(null, { step: "review", target, status: "waiting", pull_request: false,
    approval: true, approval_wait: { kind: "answer", owner } }), key, text);
}

// Steps that haven't started and reasons from newer peers stay neutral.
waitingStep(step(null, { status: "waiting" }), "waiting", "Waiting");
waitingStep(step({ phase: "queued", waiting: "other", text: "waiting" }), "waiting", "Waiting",
  "Waiting for something outside its peer");

// A peer that doesn't mark the wait still shows Running; finished steps show their outcome.
const older = card(step({ phase: "pull_request", text: `pull request #711: waiting for GitHub checks to pass (${url})` }));
assert.equal(badge(older).className, "status running");
assert.equal(badge(older).attrs["data-wait"], undefined);
const done = card(step({ waiting: "github" }, { status: "done", last_round: report }));
assert.equal(badge(done).className, "status done");
assert.equal(badge(done).attrs["data-wait"], undefined);
assert.equal(byClass(done, "task-round"), undefined, "the last round shows only while it runs");

// A round whose model works without the checks tool says why, and what that means for tests,
// while it runs; after, its last round's result, or the step's result, says so (#2781).
const why = "checks tool unavailable: task-checks exited 2 at start: error: unexpected argument";
const meaning = "Tests that need loopback, or Git's sh.exe on Windows,";
const untooled = card(step({ phase: "running", text: "review 1 of 3: the model is reviewing", checks_tool: why }));
const note = byClass(untooled, "step-checks-tool");
assert.equal(note.tag, "p");
assert.match(note.className, /\bwarn-text\b/);
assert.equal(note.children[0].tag, "strong", "a warning says so in words, not by color alone");
assert.equal(note.textContent,
  `Warning: C${why.slice(1)}. ${meaning} can't run in the model's shell, only in the checks after it.`);
assert.equal(note.attrs.title, undefined, "all of it is in its words, not a tooltip");
assert.equal(byClass(fixing, "step-checks-tool"), undefined, "a model with the tool says nothing of it");
// Its peer said why in the round's result: the reason ends at its own ")." even with
// parentheses inside it.
const stderr = "checks tool unavailable: task-checks exited 2 at start: error: unexpected argument (see --help)";
const roundSaid = `Fixed CI: \`test\`. Model: gpt (copilot). Its model worked without the checks tool (${stderr}). Checks passed: \`test\` (2 runs).`;
const waitedUntooled = byClass(card(step({ phase: "pull_request", waiting: "github", text: "waiting for GitHub checks" },
  { last_round: roundSaid })), "step-checks-tool");
assert.equal(waitedUntooled.textContent,
  `Warning: C${stderr.slice(1)}. ${meaning} couldn't run in the model's shell, only in the checks after it.`);
// A finished step's result says why its model worked without the tool, not its stale progress.
const doneUntooled = card(step({ checks_tool: why }, { pull_request: false, status: "done",
  output: `Made the feature.\n\nIts model worked without the checks tool (checks tool not offered: the provider is Codex).` }));
assert.equal(byClass(doneUntooled, "step-checks-tool").textContent,
  `Warning: Checks tool not offered: the provider is Codex. ${meaning} couldn't run in the model's shell, only in the checks after it.`);
assert.equal(byClass(card(step({ checks_tool: why }, { pull_request: false, status: "done", output: "Made the feature." })), "step-checks-tool"),
  undefined, "a result that doesn't say so, no note");
assert.equal(byClass(card(step(null, { pull_request: false, status: "waiting", redo: {},
  output: `Its model worked without the checks tool (${why}).` })), "step-checks-tool"),
  undefined, "an earlier result's model says nothing of the redo's");

function waitingBadgeTextMeetsContrastInEveryTheme() {
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  const luminance = (hex) => hex.match(/[0-9a-f]{2}/gi)
    .map((channel) => Number.parseInt(channel, 16) / 255)
    .map((value) => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
    .reduce((sum, value, i) => sum + value * [0.2126, 0.7152, 0.0722][i], 0);
  for (const selector of [":root", ':root[data-theme="dark"]', ":root:not([data-theme])"]) {
    const theme = css.split(`${selector} {`)[1]?.split("}")[0];
    assert.ok(theme, `${selector} defines a theme`);
    const color = (name) => {
      const hex = theme.match(new RegExp(`--${name}: *#([0-9a-f]{6});`, "i"))?.[1];
      assert.ok(hex, `${selector} defines --${name}`);
      return luminance(hex);
    };
    for (const [text, background] of [["info", "info-soft"], ["warn", "warn-soft"], ["muted", "surface-2"]]) {
      const a = color(text);
      const b = color(background);
      const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      assert.ok(ratio >= 4.5, `${selector} --${text} on --${background} has contrast ${ratio.toFixed(2)}:1`);
    }
  }
}
waitingBadgeTextMeetsContrastInEveryTheme();

console.log("ok: step chips say their status from the one set and what they wait for beside it; pull request cards say since when and show the last round, the review threads left for a person, and why a model works without the checks tool");
