// Cases for the next steps in Microsoft 365 an answer offers (#1745, ui/app/22-chat-actions.js),
// run by tests/ui.rs: under an answer of the Ask conversation open, a card each, at most 6, none
// when no step can be taken, and a line while they are proposed. Each card shows its kind, target
// and summary, and exactly its change: a mail's recipients, subject and first lines (a reply's as
// the mail it answers has them); a meeting's title, time and response, and any new time it
// proposes (as the agent read the meeting, else saying it couldn't); any other change's
// verb, path and the start of its body. The owner
// edits a draft's words and recipients in its card, and removes a recipient the question and the
// answer don't name, which the card flags. The button names the action and signs off exactly the
// change shown, by its digest; a draft edited since needs a new sign-off; while the change is made,
// and after, nothing can send it again, after a reload too. A reply's card says what its draft
// used, and Context… redrafts it with the sources the owner ticks (#2826). A reminder's card makes it
// a meeting and a meeting's a reminder, a meeting without attendees asking who to invite (#4261).
// The card says how it ended (done with
// the item's link, refused with who can fix it, failed with why, of unknown outcome), or what it
// lacks to be made, offering its draft to copy and its item to open. The page is ui/index.html's
// markup and app.js's own code on the small fake page of tests/fake-page.cjs, the agent played by
// a fake fetch over one conversation, as GET /api/chat/conversations/{id} answers with it.
const assert = require("node:assert/strict");
// A button busy while its request runs (#2670): aria-disabled, never disabled.
const busyHeld = (b) => Boolean(b) && b.getAttribute("aria-disabled") === "true" && !b.disabled;
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");
const css = read("app.css");

// ---------- the agent ----------
const ME = "a".repeat(64);
const LAUNCH = "https://teams.microsoft.com/l/message/19:launch@thread.v2/1700000000000";
const SYNC = "https://outlook.office.com/calendar/item/AAMkSync";
const BOARD = "https://outlook.office.com/calendar/item/AAMkBoard";
const UTC = (day, hour, minute = 0) => ({ dateTime: `2026-05-${day}T${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}:00`, timeZone: "UTC" });
const PLAN = "Hi all,\n\nHere is the final plan.\nLaunch is on Friday.\nThe deck is ready.\nThe budget is confirmed.\nSee you there.";
/** An action as GET /api/chat/conversations/{id} shows it (src/chat_actions.rs, Action::view): a
 * draft that can be made, unless `more` says otherwise. */
const action = (id, task, kind, kindText, verb, more) => ({
  id, task, kind, kind_text: kindText, verb, because: "the words it comes from", tool_offered: true, proposed_ms: 100,
  state: "draft", digest: `${id}-digest-1`, shown: "**Action**", flagged: [], copy: "", available: true, missing: null,
  missing_kind: null, ...more,
});
/** How an action that ended shows: never editable, never available, nothing missing. */
const ended = (state, end, more = {}) => ({ state, ended: { at_ms: 900, ...end }, editable: [], available: false, ...more });
const ACTIONS = [
  action("a1", 11, "teams_reply", "Reply in Teams", "Send", {
    target: "the launch chat", summary: "Tell Ana the deck is ready", web_url: LAUNCH,
    change: { tool: "create_entity", path: "/chats/19:launch@thread.v2/messages", body: { body: { contentType: "text", content: "The deck is ready: I'll post it this afternoon." } } },
    fields: { text: "The deck is ready: I'll post it this afternoon." }, editable: ["text"], copy: "The deck is ready: I'll post it this afternoon.",
  }),
  action("a2", 11, "mail_send", "Send a mail", "Send", {
    target: "the launch team", summary: "Send the launch team the final plan",
    change: {
      tool: "do_action", path: "/me/sendMail",
      body: { message: { subject: "Final launch plan", body: { contentType: "Text", content: PLAN },
        toRecipients: [{ emailAddress: { address: "launch@contoso.example" } }, { emailAddress: { address: "eve@fabrikam.example" } }],
        ccRecipients: [{ emailAddress: { address: "ana@contoso.example" } }] } },
    },
    fields: { subject: "Final launch plan", text: PLAN, to: ["launch@contoso.example", "eve@fabrikam.example"], cc: ["ana@contoso.example"], bcc: [] },
    editable: ["subject", "text", "to", "cc", "bcc"], flagged: ["eve@fabrikam.example"], left_out: ["mallory@fabrikam.example"],
    bound: { kind: "send", text: PLAN, destination: "the launch team", audience: ["launch@contoso.example", "eve@fabrikam.example", "ana@contoso.example"], digest: "a2-digest-1" },
    copy: `To: launch@contoso.example, eve@fabrikam.example\nCc: ana@contoso.example\nSubject: Final launch plan\n\n${PLAN}`,
  }),
  action("a3", 11, "meeting_accept", "Accept a meeting", "Accept", {
    target: "the launch review on Thursday", summary: "Accept Carol's launch review",
    change: { tool: "do_action", path: "/me/events/AAMkReview/accept", body: { comment: "See you there.", sendResponse: true } },
    item: { subject: "Launch review", start: UTC("07", 14), end: UTC("07", 15) },
    fields: { text: "See you there." }, signed_off: { digest: "a3-digest-1", at_ms: 800 }, copy: "See you there.",
    ...ended("making", {}), ended: undefined,
  }),
  action("a4", 11, "mail_reply", "Reply to a mail", "Send", {
    target: "Ben's mail about the budget", summary: "Confirm the budget to Ben",
    change: { tool: "do_action", path: "/me/messages/AAMkBen/reply", body: { comment: "Thanks Ben, the budget is confirmed." } },
    item: { subject: "Budget for Friday", from: "ben@contoso.example", to: ["finance@contoso.example"] },
    fields: { text: "Thanks Ben, the budget is confirmed.", to: [], cc: [], bcc: [] }, copy: "Thanks Ben, the budget is confirmed.",
    ...ended("done", { text: "Done", link: "https://outlook.office.com/mail/sentitems/id/AAMkSent" }),
  }),
  action("a5", 11, "meeting_decline", "Decline a meeting", "Decline", {
    target: "the board meeting", summary: "Decline the board meeting", web_url: BOARD,
    change: { tool: "do_action", path: "/me/events/AAMkBoard/decline", body: { sendResponse: false } },
    fields: { text: "" }, copy: "",
    ...ended("refused", {
      text: "Refused by policy: the do_action tool answered 403: the Work IQ MCP policy blocks it", who: "admin",
      fix: "change the Work IQ MCP policy in the Microsoft 365 admin center (Agents, Tools, Work IQ MCP); it takes up to 24 hours to apply; Proofkin does not retry",
    }),
  }),
  action("a6", 11, "event_time", "Move an event you organize", "Move", {
    target: "the launch rehearsal", summary: "Move the rehearsal to 4 PM",
    change: { tool: "update_entity", path: "/me/events/AAMkRehearsal", ifMatch: "W/\"DwAAABYAAAA\"", body: {
      start: { dateTime: "2026-05-04T16:00:00", timeZone: "Pacific Standard Time" },
      end: { dateTime: "2026-05-04T16:30:00", timeZone: "Pacific Standard Time" } } },
    item: { subject: "Launch rehearsal", start: { dateTime: "2026-05-04T15:00:00.0000000", timeZone: "Pacific Standard Time" },
      end: { dateTime: "2026-05-04T15:30:00.0000000", timeZone: "Pacific Standard Time" } },
    fields: {}, copy: "When: 2026-05-04T16:00:00 (Pacific Standard Time) to 2026-05-04T16:30:00 (Pacific Standard Time)",
    ...ended("failed", { text: "Not made: you don't organize this meeting, so only its organizer can move it. Propose a new time instead" }),
  }),
  // A seventh for the same answer: an answer shows 6 at most.
  action("a7", 11, "teams_reply", "Reply in Teams", "Send", {
    target: "the launch chat", summary: "Thank Ana", change: { tool: "create_entity", path: "/chats/19:launch@thread.v2/messages", body: { body: { contentType: "text", content: "Thanks!" } } },
    fields: { text: "Thanks!" }, editable: ["text"],
  }),
  action("a8", 11, "teams_reply", "Reply in Teams", "Send", {
    target: "the launch chat", summary: "Wave at Ana", change: { tool: "create_entity", path: "/chats/19:launch@thread.v2/messages", body: { body: { contentType: "text", content: "Hi" } } },
    fields: { text: "Hi" }, ...ended("dismissed", { text: "Dismissed" }),
  }),
  action("b1", 12, "meeting_new_time", "Propose a new time for a meeting", "Propose", {
    target: "the budget sync", summary: "Propose Thursday at 3 PM", web_url: SYNC,
    change: { tool: "do_action", path: "/me/events/AAMkSync/tentativelyAccept",
      body: { proposedNewTime: { start: UTC("07", 15), end: UTC("07", 15, 30) }, sendResponse: true, comment: "Could we meet later?" } },
    item: { subject: "Budget sync", start: UTC("07", 13), end: UTC("07", 13, 30) },
    fields: { text: "Could we meet later?" }, editable: ["text"], copy: "New time: 2026-05-07T15:00:00 (UTC) to 2026-05-07T15:30:00 (UTC)\n\nCould we meet later?",
    available: false, missing_kind: "changes",
    missing: "Microsoft 365 changes are off for profile 'boss': turn them on with `proofkin workiq changes on --profile boss`, then try again",
  }),
  action("b2", 12, "reminder_create", "Create a reminder", "Create", {
    target: "your calendar", summary: "Remind you to pack the demo kit",
    change: { tool: "create_entity", path: "/me/events", body: { subject: "Pack the demo kit", start: UTC("08", 9), end: UTC("08", 9, 15),
      isReminderOn: true, reminderMinutesBeforeStart: 30, showAs: "free" } },
    fields: { subject: "Pack the demo kit", text: "" }, editable: ["subject", "text"], copy: "Subject: Pack the demo kit",
    available: false, missing_kind: "gone",
    missing: "This conversation was archived or deleted since this was proposed, so it can't be made any more: copy it or open the item instead",
  }),
  action("b3", 12, "mail_reply_all", "Reply all to a mail", "Send", {
    target: "the vendor thread", summary: "Thank everyone on the vendor thread",
    change: { tool: "do_action", path: "/me/messages/AAMkVendor/replyAll", body: { comment: "Thanks all." } },
    item: { subject: "RE: Vendor terms", from: "vera@vendor.example", to: ["sam@contoso.example", "Vera@vendor.example"], cc: ["legal@contoso.example"] },
    fields: { text: "Thanks all.", to: [], cc: [], bcc: [] }, editable: ["text", "to", "cc", "bcc"], copy: "Thanks all.",
    tool_offered: false, available: false, missing_kind: "tool",
    missing: "Work IQ doesn't offer do_action to your account: the tenant's Work IQ MCP policy blocks this change. An admin can change it in the Microsoft 365 admin center (Agents, Tools, Work IQ MCP); it takes up to 24 hours to apply",
  }),
  action("b4", 12, "event_create", "Create an event", "Create", {
    target: "your calendar", summary: "Block time to prepare the demo",
    change: { tool: "create_entity", path: "/me/events", body: { subject: "Prepare the demo", start: UTC("06", 10), end: UTC("06", 11),
      attendees: [{ emailAddress: { address: "ana@contoso.example" }, type: "required" }], location: { displayName: "Room 4" } } },
    fields: { subject: "Prepare the demo", text: "", attendees: ["ana@contoso.example"] }, copy: "Attendees: ana@contoso.example\nSubject: Prepare the demo",
    ...ended("uncertain", { text: "outcome unknown: the create_entity tool answered 504. Check in Microsoft 365 whether it was made before trying again" }),
  }),
  action("b5", 12, "event_show_as", "Change how an event shows", "Change", {
    target: "Friday's launch", summary: "Show as out of office on launch day",
    change: { tool: "update_entity", path: "/me/events/AAMkLaunch", body: { showAs: "oof" } }, fields: {}, editable: [], copy: "Show as: oof",
  }),
  action("b6", 12, "teams_reply", "Reply in Teams", "Send", {
    target: "the demo chat", summary: "Tell the demo chat you're on it",
    change: { tool: "create_entity", path: "/chats/19:demo@thread.v2/messages", body: { body: { contentType: "text", content: "On it." } } },
    fields: { text: "On it." }, editable: ["text"], copy: "On it.", available: false, missing_kind: "sign_in",
    missing: "Work IQ is not signed in for profile 'boss'; run: proofkin auth login workiq --profile boss",
  }),
];
const server = {
  conversation: {
    id: "c1", title: "What needs my answer before the launch?", named_by: "answer", created_ms: 10, updated_ms: 10, m365: true,
    with: { kind: "ask", target: "workiq", name: "Microsoft 365 Copilot" },
    messages: [
      { role: "owner", text: "What needs my answer before the launch?", at_ms: 100, task: 11 },
      { role: "answer", text: "Ana asked whether the deck is ready, and Carol invited you to the launch review.", at_ms: 110, task: 11, by: "workiq", m365: true },
      { role: "owner", text: "And my calendar this week?", at_ms: 200, task: 12 },
      { role: "answer", text: "The budget sync clashes with the demo.", at_ms: 210, task: 12, by: "local" },
      { role: "owner", text: "Anything from Ben?", at_ms: 300, task: 13 },
      { role: "answer", text: "Ben shared the budget.", at_ms: 310, task: 13, by: "workiq", m365: true },
      { role: "owner", text: "Thanks!", at_ms: 400, task: 14 },
      { role: "answer", text: "You're welcome.", at_ms: 410, task: 14, by: "local" },
    ],
    actions: ACTIONS,
    proposing: [13],
  },
  list() {
    const c = this.conversation;
    return { conversations: [{ id: c.id, title: c.title, named_by: c.named_by, with: c.with, created_ms: c.created_ms, last_activity_ms: 410,
      messages: c.messages.length, m365: true, pinned: false, answering: false }],
    kept: { how: "archive", at_hand: 1, most_at_hand: 50, archived: 0, most_archived: 1000, undo_ms: 600000 },
    settings: { retention_days: null }, limits: { at_hand: 50, archived: 1000, messages: 200, message_chars: 40000, retention_days: 3650 } };
  },
  /** Action `id` as the agent keeps it now, changed by `more`. */
  put(id, more) {
    const at = this.conversation.actions.findIndex((a) => a.id === id);
    this.conversation.actions[at] = { ...this.conversation.actions[at], ...more };
    return structuredClone(this.conversation.actions[at]);
  },
};
const requests = [];
let routes = {};
/** A request the agent answers only once the case lets it: its route waits for `held`. */
let held = null;
const served = (request) => ({
  "GET /api/chat/conversations": () => ({ body: server.list() }),
  "GET /api/chat/conversations/c1": () => ({ body: { ...structuredClone(server.conversation), last_activity_ms: 410, answering: false } }),
  "GET /api/chat/settings": () => ({ body: { settings: { retention_days: null }, limits: server.list().limits, due: 0 } }),
}[`${request.method} ${request.path}`]);

// ---------- the page ----------
const toasts = [];
const copied = [];
const sandbox = {
  document, Node, HTMLElement: Element, Event: newEvent, console,
  signIn: Promise.resolve(), authLost: false, token: "token", composerBusy: false, tracker: null,
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  navigator: { clipboard: { writeText: async (text) => { copied.push(text); } } },
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    const route = routes[`${request.method} ${p}`] ?? served(request);
    assert.ok(route, `no answer for ${request.method} ${p}`);
    if (held && request.method === "POST") await held;
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  state: { mode: "chat", tasks: [], me: { id: ME, name: "boss", providers: ["copilot"] }, trusted: [], peers: [] },
  workiq: { signed_in: true, holder: "boss", line: "ada@contoso.com", cli: false, hint: "proofkin auth login workiq --profile boss" },
  setTimeout: () => null,
  clearTimeout: () => {},
};
loadApp(sandbox, statement("const chat ="), statement("const PRIVATE_CHAT ="), statement("const chatOptionSignatures ="),
  statement("const chatList ="), statement("const CHAT_BUSY ="), statement("const CHAT_UNDO_MS ="), statement("const ICONS ="),
  statement("const chatActions ="), statement("const CHAT_ACTIONS_MOST ="), statement("const CHAT_ACTION_VERBS ="),
  statement("const CHAT_ACTION_FIXER ="), statement("const CHAT_ACTION_SHOW_AS ="), statement("const CHAT_ACTION_PEOPLE ="));
for (const file of ["chat-audience.js", "m365.js", "models.js", "plan-text.js", "plan-suggest.js"]) vm.runInContext(read(file), sandbox, { filename: file });
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  async loadWorkiq() {}, chatRefs: () => ({}),
  renderMarkdown: (text) => sandbox.el("div", { class: "md", text }),
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }) },
  // The message box as app.js's updateComposer leaves it in Chat (tests/chat_conversations.test.cjs).
  updateComposer() {
    const P = sandbox;
    const asking = P.state.mode === "chat" && P.chat.active === "ask";
    $("#chat-list").hidden = P.state.mode !== "chat";
    $("#chat-ask").hidden = !asking;
    if (!asking) $("#ask-feed").hidden = true;
    $("#private-feed").hidden = true;
    $("#feed").hidden = !$("#ask-feed").hidden;
    P.renderChatPicker();
    P.updateChatAudience();
  },
});
const P = vm.runInContext("({ chat, chatActions })", sandbox);
sandbox.chat = P.chat;

mount(index, "main", 'class="main" id="main"');
mount(index, "section", 'class="card setting" aria-labelledby="setting-chat-retention-h"');
mount(index, "section", 'class="card setting" aria-labelledby="setting-chat-context-h"');
sandbox.initChatList();
sandbox.updateComposer();

const tick = async () => {
  for (let i = 0; i < 8; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
const card = (id) => $(`[data-chat-action="${id}"]`);
const turns = () => $("#ask-feed").querySelectorAll(".ask-turn");
const steps = (turn) => turn.querySelectorAll(".chat-action").map((c) => c.getAttribute("data-chat-action"));
const badge = (id) => card(id).querySelector(".chat-action-top .tag").textContent;
const rows = (id) => {
  const change = card(id).querySelector("dl.chat-action-change");
  const terms = change.querySelectorAll("dt");
  const values = change.querySelectorAll("dd");
  return terms.map((term, at) => [term.textContent, values[at].textContent]);
};
const buttons = (id) => card(id).querySelectorAll(".chat-action-buttons button, .chat-action-buttons a").map((b) => b.textContent);
const button = (id, part) => document.getElementById(`chat-action-${id}-${part}`);
const said = (id) => button(id, "said")?.textContent ?? null;
const alert = (id) => button(id, "error").textContent;
const posted = (path) => requests.filter((r) => r.method === "POST" && r.path === path).map((r) => r.body ?? null);
const route = (id, more = "") => `/api/chat/conversations/c1/actions/${id}${more}`;
const hold = () => {
  let release;
  held = new Promise((resolve) => { release = resolve; });
  return () => {
    held = null;
    release();
  };
};

// ---------- the cases ----------
function layoutCases() {
  // The cards' look: a card each, their state in words and in the color of their edge, the
  // button that signs off on the right; no text under 12 px.
  assert.ok(index.includes('id="ask-feed" role="log"'), "the cards are in the Ask conversation's log");
  assert.match(css, /\.chat-action \{[^}]*border-inline-start: 4px solid var\(--border\);/);
  assert.match(css, /\.chat-action\[data-state="done"\] \{ border-inline-start-color: var\(--success\); \}/);
  assert.match(css, /\.chat-action-make \{ margin-inline-start: auto; \}/);
  assert.match(css, /\.chat-action-form-buttons \{[^}]*justify-content: flex-end;/);
  const rules = css.match(/\.chat-action[^{]*\{[^}]*\}/g).join("\n");
  for (const size of rules.matchAll(/font-size: ([\d.]+)px/g)) assert.ok(Number(size[1]) >= 12, `font-size ${size[1]}px`);
  assert.ok(!/style=/.test(fs.readFileSync(path.join(ui, "app", "22-chat-actions.js"), "utf8")), "no style attributes");
}

async function openCases() {
  await sandbox.loadChats();
  await fire($('[data-conversation="c1"] .chat-item-open'), "click");
  await tick();
  assert.equal(P.chat.thread.id, "c1");
  const [first, second, third, fourth] = turns();
  // At most 6 under an answer, without the one dismissed, as the agent keeps them, oldest first.
  assert.deepEqual(steps(first), ["a1", "a2", "a3", "a4", "a5", "a6"]);
  assert.equal(first.querySelector(".chat-actions-h").textContent, "Next steps in Microsoft 365");
  assert.match(first.querySelector(".chat-actions").children[1].textContent, /^Nothing changes until you press a card's button: it makes exactly the change the card shows, once/);
  assert.deepEqual(steps(second), ["b1", "b2", "b3", "b4", "b5", "b6"]);
  // While this agent's model proposes them, a line says so; with none to take, nothing shows.
  assert.equal(third.querySelector(".chat-actions [role=status]").textContent, "Looking for the next steps this answer points to…");
  assert.deepEqual(steps(third), []);
  assert.equal(fourth.querySelector(".chat-actions"), null);
}

function cardCases() {
  // Each card: its kind, its state in words, what it acts on, and what it does.
  assert.equal(card("a1").querySelector("h4").textContent, "Reply in Teams");
  assert.equal(badge("a1"), "Draft");
  assert.equal(card("a1").querySelector(".chat-action-target").textContent, "The launch chat");
  assert.equal(card("a1").querySelector(".chat-action-summary").textContent, "Tell Ana the deck is ready");
  // A Teams reply: its verb, path and the start of its body.
  assert.deepEqual(rows("a1"), [["Create", "/chats/19:launch@thread.v2/messages"], ["Message", "The deck is ready: I'll post it this afternoon."]]);
  assert.deepEqual(card("a1").querySelector("dd .mono").querySelectorAll(".whole-word").map((w) => w.textContent),
    ["/chats/19:launch@thread.v2/messages"], "a path is never broken at its slashes");
  // The button names the action and signs off what the card shows; the item opens in a new tab.
  assert.deepEqual(buttons("a1"), ["Edit", "Dismiss", "Open the item", "Send"]);
  const send = button("a1", "make");
  assert.equal(send.getAttribute("data-icon"), "send");
  assert.equal(send.getAttribute("aria-describedby"), "chat-action-a1-summary");
  assert.ok(send.className.includes("primary") && !send.disabled);
  const open = button("a1", "open");
  assert.deepEqual([open.getAttribute("href"), open.getAttribute("target"), open.getAttribute("rel"), open.getAttribute("aria-label")],
    [LAUNCH, "_blank", "noopener noreferrer", "Open the item in Microsoft 365 (opens a new tab)"]);
  // Exactly what the button signs off, folded: the change as the agent makes it, and its digest.
  const exact = card("a1").querySelector("details.chat-action-exact");
  assert.ok(!exact.open);
  assert.equal(exact.querySelector("summary").textContent, "Exact change");
  assert.match(exact.querySelector("pre").textContent, /^create_entity \/chats\/19:launch@thread\.v2\/messages\n\{\n {2}"body": \{[\s\S]*SHA-256 of the change: a1-digest-1$/);

  // A draft's trust labels (#2623), each in an element of its own: an AI draft that sent nothing
  // yet, and who gets it (its recipients, else what it acts on); and what its button approves,
  // exactly, when the agent says so. None once it is being made.
  const label = (id, kind) => card(id).querySelector(`[data-trust="${kind}"]`)?.textContent ?? null;
  assert.equal(label("a1", "draft"), "AI draft – nothing sent · to the launch chat");
  assert.equal(label("a1", "bound"), null);
  assert.equal(label("a2", "draft"), "AI draft – nothing sent · for launch@contoso.example, eve@fabrikam.example, ana@contoso.example");
  assert.equal(label("a2", "bound"),
    "Approves exactly this text, to the launch team, for launch@contoso.example, eve@fabrikam.example, ana@contoso.example: any change needs a new look");
  assert.equal(card("a2").querySelector("[data-trust=bound]").id, "chat-action-a2-bound");
  assert.equal(button("a2", "make").getAttribute("aria-describedby"), "chat-action-a2-summary chat-action-a2-flag chat-action-a2-bound",
    "the sign-off is described by the flagged recipient too");
  assert.equal(label("a3", "draft"), null);
  assert.equal(label("a3", "bound"), null);

  // A mail: its recipients (one the question and answer don't name flagged), subject and first
  // lines; the recipients the agent left out, which only what the answer quotes named.
  assert.deepEqual(rows("a2"), [
    ["To", "launch@contoso.exampleeve@fabrikam.example (not named in your question or the answer)"],
    ["Cc", "ana@contoso.example"],
    ["Subject", "Final launch plan"],
    ["Message", "Hi all,\nHere is the final plan.\nLaunch is on Friday.\nThe deck is ready.…"],
  ]);
  const flagged = card("a2").querySelector(".chat-action-person.flagged");
  assert.equal(flagged.firstElementChild.className, "visually-hidden");
  assert.equal(card("a2").querySelector(".chat-action-flag p").textContent,
    "Check the recipients: eve@fabrikam.example isn't named in your question or the answer. Remove it unless you mean to include it.");
  assert.equal(button("a2", "drop-0").getAttribute("aria-label"), "Remove eve@fabrikam.example");
  assert.equal(button("a2", "drop-0").textContent, "Remove");
  assert.match(card("a2").textContent, /Left out: mallory@fabrikam\.example\. Only what the answer quotes names this address, and quoted content never adds a recipient\./);

  // A meeting: its title and time as the agent read them, the response and whether the organizer
  // is told, and the note.
  assert.equal(card("a3").querySelector(".chat-action-target").textContent, "The launch review on Thursday");
  assert.deepEqual(rows("a3"), [["Title", "Launch review"], ["Time", `T${Date.UTC(2026, 4, 7, 14)} to T${Date.UTC(2026, 4, 7, 15)}`],
    ["Response", "Accept. The organizer is told."], ["Note", "See you there."]]);
  // Being made: nothing can send it again.
  assert.equal(badge("a3"), "Being made");
  assert.equal(card("a3").getAttribute("data-state"), "making");
  assert.equal(said("a3"), "Being made with your Microsoft 365 account. It is sent once: nothing sends it again, even after a reload.");
  assert.deepEqual(buttons("a3"), []);

  // Done, with the item's link; a reply without recipients of its own goes to the sender of the
  // mail it answers, as the agent read it, its subject that mail's.
  assert.deepEqual(rows("a4"), [["To", "ben@contoso.example"], ["Subject", "RE: Budget for Friday"], ["Message", "Thanks Ben, the budget is confirmed."]]);
  assert.equal(badge("a4"), "Done");
  assert.equal(said("a4"), "Done. Open the item");
  const item = button("a4", "said").querySelector("a");
  assert.deepEqual([item.getAttribute("href"), item.getAttribute("rel")], ["https://outlook.office.com/mail/sentitems/id/AAMkSent", "noopener noreferrer"]);
  assert.deepEqual(buttons("a4"), []);

  // Refused by policy, with who can fix it and how; the draft to copy and the item to open. A
  // meeting the agent couldn't read says so.
  assert.deepEqual(rows("a5"), [["Title", "Not read from Microsoft 365"], ["Response", "Decline. The organizer isn't told."]]);
  assert.equal(badge("a5"), "Refused by policy");
  assert.equal(said("a5"), "Refused by policy: the do_action tool answered 403: the Work IQ MCP policy blocks it.");
  assert.equal(card("a5").querySelector(".chat-action-fix").textContent,
    "An admin of your Microsoft 365 tenant can fix this: change the Work IQ MCP policy in the Microsoft 365 admin center (Agents, Tools, Work IQ MCP); it takes up to 24 hours to apply; Proofkin does not retry.");
  assert.deepEqual(buttons("a5"), ["Open the item"], "nothing to copy: the decline has no words");

  // Failed, with why; a time in a zone other than UTC shows as written, its zone said once: the
  // event's time as read, then its new one.
  assert.deepEqual(rows("a6"), [["Title", "Launch rehearsal"], ["Time", "2026-05-04 15:00 to 15:30 (Pacific Standard Time)"],
    ["New time", "2026-05-04 16:00 to 16:30 (Pacific Standard Time)"]]);
  assert.match(card("a6").querySelector(".chat-action-exact pre").textContent,
    /^update_entity \/me\/events\/AAMkRehearsal\nIf-Match: W\/"DwAAABYAAAA"\n\{/, "the exact change has its ETag");
  assert.equal(badge("a6"), "Failed");
  assert.equal(said("a6"), "Not made: you don't organize this meeting, so only its organizer can move it. Propose a new time instead.");
  assert.deepEqual(buttons("a6"), ["Copy draft"]);

  // Can't be made now: what is missing, the command whole; the draft to edit, copy or dismiss,
  // the item to open, and the button disabled, saying why.
  const start = Date.UTC(2026, 4, 7, 15);
  assert.deepEqual(rows("b1"), [["Title", "Budget sync"], ["Time", `T${Date.UTC(2026, 4, 7, 13)} to T${Date.UTC(2026, 4, 7, 13, 30)}`],
    ["New time", `T${start} to T${start + 30 * 60000}`],
    ["Response", "Tentatively accept, proposing a new time. The organizer is told."], ["Note", "Could we meet later?"]]);
  assert.equal(badge("b1"), "Can't be made now");
  assert.equal(card("b1").getAttribute("data-state"), "unavailable");
  assert.equal(said("b1"), "Microsoft 365 changes are off for profile 'boss': turn them on with proofkin workiq changes on --profile boss, then try again.");
  const command = button("b1", "said").querySelector("code");
  assert.equal(command.textContent, "proofkin workiq changes on --profile boss");
  assert.deepEqual(command.querySelectorAll(".whole-word").map((w) => w.textContent), ["--profile"]);
  assert.deepEqual(buttons("b1"), ["Edit", "Dismiss", "Copy draft", "Open the item", "Propose"]);
  assert.ok(button("b1", "make").disabled);
  assert.equal(button("b1", "make").getAttribute("aria-describedby"), "chat-action-b1-summary chat-action-b1-said");
  // The tenant's Work IQ MCP policy, which an admin changes.
  assert.equal(badge("b3"), "Can't be made now");
  assert.match(said("b3"), /the tenant's Work IQ MCP policy blocks this change\. An admin can change it in the Microsoft 365 admin center/);
  // A reply all goes to the sender and everyone else on the mail, each once, its subject not
  // marked a reply twice.
  assert.deepEqual(rows("b3"), [["To", "vera@vendor.examplesam@contoso.example"], ["Cc", "legal@contoso.example"],
    ["Subject", "RE: Vendor terms"], ["Message", "Thanks all."]]);
  assert.deepEqual(buttons("b3"), ["Edit", "Dismiss", "Copy draft", "Send"]);
  // Archived or deleted since it was proposed: read only, to copy. A new reminder's or event's time
  // is as written, with its time zone, in UTC too: the time Outlook gets (#4261).
  assert.equal(badge("b2"), "Can't be made any more");
  assert.deepEqual(rows("b2"), [["Title", "Pack the demo kit"], ["Time", "2026-05-08 09:00 to 09:15 (UTC)"],
    ["Reminder", "30 minutes before"], ["Shows as", "Free"]]);
  assert.deepEqual(buttons("b2"), ["Copy draft"]);
  // Of unknown outcome: check in Microsoft 365 before trying again.
  assert.equal(badge("b4"), "Outcome unknown");
  assert.equal(said("b4"), "Outcome unknown: the create_entity tool answered 504. Check in Microsoft 365 whether it was made before trying again.");
  assert.deepEqual(rows("b4"), [["Title", "Prepare the demo"], ["Time", "2026-05-06 10:00 to 11:00 (UTC)"],
    ["Attendees", "ana@contoso.example"], ["Location", "Room 4"]]);
  // Nothing to edit in how an event shows: its button says what it does.
  assert.deepEqual(rows("b5"), [["Title", "Not read from Microsoft 365"], ["Shows as", "Out of office"]]);
  assert.deepEqual(buttons("b5"), ["Dismiss", "Change"]);
  assert.equal(button("b5", "make").getAttribute("data-icon"), "schedule");
  // Work IQ not signed in: the command that signs in, whole.
  assert.equal(badge("b6"), "Can't be made now");
  assert.equal(said("b6"), "Work IQ is not signed in for profile 'boss'; run: proofkin auth login workiq --profile boss.");
  assert.deepEqual(button("b6", "said").querySelectorAll(".whole-word").map((w) => w.textContent), ["--profile"]);
  assert.deepEqual(buttons("b6"), ["Edit", "Dismiss", "Copy draft", "Send"]);
  assert.ok(button("b6", "make").disabled);
}

async function copyCases() {
  // A card that can't be made offers its draft to copy, as the agent wrote it.
  await fire(button("b1", "copy"), "click");
  assert.deepEqual(copied, [ACTIONS.find((a) => a.id === "b1").copy]);
  assert.equal(toasts.at(-1), "Draft copied");
  await fire(button("b1", "make"), "click");
  assert.deepEqual(posted(route("b1", "/make")), [], "a disabled button sends nothing");
}

async function makeCases() {
  // Send signs off exactly the change shown, by its digest, once: while it is made the button says
  // so and nothing can send it again; then the card says how it ended.
  routes[`POST ${route("a1", "/make")}`] = () => ({ body: server.put("a1", ended("done", { text: "Done", link: "https://teams.microsoft.com/l/message/19:launch@thread.v2/msg-1" }, { signed_off: { digest: "a1-digest-1", at_ms: 950 } })) });
  const release = hold();
  button("a1", "make").click();
  await tick();
  assert.equal(button("a1", "make").textContent, "Sending…");
  assert.ok(button("a1", "make").disabled && button("a1", "edit").disabled && button("a1", "dismiss").disabled);
  assert.equal(badge("a1"), "Being made");
  assert.equal(said("a1"), "Being made with your Microsoft 365 account. It is sent once: nothing sends it again, even after a reload.");
  button("a1", "make").click();
  await tick();
  release();
  await tick();
  assert.deepEqual(posted(route("a1", "/make")), [{ digest: "a1-digest-1" }], "made once, of the digest shown");
  assert.equal(badge("a1"), "Done");
  assert.equal(said("a1"), "Done. Open the item");
  assert.deepEqual(buttons("a1"), [], "nothing can send it again");
  assert.equal(document.activeElement, button("a1", "said"), "the focus goes to how it ended");
}

async function missingCases() {
  // A Send the agent refuses because the change can't be made now (Microsoft 365 changes were
  // turned off since the card was drawn) sends nothing: the card says what is missing, once.
  const off = "Microsoft 365 changes are off for profile 'boss': turn them on with `proofkin workiq changes on --profile boss`, then try again";
  routes[`POST ${route("b5", "/make")}`] = () => {
    server.put("b5", { available: false, missing_kind: "changes", missing: off });
    return { status: 400, body: { error: off, missing: "changes" } };
  };
  await fire(button("b5", "make"), "click");
  await tick();
  assert.equal(badge("b5"), "Can't be made now");
  assert.match(said("b5"), /^Microsoft 365 changes are off for profile 'boss'/);
  assert.equal(alert("b5"), "", "said once, on the card");
  assert.ok(button("b5", "make").disabled);
  assert.equal(document.activeElement, button("b5", "said"));
}

async function flagCases() {
  // Remove, beside the recipient the question and answer don't name: the draft without it.
  routes[`POST ${route("a2")}`] = (request) => {
    assert.deepEqual(request.body, { to: ["launch@contoso.example"] });
    return { body: server.put("a2", {
      digest: "a2-digest-2", edited: true, flagged: [],
      fields: { ...ACTIONS[1].fields, to: ["launch@contoso.example"] },
      change: { ...ACTIONS[1].change, body: { message: { ...ACTIONS[1].change.body.message, toRecipients: [{ emailAddress: { address: "launch@contoso.example" } }] } } },
    }) };
  };
  await fire(button("a2", "drop-0"), "click");
  assert.equal(card("a2").querySelector(".chat-action-flag"), null);
  assert.equal(rows("a2")[0][1], "launch@contoso.example");
  assert.deepEqual(card("a2").querySelectorAll(".chat-action-top .badge").map((b) => b.textContent), ["Edited"]);
  assert.equal(document.activeElement, button("a2", "edit"));
}

async function editCases() {
  // Edit: the draft's recipients, subject and words in the card, labels above the fields; the
  // first focused; Sign-off waits for Save draft.
  await fire(button("a2", "edit"), "click");
  const form = button("a2", "form");
  assert.ok(form);
  assert.deepEqual(form.querySelectorAll("label").map((l) => l.textContent), ["To", "Cc", "Bcc", "Subject", "Message"]);
  for (const field of form.querySelectorAll(".chat-action-field")) {
    assert.deepEqual(field.children.slice(0, 2).map((c) => c.localName), ["label", field.querySelector("textarea") ? "textarea" : "input"]);
  }
  assert.equal(button("a2", "to").value, "launch@contoso.example");
  assert.equal(button("a2", "to-hint").textContent, "Email addresses, separated by commas.");
  assert.equal(button("a2", "text").value, ACTIONS[1].fields.text);
  assert.equal(document.activeElement, button("a2", "to"));
  assert.equal(button("a2", "make"), null, "no sign-off while the draft is edited");
  assert.deepEqual(form.querySelectorAll(".chat-action-form-buttons button").map((b) => b.textContent), ["Cancel", "Save draft"]);
  // What is typed stays while the conversation is drawn again.
  const to = button("a2", "to");
  to.value = "launch@contoso.example, bob@contoso.example";
  await fire(to, "input");
  const words = button("a2", "text");
  words.value = "Hi all,\nThe final plan is attached.";
  await fire(words, "input");
  words.focus();
  sandbox.onChatsEvent({ type: "chats", conversation: "c1" });
  await tick();
  assert.equal(button("a2", "to").value, "launch@contoso.example, bob@contoso.example");
  assert.equal(button("a2", "text").value, "Hi all,\nThe final plan is attached.");
  assert.equal(document.activeElement, button("a2", "text"), "the focus stays on the field");
  // A refusal shows under the fields in the agent's words, keeping what was typed.
  routes[`POST ${route("a2")}`] = () => ({ status: 400, body: { error: "\"bob@\" isn't an email address" } });
  button("a2", "to").value = "launch@contoso.example, bob@";
  await fire(button("a2", "to"), "input");
  const release = hold();
  const saving = fire(button("a2", "form"), "submit");
  await tick();
  assert.equal(button("a2", "save").textContent, "Saving…");
  assert.ok(busyHeld(button("a2", "save")) && busyHeld(button("a2", "cancel")), "busy, they keep their focus (#2670)");
  release();
  await saving;
  await tick();
  assert.equal(button("a2", "form-error").textContent, "\"bob@\" isn't an email address");
  assert.equal(button("a2", "form-error").getAttribute("role"), "alert");
  assert.equal(button("a2", "to").value, "launch@contoso.example, bob@");
  assert.equal(button("a2", "save").textContent, "Save draft");
  assert.equal(document.activeElement, button("a2", "to"));
  // Saved: only what changed goes, and the card shows the new draft, to sign off anew.
  routes[`POST ${route("a2")}`] = (request) => ({ body: server.put("a2", {
    digest: "a2-digest-3", edited: true,
    fields: { ...ACTIONS[1].fields, to: request.body.to, text: request.body.text },
    change: { ...ACTIONS[1].change, body: { message: { ...ACTIONS[1].change.body.message, body: { contentType: "Text", content: request.body.text },
      toRecipients: request.body.to.map((address) => ({ emailAddress: { address } })) } } },
  }) });
  button("a2", "to").value = "launch@contoso.example, bob@contoso.example";
  await fire(button("a2", "to"), "input");
  await fire(button("a2", "form"), "submit");
  await tick();
  assert.deepEqual(posted(route("a2")).at(-1), { to: ["launch@contoso.example", "bob@contoso.example"], text: "Hi all,\nThe final plan is attached." });
  assert.equal(button("a2", "form"), null);
  assert.deepEqual(rows("a2").map(([term]) => term), ["To", "Cc", "Subject", "Message"]);
  assert.equal(rows("a2")[0][1], "launch@contoso.examplebob@contoso.example");
  assert.equal(rows("a2")[3][1], "Hi all,\nThe final plan is attached.");
  assert.equal(document.activeElement, button("a2", "edit"));
  // Nothing changed, nothing sent; Escape cancels, the focus back on Edit.
  const before = requests.length;
  await fire(button("a2", "edit"), "click");
  await fire(button("a2", "form"), "submit");
  assert.equal(requests.length, before);
  assert.equal(button("a2", "form"), null);
  await fire(button("b3", "edit"), "click");
  assert.deepEqual(button("b3", "form").querySelectorAll("label").map((l) => l.textContent), ["To", "Cc", "Bcc", "Message"]);
  assert.equal(button("b3", "to-hint").textContent, "Email addresses, separated by commas. Left empty, the reply goes to everyone on the mail.");
  button("b3", "text").value = "Typed, then cancelled";
  await fire(button("b3", "text"), "input");
  await fire(button("b3", "text"), "keydown", { key: "Escape" });
  assert.equal(button("b3", "form"), null);
  assert.equal(rows("b3")[3][1], "Thanks all.");
  assert.equal(document.activeElement, button("b3", "edit"));
  assert.equal(requests.length, before);
}

async function resignCases() {
  // An edit after a sign-off asks for a new one: the draft changed since its card showed it (in
  // another tab), so the Send of what the card showed sends nothing, and says so in the agent's
  // words; the card shows the draft as it is now, and its Send signs that off.
  routes[`POST ${route("a2", "/make")}`] = (request) => {
    if (request.body.digest === "a2-digest-3") {
      server.put("a2", { digest: "a2-digest-4", fields: { ...server.conversation.actions[1].fields, text: "Hi all,\nThe final plan, with the budget." } });
      return { status: 409, body: { error: "this draft changed since its card showed it: check it, then sign it off again", reason: "changed" } };
    }
    return { body: server.put("a2", ended("done", { text: "Done", link: "https://outlook.office.com/mail/sentitems/id/AAMkPlan" }, { signed_off: { digest: request.body.digest, at_ms: 990 } })) };
  };
  await fire(button("a2", "make"), "click");
  await tick();
  assert.equal(badge("a2"), "Changed since your sign-off");
  assert.equal(card("a2").getAttribute("data-state"), "changed");
  assert.equal(alert("a2"), "Changed since you looked — review again: this draft changed since its card showed it: check it, then sign it off again");
  assert.equal(rows("a2")[3][1], "Hi all,\nThe final plan, with the budget.");
  assert.ok(!button("a2", "make").disabled);
  assert.equal(document.activeElement, button("a2", "make"));
  await fire(button("a2", "make"), "click");
  await tick();
  assert.deepEqual(posted(route("a2", "/make")), [{ digest: "a2-digest-3" }, { digest: "a2-digest-4" }]);
  assert.equal(badge("a2"), "Done");
  assert.equal(alert("a2"), "");
}

async function dismissCases() {
  // Dismiss: the card leaves, the focus on its neighbour's heading.
  routes[`POST ${route("b5", "/dismiss")}`] = () => ({ body: server.put("b5", ended("dismissed", { text: "Dismissed" })) });
  await fire(button("b5", "dismiss"), "click");
  await tick();
  assert.equal(card("b5"), null);
  assert.deepEqual(steps(turns()[1]), ["b1", "b2", "b3", "b4", "b6"]);
  assert.equal(document.activeElement, button("b6", "h"));
  // The agent's refusal shows on the card in its words.
  routes[`POST ${route("b1", "/dismiss")}`] = () => ({ status: 409, body: { error: "this action was made once already" } });
  await fire(button("b1", "dismiss"), "click");
  assert.equal(alert("b1"), "This action was made once already");
  assert.equal(document.activeElement, button("b1", "dismiss"));
}

async function reloadCases() {
  // After a reload, the cards come back as the agent keeps them: what was made and what is being
  // made can't be sent again, and the reload sends nothing.
  const made = () => requests.filter((r) => r.path.endsWith("/make")).length;
  const before = made();
  P.chat.thread = { id: null, conversation: null, turns: [] };
  for (const held of [P.chatActions.busy, P.chatActions.errors, P.chatActions.resign, P.chatActions.editing]) held.clear();
  sandbox.renderAskConversation();
  await sandbox.chatOpenAsk("c1");
  await tick();
  assert.deepEqual(steps(turns()[0]), ["a1", "a2", "a3", "a4", "a5", "a6"]);
  for (const id of ["a1", "a2", "a3", "a4"]) assert.equal(button(id, "make"), null, id);
  assert.equal(badge("a3"), "Being made");
  assert.equal(said("a1"), "Done. Open the item");
  assert.equal(made(), before);
}

async function contextCases() {
  // A reply's card says what its draft used (#2826), and Context… lists what it can read, each
  // source a box ticked as the draft read it, the MCP source it may add unticked.
  const sources = [
    { key: "thread", kind: "thread", label: "This thread: 4 messages (1 after the question)", on: true, default_on: true },
    { key: "topic:launch", kind: "topic", label: "The topic launch: 3 entries", on: true, default_on: true },
    { key: "mcp:team-wiki", kind: "mcp", label: "The MCP server team-wiki", on: false, default_on: false },
  ];
  const line = "Used: This thread: 4 messages (1 after the question). No new messages since the question.";
  server.conversation.actions.push(action("d1", 14, "teams_reply", "Reply in Teams", "Send", {
    target: "the thanks chat", summary: "Say you're glad to help",
    change: { tool: "create_entity", path: "/chats/19:thanks@thread.v2/messages", body: { body: { contentType: "text", content: "Any time." } } },
    fields: { text: "Any time." }, editable: ["text"], copy: "Any time.", context: { line, sources },
  }));
  await sandbox.chatReloadThread();
  sandbox.renderAskConversation();
  await tick();
  assert.equal(button("d1", "used").textContent, line);
  assert.deepEqual(buttons("d1"), ["Edit", "Context…", "Dismiss", "Send"]);
  assert.equal(button("d1", "context").getAttribute("aria-describedby"), "chat-action-d1-used");
  assert.ok(!buttons("a2").includes("Context…") && !buttons("b6").includes("Context…"), "only a reply that read around it offers it");
  await fire(button("d1", "context"), "click");
  const boxes = () => button("d1", "context-form").querySelectorAll(".draft-context-list input");
  assert.deepEqual(button("d1", "context-form").querySelectorAll(".draft-context-list label").map((l) => l.textContent),
    [sources[0].label, sources[1].label, `${sources[2].label} (you may add)`]);
  assert.deepEqual(boxes().map((b) => [b.getAttribute("data-source"), b.checked]), [["thread", true], ["topic:launch", true], ["mcp:team-wiki", false]]);
  assert.equal(button("d1", "context-form").querySelector(".draft-context-sources legend").textContent, "What the redraft reads");
  assert.match(button("d1", "context-hint").textContent, /you may add.* is off unless you tick it/);
  assert.equal(document.activeElement, boxes()[0]);
  assert.equal(button("d1", "make"), null, "no sign-off while the choice is open");
  assert.deepEqual(button("d1", "context-form").querySelectorAll(".chat-action-form-buttons button").map((b) => b.textContent), ["Cancel", "Redraft"]);
  // Turned off and added; a refusal shows under the sources in the agent's words, keeping what
  // was ticked, Redraft busy while the agent redrafts.
  boxes()[0].checked = false;
  await fire(boxes()[0], "change");
  boxes()[2].checked = true;
  await fire(boxes()[2], "change");
  routes[`POST ${route("d1", "/context")}`] = () => ({ status: 409, body: { error: "this draft changed since its card showed it: check it, then sign it off again" } });
  const release = hold();
  const saving = fire(button("d1", "context-form"), "submit");
  await tick();
  assert.equal(button("d1", "redraft").textContent, "Redrafting…");
  assert.ok(busyHeld(button("d1", "redraft")) && busyHeld(button("d1", "context-cancel")));
  release();
  await saving;
  await tick();
  assert.equal(button("d1", "context-error").textContent, "This draft changed since its card showed it: check it, then sign it off again");
  assert.deepEqual(boxes().map((b) => b.checked), [false, true, true]);
  assert.equal(document.activeElement, button("d1", "redraft"));
  // Redrafted: the whole choice goes, and the card shows the new draft and what it used.
  const redrafted = "Used the message alone. Drafted without this thread: you turned it off.";
  routes[`POST ${route("d1", "/context")}`] = (request) => ({ body: server.put("d1", {
    digest: "d1-digest-2", fields: { text: "Any time!" },
    change: { tool: "create_entity", path: "/chats/19:thanks@thread.v2/messages", body: { body: { contentType: "text", content: "Any time!" } } },
    context: {
      line: redrafted, choice: { off: request.body.off, added: request.body.added },
      sources: [{ ...sources[0], on: false, why: "you turned it off" }, sources[1], { ...sources[2], on: true }],
    },
  }) });
  await fire(button("d1", "context-form"), "submit");
  await tick();
  const choice = { off: ["thread"], left_out: [], added: ["mcp:team-wiki"] };
  assert.deepEqual(posted(route("d1", "/context")), [choice, choice]);
  assert.equal(button("d1", "context-form"), null);
  assert.equal(button("d1", "used").textContent, redrafted);
  assert.equal(rows("d1")[1][1], "Any time!");
  assert.equal(document.activeElement, button("d1", "context"));
  // Opened again, it is ticked as the draft read it; Escape cancels, sending nothing.
  const before = requests.length;
  await fire(button("d1", "context"), "click");
  assert.deepEqual(boxes().map((b) => b.checked), [false, true, true]);
  await fire(boxes()[1], "keydown", { key: "Escape" });
  assert.equal(button("d1", "context-form"), null);
  assert.equal(document.activeElement, button("d1", "context"));
  assert.equal(requests.length, before);
}

async function attendeeCases() {
 server.put("b4", { state: "draft", ended: undefined, available: true, editable: ["subject", "text", "attendees"] });
 await sandbox.chatReloadThread();
 sandbox.renderAskConversation();
 const timers = new Set();
 sandbox.setTimeout = (fn) => { timers.add(fn); return fn; };
 sandbox.clearTimeout = (fn) => timers.delete(fn);
 const runTimers = () => Promise.all([...timers].map((fn) => { timers.delete(fn); return fn(); }));
 const search = "/api/workiq/people";
 routes[`POST ${search}`] = () => ({ body: { available: true, people: [
   { name: "Raj Patel", title: "Designer", address: "rajp@contoso.example" },
   { name: "Raj Roy", title: "Engineer", address: "raj@contoso.example" },
 ] } });
 const attendees = () => {
   const input = button("b4", "attendees");
   input.setSelectionRange = (a, b) => { input.selectionStart = a; input.selectionEnd = b; };
   input.setRangeText = (text, a, b) => { input.value = input.value.slice(0, a) + text + input.value.slice(b); };
   return input;
 };
 const type = async (input, value, pos = value.length) => {
   input.value = value;
   input.setSelectionRange(pos, pos);
   await fire(input, "input");
 };
 const options = () => card("b4").querySelectorAll('[role="option"]');
 const before = requests.length;
 Object.assign(sandbox.workiq, { signed_in: true, own: true, changes: true, people_search: false });
 await fire(button("b4", "edit"), "click");
 const off = attendees();
 await type(off, `${off.value}, Raj`);
 await runTimers();
 assert.equal(options().length, 0);
 assert.equal(requests.length, before, "no directory request when people search is off");
 await fire(off, "keydown", { key: "Escape" });

 sandbox.workiq.people_search = true;
 await fire(button("b4", "edit"), "click");
 const input = attendees();
 assert.equal(input.getAttribute("role"), "combobox");
 assert.match(button("b4", "attendees-hint").textContent, /Work IQ/);
 const first = input.value;
 await type(input, `${first}, R`);
 await runTimers();
 assert.equal(requests.length, before, "one letter is too short to search for");
 await type(input, `${first}, Raj`);
 assert.equal(requests.length, before, "typing waits for the debounce");
 await runTimers();
 assert.deepEqual(requests.slice(before), [{ method: "POST", path: search, body: { q: "Raj" } }],
   "only the current name, not other attendees");
 assert.deepEqual(options().map((o) => o.textContent), [
   "Raj Patel Designer · rajp@contoso.example", "Raj Roy Engineer · raj@contoso.example",
 ]);
 assert.equal(document.getElementById(input.getAttribute("aria-controls")).getAttribute("role"), "listbox");
 assert.match(button("b4", "attendees-suggestions-status").textContent, /2 suggestions for people: Up and Down/);
 await fire(input, "keydown", { key: "Escape" });
 assert.equal(options().length, 0);
 assert.ok(input.isConnected, "Escape closes the list, not the form");

 const last = "lee@contoso.example";
 await type(input, `${first}, ${last}`);
 await runTimers();
 assert.equal(requests.length, before + 1, "no lookup for an address typed by hand");
 for (const after of ["", `, ${last}`, ` ${last}`]) {
   await type(input, `${first}, Raj Kumar Patel${after}`, `${first}, Ra`.length);
   await runTimers();
   await fire(input, "keydown", { key: "ArrowDown" });
   await fire(input, "keydown", { key: "Enter" });
   assert.equal(input.value, `${first}, raj@contoso.example${after}`, "a pick replaces the whole name, not the next address");
 }
 const prefix = `${first}, Raj`;
 await type(input, `${prefix}, ${last}`, prefix.length);
 await runTimers();
 await fire(input, "keydown", { key: "ArrowDown" });
 assert.equal(input.getAttribute("aria-activedescendant"), options()[1].id);
 assert.ok((await fire(input, "keydown", { key: "Enter" })).defaultPrevented);
 assert.equal(input.value, `${first}, raj@contoso.example, ${last}`);
 assert.equal(input.getAttribute("aria-expanded"), "false");
 assert.equal(document.activeElement, input);
 assert.deepEqual(posted(route("b4")), [], "picking an address doesn't submit the form");
 routes[`POST ${route("b4")}`] = () => ({ status: 400, body: { error: "Check the attendees" } });
 await fire(button("b4", "form"), "submit");
 assert.deepEqual(posted(route("b4")), [{ attendees: [first, "raj@contoso.example", last] }]);
 assert.equal(button("b4", "form-error").textContent, "Check the attendees");
 const again = attendees();
 assert.equal(again.value, input.value);

 await type(again, `${again.value} Raj`);
 await runTimers();
 assert.equal(options().length, 2);
 routes["GET /api/workiq/agents"] = () => ({ body: { agents: [] } });
 sandbox.syncChatWorkiq();
 assert.equal(options().length, 2, "reloading the same account keeps its people");
 sandbox.workiq.user = "other@contoso.example";
 sandbox.syncChatWorkiq();
 assert.equal(options().length, 0, "changing account clears the previous account's people");
 await type(again, again.value);
 await runTimers();
 assert.equal(options().length, 2);
 sandbox.workiq.people_search = false;
 sandbox.syncChatWorkiq();
 assert.equal(options().length, 0, "switching search off clears an open list");
 assert.equal(again.getAttribute("role"), null);
 assert.equal(button("b4", "attendees-hint").textContent, "Email addresses, separated by commas.");
}

// ---------- a reminder made a meeting, or a meeting a reminder (#4261) ----------
const ZONE = "America/New_York";
const CHECKSUMS = "Verify install checksums";
const WHY = "Check the hashes in the install guide.\n\nKey facts:\n- v6 changed <b>two</b> of them\n- the page is public\n- Ana wrote it\n- it ships Friday\n\nFrom: Install guide v6";
const AGENDA = "Agenda:\n1. Check the hashes in the install guide.\nKey facts:\n2. v6 changed <b>two</b> of them\n\nFrom: Install guide v6";
/** The fields of a reminder's (or a meeting's, with `attendees`) card as the agent answers with it,
 * those that change with its kind. */
function eventCard(kind, digest, text, attendees = null) {
  const meeting = kind === "event_create";
  const needs = meeting && !attendees.length;
  return {
    kind, kind_text: meeting ? "Create an event" : "Create a reminder", digest,
    switches_to: meeting ? "reminder_create" : "event_create", needs_attendee: needs,
    change: { tool: "create_entity", path: "/me/events", body: {
      subject: CHECKSUMS, body: { contentType: "text", content: text },
      start: { dateTime: "2026-05-08T09:00:00", timeZone: ZONE }, end: { dateTime: "2026-05-08T09:30:00", timeZone: ZONE },
      ...(meeting ? { showAs: "busy", isOnlineMeeting: true, attendees: attendees.map((address) => ({ emailAddress: { address }, type: "required" })) }
        : { showAs: "free", isReminderOn: true, reminderMinutesBeforeStart: 15 }),
    } },
    fields: { subject: CHECKSUMS, text, ...(meeting ? { attendees } : {}) },
    editable: meeting ? ["subject", "text", "attendees"] : ["subject", "text"],
    flagged: (attendees ?? []).filter((address) => address.startsWith("eve@")),
    bound: { kind: "send", text, destination: "/me/events", audience: attendees ?? [], digest },
    available: !needs, missing_kind: needs ? "attendee" : null,
    missing: needs ? "This meeting has no attendees yet: add at least one with Edit, then create it" : null,
  };
}
const NEEDS = "This meeting needs an attendee: it can't be signed off until it has one. Add who to invite, or make it a reminder.";
const TIME = ["Time", `2026-05-08 09:00 to 09:30 (${ZONE})`];
/** Puts action `id`, of kind `kind`, under the last answer, and draws the conversation. */
async function offer(id, card) {
  server.conversation.actions.push(action(id, 14, card.kind, card.kind_text, "Create", { target: "your calendar", summary: "Remind you to check the hashes", ...card }));
  await sandbox.chatReloadThread();
  await tick();
}

async function switchCases() {
  // A reminder: all its words, with their line breaks and as text, and its time in its zone.
  await offer("k1", eventCard("reminder_create", "k1-digest-1", WHY));
  const reminder = [["Title", CHECKSUMS], TIME, ["Reminder", "15 minutes before"], ["Shows as", "Free"], ["Description", WHY]];
  assert.deepEqual(rows("k1"), reminder);
  assert.equal(button("k1", "words").children.length, 0, "the words are text, never HTML");
  assert.match(css, /\.chat-action-text \{[^}]*white-space: pre-wrap;/, "their line breaks show");
  assert.deepEqual(buttons("k1"), ["Edit", "Make it a meeting", "Dismiss", "Create"]);
  const toggle = button("k1", "switch");
  assert.deepEqual([toggle.localName, toggle.getAttribute("type"), toggle.getAttribute("aria-label")], ["button", "button", `Make it a meeting: ${CHECKSUMS}`]);
  assert.equal(button("k1", "invite"), null);

  // Refused: the card stays as it was, the agent's words on it, the focus on the button.
  routes[`POST ${route("k1")}`] = () => ({ status: 400, body: { error: "only a draft that isn't signed off yet can switch its kind" } });
  await fire(toggle, "click");
  await tick();
  assert.equal(alert("k1"), "Only a draft that isn't signed off yet can switch its kind");
  assert.equal(button("k1", "error").getAttribute("role"), "alert");
  assert.deepEqual(rows("k1"), reminder);
  assert.equal(document.activeElement, button("k1", "switch"));
  assert.equal(button("k1", "switch").getAttribute("aria-describedby"), "chat-action-k1-error");

  // Made a meeting: busy while asked, once, its focus kept; then the draft without an attendee,
  // which asks who to invite and can't be signed off.
  routes[`POST ${route("k1")}`] = (request) => ({ body: server.put("k1", request.body.kind === "event_create"
    ? eventCard("event_create", "k1-digest-2", AGENDA, []) : eventCard("reminder_create", "k1-digest-1", WHY)) });
  const release = hold();
  button("k1", "switch").focus();
  button("k1", "switch").click();
  await tick();
  assert.equal(button("k1", "switch").textContent, "Making it a meeting…");
  assert.ok(busyHeld(button("k1", "switch")) && button("k1", "make").disabled && button("k1", "edit").disabled);
  assert.equal(document.activeElement, button("k1", "switch"));
  assert.equal(alert("k1"), "", "the last refusal is gone");
  button("k1", "switch").click();
  release();
  await tick();
  assert.deepEqual(posted(route("k1")), [{ kind: "event_create" }, { kind: "event_create" }], "the refused one, then one");
  assert.equal(card("k1").querySelector("h4").textContent, "Create an event");
  assert.deepEqual(rows("k1"), [["Title", CHECKSUMS], TIME, ["Attendees", "No one yet"], ["Teams link", "On"], ["Shows as", "Busy"], ["Description", AGENDA]]);
  assert.equal(badge("k1"), "Needs an attendee");
  assert.equal(said("k1"), NEEDS);
  assert.ok(button("k1", "make").disabled);
  assert.match(button("k1", "make").getAttribute("aria-describedby"), /chat-action-k1-said$/);
  const input = button("k1", "invite");
  assert.equal(document.activeElement, input, "the focus stays on the card, where it asks who to invite");
  assert.equal(button("k1", "invite-form").querySelector("label").getAttribute("for"), input.id);
  assert.equal(button("k1", "invite-form").querySelector("label").textContent, "Who to invite");
  assert.equal(input.getAttribute("aria-describedby"), "chat-action-k1-said chat-action-k1-invite-hint chat-action-k1-invite-error");

  // Back to the reminder, the focus on the card's heading, which names its kind.
  assert.equal(button("k1", "switch").getAttribute("aria-label"), `Make it a reminder: ${CHECKSUMS}`);
  await fire(button("k1", "switch"), "click");
  await tick();
  assert.deepEqual(posted(route("k1")).at(-1), { kind: "reminder_create" });
  assert.deepEqual(rows("k1"), reminder);
  assert.equal(button("k1", "invite"), null);
  assert.ok(!button("k1", "make").disabled);
  assert.equal(document.activeElement, button("k1", "h"));
}

async function inviteCases() {
  // A meeting proposed with no attendees is the same draft from the start. When it lacks something
  // else too, the card says both.
  await offer("k2", eventCard("event_create", "k2-digest-1", AGENDA, []));
  assert.equal(said("k2"), NEEDS);
  assert.deepEqual(rows("k2")[2], ["Attendees", "No one yet"]);
  assert.ok(button("k2", "invite") && button("k2", "make").disabled);
  assert.ok(buttons("k2").includes("Make it a reminder"), "the other way on");
  server.put("k2", { missing_kind: "changes", missing: "Microsoft 365 changes are off" });
  await sandbox.chatReloadThread();
  assert.equal(said("k2"), "Microsoft 365 changes are off.");
  assert.equal(button("k2", "needs").textContent, NEEDS);
  assert.match(button("k2", "invite").getAttribute("aria-describedby"), /^chat-action-k2-needs /);
  server.put("k2", eventCard("event_create", "k2-digest-1", AGENDA, []));
  await sandbox.chatReloadThread();

  // Nothing typed sends nothing. What is typed stays while the conversation is drawn again, and
  // after a refusal, shown under it.
  await fire(button("k2", "invite-form"), "submit");
  assert.deepEqual(posted(route("k2")), []);
  assert.equal(button("k2", "invite-error").textContent, "Type at least one email address.");
  assert.equal(document.activeElement, button("k2", "invite"));
  const type = async (text) => {
    button("k2", "invite").value = text;
    await fire(button("k2", "invite"), "input");
  };
  await type("ana@contoso.example, eve@");
  sandbox.onChatsEvent({ type: "chats", conversation: "c1" });
  await tick();
  assert.equal(button("k2", "invite").value, "ana@contoso.example, eve@");
  assert.equal(document.activeElement, button("k2", "invite"));
  routes[`POST ${route("k2")}`] = () => ({ status: 400, body: { error: "\"eve@\" isn't an email address" } });
  const release = hold();
  const adding = fire(button("k2", "invite-form"), "submit");
  await tick();
  assert.equal(button("k2", "add").textContent, "Adding…");
  assert.ok(busyHeld(button("k2", "add")) && button("k2", "switch").disabled);
  release();
  await adding;
  await tick();
  assert.equal(button("k2", "invite-error").textContent, "\"eve@\" isn't an email address");
  assert.equal(button("k2", "invite").value, "ana@contoso.example, eve@");
  assert.equal(button("k2", "invite").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, button("k2", "invite"));

  // Added: any address is taken, and one neither the question nor the answer names is flagged, on
  // its chip and in words, which the sign-off is described by; it names who gets it.
  routes[`POST ${route("k2")}`] = (request) => ({ body: server.put("k2", { edited: true, ...eventCard("event_create", "k2-digest-2", AGENDA, request.body.attendees) }) });
  await type("ana@contoso.example; eve@fabrikam.example");
  await fire(button("k2", "invite-form"), "submit");
  await tick();
  assert.deepEqual(posted(route("k2")).at(-1), { attendees: ["ana@contoso.example", "eve@fabrikam.example"] });
  assert.equal(button("k2", "invite"), null);
  assert.equal(badge("k2"), "Draft");
  assert.equal(said("k2"), null);
  assert.equal(rows("k2")[2][1], "ana@contoso.exampleeve@fabrikam.example (not named in your question or the answer)");
  assert.equal(card("k2").querySelectorAll(".chat-action-person.flagged").length, 1);
  assert.match(button("k2", "flag").textContent, /^Check the recipients: eve@fabrikam\.example isn't named in your question or the answer\./);
  assert.equal(document.activeElement, button("k2", "flag"));
  assert.ok(!button("k2", "make").disabled);
  assert.equal(button("k2", "make").getAttribute("aria-describedby"), "chat-action-k2-summary chat-action-k2-flag chat-action-k2-bound");
  assert.match(button("k2", "bound").textContent, /for ana@contoso\.example, eve@fabrikam\.example: any change needs a new look$/);

  // Signed off, it can't switch any more.
  routes[`POST ${route("k2", "/make")}`] = (request) => ({ body: server.put("k2", ended("done", { text: "Done" },
    { switches_to: null, needs_attendee: false, signed_off: { digest: request.body.digest, at_ms: 990 } })) });
  await fire(button("k2", "make"), "click");
  await tick();
  assert.deepEqual(posted(route("k2", "/make")), [{ digest: "k2-digest-2" }]);
  assert.equal(badge("k2"), "Done");
  assert.equal(button("k2", "switch"), null);
  // Nor does a step of another kind, a draft or not.
  const others = $("#ask-feed").querySelectorAll(".chat-action").map((c) => c.getAttribute("data-chat-action")).filter((id) => id !== "k1");
  assert.ok(others.includes("d1") && others.includes("b3"));
  for (const id of others) assert.equal(button(id, "switch"), null, id);
}

(async () => {
  layoutCases();
  await openCases();
  cardCases();
  await copyCases();
  await makeCases();
  await missingCases();
  await flagCases();
  await editCases();
  await resignCases();
  await dismissCases();
  await reloadCases();
  await contextCases();
  await switchCases();
  await inviteCases();
  await attendeeCases();
  console.log("ok: an answer's next steps in Microsoft 365 show as cards, at most 6, none when there is none: each with its kind, target, summary and exactly its change, a flagged recipient to remove, a draft to edit; its button signs off exactly the change shown, once, an edited draft needs a new sign-off, and the card says how it ended or what is missing, with its draft to copy and its item to open; a reply's card says what its draft used, and Context… redrafts it with what the owner ticks; a reminder's card makes it a meeting and a meeting's a reminder, and a meeting without attendees asks who to invite before its sign-off");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
