// Cases for the Develop tab's cards of the lead's proposals to remember, change or forget a
// decision of the owner's (ui/develop.js, #1763), run by tests/ui.rs: the decision in the owner's
// words, the message of theirs they came from (Show your message goes to it), the decision it
// changes or forgets and any earlier one it goes against, each with when and where it was said,
// every word set as text; then Approve, Reject… with a note and, to remember or change one,
// Edit decision…, which approves the decision as the owner words it; and, after a change that
// failed, Try again, which approves it again as the owner did (#2349). The page is
// ui/index.html's markup and app.js's own helpers on the small fake page of tests/fake-page.cjs,
// with the agent played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, Text, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const toasts = [];
const requests = [];
let routes = {};
let gate = Promise.resolve();
const sandbox = {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    await gate;
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  localStorage: { getItem: () => null, setItem() {} },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: { me: { providers: ["copilot"], model_lists: { listing: [] }, models: {}, offers: {} }, peers: [], tasks: [] },
  github: { repos: [{ name: "proofkin", slug: "mcbelton/proofkin" }] },
  tracker: { linked: false },
  composerBusy: false,
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }), note: (text) => sandbox.el("div", { class: "md", text }) },
  mdPreview: { attach() {}, boxOf: () => new Element("div") },
  CHAT_SUGGEST_SOURCES: {},
  setTimeout, clearTimeout, console,
};
loadApp(sandbox);
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`,
  providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  planSuggestions: () => ({ on() {} }),
  chatRefs: () => ({}),
  updateComposer() {},
  submitComposer() {},
});
for (const file of ["models.js", "develop.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const D = vm.runInContext("({ developShow, developState, initDevelop })", sandbox);

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();

// ---------- the agent's session ----------
const view = (more = {}) => ({
  id: "s1", title: "Where heavy steps run", folder: "proofkin", provider: "copilot", model: "gpt-5.5", effort: "high",
  created_ms: 100, updated_ms: 200, mode: "on_its_own", messages: [], turn: null, usage: null, waiting: null,
  follow: null, ...more,
});
const owner = (text, at) => ({ role: "owner", text, at_ms: at });
const lead = (text, at, more = {}) => ({ role: "lead", text, at_ms: at, ...more });
/** A decision's line in owner-decisions, as a request names it. */
const line = (text, date, said = "in a Develop session") => `- ${text} (${date} UTC, ${said})`;
const NINE = Date.UTC(2026, 11, 1, 9, 0, 0);
const anywhere = line("Run heavy steps anywhere.", "2026-12-01 09:00:00");
const tuesdays = line("Release on Tuesdays only.", "2026-12-01 09:00:00", "on the Knowledge page");

const feed = $("#develop-feed");
const card = () => feed.querySelectorAll(".develop-approval").at(-1);
const button = (root, text) => root.querySelectorAll("button").find((b) => b.textContent === text);
// A button held while a request runs (#2670): aria-disabled, never disabled, so it keeps its focus.
const held = (b) => b.getAttribute("aria-disabled") === "true" && !b.disabled;
const tick = () => new Promise((resolve) => setImmediate(resolve));
/** A card's facts: each term with what its description says, a line each. */
const facts = (root) => {
  const terms = root.querySelectorAll(".develop-facts dt");
  return terms.map((dt, i) => [dt.textContent, root.querySelectorAll(".develop-facts dd")[i].children.map((c) => c.textContent)]);
};
/** Shows the session with request `request` from the lead, after the owner's messages `before`. */
const asked = (request, before, more = {}) => {
  const asking = lead("I'd like to, if you approve.", 400, { approval: request });
  D.developShow(view({ messages: [...before, asking], waiting: request, ...more }));
  return asking;
};

async function rememberCases() {
  // The owner's words, the message they came from, and the earlier decision it goes against.
  const said = owner("From now on, always run heavy steps on #devboxes.", 300);
  const words = "always run heavy steps on #devboxes";
  const request = {
    id: "r1", tool: "remember", state: "waiting",
    summary: `remember the decision "${words}", which goes against the earlier decision "Run heavy steps anywhere."`,
    arguments: { decision: words, said_ms: 300, contradicts: anywhere },
  };
  const asking = asked(request, [owner("Where do heavy steps run?", 100), said]);
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Remember a decision of yours");
  assert.deepEqual(facts(card()), [
    ["Decision", [words, "In your message of T300 · Show your message"]],
    ["Goes against", ["Run heavy steps anywhere.", `Said T${NINE}, in a Develop session`]],
  ]);
  assert.ok(card().querySelectorAll("p").some((p) => p.textContent
    === "Your decisions change only as you approve, even in a session that acts on its own. Edit or delete them any time in Knowledge › owner-decisions."));
  assert.deepEqual(card().querySelectorAll(".develop-actions").at(-1).children.map((b) => b.textContent),
    ["Reject…", "Edit decision…", "Approve"], "Approve, the primary button, on the right");

  // Show your message goes to the owner's message the words came from, and focuses it.
  await fire(button(card(), "Show your message"), "click");
  const message = document.activeElement;
  assert.equal(message.getAttribute("data-key"), "owner:300:");
  assert.equal(message.getAttribute("tabindex"), "-1");
  assert.match(message.textContent, /From now on, always run heavy steps on #devboxes\./);

  // Edit decision… opens the decision in a field, labelled above, its hint below; one form
  // opens at a time.
  const edit = button(card(), "Edit decision…");
  const form = card().querySelector(".develop-reword");
  const input = form.querySelector("input");
  const error = card().querySelector(".form-error");
  assert.ok(form.hidden);
  assert.equal(edit.getAttribute("aria-controls"), form.id);
  await fire(edit, "click");
  assert.ok(!form.hidden);
  assert.equal(edit.getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, input);
  assert.equal(input.value, words);
  assert.equal(input.getAttribute("maxlength"), "300");
  assert.equal(form.querySelector(`label[for="${input.id}"]`).textContent, "Decision");
  const [hint, errorId] = input.getAttribute("aria-describedby").split(" ");
  assert.equal($(`#${hint}`).textContent, "One line in your own words, up to 300 characters. Approving keeps the decision as you write it here.");
  assert.ok($(`#${hint}`).className.split(" ").includes("muted"));
  assert.equal(errorId, error.id);
  assert.deepEqual(form.querySelector(".develop-actions").children.map((b) => b.textContent), ["Cancel", "Approve as edited"]);
  assert.equal(button(form, "Approve as edited").getAttribute("type"), "submit", "Enter in the field approves too");
  await fire(button(card(), "Reject…"), "click");
  assert.ok(form.hidden && !card().querySelector(".develop-reject").hidden, "Reject… folds Edit decision… away");
  assert.equal(edit.getAttribute("aria-expanded"), "false");
  await fire(edit, "click");
  assert.ok(!form.hidden && card().querySelector(".develop-reject").hidden);
  assert.equal(button(card(), "Reject…").getAttribute("aria-expanded"), "false");

  // An empty decision is refused in the page, in the agent's words, before anything is sent.
  requests.length = 0;
  input.value = "   ";
  await fire(form, "submit");
  assert.equal(error.textContent, "Write the decision in a few words first.");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, input);
  assert.equal(requests.length, 0);
  // Cancel folds it, with its error, and goes back to Edit decision…
  await fire(button(form, "Cancel"), "click");
  assert.ok(form.hidden);
  assert.equal(error.textContent, "");
  assert.ok(!input.hasAttribute("aria-invalid"));
  assert.equal(document.activeElement, edit);

  // A refusal shows in the agent's words, keeping what was typed.
  await fire(edit, "click");
  const mine = "Run heavy steps on #devboxes only, never on laptops <b>ever</b>";
  input.value = mine;
  routes = { "POST /api/develop/approvals/r1": () => ({ status: 400, body: { error: "the session is busy: try again" } }) };
  await fire(form, "submit");
  assert.equal(error.textContent, "the session is busy: try again");
  assert.equal(input.value, mine);
  assert.ok(card().querySelectorAll("button").every((b) => !b.disabled && !held(b)));
  assert.equal(document.activeElement, button(form, "Approve as edited"));

  // Approved as the owner worded it: it says so while it runs, and the card then says what
  // came of it.
  const outcome = `I reworded the decision as "${mine}" and approved your request to ${request.summary}: it is among my decisions now.`;
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = {
    "POST /api/develop/approvals/r1": (r) => {
      assert.deepEqual(r.body, { approve: true, decision: mine });
      const answered = { ...request, state: "approved", decided_ms: 500, outcome };
      return { body: { outcome, session: view({ messages: [said, { ...asking, approval: answered }, owner(outcome, 500)] }) } };
    },
  };
  const approving = fire(form, "submit");
  await tick();
  assert.ok(held(button(card(), "Approving…")), "it says so while it runs, keeping its focus (#2670)");
  assert.ok(held(button(card(), "Approve")) && held(button(card(), "Reject…")));
  open();
  await approving;
  gate = Promise.resolve();
  assert.equal(card().querySelector("h3").textContent, "Approved: Remember a decision of yours");
  assert.equal(card().querySelector("button:not(.link)"), null, "nothing left to answer");
  assert.match(card().textContent, /You approved it · T500/);
  assert.equal(card().querySelectorAll("p").at(-1).textContent, outcome);
  assert.equal(toasts.at(-1), "Approved as you edited it: the lead is told what came of it");
  assert.equal(document.activeElement, $("#develop-input"));
}

async function updateCases() {
  // The decision it changes, with when and where it was said, and the owner's new words.
  const said = owner("Release on Wednesdays only, from now on.", 600);
  const request = {
    id: "r2", tool: "update", state: "waiting",
    summary: "update the decision \"Release on Tuesdays only.\" to \"Release on Wednesdays only\"",
    arguments: { decision: tuesdays, to: "Release on Wednesdays only", said_ms: 600 },
  };
  asked(request, [said]);
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Change a decision of yours");
  assert.deepEqual(facts(card()), [
    ["Decision", ["Release on Tuesdays only.", `Said T${NINE}, on the Knowledge page`]],
    ["Change it to", ["Release on Wednesdays only", "In your message of T600 · Show your message"]],
  ]);

  // Its field has the new words; approving them unchanged approves the request as asked.
  await fire(button(card(), "Edit decision…"), "click");
  const form = card().querySelector(".develop-reword");
  assert.equal(form.querySelector("label").textContent, "Change it to");
  const input = form.querySelector("input");
  assert.equal(input.value, "Release on Wednesdays only");
  input.value = " Release on Wednesdays only ";
  routes = {
    "POST /api/develop/approvals/r2": (r) => {
      assert.deepEqual(r.body, { approve: true });
      return { body: { outcome: "approved", session: view({ messages: [said] }) } };
    },
  };
  await fire(form, "submit");
  assert.equal(toasts.at(-1), "Approved: the lead is told what came of it");
}

async function forgetCases() {
  // The decision to forget and the owner's words that ask for it; one from a message the
  // session no longer has shows when it was said, without a way to it. Nothing to reword.
  const request = {
    id: "r3", tool: "forget", state: "waiting", summary: "forget the decision \"Run heavy steps anywhere.\"",
    arguments: { decision: anywhere, because: "Forget the rule about heavy steps", said_ms: 650 },
  };
  const asking = asked(request, [owner("Anything else?", 700)]);
  assert.equal(card().querySelector("h3").textContent, "Waiting for your approval: Forget a decision of yours");
  assert.deepEqual(facts(card()), [
    ["Decision", ["Run heavy steps anywhere.", `Said T${NINE}, in a Develop session`]],
    ["You said", ["Forget the rule about heavy steps", "In your message of T650"]],
  ]);
  assert.deepEqual(card().querySelectorAll(".develop-actions").at(-1).children.map((b) => b.textContent), ["Reject…", "Approve"]);
  assert.equal(card().querySelector(".develop-reword"), null);

  // Rejected with a note, as any request.
  await fire(button(card(), "Reject…"), "click");
  card().querySelector(".develop-reject textarea").value = "  Keep it for now  ";
  const rejected = { ...request, state: "rejected", note: "Keep it for now", decided_ms: 720, outcome: "I rejected your request to forget it." };
  routes = {
    "POST /api/develop/approvals/r3": (r) => {
      assert.deepEqual(r.body, { approve: false, note: "Keep it for now" });
      return { body: { outcome: "rejected", session: view({ messages: [{ ...asking, approval: rejected }] }) } };
    },
  };
  await fire(button(card(), "Reject"), "click");
  assert.equal(card().querySelector("h3").textContent, "Rejected: Forget a decision of yours");
  assert.match(card().textContent, /Your note: Keep it for now/);
  assert.equal(toasts.at(-1), "Rejected: the lead is told, with your note");
}

async function retryCases() {
  // Approved as the owner worded it, the agent making the change on its own (#2349), which
  // fails: the card shows the agent's error and Try again, which approves it again in the
  // owner's words, as the card says and Edit decision…'s field keeps.
  const said = owner("Remember: heavy steps run on #devboxes.", 900);
  const words = "heavy steps run on #devboxes";
  const request = {
    id: "r5", tool: "remember", state: "waiting", summary: `remember the decision "${words}"`,
    arguments: { decision: words, said_ms: 900 },
  };
  const asking = asked(request, [said]);
  const at = (approval) => view({ messages: [said, { ...asking, approval }], waiting: approval });
  const approving = { ...request, approving: true };
  const mine = "Heavy steps run on #devboxes, never on laptops";
  await fire(button(card(), "Edit decision…"), "click");
  card().querySelector(".develop-reword input").value = mine;
  routes = {
    "POST /api/develop/approvals/r5": (r) => {
      assert.deepEqual(r.body, { approve: true, decision: mine });
      return { body: { approving: true, session: at(approving) } };
    },
  };
  await fire(card().querySelector(".develop-reword"), "submit");
  assert.ok(held(button(card(), "Approving…")));
  assert.equal(toasts.at(-1), "Approving: the change is being made, and the lead is told what came of it");
  const already = "the owner decided that already";
  const failed = { ...request, error: already };
  D.developShow(at(failed));
  assert.equal(card().querySelector(".form-error").textContent, `Approving it failed: ${already}`);
  let again = button(card(), "Try again");
  assert.deepEqual(card().querySelectorAll(".develop-actions").at(-1).children.map((b) => b.textContent),
    ["Reject…", "Edit decision…", "Try again"]);
  const [, hint] = again.getAttribute("aria-describedby").split(" ");
  assert.equal($(`#${hint}`).textContent, `Try again approves it as you edited it: “${mine}”`);
  assert.equal(card().querySelector(".develop-reword input").value, mine, "Edit decision… holds your words");
  routes = {
    "POST /api/develop/approvals/r5": (r) => {
      assert.deepEqual(r.body, { approve: true, decision: mine }, "the same approval");
      return { body: { approving: true, session: at({ ...failed, approving: true }) } };
    },
  };
  await fire(again, "click");
  assert.equal(card().querySelector(".form-error").textContent, "", "no stale failure while it runs again");
  assert.ok(held(button(card(), "Approving…")));

  // A page that didn't send that approval (opened since) doesn't know the owner's words: the
  // card offers Approve, as the lead proposed it, and Edit decision… with the lead's words.
  D.developShow(at(failed));
  assert.ok(button(card(), "Try again"));
  D.developState.approvedAs.clear();
  D.developShow(at(failed));
  assert.equal(card().querySelector(".form-error").textContent, `Approving it failed: ${already}`);
  assert.deepEqual(card().querySelectorAll(".develop-actions").at(-1).children.map((b) => b.textContent),
    ["Reject…", "Edit decision…", "Approve"]);
  assert.equal(card().querySelector(".develop-reword input").value, words);
  assert.equal(button(card(), "Approve").getAttribute("aria-describedby"), "develop-approval-r5-h");
  // Approved so, it fails again: Try again approves it as the lead proposed it.
  routes = {
    "POST /api/develop/approvals/r5": (r) => {
      assert.deepEqual(r.body, { approve: true });
      return { body: { approving: true, session: at({ ...failed, approving: true }) } };
    },
  };
  await fire(button(card(), "Approve"), "click");
  D.developShow(at(failed));
  again = button(card(), "Try again");
  assert.equal(again.getAttribute("aria-describedby"), "develop-approval-r5-h", "no words of yours to say");
  assert.equal(card().querySelector(".develop-reword input").value, words);
  await fire(again, "click");
  assert.ok(held(button(card(), "Approving…")));

  // A request with no words to edit is approved again as it is, whichever page sent it.
  const forget = {
    id: "r6", tool: "forget", state: "waiting", summary: "forget the decision \"Run heavy steps anywhere.\"",
    arguments: { decision: anywhere, because: "Forget it", said_ms: 900 }, error: "the decision file is locked",
  };
  asked(forget, [said]);
  assert.equal(card().querySelector(".form-error").textContent, "Approving it failed: the decision file is locked");
  assert.deepEqual(card().querySelectorAll(".develop-actions").at(-1).children.map((b) => b.textContent), ["Reject…", "Try again"]);
  const forgetting = { ...forget, approving: true };
  routes = {
    "POST /api/develop/approvals/r6": (r) => {
      assert.deepEqual(r.body, { approve: true });
      const asking6 = lead("I'd like to, if you approve.", 400, { approval: forgetting });
      return { body: { approving: true, session: view({ messages: [said, asking6], waiting: forgetting }) } };
    },
  };
  await fire(button(card(), "Try again"), "click");
  assert.ok(held(button(card(), "Approving…")));
}

function textCases() {
  // Every word is set as text, never as markup: a decision's own, an earlier one's, where it
  // was said, and a line that isn't a decision's (all words, no date).
  const markup = "Ship <img src=x onerror=alert(1)> on <b>Fridays</b> & never on Sundays";
  const request = {
    id: "r4", tool: "update", state: "waiting", summary: "update it",
    arguments: { decision: "<script>alert(1)</script>", to: markup, said_ms: 800, contradicts: line("Ship <i>daily</i>.", "2026-12-01 09:00:00", "in <u>standup</u>") },
  };
  asked(request, [owner(markup, 800)]);
  assert.deepEqual(facts(card()), [
    ["Decision", ["<script>alert(1)</script>"]],
    ["Change it to", [markup, "In your message of T800 · Show your message"]],
    ["Goes against", ["Ship <i>daily</i>.", `Said T${NINE}, in <u>standup</u>`]],
  ]);
  const words = card().querySelectorAll(".develop-decision");
  assert.ok(words.every((d) => d.childNodes.length === 1 && d.childNodes[0] instanceof Text), "each one text");
  for (const tag of ["img", "b", "i", "u", "script"]) assert.equal(card().querySelector(tag), null, `no <${tag}>`);
}

(async () => {
  await rememberCases();
  await updateCases();
  await forgetCases();
  await retryCases();
  textCases();
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: the lead's proposals to remember, change or forget a decision show the owner's words, the message they came from and the decision they go against, and take Approve, Edit decision… and Reject…; Try again after a failed change approves it as the owner did");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
