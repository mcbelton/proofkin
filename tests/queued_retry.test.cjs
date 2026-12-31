// A failed step while its run goes on (#2961): its card says what happens next, from the
// step's `retry`. An automatic resume that follows says when, with no action; Try again when
// the run stops opens the Resume… dialog in queue mode, whose choices go to POST
// /api/runs/ID/queued-resume; a queued resume names the steps it waits for and what runs then,
// with Cancel retry (DELETE). A plan whose failed steps an automatic or queued resume follows
// stays out of Needs you. app.js's taskNode, resume.js's dialog and task-groups.js run on the
// small fake page of tests/fake-page.cjs, with the agent's answers played by a fake fetch.
// tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

Object.defineProperties(Element.prototype, {
  type: { get() { return this.getAttribute("type") ?? ""; }, set(v) { this.setAttribute("type", v); } },
  tagName: { get() { return this.localName.toUpperCase(); } },
  childElementCount: { get() { return this.children.length; } },
});

// ---------- the page ----------
const requests = [];
const toasts = [];
let answer = () => assert.fail("no request was expected");
const list = document.createElement("ol");
list.setAttribute("id", "task-list");
const sandbox = Object.assign(loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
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
  state: { tasks: [], runs: [], peers: [] },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1 h 15 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
  // The failed steps' cards of the plan, its run going on, as Tasks draws them.
  renderTasks: () => list.replaceChildren(...sandbox.state.tasks
    .filter((t) => t.status === "failed").map((t) => sandbox.taskNode(t, true))),
});
for (const file of ["markdown.js", "resume.js", "plan-family.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
mount(index, "dialog", 'id="resume-dialog"');
document.body.append(list, sandbox.el("dialog", { id: "run-dialog" }), sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
$("#resume-form").reset = () => {
  $("#resume-note").value = "";
};
sandbox.initResumeDialog();

// Plan 5 (#2813): close ran into its timeout after build; add still runs; cleanup was skipped
// behind close. The run is r5, which its steps' cards don't link to while it goes on: their
// retries name it.
const step = (id, name, status, more = {}) => ({
  id, plan: 5, step: name, status, provider: "copilot", target: "belton-devbox", started_ms: 1, ...more,
});
const timedOut = "cancelled: it took longer than its timeout=75m: it ran 75 min and had waited 0 s";
const retry = (kind, more = {}) => ({
  kind, run: "r5", waits_for: ["add"], mode: "again", time_factor: 2, timeout_secs: 4500, send_back: ["build"], ...more,
});
function plan(closeRetry, more = {}) {
  sandbox.state.tasks = [
    step(1, "build", "done", { finished_ms: 2 }),
    step(2, "close", "failed", { after: ["build"], finished_ms: 3, output: timedOut, retry: closeRetry, ...more.close }),
    step(3, "add", more.addStatus ?? "running"),
    step(4, "cleanup", "skipped", { after: ["close"], finished_ms: 3 }),
    ...(more.extra ?? []),
  ];
  sandbox.renderTasks();
}
const card = (id = 2) => document.getElementById(`task-${id}`);
const line = (id = 2) => card(id).querySelector(".step-retry-line");
const words = (node) => node?.textContent.replace(/\s+/g, " ").trim();
const buttons = (id = 2) => card(id).querySelectorAll(".step-retry-going button");
const group = () => sandbox.taskGroupOf(sandbox.state.tasks);
const needsCount = () => sandbox.taskGroupSplit(sandbox.taskGroupItems(sandbox.state.tasks)).needs.length;

async function automaticCases() {
  plan(retry("automatic", { automatic_n: 1, automatic_of: 2 }));
  assert.equal(words(line()), "Tries again when add ends (automatic resume 1 of 2), with twice the time");
  assert.equal(line().querySelector(".mono").textContent, "add", "the step it waits for, in code");
  assert.deepEqual(buttons(), [], "no action: it goes on by itself");
  assert.doesNotMatch(words(card()), /still going/);
  // It isn't under Needs you, and Needs you doesn't count it: the plan runs.
  assert.equal(group(), "running");
  assert.equal(needsCount(), 0);

  // Waiting for two steps, with the same time.
  plan(retry("automatic", { waits_for: ["add", "docs"], time_factor: 1, automatic_n: 2, automatic_of: 2 }),
    { extra: [step(5, "docs", "running")] });
  assert.equal(words(line()), "Tries again when add and docs end (automatic resume 2 of 2)");

  // The timeout it runs again with, as the agent says: a whole multiple of the one it timed
  // out after in words, else itself, as when 7 days cap twice 5 days.
  plan(retry("automatic", { time_factor: 1, timeout_secs: 5 * 86400, next_timeout_secs: 7 * 86400, automatic_n: 1, automatic_of: 2 }));
  assert.equal(words(line()), "Tries again when add ends (automatic resume 1 of 2), with timeout=7d");
  plan(retry("automatic", { time_factor: 1, next_timeout_secs: 13500, automatic_n: 1, automatic_of: 2 }));
  assert.equal(words(line()), "Tries again when add ends (automatic resume 1 of 2), with three times the time");

  // Another failed step that nothing follows still needs its owner.
  plan(retry("automatic", { automatic_n: 1, automatic_of: 2 }),
    { extra: [step(5, "lint", "failed", { finished_ms: 3, retry: retry("offer") })] });
  assert.equal(group(), "needs");
  assert.equal(needsCount(), 1);
  // Once the run has stopped, its card no longer says it goes on by itself.
  plan(retry("automatic", { automatic_n: 1, automatic_of: 2 }), { addStatus: "done" });
  assert.equal(group(), "needs");
}

/** The dialog's submit, the agent answering `status` with `body`: what the page sent. */
async function queue(status = 200, body = { message: "Queued." }) {
  answer = () => ({ status, body });
  const before = requests.length;
  await fire($("#resume-form"), "submit");
  assert.equal(requests.length, before + 1, "one request");
  const { method, path: url, body: sent } = requests.at(-1);
  assert.deepEqual([method, url], ["POST", "/api/runs/r5/queued-resume"]);
  return JSON.parse(sent);
}

async function offerCases() {
  plan(retry("offer"));
  assert.equal(words(line()), "The run goes on while add runs");
  const [offer] = buttons();
  assert.equal(offer.textContent, "Try again when the run stops");
  assert.ok(offer.getAttribute("aria-label").startsWith(offer.textContent), "its name starts with its words");
  assert.equal(offer.getAttribute("type"), "button");
  // It needs its owner: under Needs you, and counted there.
  assert.equal(group(), "needs");
  assert.equal(needsCount(), 1);

  // It opens the Resume… dialog to queue a resume: the step, how it goes on, and for a step
  // its timeout cancelled, twice the time.
  offer.focus();
  await fire(offer, "click");
  const dialog = $("#resume-dialog");
  assert.ok(dialog.open);
  assert.equal($("#resume-h").textContent, "Try again when plan 5's run stops");
  assert.match($("#resume-intro").textContent, /as soon as its last running step ends/);
  assert.ok(!$("#resume-intro").hidden);
  assert.ok($("#resume-lists").hidden);
  assert.ok($("#resume-note-field").hidden);
  assert.equal($("#resume-submit").textContent, "Queue retry");
  assert.ok($("#resume-loading").hidden);
  assert.equal($("#resume-failed").querySelector("legend").textContent, "Step close failed");
  assert.equal($("#resume-queue-step"), null, "one failed step: no step to pick");
  assert.equal($("#resume-queue-over"), null, "no work of it to start over without");
  const radios = $("#resume-failed").querySelectorAll('input[type="radio"]');
  assert.deepEqual(radios.map((r) => [r.value, r.checked]), [["again", true], ["send_back", false]]);
  assert.equal(document.activeElement, radios[0], "the first choice has the focus");
  const time = $("#resume-queue-time");
  assert.equal(time.value, "2");
  assert.equal(document.getElementById(time.getAttribute("aria-describedby")).className, "muted small");
  // As chosen: it runs again, with twice the time. Its card then says it is queued, and the
  // focus goes to its Cancel retry.
  assert.deepEqual(await queue(), { steps: { close: { how: "again", timeout: "150m" } } });
  assert.ok(!dialog.open);
  assert.equal(toasts.at(-1), "Queued.");
  assert.equal(words(line()), "Queued: tries again when add ends, with twice the time");
  assert.equal(document.activeElement, buttons()[0]);
  assert.equal(document.activeElement.textContent, "Cancel retry");

  // More time, or its work sent back, which takes none: the time is off while that is chosen.
  plan(retry("offer"));
  await fire(buttons()[0], "click");
  $("#resume-queue-time").value = "3";
  await fire($("#resume-queue-time"), "change");
  assert.deepEqual(await queue(), { steps: { close: { how: "again", timeout: "225m" } } });
  plan(retry("offer"));
  await fire(buttons()[0], "click");
  const back = $("#resume-failed").querySelector('input[value="send_back"]');
  back.checked = true;
  await fire(back, "change");
  assert.ok($("#resume-queue-time").disabled);
  assert.deepEqual(await queue(), { steps: { close: { how: "send_back" } } });
  assert.equal(words(line()), "Queued: sends its work back when add ends");

  // The same time is the timeout it timed out after, said, not the plan's, which an automatic
  // resume may have raised it from.
  plan(retry("offer"));
  await fire(buttons()[0], "click");
  $("#resume-queue-time").value = "1";
  await fire($("#resume-queue-time"), "change");
  assert.deepEqual(await queue(), { steps: { close: { how: "again", timeout: "75m" } } });
  assert.equal(words(line()), "Queued: tries again when add ends");

  // Its work can't be sent back where no model step before it made work: it only runs again.
  plan(retry("offer", { send_back: undefined }));
  await fire(buttons()[0], "click");
  assert.deepEqual($("#resume-failed").querySelectorAll('input[type="radio"]'), []);
  assert.ok($("#resume-queue-time"));
  assert.deepEqual(await queue(), { steps: { close: { how: "again", timeout: "150m" } } });

  // A step with work its timeout cut short (#4837) goes on from it, unless it is to start over.
  const openKept = async (more = {}) => {
    plan(retry("offer", { now: true, kept: true, ...more }));
    await fire(buttons().find((b) => b.textContent === "Try again when the run stops"), "click");
    return $("#resume-queue-over");
  };
  const tick = (input) => {
    input.checked = true;
    return fire(input, "change");
  };
  const again = { steps: { close: { how: "again", timeout: "150m" } } };
  let over = await openKept();
  assert.equal(over.checked, false);
  assert.ok(over.getAttribute("aria-label").startsWith(over.closest("label").textContent));
  assert.match($(`#${over.getAttribute("aria-describedby")}`).textContent, /^Otherwise it goes on from the work/);
  assert.deepEqual(await queue(), again);
  for (const more of [{}, { send_back: undefined }]) {
    await tick(await openKept(more));
    assert.deepEqual(await queue(), { ...again, start_over: ["close"] });
  }
  // Its work sent back, it does it anew: that choice waits for Run it again.
  over = await openKept();
  await tick(over);
  await tick($("#resume-failed").querySelector('input[value="send_back"]'));
  assert.ok(over.disabled);
  assert.deepEqual(await queue(), { steps: { close: { how: "send_back" } } });
  // Resumed from it, a step whose checks failed since has it still, though it can't be tried
  // again now.
  await tick(await openKept({ now: undefined, time_factor: 1, timeout_secs: undefined, send_back: undefined }));
  assert.deepEqual(await queue(), { steps: { close: { how: "again" } }, start_over: ["close"] });

  // The agent refuses: its words show in the dialog, which stays open with the choices made.
  plan(retry("offer"));
  await fire(buttons()[0], "click");
  $("#resume-queue-time").value = "4";
  await fire($("#resume-queue-time"), "change");
  assert.deepEqual(await queue(409, { error: "run r5 has stopped: resume it instead" }), { steps: { close: { how: "again", timeout: "5h" } } });
  assert.ok($("#resume-dialog").open);
  assert.equal($("#resume-error").textContent, "run r5 has stopped: resume it instead");
  assert.equal($("#resume-submit").textContent, "Queue retry");
  assert.equal($("#resume-queue-time").value, "4");
  assert.equal(sandbox.state.tasks[1].retry.kind, "offer");
  await fire($("#resume-cancel"), "click");
  assert.ok(!$("#resume-dialog").open);

  // Two failed steps offer it: the step is picked, and a step not its timeout cancelled, with
  // no step before it, only runs again, with the time it had.
  plan(retry("offer"), { extra: [step(5, "lint", "failed", { finished_ms: 3, retry: retry("offer", { time_factor: 1, timeout_secs: undefined, send_back: undefined }) })] });
  await fire(buttons()[0], "click");
  const pick = $("#resume-queue-step");
  assert.deepEqual(pick.querySelectorAll("option").map((o) => o.value), ["close", "lint"]);
  assert.equal(pick.value, "close");
  pick.value = "lint";
  await fire(pick, "change");
  assert.equal($("#resume-failed").querySelector("legend").textContent, "Step lint failed");
  assert.equal($("#resume-queue-time"), null);
  assert.deepEqual($("#resume-failed").querySelectorAll('input[type="radio"]'), []);
  assert.deepEqual(await queue(), { steps: { lint: { how: "again" } } });

  // Switching back to a stopped run reads its own preview.
  answer = () => ({ body: { steps: [], reused: [], runs: [], failed: [] } });
  await sandbox.openResumeDialog("r4", null);
  assert.deepEqual([requests.at(-1).method, requests.at(-1).path], ["GET", "/api/runs/r4/resume-preview"]);
  assert.equal($("#resume-submit").textContent, "Resume run");
  assert.equal($("#resume-h").textContent, "Resume run r4");
  assert.match($("#resume-intro").textContent, /^A new run of the same plan\./);
  $("#resume-dialog").close();
}

async function queuedCases() {
  plan(retry("queued"));
  assert.equal(words(line()), "Queued: tries again when add ends, with twice the time");
  // A queued retry follows it: not under Needs you, nor counted there.
  assert.equal(group(), "running");
  assert.equal(needsCount(), 0);
  const [cancel] = buttons();
  assert.equal(cancel.textContent, "Cancel retry");
  assert.equal(cancel.getAttribute("aria-label"), "Cancel retry of step close");
  // Cancel retry asks the agent to drop it; busy meanwhile, it keeps its focus.
  let send;
  answer = () => ({ status: 200, body: {} });
  const fetchBefore = sandbox.fetch;
  sandbox.fetch = (p, options = {}) => new Promise((resolve) => {
    send = () => resolve(fetchBefore(p, options));
  });
  cancel.focus();
  const cancelling = fire(cancel, "click");
  const busy = buttons()[0];
  assert.equal(busy.textContent, "Cancelling…");
  assert.equal(busy.getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement, busy);
  await new Promise((resolve) => setImmediate(resolve));
  send();
  await cancelling;
  sandbox.fetch = fetchBefore;
  assert.deepEqual([requests.at(-1).method, requests.at(-1).path], ["DELETE", "/api/runs/r5/queued-resume"]);
  assert.equal(words(line()), "The run goes on while add runs");
  assert.equal(buttons()[0].textContent, "Try again when the run stops");
  assert.equal(group(), "needs");

  // The agent refuses: its words show on the card, and it stays queued.
  plan(retry("queued", { mode: "send_back", time_factor: 1 }));
  answer = () => ({ status: 409, body: { error: "the run has resumed already" } });
  await fire(buttons()[0], "click");
  assert.equal(card().querySelector(".step-retry-going .form-error").textContent, "the run has resumed already");
  assert.equal(words(line()), "Queued: sends its work back when add ends");

  // An older agent says nothing of it: the card says the run is still going, as before.
  plan(undefined);
  assert.equal(card().querySelector(".step-retry-line"), null);
  assert.match(words(card()), /The run is still going\. You can try again once it stops\./);
  assert.equal(group(), "needs");
}

automaticCases().then(offerCases).then(queuedCases).then(() => {
  console.log("ok: a failed step whose run goes on says what happens next, queues or cancels a retry, and leaves Needs you while one follows");
}, (err) => {
  console.error(err);
  process.exit(1);
});
