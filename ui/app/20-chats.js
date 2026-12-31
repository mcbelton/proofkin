// ---------- chat conversations ----------
const chat = {
  active: "all", selected: new Set(), history: new Map(), drafts: new Map(), unread: new Set(),
  ask: null, quotes: [], quoteDraft: "", lookup: null, lookupTexts: new Map(),
  // The quotes each text of the draft had, by that text, so undo and redo bring them back with it;
  // and the drafts with quotes left in other Ask conversations, by the conversation's id.
  quoteStates: new Map(), quotedDrafts: new Map(),
  m365: { account: null, agents: [] },
  // Ask an agent's conversation (#1744): kept conversation `id`, as the agent answers with it
  // (`conversation`, with the pages of its messages read so far), or a new one (both null); its
  // turns as drawn; the question last sent and not yet kept (`unsent`: its text, its responder and
  // its id, which a retry sends again); and the older page being read (`older`).
  thread: { id: null, conversation: null, turns: [] },
  // The kept private conversation the private feed shows ({ id, conversation }): one opened
  // from the list, else the latest at hand with the chosen members; null when there is none.
  privateShown: null,
  // The public or private message last sent and not yet acknowledged (#2670): its text, whom it
  // went to and its send_id, which a retry sends again so that it goes once; null when none.
  unsentMessage: null,
  // The answers whose Context chip is open, by their ids (#2064).
  receiptsOpen: new Set(),
  // What the open Ask conversation remembers (#2067, ui/app/23-chat-memory.js): whether its panel
  // shows (this browser's choice), the conversation it is for, what it read of it and whether to
  // read it again, what runs and failed for each item and answer, the form open on an item, the
  // item forgotten last, whether the forgotten items show, and the message an item's link showed.
  memory: {
    open: false, for: null, panel: null, loading: null, stale: false, error: "", busy: new Map(), errors: new Map(),
    marking: new Map(), markErrors: new Map(), editing: null, keeping: null, undo: null, undoKey: "", shelf: false,
    cited: null, feedKey: "",
  },
};
const PRIVATE_CHAT = "/api/private-chat";
function chatKey(members) {
  return members.slice().sort().join(",");
}

function chatName(id) {
  const peer = state.trusted.find((item) => item.id === id);
  const name = peer ? peerShown(peer.name) : `Peer ${id.slice(0, 8)}`;
  return id === state.me?.boss ? `${name} (boss)` : name;
}

/** What a chat message links, as renderMarkdown takes them: the @names this page knows (the
 * allowlist's names first, then the names connected peers give themselves, then this
 * agent's), each as a chip in the hue its avatar starts with, and #N as an issue of the
 * linked tracker, on its host. Shown only: who gets a message is its conversation's, whoever it
 * mentions. */
function chatRefs() {
  const mentions = new Map();
  const add = (name, id) => {
    if (name && id && !mentions.has(name)) mentions.set(name, avatars.design(id).from[0]);
  };
  for (const t of state.trusted ?? []) add(t.name, t.id);
  for (const p of state.peers ?? []) add(p.name, p.id);
  add(state.me?.name, state.me?.id);
  // A peer you show by another name is mentioned by it (#1890).
  const shown = new Map(Object.entries(state.peerNames ?? {}).filter(([real]) => mentions.has(real)));
  const linked = tracker?.linked ? tracker.tracker : null;
  return { mentions, shown, issues: linked?.repo ?? null, host: linked?.host ?? null };
}
function chatRefsKey(refs) {
  return JSON.stringify([refs.issues, refs.host, [...refs.mentions], [...(refs.shown ?? [])]]);
}
let chatRefsDrawn = null;

/** Draws the messages again when what they link changed (a peer's name came or went, the
 * tracker was linked or changed) or a peer is shown by another name (#1890), where the
 * conversation was scrolled to. */
function redrawChats() {
  const key = `${chatRefsKey(chatRefs())}${JSON.stringify(state.peerNames ?? {})}`;
  if (key === chatRefsDrawn) return;
  chatRefsDrawn = key;
  const feed = $("#feed");
  const [top, atBottom] = [feed.scrollTop, feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80];
  renderFeed();
  if (!atBottom) feed.scrollTop = top;
  renderPrivateFeed();
}

function privateChatAudience() {
  return chatAudience.privateMessage(chat.active, chat.selected, state.me?.id, state.peers, state.trusted);
}

function renderChatPicker() {
  const select = $("#chat-conversation");
  const conversations = new Set(Array.from(chat.history.values()).reverse().map((item) => chatKey(item.members)));
  if (chat.active !== "all" && chat.active !== "new" && chat.active !== "ask") conversations.add(chat.active);
  for (const key of chat.unread) if (!conversations.has(key)) chat.unread.delete(key);
  if (state.mode === "chat") chat.unread.delete(chat.active);
  $("#chat-unread").hidden = !chat.unread.size;
  select.replaceChildren(el("option", { value: "all", text: "All Peers" }),
    el("option", { value: "new", text: "New private chat" }),
    el("option", { value: "ask", text: "Ask an agent" }));
  for (const key of conversations) {
    const names = chatAudience.recipients(key, chat.selected, state.me?.id).map(chatName).join(", ");
    select.append(el("option", { value: key, text: `Private: ${names}${chat.unread.has(key) ? " (new)" : ""}` }));
  }
  select.value = chat.active;
  select.title = select.selectedOptions?.[0]?.textContent ?? "";
}

function renderChatRecipients() {
  const field = $("#chat-recipients");
  field.hidden = chat.active !== "new";
  field.disabled = composerBusy || authLost;
  if (field.hidden) return;
  const peers = chatAudience.selectAll(state.peers, state.trusted);
  const candidates = new Set([...peers, ...chat.selected]);
  const list = $("#chat-recipient-options");
  const focused = list.contains(document.activeElement) ? document.activeElement.value : null;
  list.replaceChildren();
  if (!candidates.size) {
    list.append(el("p", { class: "muted small", text: "No connected peers support private chat." }));
  }
  for (const id of candidates) {
    const input = el("input", { type: "checkbox", value: id, checked: chat.selected.has(id), onchange: () => {
      if (input.checked) chat.selected.add(id);
      else chat.selected.delete(id);
      updateChatAudience();
    } });
    list.append(el("label", { class: "mcp-chip" }, input, `${chatName(id)}${peers.has(id) ? "" : " (unavailable)"}`));
    if (focused === id) input.focus();
  }
  $("#chat-select-all").disabled = !peers.size;
}

function chatAskTargets() {
  const targets = new Map();
  const add = (agent, target, providers, name) => {
    for (const provider of providers) {
      targets.set(`${target}:${provider}`, { agent, target, provider, name });
    }
  };
  if (state.me) add(state.me, "local", state.me.providers, "This agent");
  for (const peer of state.peers) {
    if (peer.chat_context && peer.shares?.some((share) => share.name === "data")) add(peer, peer.id, peer.capabilities, chatName(peer.id));
  }
  if (chat.m365.account) {
    targets.set("workiq", { target: "workiq", name: "Microsoft 365 Copilot (Work IQ)", workiq: true });
    for (const { id, name } of chat.m365.agents) {
      const target = `workiq:${id}`;
      targets.set(target, { target, name: `${name} (Work IQ)`, workiq: true });
    }
  }
  return targets;
}

function isWorkiqResponder(key) {
  return key === "workiq" || key.startsWith("workiq:");
}

function syncChatWorkiq() {
  const account = workiq.signed_in ? JSON.stringify([workiq.holder, workiq.line, workiq.cli]) : null;
  // The open conversation stays: it is kept, and the agent says when its Microsoft 365 turns
  // came for another account.
  if (chat.m365.account !== account) chat.m365 = { account, agents: [] };
  if (!authLost && state.mode === "chat" && chat.active === "ask") {
    renderChatAsk();
    if (chat.thread.conversation?.actions?.length) {
      for (const input of $("#ask-feed").querySelectorAll(".chat-action-attendees")) chatActionSuggestAttendees(input);
    }
    loadChatWorkiqAgents();
  }
}

async function loadChatWorkiqAgents() {
  const list = chat.m365;
  if (!list.account || list.requested) return;
  list.requested = true;
  try {
    list.agents = (await api("/api/workiq/agents")).agents;
  } catch (error) {
    list.error = error.message;
  }
  if (!authLost && chat.m365 === list && state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

/** Shows `thread` in Ask an agent. A quote belongs to its conversation, so a draft with one waits
 * there; any other draft stays in the box. */
function switchAskThread(thread) {
  const input = $("#chat-input");
  const open = chat.active === "ask";
  let draft = open ? input.value : chat.drafts.get("ask") ?? "";
  if (open) chatQuestionQuotes(input);
  const left = draft;
  if (chat.quotes?.length) {
    chat.quotedDrafts.set(chat.thread.id, { draft, quotes: chat.quotes, states: chat.quoteStates });
    draft = "";
    $("#chat-error").textContent = "";
  }
  chat.quotes = [];
  chat.quoteStates = new Map();
  chat.thread = thread;
  const kept = chat.quotedDrafts?.get(thread.id);
  if (kept) {
    chat.quotedDrafts.delete(thread.id);
    // What was typed meanwhile goes after it, so the quotes keep their places.
    draft = draft.trim() ? `${kept.draft}${kept.draft.endsWith("\n\n") ? "" : "\n\n"}${draft}` : kept.draft;
    chat.quotes = kept.quotes;
    chat.quoteStates = kept.states;
  }
  chat.quoteDraft = chat.quotes.length ? draft : "";
  if (draft === left) return;
  if (open) {
    input.value = draft;
    sizeChatQuestion(input);
  } else if (draft) chat.drafts.set("ask", draft);
  else chat.drafts.delete("ask");
}

/** Clears the box once its question `text`, asked in `thread`, was taken. With a quote, it waits
 * in its conversation when another was opened meanwhile. */
function clearSentQuestion(input, thread, text) {
  const kept = chat.quotedDrafts.get(thread.id);
  if (chat.thread.id !== thread.id && kept?.draft.trim() === text) chat.quotedDrafts.delete(thread.id);
  else input.value = "";
}

/** Starts a new Ask an agent conversation: the one that was open stays kept, in the list. */
function resetAskConversation() {
  switchAskThread({ id: null, conversation: null, turns: [] });
  renderAskConversation();
}

/** New conversation: Ask an agent in a conversation of its own, its question box ready. */
function newAskConversation() {
  resetAskConversation();
  $("#chat-error").textContent = "";
  if (chat.active === "ask") updateChatAudience();
  else chooseChat("ask");
  renderChatList();
  $("#chat-input").focus();
}

/** Who answers as responder `target` (as POST /api/chat/ask names it): this agent, a peer by
 * the name the allowlist gives it (else `fallback`, its name when it was asked), or Microsoft
 * 365 Copilot or a Work IQ agent. */
function chatResponderName(target, fallback = null) {
  if (target === "local") return "This agent";
  if (!target) return fallback ?? "A responder";
  if (isWorkiqResponder(target)) return chatAskTargets().get(target)?.name ?? workiqWho(target);
  return fallback && !state.trusted?.some((t) => t.id === target) ? fallback : chatName(target);
}

/** Whether an ask's task is still answered, or waits its turn on its responder. */
function askRunning(task) {
  return task.status === "running" || task.status === "waiting";
}

/** Who answers a turn of kept conversation `conversation`: the responder of its `answer`, else
 * the one its `live` task went to, else the conversation's latest. */
function askTurnName(conversation, answer, live) {
  const latest = conversation.with ?? {};
  if (answer?.by) return chatResponderName(answer.by, answer.by === latest.target ? latest.name : null);
  if (live?.workiq) return chatResponderName(live.target);
  if (live?.target) return live.target === "this agent" ? "This agent" : live.target;
  return chatResponderName(latest.target, latest.name);
}

/** The turns of kept Ask conversation `conversation` (as the agent answers with it): each of
 * the owner's questions, with how it ended as kept (its answer, or why none came), else as its
 * task shows it while the page has it; one the agent still answers runs. */
function askTurnsOf(conversation) {
  const messages = conversation?.messages ?? [];
  const turns = [];
  messages.forEach((question, at) => {
    if (question.role !== "owner" || question.task == null) return;
    let answer = null;
    for (const m of messages.slice(at + 1)) {
      if (m.task !== question.task) continue;
      // The task's number asked again (as after the agent stopped): this question had no answer.
      if (m.role === "owner") break;
      if (m.role === "answer") {
        answer = m;
        break;
      }
    }
    const live = (state.tasks ?? []).find((t) => t.id === question.task) ?? null;
    const asked = {
      id: question.task, prompt: question.text, started_ms: question.at_ms, images: question.images ?? [],
      attachments: question.attachments ?? [],
    };
    let task;
    if (answer) {
      const workiq = isWorkiqResponder(answer.by ?? "");
      task = {
        ...asked, status: answer.ended ?? "done", output: answer.text, finished_ms: answer.at_ms,
        model: answer.model ?? null, workiq,
        workiq_ask: workiq || answer.sources?.length || answer.withheld
          ? { sources: answer.sources ?? [], withheld: answer.withheld ?? 0 } : null,
      };
    } else if (live) {
      task = {
        ...live, prompt: question.text, images: asked.images.length ? asked.images : live.images ?? [],
        attachments: asked.attachments.length ? asked.attachments : live.attachments ?? [],
      };
    } else {
      task = { ...asked, status: conversation.answering ? "running" : "unanswered", output: null };
    }
    const target = answer?.by ?? (live?.workiq ? live.target : null) ?? conversation.with?.target ?? null;
    turns.push({
      task, target, name: askTurnName(conversation, answer, live), kept: true, m365: Boolean(answer?.m365),
      question: question.id ?? null, protectedQuestion: Boolean(question.m365 || question.labels?.length),
      answer: answer?.id ?? null, labels: answer?.labels ?? [], receipt: answer?.receipt ?? null,
    });
  });
  return turns;
}

/** `thread` is kept conversation `conversation` now, as the agent answers with it: its turns as
 * kept (each keeping a Stop being sent), then the questions asked here it doesn't have yet (by
 * their tasks, or their ids while their task isn't known). */
function askThreadFrom(thread, conversation) {
  thread.id = conversation.id;
  thread.conversation = conversation;
  const drawn = new Map(thread.turns.filter((t) => t.task.id != null).map((t) => [t.task.id, t]));
  const kept = askTurnsOf(conversation).map((turn) => {
    const was = drawn.get(turn.task.id);
    return was ? Object.assign(was, {
      task: turn.task, name: turn.name, target: turn.target, kept: true, m365: turn.m365, question: turn.question,
      protectedQuestion: turn.protectedQuestion, answer: turn.answer, labels: turn.labels, receipt: turn.receipt,
    }) : turn;
  });
  const ids = new Set(kept.map((t) => t.task.id));
  const questions = new Set(kept.map((t) => t.question).filter(Boolean));
  thread.turns = [...kept, ...thread.turns.filter((t) => !t.kept && !ids.has(t.task.id) && !questions.has(t.question))];
}

/** Reads the open Ask conversation again, as the agent keeps it now (its latest page, after the
 * older ones read already): after a reload or a restart too, and its next question goes on from
 * there. */
async function chatReloadThread() {
  const thread = chat.thread;
  if (!thread.id) return;
  const load = (thread.load ?? 0) + 1;
  thread.load = load;
  try {
    const conversation = await chatFetchConversation(thread.id, () => thread.conversation);
    if (authLost || thread !== chat.thread || thread.load !== load) return;
    askThreadFrom(thread, conversation);
    renderAskConversation();
    if (state.mode === "chat" && chat.active === "ask") renderChatAsk();
    renderChatList();
  } catch (err) {
    if (authLost || thread !== chat.thread || thread.load !== load) return;
    // Deleted meanwhile (in another tab, or by the retention): a new conversation shows.
    if (err.status === 404) {
      resetAskConversation();
      if (state.mode === "chat" && chat.active === "ask") updateChatAudience();
      renderChatList();
    } else if (state.mode === "chat" && chat.active === "ask") {
      $("#chat-error").textContent = err.message;
    }
  }
}

/** Opens kept Ask conversation `id` in Ask an agent, asking the responder that answered it last
 * when it can answer now. */
async function chatOpenAsk(id) {
  if (chat.thread.id !== id) {
    switchAskThread({ id, conversation: null, turns: [] });
    renderAskConversation();
  }
  if (chat.active === "ask") updateChatAudience();
  else chooseChat("ask");
  renderChatList();
  await chatReloadThread();
  if (chat.thread.id === id) chatPickResponder(chat.thread.conversation);
}

/** Ask an agent's responder for kept conversation `conversation`: the one its latest question
 * went to, when it can answer now; else none, for the owner to choose (the line under the box
 * says why). */
function chatPickResponder(conversation) {
  const target = conversation?.with?.kind === "ask" ? conversation.with.target : null;
  if (!target || state.mode !== "chat" || chat.active !== "ask") return;
  const select = $("#chat-responder");
  const targets = chatAskTargets();
  const key = targets.has(target) ? target
    : targets.get(select.value)?.target === target ? select.value
      : [...targets].find(([, t]) => t.target === target && !t.workiq)?.[0] ?? "";
  if (select.value !== key) {
    select.value = key;
    showChatContext();
  }
  renderChatAsk();
}

function chatTurnHoldsM365(turn) {
  const by = turn.target ?? "";
  return turn.m365 || turn.labels?.length > 0 || turn.task.workiq || isWorkiqResponder(by)
    || state.peers?.some((p) => p.id === by && p.chat_workiq);
}

/** What a follow-up to peer `target` carries of the Ask conversation `thread` (#2061), as the
 * agent decides it: whether the peer answered turns there (`own`), which go with it unless the
 * owner turned that off for it on the allowlist (`carry`), and whether other responders answered
 * turns there (`others`), which stay here, Microsoft 365 content among them (`m365`). */
function chatFollowUp(thread, target) {
  const carry = state.trusted?.find((t) => t.id === target)?.follow_ups !== false;
  const follow = { carry, own: false, others: false, m365: false };
  for (const turn of thread.turns) {
    if (turn.task.status !== "done") continue;
    if (turn.target === target) {
      follow.own = true;
      continue;
    }
    follow.others = true;
    if (chatTurnHoldsM365(turn)) follow.m365 = true;
  }
  return follow;
}

function askAnswerNode(task) {
  const { sources = [], withheld = 0 } = task.workiq_ask ?? {};
  // A peer's or Work IQ's answer is text from outside (#2624).
  return el("div", { class: "result", tabindex: "0" },
    task.output ? renderMarkdown(task.output, { untrusted: true })
      : el("p", { text: task.workiq ? "Work IQ returned no answer to show." : "No answer came to show." }),
    sources.length ? el("div", { class: "workiq-citations" }, el("p", { text: "Sources" }),
      el("ul", {}, sources.map(({ title, link }) => {
        // Work IQ controls these links, not the page. Only open web URLs, with no referrer.
        const source = /^https?:[/][/]/i.test(link ?? "")
          ? externalLink(link, title, title, { rel: "noopener noreferrer" }) : title;
        return el("li", {}, source);
      }))) : null,
    withheld ? el("p", { class: "muted small", text: `Results withheld by Work IQ: ${withheld}.` }) : null);
}

/** Draws the Ask conversation's turns where it was read: at its end, or where it was scrolled
 * to (`keepPlace`: as far from its end as it was, as older messages come above), the control
 * that had the focus focused again (a field with its caret where it was). Show earlier messages
 * heads it while older messages are left; at its start, the conversation it continues. */
function renderAskConversation(keepPlace = false) {
  const log = $("#ask-feed");
  const active = document.activeElement;
  const focused = active && log.contains(active) ? active.id : "";
  const caret = focused ? chatCaret(active) : null;
  const atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
  const top = log.scrollTop;
  const fromEnd = log.scrollHeight - log.scrollTop;
  const head = chatHistoryHead(chat.thread, "ask");
  log.replaceChildren(...[head, ...chat.thread.turns.map((turn) => askTurnNode(turn))].filter(Boolean));
  if (!chat.thread.turns.length) {
    log.append(el("p", { class: "feed-empty", text: chat.thread.id ? "No questions in this conversation yet."
      : "Ask a question to start a new conversation. It is kept with its answers, in the list of conversations." }));
  }
  log.scrollTop = keepPlace ? log.scrollHeight - fromEnd : atEnd || !top ? log.scrollHeight : top;
  const again = focused ? document.getElementById(focused) : null;
  again?.focus();
  if (again && caret) again.setSelectionRange?.(...caret);
  // What it remembers, for the conversation shown now (ui/app/23-chat-memory.js).
  renderChatMemory();
}

/** The Ask conversation's question still waiting for Microsoft 365, if any. */
function pendingWorkiqTurn() {
  return chat.thread.turns.find((turn) => isWorkiqResponder(turn.target ?? "") && askRunning(turn.task)) ?? null;
}

/** One turn: the question, then while its responder answers what it is doing and Stop, then
 * the answer with the next steps in Microsoft 365 it points to (ui/app/22-chat-actions.js), or
 * why there is none (with Try again for Microsoft 365). `announce` reads out an ending that just
 * happened. Items of what the conversation remembers and answers' receipts link to it by its
 * question's and answer's ids (the one a link showed is framed and takes the focus), and its answer
 * offers Mark as correction while What it remembers shows (ui/app/23-chat-memory.js). */
function askTurnNode(turn, announce = false) {
  const { task, name } = turn;
  const cited = chatMemoryCites(turn);
  const node = el("article", {
    class: "ask-turn", id: task.id == null ? null : `ask-turn-${task.id}`, tabindex: cited ? "-1" : null,
    "data-question": turn.question, "data-answer": turn.answer, "data-cited": cited ? "true" : null,
  },
    el("p", { class: "meta", text: `You · ${stamp(task.started_ms)}` }),
    el("p", { class: "ask-question", text: task.prompt }),
    task.images?.length
      ? imageShownList(task.images, "Images sent with this question", task.id == null ? null : `ask-image-${task.id}`) : null,
    task.attachments?.length ? attachmentShownList(task.attachments, "Attached to this question") : null,
    el("p", { class: "meta" }, ...wholeWords(name)));
  turn.view = { node };
  if (askRunning(task)) {
    const who = name.replace(/ \(Work IQ\)$/, "");
    const said = el("span", { class: "ask-said" });
    const sep = el("span", { class: "ask-sep", "aria-hidden": "true" });
    const step = el("p", { class: "ask-step muted small", role: "status" });
    // The line's counts change as often as every 250 ms: a screen reader hears only when the
    // calls end, fail or are stopped (askToolAnnouncement), not each count.
    const heard = el("p", { class: "ask-heard visually-hidden", role: "status" });
    const partial = el("div", { class: "result ask-partial", tabindex: "0" });
    const stop = el("button", {
      type: "button", class: "btn small", id: task.id == null ? null : `ask-stop-${task.id}`,
      onclick: () => stopAsk(turn),
    }, icon(ICONS.stop), el("span", { text: "Stop" }));
    node.append(
      // The elapsed time stays out of the live region, so it isn't read out every second.
      el("p", { class: "ask-status" }, said, " ", sep,
        el("span", {
          class: "ask-elapsed", "data-start": task.started_ms,
          text: duration(Date.now() - task.started_ms),
        })),
      heard, step, partial, el("div", { class: "task-actions" }, stop));
    Object.assign(turn.view, { who, said, sep, step, heard, partial, stop, shown: null, status: null });
    showAskProgress(turn);
  } else if (task.status === "done") {
    const answer = askAnswerNode(task);
    node.append(answer);
    // What went with its question (#2064).
    const context = chatReceiptNode(turn);
    if (context) node.append(context);
    // Brings the answer along to whoever is asked next (#2061), and marks it as a correction in
    // what the conversation remembers while that shows (#2067).
    const correction = chatMemoryCorrectionButton(turn);
    if (task.output || correction) {
      node.append(el("div", { class: "task-actions" }, task.output ? el("button", {
        "data-icon": "chat",
        // A live task can finish before the conversation supplies the answer's id and labels.
        type: "button", class: "btn small", disabled: !turn.answer,
        title: turn.answer ? "Quote the selected text or the whole answer in the question box" : "Waiting for the saved answer",
        id: task.id == null ? null : `ask-quote-${task.id}`,
        // Don't let the button take the selection before click reads it.
        onmousedown: (event) => { if (event.button === 0) event.preventDefault(); },
        onclick: () => quoteInQuestion(turn, answer.querySelector(".md")),
      }, "Quote in question") : null, correction));
    }
    const marking = chatMemoryMarkError(turn);
    if (marking) node.append(marking);
    const steps = chatActionsNode(turn);
    if (steps) node.append(steps);
  } else if (task.status === "unanswered") {
    node.append(el("p", { class: "muted", text: "No answer was kept for this question." }));
  } else {
    const workiq = isWorkiqResponder(turn.target ?? "");
    const why = task.status === "cancelled"
      ? task.output || (workiq ? "Stopped before Microsoft 365 answered." : "Stopped before it was answered.")
      : task.output || (workiq ? "Microsoft 365 couldn't answer this question." : "This question couldn't be answered.");
    // An archived conversation is read only: restored, it goes on.
    const retry = workiq && !chat.thread.conversation?.archived_ms;
    node.append(el("p", { class: task.status === "cancelled" ? "muted" : "warn-text", role: announce ? "alert" : null, text: why }));
    const context = chatReceiptNode(turn);
    if (context) node.append(context);
    if (retry && protectedChatQuestion(turn)) {
      node.append(el("p", { class: "muted small", text: "To ask again, quote the answer again in Chat." }));
    } else if (retry) {
      node.append(el("div", { class: "task-actions" }, el("button", {
        "data-icon": "refresh",
        type: "button", class: "btn small", title: "Ask this question again",
        id: task.id == null ? null : `ask-retry-${task.id}`,
        onclick: () => retryWorkiqAsk(turn),
      }, "Try again")));
    }
  }
  return node;
}

/** Only a selection wholly inside this answer counts, not its sources or another turn. */
function selectedAnswerText(answer, selection) {
  if (!selection || selection.isCollapsed || !answer?.contains(selection.anchorNode)
      || !answer.contains(selection.focusNode)) return "";
  const text = selection.toString();
  let from = 0;
  let quoted = "";
  // A rendered link includes the destination host, but not the address needed to follow it.
  for (const link of answer.querySelectorAll("a.md-link")) {
    if (!selection.containsNode(link, true)) continue;
    const host = link.querySelector(".md-host").textContent;
    const label = link.textContent.slice(0, -host.length);
    let at = text.indexOf(link.textContent, from);
    // The selection may end at the label, before the host the page added.
    if (at < 0 && text.endsWith(label)) at = text.length - label.length;
    if (at < from) continue;
    quoted += `${text.slice(from, at)}[${label}](${link.getAttribute("href")})`;
    from = at + label.length;
    if (text.startsWith(host, from)) from += host.length;
  }
  return (quoted + text.slice(from)).trim();
}

/** Keep the addresses out of the prose but inside the same quoted block (#3685). */
function questionQuote(text) {
  const links = [];
  // Don't give a reference already in the answer a new destination.
  const taken = new Set(Array.from(text.matchAll(/\]\[(\d+)\]/g), (match) => match[1]));
  let number = 1;
  const body = text.trim().replace(/`[^`]*`|(?<!!)\[([^\]\n]+)\]\((https?:\/\/[^\s()<>"]+)\)/g,
    (match, label, url) => {
      if (!url) return match;
      while (taken.has(String(number))) number++;
      links.push(`[${number}]: ${url}`);
      return `[${label}][${number++}]`;
    });
  const lines = body.split(/\r?\n/);
  if (links.length) lines.push("", ...links);
  return lines.map((line) => line.trim() ? `> ${line}` : ">").join("\n");
}

/** Fallback for browsers without field-sizing. Start with the explicit lines, then count
 * soft wraps. The card, not a fixed row count, limits the space it can take. `least`: the
 * rows the box has at least, as its stylesheet's min-height, which the wraps are counted from. */
function sizeChatQuestion(input, least = 1) {
  if (globalThis.CSS?.supports?.("field-sizing", "content")) return;
  input.rows = Math.max(least, input.value.split("\n").length);
  if (input.clientHeight && input.scrollHeight > input.clientHeight) {
    const line = parseFloat(getComputedStyle(input).lineHeight);
    input.rows += Math.ceil((input.scrollHeight - input.clientHeight) / line);
  }
}

function chatQuoteAt(text, block) {
  return `\n\n${text}\n\n`.indexOf(`\n\n${block}\n\n`);
}

/** Remembers the quotes of the draft as it is now, for undo and redo. */
function rememberChatQuotes() {
  const { quoteStates: states, quoteDraft: draft } = chat;
  states.delete(draft);
  states.set(draft, chat.quotes.map((quote) => ({ ...quote })));
  if (states.size > 200) states.delete(states.keys().next().value);
}

/** Undo or redo brought back a text of the draft: its quotes come back with it. */
function restoreChatQuotes(input) {
  const quotes = chat.quoteStates.get(input.value);
  if (!quotes) return false;
  chat.quotes = quotes.map((quote) => ({ ...quote }));
  chat.quoteDraft = input.value;
  return true;
}

/** Track the inserted ranges, not just exact text: fixing a space or trimming a passage
 * doesn't make the rest public. Replacing a whole range forgets it, even on a later paste. */
function chatQuestionQuotes(input) {
  if (!chat.quotes?.length) return [];
  const before = chat.quoteDraft;
  const after = input.value;
  if (before === after) return chat.quotes;
  let from = 0;
  const shift = after.length - before.length;
  // At a deletion, the following quote may start with the same words as the removed one.
  const caret = input.selectionStart;
  const limit = caret >= shift && after.slice(caret) === before.slice(caret - shift) ? caret : after.length;
  while (from < limit && before[from] === after[from]) from++;
  let end = before.length;
  while (end > from && end + shift > from && before[end - 1] === after[end + shift - 1]) end--;
  // Only what replaced a passage can still hold it, never the same words elsewhere.
  const typed = after.slice(from, end + shift);
  chat.quotes = chat.quotes.filter((quote) => {
    const stop = quote.start + quote.block.length;
    if (end <= quote.start) quote.start += shift;
    else if (from < stop) {
      const head = from < quote.start;
      const tail = end > stop;
      // Bold or italic around a selection keeps its words: find them inside the marks.
      const raw = before.slice(Math.max(from, quote.start), Math.min(end, stop));
      const replaced = typed.includes(raw) ? raw : raw.replace(/^\*+|\*+$/g, "");
      const words = replaced.match(/[\p{L}\p{N}]+/gu) ?? [];
      if (from <= quote.start && end >= stop) {
        const at = words.length ? typed.indexOf(replaced) : -1;
        if (at < 0) return false;
        quote.start = from + at;
        quote.block = replaced;
        return true;
      }
      let until = tail ? from : stop + shift;
      if (head) quote.start = end + shift;
      if ((head || tail) && words.length) {
        const at = head ? typed.lastIndexOf(replaced) : typed.indexOf(replaced);
        if (at >= 0) {
          if (head) quote.start = from + at;
          else until = from + at + replaced.length;
        } else if (words.some((word) => word.length > 2 && typed.includes(word))) {
          // Some of it is left, but where it ends isn't known: count all of it as quoted.
          if (head) quote.start = from;
          else until = end + shift;
          quote.uncertain = true;
        }
      }
      quote.block = after.slice(quote.start, until);
      if (!quote.block.replace(/^>\s?/gm, "").trim()) return false;
    }
    return true;
  });
  chat.quoteDraft = chat.quotes.length ? after : "";
  if (chat.quotes.length) rememberChatQuotes();
  return chat.quotes;
}

/** Append one whole quote after the draft, or return to the one already there. */
function quoteInQuestion(turn, answer) {
  const input = $("#chat-input");
  if (composerBusy || input.readOnly || !turn.answer) return;
  const selection = document.getSelection?.();
  const selected = selectedAnswerText(answer, selection);
  // Focusing the box clears the page selection. A second press at that caret still means it.
  const quotes = chatQuestionQuotes(input);
  const last = turn.selectedQuote;
  const repeat = last && document.activeElement === input && (!selection || selection.isCollapsed)
    && input.selectionStart === input.selectionEnd
    && input.value.slice(0, input.selectionStart).endsWith(`${last}\n\n`);
  const quote = selected ? questionQuote(selected) : repeat ? last : questionQuote(turn.task.output);
  const same = quotes.filter((q) => q.block === quote);
  const existing = same.find((q) => q.message === turn.answer);
  const at = existing?.start ?? same[0]?.start ?? chatQuoteAt(input.value, quote);
  // One passage has one source: the same words from another answer would add a second, unseen.
  if (!existing && at >= 0 && quotes.some((q) => q.message !== turn.answer
      && at < q.start + q.block.length && q.start < at + quote.length)) {
    $("#chat-error").textContent = "Your question already quotes these words from another answer. Remove that quote to quote this one.";
    return;
  }
  turn.selectedQuote = selected || repeat ? quote : null;
  if (at < 0) {
    const typed = input.value.trimEnd();
    input.value = `${typed ? `${typed}\n\n` : ""}${quote}\n\n`;
  }
  if (!existing) {
    const start = at < 0 ? input.value.length - quote.length - 2 : at;
    chat.quotes.push({ start, block: quote, message: turn.answer, labels: turn.labels ?? [], m365: chatTurnHoldsM365(turn) });
    chat.quoteDraft = input.value;
    rememberChatQuotes();
    $("#chat-error").textContent = "";
  }
  const end = at < 0 ? input.value.length : at + quote.length;
  const caret = end + (input.value.startsWith("\n\n", end) ? 2 : input.value.startsWith("\n", end) ? 1 : 0);
  input.focus();
  sizeChatQuestion(input);
  input.setSelectionRange(caret, caret);
  if (caret === input.value.length) input.scrollTop = input.scrollHeight;
  if (state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

function chatQuoteNeedsConfirmation(chosen, quote) {
  if (!quote?.m365 || chosen.workiq || chosen.target === "local") return false;
  const peer = state.trusted.find((t) => t.id === chosen.target);
  return peer?.other_person || !(peer?.own_peer ?? peer?.own);
}

/** The agent refused the whole question. Only the owner can send the remaining text. */
function offerWithoutQuote(err, quotes, thread, responder) {
  const input = $("#chat-input");
  const error = $("#chat-error");
  const before = input.value;
  const current = () => !authLost && state.mode === "chat" && chat.active === "ask" && chat.thread === thread
    && $("#chat-responder").value === responder;
  if (!current()) return;
  // An edit left it unclear where a quote ends: only the owner can tell what of it to remove.
  if (quotes.some((quote) => quote.uncertain)) {
    error.textContent = `${err.message} Remove the quote from your question to send the rest.`;
    return;
  }
  let draft = before;
  for (const { start, block } of [...quotes].sort((a, b) => b.start - a.start)) {
    draft = draft.slice(0, start) + draft.slice(start + block.length).replace(/^\n{1,2}/, "");
  }
  draft = draft.trim();
  error.textContent = err.message;
  const send = el("button", {
    type: "button", class: "btn small", "data-icon": draft ? "send" : "trash",
    text: draft ? "Send without the quote" : "Remove the quote",
    onclick: () => {
      if (!current() || composerBusy || input.value !== before || !send.isConnected) return;
      input.value = draft;
      chat.quotes = [];
      chat.quoteDraft = "";
      error.textContent = "";
      input.focus();
      sizeChatQuestion(input);
      renderChatAsk();
      if (!input.value) return;
      // A checked lookup needs a new preview for the question without the quote.
      if (chat.lookup && !chat.lookup.result) {
        chat.lookup.onReady = () => { if (current() && input.value === draft) return submitComposer(); };
      } else return submitComposer();
    },
  });
  error.append(" ", send);
}

/** The status line's words for the tool summary a running answer's progress carries (#2757),
 * `progress.tools`: `{ category, sources, queued, running, complete, failed, state }`, its
 * category one of mail, calendar, teams, microsoft365 or tool (or a list of them), its sources
 * the mail, calendar and Teams a microsoft365 summary's calls read when they read several and
 * only those, its state running, retrying, cancelled or done. The words say what it checks,
 * then the counts it knows, e.g.
 * ["Checking mail and calendar", "2 running", "3 complete"]. Mail, calendar and Teams are named
 * only when every call is one of them; a call to Microsoft 365 of no known kind says Microsoft
 * 365, any other tool "a tool". Queued shows only where the summary gives it, and never a total.
 * Null with no summary, or one that says nothing yet: the line then says what the responder's
 * text says. */
function askToolStatus(tools) {
  if (!tools || typeof tools !== "object" || Array.isArray(tools)) return null;
  const count = (n) => (Number.isSafeInteger(n) && n > 0 ? n : 0);
  const [queued, running, complete, failed] = [tools.queued, tools.running, tools.complete, tools.failed].map(count);
  const calls = queued + running + complete + failed;
  const places = { mail: "mail", calendar: "calendar", teams: "Teams", microsoft365: "Microsoft 365" };
  // Several sources come as a microsoft365 category with its sources listed apart.
  const listed = Array.isArray(tools.sources) ? tools.sources : [];
  const sources = tools.category === "microsoft365" && listed.length > 1
    && listed.every((kind) => ["mail", "calendar", "teams"].includes(kind)) ? listed : null;
  const kinds = new Set((sources ?? [tools.category].flat()).filter((kind) => typeof kind === "string")
    .map((kind) => (Object.hasOwn(places, kind) ? kind : "tool")));
  if (!calls && !kinds.size) return null;
  const several = calls > 1;
  let doing;
  let did;
  if (!kinds.size || kinds.has("tool")) {
    doing = several ? "Running tools" : "Running a tool";
    did = several ? "Ran tools" : "Ran a tool";
  } else {
    const named = kinds.has("microsoft365") ? ["Microsoft 365"]
      : ["mail", "calendar", "teams"].filter((kind) => kinds.has(kind)).map((kind) => places[kind]);
    const what = named.length > 1 ? `${named.slice(0, -1).join(", ")} and ${named.at(-1)}` : named[0];
    doing = `Checking ${what}`;
    did = `Checked ${what}`;
  }
  const state = ["retrying", "cancelled", "done"].includes(tools.state) ? tools.state : "running";
  const live = state === "running" || state === "retrying";
  const words = [
    state === "done" ? did : state === "cancelled" ? `Stopped ${doing[0].toLowerCase()}${doing.slice(1)}` : doing,
  ];
  if (state === "retrying") words.push("retrying");
  if (live && queued) words.push(`${queued} queued`);
  if (live && running) words.push(`${running} running`);
  if (complete) words.push(`${complete} complete`);
  if (failed) words.push(`${failed} failed`);
  return words;
}

/** The status line's `words` as its parts: what it does, wrapping between words, then each
 * count after a "·", on one line of its own, so a narrow window wraps the line between them. */
function askStatusParts(words) {
  const [first, ...rest] = words;
  return [...wholeWords(first), ...rest.flatMap((part) => [" · ", el("span", { class: "ask-part", text: part })])];
}

/** What a screen reader hears of the status line `words` of tool summary `tools`: the whole
 * line once its calls are done or stopped, else only how many failed, so it changes on those
 * transitions and never with each count (docs/ux-guidelines.md, "Announce transitions, not
 * ticks"). Empty without a summary. */
function askToolAnnouncement(tools, words) {
  if (!words) return "";
  if (tools.state === "done" || tools.state === "cancelled") return words.join(", ");
  return words.find((part) => part.endsWith(" failed")) ?? "";
}

/** What a running turn's responder reported: one status line, from its tools' summary where its
 * progress carries one (else its step, under it), and the answer so far. Stop clears the
 * summary and the step: the line says it is stopping. */
function showAskProgress(turn) {
  const { task, view } = turn;
  const tools = turn.stopping ? null : askToolStatus(task.progress?.tools);
  const words = turn.stopping ? ["Stopping…"] : tools ?? [`Asking ${view.who}…`];
  const status = words.join(" · ");
  if (view.status !== status) {
    view.status = status;
    view.said.replaceChildren(...askStatusParts(words));
  }
  const heard = askToolAnnouncement(task.progress?.tools, tools);
  if (view.heard.textContent !== heard) view.heard.textContent = heard;
  const sep = tools ? "· " : "";
  if (view.sep.textContent !== sep) view.sep.textContent = sep;
  // A peer's step says its counts too: stopping, they are stale.
  const step = tools || turn.stopping ? "" : task.progress?.text ?? "";
  if (view.step.textContent !== step) view.step.textContent = step;
  view.step.hidden = !step;
  const partial = task.output ?? "";
  if (view.shown !== partial) {
    view.shown = partial;
    view.partial.replaceChildren(...(partial ? [renderMarkdown(partial, { untrusted: true })] : []));
  }
  view.partial.hidden = !partial;
  view.stop.disabled = task.id == null || Boolean(turn.stopping) || authLost;
  const label = turn.stopping ? "Stopping…" : "Stop";
  const span = view.stop.querySelector("span");
  if (span.textContent !== label) span.textContent = label;
  // Named with what it says first.
  view.stop.setAttribute("aria-label", turn.stopping ? "Stopping this question" : "Stop this question");
}

/** Shows a question at once, clears the box and asks Microsoft 365 in the open conversation (a
 * new one when none is open). The ask runs as a task; its updates come over the live stream
 * (syncAskTurn), and the agent keeps it with its answer. `again`: Try again, which asks once more
 * with a new id, never the one a failed send of the same words left (#2064). */
async function askWorkiq(chosen, text, input = null, again = false) {
  const thread = chat.thread;
  const question = again ? chatUlid() : chatQuestionId(thread, text, chosen.target);
  const turn = {
    task: { id: null, prompt: text, status: "running", started_ms: Date.now(), workiq: true },
    name: chosen.name, target: chosen.target, question,
  };
  thread.turns.push(turn);
  if (input) {
    input.value = "";
    sizeChatQuestion(input);
  }
  $("#chat-error").textContent = "";
  showChatContext();
  renderAskConversation();
  renderChatAsk();
  try {
    const reply = await api("/api/chat/ask", {
      method: "POST",
      body: JSON.stringify({
        target: chosen.target, prompt: text, question_id: question, ...(thread.id === null ? {} : { conversation: thread.id }),
      }),
    });
    if (thread.unsent?.id === question) thread.unsent = null;
    if (authLost) return;
    const { conversation, archived_conversation: archived, ...task } = reply;
    // The live stream may already have brought a later state of the task.
    const latest = state.tasks.find((existing) => existing.id === task.id);
    if (!latest) upsertTask(task);
    turn.task = latest ?? task;
    if (thread !== chat.thread) return;
    chatKeptIn(thread, conversation, archived);
    settleAskTurn(turn, true);
  } catch (err) {
    const i = thread.turns.indexOf(turn);
    if (i >= 0) thread.turns.splice(i, 1);
    // Sent already, by a retry or another tab: it shows once, where the agent kept it.
    const sent = chatSentAlready(err);
    if (sent) {
      chatAskedAlready(thread, sent);
      if (!authLost && thread === chat.thread) {
        renderAskConversation();
        renderChatAsk();
      }
      return;
    }
    if (authLost || thread !== chat.thread) return;
    // The same textarea can now belong to All Peers or a private chat.
    if (chat.active !== "ask") {
      if (input && !chat.drafts.get("ask")) chat.drafts.set("ask", text);
      toast(err.message, "error");
      return;
    }
    if (input && !input.value) {
      input.value = text;
      sizeChatQuestion(input);
    }
    showRequestError($("#chat-error"), err);
    renderAskConversation();
    renderChatAsk();
  }
}

/** A question went to model responder `chosen` as task `task`, in `thread`, with id `question`:
 * its turn shows, running, and the thread is the conversation the agent kept it in (see
 * chatKeptIn). */
function askAsked(thread, task, chosen, conversation, archived, question = null) {
  if (!thread.turns.some((t) => t.task.id === task.id)) {
    const latest = state.tasks.find((existing) => existing.id === task.id) ?? task;
    thread.turns.push({ task: latest, name: chosen.name, target: chosen.target, question });
  }
  chatKeptIn(thread, conversation, archived);
  renderAskConversation();
}

/** The agent kept the question just asked in `thread` in conversation `id`: the one it went on
 * in, or the one it started (archiving conversation `archived` to make room for it). */
function chatKeptIn(thread, id, archived) {
  if (!id) return;
  const started = thread.id !== id;
  thread.id = id;
  if (archived) toast(`“${chatTitleOf(archived)}” was archived to make room for this conversation`);
  if (started) chatReloadThread();
  loadChats();
}

/** Redraws a turn after its task changed. */
function settleAskTurn(turn, announce) {
  const { task, view } = turn;
  // Microsoft 365's answer counts in its daily budget.
  if (task.status === "done" && task.workiq) loadWorkiq().catch((err) => toast(err.message, "error"));
  if (askRunning(task) && view?.stop) showAskProgress(turn);
  else if (view?.node?.isConnected) view.node.replaceWith(askTurnNode(turn, announce));
  if (!askRunning(task) && state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

/** A task update from the live stream, for a turn of the Ask conversation. */
function syncAskTurn(task) {
  // A plan's step is never a question asked in a conversation.
  if (task.plan != null || authLost) return;
  const turn = chat.thread.turns.find((t) => t.task.id === task.id);
  if (!turn) return;
  const was = turn.task;
  turn.task = {
    ...task, prompt: was.prompt ?? task.prompt, images: was.images?.length ? was.images : task.images,
    attachments: was.attachments?.length ? was.attachments : task.attachments,
  };
  if (askRunning(was)) settleAskTurn(turn, !askRunning(task));
}

/** After a new state: the Ask conversation's turns catch up with their tasks (`tasks`, the
 * page's unless live updates are paused, when the turns still follow the agent's). */
function syncAskTurns(tasks = state.tasks) {
  if (authLost) return;
  let reload = false;
  for (const turn of chat.thread.turns) {
    const task = turn.task.id != null && tasks.find((t) => t.id === turn.task.id);
    if (!task || task === turn.task) continue;
    // A snapshot's summary has no answer or sources. Keep the ones already shown;
    // if an answer arrived while disconnected, catch up from the open conversation.
    if (task.prompt == null && task.title != null) {
      if (!askRunning(turn.task)) continue;
      if (!askRunning(task) && chat.thread.id) {
        reload = true;
        continue;
      }
      syncAskTurn({ ...task, output: turn.task.output });
    } else syncAskTurn(task);
  }
  if (reload) chatReloadThread();
}

async function stopAsk(turn) {
  if (turn.task.id == null || turn.stopping) return;
  turn.stopping = true;
  showAskProgress(turn);
  try {
    await api(`/api/tasks/${turn.task.id}`, { method: "DELETE" });
  } catch (err) {
    turn.stopping = false;
    if (askRunning(turn.task) && turn.view?.stop) showAskProgress(turn);
    toast(err.message, "error");
  }
}

function protectedChatQuestion(turn) {
  return turn.protectedQuestion || turn.task.chat?.quote_labels?.length;
}

/** Try again: asks Microsoft 365 the question once more, in the same conversation, which keeps
 * the turn that ended too. */
function retryWorkiqAsk(turn) {
  if (authLost || protectedChatQuestion(turn)) return;
  if (pendingWorkiqTurn()) {
    $("#chat-error").textContent = "Microsoft 365 is still answering a question. Wait for it, or stop it.";
    return;
  }
  askWorkiq({ target: turn.target, name: turn.name }, turn.task.prompt, null, true);
}

const chatOptionSignatures = new WeakMap();

function syncChatOptions(select, options, value) {
  const signature = JSON.stringify(options);
  if (chatOptionSignatures.get(select) !== signature) {
    select.replaceChildren(...modelOptionNodes(options));
    chatOptionSignatures.set(select, signature);
  }
  if (select.value !== value) select.value = value;
  select.title = select.selectedOptions?.[0]?.textContent ?? "";
}

function renderChatAsk() {
  const targets = chatAskTargets();
  const responder = $("#chat-responder");
  const model = $("#chat-model");
  const effort = $("#chat-effort");
  const key = responder.value;
  const chosen = targets.get(key);
  const m365 = Boolean(chosen?.workiq);
  const options = [{ value: "", text: targets.size ? "Choose a responder" : "No responders available" }];
  for (const [value, { agent, name, provider, workiq }] of targets) {
    const note = agent?.chat_workiq && provider !== "codex" ? " - uses Microsoft 365 (Work IQ)" : "";
    options.push({ value, text: workiq ? name : `${name} (${providerLabel(provider)})${note}` });
  }
  if (key && !chosen && !isWorkiqResponder(key)) {
    const [target, provider] = key.split(":");
    const name = target === "local" ? "This agent" : chatName(target);
    options.push({ value: key, text: `${name} (${providerLabel(provider)}, unavailable)`, disabled: true });
  }
  syncChatOptions(responder, options, m365 || !isWorkiqResponder(key) ? key : "");
  const pick = chosen && !m365 && chatModelOptions(chosen.agent, chosen.provider, { model: model.value, effort: effort.value });
  if (pick) {
    syncChatOptions(model, pick.models, pick.model);
    syncChatOptions(effort, pick.efforts, pick.effort);
  }
  const busy = authLost || composerBusy;
  const pending = m365 && Boolean(pendingWorkiqTurn());
  // An archived conversation is read only: restored from the list, it goes on.
  const archived = Boolean(chat.thread.conversation?.archived_ms);
  const quotes = chatQuestionQuotes($("#chat-input"));
  // The ask API names one source message, never just the last of several.
  const mixed = quotes.some((q) => q.message !== quotes[0].message);
  $("#chat-ask").disabled = busy;
  model.disabled = busy || !pick;
  effort.disabled = busy || !pick || pick.fixed;
  model.parentElement.hidden = effort.parentElement.hidden = m365;
  $("#chat-lookup-options").hidden = m365 || authLost;
  const canAsk = !archived && !mixed && (m365 || pick?.valid);
  chat.ask = chosen ? { responder: key, target: chosen.target, m365, canAsk, pending } : null;
  if (m365) {
    cancelChatLookup();
    showChatLookup("");
  }
  updateChatQuestion();
  // The conversation shows whoever answers it (#1744): Microsoft 365, this agent or a peer's.
  const log = $("#ask-feed");
  const show = !authLost;
  const opening = show && log.hidden;
  log.hidden = !show;
  $("#feed").hidden = show;
  if (opening) renderAskConversation();
  const hint = $("#chat-workiq-hint");
  const how = workiq?.not_used ?? (workiq
    ? `To ask Microsoft 365, sign in under Settings › Work IQ and notices or run ${workiq.hint} --cli.`
    : "Checking Work IQ sign-in…");
  const status = chat.m365.account ? chat.m365.error ?? "" : how;
  // Its command's words whole on one line (--profile, never -- / profile; #1676).
  if (hint.textContent !== status) hint.replaceChildren(...wholeWords(status));
  hint.hidden = !status;
  const audience = mixed ? "Quote only one answer per question. Remove the other quotes before sending."
    : chatAskAudience({ targets, chosen, key, m365, pick, archived, source: quotes[0] });
  // Routine follow-up details belong in Help. Keep warnings next to the question itself.
  showChatAudience(audience, archived || mixed || quotes[0]?.m365 || (pick && !pick.valid)
    || (!chosen && Boolean(key || chat.thread.conversation?.with)));
}

/** Who gets the question and what goes with it, or
 * why it can't be asked. A peer's agent gets, with a follow-up, only the turns it answered in the
 * conversation, unless the owner turned that off for it (#2061): the line says which applies, and
 * how to bring another responder's answer along when one stays here. This agent's model gets
 * every answered turn, whoever answered it, as its label policy allows all on the owner's own
 * agent. Either gets the latest of its turns that fit its context's token budget (#2064). */
function chatAskAudience({ targets, chosen, key, m365, pick, archived, source }) {
  const thread = chat.thread;
  if (archived) return "This conversation is archived: restore it in the list of conversations to go on.";
  const choose = pick && !pick.valid ? " Choose an available model and reasoning level." : "";
  if (chosen && source?.m365) {
    return `Your question quotes ${chatMemoryLabelWords(source.labels)}: ${chosen.name} gets it if allowed.${choose}`;
  }
  if (m365) {
    return "Uses your Work IQ sign-in. Follow-ups include recent turns until you start a new conversation. No peer receives them.";
  }
  if (chosen) {
    const shown = " Its answer shows here and under Tasks.";
    const quote = source ? "" : " To bring an answer along, use Quote in question under it.";
    const follow = chatFollowUp(thread, chosen.target);
    if (!follow.own && !follow.others) return `Send only your question to ${chosen.name}.${shown}${choose}`;
    if (chosen.target === "local") {
      return `Follow-ups to ${chosen.name} include this conversation's latest turns that fit its context, whoever answered them.${shown}${choose}`;
    }
    if (!follow.carry) {
      return `${chosen.name} gets only your question: on the allowlist, its follow-ups don't carry this conversation's turns.${quote}${choose}`;
    }
    const kept = follow.m365 ? "the turns from Microsoft 365" : "other responders' turns";
    if (follow.own) {
      const carried = `Follow-ups include your latest turns with ${chosen.name} that fit its context`;
      return follow.others ? `${carried}, not ${kept}.${quote}${choose}` : `${carried}.${shown}${choose}`;
    }
    const earlier = follow.m365 ? "the earlier turns came from Microsoft 365" : "other responders answered the earlier turns";
    return `${chosen.name} gets only your question: ${earlier}.${quote}${choose}`;
  }
  // A Work IQ responder gone with the sign-in leaves the choice empty, as the select shows it.
  if (key && !isWorkiqResponder(key)) return "This responder is unavailable. Reconnect it or choose another responder.";
  const last = thread.conversation?.with?.kind === "ask" ? thread.conversation.with : null;
  if (last && ![...targets.values()].some((t) => t.target === last.target)) {
    return `${chatResponderName(last.target, last.name)} answered here last and can't answer now. Choose a responder to go on.`;
  }
  return "Choose one responder. The question is not sent to your chat conversations.";
}

function updateChatQuestion(typing = false, edit = "") {
  const input = $("#chat-input");
  chat.people?.sync();
  const undone = /^history(Undo|Redo)$/.test(edit) && restoreChatQuotes(input);
  if (typing && (undone || chat.quotes?.length)) {
    const count = undone ? -1 : chat.quotes.length;
    $("#chat-error").textContent = "";
    if (chatQuestionQuotes(input).length !== count) {
      return renderChatAsk();
    }
  }
  const { responder, target, m365, canAsk, pending } = chat.ask ?? {};
  const addresses = Boolean(chat.people?.picked().length);
  $("#chat-lookup").disabled = authLost || composerBusy || addresses || Boolean(chat.quotes?.some((q) => q.m365));
  const { ready, pending: checking } = m365 ? { ready: true } : updateChatLookup(responder, target, typing, addresses);
  const send = $("#send-btn");
  const label = send.querySelector("span");
  const text = composerBusy || pending ? (m365 ? "Asking…" : "Sending…")
    : m365 ? "Ask Microsoft 365" : checking ? "Checking…" : "Ask agent";
  setButtonBusy(send, composerBusy || Boolean(pending) || Boolean(checking), authLost || !canAsk || !ready);
  if (label.textContent !== text) label.textContent = text;
}

function cancelChatLookup() {
  if (!chat.lookup) return;
  clearTimeout(chat.lookup.timer);
  chat.lookup.controller.abort();
  chat.lookup = null;
}

function clearChatLookup() {
  cancelChatLookup();
  chat.lookupTexts.clear();
  showChatLookup("");
}

function showChatLookup(message, updating = false, problem = "") {
  const note = $("#chat-lookup-preview");
  const errorNote = $("#chat-lookup-error");
  if (note.textContent !== message) {
    note.textContent = message;
    note.title = message;
    const help = $("#chat-help-lookup");
    if (help) chatSetText(help, message);
  }
  const busy = String(updating);
  if (note.ariaBusy !== busy) note.ariaBusy = busy;
  if (errorNote.textContent !== problem) errorNote.textContent = problem;
  errorNote.hidden = !problem;
}

function updateChatLookup(responder, target, typing, addresses) {
  if (addresses || chat.quotes?.some((q) => q.m365)) {
    cancelChatLookup();
    showChatLookup(addresses ? "Shared notes aren't searched for a question with picked addresses."
      : "Shared notes aren't searched for a question quoting Microsoft 365 content.");
    return { ready: true, pending: false };
  }
  const checked = $("#chat-lookup").checked;
  const prompt = $("#chat-input").value.trim();
  if (!checked || !prompt || !target || authLost) {
    cancelChatLookup();
    showChatLookup(!checked && prompt && target && !authLost ? "No peer will receive a context lookup." : "");
    return { ready: true, pending: false };
  }
  // Context sources need not be responders: even a peer without a data share may be asked.
  const peers = state.peers.filter((peer) => peer.chat_context).map((peer) => peer.id).sort().join(",");
  const current = chat.lookup;
  if (!current || current.responder !== responder || current.prompt !== prompt || current.peers !== peers
      || (typing && current.timer !== null)) {
    cancelChatLookup();
    const preview = { responder, target, prompt, peers, controller: new AbortController() };
    chat.lookup = preview;
    preview.timer = setTimeout(async () => {
      preview.timer = null;
      try {
        preview.result = await api("/api/chat/context-preview", {
          method: "POST",
          body: JSON.stringify({ target, prompt }),
          signal: preview.controller.signal,
        });
      } catch (error) {
        preview.error = error.message;
      }
      if (chat.lookup === preview) {
        updateChatQuestion();
        if (preview.result) preview.onReady?.();
      }
    }, 400);
  }
  const { result, error } = chat.lookup;
  const pending = !result && error === undefined;
  if (result) {
    const message = result.peers.length
      ? `Looks up context: the hashed words ${result.words.join(", ")} go to ${result.peers.map(chatName).join(", ")}. A peer can guess common words from them.`
      : result.words.length ? "No connected peers are available for this context lookup."
        : "No words to look up in this question.";
    // A preview can include a name still being typed for a directory search.
    if (!workiqPeopleAvailable() || !prompt.includes("@")) chat.lookupTexts.set(responder, message);
    showChatLookup(message);
  } else if (pending) {
    const last = chat.lookupTexts.get(responder);
    showChatLookup(last ?? "Checking what the lookup sends...", last !== undefined);
  } else {
    showChatLookup("Untick the lookup to ask without it, or tick it again to retry.", false, error);
  }
  return { ready: Boolean(result), pending };
}

// Only populate this panel from the one response. It never feeds history or a later question.
function showChatContext(context) {
  const panel = $("#chat-context");
  panel.replaceChildren();
  panel.hidden = !context || context.status === "skipped";
  if (panel.hidden) return;
  if (context.status !== "available") {
    panel.append(el("p", { class: "muted small", text: "Context is unavailable." }));
    return;
  }
  panel.append(el("h3", { text: "Related excerpts" }),
    el("ul", {}, ...context.excerpts.map(({ text, source }) =>
      el("li", {}, el("p", { text }), el("span", {
        class: "muted small",
        text: `${chatName(source.peer)}: ${source.share} / ${source.file}, line ${source.line}`,
      })))));
}

function showChatAudience(audience, inline = true) {
  const note = $("#chat-audience");
  note.hidden = !inline;
  if (note.textContent === audience) return;
  // Keep names whole (#1676), with the full audience in Help even on narrow screens.
  note.replaceChildren(...wholeWords(audience));
  note.title = audience;
  const help = $("#chat-help-audience");
  if (help) chatSetText(help, audience);
}

function updateChatAudience() {
  if (chat.active === "ask") return renderChatAsk();
  const { recipients: ids, unavailable, canSend } = privateChatAudience();
  const isPublic = chat.active === "all";
  // An archived conversation is read only, as Ask an agent's is: restored, it goes on.
  const archived = !isPublic && Boolean(chatPrivateKept()?.archived_ms);
  const publicNames = state.peers.filter((peer) => state.trusted.some((entry) => entry.id === peer.id))
    .map((peer) => chatName(peer.id)).join(", ");
  const audience = archived ? "This conversation is archived: restore it in the list of conversations to go on."
    : isPublic
      ? `Public: you and all connected, allowlisted peers${publicNames ? ` (${publicNames})` : " (none connected)"}.`
      : ids.length
        ? `Private: you and ${ids.map(chatName).join(", ")}.${unavailable.length ? ` Unavailable: ${unavailable.map(chatName).join(", ")}. All recipients must be available to send.` : ""}`
        : "Private: choose who can see this message. No recipients selected.";
  showChatAudience(audience);
  setButtonBusy($("#send-btn"), composerBusy, authLost || !state.me || (!isPublic && (!canSend || archived)));
}

/** The kept private conversation the private feed shows now, with its messages: the one shown
 * for the members chosen, once it has loaded; null for any other. */
function chatPrivateKept() {
  const kept = chat.privateShown?.conversation;
  return kept && chatKey(kept.with?.members ?? []) === chat.active ? kept : null;
}

/** The private conversation chosen: its kept messages (the pages read so far, Show earlier
 * messages above them while older ones are left), after a reload or a restart too, else the
 * messages this page has seen since the agent started. `keepPlace`: as far from its end as it
 * was, as older messages come above. */
function renderPrivateFeed(jump = false, keepPlace = false) {
  const feed = $("#private-feed");
  if (feed.hidden) return;
  const nearBottom = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80;
  const fromEnd = feed.scrollHeight - feed.scrollTop;
  const active = document.activeElement;
  const focused = active && feed.contains(active) ? active.id : "";
  feed.replaceChildren();
  const kept = chatPrivateKept();
  if (kept) {
    const head = chatHistoryHead(chat.privateShown, "private");
    if (head) feed.append(head);
    for (const m of kept.messages ?? []) {
      const from = m.role === "peer" ? m.by : state.me?.id;
      feed.append(feedNode({ kind: "chat", private: true, from: chatName(from ?? ""), from_id: from, self: m.role !== "peer", text: m.text, ts: m.at_ms }));
    }
  } else {
    for (const item of chat.history.values()) {
      if (chatKey(item.members) !== chat.active) continue;
      feed.append(feedNode({ kind: "chat", private: true, from: chatName(item.from), from_id: item.from, self: item.from === state.me?.id, text: item.text, ts: item.ts }));
    }
  }
  if (!feed.children.length) feed.append(el("div", { class: "feed-empty", text: "No messages in this private conversation yet." }));
  if (keepPlace) feed.scrollTop = feed.scrollHeight - fromEnd;
  else if (jump || nearBottom) feed.scrollTop = feed.scrollHeight;
  if (focused) document.getElementById(focused)?.focus();
}

/** Chooses who a message goes to (`key`: all, new, ask or a private conversation's members),
 * keeping what was typed for each; a private one shows kept conversation `conversation`, else
 * the latest at hand with its members. */
function chooseChat(key, conversation = null) {
  if (key === chat.active && (!conversation || chat.privateShown?.id === conversation)) return;
  const input = $("#chat-input");
  if (key !== chat.active) {
    if (input.value) chat.drafts.set(chat.active, input.value);
    else chat.drafts.delete(chat.active);
    chat.active = key;
    showChatContext();
    input.value = chat.drafts.get(key) ?? "";
    chat.drafts.delete(key);
    sizeChatQuestion(input);
    $("#chat-error").textContent = "";
  }
  chatShowPrivate(key, conversation);
  updateComposer();
  if (key === "ask") {
    // The open conversation's responder, unless one is chosen (as after a reload).
    if (!$("#chat-responder").value) chatPickResponder(chat.thread.conversation);
    loadWorkiq().catch((err) => {
      if (chat.active === "ask" && !authLost) $("#chat-error").textContent = err.message;
    });
  }
  renderPrivateFeed(true);
  renderChatList();
}

/** The private feed of members `key` shows kept conversation `id`, else the latest at hand with
 * them; the other audiences show none. */
function chatShowPrivate(key, id = null) {
  if (["all", "new", "ask"].includes(key)) {
    chat.privateShown = null;
    return;
  }
  const want = id ?? chatList.conversations.find((c) => c.with?.kind === "private" && chatKey(c.with.members) === key)?.id;
  if (!want) {
    chat.privateShown = null;
    return;
  }
  if (chat.privateShown?.id === want) return;
  chat.privateShown = { id: want, conversation: null };
  chatReloadPrivate();
}

/** Reads the private conversation shown again, as the agent keeps it now. */
async function chatReloadPrivate() {
  const shown = chat.privateShown;
  if (!shown) return;
  const load = (shown.load ?? 0) + 1;
  shown.load = load;
  try {
    const conversation = await chatFetchConversation(shown.id, () => shown.conversation);
    if (authLost || chat.privateShown !== shown || shown.load !== load) return;
    shown.conversation = conversation;
  } catch (err) {
    if (authLost || chat.privateShown !== shown || shown.load !== load) return;
    // Deleted meanwhile: the messages this page has seen show.
    if (err.status === 404) chat.privateShown = null;
    else if (state.mode === "chat" && chat.active !== "all" && chat.active !== "ask") $("#chat-error").textContent = err.message;
  }
  renderPrivateFeed();
  if (state.mode === "chat" && chat.active !== "ask") updateChatAudience();
  renderChatList();
}

function rememberPrivate(items, live = false) {
  if (authLost) return;
  for (const item of items) {
    const key = chatKey(item.members);
    if (live && !chat.history.has(item.id) && state.me && item.from !== state.me.id) chat.unread.add(key);
    chat.history.set(item.id, item);
    // Kept in the conversation shown (the agent tells the page too), or the first one with
    // these members: the feed shows it as kept.
    if (!item.conversation || key !== chat.active) continue;
    if (chat.privateShown?.id === item.conversation) chatReloadPrivate();
    else if (!chat.privateShown) chatShowPrivate(key, item.conversation);
  }
  // The POST result or a catch-up snapshot can overlap with live events.
  chat.history = new Map(Array.from(chat.history).sort(([left], [right]) => left - right).slice(-200));
  renderChatPicker();
  renderPrivateFeed();
}

/** Reads the private chat's messages again (its live ones come on the page's stream, #2020), and
 * the conversation shown. `fresh`: as the stream opens, when the agent may have restarted,
 * which keeps neither the history nor its message IDs. */
function catchUpPrivateChat(fresh = false) {
  if (authLost) return;
  if (fresh) chat.history.clear();
  api(PRIVATE_CHAT).then(rememberPrivate).catch((err) => toast(err.message, "error"));
  chatReloadPrivate();
}


// ---------- kept conversations (#1744) ----------
// The owner's chat conversations as the agent keeps them in the profile, listed beside the chat as
// Develop lists its lead sessions: each Ask an agent conversation and each private chat, the
// pinned first, then the latest active, each with its title (renamed in place), who answers and
// when it was last active, with Pin, Rename, Archive or Restore, and Delete with an Undo; a search
// over titles and messages, archived ones too; the archived ones on request; and how they are
// kept. Their retention is on Settings › Data and retention.
const chatList = {
  conversations: [], kept: null, settings: null, limits: null, loaded: false, loading: null, again: false,
  // The archived conversations while shown (null when not), a search's answer (null when none),
  // and the latest search or archive load (drops answers a later one overtook).
  shelf: null, shelfLoading: false, shelfSeq: 0,
  found: null, searching: false, searchSeq: 0, searchTimer: null,
  // What runs for each conversation (pin, unpin, archive, restore, delete), each one's error, a
  // rename being edited, and the latest deletion, which can be undone.
  listError: "", renaming: null, busy: new Map(), errors: new Map(), undo: null, undoKey: "",
  // Settings › Data and retention's form: the choice made (null: the one saved), the days typed,
  // how many conversations those days delete now (`due`, for `dueFor` days), whether it saves,
  // and its error.
  retention: { choice: null, days: null, due: null, dueFor: null, seq: 0, timer: null, saving: false, error: "" },
  // Its context limit's form (#2064): the tokens typed (null: the limit saved), whether it saves,
  // and its error.
  context: { typed: null, saving: false, error: "" },
  settingsError: "", settingsRevision: 0, memorySaving: false,
};
const CHAT_BUSY = {
  pin: "Pinning…", unpin: "Unpinning…", archive: "Archiving…", restore: "Restoring…", delete: "Deleting…",
};
// How long a deletion can be undone when the agent doesn't say (it does: `undo_ms`).
const CHAT_UNDO_MS = 10 * 60 * 1000;

function chatSetText(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

/** The kept conversation open now: Ask an agent's, or the private one shown. */
function chatOpenId() {
  if (chat.active === "ask") return chat.thread.id;
  return chat.active === "all" || chat.active === "new" ? null : chat.privateShown?.id ?? null;
}

/** When a conversation was last active: its last message, else when it started. */
function chatLastActivity(c) {
  return c.last_activity_ms ?? c.created_ms ?? 0;
}

/** The conversations as the list shows them: pinned first, then the latest active. */
function chatOrdered(conversations) {
  return [...conversations].sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned))
    || chatLastActivity(b) - chatLastActivity(a) || String(a.id).localeCompare(String(b.id)));
}

/** Who answers a conversation, in a few words: its latest responder, or the private chat's
 * members. */
function chatWithWords(c) {
  const w = c.with ?? {};
  if (w.kind === "private") {
    const others = (w.members ?? []).filter((id) => id !== state.me?.id);
    return `Private with ${others.map(chatName).join(", ") || "you"}`;
  }
  const name = chatResponderName(w.target, w.name);
  return `With ${name === "This agent" ? "this agent" : name}`;
}

/** How the agent keeps conversations (the list's `kept`) and the owner's retention, in plain
 * words. */
function chatKeptWords(kept, settings) {
  if (!kept) return "";
  const archived = kept.archived ? `${nOf(kept.archived, "conversation")} archived so far` : "none archived yet";
  const days = settings?.retention_days;
  const retention = days
    ? ` Each is deleted once it has been archived or untouched for ${nOf(days, "day")}, unless it is pinned.`
    : " They stay until you delete them.";
  return `Keeps ${kept.most_at_hand} conversations here (${kept.at_hand} now). Past that, the least recently active one that isn't pinned is archived, not deleted: ${archived}.${retention}`;
}

/** What a search found, in a line: how many conversations have the words; "" with no search. */
function chatFoundWords(found, searching) {
  if (searching) return "Searching…";
  if (!found) return "";
  const n = found.found?.length ?? 0;
  if (!n) return `No conversation has “${found.query}”.`;
  return `${n} conversation${n === 1 ? " has" : "s have"} “${found.query}”${found.more ? `: the ${n} latest active` : ""}.`;
}

/** Where a conversation a search found has the words: its title, its messages (the latest's
 * words around them). */
function chatFoundLine(f) {
  const parts = [];
  if (f.in_title) parts.push("In its title");
  if (f.messages) parts.push(`${nOf(f.messages, "message")}${f.latest?.snippet ? `: ${f.latest.snippet}` : ""}`);
  return parts.join(" · ");
}

/** A conversation as the agent answers with it (with a page of its messages), as a list shows
 * it: how many messages it has in all. */
function chatSummary(view) {
  return {
    ...view,
    messages: view.message_count ?? (Array.isArray(view.messages) ? view.messages.length : view.messages),
    answering: Boolean(view.answering),
  };
}

/** Conversation `id` wherever this page has it: at hand, archived, found, or open. */
function chatFindConversation(id) {
  return chatList.conversations.find((c) => c.id === id)
    ?? chatList.shelf?.find((c) => c.id === id)
    ?? chatList.found?.found?.find((f) => f.conversation.id === id)?.conversation
    ?? [chat.thread.conversation, chat.privateShown?.conversation].filter((c) => c?.id === id).map(chatSummary)[0]
    ?? null;
}

/** Conversation `id`'s title, to name it. */
function chatTitleOf(id) {
  return chatFindConversation(id)?.title || "Untitled";
}

/** Puts conversation `view` (as the agent answered with it) in the lists that show it: at hand
 * (where one new is added), archived while shown, or found by the search. */
function chatRemember(view) {
  const summary = chatSummary(view);
  const archived = Boolean(summary.archived_ms);
  const put = (list) => {
    const i = list.findIndex((c) => c.id === summary.id);
    if (i >= 0) list[i] = summary;
    return i >= 0;
  };
  chatList.conversations = chatList.conversations.filter((c) => c.id !== summary.id || !archived);
  if (!archived && !put(chatList.conversations)) chatList.conversations.unshift(summary);
  if (chatList.shelf) {
    chatList.shelf = chatList.shelf.filter((c) => c.id !== summary.id || archived);
    if (archived && !put(chatList.shelf)) chatList.shelf.unshift(summary);
  }
  for (const f of chatList.found?.found ?? []) if (f.conversation.id === summary.id) f.conversation = summary;
}

/** Conversation `id` is gone (deleted): it leaves the lists and the private messages this page
 * shows, and where it was open, a new conversation (or the chat's latest messages) shows. */
function chatForget(id) {
  chatList.conversations = chatList.conversations.filter((c) => c.id !== id);
  if (chatList.shelf) chatList.shelf = chatList.shelf.filter((c) => c.id !== id);
  if (chatList.found) chatList.found.found = chatList.found.found.filter((f) => f.conversation.id !== id);
  if (chatList.renaming?.id === id) chatList.renaming = null;
  for (const [key, item] of chat.history) if (item.conversation === id) chat.history.delete(key);
  if (chat.thread.id === id) {
    resetAskConversation();
    if (state.mode === "chat" && chat.active === "ask") updateChatAudience();
  }
  if (chat.privateShown?.id === id) chat.privateShown = null;
  renderPrivateFeed();
  if (state.mode === "chat" && chat.active !== "ask") updateChatAudience();
}

/** Loads the conversations at hand, how they are kept and the retention; then the archived ones
 * and the search again, while the list shows them. A load asked for while one runs runs once
 * more after it. */
async function loadChats() {
  if (chatList.loading) {
    chatList.again = true;
    return chatList.loading;
  }
  chatList.loading = (async () => {
    do {
      chatList.again = false;
      const revision = chatList.settingsRevision;
      try {
        const list = await api("/api/chat/conversations");
        if (authLost) return;
        chatList.conversations = list.conversations ?? [];
        chatList.kept = list.kept ?? null;
        if (list.settings && revision === chatList.settingsRevision) chatList.settings = list.settings;
        if (list.limits) chatList.limits = list.limits;
        chatList.listError = "";
        if (!chatList.loaded) {
          chatList.loaded = true;
          chatOpenAnswering();
        }
        // A private chat chosen before the list came shows its members' kept conversation.
        if (!["all", "new", "ask"].includes(chat.active) && !chat.privateShown) chatShowPrivate(chat.active);
      } catch (err) {
        if (authLost) return;
        chatList.listError = err.message;
      }
      renderChatList();
      renderChatRetention();
      renderChatContextLimit();
      renderChatMemorySettings();
    } while (chatList.again && !authLost);
  })();
  try {
    await chatList.loading;
  } finally {
    chatList.loading = null;
  }
  if (authLost) return;
  await Promise.all([
    chatList.shelf ? chatLoadShelf(true) : null,
    chatList.found ? chatSearch(chatList.found.query, true) : null,
  ]);
}

/** At first (after a reload, or a restart), an Ask an agent conversation an answer is coming in
 * opens in Ask an agent, with its question running, unless another is open. */
function chatOpenAnswering() {
  if (chat.thread.id !== null || chat.thread.turns.length) return;
  const answering = chatList.conversations.find((c) => c.with?.kind === "ask" && c.answering);
  if (!answering) return;
  switchAskThread({ id: answering.id, conversation: null, turns: [] });
  chatReloadThread();
}

/** A live update: conversation `msg.conversation` changed (a question, an answer, a private
 * message, a rename…) or was deleted (`deleted`), or, without one, the retention changed. The
 * agent says which conversation, never what it says. */
function onChatsEvent(msg) {
  if (authLost) return;
  const id = msg.conversation;
  if (id && msg.deleted) {
    const open = chatOpenId() === id;
    const title = chatTitleOf(id);
    chatForget(id);
    if (open) toast(`“${title}” was deleted`);
  } else if (id) {
    if (chat.thread.id === id) {
      chatReloadThread();
      // An answer kept in it queues an update of what it remembers (#2067).
      loadChatMemory();
    }
    if (chat.privateShown?.id === id) chatReloadPrivate();
  } else {
    loadChatSettings();
    loadChatMemory();
  }
  loadChats();
}

/** The list: New conversation, how conversations are kept, the latest deletion's Undo, the
 * conversations at hand (pinned first, then the latest active) or those a search found, and the
 * archived ones while shown. Drawn again whole: the focus stays on the control it was on. */
function renderChatList() {
  const list = $("#chat-list");
  const active = document.activeElement;
  const focused = active && list.contains(active) ? active.getAttribute?.("data-focus") : null;
  const open = chatOpenId();
  const newButton = $("#chat-new");
  if (chat.active === "ask" && !open) newButton.setAttribute("aria-current", "true");
  else newButton.removeAttribute("aria-current");
  chatSetText($("#chat-kept"), chatKeptWords(chatList.kept, chatList.settings));
  chatSetText($("#chat-list-error"), chatList.listError);
  renderChatUndo();
  const found = chatList.found;
  chatSetText($("#chat-found"), chatFoundWords(found, chatList.searching));
  const rows = found
    ? found.found.map((f) => chatItemNode(f.conversation, f, open))
    : chatOrdered(chatList.conversations).map((c) => chatItemNode(c, null, open));
  if (!found && !rows.length && (chatList.loaded || !chatList.listError)) {
    rows.push(el("li", {
      class: "muted small",
      text: chatList.loaded ? "No conversations yet: New conversation asks an agent, and a private message starts one with its members."
        : "Loading the conversations…",
    }));
  }
  $("#chat-conversations").replaceChildren(...rows);
  const shelf = chatList.shelf;
  const archived = chatList.kept?.archived ?? shelf?.length ?? 0;
  const toggle = $("#chat-archived");
  toggle.hidden = Boolean(found) || (!archived && !shelf);
  toggle.disabled = chatList.shelfLoading;
  toggle.setAttribute("aria-expanded", String(Boolean(shelf)));
  chatSetText(toggle, chatList.shelfLoading ? "Loading the archived conversations…"
    : shelf ? "Hide archived conversations" : `Show archived conversations (${archived})`);
  $("#chat-shelf").hidden = Boolean(found) || !shelf;
  $("#chat-shelf-list").replaceChildren(...(!shelf || found ? []
    : shelf.length ? chatOrdered(shelf).map((c) => chatItemNode(c, null, open))
      : [el("li", { class: "muted small", text: "No archived conversations." })]));
  if (focused) chatFocus(focused);
}

/** Focuses the list's control `key` (its data-focus), else `fallback`. */
function chatFocus(key, fallback = null) {
  const node = [...$("#chat-list").querySelectorAll("[data-focus]")].find((n) => n.getAttribute("data-focus") === key);
  const target = node ?? fallback;
  if (target && document.activeElement !== target) target.focus();
}

/** The latest deletion and its Undo, said once (a polite status) each time it changes. */
function renderChatUndo() {
  const undo = chatList.undo;
  const key = undo ? JSON.stringify([undo.ids, undo.title, undo.undoing, undo.error]) : "";
  if (key === chatList.undoKey) return;
  chatList.undoKey = key;
  const box = $("#chat-undo");
  if (!undo) {
    box.replaceChildren();
    return;
  }
  const minutes = Math.max(1, Math.round(undo.ms / 60_000));
  const when = `for ${minutes} minute${minutes === 1 ? "" : "s"}`;
  const what = undo.title !== null
    ? `“${undo.title}” deleted: you can bring it back ${when}.`
    : `${nOf(undo.ids.length, "conversation")} deleted by the retention: you can bring ${undo.ids.length === 1 ? "it" : "them"} back ${when}.`;
  box.replaceChildren(...[
    el("span", { text: what }),
    el("button", {
      type: "button", class: "btn small", "data-focus": "undo", ...drawnBusy(undo.undoing), onclick: chatUndoDelete,
    }, undo.undoing ? "Undoing…" : "Undo"),
    undo.error ? el("span", { class: "form-error", text: undo.error }) : null,
  ].filter(Boolean));
}

/** A conversation in the list: its title (a button that opens it, or the title being edited in
 * place), who answers, its last activity, whether it is pinned, archived, answering or holds
 * Microsoft 365 content, where a search found it, and Pin, Rename, Archive (or Restore) and
 * Delete. */
function chatItemNode(c, found = null, open = chatOpenId()) {
  const id = c.id;
  const head = `chat-c-${id}`;
  const isOpen = open === id;
  const archived = Boolean(c.archived_ms);
  const busy = chatList.busy.get(id);
  const renaming = chatList.renaming?.id === id ? chatList.renaming : null;
  const error = chatList.errors.get(id) ?? "";
  const item = el("li", { class: "chat-item", "data-conversation": id, "data-open": isOpen });
  if (renaming) {
    item.append(chatRenameNode(renaming, head));
    return item;
  }
  const badges = el("span", { class: "chat-item-badges" },
    c.pinned ? el("span", { class: "badge neutral", text: "Pinned" }) : null,
    archived ? el("span", { class: "badge neutral", text: "Archived" }) : null,
    c.answering ? el("span", { class: "badge", text: "Answering" }) : null,
    c.m365 ? el("span", {
      class: "badge neutral", text: "Microsoft 365",
      title: "It holds Microsoft 365 content, which stays on this agent: a peer asked in it gets only the turns it answered there itself",
    }) : null);
  item.append(el("button", {
    type: "button", class: "chat-item-open", "data-focus": `${id}:open`, "aria-current": isOpen ? "true" : null,
    onclick: () => chatPick(id),
  },
    el("span", { class: "chat-item-title", id: `${head}-t` }, ...wholeWords(c.title || "Untitled")),
    el("span", { class: "chat-item-meta" }, ...wholeWords(chatWithWords(c)), " · active ",
      el("time", { text: stamp(chatLastActivity(c)) })),
    badges));
  if (found) item.append(el("p", { class: "chat-item-found", text: chatFoundLine(found) }));
  const action = (name, text, onclick, more = {}) => el("button", {
    type: "button", class: `btn link${more.danger ? " danger" : ""}`, "data-focus": `${id}:${name}`,
    "aria-describedby": `${head}-t`, ...drawnBusy(busy), disabled: !busy && Boolean(more.why), title: more.why || null,
    onclick, ...(more.attrs ?? {}),
  }, busy && busy === (more.busy ?? name) ? CHAT_BUSY[busy] : text);
  item.append(el("div", { class: "chat-item-actions" },
    archived ? null : action("pin", c.pinned ? "Unpin" : "Pin", () => chatPin(id, !c.pinned), {
      busy: c.pinned ? "unpin" : "pin", attrs: { "aria-pressed": String(Boolean(c.pinned)) },
    }),
    action("rename", "Rename", () => chatStartRename(id)),
    archived ? action("restore", "Restore", () => chatSetArchived(id, false))
      : action("archive", "Archive", () => chatSetArchived(id, true), {
        why: c.answering ? "A conversation can't be archived while an answer is coming in it." : "",
      }),
    action("delete", "Delete", () => chatDelete(id), { danger: true })));
  item.append(el("p", { class: "form-error", id: `${head}-error`, role: "alert", text: error }));
  return item;
}

/** A conversation's title edited in place: Title, Cancel and Save title; Enter saves, Escape
 * cancels. A refusal shows under it in the agent's words, keeping what was typed. */
function chatRenameNode(renaming, head) {
  const input = el("input", {
    type: "text", id: `${head}-title`, maxlength: "80", spellcheck: "false", autocomplete: "off",
    "data-focus": `${renaming.id}:title`, "aria-describedby": `${head}-title-error`,
  });
  input.value = renaming.value;
  input.addEventListener("input", () => { renaming.value = input.value; });
  input.addEventListener("keydown", (press) => {
    if (press.key === "Enter" && !press.isComposing) {
      press.preventDefault();
      return chatSaveTitle();
    }
    if (press.key === "Escape") {
      press.preventDefault();
      press.stopPropagation();
      chatCancelRename();
    }
    return undefined;
  });
  return el("div", { class: "chat-rename" },
    el("label", { for: `${head}-title` }, "Title"),
    input,
    el("p", { class: "form-error", id: `${head}-title-error`, role: "alert", text: renaming.error }),
    el("div", { class: "chat-rename-actions" },
      el("button", {
        type: "button", class: "btn small", "data-focus": `${renaming.id}:cancel-title`, ...drawnBusy(renaming.saving),
        onclick: chatCancelRename,
      }, "Cancel"),
      el("button", {
        type: "button", class: "btn small primary", "data-focus": `${renaming.id}:save-title`, ...drawnBusy(renaming.saving),
        onclick: chatSaveTitle,
      }, renaming.saving ? "Saving…" : "Save title")));
}

/** Opens conversation `id` from the list: an Ask an agent one in Ask an agent, with the
 * responder that answered it last; a private one in its members' private chat. */
async function chatPick(id) {
  const c = chatFindConversation(id);
  if (!c) return;
  if (c.with?.kind === "private") {
    chooseChat(chatKey(c.with.members), id);
    return;
  }
  if (chat.active === "ask" && chat.thread.id === id) return;
  await chatOpenAsk(id);
}

/** Shows conversation `view` (as the agent answered with it, its latest page) open again, as it
 * was; its older messages come as it is scrolled up (#2064). */
function chatReopen(view) {
  if (view.with?.kind === "private") {
    chat.privateShown = { id: view.id, conversation: view };
    chooseChat(chatKey(view.with.members), view.id);
    renderPrivateFeed(true);
    updateChatAudience();
    return;
  }
  switchAskThread({ id: view.id, conversation: null, turns: [] });
  askThreadFrom(chat.thread, view);
  if (chat.active === "ask") updateChatAudience();
  else chooseChat("ask");
  renderAskConversation();
}

/** Sends a change to conversation `id` (`path` under it, `body`, a DELETE without one) while the
 * list says what runs (`doing`); its answer, or null when refused, the error said under the
 * conversation in the agent's words. */
async function chatAct(id, doing, path, body) {
  chatList.busy.set(id, doing);
  chatList.errors.delete(id);
  renderChatList();
  try {
    return await api(`/api/chat/conversations/${encodeURIComponent(id)}${path}`, body
      ? { method: "POST", body: JSON.stringify(body) } : { method: "DELETE" });
  } catch (err) {
    chatList.errors.set(id, err.message);
    return null;
  } finally {
    chatList.busy.delete(id);
  }
}

/** A conversation the agent changed (renamed, pinned, archived or restored): where the lists
 * show it, and where it is open. The agent answers with its latest page of messages (#2064):
 * open, it keeps the older ones read already. */
function chatChanged(view) {
  chatRemember(view);
  if (chat.thread.id === view.id) {
    askThreadFrom(chat.thread, chatWithOlder(view, chat.thread.conversation));
    renderAskConversation();
    if (state.mode === "chat" && chat.active === "ask") renderChatAsk();
  }
  if (chat.privateShown?.id === view.id) {
    chat.privateShown.conversation = chatWithOlder(view, chat.privateShown.conversation);
    renderPrivateFeed();
    if (state.mode === "chat" && chat.active !== "ask") updateChatAudience();
  }
  renderChatList();
}

/** The title of a conversation archived to make room (`archived`, its id), to say so. */
function chatRoomWords(archived) {
  return archived ? `; “${chatTitleOf(archived)}” was archived to make room` : "";
}

function chatStartRename(id) {
  chatList.renaming = { id, value: chatFindConversation(id)?.title ?? "", error: "", saving: false };
  chatList.errors.delete(id);
  renderChatList();
  const input = $(`#chat-c-${id}-title`);
  input?.focus();
  input?.select?.();
}

function chatCancelRename() {
  const id = chatList.renaming?.id;
  chatList.renaming = null;
  renderChatList();
  chatFocus(`${id}:rename`);
}

/** Saves the title edited in place: the conversation isn't titled after its first answer any
 * more. */
async function chatSaveTitle() {
  const renaming = chatList.renaming;
  if (!renaming || renaming.saving) return;
  const { id } = renaming;
  const title = renaming.value.trim();
  if (title && title === chatFindConversation(id)?.title) {
    chatCancelRename();
    return;
  }
  renaming.saving = true;
  renaming.error = "";
  renderChatList();
  try {
    const view = await api(`/api/chat/conversations/${encodeURIComponent(id)}/title`, {
      method: "POST", body: JSON.stringify({ title }),
    });
    chatList.renaming = null;
    chatChanged(view);
    chatFocus(`${id}:rename`);
  } catch (err) {
    renaming.saving = false;
    renaming.error = err.message;
    renderChatList();
    $(`#chat-c-${id}-title`)?.focus();
  }
}

/** Pins a conversation (first in the list, never archived to make room nor deleted by the
 * retention), or unpins it. */
async function chatPin(id, pinned) {
  if (chatList.busy.has(id)) return;
  const view = await chatAct(id, pinned ? "pin" : "unpin", "/pin", { pinned });
  if (view) chatChanged(view);
  else renderChatList();
  chatFocus(`${id}:pin`);
}

/** Archives a conversation (read only until restored) or restores it, which may archive another
 * to make room. */
async function chatSetArchived(id, archived) {
  if (chatList.busy.has(id)) return;
  const view = await chatAct(id, archived ? "archive" : "restore", "/archive", { archived });
  if (!view) {
    renderChatList();
    chatFocus(`${id}:${archived ? "archive" : "restore"}`);
    return;
  }
  const room = chatRoomWords(view.archived);
  chatChanged(view);
  toast(archived ? "Conversation archived: restore it to go on in it" : `Conversation restored${room}`);
  await loadChats();
  chatFocus(`${id}:${archived ? "restore" : "archive"}`, $("#chat-archived").hidden ? $("#chat-new") : $("#chat-archived"));
}

/** Deletes a conversation at once; Undo brings it back for as long as the agent keeps it. An
 * answer coming in it stops, so that asks first. Its tasks stay. */
async function chatDelete(id) {
  if (chatList.busy.has(id)) return;
  const c = chatFindConversation(id);
  const title = c?.title || "Untitled";
  if (c?.answering && !(await confirmDialog({
    title: `Delete “${title}”?`,
    body: "An answer is coming in this conversation: deleting it stops that question. Undo brings the conversation back for 10 minutes, without the answer that was coming. Its tasks stay under Tasks.",
    confirm: "Delete conversation", danger: true, irreversible: true, focusFallback: () => $("#chat-new"),
  }))) return;
  const wasOpen = chatOpenId() === id ? id : null;
  const deleted = await chatAct(id, "delete", "", null);
  if (!deleted) {
    renderChatList();
    chatFocus(`${id}:delete`);
    return;
  }
  clearTimeout(chatList.undo?.timer);
  chatList.undo?.offer?.end();
  dropDeletedDrafts(chatList.undo);
  const undo = { ids: [id], title, ms: deleted.undo_ms ?? CHAT_UNDO_MS, wasOpen, undoing: false, error: "" };
  undo.timer = setTimeout(() => chatUndoGone(undo), undo.ms);
  chatList.undo = undo;
  chatForget(id);
  renderChatList();
  await loadChats();
  chatFocus("undo");
}

/** The quoted drafts waiting in deleted conversations go once `undo` can't bring those back. */
function dropDeletedDrafts(undo) {
  for (const id of undo?.ids ?? []) chat.quotedDrafts.delete(id);
}

/** Deletion `undo` can't be undone any more: its Undo goes. */
function chatUndoGone(undo) {
  if (chatList.undo !== undo) return;
  dropDeletedDrafts(undo);
  const had = $("#chat-undo").contains(document.activeElement);
  chatList.undo = null;
  renderChatList();
  if (had) $("#chat-new").focus();
}

/** Brings the latest deleted conversations back where they were (open again where one was
 * open); those the agent can't bring back keep their Undo, saying why. */
async function chatUndoDelete() {
  const undo = chatList.undo;
  if (!undo || undo.undoing) return;
  const { back, left } = await chatUndoRun(undo);
  if (left.length) chatFocus("undo");
  else chatFocus(`${back[0]?.id}:open`, $("#chat-new"));
}

/** Brings deleted conversations `undo` back, from the list's Undo or the retention form's:
 * those it brought back ({ back }) and those it couldn't ({ left }, which keep their Undo with
 * the agent's words). */
async function chatUndoRun(undo) {
  undo.undoing = true;
  undo.error = "";
  renderChatList();
  const back = [];
  const left = [];
  let error = "";
  for (const id of undo.ids) {
    try {
      back.push(await api(`/api/chat/conversations/${encodeURIComponent(id)}/undelete`, { method: "POST" }));
    } catch (err) {
      left.push(id);
      error = err.message;
    }
  }
  const room = back.map((view) => chatRoomWords(view.archived)).find(Boolean) ?? "";
  for (const view of back) chatRemember(view);
  Object.assign(undo, { ids: left, undoing: false, error });
  if (chatList.undo === undo && !left.length) {
    clearTimeout(undo.timer);
    chatList.undo = null;
  }
  if (!left.length) undo.offer?.end();
  const reopened = back.find((view) => view.id === undo.wasOpen);
  if (reopened) chatReopen(reopened);
  if (back.length) {
    toast(`${undo.title !== null ? "Conversation" : nOf(back.length, "conversation")} brought back${room}`);
  }
  renderChatList();
  await loadChats();
  return { back, left };
}

/** The search box changed: searches once typing pauses; an empty box shows the list again. */
function chatSearchInput() {
  clearTimeout(chatList.searchTimer);
  const query = $("#chat-search").value.trim();
  if (!query) {
    chatSearch("");
    return;
  }
  chatList.searchTimer = setTimeout(() => chatSearch(query), 300);
}

/** Searches the conversations' titles and messages, at hand and archived, for `query` ("" ends
 * the search). `quiet`: again for a change, without saying it searches, unless the owner
 * searches for something else meanwhile. */
async function chatSearch(query, quiet = false) {
  if (quiet && (chatList.searching || query !== $("#chat-search").value.trim())) return;
  if (!quiet) clearTimeout(chatList.searchTimer);
  const seq = ++chatList.searchSeq;
  chatList.listError = "";
  if (!query) {
    chatList.found = null;
    chatList.searching = false;
    renderChatList();
    return;
  }
  if (!quiet) {
    chatList.searching = true;
    renderChatList();
  }
  try {
    const found = await api(`/api/chat/search?q=${encodeURIComponent(query)}`);
    if (seq !== chatList.searchSeq) return;
    chatList.found = found;
  } catch (err) {
    if (seq !== chatList.searchSeq) return;
    chatList.listError = err.message;
  }
  chatList.searching = false;
  renderChatList();
}

/** Shows the archived conversations, or hides them. */
async function chatToggleShelf() {
  if (chatList.shelf) {
    chatList.shelfSeq++;
    chatList.shelf = null;
    renderChatList();
    return;
  }
  await chatLoadShelf();
}

/** Loads the archived conversations; `quiet`: again for a change, without saying it loads. */
async function chatLoadShelf(quiet = false) {
  const seq = ++chatList.shelfSeq;
  chatList.listError = "";
  if (!quiet) {
    chatList.shelfLoading = true;
    renderChatList();
  }
  try {
    const answer = await api("/api/chat/archive");
    if (seq !== chatList.shelfSeq) return;
    chatList.shelf = answer.conversations ?? [];
    if (answer.kept) chatList.kept = answer.kept;
  } catch (err) {
    if (seq !== chatList.shelfSeq) return;
    chatList.listError = err.message;
  }
  chatList.shelfLoading = false;
  renderChatList();
}

// ---------- Settings › Data and retention: chat conversations ----------
/** Loads retention, context and memory for Settings › Data and retention and Settings › Chat. */
async function loadChatSettings() {
  const revision = chatList.settingsRevision;
  try {
    const answer = await api("/api/chat/settings");
    if (authLost || revision !== chatList.settingsRevision) return;
    chatList.settings = answer.settings ?? null;
    chatList.settingsError = "";
    if (answer.limits) chatList.limits = answer.limits;
  } catch (err) {
    if (authLost || revision !== chatList.settingsRevision) return;
    chatList.settingsError = err.message;
    chatList.retention.error = err.message;
  }
  renderChatRetention();
  renderChatContextLimit();
  renderChatMemorySettings();
}

/** Takes the agent's `answer` to a save of `changes`, sent at settings revision `revision`. When
 * another save or restore ended meanwhile, either answer may be the older: this one gives only
 * what it changed, and the settings are read again. */
async function chatSettingsSaved(revision, changes, answer) {
  const overlapped = revision !== chatList.settingsRevision;
  // A list or settings read begun before this save must not put the old values back.
  chatList.settingsRevision++;
  if (answer.settings && !overlapped) chatList.settings = answer.settings;
  else {
    const saved = Object.entries(changes).map(([key, value]) => [key, answer.settings?.[key] ?? value]);
    chatList.settings = { ...chatList.settings, ...Object.fromEntries(saved) };
  }
  if (answer.limits) chatList.limits = answer.limits;
  if (overlapped) await loadChatSettings();
}

/** The most days the retention may be, as the agent says. */
function chatRetentionMost() {
  return chatList.limits?.retention_days ?? 3650;
}

/** The form's choice: off, or a number of days (the days typed, a whole number in range, else
 * NaN). */
function chatRetentionChoice() {
  const r = chatList.retention;
  const saved = chatList.settings?.retention_days ?? null;
  const choice = r.choice ?? (saved ? "days" : "off");
  if (choice === "off") return { choice, days: null };
  const typed = r.days ?? (saved ? String(saved) : "");
  const days = /^\d+$/.test(typed.trim()) ? Number(typed.trim()) : NaN;
  return { choice, typed, days: days >= 1 && days <= chatRetentionMost() ? days : NaN };
}

/** What the form would do, said before it is saved: what a new retention deletes now, and from
 * then on; nothing while it changes nothing. */
function chatRetentionWords() {
  const r = chatList.retention;
  const { choice, typed, days } = chatRetentionChoice();
  const saved = chatList.settings?.retention_days ?? null;
  if (r.choice === null || (choice === "days" ? days : null) === saved) return "";
  if (choice === "off") return "Saving turns the retention off: conversations then stay until you delete them.";
  if (!typed || Number.isNaN(days)) return "";
  if (r.dueFor !== days) return "Checking what it would delete…";
  const each = `each conversation is deleted once it has been archived or untouched for ${nOf(days, "day")}, unless it is pinned or an answer is coming in it`;
  return r.due
    ? `Saving deletes ${nOf(r.due, "conversation")} now; then ${each}.`
    : `Saving deletes none now; then ${each}.`;
}

/** Settings › Data and retention's chat retention: the choice (the one saved, until the owner
 * changes it), the days field for it, what saving would do, and Save while it would change
 * something. */
function renderChatRetention() {
  if (deferUntilSettings(renderChatRetention)) return;
  const r = chatList.retention;
  const { choice, typed, days } = chatRetentionChoice();
  const loaded = Boolean(chatList.settings);
  $("#chat-retention-off").checked = choice === "off";
  $("#chat-retention-on").checked = choice === "days";
  for (const radio of [$("#chat-retention-off"), $("#chat-retention-on")]) radio.disabled = !loaded || r.saving;
  const field = $("#chat-retention-days");
  const shown = choice === "days" ? typed : r.days ?? field.value;
  if (field.value !== shown) field.value = shown;
  field.disabled = !loaded || r.saving || choice !== "days";
  field.max = String(chatRetentionMost());
  const changed = r.choice !== null && (choice === "days" ? days : null) !== (chatList.settings?.retention_days ?? null);
  const save = $("#chat-retention-save");
  setButtonBusy(save, r.saving, !loaded || !changed);
  chatSetText(save, r.saving ? "Saving…" : "Save retention");
  $("#chat-retention-cancel").disabled = r.saving || r.choice === null;
  chatSetText($("#chat-retention-due"), chatRetentionWords());
  chatSetText($("#chat-retention-error"), r.error);
}

/** The owner changed the form: what a new retention would delete is asked for once typing
 * pauses. */
function chatRetentionInput() {
  const r = chatList.retention;
  r.choice = $("#chat-retention-on").checked ? "days" : "off";
  r.days = $("#chat-retention-days").value;
  r.error = "";
  $("#chat-retention-days").removeAttribute("aria-invalid");
  clearTimeout(r.timer);
  const { days } = chatRetentionChoice();
  const saved = chatList.settings?.retention_days ?? null;
  if (r.choice === "days" && !Number.isNaN(days) && days !== saved && r.dueFor !== days) {
    r.timer = setTimeout(() => chatRetentionPreview(days), 300);
  }
  renderChatRetention();
}

/** How many conversations a retention of `days` would delete now, from the agent. */
async function chatRetentionPreview(days) {
  const r = chatList.retention;
  const seq = ++r.seq;
  try {
    const answer = await api(`/api/chat/settings?retention_days=${days}`);
    if (seq !== r.seq) return answer.due ?? 0;
    Object.assign(r, { due: answer.due ?? 0, dueFor: days });
    return r.due;
  } catch (err) {
    if (seq === r.seq) r.error = err.message;
    return null;
  } finally {
    if (seq === r.seq) renderChatRetention();
  }
}

/** Cancel: the form shows the retention saved. */
function cancelChatRetention() {
  const r = chatList.retention;
  clearTimeout(r.timer);
  r.seq++;
  Object.assign(r, { choice: null, days: null, due: null, dueFor: null, error: "" });
  $("#chat-retention-days").removeAttribute("aria-invalid");
  renderChatRetention();
}

/** Saves the retention at once; those it deletes now can be brought back, from the form or the
 * list of conversations, for as long as a deletion can. */
async function saveChatRetention(submit) {
  submit?.preventDefault();
  const r = chatList.retention;
  if (r.saving || !chatList.settings || r.choice === null) return;
  const { choice, days } = chatRetentionChoice();
  if ((choice === "days" ? days : null) === (chatList.settings.retention_days ?? null)) {
    cancelChatRetention();
    return;
  }
  const input = $("#chat-retention-days");
  if (choice === "days" && Number.isNaN(days)) {
    r.error = `Enter a whole number of days from 1 to ${chatRetentionMost().toLocaleString()}.`;
    renderChatRetention();
    input.setAttribute("aria-invalid", "true");
    input.focus();
    return;
  }
  const due = days === null ? 0 : await chatRetentionPreview(days);
  if (due === null) return;
  // Recoverable (#2672): it saves at once, and Undo, here and in the list of conversations,
  // brings back what it deleted.
  r.saving = true;
  r.error = "";
  renderChatRetention();
  try {
    const changes = { retention_days: days };
    const revision = chatList.settingsRevision;
    const answer = await api("/api/chat/settings", { method: "POST", body: JSON.stringify(changes) });
    await chatSettingsSaved(revision, changes, answer);
    Object.assign(r, { choice: null, days: null, due: null, dueFor: null, saving: false });
    const deleted = answer.deleted ?? [];
    if (deleted.length) chatRetentionDeleted(deleted);
    toast(deleted.length ? `Retention saved: ${nOf(deleted.length, "conversation")} deleted, which Undo brings back`
      : "Retention saved");
    renderChatRetention();
    renderChatList();
    loadChats();
    if (focusLost()) $(choice === "days" ? "#chat-retention-on" : "#chat-retention-off").focus();
  } catch (err) {
    r.saving = false;
    r.error = err.message;
    renderChatRetention();
    (choice === "days" ? input : $("#chat-retention-on")).focus();
  }
}

/** The retention just saved deleted conversations `ids`: they leave the lists, and one Undo
 * brings them all back, in the list of conversations and under the retention's form (#2672). */
function chatRetentionDeleted(ids) {
  const open = chatOpenId();
  for (const id of ids) chatForget(id);
  clearTimeout(chatList.undo?.timer);
  chatList.undo?.offer?.end();
  dropDeletedDrafts(chatList.undo);
  const undo = {
    ids, title: null, ms: chatList.kept?.undo_ms ?? CHAT_UNDO_MS, wasOpen: ids.includes(open) ? open : null,
    undoing: false, error: "",
  };
  undo.timer = setTimeout(() => chatUndoGone(undo), undo.ms);
  chatList.undo = undo;
  undo.offer = offerUndo({
    key: "chat-retention",
    host: $("#chat-retention-form") ?? el("div"),
    what: `${nOf(ids.length, "conversation")} deleted by the retention`,
    ms: undo.ms,
    restore: async () => {
      if (undo.undoing) throw new Error("They are being brought back already.");
      await chatUndoRun(undo);
      if (undo.ids.length) throw new Error(undo.error);
    },
    focusAfter: () => $("#chat-retention-on"),
  });
  // Deleted before the first visit to Settings (a save from the chat): its form takes the Undo then.
  deferUntilSettings(() => {
    const node = undoOffered("chat-retention");
    if (node) $("#chat-retention-form").append(node);
  }, "chat-retention-undo");
}

/** The session ended: the page forgets the owner's conversations (private chat is the owner's
 * alone). */
function forgetChatList() {
  chat.quotes = [];
  chat.quoteDraft = "";
  chat.quoteStates.clear();
  chat.quotedDrafts.clear();
  clearTimeout(chatList.undo?.timer);
  chatList.undo?.offer?.end();
  clearTimeout(chatList.searchTimer);
  clearTimeout(chatList.retention.timer);
  Object.assign(chatList, {
    conversations: [], kept: null, shelf: null, found: null, undo: null, renaming: null, listError: "",
  });
  chat.privateShown = null;
  forgetChatActions();
  forgetChatMemory();
  $("#chat-conversations").replaceChildren();
  $("#chat-shelf-list").replaceChildren();
  $("#chat-undo").replaceChildren();
  $("#chat-list").hidden = true;
}

function initChatList() {
  $("#chat-new").addEventListener("click", newAskConversation);
  $("#chat-search").addEventListener("input", chatSearchInput);
  $("#chat-search-form").addEventListener("submit", (submit) => {
    submit.preventDefault();
    return chatSearch($("#chat-search").value.trim());
  });
  $("#chat-archived").addEventListener("click", chatToggleShelf);
  whenSettingsReady(initChatSettings);
  // Scrolled up, a conversation reads its older messages (#2064).
  const ask = $("#ask-feed");
  ask.addEventListener("scroll", () => chatFeedScrolled(ask, chat.thread));
  const shown = $("#private-feed");
  shown.addEventListener("scroll", () => chatFeedScrolled(shown, chat.privateShown));
  renderChatList();
  renderChatRetention();
  renderChatContextLimit();
}

function initChatSettings() {
  const retention = $("#chat-retention-form");
  retention.addEventListener("input", chatRetentionInput);
  retention.addEventListener("change", chatRetentionInput);
  retention.addEventListener("submit", saveChatRetention);
  $("#chat-retention-on").addEventListener("change", () => {
    if ($("#chat-retention-on").checked) $("#chat-retention-days").focus();
  });
  $("#chat-retention-cancel").addEventListener("click", cancelChatRetention);
  const context = $("#chat-context-form");
  context.addEventListener("input", chatContextInput);
  context.addEventListener("submit", saveChatContextLimit);
  $("#chat-context-cancel").addEventListener("click", cancelChatContextLimit);
}
