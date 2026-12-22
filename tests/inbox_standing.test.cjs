// Cases for standing approvals in the web UI (ui/inbox.js, #2623), run by tests/ui.rs. A change
// that waits for the owner's sign-off offers "Approve and always allow <action> in <repo> for 30
// days" only where the agent offers it, never ticked; ticked, its sign-off grants it. Settings ›
// Inbox › Standing approvals lists those that still stand, each with its Revoke, which takes
// effect at once. The Inbox panel and Settings › Inbox load from ui/index.html on the small fake
// page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an API that
// records each request and answers as the agent's GET /api/inbox, /api/inbox/runs,
// /api/inbox/follows and /api/inbox/standing-approvals, POST
// /api/inbox/runs/{run}/proposals/{n}/sign-off and DELETE /api/inbox/standing-approvals/{id}
// would.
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

mount(index, "section", 'class="settings-section" id="settings-inbox"');
mount(index, "section", 'class="inbox-page" id="inbox-page"');
mount(index, "dialog", 'id="inbox-repo-dialog"');
mount(index, "dialog", 'id="inbox-handler-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}${options.body ? ` ${options.body}` : ""}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`, options.body ? JSON.parse(options.body) : null);
  if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
  return JSON.parse(JSON.stringify(answered));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console, api, crypto: globalThis.crypto,
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => String(ms),
});
vm.runInContext(read("markdown.js"), sandbox, { filename: "markdown.js" });
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
vm.runInContext('initInbox(); guardDialog($("#inbox-handler-dialog")); guardDialog($("#confirm-dialog"));', sandbox);
const S = vm.runInContext("({ loadInbox, loadInboxStanding, inboxState })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const panel = $("#inbox-panel");
const card = (key) => panel.querySelector(`[data-proposal="${key}"]`);
const control = (key) => document.querySelector(`[data-inbox-focus="${key}"]`);
const always = (key) => $(`#inbox-p-${key}-always`);
const rows = () => $("#inbox-standing").children;
const deferred = () => {
  let release;
  const answered = new Promise((resolve) => { release = resolve; });
  answer = () => answered;
  return (value) => release(value);
};

// ---------- what the agent has ----------
const APP = "github.com/acme/app";
const LABEL = `Approve and always allow comment in ${APP} for 30 days`;
const offer = { offer: true, action: "comment", repo: APP, days: 30, label: LABEL };
const asked = {
  id: "a1b2c3d4", state: "waiting", revision: 1, asked_ms: 9000, headline: "Fix the release notes", from: "Bob Example", item_count: 1,
  places: [{ source: "github", source_name: "GitHub", where: APP, link: `https://${APP}/issues/3`, at_ms: 9000 }],
  link: `https://${APP}/issues/3`, refs: [`${APP}#3`], account: APP, graded: null, grades: [],
  triage: { verdict: "act", kind: "review", repo: APP, missing: [], confidence: 80, summary: "", why: "", at_ms: 5000, model: null, by: "rules", current: true },
};
const inbox = { on: true, requests: [asked], counts: { waiting: 1, new: 0, triaged: 0, ignored: 0 }, tallies: {} };
const label = "Ada Lovelace's stand-in (AI)";
/** A comment on issue 3 waiting for the owner's sign-off, by `digest`, with `standing` and `more`. */
const comment = (digest, text, standing, more = {}) => ({
  action: "comment", target: `issue ${APP}#3`, repo: APP, policy: "ask", text,
  acted: {
    status: "asking", policy: "ask", at: 9, digest, posts_as: "ada", standing,
    change: { action: "comment", target: `issue ${APP}#3`, repo: APP, at: { repo: APP, issue: 3, label }, text },
    ...more,
  },
});
const approve = {
  action: "approve", target: `pull request ${APP}#12`, repo: APP, policy: "ask", text: "Approved.",
  acted: {
    status: "asking", policy: "ask", at: 9, digest: "d2", posts_as: "ada",
    bound: { kind: "head", head: "4f2a9c1", digest: "d2" },
    standing: { offer: false, never: "merge", why: "it approves a pull request, which can merge it into its default branch" },
    change: { action: "approve", target: `pull request ${APP}#12`, repo: APP, at: { repo: APP, pull: 12, head: "4f2a9c1", label }, text: "Approved." },
  },
};
let run = {
  id: "0c1d2e3f", handler: "review", request: "a1b2c3d4", revision: 1, triaged: 5, at: 9, at_ms: 9000, outcome: "proposed",
  proposals: [
    comment("d1", "The notes need the new date.", offer),
    approve,
    comment("d3", "Practiced.", offer, { practice: true }),
    comment("d4", "And the old one goes.", offer),
  ],
  dropped: [], summary: "comment", why: "", model: "copilot/gpt-5", model_calls: 1, workiq_calls: 0,
};
/** `from` with proposal `n` (from 1) acted on as `acted`. */
const actedAs = (from, n, acted) => ({ ...from, proposals: from.proposals.map((p, at) => (at === n - 1 ? { ...p, acted } : p)) });
const done = (p, digest) => ({ ...p.acted, status: "done", signed_off: { digest, at: 12 }, ended: { at: 12, text: "Done" }, undo: { can: false } });
const listing = (call) => {
  if (call === "GET /api/inbox?limit=50") return { body: inbox };
  if (call === "GET /api/inbox/runs") return { body: { runs: [run] } };
  if (call === "GET /api/inbox/follows") return { body: { follows: [] } };
  return assert.fail(`no answer for ${call}`);
};
const standing = (id, action, repo, more = {}) => ({
  id, handler: "review", action, repo, granted: 1, expires: 2600, run: "0c1d2e3f", proposal: 1, used: 0,
  granted_ms: 1000, expires_ms: 2600000, ...more,
});
const kept = [standing("aa11bb22", "comment", APP), standing("cc33dd44", "review", "github.com/acme/docs", { used: 2, last_used_ms: 5000 })];

(async () => {
  // ---------- the offer, on a sign-off ----------
  answer = listing;
  await S.loadInbox();
  panel.querySelector('[data-request="a1b2c3d4"] .inbox-row-open').click();
  requests.length = 0;
  // Where the agent offers it: its words, never ticked, and what it does under it.
  const box = always("0c1d2e3f-1");
  assert.ok(box, "the agent offers it, so the card does");
  assert.equal(box.getAttribute("type"), "checkbox");
  assert.equal(box.checked, false, "never ticked until the owner ticks it");
  assert.equal(words(box.closest("label")), LABEL);
  assert.equal(words($("#inbox-p-0c1d2e3f-1-always-hint")),
    `Then this handler makes comment changes in ${APP} without asking you, for 30 days, unless one goes to someone new or reads more. Revoke it any time in Settings › Inbox.`);
  assert.equal(box.getAttribute("aria-describedby"), "inbox-p-0c1d2e3f-1-always-hint");
  // Never where the agent doesn't offer it (an approval can merge), nor while its handler
  // practices, whatever the answer says.
  assert.equal(always("0c1d2e3f-2"), null, "no offer for an approval");
  assert.equal(card("0c1d2e3f-2").querySelector(".inbox-standing-offer"), null);
  assert.equal(always("0c1d2e3f-3"), null, "no offer while its handler practices");

  // Not ticked, a sign-off grants nothing more.
  const approved = actedAs(run, 2, done(approve, "d2"));
  answer = (call) => (call.startsWith("POST") ? { body: { proposal: approved.proposals[1], run: approved } } : listing(call));
  await fire(control("0c1d2e3f-2-sign"), "click");
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/2/sign-off {"digest":"d2"}']);
  run = approved;

  // Ticked on a change that then changed in another tab: the refused sign-off shows the change
  // as it is now, unticked, so the owner looks again before granting it.
  box.checked = true;
  await fire(box, "change");
  const changedRun = actedAs(run, 4, comment("d4b", "And the old one stays.", offer).acted);
  answer = (call) => {
    if (call.startsWith("POST")) return { status: 409, body: { error: "it changed since you were shown it", reason: "changed" } };
    run = changedRun;
    return listing(call);
  };
  always("0c1d2e3f-4").checked = true;
  await fire(always("0c1d2e3f-4"), "change");
  await fire(control("0c1d2e3f-4-sign"), "click");
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/4/sign-off {"digest":"d4","always":true}', "GET /api/inbox/runs"]);
  assert.equal(words($("#inbox-p-0c1d2e3f-4-error")), "Changed since you looked — review again: it changed since you were shown it");
  assert.equal(always("0c1d2e3f-4").checked, false, "a tick on a change that changed since doesn't carry over");
  assert.equal(always("0c1d2e3f-1").checked, true, "another card's tick stays");

  // Ticked: the sign-off says so, its button busy meanwhile; then the toast says until when it
  // allows what, and Settings' list is read again.
  const granted = standing("aa11bb22", "comment", APP);
  const signed = actedAs(run, 1, done(run.proposals[0], "d1"));
  let release = deferred();
  const signing = fire(control("0c1d2e3f-1-sign"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/1/sign-off {"digest":"d1","always":true}']);
  assert.equal(control("0c1d2e3f-1-sign").getAttribute("aria-disabled"), "true");
  assert.equal(always("0c1d2e3f-1").getAttribute("aria-disabled"), "true", "its tick holds while it signs off");
  answer = (call) => (call === "GET /api/inbox/standing-approvals" ? { body: { standing: [granted], days: 30 } } : listing(call));
  release({ body: { proposal: signed.proposals[0], run: signed, standing: granted } });
  await signing;
  await tick();
  run = signed;
  assert.deepEqual(requests.splice(0), ["GET /api/inbox/standing-approvals"]);
  assert.deepEqual(toasts.splice(0), [{ text: `Signed off, and comment in ${APP} is allowed until 2600000`, kind: undefined }]);
  assert.equal(always("0c1d2e3f-1"), null, "signed off, it offers nothing more");
  assert.equal(S.inboxState.always.has("0c1d2e3f-1"), false);
  assert.deepEqual(rows().map((r) => r.getAttribute("data-standing-approval")), ["aa11bb22"]);

  // A grant the agent refused after the sign-off shows on the card, in its words.
  always("0c1d2e3f-4").checked = true;
  await fire(always("0c1d2e3f-4"), "change");
  const filed = actedAs(run, 4, done(run.proposals[3], "d4b"));
  answer = () => ({ body: { proposal: filed.proposals[3], run: filed, standing: { error: "a standing approval may not be granted: it mentions someone" } } });
  await fire(control("0c1d2e3f-4-sign"), "click");
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/runs/0c1d2e3f/proposals/4/sign-off {"digest":"d4b","always":true}']);
  assert.equal(words($("#inbox-p-0c1d2e3f-4-error")), "Signed off, but no standing approval was granted: a standing approval may not be granted: it mentions someone");
  assert.deepEqual(toasts, []);

  // ---------- Settings › Inbox › Standing approvals ----------
  answer = () => ({ body: { standing: kept, days: 30 } });
  await S.loadInboxStanding();
  assert.deepEqual(requests.splice(0), ["GET /api/inbox/standing-approvals"]);
  assert.equal($("#inbox-standing-section").hidden, false);
  // Each: what it allows and where, which handler, when it was granted and ends, how often used.
  assert.deepEqual(rows().map((r) => r.querySelectorAll("p").map(words)), [
    [`Comment in ${APP}`, "Handler review · granted 1000 · ends 2600000 · not used yet"],
    ["Review in github.com/acme/docs", "Handler review · granted 1000 · ends 2600000 · used 2 times, last 5000"],
  ]);
  assert.deepEqual(rows().map((r) => words(r.querySelector("button"))), ["Revoke", "Revoke"]);
  assert.equal(control("standing-aa11bb22-revoke").getAttribute("aria-describedby"), "inbox-standing-aa11bb22-h");

  // Revoke: at once, no question; it says so meanwhile and holds the others; then the list is
  // the agent's, focus on the next one's Revoke.
  release = deferred();
  control("standing-aa11bb22-revoke").focus();
  const revoking = fire(control("standing-aa11bb22-revoke"), "click");
  await tick();
  assert.equal($("#confirm-dialog").open, false, "nothing to confirm: revoking only narrows what a handler may do");
  assert.deepEqual(requests.splice(0), ["DELETE /api/inbox/standing-approvals/aa11bb22"]);
  assert.equal(words(control("standing-aa11bb22-revoke")), "Revoking…");
  assert.equal(control("standing-aa11bb22-revoke").getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement, control("standing-aa11bb22-revoke"), "it keeps its focus while it revokes");
  assert.equal(control("standing-cc33dd44-revoke").getAttribute("aria-disabled"), "true");
  await fire(control("standing-cc33dd44-revoke"), "click");
  assert.deepEqual(requests.splice(0), [], "one Revoke at a time");
  release({ body: { standing: [kept[1]], days: 30, revoked: kept[0] } });
  await revoking;
  assert.deepEqual(rows().map((r) => r.getAttribute("data-standing-approval")), ["cc33dd44"]);
  assert.equal(document.activeElement, control("standing-cc33dd44-revoke"));
  assert.deepEqual(toasts.splice(0), [{ text: `Revoked: comment in ${APP} waits for your sign-off again`, kind: undefined }]);

  // One already gone (revoked in another tab, or ended): the agent's words under the heading,
  // and the list read again.
  answer = (call) => (call.startsWith("DELETE")
    ? { status: 404, body: { error: 'there is no standing approval "cc33dd44": it was revoked, or ended' } }
    : { body: { standing: [], days: 30 } });
  await fire(control("standing-cc33dd44-revoke"), "click");
  assert.deepEqual(requests.splice(0), ["DELETE /api/inbox/standing-approvals/cc33dd44", "GET /api/inbox/standing-approvals"]);
  assert.equal(words($("#inbox-standing-error")), `It wasn't revoked: there is no standing approval "cc33dd44": it was revoked, or ended`);
  assert.equal($("#inbox-standing-error").getAttribute("role"), "alert");
  assert.equal(words($("#inbox-standing")),
    "None. Tick “Approve and always allow …” as you sign off a change to make the next ones like it without asking.");
  assert.equal(document.activeElement, $("#inbox-standing-h"));

  // A digital worker's agent has no Inbox, so no standing approvals either.
  answer = () => ({ status: 403, body: { error: "'helper' is a digital worker of 'ada': the Inbox is its owner's alone" } });
  await S.loadInboxStanding();
  assert.equal($("#inbox-standing-section").hidden, true);
  assert.deepEqual(toasts, []);

  console.log("ok: a sign-off offers \"Approve and always allow …\" only where the agent offers it, never ticked, and grants it once ticked; Settings › Inbox › Standing approvals lists each with its Revoke, which takes effect at once and updates the list");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
