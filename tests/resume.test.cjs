// Cases for resuming a plan run that stopped (ui/resume.js): what the Resume… dialog lists as
// reused and run as each failed step goes on, the request it sends, and when a plan's card in
// Tasks and the evidence run dialog offer Resume… or link the runs. tests/ui.rs runs this
// with node.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const code = fs.readFileSync(path.join(__dirname, "..", "ui", "resume.js"), "utf8");
const { resumeLists, resumeAsk, resumeSendsBack, resumeSendBackText, resumeOnlyAgainText, resumeStaysText, resumeOffer, resumeRunState } =
  vm.runInThisContext(`${code}\n;({ resumeLists, resumeAsk, resumeSendsBack, resumeSendBackText, resumeOnlyAgainText, resumeStaysText, resumeOffer, resumeRunState })`);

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

console.log("ok: resuming a run");
