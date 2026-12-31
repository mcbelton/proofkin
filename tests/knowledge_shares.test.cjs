// Cases for sharing your knowledge beyond its scope and keeping what others shared (#1551), run
// by tests/ui.rs on ui/index.html's approvals panel, Knowledge section, audit log and
// confirmation dialog, on a small fake page (tests/fake-page.cjs), with the page's own code from
// ui/app.js. The API is a fake that records each request, so a case sees the method, path and
// body each control sends, as the agent would get them.
//
//   node tests/knowledge_shares.test.cjs <approval|received|audit>
//
// approval: a plan step's approval to share a topic beyond its scope names it by its name,
//   scope, size and hash, the peer, the step and why, never its text; Share once, Share and widen
//   scope (to the peer or a squad of yours it is in), Refuse and run without it, and Refuse and
//   stop step (asked first) each send their answer, saying so while it is sent; a refusal of the
//   answer shows inline in the agent's words; other approvals keep their card.
// received: on an agent that ran another person's task, what their agent shared waits under
//   Knowledge, each topic and skill by its name, size and hash: Keep selected keeps the topics
//   checked, under the names given (asking before it replaces one of yours), and the lesson its
//   memory held back; Keep nothing drops it all; what is wrong shows inline, keeping what was
//   checked and typed, and a row keeps them while the section loads again.
// audit:    the audit log says each share in words, never the text.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { app, loadApp, statement } = require("./app-loader.cjs");

const PARTS = ["approval", "received", "audit"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: knowledge_shares.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// As in a browser: once the focused element leaves the page, the body has focus.
let focused = document.activeElement;
Object.defineProperty(document, "activeElement", {
  get: () => (focused?.isConnected ? focused : document.body),
  set: (node) => {
    focused = node;
  },
  configurable: true,
});

// ---------- the page ----------
mount(index, "section", 'id="approvals-panel"');
mount(index, "section", 'class="runs-panel" aria-labelledby="health-h"');
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
mount(index, "section", 'id="audit-panel"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
const answers = new Map();
/// Answers `METHOD path` with `value` (or what `value(body)` returns or resolves to); a value
/// with `refuse` is the agent's refusal, in its words.
const answer = (key, value) => answers.set(key, value);
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  const body = options.body === undefined ? undefined : JSON.parse(options.body);
  requests.push({ method, path: p, body });
  const key = `${method} ${p}`;
  if (!answers.has(key)) throw new Error(`the agent has no answer for ${key} here`);
  const value = answers.get(key);
  const res = JSON.parse(JSON.stringify(await (typeof value === "function" ? value(body) : value)));
  if (res.refuse) throw Object.assign(new Error(res.refuse), { status: res.status });
  return res;
}
/// The requests that change something (not GETs) made while `work` ran.
async function writes(work) {
  const before = requests.length;
  await work();
  return requests.slice(before).filter((r) => r.method !== "GET").map(({ method, path: p, body }) => ({ method, path: p, body }));
}

const toasts = [];
const state = {};
const sandbox = loadApp({
  document, Node, HTMLElement: Element, console, Intl, state,
}, statement("const andList ="), app.match(/^ *\$\("#confirm-cancel"\)\.addEventListener\("click".*$/m)[0]);
Object.assign(sandbox, {
  api,
  toast: (text, kind) => toasts.push(kind ? `${kind}: ${text}` : text),
  stamp: (ms) => `at ${ms}`,
  // What the generic approvals' cards use besides.
  mdPreview: { attach: (note) => ({ box: note }) },
  renderMarkdown: (text) => sandbox.el("div", { class: "md", text }),
  markdownShown: { note: (text) => sandbox.el("div", { class: "md", text }) },
  ACCESS_SHORT: {},
});
vm.runInContext(fs.readFileSync(path.join(ui, "m365.js"), "utf8"), sandbox, { filename: "m365.js" });
sandbox.guardDialog($("#confirm-dialog"));
const page = vm.runInContext("({ renderApprovals, loadOps, loadAudit })", sandbox);

// ---------- helpers ----------
const SHA = "0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9";
const words = (n) => n.textContent.replace(/\s+/g, " ").trim();
const buttons = (node) => Object.fromEntries(node.querySelectorAll("button").map((b) => [b.textContent, b]));
/// Answers the confirmation dialog open now: `yes` confirms. Returns its title and body.
function confirmWith(yes) {
  const dialog = $("#confirm-dialog");
  assert.ok(dialog.open, "a confirmation is asked");
  const said = { title: $("#confirm-h").textContent, body: $("#confirm-body").textContent, ok: $("#confirm-ok").textContent };
  if (yes) dialog.returnValue = "ok";
  dialog.close();
  return said;
}
const tick = () => new Promise((resolve) => setImmediate(resolve));

// ---------- approval ----------
/// A plan step's approval `id` to share topic notes with bob beyond its scope, as the agent lists it.
const share = (id) => ({
  id, from: "boss", title: "Share topic notes with bob",
  text: "Step build of run r1 would take topic notes (own, 1,234 characters, SHA-256 0a1b2c3d4e5f…) to bob, outside its sharing scope: bob isn't one of your own peers.",
  preview: null, plan_signoff: false, changes: false,
  knowledge: {
    run: "r1", step: "build", kind: "topic", name: "notes", scope: "own", chars: 1234, sha256: SHA,
    peer: "bob", peer_id: "b0b", why: "bob isn't one of your own peers",
  },
});

async function approvalCases() {
  state.squads = [
    { name: "any", built_in: true, members: [{ name: "bob" }, { name: "carol" }] },
    { name: "devboxes", members: [{ name: "bob" }, { name: "carol" }] },
    { name: "qa", members: [{ name: "carol" }] },
  ];
  const signoff = { id: 6, from: "boss", title: "Sign off on build", text: "Approve the work?", preview: null, plan_signoff: false, changes: false };
  state.approvals = [signoff, share(7)];
  page.renderApprovals();
  assert.ok(!$("#approvals-panel").hidden);
  const [other, card] = $("#approvals-list").children;

  // What it shares, by its name, scope, size and hash, the peer, the step and why: never its
  // text, which only the Knowledge page shows.
  assert.ok(card.className.split(" ").includes("knowledge-approval"));
  assert.equal(card.querySelector(".task-title").textContent, "Share topic notes with bob");
  assert.equal(card.querySelector(".status").textContent, "Needs you");
  const facts = card.querySelector("dl");
  const pairs = facts.querySelectorAll("dt").map((dt) => [dt.textContent, dt.nextElementSibling.textContent]);
  assert.deepEqual(pairs, [["Topic", "notes"], ["Its scope", "Own peers"], ["Size", "1,234 characters"], ["SHA-256", SHA],
    ["Peer", "bob"], ["Step", "build of run r1"], ["Why", "bob isn't one of your own peers"]]);
  assert.ok(words(card).includes("Its text isn't shown here: open topic notes under Knowledge to read it."), words(card));
  assert.equal(card.querySelector("textarea"), null, "no note: the answers say it all");
  assert.equal(card.querySelector("details"), null);

  // Its scope after sharing: unchanged, or widened for good to the peer or a squad of yours it
  // is in (not #any, nor a squad without it).
  const widen = card.querySelector("select");
  assert.equal(card.querySelector(`label[for="${widen.id}"]`).textContent, "Its scope after sharing");
  assert.ok($(`#${widen.getAttribute("aria-describedby")}`).textContent.startsWith("Widened for good, later plan steps share it"));
  assert.deepEqual(widen.querySelectorAll("option").map((o) => [o.value, o.textContent]),
    [["", "Unchanged: share it this once"], ["@bob", "Widened for good to @bob"], ["#devboxes", "Widened for good to #devboxes"]]);
  assert.deepEqual(Object.keys(buttons(card)), ["Share once", "Refuse and run without it", "Refuse and stop step"]);
  assert.ok(buttons(card)["Share once"].className.includes("primary"));
  assert.ok(buttons(card)["Refuse and stop step"].className.includes("danger"));

  // Share once: the answer goes, saying so while it does; the buttons stay off until the list
  // drops the approval.
  answer("POST /api/knowledge/approvals/7", (body) => ({ answered: 7, answer: { share: body.share, by: "you", ...(body.widen ? { widened: `peers ${body.widen}` } : {}), ...(body.stop ? { stop: true } : {}) } }));
  const once = buttons(card)["Share once"];
  const sent = writes(() => fire(once, "click"));
  const held = (b) => b.getAttribute("aria-disabled") === "true" && !b.disabled;
  assert.ok(held(once) && once.textContent === "Sharing…", "it says so while it shares, keeping its focus (#2670)");
  assert.deepEqual(await sent, [{ method: "POST", path: "/api/knowledge/approvals/7", body: { share: true } }]);
  assert.equal(toasts.at(-1), "Shared topic notes with bob this once");
  assert.ok(Object.values(buttons(card)).every(held), "answered: nothing more to send");

  // Widened for good to a squad: the button says so, and the answer names it.
  state.approvals = [share(7)];
  page.renderApprovals();
  let item = $("#approvals-list").children[0];
  item.querySelector("select").value = "#devboxes";
  await fire(item.querySelector("select"), "change");
  assert.equal(item.querySelectorAll("button")[0].textContent, "Share and widen scope");
  assert.deepEqual(await writes(() => fire(buttons(item)["Share and widen scope"], "click")),
    [{ method: "POST", path: "/api/knowledge/approvals/7", body: { share: true, widen: "#devboxes" } }]);
  assert.equal(toasts.at(-1), "Shared topic notes with bob: its scope is now Named peers: #devboxes");

  // Refused, the step runs without it.
  page.renderApprovals();
  item = $("#approvals-list").children[0];
  assert.deepEqual(await writes(() => fire(buttons(item)["Refuse and run without it"], "click")),
    [{ method: "POST", path: "/api/knowledge/approvals/7", body: { share: false } }]);
  assert.equal(toasts.at(-1), "Refused to share topic notes with bob: step build runs without it");

  // Refused and stopped: asked first, Cancel sends nothing.
  page.renderApprovals();
  item = $("#approvals-list").children[0];
  const stop = buttons(item)["Refuse and stop step"];
  stop.focus();
  let asked = writes(() => fire(stop, "click"));
  const said = confirmWith(false);
  assert.equal(said.title, "Stop step build?");
  assert.ok(said.body.startsWith("You refuse to share topic notes with bob, and step build of run r1 fails"), said.body);
  assert.ok(said.body.endsWith("Nothing of the topic goes to bob."), said.body);
  assert.equal(said.ok, "Stop step");
  assert.deepEqual(await asked, [], "Cancel sends nothing");
  assert.equal(document.activeElement, stop, "focus goes back to the button");
  asked = writes(() => fire(stop, "click"));
  confirmWith(true);
  assert.deepEqual(await asked, [{ method: "POST", path: "/api/knowledge/approvals/7", body: { share: false, stop: true } }]);
  assert.equal(toasts.at(-1), "Refused to share topic notes with bob: step build stops");

  // An answer the agent refuses shows inline, in its words, and can be sent again.
  answer("POST /api/knowledge/approvals/8", { refuse: "There is no approval 8 waiting to share knowledge.", status: 404 });
  state.approvals = [share(8)];
  page.renderApprovals();
  item = $("#approvals-list").children[0];
  const shareAgain = buttons(item)["Share once"];
  shareAgain.focus();
  await fire(shareAgain, "click");
  const error = item.querySelector(".form-error");
  assert.equal(error.textContent, "There is no approval 8 waiting to share knowledge.");
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(Object.values(buttons(item)).every((b) => !b.disabled), "it can be answered again");
  assert.equal(shareAgain.textContent, "Share once");

  // Other approvals keep their card: what you're approving, a note, Approve and Reject.
  assert.ok(!other.className.split(" ").includes("knowledge-approval"));
  assert.deepEqual(Object.keys(buttons(other)), ["Approve", "Reject"]);
  assert.ok(other.querySelector("textarea"));
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: a knowledge approval names what it shares, never its text, and takes each answer");
}

// ---------- received ----------
const ops = (knowledge) => ({
  monitors: [], open_incidents: 0, incidents: [], tasks: { total: 0 }, runs: { total: 0 }, knowledge,
});
const glossary = { kind: "topic", name: "glossary", chars: 20, sha256: "ab".repeat(32), keepable: true };
const notes = { kind: "topic", name: "notes", chars: 5, sha256: "cd".repeat(32), keepable: true };
const style = { kind: "skill", name: "house-style", chars: 9, sha256: "ef".repeat(32), keepable: false };
const broken = { kind: "topic", name: "broken", chars: 1, sha256: "12".repeat(32), keepable: false };
const fromBob = { id: 3, from: "bob", from_id: "b0b", task_id: 12, at_ms: 1000, parts: [glossary, notes, style, broken], lesson: true };
const fromCarol = { id: 4, from: "carol", from_id: "ca401", task_id: 13, at_ms: 2000, parts: [style] };

async function receivedCases() {
  const mine = [{ name: "notes", chars: 10, sharing: { scope: "own", why: "default" } }];
  let received = [fromBob, fromCarol];
  answer("GET /api/ops", () => ops(mine));
  answer("GET /api/knowledge/received", () => ({ received }));
  await page.loadOps();
  const box = $("#kb-received");
  assert.ok(!box.hidden, "it waits for you under Knowledge");
  assert.equal($("#kb-received-h").textContent, "Shared with this agent (2)");
  assert.equal(toasts.length, 0, "no toast for what was there as the page loaded");
  const rowOf = (id) => $("#kb-received-list").querySelectorAll("li.kb-received-item").find((li) => li.dataset.received === String(id));
  let bob = rowOf(3);
  assert.equal(bob.querySelector(".task-title").textContent, "From bob · task #12");
  assert.equal(bob.querySelector(".task-meta").textContent, "at 1000");

  // Each topic and skill by its name, size and hash, never its text; only a topic that came as
  // its hash says can be kept, under a name of yours; the lesson its memory held back.
  const checks = () => bob.querySelectorAll('input[type="checkbox"]');
  assert.deepEqual(checks().map((b) => b.parentNode.textContent),
    ["Keep topic glossary", "Keep topic notes", "Let this agent's memory learn from task #12"]);
  assert.equal($(`#${checks()[0].getAttribute("aria-describedby")}`).textContent, `20 characters, SHA-256 ${"ab".repeat(6)}…`);
  const kept = bob.querySelectorAll(".kb-received-parts li").map((li) => li.textContent);
  assert.ok(kept.includes(`Skill house-style (9 characters, SHA-256 ${"ef".repeat(6)}…): only its task follows it: skills aren't kept.`), `${kept}`);
  assert.ok(kept.includes(`Topic broken (1 character, SHA-256 ${"12".repeat(6)}…): its text didn't come as its hash says, so it can't be kept.`), `${kept}`);
  const as = (name) => bob.querySelectorAll('input[type="text"]').find((i) => i.id.endsWith(`-${[glossary, notes].findIndex((p) => p.name === name)}-as`));
  assert.equal(as("glossary").value, "glossary");
  assert.equal(bob.querySelector(`label[for="${as("glossary").id}"]`).textContent, "As your topic");
  assert.deepEqual(Object.keys(buttons(bob)), ["Keep nothing", "Keep selected"]);
  assert.ok(buttons(bob)["Keep selected"].className.includes("primary"));
  const form = bob.querySelector("form");
  const error = bob.querySelector(".form-error");

  // Nothing checked, a bad name or one name twice is refused inline, sending nothing.
  assert.deepEqual(await writes(() => fire(form, "submit")), []);
  assert.equal(error.textContent, "Check what to keep, or choose Keep nothing.");
  assert.equal(document.activeElement, checks()[0]);
  checks()[0].checked = true;
  as("glossary").value = "bad name";
  assert.deepEqual(await writes(() => fire(form, "submit")), []);
  assert.equal(error.textContent, "Name the topic with letters, digits, '-', '_' and '.' (not starting with '.').");
  assert.equal(as("glossary").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, as("glossary"));
  as("glossary").value = "terms";
  await fire(as("glossary"), "input");
  assert.equal(as("glossary").getAttribute("aria-invalid"), null, "typing clears the mark");
  checks()[1].checked = true;
  as("notes").value = "terms";
  assert.deepEqual(await writes(() => fire(form, "submit")), []);
  assert.equal(error.textContent, "Give each topic its own name.");
  assert.equal(document.activeElement, as("notes"));

  // What was checked and typed stays while the section loads again; a new share comes with a
  // toast naming who shared it.
  const dave = { id: 5, from: "dave", from_id: "da4e", task_id: 14, at_ms: 3000, parts: [glossary] };
  received = [fromBob, fromCarol, dave];
  await page.loadOps();
  assert.equal(rowOf(3), bob, "the row stays as it was");
  assert.ok(checks()[0].checked && checks()[1].checked);
  assert.equal(as("glossary").value, "terms");
  assert.equal($("#kb-received-h").textContent, "Shared with this agent (3)");
  assert.equal(toasts.at(-1), "dave shared knowledge with this agent: keep it or not under Knowledge");

  // Keeping a topic under the name of one of yours asks first: Cancel sends nothing.
  as("notes").value = "notes";
  checks()[2].checked = true;
  const keep = buttons(bob)["Keep selected"];
  keep.focus();
  let sent = writes(() => fire(form, "submit"));
  await tick();
  const said = confirmWith(false);
  assert.equal(said.title, "Replace topic notes?");
  assert.ok(said.body.startsWith("Keeping what bob's agent shared replaces your topic of that name: its text is lost for good."), said.body);
  assert.equal(said.ok, "Replace topic");
  assert.deepEqual(await sent, []);

  // Confirmed, it keeps the topics under the names given and the lesson, saying so while it
  // does; the row goes, focus on the section's main action, and the list loads again.
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  answer("POST /api/knowledge/received/3", async (body) => {
    await held;
    received = received.filter((r) => r.id !== 3);
    return { kept: [...body.save.map((s) => `topic ${s.name} as topic ${s.as}`), "the lesson of task #12"] };
  });
  sent = writes(() => fire(form, "submit"));
  await tick();
  confirmWith(true);
  await tick();
  assert.ok(keep.disabled && keep.textContent === "Keeping…", "it says so while it keeps");
  assert.ok(buttons(bob)["Keep nothing"].disabled);
  release();
  assert.deepEqual(await sent, [{
    method: "POST", path: "/api/knowledge/received/3",
    body: { save: [{ name: "glossary", as: "terms" }, { name: "notes", as: "notes" }], learn: true },
  }]);
  assert.equal(toasts.at(-1), "Kept topic glossary as topic terms; topic notes as topic notes; the lesson of task #12");
  assert.equal(rowOf(3), undefined, "it waits no more");
  assert.equal(document.activeElement, $("#kb-import-btn"));
  assert.equal($("#kb-received-h").textContent, "Shared with this agent (2)");

  // Keep nothing drops it all; nothing to keep, it is the only answer. A refusal shows inline.
  const carol = rowOf(4);
  assert.ok(buttons(carol)["Keep selected"].hidden, "nothing of it can be kept");
  answer("DELETE /api/knowledge/received/4", { refuse: "There is no received knowledge 4.", status: 404 });
  const drop = buttons(carol)["Keep nothing"];
  drop.focus();
  assert.deepEqual(await writes(() => fire(drop, "click")), [{ method: "DELETE", path: "/api/knowledge/received/4", body: undefined }]);
  assert.equal(carol.querySelector(".form-error").textContent, "There is no received knowledge 4.");
  assert.ok(!drop.disabled && drop.textContent === "Keep nothing");
  answer("DELETE /api/knowledge/received/4", () => {
    received = received.filter((r) => r.id !== 4);
    return { dropped: 4 };
  });
  await fire(drop, "click");
  assert.equal(toasts.at(-1), "Kept nothing of what carol's agent shared in task #13");
  assert.equal(rowOf(4), undefined);
  received = [];
  await page.loadOps();
  assert.ok(box.hidden, "nothing waits: the box hides");
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: knowledge others shared waits under Knowledge until you keep it or not");
}

// ---------- audit ----------
async function auditCases() {
  const text = `Shared topic notes (1234 characters, SHA-256 ${SHA.slice(0, 12)}…, scope own) with bob for step build of run r1: approved by you`;
  answer("GET /api/audit?limit=50", {
    enabled: true,
    entries: [{
      ts_ms: 9, knowledge_share: "topic", name: "notes", sha256: SHA, chars: 1234, peer: "bob", peer_id: "b0b",
      scope: "own", approved_by: "you", run: "r1", step: "build", knowledge_share_text: text,
    }],
  });
  await page.loadAudit();
  const items = $("#audit-list").children;
  assert.equal(items.length, 1);
  assert.ok(items[0].className.split(" ").includes("knowledge-share-entry"));
  assert.equal(items[0].querySelector(".task-title").textContent, text);
  assert.equal(items[0].querySelector(".task-meta").textContent, "at 9");
  console.log("ok: the audit log says each share of your knowledge in words, never its text");
}

const cases = { approval: approvalCases, received: receivedCases, audit: auditCases };
cases[part]().catch((err) => {
  console.error(err);
  process.exit(1);
});
