// The Ask an agent conversation the UX check opens for the next steps in Microsoft 365 an answer
// offers (#1745, ui/app/22-chat-actions.js): two answers, and under them a card in each state. The
// reply, the meetings and the events show the item they act on as the agent read it from Microsoft
// 365 (`item`: a title and time, or the mail a reply answers), but the declined meeting, which the
// agent couldn't read. The
// test agent has no Work IQ to propose steps or make them, so the page gets this conversation from
// routes of its own, as GET /api/chat/conversations lists it and GET /api/chat/conversations/{id}
// answers with it (src/ui/chats.rs, `Action::view` in src/chat_actions.rs), and the Send of one
// draft as the agent refuses a draft edited since its card showed it (409, in another tab), and
// the switch of a reminder to a meeting and back (#4261); every other request reaches the test
// agent. Its words have no hyphen, so none can break at one.
import { expect } from "@playwright/test";

const CONVERSATION = "17450000c0ffee01";
/** The conversation's id, and its actions' by the state each shows in. */
export const NEXT_STEPS = {
  conversation: CONVERSATION,
  draft: "1745000000000a01",
  resign: "1745000000000a02",
  making: "1745000000000a03",
  done: "1745000000000a04",
  refused: "1745000000000a05",
  failed: "1745000000000b01",
  unavailable: "1745000000000b02",
  flagged: "1745000000000b03",
  uncertain: "1745000000000b04",
  reminder: "1745000000000b05",
};
const CHANGED = "this draft changed since its card showed it: check it, then sign it off again";
const LAUNCH = "https://teams.microsoft.com/l/message/19:launch@thread.v2/1700000000000";
const PLAN = "Hi all,\n\nHere is the final plan for Friday.\nThe deck is ready and the budget is confirmed.\nThe review is on Thursday.\nSee you there.";

/** A SHA-256 in hex, made up from `n`. */
const digest = (n) => n.toString(16).padStart(64, "0");
/** Microsoft Graph's dateTimeTimeZone, `days` from today at `hour`:`minute` UTC. */
function at(now, days, hour, minute = 0) {
  const day = new Date(now + days * 86_400_000).toISOString().slice(0, 10);
  return { dateTime: `${day}T${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}:00`, timeZone: "UTC" };
}
const to = (...addresses) => addresses.map((address) => ({ emailAddress: { address } }));

/** An action as the agent shows it: a draft that can be made, unless `more` says otherwise. */
function action(id, task, n, kind, kindText, verb, more) {
  return {
    id, task, kind, kind_text: kindText, verb, because: "the words of the answer it comes from", tool_offered: true,
    proposed_ms: 0, state: "draft", digest: digest(n), shown: `**${verb}**`, fields: {}, editable: [], flagged: [], copy: "",
    available: true, missing: null, missing_kind: null, ...more,
  };
}
/** How an action that ended shows: signed off, never editable or available. */
function ended(state, n, text, more = {}) {
  return { state, signed_off: { digest: digest(n), at_ms: 0 }, ended: { at_ms: 0, text, ...more }, available: false };
}

/** What changes in the reminder's card with its kind: the reminder, or the meeting it is made, which
 * has no attendees yet, in the shape the agent answers an edit with `kind` in. */
function reminderOr(kind, now) {
  const meeting = kind === "event_create";
  const subject = "Verify the install checksums";
  const words = "Check the hashes in the install guide before the launch.";
  const facts = ["Version 6 changed two of them.", "The page is public.", "Ana wrote it."];
  const from = "From: Install guide, version 6";
  const text = meeting
    ? `Agenda:\n${[words, ...facts].map((line, at) => `${at + 1}. ${line}`).join("\n")}\n\n${from}`
    : `${words}\n\nKey facts:\n${facts.join("\n")}\n\n${from}`;
  return {
    kind, kind_text: meeting ? "Create an event" : "Create a reminder", digest: digest(meeting ? 21 : 10),
    switches_to: meeting ? "reminder_create" : "event_create", needs_attendee: meeting,
    change: { tool: "create_entity", path: "/me/events", body: {
      subject, start: at(now, 1, 11), end: at(now, 1, 11, 30), body: { contentType: "text", content: text },
      ...(meeting ? { showAs: "busy", isOnlineMeeting: true } : { showAs: "free", isReminderOn: true, reminderMinutesBeforeStart: 15 }),
    } },
    fields: { subject, text, ...(meeting ? { attendees: [] } : {}) },
    editable: meeting ? ["subject", "text", "attendees"] : ["subject", "text"],
    copy: `Subject: ${subject}\n\n${text}`,
    available: !meeting, missing_kind: meeting ? "attendee" : null,
    missing: meeting ? "This meeting has no attendees yet: add at least one with Edit, then create it" : null,
  };
}

/** The conversation as GET /api/chat/conversations/{id} answers with it, as of `now`. */
function conversation(now) {
  const asked = now - 20 * 60_000;
  const ids = NEXT_STEPS;
  const first = 1745001;
  const second = 1745002;
  return {
    id: CONVERSATION, title: "What needs my answer before Friday's launch?", named_by: "answer",
    with: { kind: "ask", target: "workiq", name: "Microsoft 365 Copilot" }, created_ms: asked, updated_ms: asked + 120_000, m365: true,
    messages: [
      { role: "owner", text: "What needs my answer before Friday's launch?", at_ms: asked, task: first },
      {
        role: "answer", by: "workiq", task: first, at_ms: asked + 30_000, m365: true,
        text: "Ana asked in the launch chat whether the deck is ready. Ben's mail asks you to confirm the budget by Thursday. Carol invited you to the launch review on Thursday, at the time of the board meeting.",
        sources: [{ title: "Launch chat", kind: "chat", link: LAUNCH }, { title: "Budget for Friday", kind: "mail", link: "https://outlook.office.com/mail/inbox/id/AAMkBenBudget" }],
      },
      { role: "owner", text: "Draft a note to the launch team and block time to prepare the demo.", at_ms: asked + 60_000, task: second },
      { role: "answer", by: "local", task: second, at_ms: asked + 90_000, text: "Here is a note for the launch team, and an hour tomorrow morning to prepare the demo." },
    ],
    actions: [
      action(ids.draft, first, 1, "teams_reply", "Reply in Teams", "Send", {
        target: "the launch chat", summary: "Tell Ana the deck is ready", web_url: LAUNCH,
        change: { tool: "create_entity", path: "/chats/19:launch@thread.v2/messages", body: { body: { contentType: "text", content: "The deck is ready. I'll post it in the chat this afternoon." } } },
        fields: { text: "The deck is ready. I'll post it in the chat this afternoon." }, editable: ["text"],
        copy: "The deck is ready. I'll post it in the chat this afternoon.",
      }),
      action(ids.resign, first, 2, "mail_reply", "Reply to a mail", "Send", {
        target: "Ben's mail about the budget", summary: "Confirm the budget to Ben", web_url: "https://outlook.office.com/mail/inbox/id/AAMkBenBudget",
        change: { tool: "do_action", path: "/me/messages/AAMkBenBudget/reply", body: { comment: "Thanks Ben, the budget is confirmed." } },
        item: { subject: "Budget for Friday", from: "ben@contoso.example", to: ["launch@contoso.example"] },
        fields: { text: "Thanks Ben, the budget is confirmed.", to: [], cc: [], bcc: [] }, editable: ["text", "to", "cc", "bcc"],
        copy: "Thanks Ben, the budget is confirmed.",
      }),
      action(ids.making, first, 3, "meeting_accept", "Accept a meeting", "Accept", {
        target: "the launch review on Thursday", summary: "Accept Carol's launch review",
        change: { tool: "do_action", path: "/me/events/AAMkReview/accept", body: { comment: "See you there.", sendResponse: true } },
        item: { subject: "Launch review", start: at(now, 2, 15), end: at(now, 2, 16) },
        fields: { text: "See you there." }, copy: "See you there.",
        ...ended("making", 3, ""), ended: undefined,
      }),
      action(ids.done, first, 4, "mail_send", "Send a mail", "Send", {
        target: "Dana", summary: "Send Dana the launch checklist",
        change: { tool: "do_action", path: "/me/sendMail", body: { message: { subject: "Launch checklist",
          body: { contentType: "Text", content: "Hi Dana,\nHere is the checklist for Friday.\nThanks!" }, toRecipients: to("dana@contoso.example") } } },
        fields: { subject: "Launch checklist", text: "Hi Dana,\nHere is the checklist for Friday.\nThanks!", to: ["dana@contoso.example"], cc: [], bcc: [] },
        copy: "To: dana@contoso.example\nSubject: Launch checklist\n\nHi Dana,\nHere is the checklist for Friday.\nThanks!",
        ...ended("done", 4, "Done", { link: "https://outlook.office.com/mail/sentitems/id/AAMkChecklist" }),
      }),
      action(ids.refused, first, 5, "meeting_decline", "Decline a meeting", "Decline", {
        target: "the board meeting on Thursday", summary: "Decline the board meeting", web_url: "https://outlook.office.com/calendar/item/AAMkBoard",
        change: { tool: "do_action", path: "/me/events/AAMkBoard/decline", body: { comment: "I'm at the launch review, sorry.", sendResponse: true } },
        fields: { text: "I'm at the launch review, sorry." }, copy: "I'm at the launch review, sorry.",
        ...ended("refused", 5, "Refused by policy: the do_action tool answered 403: the tenant's Work IQ MCP policy blocks this tool", {
          who: "admin",
          fix: "change the Work IQ MCP policy in the Microsoft 365 admin center (Agents, Tools, Work IQ MCP); it takes up to 24 hours to apply; Proofkin does not retry",
        }),
      }),
      action(ids.failed, second, 6, "event_time", "Move an event you organize", "Move", {
        target: "the launch rehearsal", summary: "Move the rehearsal to 4 PM",
        change: { tool: "update_entity", path: "/me/events/AAMkRehearsal", body: { start: at(now, 1, 16), end: at(now, 1, 16, 30) } },
        item: { subject: "Launch rehearsal", start: at(now, 1, 15), end: at(now, 1, 15, 30) },
        copy: "When: the rehearsal's new time",
        ...ended("failed", 6, "Not made: you don't organize this meeting, so only its organizer can move it. Propose a new time instead"),
      }),
      action(ids.unavailable, second, 7, "event_show_as", "Change how an event shows", "Change", {
        target: "Friday's launch day", summary: "Show as out of office on launch day", tool_offered: false,
        change: { tool: "update_entity", path: "/me/events/AAMkLaunchDay", body: { showAs: "oof" } },
        item: { subject: "Friday launch", start: at(now, 3, 9), end: at(now, 3, 17) },
        copy: "Show as: oof", available: false, missing_kind: "tool",
        missing: "Work IQ doesn't offer update_entity to your account: the tenant's Work IQ MCP policy blocks this change. An admin can change it in the Microsoft 365 admin center (Agents, Tools, Work IQ MCP); it takes up to 24 hours to apply",
      }),
      action(ids.flagged, second, 8, "mail_send", "Send a mail", "Send", {
        target: "the launch team", summary: "Send the launch team the final plan",
        change: { tool: "do_action", path: "/me/sendMail", body: { message: { subject: "Final launch plan", body: { contentType: "Text", content: PLAN },
          toRecipients: to("launch@contoso.example", "eve@fabrikam.example"), ccRecipients: to("ana@contoso.example") } } },
        fields: { subject: "Final launch plan", text: PLAN, to: ["launch@contoso.example", "eve@fabrikam.example"], cc: ["ana@contoso.example"], bcc: [] },
        editable: ["subject", "text", "to", "cc", "bcc"], flagged: ["eve@fabrikam.example"], left_out: ["mallory@fabrikam.example"],
        copy: `To: launch@contoso.example, eve@fabrikam.example\nCc: ana@contoso.example\nSubject: Final launch plan\n\n${PLAN}`,
      }),
      action(ids.uncertain, second, 9, "event_create", "Create an event", "Create", {
        target: "your calendar", summary: "Block an hour to prepare the demo",
        change: { tool: "create_entity", path: "/me/events", body: { subject: "Prepare the demo", start: at(now, 1, 9), end: at(now, 1, 10), location: { displayName: "Room 4" } } },
        fields: { subject: "Prepare the demo", text: "", attendees: [] }, copy: "Subject: Prepare the demo",
        ...ended("uncertain", 9, "outcome unknown: the create_entity tool answered 504. Check in Microsoft 365 whether it was made before trying again"),
      }),
      action(ids.reminder, second, 10, "reminder_create", "Create a reminder", "Create", {
        target: "your calendar", summary: "Remind you to check the hashes before the launch", ...reminderOr("reminder_create", now),
      }),
    ],
    proposing: [],
  };
}

/** Serves the conversation to `page`: in the list of conversations at hand, read whole, the Send of
 * its draft edited elsewhere refused as the agent refuses it, the draft changed, and its reminder
 * switched to a meeting and back. */
async function serveNextSteps(page) {
  const now = Date.now();
  const kept = conversation(now);
  const last = Math.max(...kept.messages.map((m) => m.at_ms));
  await page.route((url) => url.pathname === "/api/chat/conversations", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    const json = await response.json();
    const listed = {
      id: kept.id, title: kept.title, named_by: kept.named_by, with: kept.with, created_ms: kept.created_ms,
      last_activity_ms: last, messages: kept.messages.length, m365: true, pinned: false, answering: false,
    };
    return route.fulfill({ response, json: { ...json, conversations: [listed, ...(json.conversations ?? [])] } });
  });
  await page.route((url) => url.pathname === `/api/chat/conversations/${CONVERSATION}`, (route) =>
    route.fulfill({ json: { ...kept, last_activity_ms: last, answering: false } }));
  await page.route((url) => url.pathname === `/api/chat/conversations/${CONVERSATION}/actions/${NEXT_STEPS.resign}/make`, (route) => {
    // Edited in another tab since its card showed it: what the card showed isn't signed off.
    const at = kept.actions.findIndex((a) => a.id === NEXT_STEPS.resign);
    const text = "Thanks Ben, the budget is confirmed for Thursday.";
    kept.actions[at] = {
      ...kept.actions[at], digest: digest(20), edited: true, copy: text, fields: { ...kept.actions[at].fields, text },
      change: { ...kept.actions[at].change, body: { comment: text } },
    };
    return route.fulfill({ status: 409, json: { error: CHANGED, reason: "changed" } });
  });
  await page.route((url) => url.pathname === `/api/chat/conversations/${CONVERSATION}/actions/${NEXT_STEPS.reminder}`, (route) => {
    const at = kept.actions.findIndex((a) => a.id === NEXT_STEPS.reminder);
    kept.actions[at] = { ...kept.actions[at], edited: true, ...reminderOr(route.request().postDataJSON().kind, now) };
    return route.fulfill({ json: kept.actions[at] });
  });
}

/** Opens the conversation from the list, as the owner does after a reload: Ask an agent shows it,
 * its answers and their cards. */
export async function openNextSteps(page) {
  await serveNextSteps(page);
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
  const item = page.locator(`#chat-list [data-conversation="${CONVERSATION}"] .chat-item-open`);
  await item.click();
  await expect(page.locator("#ask-feed")).toBeVisible();
  await expect(item).toHaveAttribute("aria-current", "true");
  await expect(page.locator("#ask-feed .ask-turn")).toHaveCount(2);
}
