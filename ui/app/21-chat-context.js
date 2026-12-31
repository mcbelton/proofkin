// ---------- chat context: receipts, question ids and history pages (#2064, part 3) ----------
// Under each answer in Ask an agent, a Context chip lists its receipt: what the context of the
// question it answers used and withheld, each named as What it remembers names it (#3687), with
// why, the tokens of each part and the budget (docs/chat-context.md). Each question gets a ULID
// when it is written, and a retry sends it again, so the agent asks and keeps it once. A
// conversation opens at its latest page of messages; the older ones come a page at a time as it is
// scrolled up, or with Show earlier messages. One continued from another past its soft limit links
// to it. Settings › Data and retention sets the context's limit.

/** A new ULID for time `now` (ms): 10 characters of the time, then 16 random ones, in
 * Crockford's base 32, as the agent checks a question's id. */
function chatUlid(now = Date.now()) {
  const digits = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let time = "";
  let ms = Math.max(0, Math.floor(now));
  for (let i = 0; i < 10; i += 1) {
    time = digits[ms % 32] + time;
    ms = Math.floor(ms / 32);
  }
  let random = "";
  let value = 0;
  let bits = 0;
  for (const byte of crypto.getRandomValues(new Uint8Array(10))) {
    value = (value << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      random += digits[(value >> bits) & 31];
    }
    value &= (1 << bits) - 1;
  }
  return time + random;
}

/** The id question `text` to responder `to` goes with in `thread`: the one it went with before
 * when it is sent again, as after a send that failed but may have reached the agent; else a new
 * one, as for the same words to another responder or with a different quoted message. */
function chatQuestionId(thread, text, to, message) {
  if (thread.unsent?.text !== text || thread.unsent?.to !== to || thread.unsent?.message !== message) {
    thread.unsent = { text, to, message, id: chatUlid() };
  }
  return thread.unsent.id;
}

/** Where the agent kept a question it refused as sent already (409, naming its conversation and
 * task), or null for any other error. */
function chatSentAlready(err) {
  if (err?.status !== 409 || !err.body || !("task" in err.body)) return null;
  return { conversation: err.body.conversation ?? null, task: err.body.task ?? null };
}

/** The question just sent in `thread` was kept already, as a retry or another tab sent it: the
 * conversation it is in shows it once, as the agent keeps it. */
function chatAskedAlready(thread, sent) {
  thread.unsent = null;
  if (authLost || thread !== chat.thread) return;
  if (sent.conversation && thread.id !== sent.conversation) chatKeptIn(thread, sent.conversation, null);
  else chatReloadThread();
}

// ---------- the Context chip ----------
/** A part of a receipt, as the chip names it. */
function chatReceiptPart(part) {
  return { turn: "Turn", pinned: "Pinned item", summary: "Memory's sum", excerpt: "Excerpt" }[part] ?? part;
}

/** Why a receipt's part was withheld (`left`, with its `why` and its `labels`), in words. */
function chatReceiptWhy(left) {
  switch (left.why) {
    case "responder": return "another responder answered it";
    case "m365": return "another responder answered it with Microsoft 365 content";
    case "account": return "Microsoft 365 answered it for another account";
    case "labels": return `its sensitivity labels aren't allowed: ${(left.labels ?? []).join(", ")}`;
    case "room": return "no room was left for it in the budget";
    case "follow_ups_off": return "you turned off carrying this peer's turns to its follow-ups";
    default: return String(left.why ?? "withheld");
  }
}

function chatTokens(n) {
  const count = Number(n ?? 0);
  return `${count.toLocaleString()} token${count === 1 ? "" : "s"}`;
}

/** A receipt's budget, in a sentence: its tokens, and what set them. */
function chatReceiptBudget(budget) {
  const tokens = chatTokens(budget?.tokens);
  if (budget?.from === "cap") {
    return `Budget: ${tokens}, your limit${budget.window ? ` (the model window is ${chatTokens(budget.window)})` : ""}.`;
  }
  if (budget?.from === "fallback") return `Budget: ${tokens}: the model window isn't known.`;
  return `Budget: ${tokens}: the model window of ${chatTokens(budget?.window)}, less room for the answer and instructions.`;
}

/** How far down the context-full ladder a receipt's context went, in a sentence. */
function chatReceiptRung(receipt) {
  if (!receipt.used?.length && receipt.rung === "whole") return "No earlier turn went with the question.";
  return {
    whole: "Every earlier turn it may see went whole.",
    summarized: "Older turns went as their summary.",
    left_out: "Older turns were left out for room; the latest that fit went whole.",
    cut: "Not even the latest turn fit whole: its answer was cut to fit.",
    question_only: "No earlier turn fit: the question went alone.",
  }[receipt.rung] ?? "";
}

/** What the chip says of a receipt: how many parts it lists as used and as withheld. */
function chatReceiptSummary(receipt) {
  const used = receipt.shown?.used?.length ?? 0;
  const withheld = receipt.shown?.withheld?.length ?? 0;
  if (!used && !withheld) return "question only";
  return [used ? `${used} used` : null, withheld ? `${withheld} withheld` : null].filter(Boolean).join(", ");
}

/** A link (with id `id`, so a redraw keeps its focus) named `words`, that shows the turn of message
 * `cite` in the conversation, as the links of What it remembers do. */
function chatReceiptLink(id, cite, words, title) {
  return el("button", { type: "button", class: "btn link", id, title, onclick: () => chatMemoryShowTurn(cite) }, ...wholeWords(words));
}

/** A receipt's turn, by its question; one whose question was deleted isn't linked. */
function chatReceiptTurn(turn, id) {
  if (turn.deleted || turn.seq == null) return el("span", { class: "muted", text: "a deleted message" });
  return chatReceiptLink(id, { id: turn.id, seq: turn.seq }, chatMemoryQuote(turn.question), "Show this turn in the conversation");
}

/** A receipt's memory item, by its kind and words, linked to the first turn it comes from that the
 * conversation still holds. */
function chatReceiptItem(item, id) {
  if (item.gone) return el("span", { class: "muted", text: "an item the memory no longer holds" });
  const words = `${chatMemoryKindName(item.kind)}: ${item.text}`;
  const cite = item.cites?.find((c) => c.seq != null);
  return el("span", {},
    cite ? chatReceiptLink(id, cite, words, "Show the turn it comes from in the conversation") : wholeWords(words),
    item.status === "forgotten" ? " (you forgot it since)" : null);
}

/** An entry of a receipt's `shown` (src/chats/receipts/shown.rs), used or withheld (`left`): what it
 * is, its tokens or why it was withheld, then its turn or its memory items by name, never by id. */
function chatReceiptEntry(entry, id, left = false) {
  const head = [chatReceiptPart(entry.part)];
  if (entry.tokens != null) head.push(chatTokens(entry.tokens));
  if (entry.cut) head.push("cut to fit");
  if (entry.summed) head.push("as part of the memory's sum");
  if (left) head.push(chatReceiptWhy(entry));
  else if (entry.why) head.push(`the rest stayed out: ${chatReceiptWhy(entry)}`);
  if (entry.turn?.answer_deleted) head.push("its answer was deleted");
  const names = entry.turn ? [chatReceiptTurn(entry.turn, id)]
    : (entry.items ?? []).map((item, at) => chatReceiptItem(item, `${id}-${at}`));
  return el("li", {}, `${head.join(" · ")}${names.length ? ": " : ""}`,
    names.length > 1 ? el("ul", {}, ...names.map((name) => el("li", {}, name))) : names);
}

/** Whether a receipt is open in the conversation shown. */
function chatReceiptShown() {
  return chat.thread.turns.some((turn) => chat.receiptsOpen.has(turn.receipt?.answer));
}

/** The receipt of an answer, listed: its budget, its tokens, how far down the ladder it went,
 * and each part its context used and withheld. */
function chatReceiptPanel(receipt, id) {
  const tokens = receipt.tokens ?? {};
  const { used = [], withheld = [] } = receipt.shown ?? {};
  const head = `${id}-h`;
  return el("div", { class: "ask-receipt small", id, role: "region", "aria-labelledby": head },
    el("p", { class: "ask-receipt-head", id: head, text: "What went with the question" }),
    el("p", { text: chatReceiptBudget(receipt.budget) }),
    el("p", {
      text: `Tokens: context ${Number(tokens.context ?? 0).toLocaleString()}, question ${Number(tokens.question ?? 0).toLocaleString()}${tokens.attachments ? `, attachments ${Number(tokens.attachments).toLocaleString()}` : ""}.`,
    }),
    el("p", { text: chatReceiptRung(receipt) }),
    used.length ? [el("p", { class: "ask-receipt-head", text: "Used" }),
      el("ul", {}, ...used.map((entry, at) => chatReceiptEntry(entry, `${id}-used-${at}`)))] : null,
    withheld.length ? [el("p", { class: "ask-receipt-head", text: "Withheld" }),
      el("ul", {}, ...withheld.map((entry, at) => chatReceiptEntry(entry, `${id}-withheld-${at}`, true)))] : null,
    el("p", { class: "muted", text: "The receipt keeps no words: these are the conversation's and its memory's, as this page last read them." }));
}

/** An answer's Context chip (`turn.receipt`, as the history page gives it), which shows and hides
 * its receipt; Escape hides it, the focus back on the chip. Open stays open as the conversation
 * redraws. Null for an answer without one, as one asked before receipts were kept. */
function chatReceiptNode(turn) {
  const receipt = turn.receipt;
  if (!receipt?.answer) return null;
  const key = receipt.answer;
  const id = `ask-receipt-${key}`;
  const open = chat.receiptsOpen.has(key);
  const panel = chatReceiptPanel(receipt, id);
  panel.hidden = !open;
  const chip = el("button", {
    type: "button", class: "chip ask-context-chip", id: `ask-context-${key}`,
    "aria-expanded": String(open), "aria-controls": id,
    title: "Show what went with the question to its responder",
  }, `Context: ${chatReceiptSummary(receipt)}`);
  const show = (on) => {
    if (on) chat.receiptsOpen.add(key);
    else chat.receiptsOpen.delete(key);
    chip.setAttribute("aria-expanded", String(on));
    panel.hidden = !on;
    if (!on) chatMemoryUnframe();
  };
  chip.addEventListener("click", () => show(!chat.receiptsOpen.has(key)));
  const box = el("div", { class: "ask-context" }, chip, panel);
  box.addEventListener("keydown", (press) => {
    if (press.key !== "Escape" || !chat.receiptsOpen.has(key)) return;
    press.preventDefault();
    press.stopPropagation();
    show(false);
    chip.focus();
  });
  return box;
}

// ---------- history pages ----------
/** Conversation `view`, its latest page as the agent answers with it, after `had`, as this page
 * has it: the older messages already read stay before it when none is missing between them. */
function chatWithOlder(view, had) {
  const messages = view.messages ?? [];
  const first = messages[0]?.seq;
  if (!view.more || had?.id !== view.id || first == null) return view;
  const older = (had.messages ?? []).filter((m) => m.seq < first);
  if (!older.length || older.at(-1).seq + 1 !== first) return view;
  return { ...view, messages: [...older, ...messages], more: Boolean(had.more) };
}

/** Kept conversation `id` with its latest page of messages (GET /api/chat/conversations/{id}),
 * after the older ones read already: `had()` gives the conversation as the page has it once the
 * page arrives, so an older page read meanwhile stays (see chatWithOlder). */
async function chatFetchConversation(id, had) {
  const view = await api(`/api/chat/conversations/${encodeURIComponent(id)}`);
  return chatWithOlder(view, had());
}

/** Draws the feed of `shown` (chat.thread, or chat.privateShown) again where it was read, the
 * older messages above it. `focus`: Show earlier messages had the focus, which stays on it, or
 * goes to the feed once it is gone. */
function chatRedrawShown(shown, focus) {
  const ask = shown === chat.thread;
  if (ask) renderAskConversation(true);
  else if (shown === chat.privateShown) renderPrivateFeed(false, true);
  else return;
  if (!focus) return;
  const button = document.getElementById(`${ask ? "ask" : "private"}-older`);
  (button && !button.disabled ? button : $(ask ? "#ask-feed" : "#private-feed")).focus();
}

/** Reads the page of messages before the first one `shown` (chat.thread, or chat.privateShown)
 * has, and shows it above them. */
async function chatLoadOlder(shown) {
  const kept = shown?.conversation;
  const first = kept?.messages?.[0]?.seq;
  if (!kept?.more || first == null || shown.older?.loading) return;
  const focus = /-older$/.test(document.activeElement?.id ?? "");
  shown.older = { loading: true, error: "" };
  chatRedrawShown(shown, false);
  try {
    const page = await api(`/api/chat/conversations/${encodeURIComponent(kept.id)}?before=${encodeURIComponent(first)}`);
    shown.older = null;
    const now = shown.conversation;
    if (authLost) return;
    // Read again meanwhile from its latest page: the next scroll reads before that one.
    if (now?.messages?.[0]?.seq === first) {
      const older = (page.messages ?? []).filter((m) => m.seq < first);
      const merged = { ...now, messages: [...older, ...now.messages], more: Boolean(page.more) && older.length > 0 };
      if (shown === chat.thread) askThreadFrom(shown, merged);
      else shown.conversation = merged;
    }
  } catch (err) {
    if (authLost) return;
    shown.older = { loading: false, error: err.message };
  }
  chatRedrawShown(shown, focus);
}

/** The feed `feed` of `shown` was scrolled: near its top, its older messages are read. */
function chatFeedScrolled(feed, shown) {
  if (shown?.conversation?.more && feed.scrollTop < 160) chatLoadOlder(shown);
}

/** What heads the feed of `shown` (`name`: ask or private): Show earlier messages while older
 * ones are left, with why the last read failed; at its start, the conversation it continues. */
function chatHistoryHead(shown, name) {
  const kept = shown?.conversation;
  if (!kept) return null;
  if (!kept.more) return chatContinuedNode(kept, name);
  const loading = Boolean(shown.older?.loading);
  const left = Number(kept.message_count) - (kept.messages?.length ?? 0);
  return el("div", { class: "chat-older" },
    el("button", {
      type: "button", class: "btn small", id: `${name}-older`, ...drawnBusy(loading),
      onclick: () => chatLoadOlder(shown),
    }, loading ? "Loading earlier messages…" : `Show earlier messages${left > 0 ? ` (${left.toLocaleString()} more)` : ""}`),
    el("p", { class: "form-error", role: "alert", text: shown.older?.error ?? "" }));
}

/** The link from a conversation continued past its soft limit to the one it continues. */
function chatContinuedNode(kept, name) {
  const from = kept.continued_from;
  if (!from) return null;
  const title = chatFindConversation(from)?.title;
  return el("p", { class: "chat-continued muted small" }, "Continued from ",
    el("button", {
      type: "button", class: "btn link", id: `${name}-continued`, title: "Open the conversation this one continues",
      onclick: () => chatOpenContinued(from, kept),
    }, title ? `“${title}”` : "the conversation before it"),
    ", which reached its size limit.");
}

/** Opens conversation `id`, which `kept` continues: in Ask an agent, or its members' private
 * chat. */
function chatOpenContinued(id, kept) {
  if (kept.with?.kind === "private") chooseChat(chatKey(kept.with.members), id);
  else chatOpenAsk(id);
}

// ---------- Settings › Data and retention: the context limit ----------
/** The context limit saved, in tokens: the owner's, else the default. */
function chatContextSaved() {
  return chatList.settings?.context_tokens ?? chatList.limits?.context_tokens_default ?? 32000;
}

/** The least and the most tokens the limit may be, as the agent says. */
function chatContextRange() {
  return [chatList.limits?.context_tokens_min ?? 1000, chatList.limits?.context_tokens ?? 1000000];
}

/** The limit typed: a whole number of tokens in range, else NaN; the one saved while nothing
 * is typed. */
function chatContextTyped() {
  const typed = chatList.context.typed;
  if (typed === null) return chatContextSaved();
  const [least, most] = chatContextRange();
  const tokens = /^\d+$/.test(typed.trim()) ? Number(typed.trim()) : NaN;
  return tokens >= least && tokens <= most ? tokens : NaN;
}

/** The form: the limit (the one saved, until the owner types another), and Save while it would
 * change it. */
function renderChatContextLimit() {
  if (deferUntilSettings(renderChatContextLimit)) return;
  const c = chatList.context;
  const loaded = Boolean(chatList.settings);
  const field = $("#chat-context-tokens");
  const shown = c.typed ?? (loaded ? String(chatContextSaved()) : "");
  if (field.value !== shown) field.value = shown;
  field.disabled = !loaded || c.saving;
  const [least, most] = chatContextRange();
  field.min = String(least);
  field.max = String(most);
  const save = $("#chat-context-save");
  save.disabled = !loaded || c.saving || c.typed === null || chatContextTyped() === chatContextSaved();
  chatSetText(save, c.saving ? "Saving…" : "Save limit");
  $("#chat-context-cancel").disabled = c.saving || c.typed === null;
  chatSetText($("#chat-context-error"), c.error);
}

function chatContextInput() {
  chatList.context.typed = $("#chat-context-tokens").value;
  chatList.context.error = "";
  $("#chat-context-tokens").removeAttribute("aria-invalid");
  renderChatContextLimit();
}

/** Cancel: the form shows the limit saved. */
function cancelChatContextLimit() {
  Object.assign(chatList.context, { typed: null, error: "" });
  $("#chat-context-tokens").removeAttribute("aria-invalid");
  renderChatContextLimit();
}

/** Saves the limit typed; one out of range is refused under the field, which keeps it. */
async function saveChatContextLimit(submit) {
  submit?.preventDefault();
  const c = chatList.context;
  if (c.saving || !chatList.settings || c.typed === null) return;
  const field = $("#chat-context-tokens");
  const tokens = chatContextTyped();
  if (Number.isNaN(tokens)) {
    const [least, most] = chatContextRange();
    c.error = `Enter a whole number of tokens from ${least.toLocaleString()} to ${most.toLocaleString()}.`;
    renderChatContextLimit();
    field.setAttribute("aria-invalid", "true");
    field.focus();
    return;
  }
  if (tokens === chatContextSaved()) {
    cancelChatContextLimit();
    return;
  }
  c.saving = true;
  c.error = "";
  renderChatContextLimit();
  try {
    const changes = { context_tokens: tokens };
    const revision = chatList.settingsRevision;
    const answer = await api("/api/chat/settings", { method: "POST", body: JSON.stringify(changes) });
    await chatSettingsSaved(revision, changes, answer);
    Object.assign(c, { typed: null, saving: false });
    // Saving runs the retention too.
    const deleted = answer.deleted ?? [];
    if (deleted.length) chatRetentionDeleted(deleted);
    toast(`Context limit saved: ${chatTokens(tokens)}`);
    renderChatContextLimit();
    renderChatRetention();
    renderChatList();
    if (deleted.length) loadChats();
  } catch (err) {
    c.saving = false;
    c.error = err.message;
    renderChatContextLimit();
    field.focus();
  }
}
