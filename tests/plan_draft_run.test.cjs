// A draft under way in the plan editor's Describe view (#4403), run in node: `node
// tests/plan_draft_run.test.cjs <section>` prints "ok: <section>", and without a section it runs
// them all. Describe loads from ui/index.html on the small fake page of tests/fake-page.cjs, with
// app.js's own functions, its Model and Reasoning lists (ui/models.js), a fake agent that holds
// each draft until the case answers it, and a fake clock. tests/models.test.cjs runs this file, so
// CI does with ui::task_forms_offer_the_models_and_levels_the_worker_allows.
// - `defaults`: Model and Reasoning start on plan drafting's own defaults, which the request
//   leaves out, each provider on its own ones; what the owner picks is sent; without the defaults, drafting works as before;
//   Draft plan waits for them, and they are read again when the allowed models or efforts change;
// - `images`: whether images can go is asked of the model the draft runs on, drafting's default too;
// - `elapsed`: how long the draft has run, each second, with how long drafts at its effort usually
//   take when the agent knows, outside any live region; it ends with the draft;
// - `stop`: Stop cancels the draft by its id and ends its request; the editor and the form keep
//   their text, and a late answer changes nothing, not even while the next draft runs;
// - `failures`: a Stop that fails, or that reaches the agent before the draft does, keeps the draft
//   running; the agent's 504 shows as it is, and so does its warning on a plan whose last try it
//   ended; a draft stopped elsewhere (409, cancelled) is no error.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice, statement } = require("./app-loader.cjs");
const { Element, Node, document, body, $, fire, mount, newEvent } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const tick = () => new Promise((resolve) => setImmediate(resolve));
const GOAL = "Export the orders as CSV";
const MINE = "core @w1:app My own plan, being edited\n";
const PLAN = "core @w1:app verify=test Change src/export.rs: write the orders as CSV\n";
const DRAFTED = { plan: PLAN, problems: [], provider: "copilot", model: "opus", effort: "high", tries: 1 };
const EFFORTS = ["low", "medium", "high", "max"];
/// This agent: its own default for tasks (gpt at max) isn't plan drafting's.
const ME = {
  providers: ["copilot"], models: { copilot: { default: "gpt", effort: "max" } },
  offers: { copilot: [{ id: "gpt", efforts: EFFORTS }, { id: "opus", efforts: EFFORTS }, { id: "mini", efforts: ["low", "medium"] }] },
};
const DEFAULTS = {
  model: "opus", effort: "high",
  usual: [{ effort: "high", from_secs: 118, to_secs: 305, drafts: 9 }, { effort: "low", from_secs: 12, to_secs: 40, drafts: 5 }],
};

/// Describe on the fake page. `clock.pass(ms)` moves the time and runs the timers due;
/// `drafts` are the drafts asked for, each held until `reply(status, body)`; `cancels` the ids
/// Stop sent, each answered by `cancel`.
async function describeView({ defaults = DEFAULTS, plan = "", me = ME, images = null } = {}) {
  body.replaceChildren();
  document.activeElement = body;
  mount(index, "form", 'class="plan-describe" id="plan-describe"');
  const editor = document.createElement("textarea");
  editor.id = "plan-editor-text";
  editor.value = plan;
  body.append(editor);
  const clock = { now: 1_000_000, timers: new Map(), next: 1 };
  clock.pass = (ms) => {
    for (const end = clock.now + ms; ;) {
      const due = [...clock.timers.values()].filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
      if (!due) {
        clock.now = end;
        return;
      }
      clock.now = due.at;
      due.at += due.every;
      due.fn();
    }
  };
  const page = { clock, editor, drafts: [], cancels: [], toasts: [], reads: 0, defaults: async () => defaults, cancel: async () => ({ cancelled: true }) };
  const sandbox = {
    document, Node, HTMLElement: Element, console, setTimeout, clearTimeout,
    Date: class extends Date {
      static now() {
        return clock.now;
      }
    },
    setInterval: (fn, every) => {
      clock.timers.set(clock.next, { fn, every, at: clock.now + every });
      return clock.next++;
    },
    clearInterval: (id) => clock.timers.delete(id),
    Event: function Event(type) {
      return newEvent(type);
    },
    state: { me, playbook: null },
  };
  vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(path.join(ui, "models.js"), "utf8"), sandbox, { filename: "models.js" });
  loadApp(sandbox, ...["let tracker = null;", "let planDrafting", "const draftModelPicker", "let draftListState", "let draftTree"].map(statement),
    slice('$("#plan-describe").addEventListener("submit"', '$("#plan-draft-cancel")'),
    '$("#plan-draft-provider").addEventListener("change", renderPlanDraftModels);');
  const failed = (status, answered) => Object.assign(new Error(answered.error), { status, body: answered });
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const at = `${options.method ?? "GET"} ${url}`;
      if (at === "GET /api/plans/draft") return { providers: me.providers.map((provider) => ({ provider })), tracker: null, github_signed_in: false };
      if (at === "GET /api/plans/draft/defaults") {
        page.reads += 1;
        if (!defaults) throw failed(404, { error: "not found" });
        return page.defaults();
      }
      if (at === "POST /api/plans/draft/cancel") {
        const { id } = JSON.parse(options.body);
        page.cancels.push(id);
        return page.cancel(id);
      }
      assert.equal(at, "POST /api/plans/draft");
      const { id, ...asked } = JSON.parse(options.body);
      return new Promise((resolve, reject) => page.drafts.push({
        id, asked, signal: options.signal,
        reply: async (status, answered) => {
          if (status === 200) resolve(answered);
          else reject(failed(status, answered));
          await tick();
        },
      }));
    },
    toast: (text) => page.toasts.push(text),
    confirmDialog: async () => true,
    planDraftImages: () => images, showPlanDraftOffers() {},
    planBuilder: { view: () => "text", setView() {} },
  });
  vm.runInContext(fs.readFileSync(path.join(ui, "plan-text.js"), "utf8"), sandbox, { filename: "plan-text.js" });
  page.sandbox = sandbox;
  /// This agent's settings changed: what the `me` event does to Describe (ui/app/70-live.js).
  page.live = async (next) => {
    sandbox.state.me = next;
    sandbox.renderPlanDraftModels();
    await tick();
  };
  await sandbox.showPlanDescribe();
  $("#plan-draft-goal").value = GOAL;
  /// Presses Draft plan; the draft runs until the case answers it.
  page.draft = async () => {
    fire($("#plan-describe"), "submit");
    await tick();
    return page.drafts.at(-1);
  };
  page.stop = async () => {
    $("#plan-draft-stop").focus();
    fire($("#plan-draft-stop"), "click");
    await tick();
  };
  page.pick = (list, value) => {
    $(`#plan-draft-${list}`).value = value;
    return fire($(`#plan-draft-${list}`), "change");
  };
  return page;
}

const elapsed = () => $("#plan-draft-elapsed").textContent;
const status = () => $("#plan-draft-status").textContent;
const error = () => $("#plan-draft-error").textContent;
const options = (list) => $(`#plan-draft-${list}`).querySelectorAll("option").map((o) => o.textContent);
/// Describe as while a draft runs, or not: Stop with the time, and Draft plan busy.
function assertRunning(running) {
  const submit = $("#plan-draft-submit");
  assert.deepEqual([$("#plan-draft-running").hidden, submit.textContent, submit.hasAttribute("data-busy"), submit.disabled],
    running ? [false, "Drafting…", true, false] : [true, "Draft plan", false, false]);
}

async function defaultsCases() {
  let page = await describeView();
  assert.deepEqual(options("model"), ["opus (drafting default)", "gpt", "mini", "Another model…"]);
  assert.deepEqual(options("effort"), ["high (drafting default)", "low", "medium", "max"]);
  let draft = await page.draft();
  assert.deepEqual(draft.asked, { goal: GOAL, provider: "copilot" }, "the defaults aren't sent");
  assert.ok(draft.id);
  await draft.reply(200, DRAFTED);
  assert.equal(page.editor.value, PLAN);

  await page.pick("effort", "low");
  draft = await page.draft();
  assert.equal(draft.asked.effort, "low");
  assert.equal(draft.asked.model, undefined);
  assert.notEqual(draft.id, page.drafts[0].id, "each draft has its own id");
  await draft.reply(200, DRAFTED);

  // A model that doesn't take the default level says which it runs at.
  await page.pick("effort", "");
  await page.pick("model", "mini");
  assert.equal(options("effort")[0], "medium (nearest to the drafting default, high)");
  draft = await page.draft();
  assert.deepEqual([draft.asked.model, draft.asked.effort], ["mini", undefined]);
  await draft.reply(200, DRAFTED);

  // Another provider starts on its own: the model saved for Copilot isn't Claude's default.
  page = await describeView({
    me: { ...ME, providers: ["copilot", "claude"], models: { ...ME.models, claude: { default: "sonnet", efforts: ["low", "medium"] } } },
    defaults: { ...DEFAULTS, providers: [
      { provider: "copilot", model: "opus", effort: "high" }, { provider: "claude", model: null, effort: "medium" },
    ] },
  });
  assert.equal(options("model")[0], "opus (drafting default)");
  await page.pick("provider", "claude");
  assert.deepEqual([options("model")[0], options("effort")[0]], ["sonnet (drafting default)", "medium (drafting default)"]);
  draft = await page.draft();
  assert.deepEqual(draft.asked, { goal: GOAL, provider: "claude" });
  await draft.reply(200, { ...DRAFTED, provider: "claude" });

  // Without the defaults (they can't be read), the lists name the agent's own, with no error.
  page = await describeView({ defaults: null });
  assert.deepEqual([options("model")[0], options("effort")[0], error()], ["gpt (default)", "max (this agent's default)", ""]);
  draft = await page.draft();
  assert.equal(elapsed(), "Drafting for 0 s");
  await draft.reply(200, DRAFTED);

  // The agent's options answer first: Draft plan waits for the defaults.
  page = await describeView();
  let answer;
  page.defaults = () => new Promise((resolve) => { answer = resolve; });
  const opened = page.sandbox.showPlanDescribe();
  await tick();
  assert.equal($("#plan-draft-submit").disabled, true);
  answer({ ...DEFAULTS, effort: "low" });
  await opened;
  assert.deepEqual([$("#plan-draft-submit").disabled, options("effort")[0]], [false, "low (drafting default)"]);

  // The owner allows other efforts: the defaults are read again, and a late answer for the
  // settings before doesn't count.
  page = await describeView();
  await page.live({ ...ME });
  assert.equal(page.reads, 1, "nothing they depend on changed");
  const answers = [];
  page.defaults = () => new Promise((resolve) => answers.push(resolve));
  const allow = (...efforts) => ({ ...ME, models: { copilot: { ...ME.models.copilot, efforts } } });
  await page.live(allow("low", "medium"));
  await page.live(allow("low"));
  assert.equal(page.reads, 3);
  answers[1]({ ...DEFAULTS, effort: "low" });
  await tick();
  answers[0]({ ...DEFAULTS, effort: "medium" });
  await tick();
  assert.deepEqual([options("effort"), page.reads], [["low (drafting default)"], 3]);
  draft = await page.draft();
  assert.equal(elapsed(), "Drafting for 0 s · at low this usually takes 12 to 40 seconds");
  await draft.reply(200, DRAFTED);
}

async function imagesCases() {
  const asked = [];
  const images = {
    ask: (query) => asked.push(query), blocked: () => "", payload: () => [], attachments: () => null,
    attachedItems: () => [], disable() {}, sent() {},
  };
  const claude = { provider: "claude", model: null, effort: "high" };
  const page = await describeView({
    images, me: { ...ME, providers: ["copilot", "claude"] },
    defaults: { ...DEFAULTS, providers: [{ provider: "copilot", model: "opus", effort: "high" }, claude] },
  });
  const assertAsked = (choice) => assert.equal(asked.at(-1), `target=local&provider=${choice}`);
  assertAsked("copilot&model=opus");
  const draft = await page.draft();
  assert.equal(draft.asked.model, undefined, "the draft still leaves the default out");
  await draft.reply(200, DRAFTED);
  await page.pick("model", "mini");
  page.sandbox.syncPlanDraftImages();
  assertAsked("copilot&model=mini");
  await page.pick("model", "");

  // The saved model is no longer allowed: the agent's own default drafts.
  page.defaults = async () => ({ ...DEFAULTS, model: null, providers: [{ provider: "copilot", model: null, effort: "high" }, claude] });
  await page.live({ ...page.sandbox.state.me, models: { copilot: { ...ME.models.copilot, allowed: ["gpt"] } } });
  assertAsked("copilot");
}

async function elapsedCases() {
  const page = await describeView();
  const { clock } = page;
  assertRunning(false);
  let draft = await page.draft();
  assertRunning(true);
  const usual = " · at high this usually takes 2 to 5 minutes";
  assert.equal(elapsed(), `Drafting for 0 s${usual}`);
  const said = status();
  assert.match(said, /writing the plan/);
  clock.pass(1000);
  assert.equal(elapsed(), `Drafting for 1 s${usual}`);
  clock.pass(58_000);
  assert.equal(elapsed(), `Drafting for 59 s${usual}`);
  clock.pass(71_000);
  assert.equal(elapsed(), `Drafting for 2 min 10 s${usual}`);
  // A screen reader hears the status, never the time.
  assert.equal(status(), said);
  for (let n = $("#plan-draft-elapsed"); n instanceof Element; n = n.parentNode) {
    assert.deepEqual([n.getAttribute("aria-live"), n.getAttribute("role")], [null, null]);
  }
  await draft.reply(200, DRAFTED);
  assertRunning(false);
  assert.deepEqual([elapsed(), status(), clock.timers.size], ["", "", 0], "the timer ends with the draft");

  // The usual time is that of the effort the draft runs at.
  await page.pick("effort", "low");
  draft = await page.draft();
  assert.equal(elapsed(), "Drafting for 0 s · at low this usually takes 12 to 40 seconds");
  await draft.reply(400, { error: "busy" });
  assert.deepEqual([error(), clock.timers.size], ["busy", 0], "and when it fails");
  await page.pick("effort", "max");
  draft = await page.draft();
  clock.pass(65_000);
  assert.equal(elapsed(), "Drafting for 1 min 5 s", "no usual time is known at max");
  await draft.reply(200, DRAFTED);
}

async function stopCases() {
  const page = await describeView({ plan: MINE });
  const note = $("#plan-draft-note");
  note.value = "Add tests";
  const first = await page.draft();
  page.clock.pass(3000);
  await page.stop();
  assert.deepEqual(page.cancels, [first.id]);
  assert.equal(first.signal.aborted, true, "the page's request ends");
  assertRunning(false);
  assert.equal(page.clock.timers.size, 0);
  assert.match(status(), /^Drafting stopped\./);
  assert.deepEqual([page.editor.value, note.value, $("#plan-draft-goal").value, error()], [MINE, "Add tests", GOAL, ""]);
  assert.equal(document.activeElement, note, "on the field to go on from");

  // A new draft starts at once; the stopped one's late answer changes neither it nor the editor.
  const second = await page.draft();
  page.clock.pass(2000);
  await first.reply(200, DRAFTED);
  assertRunning(true);
  assert.deepEqual([page.editor.value, note.value, page.toasts], [MINE, "Add tests", []]);
  page.clock.pass(1000);
  assert.match(elapsed(), /^Drafting for 3 s/);
  await second.reply(200, DRAFTED);
  assert.equal(page.editor.value, PLAN);

  // The draft's answer that comes while Stop is under way doesn't count once it stopped.
  page.editor.value = MINE;
  note.value = "Add docs";
  let cancelled;
  page.cancel = () => new Promise((resolve) => { cancelled = resolve; });
  const third = await page.draft();
  await page.stop();
  assert.equal($("#plan-draft-stop").textContent, "Stopping…");
  await third.reply(200, DRAFTED);
  assertRunning(true);
  cancelled({ cancelled: false });
  await tick();
  assertRunning(false);
  assert.equal(page.editor.value, MINE);
  assert.match(status(), /^Drafting stopped: the agent no longer had this draft\./);
  assert.equal($("#plan-draft-stop").textContent, "Stop");
}

async function failuresCases() {
  const page = await describeView({ plan: MINE });
  const note = $("#plan-draft-note");
  note.value = "Add tests";
  // Stop fails: the draft goes on, shown as running, and its answer counts.
  page.cancel = async () => { throw new Error("Can't reach this agent"); };
  let draft = await page.draft();
  await page.stop();
  assertRunning(true);
  assert.equal(error(), "Couldn't stop the draft, so it is still running: Can't reach this agent");
  assert.equal(draft.signal.aborted, false);
  page.clock.pass(5000);
  assert.match(elapsed(), /^Drafting for 5 s/);
  assert.equal($("#plan-draft-stop").textContent, "Stop", "to try again");
  await draft.reply(200, DRAFTED);
  assertRunning(false);
  assert.deepEqual([page.editor.value, error()], [PLAN, ""]);

  // Stop reaches the agent before the draft does: the draft may still start, so it stays shown
  // as running, and Stop works again.
  page.editor.value = MINE;
  note.value = "Add tests";
  page.cancel = async () => ({ cancelled: false });
  draft = await page.draft();
  await page.stop();
  assertRunning(true);
  assert.equal(draft.signal.aborted, false);
  assert.match(error(), /isn't stopped\. Press Stop again\.$/);
  assert.equal($("#plan-draft-stop").textContent, "Stop");
  page.cancel = async () => ({ cancelled: true });
  await page.stop();
  assertRunning(false);
  assert.deepEqual([page.cancels.slice(-2), draft.signal.aborted, error()], [[draft.id, draft.id], true, ""]);
  assert.deepEqual([page.editor.value, note.value], [MINE, "Add tests"]);

  // The agent's own bound: its words, as they are.
  const bound = "The model didn't finish within 20 minutes at high reasoning. Try a lower reasoning level, or a shorter goal.";
  draft = await page.draft();
  page.clock.pass(20 * 60_000);
  await draft.reply(504, { error: bound });
  assertRunning(false);
  assert.deepEqual([error(), page.editor.value, note.value, page.clock.timers.size], [bound, MINE, "Add tests", 0]);

  // A try past the bound after another wrote a plan: the plan, and the agent's warning.
  const message = "The draft's last try ran past its 20 minutes and was stopped";
  draft = await page.draft();
  await draft.reply(200, { ...DRAFTED, tries: 2, problems: [{ step: null, code: "draft_cut_off", error: false, message }] });
  assert.equal(page.editor.value, PLAN);
  assert.equal(page.toasts.at(-1), `Drafted in 2 tries: review the plan, then run it. ${message}.`);
  page.editor.value = MINE;
  note.value = "Add tests";

  // Stopped from another page.
  draft = await page.draft();
  await draft.reply(409, { error: "the draft was stopped", cancelled: true });
  assertRunning(false);
  assert.deepEqual([error(), page.editor.value], ["", MINE]);
  assert.match(status(), /^Drafting stopped\./);
}

const sections = { defaults: defaultsCases, images: imagesCases, elapsed: elapsedCases, stop: stopCases, failures: failuresCases };
(async () => {
  const asked = process.argv[2];
  assert.ok(!asked || sections[asked], `no section ${asked}`);
  for (const name of asked ? [asked] : Object.keys(sections)) {
    await sections[name]();
    console.log(`ok: ${name}`);
  }
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
