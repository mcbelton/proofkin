// Cases for resuming a plan run that stopped (ui/resume.js): what the Resume… dialog lists as
// reused and run as each failed step goes on, the request it sends, and when a plan's card in
// Tasks and the evidence run dialog offer Resume… or link the runs. And, in the dialog itself on
// the fake page of tests/fake-page.cjs, the work each step goes on from and its Start over
// instead (#4837). tests/ui.rs runs this with node.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const code = fs.readFileSync(path.join(__dirname, "..", "ui", "resume.js"), "utf8");
const { resumeLists, resumeAsk, resumeSendsBack, resumeSendBackText, resumeOnlyAgainText, resumeStaysText, resumeOffer, resumeRunState, resumeKeptText } =
  vm.runInThisContext(`${code}\n;({ resumeLists, resumeAsk, resumeSendsBack, resumeSendBackText, resumeOnlyAgainText, resumeStaysText, resumeOffer, resumeRunState, resumeKeptText })`);

// A run where design, impl and docs finished, the review failed and ship didn't run, as
// GET /api/runs/ID/resume-preview says (src/resume.rs Resumed::preview). The review builds on
// impl's committed work, so it can send it back: impl is done again, and docs and the
// review, which run after it, run again.
const review = {
  step: "review", peer: "worker", on: "@worker:app", send_back: ["impl"],
  runs_if_sent_back: ["impl", "docs", "review", "ship"], movable: true, places: ["@other:app", "#crew:app"],
};
const preview = {
  steps: [
    { step: "design", status: "done", after: [] },
    { step: "impl", status: "done", after: ["design"] },
    { step: "docs", status: "done", after: ["impl"] },
    { step: "review", status: "failed", after: ["impl", "docs"] },
    { step: "ship", status: "skipped", after: ["review"] },
  ],
  reused: ["design", "impl", "docs"],
  runs: ["review", "ship"],
  failed: [review],
};
const back = { review: { how: "send_back" } };

// Run it again, the default: the finished steps are reused, the failed and skipped ones run.
assert.deepStrictEqual(resumeLists(preview), {
  reused: ["design", "impl", "docs"],
  runs: [{ step: "review", why: "failed: runs again" }, { step: "ship", why: "didn't run" }],
});
assert.deepStrictEqual(resumeLists(preview, { review: { how: "again", on: "@other:app" } }).runs[0],
  { step: "review", why: "failed: runs again on @other:app" });
assert.deepStrictEqual(resumeLists(preview, { review: { how: "again", on: "@worker:app" } }).runs[0],
  { step: "review", why: "failed: runs again" }, "where it ran");
// Send its work back: the lists follow, impl is done again and the steps after it run.
assert.deepStrictEqual(resumeLists(preview, back), {
  reused: ["design"],
  runs: [
    { step: "impl", why: "done again from its earlier work, told what review found" },
    { step: "docs", why: "runs again after impl" },
    { step: "review", why: "failed: runs again on the new work" },
    { step: "ship", why: "didn't run" },
  ],
});
assert.strictEqual(resumeSendBackText(preview, review),
  "Step impl is done again first, from its earlier work, told what review found, with your note if you add one; "
  + "then docs and review run again on the new work.");
const two = { ...review, send_back: ["design", "impl"], runs_if_sent_back: ["design", "impl", "docs", "review", "ship"] };
assert.strictEqual(resumeSendBackText({ ...preview, failed: [two] }, two),
  "Steps design and impl are done again first, each from its own earlier work, told what review found, with your note if you add one; "
  + "then docs and review run again on the new work.");
assert.deepStrictEqual(resumeLists({ ...preview, failed: [two] }, back).reused, []);

// The request: a step that runs again where it ran isn't named; the note goes only with
// work sent back, as only the steps done again are told it.
assert.deepStrictEqual(resumeAsk(preview), { steps: {} });
assert.deepStrictEqual(resumeAsk(preview, { review: { how: "again", on: "" } }, "a note"), { steps: {} });
assert.deepStrictEqual(resumeAsk(preview, { review: { how: "again", on: "@worker:app" } }), { steps: {} });
assert.deepStrictEqual(resumeAsk(preview, { review: { how: "again", on: "#crew:app" } }),
  { steps: { review: { how: "again", on: "#crew:app" } } });
assert.deepStrictEqual(resumeAsk(preview, back, "  Keep the public API.  "),
  { steps: { review: { how: "send_back" } }, note: "Keep the public API." });
assert.deepStrictEqual(resumeAsk(preview, back, "   "), { steps: { review: { how: "send_back" } } });
assert.deepStrictEqual(resumeAsk(preview, { review: { how: "send_back", on: "@other:app" } }),
  { steps: { review: { how: "send_back" } } }, "sent back, it runs where it ran");
assert.strictEqual(resumeSendsBack(preview, back), true);
assert.strictEqual(resumeSendsBack(preview), false);

// A failed step with no model work before it, or that never reached a peer, only runs
// again: asking to send it back sends nothing back. One that isn't a model or team step
// runs where it ran.
const check = {
  step: "check", peer: null, on: "@worker:app", send_back: [], runs_if_sent_back: [], movable: false, places: [],
};
const alone = { steps: [{ step: "check", status: "failed", after: [] }], reused: [], runs: ["check"], failed: [check] };
assert.deepStrictEqual(resumeAsk(alone, { check: { how: "send_back" } }), { steps: {} });
assert.deepStrictEqual(resumeLists(alone, { check: { how: "send_back" } }),
  { reused: [], runs: [{ step: "check", why: "failed: runs again" }] });
assert.deepStrictEqual(resumeAsk(alone, { check: { how: "again", on: "@other:app" } }), { steps: {} }, "not movable");
assert.strictEqual(resumeOnlyAgainText(check), "It runs again: it never reached a peer, so it found nothing in the work before it.");
assert.strictEqual(resumeOnlyAgainText({ ...check, peer: "worker" }), "It runs again: no model step before it made work it could send back.");
assert.strictEqual(resumeStaysText(check), "It runs on @worker:app again: only a model or team step runs elsewhere.");
assert.strictEqual(resumeStaysText({ ...check, movable: true }),
  "It runs on @worker:app again: no other peer or folder passes the plan check for it now.");

assert.deepStrictEqual(resumeLists({
  steps: [{ step: "first", status: "done" }, { step: "second", status: "cancelled" }],
  reused: ["first"], runs: ["second"], failed: [],
}), { reused: ["first"], runs: [{ step: "second", why: "cancelled: runs again" }] });

// A plan's card in Tasks: Resume… once its run ended with a step failed, cancelled or not
// run; while a run resuming it goes, it says so; once that one ended, it links it.
const step = (s, status, more = {}) => ({ plan: 1, step: s, status, run: "r1", ...more });
const stopped = [step("impl", "done"), step("review", "failed"), step("ship", "skipped")];
assert.deepStrictEqual(resumeOffer(stopped, stopped, []),
  { runId: "r1", resumes: null, resumedBy: null, going: false, offer: true });
assert.strictEqual(resumeOffer([step("a", "done"), step("b", "cancelled")], [], []).offer, true);
assert.strictEqual(resumeOffer([step("a", "done"), step("b", "done")], [], []).offer, false, "every step done");
assert.strictEqual(resumeOffer([step("a", "failed"), step("b", "waiting")], [], []).offer, false, "still going");
assert.strictEqual(resumeOffer([step("a", "failed", { run: undefined })], [], []).offer, false, "no saved run");
assert.strictEqual(resumeOffer([step("a", "failed", { for_peer: "lead" })], [], []).offer, false, "a peer's team run");
const resuming = [
  { plan: 9, step: "impl", status: "done", resumes: "r1" },
  { plan: 9, step: "review", status: "running", resumes: "r1" },
];
assert.deepStrictEqual(resumeOffer(stopped, [...stopped, ...resuming], []),
  { runId: "r1", resumes: null, resumedBy: null, going: true, offer: false });
const resumed = resuming.map((t) => ({ ...t, status: "done", run: "r2" }));
assert.deepStrictEqual(resumeOffer(stopped, [...stopped, ...resumed], []),
  { runId: "r1", resumes: null, resumedBy: "r2", going: false, offer: false });
// The new run's card links the run it resumes; its tasks don't resume it.
assert.deepStrictEqual(resumeOffer(resumed, [...stopped, ...resumed], []),
  { runId: "r2", resumes: "r1", resumedBy: null, going: false, offer: false });
// Resumed from the terminal, or its tasks cleared: the evidence runs say which run, newest first.
assert.strictEqual(resumeOffer(stopped, stopped, [{ id: "r1", resumed_by: ["r3", "r2"] }]).resumedBy, "r3");
assert.strictEqual(resumeOffer(stopped, stopped, [{ id: "r1", resumed_by: [] }]).offer, true);

// The evidence run dialog: Resume… while it can be resumed, else why not, but not when
// every step is done, and the runs it resumes and that resume it.
const details = (can_resume, summary = {}) => ({ can_resume, summary: { id: "r1", resumes: null, resumed_by: [], ...summary } });
assert.deepStrictEqual(resumeRunState(details(true)), { resumes: null, resumedBy: [], offer: true, why: null });
assert.deepStrictEqual(resumeRunState(details(false)),
  { resumes: null, resumedBy: [], offer: false, why: null });
assert.deepStrictEqual(resumeRunState(details(false, { resumes: "r0", resumed_by: ["r2"] })),
  { resumes: "r0", resumedBy: ["r2"], offer: false, why: null });
// Another agent's run, or one being resumed now, says why it offers no Resume….
const refused = "run r1 is being resumed by run r2, which is still going";
assert.deepStrictEqual(resumeRunState({ ...details(false), resume_refused: refused }),
  { resumes: null, resumedBy: [], offer: false, why: refused });
// A team run this agent led for boss's team step goes on when boss resumes its plan.
const led = [{ plan: 4, step: "build", status: "failed", run: "r1", for_peer: "boss" }];
assert.deepStrictEqual(resumeRunState(details(true), led),
  { resumes: null, resumedBy: [], offer: false, why: "it ran boss's team step, so boss resumes the plan that step is in" });
assert.strictEqual(resumeRunState(details(true), [{ ...led[0], for_peer: undefined }]).offer, true);
assert.strictEqual(resumeRunState(details(true), [{ ...led[0], run: "r9" }]).offer, true, "another run's");

// The work a timeout cut short that a step goes on from (#4837), by how it gets it.
const work = (how, more = {}) => ({ edits: 87, member: "belton-devbox", how, reason: null, ...more });
assert.strictEqual(resumeKeptText(work("member")), "Goes on from 87 edits kept on belton-devbox");
assert.strictEqual(resumeKeptText(work("member", { edits: 1 })), "Goes on from 1 edit kept on belton-devbox");
assert.strictEqual(resumeKeptText(work("patch")), "Goes on from 87 edits kept on belton-devbox, handed on as a patch");
assert.strictEqual(resumeKeptText(work("over", { reason: "belton-devbox is offline." })),
  "Starts over, without the 87 edits kept on belton-devbox: belton-devbox is offline");
assert.strictEqual(resumeKeptText(work("over")), "Starts over, without the 87 edits kept on belton-devbox");
// Only away, that member may be back as the step starts.
assert.strictEqual(resumeKeptText(work("over", { unless_back: true, reason: "belton-devbox isn't connected" })),
  "Goes on from 87 edits kept on belton-devbox if belton-devbox is back in time. If not, it starts over: belton-devbox isn't connected");
// Only the files its edits changed are known.
assert.strictEqual(resumeKeptText(work("member", { edits: 0 })), "Goes on from the work kept on belton-devbox");
assert.strictEqual(resumeKeptText(work("over", { edits: 0 })), "Starts over, without the work kept on belton-devbox");
assert.strictEqual(resumeKeptText(undefined), null);

/// The dialog on the fake page: `open(steps, failed)` opens it on a run of those, `over(step)`
/// is that step's Start over instead, and `resume()` sends the request and gives its body.
function dialogPage() {
  const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
  const { loadApp } = require("./app-loader.cjs");
  const ui = path.join(__dirname, "..", "ui");
  Object.defineProperties(Element.prototype, {
    type: { get() { return this.getAttribute("type") ?? ""; }, set(v) { this.setAttribute("type", v); } },
    tagName: { get() { return this.localName.toUpperCase(); } },
    childElementCount: { get() { return this.children.length; } },
  });
  let shown;
  let sent;
  const sandbox = Object.assign(loadApp({}), {
    document, Node, HTMLElement: Element, signIn: Promise.resolve(), authLost: false, token: "token",
    SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
    fetch: async (url, options = {}) => {
      if (options.method === "POST") sent = JSON.parse(options.body);
      return { ok: true, status: 200, statusText: "", json: async () => (options.method === "POST" ? { plan: 4 } : shown) };
    },
    toast: () => {}, openRun: () => {}, state: { tasks: [], runs: [], peers: [], squads: [] },
  });
  vm.runInContext(code, sandbox, { filename: "resume.js" });
  mount(fs.readFileSync(path.join(ui, "index.html"), "utf8"), "dialog", 'id="resume-dialog"');
  document.body.append(sandbox.el("dialog", { id: "run-dialog" }), sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
  $("#resume-form").reset = () => {};
  sandbox.initResumeDialog();
  const pick = (input, checked = true) => {
    input.checked = checked;
    return fire(input, "change");
  };
  return {
    $, pick, document, fire,
    over: (id) => document.getElementById(`resume-over-${id}`),
    fieldset: (id) => $("#resume-failed").querySelectorAll("fieldset")
      .find((f) => f.querySelector("legend").textContent.startsWith(`Step ${id} `)),
    open: (steps, failed) => {
      shown = { steps, failed, reused: [], runs: steps.map((s) => s.step) };
      return sandbox.openResumeDialog("r1", null);
    },
    resume: async () => {
      sent = null;
      await fire($("#resume-form"), "submit");
      return sent;
    },
  };
}

async function keptWork() {
  const { $, pick, document, fire, over, fieldset, open, resume } = dialogPage();
  const stopped = (id, kept_work, more = {}) => ({
    step: id, peer: "w1", on: "@w1:app", movable: false, places: [], send_back: [], runs_if_sent_back: [], kept_work, ...more,
  });
  // As GET /api/runs/ID/resume-preview has them: kept work, and the steps whose work it builds on,
  // on the step's row of `steps` only.
  const show = (...failed) => open(
    failed.map(({ step: id, kept_work, apply }) => ({
      step: id, status: "failed", after: [], ...(kept_work ? { kept_work } : {}), ...(apply ? { apply } : {}),
    })),
    failed.map(({ kept_work: _, apply: _a, ...f }) => f),
  );
  const kept = (id) => fieldset(id).querySelector(".resume-kept");

  // Each step says its own, beside its name; only one with work to go on from can start over.
  const markup = "<img src=x onerror=alert(1)><b>w</b>";
  await show(stopped("build", work("member")), stopped("lint", work("patch", { edits: 1 })),
    stopped("test", work("over", { member: markup, reason: `${markup} is offline` })), stopped("docs"));
  assert.strictEqual(kept("build").textContent, "Goes on from 87 edits kept on belton-devbox.");
  assert.strictEqual(kept("lint").textContent, "Goes on from 1 edit kept on belton-devbox, handed on as a patch.");
  assert.strictEqual(kept("test").textContent, `Starts over, without the 87 edits kept on ${markup}: ${markup} is offline.`);
  assert.strictEqual(kept("test").querySelectorAll("*").length, 0, "text, not HTML");
  assert.strictEqual(kept("docs"), null);
  assert.deepStrictEqual($("#resume-failed").querySelectorAll('input[type="checkbox"]').map((i) => i.id),
    ["resume-over-build", "resume-over-lint"]);
  for (const id of ["build", "lint"]) {
    assert.strictEqual(over(id).checked, false);
    assert.strictEqual(over(id).getAttribute("aria-label"), `Start over instead: step ${id}`);
    assert.strictEqual(over(id).closest("label").textContent, "Start over instead");
    assert.strictEqual(over(id).getAttribute("aria-describedby"), kept(id).id);
  }

  // The request names the steps chosen, and none when none is, one chosen and left again too.
  const two = () => show(stopped("build", work("member")), stopped("lint", work("patch")));
  await two();
  assert.deepStrictEqual(await resume(), { steps: {} });
  await two();
  await pick(over("lint"));
  assert.strictEqual(over("build").checked, false, "for its own step only");
  assert.deepStrictEqual(await resume(), { steps: {}, start_over: ["lint"] });
  await two();
  await pick(over("lint"));
  await pick(over("build"));
  assert.deepStrictEqual(await resume(), { steps: {}, start_over: ["build", "lint"] });
  await two();
  await pick(over("build"));
  await pick(over("build"), false);
  assert.deepStrictEqual(await resume(), { steps: {} });

  // Its work sent back, a step does it anew: Start over instead waits for Run it again.
  const sends = () => show(stopped("build", work("member"), { send_back: ["impl"], runs_if_sent_back: ["impl", "build"] }));
  const how = (value) => pick(fieldset("build").querySelector(`input[value="${value}"]`));
  await sends();
  await pick(over("build"));
  await how("send_back");
  assert.ok(over("build").disabled);
  assert.deepStrictEqual(await resume(), { steps: { build: { how: "send_back" } } });
  await sends();
  await pick(over("build"));
  await how("send_back");
  await how("again");
  assert.ok(!over("build").disabled);
  assert.deepStrictEqual(await resume(), { steps: {}, start_over: ["build"] });

  // So does another step that builds on the work done again, and each says so while it is.
  await show(stopped("build", work("member"), { send_back: ["impl"], runs_if_sent_back: ["impl", "build"] }),
    stopped("docs", work("patch"), { apply: ["impl"] }), stopped("lint", work("member"), { apply: ["design"] }));
  const goes = "Goes on from 87 edits kept on belton-devbox";
  const starts = "Starts over, without the 87 edits kept on belton-devbox";
  await pick(over("docs"));
  await how("send_back");
  assert.strictEqual(kept("build").textContent, `${starts}: the work it found problems in is done again first.`);
  assert.strictEqual(kept("docs").textContent, `${starts}: step impl, whose work it builds on, runs again.`);
  assert.strictEqual(kept("lint").textContent, `${goes}.`);
  assert.deepStrictEqual(["build", "docs", "lint"].map((id) => over(id).disabled), [true, true, false]);
  assert.deepStrictEqual(await resume(), { steps: { build: { how: "send_back" } } });
  await show(stopped("build", work("member"), { send_back: ["impl"], runs_if_sent_back: ["impl", "build"] }),
    stopped("docs", work("patch"), { apply: ["impl"] }));
  await how("send_back");
  await how("again");
  assert.strictEqual(kept("build").textContent, `${goes}.`);
  assert.strictEqual(kept("docs").textContent, `${goes}, handed on as a patch.`);
  assert.ok(!over("docs").disabled);

  // Sent to another place, a step may not get that work there: the dialog doesn't say it does.
  await show(stopped("build", work("member"), { movable: true, places: ["@fast:app"] }));
  const on = (value) => {
    const select = document.getElementById("resume-on-build");
    select.value = value;
    return fire(select, "change");
  };
  await on("@fast:app");
  assert.strictEqual(kept("build").textContent,
    "On @fast:app, it goes on from 87 edits kept on belton-devbox if it can. If not, it starts over and its card says why.");
  // Starting over, it says so, wherever it goes, until that is left again.
  await pick(over("build"));
  assert.strictEqual(kept("build").textContent, "Starts over, without the 87 edits kept on belton-devbox.");
  await on("");
  assert.strictEqual(kept("build").textContent, "Starts over, without the 87 edits kept on belton-devbox.");
  await pick(over("build"), false);
  assert.strictEqual(kept("build").textContent, "Goes on from 87 edits kept on belton-devbox.");

  // One that can't go on from its work where it would run now may elsewhere: once it is sent there,
  // the dialog says so and it can start over instead.
  await show(stopped("build", work("over", { elsewhere: true, reason: "w2 can't take it" }), { movable: true, places: ["@fast:app"] }),
    stopped("lint", work("over", { reason: "its owner asked for it" }), { movable: true, places: ["@fast:app"] }));
  assert.strictEqual(over("lint"), null, "starts over wherever it goes");
  assert.strictEqual(kept("build").textContent, "Starts over, without the 87 edits kept on belton-devbox: w2 can't take it.");
  assert.ok(over("build").disabled);
  await on("@fast:app");
  assert.strictEqual(kept("build").textContent,
    "On @fast:app, it goes on from 87 edits kept on belton-devbox if it can. If not, it starts over and its card says why.");
  assert.ok(!over("build").disabled);
  await pick(over("build"));
  assert.strictEqual(kept("build").textContent, "Starts over, without the 87 edits kept on belton-devbox.");
  assert.deepStrictEqual(await resume(), { steps: { build: { how: "again", on: "@fast:app" } }, start_over: ["build"] });
  await show(stopped("build", work("over", { elsewhere: true, reason: "w2 can't take it" }), { movable: true, places: ["@fast:app"] }));
  await on("@fast:app");
  await pick(over("build"));
  await on("");
  assert.strictEqual(kept("build").textContent, "Starts over, without the 87 edits kept on belton-devbox: w2 can't take it.");
  assert.ok(over("build").disabled);
  assert.deepStrictEqual(await resume(), { steps: {} });

  // A step whose member is only away goes on from its work if that is back in time: it may start
  // over all the same.
  await show(stopped("build", work("over", { unless_back: true, reason: "belton-devbox isn't connected" })));
  assert.match(kept("build").textContent, /^Goes on from 87 edits kept on belton-devbox if belton-devbox is back in time\./);
  await pick(over("build"));
  assert.strictEqual(kept("build").textContent, "Starts over, without the 87 edits kept on belton-devbox.");
  assert.deepStrictEqual(await resume(), { steps: {}, start_over: ["build"] });

  // A step that never got to run in this run may have work from the one before it.
  await open([{ step: "design", status: "failed", after: [] }, { step: "build", status: "skipped", after: ["design"], kept_work: work("member") }],
    [stopped("design")]);
  assert.strictEqual(fieldset("build").querySelector("legend").textContent, "Step build didn't run");
  assert.strictEqual(kept("build").textContent, "Goes on from 87 edits kept on belton-devbox.");
  await pick(over("build"));
  assert.deepStrictEqual(await resume(), { steps: {}, start_over: ["build"] });
}

keptWork().then(() => console.log("ok: resuming a run"), (err) => {
  console.error(err);
  process.exit(1);
});
