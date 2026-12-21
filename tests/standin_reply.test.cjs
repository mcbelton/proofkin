// Acceptance cases for the Stand-in's reading pane (#2749): the inline response card under a
// question and the inline reply under it, run by tests/ui.rs with `node --test`. The Stand-in
// card loads from ui/index.html on the small fake page of tests/fake-page.cjs, with app.js's own
// functions (tests/app-loader.cjs) and ui/standin.js, and every request goes to a stand-in for
// the agent that answers only the routes the cases expect, from synthetic messages; anything
// else fails the case. Each case runs at a desktop width and at 390 px, where app.css's
// container query (max-width: 640px) shows the reading pane in place of the list: the fake
// page lays that out by the same rules, so focus is checked to land only on what shows.
//
//   node --test [--test-name-pattern NAME] tests/standin_reply.test.cjs
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");

// ---------- the widths ----------
// The container query that lays out a narrow card, as app.css has it: the fake page's layout
// below follows these rules, so check they are still app.css's.
const NARROW_AT = 640;
const narrowRules = (() => {
  const at = css.search(/@container \(max-width: 640px\) \{\s*\.standin-workspace /);
  assert.ok(at >= 0, "app.css lays out a narrow Messages card in a container query");
  return css.slice(at, css.indexOf("\n}", at));
})();
assert.match(narrowRules, /\.standin-workspace\[data-reading\] \.standin-list-pane \{ display: none; \}/);
assert.match(narrowRules, /\.standin-workspace:not\(\[data-reading\]\) \.standin-reader \{ display: none; \}/);
assert.match(css, /\.standin-message-bar \{[^}]*position: sticky; bottom: 0;/, "the bar stays in view as the pane scrolls");
const WIDTHS = [["desktop", 1280], ["390 px", 390]];
let narrow = false;

/// `n`'s own display, as app.css lays it out at the width picked.
function display(n) {
  if (n.hidden) return "none";
  const reading = $("#standin-workspace").hasAttribute("data-reading");
  if (narrow && n.id === "standin-messages-pane" && reading) return "none";
  if (narrow && n.id === "standin-reader" && !reading) return "none";
  return "block";
}
/// Whether `n` shows: neither it nor what holds it is laid out as none.
function shows(n) {
  for (let p = n; p instanceof Element; p = p.parentNode) if (display(p) === "none") return false;
  return Boolean(n?.isConnected);
}
/// The node that has focus, which must show: focus never lands on what the width hides.
function focused() {
  const n = document.activeElement;
  assert.ok(shows(n), `focus is on something that doesn't show at this width: ${n?.localName}#${n?.id}.${n?.className}`);
  return n;
}

// ---------- the agent ----------
const requests = [];
const stray = [];
const toasts = [];
// The answer of each route the case expects, by "METHOD path": a value, or a function of the
// request's body.
let routes = {};
const fakeFetch = async (p, options = {}) => {
  const method = options.method ?? "GET";
  const body = options.body === undefined ? undefined : JSON.parse(options.body);
  requests.push({ method, path: p, body, key: options.headers?.["Idempotency-Key"] });
  const route = routes[`${method} ${p}`];
  if (route === undefined) {
    stray.push(`${method} ${p}`);
    return { ok: false, status: 404, statusText: "Not Found", json: async () => ({ error: `no route ${method} ${p}` }) };
  }
  const answer = typeof route === "function" ? await route(body) : route;
  return { ok: true, status: 200, statusText: "OK", json: async () => JSON.parse(JSON.stringify(answer)) };
};

// ---------- the page ----------
mount(index, "section", 'class="card" aria-labelledby="standin-h"');
for (const id of ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog"]) {
  mount(index, "dialog", `id="${id}"`);
}
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console,
  CSS: { escape: (s) => String(s) },
  signIn: Promise.resolve(),
  authLost: false,
  token: "token",
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: fakeFetch,
  toast: (message) => toasts.push(message),
  stamp: (ms) => new Date(ms).toISOString(),
  getComputedStyle: (n) => ({ display: display(n) }),
});
const guardEnd = app.indexOf("]) guardDialog($(id));");
assert.ok(guardEnd >= 0, "app.js guards the page's dialogs");
for (const [, id] of app.slice(0, guardEnd).split("for (const id of [").at(-1).matchAll(/"(#[a-z-]+)"/g)) {
  if ($(id)) sandbox.guardDialog($(id));
}
const confirmCancel = app.split(/\r?\n/).find((line) => line.includes('$("#confirm-cancel").addEventListener'));
assert.ok(confirmCancel, "app.js wires up Cancel in the confirmation dialog");
vm.runInContext(confirmCancel, sandbox, { filename: "app.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "standin.js"), "utf8"), sandbox, { filename: "standin.js" });
const S = vm.runInContext("({ standinState, renderStandinQueue, loadStandinLog })", sandbox);

// ---------- the messages ----------
const AT = 1_700_000_000_000;
const SECS = AT / 1000;
const stamp = (ms) => new Date(ms).toISOString();
const DESIGN = { place: { chat: "19:design@thread.v2" }, shown: "Design review, quoting their question" };
const RELEASE = { place: { chat: "19:release@thread.v2" }, shown: "Release chat, quoting their question" };
const TAKEN = "Alice's stand-in (AI): Alice is away. I've taken a message for her.";
const LINK = `https://example.com/${"x".repeat(400)}`;
const LONG = `${Array.from({ length: 120 }, (_, i) => `Line ${i + 1} of the question, with more words in it.`).join("\n")}\n${LINK}`;
const person = (name, id) => ({ name, id });
const MEGAN = person("Megan Bowen", "megan@contoso.com");
const ADELE = person("Adele Vance", "adele@contoso.com");
const LEE = person("Lee Gu", "lee@contoso.com");
const NESTOR = person("Nestor Wilke", "nestor@contoso.com");
const message = (id, minutes, asker, extra) => ({
  id, at_ms: AT - minutes * 60_000, asker, chat_name: "Design review", where: "19:design@thread.v2",
  decision: "take-message", rule: 8, reason: "no topic answers it", question: "Can you review my design doc by Friday?",
  ...extra,
});
/// The messages as the agent has them: m1 to m4 wait for you (m1 a taken message with a long
/// question, its reply posted; m2 an answer held as a draft, with its confidence score; m3 what
/// it would have answered where it practices; m4 an answer whose posting failed); m5 is a dry
/// run's answer, only in the log.
function messages() {
  const m1 = message("m1m1m1m1", 1, MEGAN, {
    waits: true, question: LONG, reply: TAKEN, posting: { result: "posted", at: SECS },
    reasons: ["it asks Alice to do something", "no topic answers it"], send_to: DESIGN,
  });
  const m2 = message("m2m2m2m2", 2, ADELE, {
    waits: true, question: "When does it ship?", reply: TAKEN, send_to: DESIGN,
    draft: { answer: "It ships on Friday.", topic: "release", sources: [] },
    confidence: {
      score: 62, level: "medium", signals: [
        { signal: "routing", points: 12, weight: 15, why: "the topic release matched the question" },
        { signal: "grounding", points: 20, weight: 40, why: "half of the answer is in its sources" },
      ],
    },
    thresholds: { post_at: 85, post_at_from: "default", draft_at: 50, draft_at_from: "topic" },
  });
  const m3 = message("m3m3m3m3", 3, LEE, {
    waits: true, question: "Is the release on track?", practice: { answer: "Yes, on track.", topic: "release", sources: [] },
    posting: { result: "practice" },
  });
  const m4 = message("m4m4m4m4", 4, NESTOR, {
    waits: true, question: "Where are the release notes?", decision: "answer", topic: "release",
    reply: "Alice's stand-in (AI): In the wiki.", posting: { result: "failed", at: SECS, error: "Work IQ refused the post" },
    send_to: DESIGN,
  });
  const m5 = message("m5m5m5m5", 5, MEGAN, {
    question: "When is the release?", decision: "answer", topic: "release", reply: "Alice's stand-in (AI): On Friday.",
    posting: { result: "dry-run" }, sources: [{ title: "Release plan", link: "https://wiki.contoso.com/release", section: "Dates" }],
  });
  return { m1, m2, m3, m4, m5 };
}
// What the agent has: its queue and its log.
const agent = { queue: [], log: [] };
/// The agent's entry `id` changed by `change`, in its queue and its log.
function agentChanges(id, change) {
  const swap = (list) => list.map((e) => (e.id === id ? change(e) : e));
  agent.queue = swap(agent.queue);
  agent.log = swap(agent.log);
}
/// The agent's entry `id` done (answered, sent or marked done) as `done`: out of its queue.
function agentDone(id, done) {
  agent.queue = agent.queue.filter((e) => e.id !== id);
  agent.log = agent.log.map((e) => (e.id === id ? done : e));
  return done;
}

// ---------- helpers ----------
const clean = (text) => text.replace(/\s+/g, " ").trim();
const said = (n) => clean(n.textContent);
/// The text of `n` as a screen reader reads it out: its elements' texts apart.
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const rows = () => $("#standin-messages").querySelectorAll("li.standin-row").map((li) => li.dataset.id);
const rowOf = (id) => $(`#standin-messages .standin-row-open[data-id="${id}"]`);
const unsent = () => rows().filter((id) => $(`#standin-messages li[data-id="${id}"] .standin-row-unsent`));
const cardOf = (id) => $(`#standin-reader .standin-message[data-id="${id}"]`);
const responseOf = (id) => cardOf(id).querySelector(".standin-response");
const replyOf = (id) => $(`#standin-compose-${id}`);
const part = (id, name) => $(`#standin-compose-${id}-${name}`);
const heldOf = (id) => $(`#standin-compose-${id}-held`);
const posts = () => requests.filter((r) => r.method !== "GET");
const reading = () => $("#standin-workspace").hasAttribute("data-reading");

/// The page as it shows the agent's messages after a first read, at `width`.
function reset(width) {
  narrow = width <= NARROW_AT;
  if ($("#confirm-dialog").open) $("#confirm-dialog").close();
  vm.runInContext("standinComposers.clear(); standinQuestionsOpen.clear();", sandbox);
  requests.length = 0;
  stray.length = 0;
  toasts.length = 0;
  const { m1, m2, m3, m4, m5 } = messages();
  agent.queue = [m1, m2, m3, m4];
  agent.log = [m1, m2, m3, m4, m5];
  routes = {
    "GET /api/standin/queue?limit=20": () => ({ queue: agent.queue, reactions: [] }),
    // The log's first page (#3182): this fake answers it whole, as an agent before pages did.
    "GET /api/standin/log?limit=20": () => ({ log: agent.log, queue_days: 7 }),
    "GET /api/standin/digest?summary=1": () => S.standinState.digest,
  };
  const st = S.standinState;
  st.info = { topics: [{ name: "release" }] };
  st.view = null;
  st.selected = null;
  st.queue = JSON.parse(JSON.stringify(agent.queue));
  st.log = { log: JSON.parse(JSON.stringify(agent.log)), queue_days: 7 };
  st.logShown = 20;
  st.reactions = [];
  st.digest = null;
  st.foldsOpen.clear();
  st.scoresOpen.clear();
  $("#standin-messages-search").value = "";
  $("#standin-log-kind").value = "";
  $("#standin-queue-error").textContent = "";
  $("#standin-workspace").removeAttribute("data-reading");
  document.activeElement = null;
  S.renderStandinQueue();
}

/// Runs `body` as one case at each width, on the page as reset gives it; only the routes the
/// case expects may be asked.
function atEachWidth(name, body) {
  test(name, async () => {
    for (const [label, width] of WIDTHS) {
      reset(width);
      try {
        await body();
        assert.deepEqual(stray, [], "only the routes the case expects are asked");
      } catch (err) {
        err.message = `at ${label}: ${err.message}`;
        throw err;
      }
    }
  });
}

/// Shows Messages' view `name` (waiting or all), as pressing its button does.
async function view(name) {
  const button = $(`#standin-view-${name}`);
  if (button.getAttribute("aria-pressed") !== "true") await fire(button, "click");
}
/// Back to messages, which a narrow card shows in place of the list: focus on the row of the
/// message shown.
async function back() {
  await fire($("#standin-reader-back"), "click");
  assert.ok(!reading());
  assert.equal(focused(), rowOf(S.standinState.selected) ?? $("#standin-messages"));
}
/// Shows the message `id`, as clicking its row does (after Back in a narrow card, where the
/// list doesn't show while a message does): it shows, and in a narrow card takes focus.
async function open(id) {
  if (narrow && reading()) await back();
  if (!rowOf(id)) await view("all");
  assert.ok(shows(rowOf(id)), `${id}'s row shows`);
  await fire(rowOf(id), "click");
  assert.equal(S.standinState.selected, id);
  assert.equal(rowOf(id).getAttribute("aria-current"), "true");
  assert.ok(shows(cardOf(id)), `${id} shows in the reading pane`);
  if (narrow) {
    assert.ok(!shows($("#standin-messages-pane")), "the reading pane takes the list's place");
    assert.equal(focused(), $("#standin-reader"));
  } else {
    assert.ok(shows($("#standin-messages-pane")), "the list shows beside the reading pane");
  }
  return cardOf(id);
}
/// Presses the button `sel` of the message `id`'s card, which must show.
async function press(id, sel) {
  const button = cardOf(id).querySelector(sel);
  assert.ok(button && shows(button), `${id}'s ${sel} shows`);
  button.focus();
  await fire(button, "click");
}
/// Types `value` into `field`, as the browser does.
async function type(field, value) {
  field.focus();
  field.value = value;
  await fire(field, "input");
}
/// The page's refresh, as the agent's events start it: it reads the queue, the digest and the
/// log, and sends nothing.
async function refresh() {
  const sent = posts().length;
  await S.loadStandinLog();
  assert.equal(posts().length, sent, "a refresh sends nothing");
}
/// Starts `act` (a click or a submit), which asks in the confirmation dialog `title` with the
/// button `confirm`, and answers it: `yes` presses that button, else Cancel.
async function confirming(act, title, confirm, yes) {
  const done = act();
  const dialog = $("#confirm-dialog");
  assert.ok(dialog.open, `it asks first: ${title}`);
  assert.equal($("#confirm-h").textContent, title);
  assert.equal($("#confirm-ok").textContent, confirm);
  if (yes) {
    dialog.returnValue = "ok";
    dialog.close();
  } else {
    await fire($("#confirm-cancel"), "click");
  }
  await done;
  assert.ok(!dialog.open);
}
/// Presses the reply `id`'s primary button, which submits its form.
async function sendReply(id) {
  part(id, "submit").focus();
  return fire(replyOf(id), "submit");
}

// ---------- the cases ----------

atEachWidth("The response card says what became of each reply and why, and folds its reasons, sources and checks", async () => {
  const card = await open("m1m1m1m1");
  // The stand-in's response is a card of its own right under the question.
  const kids = card.children;
  const response = responseOf("m1m1m1m1");
  assert.equal(kids.indexOf(response), kids.indexOf(card.querySelector(".standin-question")) + 1);
  assert.equal(response.localName, "section");
  assert.equal(said(document.getElementById(response.getAttribute("aria-labelledby"))), "Stand-in (AI) response");
  // Each badge says what became of the reply, with a short explanation.
  const badges = {
    m1m1m1m1: ["Posted", `Reply posted ${stamp(AT)}.`],
    m2m2m2m2: ["Held", "Held for you as a draft: nothing of it is posted until you send it."],
    m3m3m3m3: ["Practice", "Nothing was posted where it practices."],
    m4m4m4m4: ["Failed", `Posting the reply failed ${stamp(AT)}: Work IQ refused the post. It isn't retried.`],
    m5m5m5m5: ["Dry run", "It would reply, but this is a dry run: nothing was posted."],
  };
  for (const [id, [badge, note]] of Object.entries(badges)) {
    await open(id);
    assert.equal(said(responseOf(id).querySelector(".standin-response-head .badge")), badge, id);
    assert.equal(said(responseOf(id).querySelector(".standin-response-note")), note, id);
    assert.ok(shows(cardOf(id).querySelector(".standin-message-bar .standin-view-reply")), `${id}'s bar shows`);
  }

  // Why, the sources and the checks are folded under what they hold.
  await view("waiting");
  await open("m1m1m1m1");
  const why = responseOf("m1m1m1m1").querySelector("details.standin-reasons");
  assert.ok(!why.open);
  assert.equal(said(why.querySelector("summary")), "Why (2 reasons)");
  assert.deepEqual(why.querySelectorAll("li").map(said), ["it asks Alice to do something", "no topic answers it"]);
  await open("m5m5m5m5");
  const sources = responseOf("m5m5m5m5").querySelector("details.standin-sources");
  assert.ok(!sources.open);
  assert.equal(said(sources.querySelector("summary")), "Sources (1)");
  assert.equal(sources.querySelectorAll("a").length, 1);
  await view("waiting");
  await open("m2m2m2m2");
  assert.equal(said(responseOf("m2m2m2m2").querySelector("details.standin-reasons summary")), "Why");
  const checks = responseOf("m2m2m2m2").querySelector("details.standin-confidence");
  assert.ok(!checks.open);
  assert.equal(said(checks.querySelector("summary")), "Confidence 62 of 100 (medium)");
  assert.ok(words(checks).includes("Post at 85 (the default), draft at 50 (the topic's)."), words(checks));

  // Unfolded, the checks stay so when the owner reads another message and comes back, and Why
  // stays so through a refresh that redraws the pane, focus on it.
  checks.open = true;
  await fire(checks, "toggle");
  await open("m1m1m1m1");
  const whyNow = responseOf("m1m1m1m1").querySelector("details.standin-reasons");
  whyNow.open = true;
  await fire(whyNow, "toggle");
  whyNow.querySelector("summary").focus();
  agent.log = [...agent.log, message("m6m6m6m6", 6, LEE, { decision: "skip", reason: "it isn't a question for Alice" })];
  await refresh();
  const again = responseOf("m1m1m1m1").querySelector("details.standin-reasons");
  assert.notEqual(again, whyNow, "the pane was drawn again");
  assert.ok(again.open);
  assert.equal(focused(), again.querySelector("summary"));
  await open("m2m2m2m2");
  assert.ok(responseOf("m2m2m2m2").querySelector("details.standin-confidence").open);
  assert.deepEqual(posts(), [], "reading sends nothing");
});

atEachWidth("A long question shows clamped until it is expanded, and View reply takes focus to the response", async () => {
  const card = await open("m1m1m1m1");
  const quote = card.querySelector(".standin-question-text");
  assert.ok(quote.className.split(" ").includes("clamped"), "a long question shows clamped");
  assert.equal(quote.textContent.split("\n").at(-1), LINK, "its link is never cut");
  const more = card.querySelector(".standin-question-more");
  assert.equal(more.getAttribute("aria-controls"), quote.id);
  assert.equal(more.getAttribute("aria-expanded"), "false");
  assert.equal(more.textContent, "Show the whole question");
  assert.ok(shows(more));
  await fire(more, "click");
  assert.ok(!quote.className.split(" ").includes("clamped"), "expanded, it shows whole");
  assert.equal(more.getAttribute("aria-expanded"), "true");
  assert.equal(more.textContent, "Show less");
  // It stays whole through a refresh, and when the owner comes back to it.
  agentChanges("m1m1m1m1", (e) => ({ ...e, reasons: [...e.reasons, "it names a date"] }));
  await refresh();
  assert.ok(!cardOf("m1m1m1m1").querySelector(".standin-question-text").className.includes("clamped"));
  await open("m2m2m2m2");
  assert.equal(cardOf("m2m2m2m2").querySelector(".standin-question-more"), null, "a short question has nothing to expand");
  await open("m1m1m1m1");
  assert.ok(!cardOf("m1m1m1m1").querySelector(".standin-question-text").className.includes("clamped"));

  // View reply, in the bar, takes focus to the stand-in's response, which shows.
  const viewReply = cardOf("m1m1m1m1").querySelector(".standin-message-bar .standin-view-reply");
  const response = responseOf("m1m1m1m1");
  assert.equal(viewReply.textContent, "View reply");
  assert.equal(viewReply.getAttribute("aria-controls"), response.id);
  assert.equal(response.getAttribute("tabindex"), "-1");
  viewReply.focus();
  await fire(viewReply, "click");
  assert.equal(focused(), response);
  assert.deepEqual(posts(), [], "reading sends nothing");
});

atEachWidth("Answer… shows where the reply goes, and a send to a place that changed asks first: Cancel sends nothing, confirming sends it once", async () => {
  await open("m1m1m1m1");
  assert.equal(said(cardOf("m1m1m1m1").querySelector(".standin-message-to")),
    "Your answer goes to Megan Bowen, in Design review, quoting their question");
  await press("m1m1m1m1", ".standin-answer");
  // The reply opens right under the stand-in's response, focus in it, and says where it goes
  // next to its primary button before anything is sent; its row says a reply is unsent.
  const reply = replyOf("m1m1m1m1");
  const kids = cardOf("m1m1m1m1").children;
  assert.equal(kids.indexOf(reply), kids.indexOf(responseOf("m1m1m1m1")) + 1);
  assert.equal(focused(), part("m1m1m1m1", "text"));
  assert.equal(cardOf("m1m1m1m1").querySelector(".standin-answer").getAttribute("aria-expanded"), "true");
  assert.equal(said(part("m1m1m1m1", "h")), "Your answer to Megan Bowen");
  assert.equal(said(part("m1m1m1m1", "to")), "Goes to Megan Bowen in Design review, quoting their question.");
  assert.ok(part("m1m1m1m1", "submit").getAttribute("aria-describedby").split(" ").includes(part("m1m1m1m1", "to").id));
  assert.equal(said(part("m1m1m1m1", "submit")), "Send to asker");
  assert.ok(part("m1m1m1m1", "notice").hidden, "nothing to warn of yet");
  assert.deepEqual(unsent(), ["m1m1m1m1"]);
  await type(part("m1m1m1m1", "text"), "Yes, by Friday.");

  // The agent now sends it elsewhere: a refresh says so, and sending asks first.
  agentChanges("m1m1m1m1", (e) => ({ ...e, send_to: RELEASE }));
  await refresh();
  assert.equal(replyOf("m1m1m1m1"), reply, "the reply outlives the refresh");
  assert.ok(!part("m1m1m1m1", "notice").hidden);
  assert.equal(said(part("m1m1m1m1", "notice")), "Where this goes changed since you started: it now goes to Megan Bowen "
    + "in Release chat, quoting their question, not in Design review, quoting their question. Sending asks you first.");
  assert.equal(said(part("m1m1m1m1", "to")), "Goes to Megan Bowen in Release chat, quoting their question.");
  const TITLE = "Send your reply to Megan Bowen in the new place?";
  await confirming(() => sendReply("m1m1m1m1"), TITLE, "Send to the new place", false);
  assert.deepEqual(posts(), [], "Cancel sends nothing");
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday.", "what was typed stays");
  assert.equal(focused(), part("m1m1m1m1", "submit"));
  assert.deepEqual(unsent(), ["m1m1m1m1"]);

  // Confirmed, it is sent once, where it now goes, and the next message that waits shows.
  routes["POST /api/standin/queue/m1m1m1m1/answer"] = ({ text }) => {
    const m1 = agent.queue.find((e) => e.id === "m1m1m1m1");
    const answered = agentDone("m1m1m1m1", { ...m1, waits: false, done_ms: AT, answers: [{ text, at_ms: AT, sent: { at: SECS, result: "posted" } }] });
    return { queue: agent.queue, answered };
  };
  await confirming(() => sendReply("m1m1m1m1"), TITLE, "Send to the new place", true);
  assert.equal(posts().length, 1, "sent once");
  const [sent] = posts();
  assert.equal(sent.path, "/api/standin/queue/m1m1m1m1/answer");
  assert.deepEqual(sent.body, { text: "Yes, by Friday.", send: true, topic: null, drafted: false });
  assert.equal((sent.key ?? "").length, 32, "a send carries an Idempotency-Key");
  assert.equal(toasts.at(-1), "Sent your answer to Megan Bowen");
  assert.equal(replyOf("m1m1m1m1"), null);
  assert.deepEqual(rows(), ["m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m2m2m2m2");
  assert.ok(reading());
  assert.equal(focused(), cardOf("m2m2m2m2").querySelector(".standin-answer"));
});

atEachWidth("Edit… on a held reply saves the edit as its draft, then Send posts it as edited", async () => {
  await open("m2m2m2m2");
  assert.deepEqual(cardOf("m2m2m2m2").querySelectorAll(".standin-message-bar .standin-entry-actions button").map(said),
    ["Send", "Edit…", "Answer…", "Discard"]);
  await press("m2m2m2m2", ".standin-draft-edit");
  assert.equal(said(part("m2m2m2m2", "h")), "Your edit of the stand-in's answer to Adele Vance");
  assert.equal(focused(), part("m2m2m2m2", "text"));
  assert.equal(part("m2m2m2m2", "text").value, "It ships on Friday.");
  assert.equal(cardOf("m2m2m2m2").querySelector(".standin-draft-edit").getAttribute("aria-expanded"), "true");
  assert.equal(said(part("m2m2m2m2", "to")),
    "Send posts it in Design review, quoting their question, with the stand-in's label and a note that you reviewed it.");
  await type(part("m2m2m2m2", "text"), "It ships on Friday, after the review.");

  // Save draft keeps the edit, unsent, as the stand-in's draft: focus back on Edit….
  routes["POST /api/standin/queue/m2m2m2m2/edit"] = ({ text }) => {
    agentChanges("m2m2m2m2", (e) => ({ ...e, draft: { ...e.draft, answer: text, edited: SECS } }));
    return { queue: agent.queue, draft: agent.queue.find((e) => e.id === "m2m2m2m2") };
  };
  part("m2m2m2m2", "save-edit").focus();
  await fire(part("m2m2m2m2", "save-edit"), "click");
  assert.deepEqual(posts().map((r) => [r.path, r.body]),
    [["/api/standin/queue/m2m2m2m2/edit", { text: "It ships on Friday, after the review." }]]);
  assert.equal(replyOf("m2m2m2m2"), null);
  assert.equal(focused(), cardOf("m2m2m2m2").querySelector(".standin-draft-edit"));
  assert.equal(toasts.at(-1), "Saved your edit of the stand-in's answer to Adele Vance");
  assert.ok(words(responseOf("m2m2m2m2")).includes("It ships on Friday, after the review."), "the response holds the edit");
  assert.equal(said(responseOf("m2m2m2m2").querySelector(".standin-response-head .badge")), "Held");
  assert.deepEqual(unsent(), []);

  // Edit… again starts from the saved edit; Send posts it as edited, once, and the next
  // message that waits shows, focus on its first button.
  await press("m2m2m2m2", ".standin-draft-edit");
  assert.equal(part("m2m2m2m2", "text").value, "It ships on Friday, after the review.");
  await type(part("m2m2m2m2", "text"), "On Friday.");
  routes["POST /api/standin/queue/m2m2m2m2/send"] = ({ text }) => {
    const m2 = agent.queue.find((e) => e.id === "m2m2m2m2");
    const draft = agentDone("m2m2m2m2", { ...m2, waits: false, done_ms: AT, draft: { ...m2.draft, answer: text, sent: { at: SECS, result: "posted" } } });
    return { queue: agent.queue, draft };
  };
  await sendReply("m2m2m2m2");
  const send = posts().at(-1);
  assert.equal(posts().length, 2);
  assert.equal(send.path, "/api/standin/queue/m2m2m2m2/send");
  assert.deepEqual(send.body, { text: "On Friday." });
  assert.equal((send.key ?? "").length, 32);
  assert.equal(toasts.at(-1), "Sent the stand-in's answer to Adele Vance, as you edited it");
  assert.deepEqual(rows(), ["m1m1m1m1", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m3m3m3m3");
  assert.equal(focused(), cardOf("m3m3m3m3").querySelector(".standin-grade"));
});

atEachWidth("Each message keeps its own reply across picking, Previous and Next, and a refresh while a draft is made", async () => {
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-answer");
  const m1Reply = replyOf("m1m1m1m1");
  await type(part("m1m1m1m1", "text"), "Yes, by Friday.");

  // Next shows m2 without m1's reply; its Edit… opens a reply of its own.
  $("#standin-reader-next").focus();
  await fire($("#standin-reader-next"), "click");
  assert.equal(S.standinState.selected, "m2m2m2m2");
  assert.ok(!m1Reply.isConnected, "m1's reply shows only with m1");
  assert.equal(cardOf("m2m2m2m2").querySelector(".standin-compose"), null);
  await press("m2m2m2m2", ".standin-draft-edit");
  await type(part("m2m2m2m2", "text"), "It ships on Friday, after the review.");
  assert.deepEqual(unsent(), ["m1m1m1m1", "m2m2m2m2"]);
  // Previous brings m1's back as it was left; picking m2's row brings m2's.
  $("#standin-reader-prev").focus();
  await fire($("#standin-reader-prev"), "click");
  assert.equal(replyOf("m1m1m1m1"), m1Reply);
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday.");
  assert.equal($("#standin-reader").querySelectorAll(".standin-compose").length, 1);
  await open("m2m2m2m2");
  assert.equal(part("m2m2m2m2", "text").value, "It ships on Friday, after the review.");
  assert.equal(part("m1m1m1m1", "text"), null);

  // A draft goes on while the owner reads another message and a refresh redraws the page: it
  // lands in its own reply only, and the reply the owner is typing keeps its text and focus.
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  let drafted;
  routes["POST /api/standin/queue/m4m4m4m4/draft"] = () => new Promise((resolve) => {
    drafted = resolve;
  });
  part("m4m4m4m4", "draft").focus();
  const drafting = fire(part("m4m4m4m4", "draft"), "click");
  assert.equal(said(part("m4m4m4m4", "draft")), "Drafting…");
  assert.ok(part("m4m4m4m4", "text").readOnly);
  await open("m1m1m1m1");
  assert.ok(!part("m1m1m1m1", "text").readOnly, "another message's reply is free meanwhile");
  await type(part("m1m1m1m1", "text"), "Yes, by Friday, with notes.");
  agent.queue = [message("m0m0m0m0", 0, LEE, { waits: true, send_to: DESIGN, question: "Lunch today?" }), ...agent.queue];
  agent.log = [agent.queue[0], ...agent.log];
  await refresh();
  assert.equal(S.standinState.selected, "m1m1m1m1");
  assert.equal(said($("#standin-reader-h")), "Message 2 of 5");
  assert.equal(replyOf("m1m1m1m1"), m1Reply);
  assert.equal(focused(), part("m1m1m1m1", "text"));
  await new Promise((resolve) => setImmediate(resolve));
  drafted({ text: "The notes are in the wiki.", sources: [] });
  await drafting;
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday, with notes.", "the draft lands in its own reply only");
  assert.equal(focused(), part("m1m1m1m1", "text"));
  await open("m4m4m4m4");
  assert.equal(part("m4m4m4m4", "text").value, "The notes are in the wiki.");
  assert.equal(said(part("m4m4m4m4", "draft")), "Draft");
  await open("m2m2m2m2");
  assert.equal(part("m2m2m2m2", "text").value, "It ships on Friday, after the review.");
  assert.deepEqual(unsent(), ["m1m1m1m1", "m2m2m2m2", "m4m4m4m4"]);
  assert.deepEqual(posts().map((r) => r.path), ["/api/standin/queue/m4m4m4m4/draft"], "only the draft reached the agent");
});

atEachWidth("Hide folds a reply to its start with Resume, and Escape does too, through a refresh", async () => {
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-answer");
  await type(part("m1m1m1m1", "text"), "Yes, by Friday.");
  part("m1m1m1m1", "hide").focus();
  await fire(part("m1m1m1m1", "hide"), "click");
  assert.equal(replyOf("m1m1m1m1"), null);
  assert.equal(words(heldOf("m1m1m1m1").querySelector("p")), "Your answer, not sent: Yes, by Friday.");
  const resume = heldOf("m1m1m1m1").querySelector(".standin-compose-resume");
  assert.equal(focused(), resume);
  assert.equal(cardOf("m1m1m1m1").querySelector(".standin-answer").getAttribute("aria-expanded"), "false");
  assert.deepEqual(unsent(), ["m1m1m1m1"], "hidden, it is still unsent");
  // A refresh keeps it folded, focus on Resume.
  agentChanges("m1m1m1m1", (e) => ({ ...e, reasons: [...e.reasons, "it names a date"] }));
  await refresh();
  assert.ok(heldOf("m1m1m1m1"));
  assert.equal(focused(), heldOf("m1m1m1m1").querySelector(".standin-compose-resume"));
  // Resume shows it again as it was, focus in its text.
  await fire(focused(), "click");
  assert.equal(focused(), part("m1m1m1m1", "text"));
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday.");
  // Escape folds it too; Answer… shows it again.
  await fire(focused(), "keydown", { key: "Escape" });
  assert.equal(replyOf("m1m1m1m1"), null);
  assert.equal(focused(), heldOf("m1m1m1m1").querySelector(".standin-compose-resume"));
  await press("m1m1m1m1", ".standin-answer");
  assert.equal(focused(), part("m1m1m1m1", "text"));
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday.");
  assert.deepEqual(posts(), [], "hiding and resuming send nothing");
});

atEachWidth("Discard asks first only when something would be lost: cancelled it keeps the reply, confirmed it drops it", async () => {
  // An unchanged reply goes at once, focus back on Answer….
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-answer");
  await fire(part("m1m1m1m1", "cancel"), "click");
  assert.ok(!$("#confirm-dialog").open, "nothing to lose: it doesn't ask");
  assert.equal(replyOf("m1m1m1m1"), null);
  assert.equal(focused(), cardOf("m1m1m1m1").querySelector(".standin-answer"));
  assert.deepEqual(unsent(), []);
  // A changed one asks: Keep editing keeps it as it was.
  await press("m1m1m1m1", ".standin-answer");
  await type(part("m1m1m1m1", "text"), "Yes, by Friday.");
  part("m1m1m1m1", "cancel").focus();
  await confirming(() => fire(part("m1m1m1m1", "cancel"), "click"), "Discard your answer?", "Discard", false);
  assert.equal(said($("#confirm-cancel")), "Keep editing");
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday.");
  assert.equal(focused(), part("m1m1m1m1", "cancel"));
  // Hidden, its Discard asks too; confirmed, it goes, focus back on Answer….
  await fire(part("m1m1m1m1", "hide"), "click");
  await confirming(() => fire(heldOf("m1m1m1m1").querySelector(".standin-compose-drop"), "click"), "Discard your answer?", "Discard", true);
  assert.equal(heldOf("m1m1m1m1"), null);
  assert.equal(replyOf("m1m1m1m1"), null);
  assert.equal(focused(), cardOf("m1m1m1m1").querySelector(".standin-answer"));
  assert.deepEqual(unsent(), []);
  await press("m1m1m1m1", ".standin-answer");
  assert.equal(part("m1m1m1m1", "text").value, "", "discarded, a new reply starts empty");
  await fire(part("m1m1m1m1", "cancel"), "click");

  // An edit of a held reply asks in its own words.
  await open("m2m2m2m2");
  await press("m2m2m2m2", ".standin-draft-edit");
  await type(part("m2m2m2m2", "text"), "On Friday.");
  await confirming(() => fire(part("m2m2m2m2", "cancel"), "click"), "Discard your edits to the answer?", "Discard", true);
  assert.equal(replyOf("m2m2m2m2"), null);
  assert.equal(focused(), cardOf("m2m2m2m2").querySelector(".standin-draft-edit"));
  assert.deepEqual(posts(), [], "discarding a reply sends nothing");

  // The held reply's own Discard asks; cancelled, nothing is sent, focus back on it; confirmed,
  // the draft is dropped and the message still waits, now to be answered, focus on Answer….
  const discardTitle = "Discard the stand-in's answer to Adele Vance?";
  routes["POST /api/standin/queue/m2m2m2m2/discard"] = () => {
    agentChanges("m2m2m2m2", (e) => ({ ...e, draft: { ...e.draft, discarded: SECS } }));
    return { queue: agent.queue, draft: agent.queue.find((e) => e.id === "m2m2m2m2") };
  };
  const discard = () => cardOf("m2m2m2m2").querySelector(".standin-draft-discard");
  discard().focus();
  await confirming(() => fire(discard(), "click"), discardTitle, "Discard draft", false);
  assert.deepEqual(posts(), []);
  assert.equal(focused(), discard());
  await confirming(() => fire(discard(), "click"), discardTitle, "Discard draft", true);
  assert.deepEqual(posts().map((r) => [r.path, r.body]), [["/api/standin/queue/m2m2m2m2/discard", undefined]]);
  assert.equal(said(responseOf("m2m2m2m2").querySelector(".standin-response-head .badge")), "Discarded");
  assert.ok(rows().includes("m2m2m2m2"), "the message still waits");
  assert.equal(focused(), cardOf("m2m2m2m2").querySelector(".standin-answer"));
  assert.equal(toasts.at(-1), "Discarded the stand-in's answer: Adele Vance's question still waits for you");
});

atEachWidth("A refresh never changes which message a reply goes to", async () => {
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  await type(part("m4m4m4m4", "text"), "The notes are in the wiki.");
  assert.equal(said($("#standin-reader-h")), "Message 4 of 4");
  // A new message comes first, and m1 is answered elsewhere: the reply stays m4's.
  agent.queue = [message("m0m0m0m0", 0, LEE, { waits: true, send_to: DESIGN, question: "Lunch today?" }),
    ...agent.queue.filter((e) => e.id !== "m1m1m1m1")];
  agent.log = [agent.queue[0], ...agent.log.map((e) => (e.id === "m1m1m1m1" ? { ...e, waits: false, done_ms: AT } : e))];
  await refresh();
  assert.deepEqual(rows(), ["m0m0m0m0", "m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m4m4m4m4");
  assert.equal(said($("#standin-reader-h")), "Message 4 of 4");
  assert.equal(replyOf("m4m4m4m4").dataset.id, "m4m4m4m4");
  assert.equal(focused(), part("m4m4m4m4", "text"));
  // The list in another order: still m4's, in m4's card only, where it went.
  agent.queue = [...agent.queue].reverse();
  await refresh();
  assert.deepEqual(rows(), ["m4m4m4m4", "m3m3m3m3", "m2m2m2m2", "m0m0m0m0"]);
  assert.equal(said($("#standin-reader-h")), "Message 1 of 4");
  assert.equal($("#standin-reader").querySelectorAll(".standin-compose").length, 1);
  assert.equal(said(part("m4m4m4m4", "h")), "Your answer to Nestor Wilke");
  assert.equal(said(part("m4m4m4m4", "to")), "Goes to Nestor Wilke in Design review, quoting their question.");
  assert.ok(part("m4m4m4m4", "notice").hidden, "where it goes didn't change");
  // Moving away and back finds it as it was; no other message has it.
  for (const id of ["m3m3m3m3", "m0m0m0m0"]) {
    await open(id);
    assert.equal($("#standin-reader").querySelector(".standin-compose"), null, id);
  }
  await open("m4m4m4m4");
  assert.equal(part("m4m4m4m4", "text").value, "The notes are in the wiki.");
  // Sent, it goes to m4, where it was shown to go, without asking.
  routes["POST /api/standin/queue/m4m4m4m4/answer"] = ({ text }) => {
    const m4 = agent.queue.find((e) => e.id === "m4m4m4m4");
    const answered = agentDone("m4m4m4m4", { ...m4, waits: false, done_ms: AT, answers: [{ text, at_ms: AT, sent: { at: SECS, result: "posted" } }] });
    return { queue: agent.queue, answered };
  };
  const sending = sendReply("m4m4m4m4");
  assert.ok(!$("#confirm-dialog").open, "where it goes didn't change: it doesn't ask");
  await sending;
  assert.deepEqual(posts().map((r) => [r.path, r.body]),
    [["/api/standin/queue/m4m4m4m4/answer", { text: "The notes are in the wiki.", send: true, topic: null, drafted: false }]]);
  assert.equal(toasts.at(-1), "Sent your answer to Nestor Wilke");
});

atEachWidth("After Done, and after a send, the next message that waits shows, focus on its first button", async () => {
  // Done on m1: m2 shows next, focus on its first button, Send.
  routes["POST /api/standin/queue/m1m1m1m1/done"] = () => {
    const m1 = agent.queue.find((e) => e.id === "m1m1m1m1");
    const done = agentDone("m1m1m1m1", { ...m1, waits: false, done_ms: AT });
    return { queue: agent.queue, done };
  };
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-done");
  assert.deepEqual(posts().map((r) => r.path), ["/api/standin/queue/m1m1m1m1/done"]);
  assert.equal(toasts.at(-1), "Marked done: Megan Bowen's question");
  assert.deepEqual(rows(), ["m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m2m2m2m2");
  assert.equal(rowOf("m2m2m2m2").getAttribute("aria-current"), "true");
  assert.ok(reading(), "the reading pane still shows");
  assert.equal(focused(), cardOf("m2m2m2m2").querySelector(".standin-draft-send"));

  // Send on m2's held reply: m3 shows next, focus on Grade….
  routes["POST /api/standin/queue/m2m2m2m2/send"] = () => {
    const m2 = agent.queue.find((e) => e.id === "m2m2m2m2");
    const draft = agentDone("m2m2m2m2", { ...m2, waits: false, done_ms: AT, draft: { ...m2.draft, sent: { at: SECS, result: "posted" } } });
    return { queue: agent.queue, draft };
  };
  await fire(focused(), "click");
  assert.deepEqual(posts().at(-1).path, "/api/standin/queue/m2m2m2m2/send");
  assert.equal((posts().at(-1).key ?? "").length, 32);
  assert.equal(toasts.at(-1), "Sent the stand-in's answer to Adele Vance");
  assert.deepEqual(rows(), ["m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m3m3m3m3");
  assert.equal(focused(), cardOf("m3m3m3m3").querySelector(".standin-grade"));

  // A reply sent on the last message: the nearest before it that waits shows.
  routes["POST /api/standin/queue/m4m4m4m4/answer"] = ({ text }) => {
    const m4 = agent.queue.find((e) => e.id === "m4m4m4m4");
    const answered = agentDone("m4m4m4m4", { ...m4, waits: false, done_ms: AT, answers: [{ text, at_ms: AT, sent: { at: SECS, result: "posted" } }] });
    return { queue: agent.queue, answered };
  };
  $("#standin-reader-next").focus();
  await fire($("#standin-reader-next"), "click");
  assert.equal(S.standinState.selected, "m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  await type(part("m4m4m4m4", "text"), "The notes are in the wiki.");
  await sendReply("m4m4m4m4");
  assert.deepEqual(posts().map((r) => r.path), ["/api/standin/queue/m1m1m1m1/done", "/api/standin/queue/m2m2m2m2/send",
    "/api/standin/queue/m4m4m4m4/answer"]);
  assert.deepEqual(rows(), ["m3m3m3m3"]);
  assert.equal(S.standinState.selected, "m3m3m3m3");
  assert.ok(reading());
  assert.equal(focused(), cardOf("m3m3m3m3").querySelector(".standin-grade"));
});

atEachWidth("A held reply's own Send waits while a reply to it is being written, hidden too", async () => {
  const quickSend = () => cardOf("m2m2m2m2").querySelector(".standin-message-bar .standin-draft-send");
  await open("m2m2m2m2");
  assert.ok(!quickSend().disabled);
  // Edit…: only the reply's own Send sends what was typed.
  await press("m2m2m2m2", ".standin-draft-edit");
  await type(part("m2m2m2m2", "text"), "On Friday.");
  assert.ok(quickSend().disabled, "the bar's Send would post the draft as stored, not as edited");
  await fire(part("m2m2m2m2", "hide"), "click");
  assert.ok(quickSend().disabled, "hidden, the reply still waits to be sent");
  await confirming(() => fire(heldOf("m2m2m2m2").querySelector(".standin-compose-drop"), "click"),
    "Discard your edits to the answer?", "Discard", true);
  assert.ok(!quickSend().disabled, "discarded, Send posts the draft again");
  // Answer… too.
  await press("m2m2m2m2", ".standin-answer");
  assert.ok(quickSend().disabled);
  assert.deepEqual(posts(), []);
});

atEachWidth("A refresh that lists newer messages first keeps the row picked, and focused, in the list", async () => {
  const older = Array.from({ length: 15 }, (_, i) => message(`o${String(i).padStart(7, "0")}`, 6 + i, LEE,
    { decision: "skip", reason: "it isn't a question for Alice", question: `Older question ${i}` }));
  agent.log = [...agent.log, ...older];
  await refresh();
  await view("all");
  assert.equal(rows().length, 20);
  const last = older.at(-1).id;
  assert.equal(rows().at(-1), last);
  await open(last);
  if (!narrow) rowOf(last).focus();
  // A newer message comes first: the row picked, 21st now, stays.
  agent.log = [message("n0n0n0n0", 0, LEE, { decision: "skip", reason: "it isn't a question for Alice" }), ...agent.log];
  await refresh();
  assert.equal(rows().length, 21);
  assert.equal(rows().at(-1), last);
  assert.equal(rowOf(last).getAttribute("aria-current"), "true");
  if (narrow) await back();
  assert.equal(focused(), rowOf(last));
  // Picking another view lists from its first rows again.
  await view("waiting");
  await view("all");
  assert.equal(rows().length, 20);
});

atEachWidth("A reply to a message that left the queue and the log stays to read and discard, sending nothing", async () => {
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  await type(part("m4m4m4m4", "text"), "The notes are in the wiki.");
  agent.queue = agent.queue.filter((e) => e.id !== "m4m4m4m4");
  agent.log = agent.log.filter((e) => e.id !== "m4m4m4m4");
  await refresh();
  // Still picked, as the reply last knew it, nothing of it sendable.
  assert.equal(S.standinState.selected, "m4m4m4m4");
  assert.ok(shows(cardOf("m4m4m4m4")));
  assert.equal(part("m4m4m4m4", "text").value, "The notes are in the wiki.");
  assert.ok(part("m4m4m4m4", "submit").disabled);
  assert.ok(!part("m4m4m4m4", "notice").hidden);
  assert.equal(cardOf("m4m4m4m4").querySelector(".standin-message-bar .standin-entry-actions"), null);
  // Read away from, All messages lists it with its unsent reply, to come back to.
  await open("m1m1m1m1");
  await open("m4m4m4m4");
  assert.deepEqual(unsent(), ["m4m4m4m4"]);
  assert.equal(part("m4m4m4m4", "text").value, "The notes are in the wiki.");
  // Discarded, after asking, it goes from the list.
  await confirming(() => fire(part("m4m4m4m4", "cancel"), "click"), "Discard your answer?", "Discard", true);
  assert.equal(rowOf("m4m4m4m4"), null);
  assert.equal(S.standinState.selected, null);
  assert.deepEqual(posts(), []);
});

atEachWidth("Done or Send finished after another message is picked leaves the pane and focus on that one", async () => {
  const later = (route, finish) => {
    let release;
    routes[route] = () => new Promise((resolve) => {
      release = () => resolve(finish());
    });
    return () => release();
  };
  const elsewhere = async () => {
    await open("m4m4m4m4");
    const answer = cardOf("m4m4m4m4").querySelector(".standin-answer");
    answer.focus();
    return answer;
  };
  const doneLater = later("POST /api/standin/queue/m1m1m1m1/done", () => {
    const m1 = agent.queue.find((e) => e.id === "m1m1m1m1");
    return { queue: agent.queue, done: agentDone("m1m1m1m1", { ...m1, waits: false, done_ms: AT }) };
  });
  await open("m1m1m1m1");
  cardOf("m1m1m1m1").querySelector(".standin-done").focus();
  const marking = fire(cardOf("m1m1m1m1").querySelector(".standin-done"), "click");
  await elsewhere();
  doneLater();
  await marking;
  assert.equal(toasts.at(-1), "Marked done: Megan Bowen's question");
  assert.equal(S.standinState.selected, "m4m4m4m4");
  assert.equal(focused(), cardOf("m4m4m4m4").querySelector(".standin-answer"));

  const sendLater = later("POST /api/standin/queue/m2m2m2m2/send", () => {
    const m2 = agent.queue.find((e) => e.id === "m2m2m2m2");
    return { queue: agent.queue, draft: agentDone("m2m2m2m2", { ...m2, waits: false, done_ms: AT, draft: { ...m2.draft, sent: { at: SECS, result: "posted" } } }) };
  });
  await open("m2m2m2m2");
  cardOf("m2m2m2m2").querySelector(".standin-draft-send").focus();
  const sending = fire(cardOf("m2m2m2m2").querySelector(".standin-draft-send"), "click");
  await elsewhere();
  sendLater();
  await sending;
  assert.equal(toasts.at(-1), "Sent the stand-in's answer to Adele Vance");
  assert.equal(S.standinState.selected, "m4m4m4m4");
  assert.equal(focused(), cardOf("m4m4m4m4").querySelector(".standin-answer"));
});

atEachWidth("Taking the mark off an answer that still waits shows it unmarked", async () => {
  agentChanges("m4m4m4m4", (e) => ({ ...e, mark: "right" }));
  await refresh();
  await open("m4m4m4m4");
  const pressed = () => ["right", "wrong"].filter((v) => cardOf("m4m4m4m4").querySelector(`.standin-mark-${v}`).getAttribute("aria-pressed") === "true");
  assert.deepEqual(pressed(), ["right"]);
  // The agent's entry, its mark taken off, has none.
  routes["POST /api/standin/log/m4m4m4m4/mark"] = ({ mark }) => {
    assert.equal(mark, null);
    agentChanges("m4m4m4m4", ({ mark: _, ...e }) => e);
    return { marked: agent.log.find((e) => e.id === "m4m4m4m4") };
  };
  await press("m4m4m4m4", ".standin-mark-right");
  assert.equal(toasts.at(-1), "Took the mark off Nestor Wilke's answer");
  assert.deepEqual(pressed(), []);
  assert.ok(said(cardOf("m4m4m4m4").querySelector(".standin-mark")).startsWith("Was it right?"));
});

atEachWidth("A reply's topics follow the topics added and removed while it is written", async () => {
  S.standinState.info = { topics: [] };
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-answer");
  await type(part("m1m1m1m1", "text"), "Yes, by Friday.");
  assert.ok(part("m1m1m1m1", "save").disabled);
  assert.deepEqual(part("m1m1m1m1", "topic").querySelectorAll("option").map((o) => o.value), []);
  // A topic added in Set up…: Save to topic offers it.
  S.standinState.info = { topics: [{ name: "release" }, { name: "design" }] };
  await open("m2m2m2m2");
  await open("m1m1m1m1");
  assert.ok(!part("m1m1m1m1", "save").disabled);
  assert.deepEqual(part("m1m1m1m1", "topic").querySelectorAll("option").map((o) => o.value), ["release", "design"]);
  part("m1m1m1m1", "save").checked = true;
  await fire(part("m1m1m1m1", "save"), "change");
  part("m1m1m1m1", "topic").value = "design";
  await fire(part("m1m1m1m1", "topic"), "change");
  // Another removed: the one picked stays picked.
  S.standinState.info = { topics: [{ name: "design" }] };
  S.renderStandinQueue();
  assert.deepEqual(part("m1m1m1m1", "topic").querySelectorAll("option").map((o) => o.value), ["design"]);
  assert.equal(part("m1m1m1m1", "topic").value, "design");
  assert.equal(part("m1m1m1m1", "text").value, "Yes, by Friday.");
  // None left: nothing to save to.
  S.standinState.info = { topics: [] };
  S.renderStandinQueue();
  assert.ok(part("m1m1m1m1", "save").disabled);
  assert.ok(!part("m1m1m1m1", "save").checked);
  assert.deepEqual(posts(), []);
});

// ---------- a draft's suggested kind of response (#3044) and its questions (#3045) ----------

/// Routes the draft of message `id` to `answers` in turn, one per request.
function drafts(id, ...answers) {
  routes[`POST /api/standin/queue/${id}/draft`] = () => answers.shift() ?? assert.fail("one draft too many");
}
/// The draft requests' bodies, in order.
const draftBodies = () => posts().filter((r) => r.path.endsWith("/draft")).map((r) => r.body);
/// The question boxes of the reply to `id`: each question's label, answer and From hint.
function questionsOf(id) {
  return part(id, "questions-list").querySelectorAll("textarea").map((box) => ({
    question: said($(`label[for="${box.id}"]`)),
    answer: box.value,
    from: $(`#${box.id}-from`) ? said($(`#${box.id}-from`)) : null,
  }));
}

atEachWidth("A draft says which kind of response it suggests and why, above Your answer, with that kind's action", async () => {
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  assert.ok(part("m4m4m4m4", "kind").hidden, "no suggestion before a draft");
  assert.ok(part("m4m4m4m4", "questions").hidden, "no questions before a draft");
  drafts("m4m4m4m4",
    { kind: "confirm", why: "they only ask whether the notes are where they were", answer: "Yes, still in the wiki.", sources: [] },
    { kind: "answer", why: "you asked for a reply", answer: "The notes are in the wiki, under Release.", sources: [] });
  part("m4m4m4m4", "draft").focus();
  await fire(part("m4m4m4m4", "draft"), "click");
  // The suggestion and why show above Your answer, and a written kind fills it.
  const fields = replyOf("m4m4m4m4").children;
  assert.ok(fields.indexOf(part("m4m4m4m4", "kind")) < fields.indexOf(part("m4m4m4m4", "text").parentNode));
  assert.ok(shows(part("m4m4m4m4", "kind")));
  assert.equal(words(part("m4m4m4m4", "kind-body").querySelector("p")), "Suggested: Confirm in writing.");
  assert.equal(said(part("m4m4m4m4", "kind-why")), "Why: They only ask whether the notes are where they were.");
  assert.equal(part("m4m4m4m4", "text").value, "Yes, still in the wiki.");
  assert.equal(focused(), part("m4m4m4m4", "text"));
  assert.equal(toasts.at(-1), "Drafted your answer: read it before you send it");
  assert.equal(said(part("m4m4m4m4", "kind-send")), "Send");
  assert.equal(said(part("m4m4m4m4", "anyway")), "Draft a reply anyway");
  assert.equal(part("m4m4m4m4", "react"), null);
  assert.equal(part("m4m4m4m4", "kind-done"), null);
  for (const name of ["kind-send", "anyway"]) {
    assert.equal(part("m4m4m4m4", name).getAttribute("aria-describedby"), "standin-compose-m4m4m4m4-kind-why");
    assert.ok(!part("m4m4m4m4", name).className.split(" ").includes("primary"), "the form keeps one primary button");
  }
  // Draft a reply anyway asks for an answer in writing.
  part("m4m4m4m4", "anyway").focus();
  await fire(part("m4m4m4m4", "anyway"), "click");
  assert.deepEqual(draftBodies(), [{}, { kind: "answer" }]);
  assert.equal(words(part("m4m4m4m4", "kind-body").querySelector("p")), "Suggested: Answer in writing.");
  assert.equal(part("m4m4m4m4", "text").value, "The notes are in the wiki, under Release.");
  // Undo brings back the confirmation and its suggestion.
  await fire(part("m4m4m4m4", "undo"), "click");
  assert.equal(part("m4m4m4m4", "text").value, "Yes, still in the wiki.");
  assert.equal(words(part("m4m4m4m4", "kind-body").querySelector("p")), "Suggested: Confirm in writing.");
  // Its Send sends Your answer to the asker.
  routes["POST /api/standin/queue/m4m4m4m4/answer"] = ({ text }) => {
    const m4 = agent.queue.find((e) => e.id === "m4m4m4m4");
    const answered = agentDone("m4m4m4m4", { ...m4, waits: false, done_ms: AT, answers: [{ text, at_ms: AT, sent: { at: SECS, result: "posted" } }] });
    return { queue: agent.queue, answered };
  };
  part("m4m4m4m4", "kind-send").focus();
  await fire(part("m4m4m4m4", "kind-send"), "click");
  assert.deepEqual(posts().at(-1).body, { text: "Yes, still in the wiki.", send: true, topic: null, drafted: true });
  assert.equal(toasts.at(-1), "Sent your answer to Nestor Wilke");
});

atEachWidth("An FYI leaves Your answer empty, whatever advice the model wrote, and Mark done marks the message done", async () => {
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-answer");
  drafts("m1m1m1m1",
    { kind: "fyi", why: "Megan only shares the new date", answer: "No reply needed: just note the date.", sources: [] },
    { kind: "fyi", why: "Megan only shares the new date (the model wrote no reply, though you asked for one)", answer: "Skip the reply here", sources: [] });
  part("m1m1m1m1", "draft").focus();
  await fire(part("m1m1m1m1", "draft"), "click");
  assert.equal(part("m1m1m1m1", "text").value, "", "advice about replying never reaches Your answer");
  assert.equal(words(part("m1m1m1m1", "kind-body").querySelector("p")), "Suggested: Nothing needed: it's for your information.");
  assert.equal(said(part("m1m1m1m1", "kind-done")), "Mark done");
  assert.equal(part("m1m1m1m1", "kind-send"), null);
  assert.equal(focused(), part("m1m1m1m1", "kind-done"));
  assert.equal(toasts.at(-1), "The stand-in suggests: Nothing needed: it's for your information");
  // Draft a reply anyway, when the model still suggests an FYI, leaves Your answer as it was.
  await type(part("m1m1m1m1", "text"), "Noted, thanks");
  await fire(part("m1m1m1m1", "anyway"), "click");
  assert.deepEqual(draftBodies(), [{}, { kind: "answer" }]);
  assert.equal(part("m1m1m1m1", "text").value, "Noted, thanks", "the advice never takes the place of the owner's words");
  assert.equal(words(part("m1m1m1m1", "kind-body").querySelector("p")), "Suggested: Nothing needed: it's for your information.");
  assert.equal(toasts.at(-1), "The model still suggests: Nothing needed: it's for your information. Write the reply yourself, or draft again");
  routes["POST /api/standin/queue/m1m1m1m1/done"] = () => {
    const m1 = agent.queue.find((e) => e.id === "m1m1m1m1");
    const done = agentDone("m1m1m1m1", { ...m1, waits: false, done_ms: AT });
    return { queue: agent.queue, done };
  };
  await fire(part("m1m1m1m1", "kind-done"), "click");
  assert.deepEqual(posts().map((r) => r.path), ["/api/standin/queue/m1m1m1m1/draft", "/api/standin/queue/m1m1m1m1/draft", "/api/standin/queue/m1m1m1m1/done"]);
  assert.equal(toasts.at(-1), "Marked done: Megan Bowen's question");
  assert.deepEqual(rows(), ["m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m2m2m2m2", "the next message that waits shows");
  assert.ok(cardOf("m2m2m2m2").contains(focused()));
  assert.deepEqual(unsent(), [], "the reply went with the message");
});

atEachWidth("A reaction is added with React, or stays a suggestion where reactions are refused, saying why", async () => {
  await open("m1m1m1m1");
  await press("m1m1m1m1", ".standin-answer");
  drafts("m1m1m1m1", { kind: "react", why: "a thumbs-up is all this needs", emoji: "thumbs-up", answer: "", sources: [] });
  await fire(part("m1m1m1m1", "draft"), "click");
  assert.equal(words(part("m1m1m1m1", "kind-body").querySelector("p")),
    "Suggested: React with an emoji instead of replying: 👍 (acknowledged).");
  assert.equal(said(part("m1m1m1m1", "react")), "React 👍");
  assert.equal(focused(), part("m1m1m1m1", "react"));
  assert.equal(part("m1m1m1m1", "text").value, "");
  routes["POST /api/standin/queue/m1m1m1m1/react"] = () => ({ reacted: false, why: "reactions are off for this chat" });
  await fire(part("m1m1m1m1", "react"), "click");
  assert.equal(part("m1m1m1m1", "kind-status").getAttribute("role"), "status");
  assert.equal(said(part("m1m1m1m1", "kind-status")), "Not added: the reaction 👍 stays a suggestion. Reactions are off for this chat.");
  assert.equal(said(part("m1m1m1m1", "kind-error")), "");
  // A refusal of the request shows in the server's words.
  routes["POST /api/standin/queue/m1m1m1m1/react"] = undefined;
  await fire(part("m1m1m1m1", "react"), "click");
  stray.length = 0;
  assert.equal(said(part("m1m1m1m1", "kind-error")), "no route POST /api/standin/queue/m1m1m1m1/react");
  assert.equal(said(part("m1m1m1m1", "react")), "React 👍");
  // A reaction added marks the message done: the reply goes with it, and the next one shows.
  routes["POST /api/standin/queue/m1m1m1m1/react"] = () => {
    const m1 = agent.queue.find((e) => e.id === "m1m1m1m1");
    const entry = agentDone("m1m1m1m1", { ...m1, waits: false, done_ms: AT });
    return { reacted: true, entry, queue: agent.queue };
  };
  await fire(part("m1m1m1m1", "react"), "click");
  assert.equal(toasts.at(-1), "Reacted with 👍 to Megan Bowen's message, and marked it done");
  assert.deepEqual(posts().filter((r) => r.path.endsWith("/react")).map((r) => r.body),
    [{ emoji: "thumbs-up" }, { emoji: "thumbs-up" }, { emoji: "thumbs-up" }]);
  assert.deepEqual(rows(), ["m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(S.standinState.selected, "m2m2m2m2", "the next message that waits shows");
  assert.ok(cardOf("m2m2m2m2").contains(focused()));
  assert.deepEqual(unsent(), [], "the reply went with the message");
});

atEachWidth("A held draft that sends no text shows its suggestion, not the model's advice, and offers no Send", async () => {
  agentChanges("m2m2m2m2", (e) => ({
    ...e, draft: { kind: "owner", why: "it asks you to commit to a date", answer: "Tell Adele you'll check.", topic: "release", sources: [] },
    held_draft: { text: "Tell Adele you'll check.", topic: "release", sources: [] },
  }));
  await refresh();
  await open("m2m2m2m2");
  const draft = cardOf("m2m2m2m2").querySelector(".standin-draft");
  assert.equal(said(draft.querySelector(".standin-draft-kind")), "Suggested: Only you can decide. It asks you to commit to a date.");
  assert.ok(!said(draft).includes("Tell Adele"), "the advice isn't shown as an answer");
  assert.equal(cardOf("m2m2m2m2").querySelector(".standin-draft-send"), null);
  await press("m2m2m2m2", ".standin-answer");
  assert.equal(part("m2m2m2m2", "text").value, "");
  assert.ok(shows(part("m2m2m2m2", "kind")));
  assert.equal(words(part("m2m2m2m2", "kind-body").querySelector("p")), "Suggested: Only you can decide.");
  assert.deepEqual(part("m2m2m2m2", "kind-body").querySelectorAll("button").map(said), ["Draft a reply anyway"]);
  assert.deepEqual(posts(), []);
});

atEachWidth("The stand-in's questions show with where each comes from; Draft again sends the answers given, Skip and draft none", async () => {
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  const asked = [
    { question: "Which release does Nestor mean?", from: "Nestor Wilke in Design review" },
    { question: "Are the notes final?", from: "Megan Bowen's earlier message" },
  ];
  drafts("m4m4m4m4",
    { kind: "answer", why: "Nestor asks for a link", answer: "", questions: asked, kept_answers: [], sources: [] },
    {
      kind: "answer", why: "Nestor asks for a link", answer: "The 2.0 notes are in the wiki.", questions: [asked[1]],
      kept_answers: [{ question: asked[0].question, from: "", answer: "The 2.0 release" }], sources: [],
    },
    { kind: "answer", why: "Nestor asks for a link", answer: "The notes are in the wiki.", sources: [] });
  await fire(part("m4m4m4m4", "draft"), "click");
  assert.equal(toasts.at(-1), "The stand-in asks you first: answer its questions, then Draft again");
  const fields = replyOf("m4m4m4m4").children;
  assert.ok(fields.indexOf(part("m4m4m4m4", "questions")) < fields.indexOf(part("m4m4m4m4", "text").parentNode));
  assert.ok(shows(part("m4m4m4m4", "questions")));
  assert.equal(said(part("m4m4m4m4", "questions").querySelector("legend")), "The stand-in's questions for you");
  assert.deepEqual(questionsOf("m4m4m4m4"), [
    { question: asked[0].question, answer: "", from: "From: Nestor Wilke in Design review" },
    { question: asked[1].question, answer: "", from: "From: Megan Bowen's earlier message" },
  ]);
  assert.equal(focused(), part("m4m4m4m4", "question-0"), "focus goes to the first question");
  assert.equal(part("m4m4m4m4", "question-0").getAttribute("aria-describedby"),
    "standin-compose-m4m4m4m4-question-0-from standin-compose-m4m4m4m4-questions-hint");
  // Draft again sends the answers given; the empty one stays open.
  await type(part("m4m4m4m4", "question-0"), "  The 2.0 release ");
  part("m4m4m4m4", "again").focus();
  await fire(part("m4m4m4m4", "again"), "click");
  assert.deepEqual(draftBodies()[1], { answers: [{ question: asked[0].question, answer: "The 2.0 release" }] });
  assert.equal(part("m4m4m4m4", "text").value, "The 2.0 notes are in the wiki.");
  assert.deepEqual(questionsOf("m4m4m4m4"), [
    { question: asked[1].question, answer: "", from: "From: Megan Bowen's earlier message" },
    { question: asked[0].question, answer: "  The 2.0 release ", from: null },
  ], "a question answered stays, with its answer, to change");
  assert.equal(focused(), part("m4m4m4m4", "text"));
  assert.equal(toasts.at(-1), "Drafted your answer: read it before you send it");
  // Skip and draft drafts an answer without them.
  await fire(part("m4m4m4m4", "skip"), "click");
  assert.deepEqual(draftBodies()[2], { kind: "answer" });
  assert.equal(part("m4m4m4m4", "text").value, "The notes are in the wiki.");
  assert.ok(shows(part("m4m4m4m4", "questions")), "a draft that says nothing of questions keeps them");
});

atEachWidth("The stand-in's open questions and your kept answers come back with the message after a reload", async () => {
  agentChanges("m4m4m4m4", (e) => ({
    ...e,
    questions: [{ question: "Are the notes final?", from: "Megan Bowen's earlier message" }],
    kept_answers: [{ question: "Which release does Nestor mean?", answer: "The 2.0 release" }],
  }));
  await refresh();
  // A reload: no reply is kept on the page.
  vm.runInContext("standinComposers.clear();", sandbox);
  S.renderStandinQueue();
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  assert.deepEqual(questionsOf("m4m4m4m4"), [
    { question: "Are the notes final?", answer: "", from: "From: Megan Bowen's earlier message" },
    { question: "Which release does Nestor mean?", answer: "The 2.0 release", from: null },
  ]);
  assert.ok(shows(part("m4m4m4m4", "questions")));
  assert.deepEqual(posts(), []);
});

atEachWidth("Clearing a kept answer opens its question again, and each answer box takes what Draft takes", async () => {
  const kept = "Which release does Nestor mean?";
  agentChanges("m4m4m4m4", (e) => ({ ...e, questions: [], kept_answers: [{ question: kept, answer: "The 2.0 release" }] }));
  await refresh();
  vm.runInContext("standinComposers.clear();", sandbox);
  S.renderStandinQueue();
  await open("m4m4m4m4");
  await press("m4m4m4m4", ".standin-answer");
  assert.equal(part("m4m4m4m4", "question-0").getAttribute("maxlength"), "1000", "the agent takes at most 1,000 characters an answer");
  drafts("m4m4m4m4", { kind: "owner", why: "Waits for your answer", answer: "", questions: [{ question: kept, from: "the question" }], kept_answers: [], sources: [] });
  await type(part("m4m4m4m4", "question-0"), "");
  await fire(part("m4m4m4m4", "again"), "click");
  assert.deepEqual(draftBodies(), [{ answers: [{ question: kept, answer: "" }] }], "the cleared answer is sent empty, so the agent drops it");
  assert.deepEqual(questionsOf("m4m4m4m4"), [{ question: kept, answer: "", from: "From: the question" }], "the old answer doesn't come back");
});
