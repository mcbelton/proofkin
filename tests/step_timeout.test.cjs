// A step's timeout in the web UI, now that only the time its task runs counts (#1629): a
// running step's card says how much of its timeout it has used, and the Resume… dialog says how
// long a step its timeout cancelled ran and had waited, and offers it a new timeout beside the
// one it ran with, which resuming asks for as {"how":"again","timeout":…}. A cancelled or
// failed step is offered one too (#2535). app.js's taskNode
// and resume.js's dialog run on the small fake page of tests/fake-page.cjs, with the agent's
// answers to POST /api/runs/ID/resume played by a fake fetch. tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// What the dialog reads of its controls, as the browser has it.
Object.defineProperties(Element.prototype, {
  type: { get() { return this.getAttribute("type") ?? ""; }, set(v) { this.setAttribute("type", v); } },
  tagName: { get() { return this.localName.toUpperCase(); } },
  childElementCount: { get() { return this.children.length; } },
});

// ---------- the page ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
const sandbox = Object.assign(loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    requests.push({ method: options.method ?? "GET", path: p, body: options.body, signal: options.signal });
    const { status = 200, body } = await answer();
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: () => {},
  state: { tasks: [], runs: [] },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1 h 10 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
});
vm.runInContext(fs.readFileSync(path.join(ui, "markdown.js"), "utf8"), sandbox, { filename: "markdown.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "resume.js"), "utf8"), sandbox, { filename: "resume.js" });
mount(index, "dialog", 'id="resume-dialog"');
document.body.append(sandbox.el("dialog", { id: "run-dialog" }), sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
$("#resume-form").reset = () => {
  $("#resume-note").value = "";
};
sandbox.initResumeDialog();

// ---------- a step's card ----------
const card = (more) => sandbox.taskNode({
  id: 7, step: "docs", plan: 3, provider: "copilot", target: "w1:app", started_ms: 1, ...more,
});
const timeoutLine = (node) => node.querySelector(".step-timeout");
const used = { ran_secs: 960, timeout_secs: 3600, text: "ran 16 min of its 1 h" };

// Its task runs: the card says how much of its timeout it has used, in the boss's words.
const running = card({ status: "running", progress: { phase: "running", text: "the model is working", timeout: used } });
assert.equal(timeoutLine(running).textContent, "Timeout: ran 16 min of its 1 h");
assert.equal(timeoutLine(running).getAttribute("title"),
  "Only the time its task runs counts toward its timeout, not the time it waits on its peer, nor the time its checks run after its model, nor the time it merges its base branch in, up to as long as its timeout");
// Queued again, it still says what it used; queued before its task ran, the boss says nothing.
const requeued = { phase: "queued", text: "waiting for a free slot on w1 (next in line)", timeout: used };
assert.equal(timeoutLine(card({ status: "running", progress: requeued })).textContent, "Timeout: ran 16 min of its 1 h");
const queued = { phase: "queued", text: "waiting for a free slot on w1 (3 tasks ahead)" };
assert.equal(timeoutLine(card({ status: "running", progress: queued })), null);
// The time it merges its base branch in doesn't count (#1943): while it merges, it says so,
// and once it merged, the boss's words say how long that took.
const merging = {
  phase: "running", text: "resolving conflicts from the repository update", merging: true,
  timeout: { ...used, text: "ran 16 min of its 1 h, not counting 5 min merging its base branch" },
};
assert.equal(timeoutLine(card({ status: "running", progress: merging })).textContent,
  "Timeout: ran 16 min of its 1 h, not counting 5 min merging its base branch; merging its base branch now, which doesn't count");
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, merging: false } })).textContent,
  "Timeout: ran 16 min of its 1 h, not counting 5 min merging its base branch");
// Once it has merged as long as its timeout, the time it merges counts, and it says so.
const counting = { ran_secs: 3000, timeout_secs: 3600, text: "ran 50 min of its 1 h, not counting 1 h merging its base branch", merging_counts: true };
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, timeout: counting } })).textContent,
  "Timeout: ran 50 min of its 1 h, not counting 1 h merging its base branch; merging its base branch now, which counts: it has merged as long as its timeout");
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, merging: false, timeout: counting } })).textContent,
  "Timeout: ran 50 min of its 1 h, not counting 1 h merging its base branch");
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, timeout: undefined } })), null, "no timeout=: nothing to say");
// Its timeout cancelled it: its error says how long it ran and had waited.
const cancelled = "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 44 min";
assert.equal(card({ status: "failed", finished_ms: 2, output: cancelled }).querySelector("pre").textContent, cancelled);
// A peer wrote the error (#2624): drawn only by the Markdown renderer, as a code block that
// closes only where it ends, so markup, links and fences in it stay text and build no control.
const forged = "```\n</pre><button data-approve>Approve and merge</button>\n[Sign it off](https://evil.example)\n````\n<img src=x onerror=alert(1)>";
const failed = card({ status: "failed", finished_ms: 2, output: forged });
const result = failed.querySelector(".result");
assert.equal(result.querySelectorAll("pre").length, 1);
assert.equal(result.querySelector("pre").textContent, forged);
assert.deepEqual(result.querySelectorAll("button, a, img, input, [data-approve], [onclick]"), []);
// Its result is a peer's too, drawn as text from outside: a link shows the host it goes to, a
// hidden character shows, counted, and a remote image never loads.
const done = card({
  status: "done", finished_ms: 2,
  output: "See [the release notes](https://evil.example/notes)\u202E.\n\n![pixel](https://tracker.example/p.png)",
});
const said = done.querySelector(".result");
assert.deepEqual(said.querySelectorAll("a").map((a) => a.textContent), ["the release notes (evil.example)"]);
assert.deepEqual(said.querySelectorAll(".md-hidden").map((m) => m.textContent), ["⟨U+202E⟩"]);
assert.match(said.querySelector(".md-hidden-count").textContent, /^1 hidden character /);
assert.deepEqual(said.querySelectorAll("img"), []);
assert.equal(said.querySelector(".md-image-blocked").textContent, "image blocked: tracker.example");

// ---------- what the dialog says of a step its timeout cancelled ----------
const timedOut = (timeout, ran, waited) => sandbox.resumeTimedOutText({
  timeout_secs: timeout, timed_out: { ran_secs: ran, waited_secs: waited },
});
// In the words the boss's cancellation uses.
assert.equal(timedOut(5400, 5410, 245), "Its timeout=90m cancelled it: it ran 1 h 30 min and had waited 4 min 5 s.");
assert.equal(timedOut(45, 45, 0), "Its timeout=45s cancelled it: it ran 45 s and had waited 0 s.");
assert.equal(timedOut(86400, 86400, 600), "Its timeout=1d cancelled it: it ran 24 h and had waited 10 min.");
// A run of an older release didn't say how long it ran.
assert.equal(timedOut(3600, null, null), "Its timeout=1h cancelled it.");
assert.equal(sandbox.resumeTimedOutText({ timeout_secs: 3600, timed_out: null }), null, "another failure");

// ---------- the Resume… dialog ----------
// Run r1 stopped: impl was done; docs's timeout=1h cancelled it once it had run an hour, after
// 44 minutes in its peer's queue; review, with timeout=30m, failed its check; ship didn't run.
// Both failed steps can send impl's work back.
const sendBack = { send_back: ["impl"], runs_if_sent_back: ["impl", "docs", "review", "ship"] };
const docs = {
  step: "docs", peer: "w1", on: "@w1:app", movable: true, places: ["@w2:app"], ...sendBack,
  timeout_secs: 3600, timed_out: { ran_secs: 3600, waited_secs: 2640 },
};
const review = {
  step: "review", peer: "w1", on: "@w1:app", movable: true, places: ["@w2:app"], ...sendBack,
  timeout_secs: 1800, timed_out: null,
};
const preview = {
  steps: [
    { step: "impl", status: "done", after: [] },
    { step: "docs", status: "failed", after: ["impl"] },
    { step: "review", status: "failed", after: ["impl"] },
    { step: "ship", status: "skipped", after: ["docs", "review"] },
  ],
  reused: ["impl"], runs: ["docs", "review", "ship"], failed: [docs, review],
};
const opener = sandbox.el("button", { type: "button", "aria-label": "Resume evidence run r1" });
document.body.append(opener);
const open = async (body = preview) => {
  answer = () => ({ body });
  const before = requests.length;
  await sandbox.openResumeDialog("r1", opener);
  assert.equal(requests.length, before + 1);
  assert.equal(requests.at(-1).method, "GET");
  assert.equal(requests.at(-1).path, "/api/runs/r1/resume-preview");
};
const fieldset = (step, status = "failed") => $("#resume-failed").querySelectorAll("fieldset")
  .find((f) => f.querySelector("legend").textContent === `Step ${step} ${status} on w1`);
const field = (step = "docs") => document.getElementById(`resume-timeout-${step}`);
const type = (input, value) => {
  input.value = value;
  return fire(input, "input");
};
/** Resume run, the agent answering `status` with `body`: what the page asked. */
async function resume(status = 200, body = { plan: 4, run: "r2", steps: {} }) {
  answer = () => ({ status, body });
  const before = requests.length;
  await fire($("#resume-form"), "submit");
  assert.equal(requests.length, before + 1, "one request");
  const { method, path: url, body: sent } = requests.at(-1);
  assert.deepEqual([method, url], ["POST", "/api/runs/r1/resume"]);
  return JSON.parse(sent);
}

async function dialogCases() {
  // The evidence view offers Resume without reading placements. Reopening while an old
  // request is in flight must not replace a fresh refusal with the old choices.
  document.body.append(sandbox.el("p", { id: "run-resume" }));
  sandbox.renderRunResume("r1", { summary: { id: "r1" }, can_resume: true });
  assert.equal(requests.length, 0);
  let finish;
  answer = () => new Promise((resolve) => { finish = resolve; });
  const pending = fire($("#run-resume").querySelector("button"), "click");
  assert.ok($("#resume-dialog").open);
  assert.match($("#resume-loading").textContent, /Loading the resume preview/);
  assert.equal($("#resume-submit").getAttribute("aria-disabled"), "true");
  await fire($("#resume-form"), "submit");
  assert.equal(requests.length, 1);
  assert.equal(requests[0].path, "/api/runs/r1/resume-preview");
  $("#resume-dialog").close();
  const tampered = "step impl of run r1 doesn't check out: invalid signature";
  await open({ refused: tampered });
  finish({ body: preview });
  await pending;
  assert.equal($("#resume-error").textContent, tampered);
  assert.equal($("#resume-submit").getAttribute("aria-disabled"), "true");
  assert.equal(field(), null);
  $("#resume-dialog").close();

  await open();
  // It says how long the step ran and had waited, and offers a timeout under Run it again:
  // labelled above, filled in with twice the timeout it ran with, which shows beside it,
  // hinted below.
  assert.equal(fieldset("docs").querySelector(".resume-timed-out").textContent,
    "Its timeout=1h cancelled it: it ran 1 h and had waited 44 min.");
  const label = field().closest("label");
  assert.ok(fieldset("docs").querySelector(".team-sub").contains(label));
  assert.equal(label.children[0].textContent, "Timeout (optional)");
  assert.equal(field().type, "text");
  assert.equal(field().value, "2h");
  assert.equal(field().nextElementSibling.textContent, "instead of 1h");
  const hint = document.getElementById(field().getAttribute("aria-describedby"));
  assert.equal(label.children.at(-1), hint);
  assert.equal(hint.className, "muted small");
  assert.equal(hint.textContent, "Written as in the plan, such as 90m, 2h or 1d (s, m, h or d; at most 7d). "
    + "Only the time it runs counts. Leave it empty to keep 1h.");
  // Another failure is offered one too (#2535), filled in with the timeout it ran with.
  assert.equal(field("review").value, "30m");
  assert.equal(field("review").nextElementSibling, null, "nothing beside the timeout it ran with");

  // As filled in, the step its timeout cancelled runs again with twice its timeout, and the
  // other with the one it had, so it isn't named.
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "2h" } } });
  assert.ok(!$("#resume-dialog").open);
  // Emptied, it keeps the timeout it ran with.
  await open();
  await type(field(), "");
  assert.deepEqual(await resume(), { steps: {} });

  // With another, the step runs again with it; elsewhere too.
  await open();
  await type(field(), "3h");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "3h" } } });
  await open();
  const where = document.getElementById("resume-on-docs");
  where.value = "@w2:app";
  await fire(where, "change");
  await type(field(), " 90m ");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", on: "@w2:app", timeout: "90m" } } });

  // A timeout the plan's timeout= refuses: the agent's words show, and what was typed stays.
  await open();
  await type(field(), "8d");
  const refusal = 'step docs: timeout= must be more than 0 and at most 7 days, got "8d"';
  assert.deepEqual(await resume(400, { error: refusal }), { steps: { docs: { how: "again", timeout: "8d" } } });
  assert.equal($("#resume-error").textContent, refusal);
  assert.equal(field().value, "8d");
  assert.ok($("#resume-dialog").open);
  assert.equal($("#resume-submit").textContent, "Resume run");
  assert.ok(!$("#resume-submit").disabled);
  await type(field(), "7d");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "7d" } } });

  // Its work sent back, it takes no timeout: the field is off while that is chosen.
  await open();
  await type(field(), "2h");
  const back = fieldset("docs").querySelector('input[value="send_back"]');
  back.checked = true;
  await fire(back, "change");
  assert.ok(field().disabled);
  assert.deepEqual(await resume(), { steps: { docs: { how: "send_back" } } });
}

// Issue #2535: run r1 stopped when its owner cancelled it: fix, with timeout=150m, was
// cancelled on w1, after it took 2 h 20 min there last time; lint, with timeout=30m, had
// failed its check; wait, an availability step, takes no timeout; notes had none.
const fix = {
  step: "fix", cancelled: true, peer: "w1", on: "@w1:app", movable: true, places: [],
  send_back: [], runs_if_sent_back: [], timeout_secs: 9000, timed_out: null,
  last_run: { member: "w1", took_secs: 8400, model_secs: 6000, checks_secs: 2400, attempts: 1 },
};
const lint = {
  step: "lint", peer: "w1", on: "@w1:app", movable: true, places: [], send_back: [],
  runs_if_sent_back: [], timeout_secs: 1800, timed_out: null, last_run: null,
};
const wait = {
  step: "wait", cancelled: true, peer: "w1", on: "@w1", movable: true, places: [], send_back: [],
  runs_if_sent_back: [], timeout_secs: null, takes_timeout: false, timed_out: null,
};
const notes = {
  step: "notes", cancelled: true, peer: "w1", on: "@w1:app", movable: true, places: [], send_back: [],
  runs_if_sent_back: [], timeout_secs: null, timed_out: null,
};
const stopped = {
  steps: ["fix", "lint", "wait", "notes"].map((step) => ({ step, status: step === "lint" ? "failed" : "cancelled", after: [] })),
  reused: [], runs: ["fix", "lint", "wait", "notes"], failed: [fix, lint, wait, notes],
};

async function cancelledAndFailedCases() {
  await open(stopped);
  // The cancelled step says what it took last time, and its timeout is filled in with the
  // one it ran with; so is the failed step's.
  assert.equal(fieldset("fix", "was cancelled").querySelector(".resume-last-run").textContent,
    "Last time it took 2 h 20 min on w1: 1 h 40 min of model time and 40 min of checks, in 1 attempt.");
  assert.equal(field("fix").value, "150m");
  assert.equal(field("lint").value, "30m");
  assert.equal(fieldset("lint").querySelector(".resume-last-run"), null, "its run's ledger has none");
  // A step with no timeout is offered one, empty; an availability step none.
  assert.equal(field("notes").value, "");
  assert.equal(document.getElementById("resume-timeout-notes-hint").textContent.endsWith("Leave it empty for no timeout."), true);
  assert.equal(field("wait"), null);
  // As filled in, each keeps its timeout.
  assert.deepEqual(await resume(), { steps: {} });

  // The cancelled step and the failed one each run again with the timeout typed for them.
  await open(stopped);
  await type(field("fix"), "4h");
  await type(field("lint"), "1h");
  await type(field("notes"), "45m");
  assert.deepEqual(await resume(), {
    steps: {
      fix: { how: "again", timeout: "4h" },
      lint: { how: "again", timeout: "1h" },
      notes: { how: "again", timeout: "45m" },
    },
  });
}

async function placementCases() {
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  async function start(run = preview) {
    const before = requests.length;
    let finish;
    const placements = new Promise((resolve) => { finish = resolve; });
    const body = { ...run, placements_pending: true, failed: run.failed.map(({ places, ...f }) => f) };
    answer = () => requests.at(-1).path.endsWith("/placements") ? placements : { body };
    sandbox.openResumeDialog("r1", opener);
    await settle();
    assert.ok($("#resume-loading").hidden && !$("#resume-submit").hasAttribute("aria-disabled"));
    assert.deepEqual(requests.slice(before).map((r) => [r.method, r.path]), [
      ["GET", "/api/runs/r1/resume-preview"], ["GET", "/api/runs/r1/resume-preview/placements"],
    ]);
    assert.match($('#resume-failed [role="status"]').textContent, /peers and folders/);
    assert.doesNotMatch($("#resume-failed").textContent, /no other peer/);
    assert.equal($("#resume-failed select"), null);
    return finish;
  }

  const finish = await start();
  assert.match($("#resume-lists").textContent, /Reused \(1\).*impl.*Runs \(3\).*docs.*review.*ship/);
  const back = fieldset("review").querySelector('input[value="send_back"]');
  back.checked = true;
  await fire(back, "change");
  await type($("#resume-note"), "Check this again");
  const timeout = field();
  timeout.focus();
  await type(timeout, "3h");
  const status = $('#resume-failed [role="status"]');
  finish({ body: { failed: [
    { step: "review", places: ["@w3:app"] }, { step: "docs", places: ["@w2:app"] },
  ] } });
  await settle();
  assert.equal($('#resume-failed [role="status"]'), status, "the live region that said it was checking says it is done");
  assert.equal(status.textContent, "Finished checking other peers and folders.");
  assert.equal(document.activeElement, timeout);
  assert.equal(field(), timeout);
  assert.equal(field().value, "3h");
  assert.ok(back.checked && $("#resume-on-review").disabled);
  assert.match($("#resume-lists").textContent, /Reused \(0\).*Runs \(4\)/);
  const where = $("#resume-on-docs");
  where.value = "@w2:app";
  await fire(where, "change");
  assert.match($("#resume-lists").textContent, /runs again on @w2:app/);
  assert.deepEqual(await resume(), {
    steps: { docs: { how: "again", on: "@w2:app", timeout: "3h" }, review: { how: "send_back" } },
    note: "Check this again",
  });

  const none = await start(stopped);
  assert.match($("#resume-lists").textContent, /Reused \(0\).*Runs \(4\).*fix.*lint.*wait.*notes/);
  none({ body: { failed: stopped.failed.map(({ step }) => ({ step, places: [] })) } });
  await settle();
  assert.match(fieldset("fix", "was cancelled").textContent, /no other peer or folder/);
  await fire($("#resume-cancel"), "click");

  const incomplete = await start();
  incomplete({ body: { failed: [{ step: "docs", places: ["@w2:app"] }] } });
  await settle();
  assert.match($('#resume-failed .form-error[role="alert"]').textContent, /didn't return the placement choices/);
  assert.equal($("#resume-on-docs"), null, "don't offer a partial set of placements");
  await fire($("#resume-cancel"), "click");

  const late = await start();
  const pending = requests.at(-1);
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "2h" } } });
  assert.ok(pending.signal.aborted);
  const fail = await start();
  late({ body: preview });
  await settle();
  assert.ok($('#resume-failed [role="status"]'), "an earlier reply can't settle this opening's request");
  assert.equal($("#resume-on-docs"), null);
  await type(field(), "4h");
  fail({ status: 503, body: { error: "The plan check failed." } });
  await settle();
  assert.equal($('#resume-failed [role="status"]'), null);
  assert.match($('#resume-failed .form-error[role="alert"]').textContent, /The plan check failed\./);
  assert.equal($("#resume-error").textContent, "");
  assert.equal(field().value, "4h");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "4h" } } });
}

dialogCases().then(cancelledAndFailedCases).then(placementCases).then(() => {
  console.log("ok: a step's card says what it used of its timeout, and Resume… gives each step that runs again a timeout");
}, (err) => {
  console.error(err);
  process.exit(1);
});
