// ---------- chat conversations ----------
const chat = {
  active: "all", selected: new Set(), history: new Map(), drafts: new Map(), unread: new Set(),
  source: null, ask: null, lookup: null, lookupTexts: new Map(),
  m365: { account: null, agents: [] }, thread: { id: null, turns: [] },
};
const PRIVATE_CHAT = "/api/private-chat";
function chatKey(members) {
  return members.slice().sort().join(",");
}

function chatName(id) {
  const peer = state.trusted.find((item) => item.id === id);
  const name = peer?.name ?? `Peer ${id.slice(0, 8)}`;
  return id === state.me?.boss ? `${name} (boss)` : name;
}

/** What a chat message links, as renderMarkdown takes them: the @names this page knows (the
 * allowlist's names first, then the names connected peers give themselves, then this
 * agent's), each as a chip in the hue its avatar starts with, and #N as an issue of the
 * linked tracker. Shown only: who gets a message is its conversation's, whoever it mentions. */
function chatRefs() {
  const mentions = new Map();
  const add = (name, id) => {
    if (name && id && !mentions.has(name)) mentions.set(name, avatars.design(id).from[0]);
  };
  for (const t of state.trusted ?? []) add(t.name, t.id);
  for (const p of state.peers ?? []) add(p.name, p.id);
  add(state.me?.name, state.me?.id);
  return { mentions, issues: tracker?.linked ? tracker.tracker?.repo ?? null : null };
}
function chatRefsKey(refs) {
  return JSON.stringify([refs.issues, [...refs.mentions]]);
}
let chatRefsDrawn = null;

/** Draws the messages again when what they link changed (a peer's name came or went, the
 * tracker was linked or changed), where the conversation was scrolled to. */
function redrawChats() {
  const key = chatRefsKey(chatRefs());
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
  if (chat.m365.account !== account) {
    chat.m365 = { account, agents: [] };
    resetWorkiqConversation();
  }
  if (!authLost && state.mode === "chat" && chat.active === "ask") {
    renderChatAsk();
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

function resetWorkiqConversation() {
  chat.thread = { id: null, turns: [] };
  renderWorkiqConversation();
  syncWorkiqTurns();
}

function newWorkiqConversation() {
  resetWorkiqConversation();
  $("#chat-error").textContent = "";
  updateChatAudience();
  $("#chat-input").focus();
}

function workiqAnswerNode(task) {
  const { sources, withheld } = task.workiq_ask;
  return el("div", { class: "result", tabindex: "0" },
    task.output ? renderMarkdown(task.output)
      : el("p", { text: "Work IQ returned no answer to show." }),
    sources.length ? el("div", { class: "workiq-citations" }, el("p", { text: "Sources" }),
      el("ul", {}, sources.map(({ title, link }) => {
        // Work IQ controls these links, not the page. Only open web URLs, with no referrer.
        const source = /^https?:[/][/]/i.test(link ?? "")
          ? externalLink(link, title, title, { rel: "noopener noreferrer" }) : title;
        return el("li", {}, source);
      }))) : null,
    withheld ? el("p", { class: "muted small", text: `Results withheld by Work IQ: ${withheld}.` }) : null);
}

function renderWorkiqConversation() {
  const log = $("#ask-feed");
  log.replaceChildren(...chat.thread.turns.map((turn) => workiqTurnNode(turn)));
  if (!chat.thread.turns.length) {
    log.append(el("p", { class: "feed-empty", text: "Ask a question to start a conversation with Microsoft 365." }));
  }
  log.scrollTop = log.scrollHeight;
}

/** The conversation's question still waiting for Microsoft 365, if any. */
function pendingWorkiqTurn() {
  return chat.thread.turns.find((turn) => turn.task.status === "running") ?? null;
}

/** One turn: the question, then while Microsoft 365 answers what it is doing and Stop,
 * then the answer, or why there is none with Try again. `announce` reads out an ending
 * that just happened. */
function workiqTurnNode(turn, announce = false) {
  const { task, name } = turn;
  const node = el("article", { class: "ask-turn" },
    el("p", { class: "meta", text: `You · ${stamp(task.started_ms)}` }),
    el("p", { class: "ask-question", text: task.prompt }),
    el("p", { class: "meta", text: name }));
  turn.view = { node };
  if (task.status === "running") {
    const who = name.replace(/ \(Work IQ\)$/, "");
    const step = el("p", { class: "ask-step muted small", role: "status" });
    const partial = el("div", { class: "result ask-partial", tabindex: "0" });
    const stop = el("button", {
      type: "button", class: "btn small",
      onclick: () => stopWorkiqAsk(turn),
    }, icon(ICONS.stop), el("span", { text: "Stop" }));
    node.append(
      // The elapsed time stays out of the live region, so it isn't read out every second.
      el("p", { class: "ask-status" }, el("span", { role: "status", text: `Asking ${who}…` }), " ",
        el("span", {
          class: "ask-elapsed", "data-start": task.started_ms,
          text: duration(Date.now() - task.started_ms),
        })),
      step, partial, el("div", { class: "task-actions" }, stop));
    Object.assign(turn.view, { step, partial, stop, shown: null });
    showWorkiqProgress(turn);
  } else if (task.status === "done") {
    node.append(workiqAnswerNode(task));
  } else {
    const why = task.status === "cancelled"
      ? task.output || "Stopped before Microsoft 365 answered."
      : task.output || "Microsoft 365 couldn't answer this question.";
    node.append(
      el("p", { class: task.status === "cancelled" ? "muted" : "warn-text", role: announce ? "alert" : null, text: why }),
      el("div", { class: "task-actions" }, el("button", {
        "data-icon": "refresh",
        type: "button", class: "btn small", title: "Ask this question again",
        onclick: () => retryWorkiqAsk(turn),
      }, "Try again")));
  }
  return node;
}

/** What Work IQ reported on a running turn: its step, and the answer so far. */
function showWorkiqProgress(turn) {
  const { task, view } = turn;
  const step = task.progress?.text ?? "";
  if (view.step.textContent !== step) view.step.textContent = step;
  view.step.hidden = !step;
  const partial = task.output ?? "";
  if (view.shown !== partial) {
    view.shown = partial;
    view.partial.replaceChildren(...(partial ? [renderMarkdown(partial)] : []));
  }
  view.partial.hidden = !partial;
  view.stop.disabled = task.id === null || Boolean(turn.stopping) || authLost;
  const label = turn.stopping ? "Stopping…" : "Stop";
  const span = view.stop.querySelector("span");
  if (span.textContent !== label) span.textContent = label;
  // Named with what it says first.
  view.stop.setAttribute("aria-label", turn.stopping ? "Stopping this question" : "Stop this question");
}

/** Shows a question at once, clears the box and asks Microsoft 365. The ask runs as a task;
 * its updates come over the live stream (syncWorkiqTurn). */
async function askWorkiq(chosen, text, input = null) {
  const thread = chat.thread;
  const turn = {
    task: { id: null, prompt: text, status: "running", started_ms: Date.now() },
    name: chosen.name, target: chosen.target,
  };
  thread.turns.push(turn);
  if (thread.turns.length > 32) thread.turns.shift();
  if (input) input.value = "";
  $("#chat-error").textContent = "";
  showChatContext();
  renderWorkiqConversation();
  renderChatAsk();
  try {
    const task = await api("/api/chat/ask", {
      method: "POST",
      body: JSON.stringify({ target: chosen.target, prompt: text, ...(thread.id === null ? {} : { conversation: thread.id }) }),
    });
    if (authLost) return;
    // The live stream may already have brought a later state of the task.
    const latest = state.tasks.find((existing) => existing.id === task.id);
    if (!latest) upsertTask(task);
    turn.task = latest ?? task;
    if (thread === chat.thread) settleWorkiqTurn(turn, true);
  } catch (err) {
    const i = thread.turns.indexOf(turn);
    if (i >= 0) thread.turns.splice(i, 1);
    if (authLost || thread !== chat.thread) return;
    if (input && !input.value) input.value = text;
    $("#chat-error").textContent = err.message;
    renderWorkiqConversation();
    renderChatAsk();
  }
}

/** Redraws a turn after its task changed; an answer becomes the conversation's latest turn. */
function settleWorkiqTurn(turn, announce) {
  const { task, view } = turn;
  if (task.status === "done") {
    chat.thread.id = task.id;
    loadWorkiq().catch((err) => toast(err.message, "error"));
  }
  if (task.status === "running" && view?.stop) showWorkiqProgress(turn);
  else if (view?.node?.isConnected) view.node.replaceWith(workiqTurnNode(turn, announce));
  if (task.status !== "running" && state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

/** A task update from the live stream, for a turn of the conversation. */
function syncWorkiqTurn(task) {
  if (!task.workiq || authLost) return;
  const turn = chat.thread.turns.find((t) => t.task.id === task.id);
  if (!turn) return;
  const was = turn.task.status;
  turn.task = task;
  if (was === "running") settleWorkiqTurn(turn, task.status !== "running");
}

/** After a reload, a new conversation or a new state: the questions still running for this
 * responder come back as running turns, and known turns catch up with their tasks. */
function syncWorkiqTurns() {
  if (authLost) return;
  for (const turn of chat.thread.turns) {
    const task = turn.task.id !== null && state.tasks.find((t) => t.id === turn.task.id);
    if (task && task !== turn.task) syncWorkiqTurn(task);
  }
  if (chat.thread.turns.length) return;
  const target = $("#chat-responder").value;
  if (!isWorkiqResponder(target)) return;
  const name = chatAskTargets().get(target)?.name ?? workiqWho(target);
  const running = state.tasks.filter((t) => t.workiq && t.target === target && t.status === "running");
  if (!running.length) return;
  chat.thread.turns = running.map((task) => ({ task, name, target }));
  renderWorkiqConversation();
  if (state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

async function stopWorkiqAsk(turn) {
  if (turn.task.id === null || turn.stopping) return;
  turn.stopping = true;
  showWorkiqProgress(turn);
  try {
    await api(`/api/tasks/${turn.task.id}`, { method: "DELETE" });
  } catch (err) {
    turn.stopping = false;
    if (turn.task.status === "running" && turn.view?.stop) showWorkiqProgress(turn);
    toast(err.message, "error");
  }
}

function retryWorkiqAsk(turn) {
  if (authLost) return;
  if (pendingWorkiqTurn()) {
    $("#chat-error").textContent = "Microsoft 365 is still answering a question. Wait for it, or stop it.";
    return;
  }
  const i = chat.thread.turns.indexOf(turn);
  if (i >= 0) chat.thread.turns.splice(i, 1);
  askWorkiq({ target: turn.target, name: turn.name }, turn.task.prompt);
}

const chatOptionSignatures = new WeakMap();

function syncChatOptions(select, options, value) {
  const signature = JSON.stringify(options);
  if (chatOptionSignatures.get(select) !== signature) {
    select.replaceChildren(...modelOptionNodes(options));
    chatOptionSignatures.set(select, signature);
  }
  if (select.value !== value) select.value = value;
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
  $("#chat-ask").disabled = busy;
  model.disabled = busy || !pick;
  effort.disabled = busy || !pick || pick.fixed;
  model.parentElement.hidden = effort.parentElement.hidden = m365;
  const newConversation = $("#chat-new-ask");
  newConversation.hidden = !m365;
  newConversation.disabled = busy || pending || chat.thread.id === null;
  $("#chat-lookup-options").hidden = m365 || authLost;
  $("#chat-lookup").disabled = busy;
  chat.ask = chosen ? { responder: key, target: chosen.target, m365, canAsk: m365 || pick.valid, pending } : null;
  if (m365) {
    cancelChatLookup();
    showChatLookup("");
  }
  updateChatQuestion();
  const log = $("#ask-feed");
  const show = m365 && !authLost;
  const opening = show && log.hidden;
  log.hidden = !show;
  $("#feed").hidden = show;
  if (opening) renderWorkiqConversation();
  const hint = $("#chat-workiq-hint");
  const how = workiq?.not_used ?? (workiq
    ? `To ask Microsoft 365, sign in under Settings › Work IQ and notices or run ${workiq.hint} --cli.`
    : "Checking Work IQ sign-in…");
  const status = chat.m365.account ? chat.m365.error ?? "" : how;
  if (hint.textContent !== status) hint.textContent = status;
  hint.hidden = !status;
  const note = $("#chat-audience");
  const audience = m365
    ? "Uses your Work IQ sign-in. Follow-ups include recent turns until you start a new conversation. No peer receives them."
    : chosen
    ? `Send only your question to ${chosen.name}. See Tasks for the reply.${pick.valid ? "" : " Choose an available model and reasoning level."}`
    : key ? "This responder is unavailable. Reconnect it or choose another responder."
      : "Choose one responder. The question is not sent to your chat conversations.";
  if (note.textContent !== audience) note.replaceChildren(...wholeWords(audience));
}

function updateChatQuestion(typing = false) {
  const { responder, target, m365, canAsk, pending } = chat.ask ?? {};
  const { ready, pending: checking } = m365 ? { ready: true } : updateChatLookup(responder, target, typing);
  const send = $("#send-btn");
  const label = send.querySelector("span");
  const text = composerBusy || pending ? (m365 ? "Asking…" : "Sending…")
    : m365 ? "Ask Microsoft 365" : checking ? "Checking…" : "Ask agent";
  send.disabled = authLost || composerBusy || Boolean(pending) || !canAsk || !ready;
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
  if (note.textContent !== message) note.textContent = message;
  const busy = String(updating);
  if (note.ariaBusy !== busy) note.ariaBusy = busy;
  if (errorNote.textContent !== problem) errorNote.textContent = problem;
  errorNote.hidden = !problem;
}

function updateChatLookup(responder, target, typing) {
  const checked = $("#chat-lookup").checked;
  const prompt = $("#chat-input").value.trim();
  if (!checked || !prompt || !target || authLost) {
    cancelChatLookup();
    showChatLookup(checked ? "Choose a responder and write a question to see what the lookup sends."
      : "No peer will receive a context lookup.");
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
      if (chat.lookup === preview) updateChatQuestion();
    }, 400);
  }
  const { result, error } = chat.lookup;
  const pending = !result && error === undefined;
  if (result) {
    const message = result.peers.length
      ? `Looks up context: the hashed words ${result.words.join(", ")} go to ${result.peers.map(chatName).join(", ")}. A peer can guess common words from them.`
      : result.words.length ? "No connected peers are available for this context lookup."
        : "No words to look up in this question.";
    chat.lookupTexts.set(responder, message);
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

function updateChatAudience() {
  if (chat.active === "ask") return renderChatAsk();
  const { recipients: ids, unavailable, canSend } = privateChatAudience();
  const isPublic = chat.active === "all";
  const publicNames = state.peers.filter((peer) => state.trusted.some((entry) => entry.id === peer.id))
    .map((peer) => chatName(peer.id)).join(", ");
  const audience = isPublic
    ? `Public: you and all connected, allowlisted peers${publicNames ? ` (${publicNames})` : " (none connected)"}.`
    : ids.length
      ? `Private: you and ${ids.map(chatName).join(", ")}.${unavailable.length ? ` Unavailable: ${unavailable.map(chatName).join(", ")}. All recipients must be available to send.` : ""}`
      : "Private: choose who can see this message. No recipients selected.";
  const note = $("#chat-audience");
  // Each peer's name whole on one line (m365-meeting-notes, never m365- / meeting-notes; #1676).
  if (note.textContent !== audience) note.replaceChildren(...wholeWords(audience));
  $("#send-btn").disabled = authLost || composerBusy || !state.me || (!isPublic && !canSend);
}

function renderPrivateFeed(jump = false) {
  const feed = $("#private-feed");
  if (feed.hidden) return;
  const nearBottom = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80;
  feed.replaceChildren();
  for (const item of chat.history.values()) {
    if (chatKey(item.members) !== chat.active) continue;
    feed.append(feedNode({ kind: "chat", private: true, from: chatName(item.from), from_id: item.from, self: item.from === state.me?.id, text: item.text, ts: item.ts }));
  }
  if (!feed.children.length) feed.append(el("div", { class: "feed-empty", text: "No messages in this private conversation yet." }));
  if (jump || nearBottom) feed.scrollTop = feed.scrollHeight;
}

function chooseChat(key) {
  if (key === chat.active) return;
  const input = $("#chat-input");
  if (input.value) chat.drafts.set(chat.active, input.value);
  else chat.drafts.delete(chat.active);
  chat.active = key;
  showChatContext();
  input.value = chat.drafts.get(key) ?? "";
  $("#chat-error").textContent = "";
  updateComposer();
  if (key === "ask") loadWorkiq().catch((err) => {
    if (chat.active === "ask" && !authLost) $("#chat-error").textContent = err.message;
  });
  renderPrivateFeed(true);
}

function rememberPrivate(items, live = false) {
  if (authLost) return;
  for (const item of items) {
    const key = chatKey(item.members);
    if (live && !chat.history.has(item.id) && state.me && item.from !== state.me.id) chat.unread.add(key);
    chat.history.set(item.id, item);
  }
  // The POST result or a catch-up snapshot can overlap with live events.
  chat.history = new Map(Array.from(chat.history).sort(([left], [right]) => left - right).slice(-200));
  renderChatPicker();
  renderPrivateFeed();
}

function connectPrivateChat() {
  if (authLost) return;
  const source = new EventSource(`${PRIVATE_CHAT}/events?token=${encodeURIComponent(token)}`);
  chat.source = source;
  const catchUp = () => api(PRIVATE_CHAT).then(rememberPrivate).catch((err) => toast(err.message, "error"));
  source.onopen = () => {
    // Private history and its message IDs are not kept across agent starts.
    chat.history.clear();
    catchUp();
  };
  source.addEventListener("refresh", catchUp);
  // The agent ends each stream after a while: open a new one at once, which catches up.
  source.addEventListener("reopen", () => {
    if (chat.source !== source) return;
    source.close();
    connectPrivateChat();
  });
  source.onmessage = (update) => rememberPrivate([JSON.parse(update.data)], true);
}

