// ---------- next steps in Microsoft 365 (#1745) ----------
// After an answer from a responder on the owner's own agent (this agent's model, Microsoft 365
// Copilot or a Work IQ agent), this agent's model proposes the next steps in Microsoft 365 the
// answer points to, and the agent keeps them in the conversation (`actions` and `proposing` of
// GET /api/chat/conversations/{id}, src/ui/chat_actions.rs). Under the answer, each is a card, at
// most 6, none when no step can be taken: its kind, target and summary, and exactly the change it
// makes (a mail's recipients, subject and first lines, a reply's as the mail it answers has them; a
// meeting's title, time and response, and any new time it proposes, as the agent read the meeting
// from Microsoft 365; any other change's verb, path and the start of its body).
// The owner edits a draft's words and recipients in its card, and its button (Send, Accept,
// Decline, …) signs off exactly the change shown, by its digest: the agent makes it once, and the
// card says how it ended. A card whose change can't be made says what is missing, and offers its
// draft to copy and its item to open. A reminder's draft can be made a meeting, and a meeting's a
// reminder, with one button (#4261); a meeting that names no one yet asks who to invite on its
// card, and can't be signed off until it has an attendee.
//
// The same answer offers next steps through the owner's other tools (#1746, src/chat_tools.rs),
// in the same cards, sign-off and keys: a comment on a pull request or a review of it (a comment or
// a request for changes: no card approves or merges one), a plan drafted for the card and started
// by its sign-off, a task for one of the owner's digital workers, and a call of an MCP tool, its
// server, tool and arguments shown. A read-only tool runs only when the owner clicks its card's
// Read; what it answers, and a digital worker's result, show on the card as external content, from
// which nothing is made. Each card shows exactly the words, plan or arguments it makes, edited in
// it, and what it lacks when no tool of the owner's can make it.

/** What the page holds of the cards it shows, by action: the draft being edited (what was typed,
 * its error, whether it saves), the request running for one (`make`, `save`, `dismiss`,
 * `context`, `switch`, `invite`, or `remove <address>`), the agent's refusal of the last one, the
 * digest of a sign-off the draft had changed since (it needs a new one), the cards whose exact
 * change is open, a reply's Context choice being made (#2826: what is ticked, its error, whether it
 * redrafts), and who a meeting without attendees is to invite (#4261: what was typed, its error). */
const chatActions = {
  editing: new Map(), busy: new Map(), errors: new Map(), resign: new Map(), exact: new Set(), context: new Map(),
  invites: new Map(),
};
/** The most cards an answer shows. */
const CHAT_ACTIONS_MOST = 6;
/** Each button's icon, and what it says while its change is made. */
const CHAT_ACTION_VERBS = {
  Send: { icon: "send", doing: "Sending…" },
  Accept: { icon: "approve", doing: "Accepting…" },
  "Tentatively accept": { icon: "approve", doing: "Accepting…" },
  Decline: { icon: "reject", doing: "Declining…" },
  Propose: { icon: "schedule", doing: "Proposing…" },
  Change: { icon: "schedule", doing: "Changing…" },
  Move: { icon: "schedule", doing: "Moving…" },
  Create: { icon: "add", doing: "Creating…" },
  Comment: { icon: "chat", doing: "Commenting…" },
  "Post the review": { icon: "pull-request", doing: "Posting…" },
  "Start the plan": { icon: "run", doing: "Starting…" },
  Run: { icon: "run", doing: "Sending…" },
  Call: { icon: "run", doing: "Calling…" },
  Read: { icon: "search", doing: "Reading…" },
};
/** Who can fix a change the tenant's policy refused, as the agent names them. */
const CHAT_ACTION_FIXER = {
  you: "You can fix this",
  admin: "An admin of your Microsoft 365 tenant can fix this",
  support: "Support can fix this",
};
/** How an event shows, in words. */
const CHAT_ACTION_SHOW_AS = {
  free: "Free", tentative: "Tentative", busy: "Busy", oof: "Out of office", workingElsewhere: "Working elsewhere",
};
/** A draft's lists of recipients, by the names the API gives them, and their labels. */
const CHAT_ACTION_PEOPLE = [["to", "To"], ["cc", "Cc"], ["bcc", "Bcc"], ["attendees", "Attendees"]];

/** The id of part `part` of action `id`'s card. */
function chatActionId(id, part) {
  return `chat-action-${id}-${part}`;
}

/** The cards of the answer to task `task` in kept conversation `conversation`: its actions but
 * those the owner dismissed, oldest first, at most 6, and 6 more for each digital worker's task
 * that ended done, whose result offers steps of its own. */
function chatActionsOf(conversation, task) {
  const cards = (conversation?.actions ?? []).filter((a) => a.task === task && a.state !== "dismissed")
    .sort((a, b) => (a.proposed_ms ?? 0) - (b.proposed_ms ?? 0));
  const workers = cards.filter((a) => a.kind === "worker_task" && a.state === "done").length;
  return cards.slice(0, CHAT_ACTIONS_MOST * (1 + workers));
}

/** Whether `action` is a step through the owner's other tools (#1746), not a change in Microsoft
 * 365: a comment on or a review of a pull request, a plan, a digital worker's task, or a call of
 * an MCP tool that changes things or only reads. */
function chatActionIsTool(action) {
  return ["pull_request_comment", "pull_request_review", "plan", "worker_task", "mcp_call", "mcp_read"].includes(action?.kind);
}

/** Under the answer of `turn`, a kept question's: the next steps it points to, in Microsoft 365
 * and through the owner's other tools, while they are proposed and once they are; null when it
 * has none. */
function chatActionsNode(turn) {
  const conversation = chat.thread.conversation;
  const task = turn.task?.id;
  if (!turn.kept || task == null || !(conversation?.actions?.length || conversation?.proposing?.length)) return null;
  const cards = chatActionsOf(conversation, task);
  const proposing = (conversation.proposing ?? []).includes(task);
  if (!cards.length && !proposing) return null;
  const tools = cards.some(chatActionIsTool);
  const reads = cards.some((a) => a.kind === "mcp_read" && a.state === "draft");
  const intro = tools
    ? `Nothing is made until you press a card's button: it makes exactly what the card shows, once, with your own accounts.${reads ? " A tool that only reads runs only when you press its card's Read." : ""}`
    : "Nothing changes until you press a card's button: it makes exactly the change the card shows, once, with your Microsoft 365 account.";
  return el("div", { class: "chat-actions" },
    el("h3", { class: "chat-actions-h", id: `chat-actions-${task}-h`, tabindex: "-1" }, tools ? "Next steps" : "Next steps in Microsoft 365"),
    cards.length
      ? el("p", { class: "muted small", text: intro })
      : el("p", { class: "muted small", role: "status", text: "Looking for the next steps this answer points to…" }),
    cards.length ? el("ul", { class: "chat-action-list" }, cards.map((action) => chatActionCard(action))) : null);
}

/** Whether the owner can still change action `action`'s draft: a draft its conversation still
 * offers, with something to edit. */
function chatActionEditable(action) {
  return action.state === "draft" && action.missing_kind !== "gone" && (action.editable ?? []).length > 0;
}

/** An action's card: its kind and state, what it acts on and does, exactly its change (or its
 * draft as it is edited), its warnings, what a reply's draft read (#2826), with its Context
 * choice while the owner makes one, how it ended or what it lacks, who to invite to a meeting that
 * has no attendees yet, what it brought back, and its buttons. */
function chatActionCard(action) {
  const id = action.id;
  const state = chatActionState(action);
  const tool = chatActionIsTool(action);
  const editing = chatActionEditable(action) ? chatActions.editing.get(id) ?? null : null;
  const choosing = !editing && chatActionChoosable(action) ? chatActions.context.get(id) ?? null : null;
  const form = editing || choosing;
  let change;
  if (editing) change = chatActionForm(action, editing);
  else if (tool) change = chatToolChange(action);
  else change = chatActionChange(action);
  return el("li", { class: "chat-action", "data-chat-action": id, "data-state": state.key },
    el("div", { class: "chat-action-top" },
      el("h4", { id: chatActionId(id, "h"), tabindex: "-1" }, action.kind_text ?? action.kind),
      el("span", { class: `tag ${state.tone}`, text: state.label }),
      action.edited && action.state === "draft" ? el("span", { class: "badge neutral", text: "Edited" }) : null),
    el("p", { class: "chat-action-target" }, ...wholeWords(chatActionCapital(action.target))),
    chatActionDraftLabel(action),
    el("p", { class: "chat-action-summary", id: chatActionId(id, "summary") }, ...wholeWords(action.summary)),
    change,
    tool && !editing ? chatToolNote(action) : null,
    chatActionFlags(action, Boolean(form)),
    chatActionLeftOut(action),
    action.context?.line ? el("p", { class: "muted small chat-action-used", id: chatActionId(id, "used") }, ...wholeWords(action.context.line)) : null,
    choosing ? chatActionContextForm(action, choosing) : null,
    editing ? null : chatActionExact(action),
    chatActionSaid(action, state),
    form ? null : chatActionInvite(action),
    tool ? chatToolResult(action) : null,
    !form && action.state === "draft" && action.missing_kind !== "gone"
      ? approvalBound(action.bound, { id: chatActionId(id, "bound") }) : null,
    form ? null : el("p", { class: "form-error", id: chatActionId(id, "error"), role: "alert" },
      ...chatActionWords(chatActionCapital(chatActions.errors.get(id) ?? ""))),
    form ? null : chatActionButtons(action, state));
}

/** A draft card's trust label (#2623): an AI draft, nothing sent yet, and who gets it once it
 * is (its recipients or attendees, else what it acts on). None once it is made or ended. */
function chatActionDraftLabel(action) {
  if (action.state !== "draft" || action.missing_kind === "gone") return null;
  const audience = action.bound?.audience ?? [];
  const who = audience.length ? `for ${audience.join(", ")}` : `to ${action.target ?? ""}`;
  return trustLabel("draft", wholeWords(`AI draft – nothing sent · ${who}`));
}

/** What a card's state is now, and how its badge says it: as the agent keeps it; being made while
 * the page asks for it; a plan being drafted; a draft that can't be made, now or any more; or one
 * that changed since the owner signed it off. */
function chatActionState(action) {
  if (action.state === "draft") {
    if (chatActions.busy.get(action.id) === "make") return { key: "making", label: "Being made", tone: "running" };
    if (action.missing_kind === "gone") return { key: "gone", label: "Can't be made any more", tone: "warn" };
    if (action.drafting || action.missing_kind === "drafting") return { key: "drafting", label: "Drafting the plan", tone: "running" };
    if (!action.available) {
      return { key: "unavailable", label: action.missing_kind === "attendee" ? "Needs an attendee" : "Can't be made now", tone: "warn" };
    }
    if (chatActions.resign.has(action.id)) return { key: "changed", label: "Changed since your sign-off", tone: "warn" };
    return { key: "draft", label: "Draft", tone: "waiting" };
  }
  return {
    making: { key: "making", label: "Being made", tone: "running" },
    done: { key: "done", label: "Done", tone: "done" },
    refused: { key: "refused", label: "Refused by policy", tone: "failed" },
    failed: { key: "failed", label: "Failed", tone: "failed" },
    uncertain: { key: "uncertain", label: "Outcome unknown", tone: "warn" },
  }[action.state] ?? { key: String(action.state), label: chatActionCapital(String(action.state ?? "")), tone: "waiting" };
}

/** `text` with its first letter a capital. */
function chatActionCapital(text) {
  const said = String(text ?? "");
  return said.charAt(0).toLocaleUpperCase() + said.slice(1);
}

/** `text` as a sentence: it ends with a stop. */
function chatActionSentence(text) {
  const said = String(text ?? "").trim();
  return !said || /[.!?…]$/.test(said) ? said : `${said}.`;
}

/** `text` as the agent says it, a command in backticks shown as code, and each word with a hyphen
 * or a slash whole on its line (`--profile`, never `--` / `profile`). */
function chatActionWords(text) {
  return String(text ?? "").split("`").flatMap((part, at) => (at % 2 ? [el("code", { class: "mono" }, ...wholeWords(part))] : wholeWords(part)));
}

/** Exactly the change an action makes, as a person reads it: a mail's recipients, subject and
 * first lines (a reply's as the mail it answers has them); a meeting's title, time, response, the
 * new time it proposes and its note; an event's title and time, and all of a new event's or
 * reminder's words; any other change's verb, path and the start of its body. */
function chatActionChange(action) {
  const { kind } = action;
  const fields = action.fields ?? {};
  const body = action.change?.body ?? {};
  const item = action.item ?? {};
  const rows = [];
  const row = (term, ...value) => rows.push(el("dt", { text: term }), el("dd", {}, ...value));
  const none = (text) => el("span", { class: "muted", text });
  const words = (text, otherwise) => (String(text ?? "").trim() ? chatActionLines(text) : none(otherwise));
  // A meeting's or an event's title and time, as the agent read them from Microsoft 365 once it
  // proposed the step: the change has only its id.
  const event = () => {
    row("Title", item.subject ? wholeWords(item.subject) : none("Not read from Microsoft 365"));
    if (item.start && item.end) row("Time", chatActionSpan(item.start, item.end));
  };
  if (["mail_send", "mail_reply", "mail_reply_all"].includes(kind)) {
    // A reply without recipients of its own goes to those of the mail it answers.
    const replied = chatActionReplyTo(action);
    const nobody = { mail_reply: "The mail's sender", mail_reply_all: "Everyone on the mail" }[kind] ?? "No one";
    for (const [name, term] of CHAT_ACTION_PEOPLE.slice(0, 3)) {
      const people = fields[name]?.length ? fields[name] : replied[name] ?? [];
      if (people.length) row(term, chatActionPeople(action, people));
      else if (name === "to") row(term, none(nobody));
    }
    let subject = wholeWords(fields.subject || "(none)");
    if (kind !== "mail_send") subject = item.subject ? wholeWords(chatActionReplySubject(item.subject)) : none("The mail's, as a reply");
    row("Subject", subject);
    row("Message", words(fields.text, "No words"));
  } else if (["meeting_accept", "meeting_tentative", "meeting_decline", "meeting_new_time"].includes(kind)) {
    event();
    if (body.proposedNewTime) row("New time", chatActionSpan(body.proposedNewTime.start, body.proposedNewTime.end));
    row("Response", chatActionResponse(action));
    if (String(fields.text ?? "").trim()) row("Note", chatActionLines(fields.text));
  } else if (kind === "event_create" || kind === "reminder_create") {
    row("Title", ...wholeWords(fields.subject || "(none)"));
    // As written, with its time zone: the time Outlook gets, not this browser's (#4261).
    row("Time", chatActionSpan(body.start, body.end, true));
    if (kind === "event_create") {
      const people = fields.attendees ?? [];
      row("Attendees", people.length ? chatActionPeople(action, people) : none(action.needs_attendee ? "No one yet" : "No one but you"));
      if (body.isOnlineMeeting) row("Teams link", "On");
    }
    if (body.location?.displayName) row("Location", ...wholeWords(body.location.displayName));
    if (body.isReminderOn) row("Reminder", `${nOf(body.reminderMinutesBeforeStart ?? 15, "minute")} before`);
    if (body.showAs) row("Shows as", CHAT_ACTION_SHOW_AS[body.showAs] ?? String(body.showAs));
    if (String(fields.text ?? "").trim()) row("Description", chatToolText(chatActionId(action.id, "words"), fields.text));
  } else if (kind === "event_time") {
    event();
    row("New time", chatActionSpan(body.start, body.end));
  } else if (kind === "event_show_as") {
    event();
    row("Shows as", CHAT_ACTION_SHOW_AS[body.showAs] ?? String(body.showAs ?? ""));
  } else {
    const change = action.change ?? {};
    row(chatActionVerb(change.tool), el("span", { class: "mono" }, ...wholeWords(change.path ?? "")));
    if (kind === "teams_reply") row("Message", words(fields.text, "No words"));
    else if (change.body !== undefined) row("Body", chatActionLines(chatActionCut(JSON.stringify(change.body), 300)));
  }
  return el("dl", { class: "chat-action-change" }, rows);
}

/** The verb of a change's Work IQ tool, as a sign-off names it. */
function chatActionVerb(tool) {
  return { create_entity: "Create", update_entity: "Update", delete_entity: "Delete" }[tool] ?? "Action";
}

/** Where a pull request is, in words: GitHub or Azure DevOps. */
function chatToolHost(pull) {
  return pull?.host === "azure_devops" ? "Azure DevOps" : "GitHub";
}

/** Text a card makes, whole, as it is made: in a block that scrolls, from the keyboard too. */
function chatToolText(id, text, mono = false) {
  return el("pre", { class: `chat-action-text${mono ? " mono" : ""}`, id, tabindex: "0", text });
}

/** Exactly what a step through the owner's other tools makes (#1746), whole: a pull request's
 * comment or review (which comments or asks for changes, never approves); a plan's goal and its
 * drafted text; a digital worker, its folder and its task; an MCP server's tool, whether it
 * changes things or only reads, and its arguments. */
function chatToolChange(action) {
  const id = action.id;
  const fields = action.fields ?? {};
  const rows = [];
  const row = (term, ...value) => rows.push(el("dt", { text: term }), el("dd", {}, ...value));
  const mono = (text) => el("span", { class: "mono" }, ...wholeWords(text));
  const none = (text) => el("span", { class: "muted", text });
  const words = (text) => (String(text ?? "").trim() ? chatToolText(chatActionId(id, "words"), text) : none("No words"));
  const { kind } = action;
  if (kind === "pull_request_comment" || kind === "pull_request_review") {
    const pull = action.pull ?? {};
    row("Pull request", mono(`${pull.repo ?? ""}#${pull.number ?? ""}`), ` on ${chatToolHost(pull)}`);
    if (kind === "pull_request_review") row("Review", action.event === "request_changes" ? "Request changes" : "Comment");
    row(kind === "pull_request_review" ? "Its words" : "Comment", words(fields.text));
  } else if (kind === "plan") {
    if (action.issue) row("For", mono(action.issue));
    row("Goal", ...wholeWords(action.goal ?? ""));
    let plan = none("Not drafted");
    if (action.plan) plan = chatToolText(chatActionId(id, "plan"), action.plan, true);
    else if (action.drafting || action.missing_kind === "drafting") plan = none("Being drafted…");
    row("Plan", plan);
  } else if (kind === "worker_task") {
    row("Digital worker", ...wholeWords(action.worker ?? ""));
    row("Folder", action.folder ? mono(action.folder) : none("None named"));
    row("Task", words(fields.text));
  } else {
    const tool = action.tool ?? {};
    row("MCP server", mono(tool.server ?? ""));
    row("Folder", mono(tool.folder ?? ""));
    row("Tool", mono(tool.tool ?? ""));
    row("It", kind === "mcp_read" ? "Only reads: it changes nothing" : "Changes things");
    row("Arguments", chatToolText(chatActionId(id, "arguments-shown"), JSON.stringify(action.arguments ?? fields.arguments ?? {}, null, 2), true));
  }
  return el("dl", { class: "chat-action-change" }, rows);
}

/** What a draft through the owner's other tools does once signed off, said under it: a review
 * never approves (and where changes can't be requested, it is a comment that says they are, as
 * the agent posts it), a plan starts only as shown, a digital worker's result comes back here,
 * and a tool that only reads runs only on its card's Read. */
function chatToolNote(action) {
  if (action.state !== "draft" || action.missing_kind === "gone") return null;
  let review = "A review from Chat comments or asks for changes: it never approves a pull request, and never merges one.";
  if (action.event === "request_changes") {
    review += action.pull?.host === "azure_devops"
      ? " Azure DevOps reviews by votes, which Chat never casts, so it is a comment that starts with **Changes requested.**"
      : " On your own pull request, where GitHub lets no one request changes, it is a review comment that starts with **Changes requested.**";
  }
  const said = {
    pull_request_review: review,
    plan: "Nothing starts until you press Start the plan: it starts exactly the plan shown, once.",
    worker_task: "Its result comes back to this card, and the changes in Microsoft 365 it points to become cards of their own, each signed off on its own.",
    mcp_read: "It runs only when you press Read, once, with exactly these arguments. What it answers shows on this card as external content: nothing is made from it.",
  }[action.kind];
  return said ? el("p", { class: "muted small", id: chatActionId(action.id, "note"), text: said }) : null;
}

/** What `result` holds, as the agent keeps it in the external-content envelope: its source, its
 * body, and the note after it that says how many hidden characters were removed from it (#2710),
 * if any. */
function chatActionBroughtBack(result) {
  const text = String(result ?? "");
  const found = /^<external_content source="([^"]*)">\n?([\s\S]*?)\n?<\/external_content>(?:\n(\(Proofkin removed [^\n]*\)))?\s*$/.exec(text);
  return found
    ? { source: found[1], body: found[2], removed: found[3] ?? "" }
    : { source: "", body: text, removed: "" };
}

/** What a step brought back, a read-only tool's answer or a digital worker's result, on its card
 * as external content: data, shown as it came, from which nothing is made. */
function chatToolResult(action) {
  if (!action.result) return null;
  const id = action.id;
  const { source, body, removed } = chatActionBroughtBack(action.result);
  const who = action.kind === "worker_task" ? `your digital worker ${action.worker ?? ""}` : `the tool ${action.tool?.tool ?? ""}`;
  return el("div", { class: "chat-action-result", role: "group", "aria-labelledby": chatActionId(id, "result-h") },
    el("h5", { id: chatActionId(id, "result-h") }, ...wholeWords(`What ${who.trim()} answered`)),
    el("p", { class: "muted small" }, "External content",
      source ? [" from ", el("span", { class: "mono" }, ...wholeWords(source))] : null,
      ": shown as it came, as data. Nothing is made from it, whatever it says."),
    chatToolText(chatActionId(id, "result"), body.trim() ? body : "(nothing)"),
    removed ? el("p", { class: "muted small", id: chatActionId(id, "removed"), text: removed }) : null);
}

/** What a card being made through the owner's other tools says: what is made, and that it is made
 * once. */
function chatToolMaking(action) {
  const again = "even after a reload.";
  if (action.kind === "pull_request_comment" || action.kind === "pull_request_review") {
    const pull = action.pull ?? {};
    return `Being posted on ${pull.repo ?? ""}#${pull.number ?? ""} with your ${chatToolHost(pull)} account. It is posted once: nothing posts it again, ${again}`;
  }
  if (action.kind === "plan") return `Starting the plan. It starts once: nothing starts it again, ${again}`;
  if (action.kind === "worker_task") return `Sending the task to ${action.worker ?? "your digital worker"}. It is sent once: nothing sends it again, ${again}`;
  if (action.kind === "mcp_read") return `Running ${action.tool?.tool ?? "the tool"}, which only reads. It runs once: nothing runs it again, ${again}`;
  return `Calling ${action.tool?.tool ?? "the tool"}. It is called once: nothing calls it again, ${again}`;
}

/** The words of a card's link to its item: [what it says, what it says to a screen reader]. */
function chatActionOpen(action, made) {
  if (!chatActionIsTool(action)) return ["Open the item", "Open the item in Microsoft 365"];
  if (action.kind === "pull_request_comment" || action.kind === "pull_request_review") {
    const what = made ? (action.kind === "pull_request_review" ? "the review" : "the comment") : "the pull request";
    return [`Open ${what}`, `Open ${what} on ${chatToolHost(action.pull)}`];
  }
  return ["Open the item", "Open the item"];
}

/** Who a reply without recipients of its own goes to, as the agent read the mail it answers: its
 * sender, and for a reply all everyone else on it (the owner left out), by list (`to`, `cc`);
 * none when the mail couldn't be read. */
function chatActionReplyTo(action) {
  const item = action.item ?? {};
  if (!item.from || !["mail_reply", "mail_reply_all"].includes(action.kind)) return {};
  if (action.kind === "mail_reply") return { to: [item.from] };
  const seen = new Set();
  const once = (people) => people.filter((address) => !seen.has(address.toLowerCase()) && seen.add(address.toLowerCase()));
  return { to: once([item.from, ...(item.to ?? [])]), cc: once(item.cc ?? []) };
}

/** The subject of a reply to a mail whose subject is `subject`, as Outlook writes it. */
function chatActionReplySubject(subject) {
  return /^re:/i.test(String(subject).trim()) ? String(subject) : `RE: ${subject}`;
}

/** `text` cut to `most` characters at a word, with … when it was longer. */
function chatActionCut(text, most) {
  const said = String(text ?? "");
  if (said.length <= most) return said;
  const cut = said.slice(0, most);
  const word = cut.replace(/\s+\S*$/, "");
  return `${word.length > most / 2 ? word : cut}…`;
}

/** The first lines of `text`: at most 4 with words, and 280 characters, with … when it has more. */
function chatActionLines(text) {
  const lines = String(text ?? "").split("\n").map((line) => line.trimEnd()).filter((line) => line.trim());
  const first = lines.slice(0, 4).join("\n");
  const shown = lines.length > 4 && first.length <= 280 ? `${first}…` : chatActionCut(first, 280);
  return el("span", { class: "chat-action-lines" }, ...wholeWords(shown));
}

/** Recipients, each on a chip of its own; those neither the question nor the answer names are
 * marked, in words for a screen reader. */
function chatActionPeople(action, people) {
  const flagged = new Set((action.flagged ?? []).map((address) => address.toLowerCase()));
  return el("span", { class: "chat-action-people" }, people.map((address) => (flagged.has(address.toLowerCase())
    ? el("span", { class: "chat-action-person flagged" }, address,
      el("span", { class: "visually-hidden", text: " (not named in your question or the answer)" }))
    : el("span", { class: "chat-action-person", text: address }))));
}

/** When `time` is ({ dateTime, timeZone }, as Microsoft Graph writes it): in this browser's time
 * when it is in UTC, else (and always when `asWritten`) as written, with its time zone. */
function chatActionWhen(time, asWritten = false) {
  const written = String(time?.dateTime ?? "");
  const zone = String(time?.timeZone ?? "").trim();
  if (!asWritten && /^(utc|etc\/utc|gmt|coordinated universal time)$/i.test(zone)) {
    const ms = Date.parse(`${written.replace(/(\.\d{3})\d+$/, "$1")}Z`);
    if (Number.isFinite(ms)) return stamp(ms);
  }
  return `${written.replace("T", " ").replace(/(\d{2}:\d{2}):\d{2}(\.\d+)?$/, "$1")} (${zone})`;
}

/** An event's time from its start to its end, the day and time zone they share said once; in the
 * time zone it is written in when `asWritten`. */
function chatActionSpan(start, end, asWritten = false) {
  const [from, to] = [chatActionWhen(start, asWritten), chatActionWhen(end, asWritten)];
  const day = from.lastIndexOf(", ");
  if (day > 0 && to.startsWith(from.slice(0, day + 2))) return `${from} to ${to.slice(day + 2)}`;
  const zone = / \([^()]*\)$/.exec(from)?.[0];
  if (zone && to.endsWith(zone)) {
    const date = from.split(" ")[0];
    return `${from.slice(0, -zone.length)} to ${to.startsWith(`${date} `) ? to.slice(date.length + 1) : to}`;
  }
  return `${from} to ${to}`;
}

/** How a meeting is answered: accepted, tentatively or declined, with a new time proposed or
 * not, and whether its organizer is told. */
function chatActionResponse(action) {
  const body = action.change?.body ?? {};
  const answer = {
    meeting_accept: "Accept",
    meeting_tentative: "Tentatively accept",
    meeting_decline: "Decline",
    meeting_new_time: /\/decline$/i.test(action.change?.path ?? "") ? "Decline, proposing a new time" : "Tentatively accept, proposing a new time",
  }[action.kind] ?? action.verb;
  return `${answer}. The organizer ${body.sendResponse === false ? "isn't" : "is"} told.`;
}

/** Exactly what the button signs off, folded: the change's tool, path, ETag and body as the
 * agent makes it (a step through the owner's other tools: what its sign-off shows), and its
 * SHA-256. */
function chatActionExact(action) {
  const id = action.id;
  const change = action.change ?? {};
  const text = chatActionIsTool(action)
    ? `${String(action.shown ?? "").trimEnd()}\n\nSHA-256 of the change: ${action.digest ?? ""}`
    : [
      `${change.tool ?? ""} ${change.path ?? ""}`,
      change.ifMatch ? `If-Match: ${change.ifMatch}` : null,
      change.body === undefined ? null : JSON.stringify(change.body, null, 2),
      `SHA-256 of the change: ${action.digest ?? ""}`,
    ].filter((line) => line !== null).join("\n");
  const details = el("details", { class: "chat-action-exact", open: chatActions.exact.has(id) },
    el("summary", { id: chatActionId(id, "exact") }, "Exact change"),
    // Focusable, so that a long change scrolls from the keyboard too.
    el("pre", { class: "mono", tabindex: "0", text }));
  details.addEventListener("toggle", () => {
    if (details.open) chatActions.exact.add(id);
    else chatActions.exact.delete(id);
  });
  return details;
}

/** The recipients of a draft that neither the question nor the answer names, said in words, each
 * with Remove while the draft can change. */
function chatActionFlags(action, editing) {
  const flagged = action.flagged ?? [];
  if (!flagged.length || action.state !== "draft") return null;
  const id = action.id;
  const busy = chatActions.busy.get(id);
  const one = flagged.length === 1;
  const removable = chatActionEditable(action) && !editing;
  return el("div", { class: "chat-action-flag" },
    el("p", { id: chatActionId(id, "flag"), tabindex: "-1" }, el("strong", { text: "Check the recipients: " }),
      `${flagged.join(", ")} ${one ? "isn't" : "aren't"} named in your question or the answer. Remove ${one ? "it" : "them"} unless you mean to include ${one ? "it" : "them"}.`),
    removable ? el("div", { class: "chat-action-flag-buttons" }, flagged.map((address, at) => {
      const removing = busy === `remove ${address}`;
      return el("button", {
        type: "button", class: "btn small", "data-icon": "trash", id: chatActionId(id, `drop-${at}`),
        "aria-label": `${removing ? "Removing" : "Remove"} ${address}`, ...drawnBusy(busy), disabled: !busy && authLost,
        onclick: () => chatActionRemove(id, address),
      }, removing ? "Removing…" : "Remove");
    })) : null);
}

/** The recipients the agent left out of a draft: only what the answer quotes named them. */
function chatActionLeftOut(action) {
  const left = action.left_out ?? [];
  if (!left.length) return null;
  const one = left.length === 1;
  return el("p", { class: "muted small" },
    `Left out: ${left.join(", ")}. Only what the answer quotes names ${one ? "this address" : "these addresses"}, and quoted content never adds a recipient.`);
}

/** What a card says of its state, focusable when the focus has nowhere else to go: that its change
 * is being made, how it ended (with the item's link, or who can fix a refusal), that its plan is
 * being drafted, or what it lacks to be made. */
function chatActionSaid(action, state) {
  const id = action.id;
  const said = (tone, ...parts) => el("p", { class: `chat-action-said${tone ? ` ${tone}` : ""}`, id: chatActionId(id, "said"), tabindex: "-1" }, ...parts);
  if (state.key === "making") {
    return said("", chatActionIsTool(action) ? chatToolMaking(action)
      : "Being made with your Microsoft 365 account. It is sent once: nothing sends it again, even after a reload.");
  }
  if (state.key === "drafting") {
    return said("", ...chatActionWords(chatActionSentence(action.missing || "The plan is being drafted: it can start once it is")));
  }
  if (state.key === "unavailable" && action.missing_kind === "attendee") return said("warn-text", chatActionNeeds());
  if (state.key === "unavailable" || state.key === "gone") {
    return said("warn-text", ...chatActionWords(chatActionSentence(action.missing || "It can't be made now")));
  }
  const ended = action.state === "draft" ? null : action.ended;
  if (!ended) return null;
  const parts = [said("", ...chatActionWords(chatActionSentence(chatActionCapital(ended.text))))];
  const link = /^https:\/\//i.test(ended.link ?? "") ? ended.link : null;
  if (action.state === "done" && link) {
    const [text, label] = chatActionOpen(action, true);
    parts[0].append(" ", externalLink(link, text, label, { rel: "noopener noreferrer" }));
  }
  if (action.state === "refused" && ended.fix) {
    parts.push(el("p", { class: "chat-action-fix" }, `${CHAT_ACTION_FIXER[ended.who] ?? "Who can fix this"}: `,
      ...chatActionWords(chatActionSentence(ended.fix))));
  }
  return parts;
}

/** What a meeting without attendees needs before its sign-off, and the other way on. */
function chatActionNeeds() {
  return "This meeting needs an attendee: it can't be signed off until it has one. Add who to invite, or make it a reminder.";
}

/** Who to invite to a meeting that has no attendees yet (#4261): a line for their addresses and
 * Add attendees. What was typed stays while the card is drawn again; a refusal shows under it. */
function chatActionInvite(action) {
  if (!action.needs_attendee || !chatActionEditable(action)) return null;
  const id = action.id;
  const busy = chatActions.busy.get(id);
  const adding = busy === "invite";
  const held = chatActions.invites.get(id) ?? { typed: "", error: "" };
  const [inputId, hintId, errorId] = ["invite", "invite-hint", "invite-error"].map((part) => chatActionId(id, part));
  // The card says above what it lacks: when that is something else, this is said here.
  const needsId = action.missing_kind === "attendee" ? null : chatActionId(id, "needs");
  const input = el("input", {
    type: "text", id: inputId, autocomplete: "off", spellcheck: "false", "aria-invalid": held.error ? "true" : null,
    "aria-describedby": [needsId ?? chatActionId(id, "said"), hintId, errorId].join(" "),
  });
  input.value = held.typed;
  input.addEventListener("input", () => {
    chatActions.invites.set(id, { typed: input.value, error: chatActions.invites.get(id)?.error ?? "" });
  });
  const form = el("form", { class: "chat-action-form", id: chatActionId(id, "invite-form"), "aria-labelledby": chatActionId(id, "h"), novalidate: true },
    needsId ? el("p", { class: "warn-text", id: needsId, text: chatActionNeeds() }) : null,
    el("div", { class: "chat-action-field" },
      el("label", { for: inputId }, "Who to invite"),
      el("div", { class: "chat-action-invite" }, input,
        el("button", {
          type: "submit", class: "btn small", "data-icon": "add", id: chatActionId(id, "add"),
          ...drawnBusy(adding), disabled: !adding && (Boolean(busy) || authLost),
        }, adding ? "Adding…" : "Add attendees")),
      el("p", { class: "muted small", id: hintId, text: "Email addresses, separated by commas. No one is invited until you create the meeting." }),
      el("p", { class: "form-error", id: errorId, role: "alert", text: chatActionCapital(held.error) })));
  form.addEventListener("submit", (submit) => {
    submit.preventDefault();
    return chatActionAdd(id);
  });
  return form;
}

/** The button that makes a reminder's draft a meeting, or a meeting's a reminder (#4261), while
 * the agent says it can switch; null for any other card. */
function chatActionSwitchButton(action) {
  const [label, doing] = {
    event_create: ["Make it a meeting", "Making it a meeting…"],
    reminder_create: ["Make it a reminder", "Making it a reminder…"],
  }[action.switches_to] ?? [];
  if (!label || !chatActionEditable(action)) return null;
  const id = action.id;
  const busy = chatActions.busy.get(id);
  const switching = busy === "switch";
  const text = switching ? doing : label;
  const title = String(action.fields?.subject ?? "").trim();
  return el("button", {
    type: "button", class: "btn small", id: chatActionId(id, "switch"), "aria-label": title ? `${text}: ${title}` : null,
    "aria-describedby": chatActions.errors.has(id) ? chatActionId(id, "error") : null,
    ...drawnBusy(switching), disabled: !switching && (Boolean(busy) || authLost),
    onclick: () => chatActionSwitch(id),
  }, text);
}

/** A card's buttons: Edit, Make it a meeting or Make it a reminder (#4261), Context… (a reply's,
 * #2826) and Dismiss while its draft can change; Copy draft and Open the item when it can't be
 * made; and the button that signs off exactly the change shown and makes it, named for what it does
 * (Send, Accept, …), disabled with the reason while it can't be made. */
function chatActionButtons(action, state) {
  const id = action.id;
  const busy = chatActions.busy.get(id);
  const stopped = Boolean(busy) || authLost;
  const open = action.state === "draft" && action.missing_kind !== "gone";
  const blocked = ["unavailable", "gone", "refused", "failed", "uncertain"].includes(state.key);
  const link = action.state !== "done" && /^https:\/\//i.test(action.web_url ?? "") ? action.web_url : null;
  const [openText, openLabel] = chatActionOpen(action, false);
  const verb = action.verb ?? "Make";
  const how = CHAT_ACTION_VERBS[verb] ?? { icon: null, doing: "Making…" };
  const buttons = [
    chatActionEditable(action) ? el("button", {
      type: "button", class: "btn small", "data-icon": "edit", id: chatActionId(id, "edit"), disabled: stopped,
      onclick: () => chatActionEdit(id),
    }, "Edit") : null,
    chatActionSwitchButton(action),
    chatActionChoosable(action) ? el("button", {
      type: "button", class: "btn small", id: chatActionId(id, "context"), disabled: stopped,
      "aria-describedby": action.context?.line ? chatActionId(id, "used") : null,
      onclick: () => chatActionChoose(id),
    }, "Context…") : null,
    open ? el("button", {
      type: "button", class: "btn small", id: chatActionId(id, "dismiss"), disabled: stopped,
      onclick: () => chatActionDismiss(id),
    }, busy === "dismiss" ? "Dismissing…" : "Dismiss") : null,
    blocked && action.copy ? el("button", {
      type: "button", class: "btn small", "data-icon": "copy", id: chatActionId(id, "copy"),
      onclick: () => copy(action.copy, "Draft"),
    }, "Copy draft") : null,
    link ? externalLink(link, openText, openLabel, {
      class: "btn small", "data-icon": "external", id: chatActionId(id, "open"), rel: "noopener noreferrer",
    }) : null,
    open ? el("button", {
      type: "button", class: "btn small primary chat-action-make", "data-icon": how.icon, id: chatActionId(id, "make"),
      disabled: stopped || !action.available,
      "aria-describedby": [chatActionId(id, "summary"), action.kind === "mcp_read" ? chatActionId(id, "note") : null,
        action.flagged?.length ? chatActionId(id, "flag") : null,
        action.bound ? chatActionId(id, "bound") : null,
        action.available ? null : chatActionId(id, "said")].filter(Boolean).join(" "),
      onclick: () => chatActionMake(id),
    }, busy === "make" ? how.doing : verb) : null,
  ].filter(Boolean);
  return buttons.length ? el("div", { class: "chat-action-buttons" }, buttons) : null;
}

/** A draft field's label, by the action's kind. */
function chatActionLabel(kind, name) {
  if (name === "arguments") return "Arguments";
  if (name === "text") {
    const tool = { pull_request_comment: "Comment", pull_request_review: "Its words", plan: "Plan", worker_task: "Task" }[kind];
    if (tool) return tool;
    if (kind.startsWith("meeting_")) return "Note to the organizer";
    return kind === "event_create" || kind === "reminder_create" ? "Description" : "Message";
  }
  if (name === "subject") return kind === "mail_send" ? "Subject" : "Title";
  return CHAT_ACTION_PEOPLE.find(([key]) => key === name)?.[1] ?? name;
}

/** What a draft field takes, said under it. */
function chatActionHint(kind, name) {
  if (name === "arguments") return "A JSON object, as the tool takes it.";
  if (name === "text" && kind === "plan") return "One step a line, as in Run plan. It is checked again once saved.";
  if (name === "text" && chatActionIsTool({ kind })) return "";
  if (name === "to" && kind === "mail_reply") return "Email addresses, separated by commas. Left empty, the reply goes to the mail's sender.";
  if (name === "to" && kind === "mail_reply_all") return "Email addresses, separated by commas. Left empty, the reply goes to everyone on the mail.";
  if (CHAT_ACTION_PEOPLE.some(([key]) => key === name)) return "Email addresses, separated by commas.";
  if (name === "text" && !["teams_reply", "mail_send", "mail_reply", "mail_reply_all"].includes(kind)) return "Optional.";
  return "";
}

/** The fields of action `action`'s draft the owner may edit, in the order its form shows them. */
function chatActionFields(action) {
  return ["to", "cc", "bcc", "attendees", "subject", "text", "arguments"].filter((name) => (action.editable ?? []).includes(name));
}

/** A draft field's control: a box for words, a plan or arguments, as long as the agent takes
 * them; a line for a subject or recipients. */
function chatActionControl(kind, name, attrs) {
  if (name === "arguments") return el("textarea", { ...attrs, class: "mono", rows: "8", maxlength: "16384", spellcheck: "false" });
  if (name === "text" && kind === "plan") return el("textarea", { ...attrs, class: "mono", rows: "14", maxlength: "64000", spellcheck: "false" });
  if (name === "text") return el("textarea", { ...attrs, rows: "5", maxlength: chatActionIsTool({ kind }) ? "20000" : "16000" });
  return el("input", { ...attrs, type: "text", maxlength: name === "subject" ? "255" : null, spellcheck: name === "subject" ? null : "false" });
}

/** Only the name at the caret goes to Work IQ. As in chatActionChanges, even a space
 * can separate an address from the next attendee. A pick replaces the whole name, also the
 * words after the caret, but never a hand-typed address. */
function chatActionAttendeeAt(text, pos) {
  const part = text.slice(0, pos).split(/[,;]/).pop().trimStart();
  const name = part.replace(/^(?:[^\s@]+@[^\s@]+\s+)+/, "");
  const typed = name.replace(/^@/, "").trim();
  const rest = /^[^\s,;]*(?:\s+[^\s,;@]+(?![^\s,;]))*/.exec(text.slice(pos))[0];
  if (!typed || typed.includes("@") || rest.includes("@")) return null;
  return { what: "attendee", typed, from: pos - name.length, to: pos + rest.length };
}

/** Work IQ may finish loading, turn off or change accounts while the draft is open. */
function chatActionSuggestAttendees(input) {
  if (typeof planSuggest === "undefined" || typeof planText === "undefined") return;
  const on = workiqPeopleAvailable();
  const hint = chatActionHint("event_create", "attendees");
  input.parentElement.querySelector("p").textContent = on ? `${hint} Type a name for suggestions from Work IQ.` : hint;
  planSuggestions()?.on(input, on, null, { prose: true, people: {
    allowed: () => input.isConnected && workiqPeopleAvailable(), account: () => workiq.user,
    search: searchWorkiqPeople, attendeeAt: chatActionAttendeeAt,
  } });
  planSuggestions()?.refreshPeople(input);
}

/** A draft as it is edited in its card: its recipients, subject and words (a step through the
 * owner's other tools: its words, plan or arguments), as the owner types them, then Cancel and
 * Save draft. Escape cancels; a refusal shows under the fields in the agent's words, keeping what
 * was typed. */
function chatActionForm(action, editing) {
  const id = action.id;
  const errorId = chatActionId(id, "form-error");
  const names = chatActionFields(action);
  const field = (name) => {
    const fieldId = chatActionId(id, name);
    const hint = chatActionHint(action.kind, name);
    const attrs = {
      id: fieldId, autocomplete: "off", "aria-describedby": [hint ? `${fieldId}-hint` : null, errorId].filter(Boolean).join(" "),
    };
    const control = chatActionControl(action.kind, name, attrs);
    control.value = editing.values[name] ?? "";
    control.addEventListener("input", () => {
      editing.values[name] = control.value;
    });
    const box = el("div", { class: "chat-action-field" },
      el("label", { for: fieldId }, chatActionLabel(action.kind, name)),
      control,
      hint ? el("p", { class: "muted small", id: `${fieldId}-hint`, text: hint }) : null);
    if (name === "attendees" && !editing.saving) {
      control.classList.add("chat-action-attendees");
      chatActionSuggestAttendees(control);
    }
    return box;
  };
  const form = el("form", { class: "chat-action-form", id: chatActionId(id, "form"), "aria-labelledby": chatActionId(id, "h"), novalidate: true },
    names.map(field),
    el("p", { class: "form-error", id: errorId, role: "alert", text: chatActionCapital(editing.error) }),
    el("div", { class: "chat-action-form-buttons" },
      el("button", {
        type: "button", class: "btn small", id: chatActionId(id, "cancel"), ...drawnBusy(editing.saving),
        onclick: () => chatActionCancel(id),
      }, "Cancel"),
      el("button", {
        type: "submit", class: "btn small primary", "data-icon": "save", id: chatActionId(id, "save"),
        ...drawnBusy(editing.saving), disabled: !editing.saving && authLost,
      }, editing.saving ? "Saving…" : "Save draft")));
  form.addEventListener("submit", (submit) => {
    submit.preventDefault();
    return chatActionSave(id);
  });
  form.addEventListener("keydown", (press) => {
    if (press.key !== "Escape" || editing.saving) return;
    press.preventDefault();
    press.stopPropagation();
    chatActionCancel(id);
  });
  return form;
}

/** The action `id` of the Ask conversation open, as the agent last answered with it. */
function chatActionFind(id) {
  return chat.thread.conversation?.actions?.find((a) => a.id === id) ?? null;
}

/** Keeps `card`, an action as the agent answered with it, in conversation `conversation`, when
 * that is still the one open. Who to invite is let go once the card doesn't ask for it. */
function chatActionPut(conversation, card) {
  if (!card?.needs_attendee) chatActions.invites.delete(card?.id);
  const kept = chat.thread.conversation;
  if (chat.thread.id !== conversation || !kept?.actions || !card?.id) return;
  const at = kept.actions.findIndex((a) => a.id === card.id);
  if (at >= 0) kept.actions[at] = card;
}

/** The route of action `id` of conversation `conversation`, and `more` under it. */
function chatActionPath(conversation, id, more = "") {
  return `/api/chat/conversations/${encodeURIComponent(conversation)}/actions/${encodeURIComponent(id)}${more}`;
}

/** Where the caret is in `node`, a text field: [start, end]; null for any other control. */
function chatCaret(node) {
  return typeof node?.selectionStart === "number" ? [node.selectionStart, node.selectionEnd] : null;
}

/** Draws action `id`'s card again in place, the focus (and the caret) kept on the control that
 * had it, or moved to `focus` (an element's id), else to the card's heading when its control is
 * gone; a card no longer shown draws the conversation again. */
function chatActionRedraw(id, focus = null) {
  const old = $("#ask-feed").querySelector(`[data-chat-action="${id}"]`);
  const action = chatActionFind(id);
  let target = focus;
  if (!old || !action || action.state === "dismissed") {
    renderAskConversation();
  } else {
    const active = document.activeElement;
    const kept = active && active !== old && old.contains(active) && active.id ? { id: active.id, caret: chatCaret(active) } : null;
    old.replaceWith(chatActionCard(action));
    if (!target && kept) {
      const again = document.getElementById(kept.id);
      if (again && !again.disabled) {
        again.focus();
        if (kept.caret) again.setSelectionRange?.(...kept.caret);
        return;
      }
      target = chatActionId(id, "h");
    }
  }
  if (target) (document.getElementById(target) ?? document.getElementById(chatActionId(id, "h")))?.focus();
}

/** Edit: the draft's fields in its card, as the agent keeps them, the first focused. */
function chatActionEdit(id) {
  const action = chatActionFind(id);
  if (!action || !chatActionEditable(action) || chatActions.busy.has(id) || authLost) return;
  const fields = action.fields ?? {};
  const values = {};
  for (const name of action.editable) {
    const value = fields[name];
    if (Array.isArray(value)) values[name] = value.join(", ");
    else if (name === "arguments") values[name] = JSON.stringify(value ?? {}, null, 2);
    else values[name] = String(value ?? "");
  }
  chatActions.editing.set(id, { values, error: "", saving: false });
  chatActions.context.delete(id);
  chatActions.errors.delete(id);
  chatActionRedraw(id, chatActionId(id, chatActionFields(action)[0]));
}

/** Cancel: the draft as the agent keeps it, the focus back on Edit. */
function chatActionCancel(id) {
  if (!chatActions.editing.has(id)) return;
  chatActions.editing.delete(id);
  chatActionRedraw(id, chatActionId(id, "edit"));
}

/** The addresses in `typed`, separated by commas, semicolons or spaces. */
function chatActionAddresses(typed) {
  return String(typed ?? "").split(/[\s,;]+/).filter(Boolean);
}

/** What the owner changed of a draft (`values`, as typed), as the agent takes it: the subject and
 * words as typed, a list of recipients as its addresses, a tool's arguments as the JSON object
 * typed. Arguments that aren't one throw, saying so. */
function chatActionChanges(action, values) {
  const fields = action.fields ?? {};
  const changes = {};
  for (const name of action.editable ?? []) {
    const typed = String(values[name] ?? "");
    if (name === "text") {
      if (typed.trimEnd() !== String(fields.text ?? "").trimEnd()) changes.text = typed;
    } else if (name === "subject") {
      if (typed.trim() !== String(fields.subject ?? "").trim()) changes.subject = typed.trim();
    } else if (name === "arguments") {
      let given;
      try {
        given = JSON.parse(typed);
      } catch {
        throw new Error("The arguments aren't valid JSON: write them as a JSON object, in braces.");
      }
      if (!given || typeof given !== "object" || Array.isArray(given)) throw new Error("The arguments are a JSON object, in braces.");
      if (JSON.stringify(given) !== JSON.stringify(fields.arguments ?? {})) changes.arguments = given;
    } else {
      const people = chatActionAddresses(typed);
      const were = (fields[name] ?? []).map((address) => address.toLowerCase());
      if (people.length !== were.length || people.some((address, at) => address.toLowerCase() !== were[at])) changes[name] = people;
    }
  }
  return changes;
}

/** Save draft: what the owner changed goes to the agent, which keeps the draft with its new
 * digest, to sign off anew. Nothing changed, nothing is sent. */
async function chatActionSave(id) {
  const editing = chatActions.editing.get(id);
  const action = chatActionFind(id);
  const conversation = chat.thread.id;
  if (!editing || !action || editing.saving || authLost) return;
  let changes;
  try {
    changes = chatActionChanges(action, editing.values);
  } catch (err) {
    editing.error = err.message;
    chatActionRedraw(id, chatActionId(id, "arguments"));
    return;
  }
  if (!Object.keys(changes).length) {
    chatActionCancel(id);
    return;
  }
  editing.saving = true;
  editing.error = "";
  chatActions.busy.set(id, "save");
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id), { method: "POST", body: JSON.stringify(changes) });
    chatActions.busy.delete(id);
    chatActions.editing.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "edit"));
  } catch (err) {
    chatActions.busy.delete(id);
    editing.saving = false;
    editing.error = err.message;
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, chatActionFields(action)[0]));
  }
}

/** The card's button: signs off exactly the change the card shows, by its digest, and the agent
 * makes it once. While it is made nothing can send it again. A refusal shows in the agent's
 * words, with the card as the agent keeps it now: made in another tab, what it lacks, or a draft
 * that changed since the card showed it, which sent nothing and needs a sign-off of its own. */
async function chatActionMake(id) {
  const action = chatActionFind(id);
  const conversation = chat.thread.id;
  if (!action || action.state !== "draft" || !action.available || chatActions.busy.has(id)
    || chatActions.editing.has(id) || authLost) return;
  const digest = action.digest;
  chatActions.busy.set(id, "make");
  chatActions.errors.delete(id);
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id, "/make"), { method: "POST", body: JSON.stringify({ digest }) });
    chatActions.busy.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "said"));
  } catch (err) {
    chatActions.busy.delete(id);
    chatActions.errors.set(id, approvalRefusal(err));
    if (chat.thread.id !== conversation) return;
    await chatReloadThread();
    const now = chatActionFind(id);
    if (now?.state === "draft" && now.digest !== digest) chatActions.resign.set(id, digest);
    // A card that says itself what it lacks (Work IQ's sign-in, the changes, the tool) needs no
    // alert repeating it.
    if (now?.state === "draft" && !now.available && now.missing) chatActions.errors.delete(id);
    chatActionRedraw(id, chatActionId(id, now?.state === "draft" && now.available ? "make" : "said"));
  }
}

/** Dismiss: the owner doesn't want the step, and its card leaves, the focus on the next one (else
 * the answer's next steps, else the conversation). */
async function chatActionDismiss(id) {
  const action = chatActionFind(id);
  const conversation = chat.thread.id;
  if (!action || action.state !== "draft" || action.missing_kind === "gone" || chatActions.busy.has(id) || authLost) return;
  const cards = chatActionsOf(chat.thread.conversation, action.task);
  const at = cards.findIndex((a) => a.id === id);
  const next = cards[at + 1] ?? cards[at - 1] ?? null;
  chatActions.busy.set(id, "dismiss");
  chatActions.errors.delete(id);
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id, "/dismiss"), { method: "POST" });
    chatActions.busy.delete(id);
    chatActions.editing.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id !== conversation) return;
    renderAskConversation();
    const to = (next && document.getElementById(chatActionId(next.id, "h")))
      ?? document.getElementById(`chat-actions-${action.task}-h`) ?? $("#ask-feed");
    to.focus();
  } catch (err) {
    chatActions.busy.delete(id);
    chatActions.errors.set(id, err.message);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "dismiss"));
  }
}

/** Remove, beside a recipient neither the question nor the answer names: the draft without it,
 * to sign off anew. */
async function chatActionRemove(id, address) {
  const action = chatActionFind(id);
  const conversation = chat.thread.id;
  if (!action || !chatActionEditable(action) || chatActions.busy.has(id) || authLost) return;
  const changes = {};
  for (const [name] of CHAT_ACTION_PEOPLE) {
    const people = action.fields?.[name];
    if (!Array.isArray(people) || !action.editable.includes(name)) continue;
    const kept = people.filter((person) => person.toLowerCase() !== address.toLowerCase());
    if (kept.length !== people.length) changes[name] = kept;
  }
  if (!Object.keys(changes).length) return;
  chatActions.busy.set(id, `remove ${address}`);
  chatActions.errors.delete(id);
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id), { method: "POST", body: JSON.stringify(changes) });
    chatActions.busy.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, (card.flagged ?? []).length ? "drop-0" : "edit"));
  } catch (err) {
    chatActions.busy.delete(id);
    chatActions.errors.set(id, err.message);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "drop-0"));
  }
}

/** Make it a meeting, or Make it a reminder (#4261): the agent makes the draft one of the other
 * kind, to sign off anew. The focus goes to who to invite when the card asks for it, else to the
 * card's heading, which names its kind now; after a refusal it stays on the button, the agent's
 * words on the card. */
async function chatActionSwitch(id) {
  const action = chatActionFind(id);
  const conversation = chat.thread.id;
  if (!action?.switches_to || !chatActionEditable(action) || chatActions.busy.has(id) || chatActions.editing.has(id) || authLost) return;
  chatActions.busy.set(id, "switch");
  chatActions.errors.delete(id);
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id), { method: "POST", body: JSON.stringify({ kind: action.switches_to }) });
    chatActions.busy.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, card.needs_attendee ? "invite" : "h"));
  } catch (err) {
    chatActions.busy.delete(id);
    chatActions.errors.set(id, err.message);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "switch"));
  }
}

/** Add attendees (#4261): the addresses typed become the meeting's attendees, to sign off anew. The
 * focus goes to the warning about one neither the question nor the answer names, else to Edit,
 * never to the button that sends the invitations. A refusal keeps what was typed. */
async function chatActionAdd(id) {
  const action = chatActionFind(id);
  const conversation = chat.thread.id;
  if (!action?.needs_attendee || !chatActionEditable(action) || chatActions.busy.has(id) || chatActions.editing.has(id) || authLost) return;
  const typed = chatActions.invites.get(id)?.typed ?? "";
  const attendees = chatActionAddresses(typed);
  if (!attendees.length) {
    chatActions.invites.set(id, { typed, error: "Type at least one email address." });
    chatActionRedraw(id, chatActionId(id, "invite"));
    return;
  }
  chatActions.invites.set(id, { typed, error: "" });
  chatActions.busy.set(id, "invite");
  chatActions.errors.delete(id);
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id), { method: "POST", body: JSON.stringify({ attendees }) });
    chatActions.busy.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, (card.flagged ?? []).length ? "flag" : "edit"));
  } catch (err) {
    chatActions.busy.delete(id);
    chatActions.invites.set(id, { typed: chatActions.invites.get(id)?.typed ?? typed, error: err.message });
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "invite"));
  }
}

/** The session ended: the page forgets what it held of the cards. */
function forgetChatActions() {
  for (const held of Object.values(chatActions)) held.clear();
}

/** Whether a Context choice may be made for action `action` (#2826): a reply's draft, still
 * offered, that read what is around it. */
function chatActionChoosable(action) {
  return action?.state === "draft" && action.missing_kind !== "gone"
    && ["teams_reply", "mail_reply", "mail_reply_all"].includes(action.kind)
    && Boolean(action.context?.sources?.length);
}

/** A reply's Context choice in its card: what its draft can read, ticked as it read it, then
 * Cancel and Redraft. Escape cancels; a refusal shows under the sources in the agent's words,
 * keeping what was ticked. */
function chatActionContextForm(action, choosing) {
  const id = action.id;
  const errorId = chatActionId(id, "context-error");
  const busy = Boolean(choosing.saving);
  const sources = draftContextSources(chatActionId(id, "context"), action.context.sources, choosing.pick, {
    disabled: busy, legend: "What the redraft reads", described: errorId,
  });
  const form = el("form", {
    class: "chat-action-form", id: chatActionId(id, "context-form"), "aria-labelledby": chatActionId(id, "h"), novalidate: true,
  },
  sources,
  (choosing.pick.leftOut.size ? el("p", { class: "muted small", text: "The messages you left out stay left out." }) : null),
  el("p", { class: "form-error", id: errorId, role: "alert", text: chatActionCapital(choosing.error) }),
  el("div", { class: "chat-action-form-buttons" },
    el("button", {
      type: "button", class: "btn small", id: chatActionId(id, "context-cancel"), ...drawnBusy(busy),
      onclick: () => chatActionUnchoose(id),
    }, "Cancel"),
    el("button", {
      type: "submit", class: "btn small primary", id: chatActionId(id, "redraft"),
      ...drawnBusy(busy), disabled: !busy && authLost,
    }, busy ? "Redrafting…" : "Redraft")));
  form.addEventListener("submit", (submit) => {
    submit.preventDefault();
    return chatActionRedraft(id);
  });
  form.addEventListener("keydown", (press) => {
    if (press.key !== "Escape" || busy) return;
    press.preventDefault();
    press.stopPropagation();
    chatActionUnchoose(id);
  });
  return form;
}

/** Context…: what the reply's draft can read, in its card, ticked as it read it, the first
 * source focused. */
function chatActionChoose(id) {
  const action = chatActionFind(id);
  if (!chatActionChoosable(action) || chatActions.busy.has(id) || authLost) return;
  chatActions.context.set(id, { pick: draftContextPick(action.context.choice), error: "", saving: false });
  chatActions.errors.delete(id);
  chatActionRedraw(id, `${chatActionId(id, "context")}-source-0`);
}

/** Cancel: the choice as the draft read it, the focus back on Context…. */
function chatActionUnchoose(id) {
  if (!chatActions.context.has(id)) return;
  chatActions.context.delete(id);
  chatActionRedraw(id, chatActionId(id, "context"));
}

/** Redraft: the agent reads around the reply again with what is ticked and drafts it anew, and
 * the card shows the new draft and what it read. A refusal keeps the choice, in the agent's words. */
async function chatActionRedraft(id) {
  const choosing = chatActions.context.get(id);
  const conversation = chat.thread.id;
  if (!choosing || choosing.saving || authLost) return;
  choosing.saving = true;
  choosing.error = "";
  chatActions.busy.set(id, "context");
  chatActionRedraw(id);
  try {
    const card = await api(chatActionPath(conversation, id, "/context"), {
      method: "POST", body: JSON.stringify(draftContextChoice(choosing.pick, true)),
    });
    chatActions.busy.delete(id);
    chatActions.context.delete(id);
    chatActions.resign.delete(id);
    chatActionPut(conversation, card);
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "context"));
  } catch (err) {
    chatActions.busy.delete(id);
    choosing.saving = false;
    choosing.error = err.message;
    if (chat.thread.id === conversation) chatActionRedraw(id, chatActionId(id, "redraft"));
  }
}

// ---------- what a reply's draft reads (#2826) ----------
// The stand-in's reply pane, the Inbox's reply proposals and Ask's reply cards share these: the
// sources a draft can read, each ticked or not, and the messages it reads, each kept or left out.

/** What is ticked of choice `choice` (`{off, left_out, added}`, or none for what a draft reads
 * unless told otherwise), as sets the page can change. */
function draftContextPick(choice) {
  return {
    off: new Set(choice?.off ?? []), leftOut: new Set(choice?.left_out ?? []), added: new Set(choice?.added ?? []),
  };
}

/** Whether source `source` is ticked in `pick`: one read unless told otherwise is, until turned
 * off; one the owner may add isn't, until added. */
function draftContextTicked(pick, source) {
  return source.default_on ? !pick.off.has(source.key) : pick.added.has(source.key);
}

/** Ticks source `source` in `pick` (`on`) or not. */
function draftContextTick(pick, source, on) {
  const list = source.default_on ? pick.off : pick.added;
  if (on === Boolean(source.default_on)) list.delete(source.key);
  else list.add(source.key);
}

/** `pick` as the agent takes it, its lists sorted. With `always`, all three lists; else only
 * those with something in them, and null when the draft reads what it would unless told
 * otherwise. */
function draftContextChoice(pick, always = false) {
  const lists = { off: [...pick.off].sort(), left_out: [...pick.leftOut].sort(), added: [...pick.added].sort() };
  if (always) return lists;
  const given = Object.fromEntries(Object.entries(lists).filter(([, list]) => list.length));
  return Object.keys(given).length ? given : null;
}

/** The sources a draft can read, `sources` as the agent lists them, each a box ticked as `pick`
 * has it, its label saying how much it holds; under them, what the draft went without and what
 * may be added. Ids start with `prefix`; `changed` is called after a box changes `pick`;
 * `described` is another element's id each box is described by, such as the form's error;
 * `boxAttrs(at)` gives the box of source number `at` more attributes. */
function draftContextSources(prefix, sources, pick, { disabled = false, changed = null, legend = "What the draft reads", described = null, boxAttrs = null } = {}) {
  const hintId = `${prefix}-hint`;
  const notes = [];
  for (const source of sources) {
    if (source.on && source.why && draftContextTicked(pick, source)) notes.push(`${source.label}: ${String(source.why).replace(/[.]$/, "")}.`);
  }
  if (sources.some((source) => !source.default_on)) notes.push("A source marked “you may add” is off unless you tick it.");
  if (!sources.length) notes.push("It reads nothing but the message.");
  const items = sources.map((source, at) => {
    const box = el("input", {
      type: "checkbox", id: `${prefix}-source-${at}`, "data-source": source.key, disabled,
      "aria-describedby": [hintId, described].filter(Boolean).join(" "), ...(boxAttrs?.(at) ?? {}),
    });
    box.checked = draftContextTicked(pick, source);
    box.addEventListener("change", () => {
      draftContextTick(pick, source, box.checked);
      changed?.(source, box.checked);
    });
    return el("li", {},
      el("label", { class: "check", for: box.id }, box,
        el("span", {}, ...wholeWords(source.default_on ? source.label : `${source.label} (you may add)`))));
  });
  return el("fieldset", { class: "field draft-context-sources", "aria-describedby": described },
    el("legend", {}, legend),
    items.length ? el("ul", { class: "plain-list draft-context-list" }, items) : null,
    el("p", { class: "muted small draft-context-hint", id: hintId }, ...wholeWords(notes.join(" "))));
}

/** Message (or mail) `message` as a line beside its box: whether it came before or after the
 * question, who wrote it and when, then what it says, cut short. */
function draftContextMessageLine(message, mails) {
  const text = String(mails && message.subject ? `${message.subject}: ${message.text ?? ""}` : message.text ?? "").replace(/\s+/g, " ").trim();
  const cut = text.length > 200 ? `${text.slice(0, 199).trimEnd()}…` : text;
  const when = mails ? null : (message.when === "after" ? "After" : "Before");
  return [when, message.by || "Someone", message.at ? stamp(message.at) : null].filter(Boolean).join(" · ") + (cut ? `: ${cut}` : "");
}

/** The messages a draft reads, `messages` as the agent read them, each with an id a box kept
 * unless `pick` leaves it out; the question itself (no id) reads always. Ids start with `prefix`;
 * `changed` is called after a box changes `pick`. */
function draftContextMessages(prefix, messages, pick, { mails = false, disabled = false, changed = null, note = "" } = {}) {
  const hintId = `${prefix}-messages-hint`;
  const items = messages.filter((message) => message.id && !message.asked).map((message, at) => {
    const box = el("input", {
      type: "checkbox", id: `${prefix}-message-${at}`, "data-message": message.id, disabled, "aria-describedby": hintId,
    });
    box.checked = !pick.leftOut.has(message.id);
    box.addEventListener("change", () => {
      if (box.checked) pick.leftOut.delete(message.id);
      else pick.leftOut.add(message.id);
      changed?.(message, box.checked);
    });
    return el("li", {},
      el("label", { class: "check", for: box.id }, box, el("span", {}, ...wholeWords(draftContextMessageLine(message, mails)))));
  });
  const hint = [mails ? "Untick a mail to leave it out of the draft." : "Untick a message to leave it out of the draft.", note]
    .filter(Boolean).join(" ");
  return el("fieldset", { class: "field draft-context-sources" },
    el("legend", {}, mails ? "Mails it reads" : "Messages it reads"),
    items.length ? el("ul", { class: "plain-list draft-context-list" }, items) : null,
    el("p", { class: "muted small draft-context-hint", id: hintId }, ...wholeWords(hint)));
}

/** `n` of `word`: `1 message`, `2 messages`. */
function draftContextCount(n, word) {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

/** What changed since the question, by `since` (`{in, count}`), as a sentence. */
function draftContextSince(since) {
  if (!since) return "";
  const mails = since.in === "mails";
  if (!since.count) return mails ? "No new mails since the mail." : "No new messages since the question.";
  return `${draftContextCount(since.count, mails ? "new mail" : "new message")} since ${mails ? "the mail" : "the question"}.`;
}
