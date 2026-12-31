// ---------- what a conversation remembers (#2067) ----------
// Beside an Ask an agent conversation, the panel "What this conversation remembers" shows its
// working memory (src/chats/memory.rs, through GET /api/chat/conversations/{id}/memory): the items
// a light model on this agent noted of it after each answer, each with its kind, its words and the
// turns it comes from, which show that turn in the conversation (reading its older pages first
// when it is among them). The owner edits an item to their own words, pins or unpins one, forgets
// one (no question takes it until it is restored, from the line that says so or the forgotten
// items) and keeps one in a knowledge topic or their decisions with Keep this, only on their click
// and where they choose. While the panel shows, each answer offers Mark as correction: the next
// update reads its turn again as a correction, and the panel then shows the items it updated. At
// the end of a long conversation the panel offers its corrections and procedures to keep, keeping
// none on its own. What it remembers, over the conversation, shows and hides the panel; this
// browser keeps the choice. Only the owner's page reaches these routes (src/ui/chat_memory.rs).

const CHAT_MEMORY_KEY = "proofkin-chat-memory";

/** An item's kind in words, as the agent says it (Kind::said in src/chats/memory.rs). */
function chatMemoryKindName(kind) {
  return {
    goal: "Goal", decision: "Decision", fact: "Fact", open_question: "Open question", entity: "Entity",
    instruction: "Instruction", step: "Step",
  }[kind] ?? String(kind ?? "Item");
}

/** The kinds an item can be given, in the agent's order. */
function chatMemoryKinds() {
  return ["goal", "decision", "fact", "open_question", "entity", "instruction", "step"];
}

/** What an item's button says while its request runs (`doing`). */
function chatMemoryBusyWords(doing) {
  return {
    pin: "Pinning…", unpin: "Unpinning…", forget: "Forgetting…", restore: "Restoring…",
  }[doing] ?? "Saving…";
}

/** Where an item was kept, in words: a topic by its name, the owner's decisions as theirs. */
function chatMemoryPlace(topic) {
  return topic === "owner-decisions" ? "your decisions" : String(topic ?? "");
}

/** The kept Ask conversation the panel is for now: the one open in Chat's Ask an agent once it is
 * kept, else null (All Peers, a private chat, a new conversation, the session ended). */
function chatMemoryShownId() {
  if (authLost || state.mode !== "chat" || chat.active !== "ask") return null;
  return chat.thread?.id ?? null;
}

/** What the panel shows now: what the conversation open in Ask an agent remembers, while the
 * panel is open and once it is read; else null. */
function chatMemoryView() {
  const memory = chat.memory;
  return memory?.open && memory.for && memory.for === chat.thread?.id ? memory.panel : null;
}

/** Whether the panel is open beside the conversation of Ask an agent, read yet or not. */
function chatMemoryPanelOpen() {
  return Boolean(chat.memory?.open && chat.thread?.id);
}

/** The panel starts over for conversation `id` (null for none): nothing read, running or open
 * in it. */
function chatMemoryReset(id) {
  Object.assign(chat.memory, {
    for: id, panel: null, loading: null, stale: false, error: "", busy: new Map(), errors: new Map(), marking: new Map(),
    markErrors: new Map(), editing: null, keeping: null, undo: null, shelf: false, cited: null,
  });
}

/** The session ended: the page forgets what the conversations remember. */
function forgetChatMemory() {
  if (!chat.memory) return;
  chatMemoryReset(null);
  chat.memory.undoKey = "";
  for (const list of ["#chat-memory-items", "#chat-memory-candidates", "#chat-memory-corrections",
    "#chat-memory-forgotten-list", "#chat-memory-undo"]) $(list)?.replaceChildren();
  const panel = $("#chat-memory");
  if (panel) panel.hidden = true;
}

/** Reads what the conversation shown remembers, while the panel shows: a read asked for while one
 * runs runs once more after it. With the panel hidden, it only shows or hides What it remembers,
 * and what was read is read again once it shows. */
async function loadChatMemory() {
  const memory = chat.memory;
  if (!memory) return;
  const id = chatMemoryShownId();
  if (!id || !memory.open) {
    renderChatMemory();
    return;
  }
  if (memory.loading?.id === id) {
    memory.loading.again = true;
    return;
  }
  if (memory.for !== id) {
    const cited = chatMemoryTurnOf(memory.cited) ? memory.cited : null;
    chatMemoryReset(id);
    // A receipt's link may have shown a turn before the panel was first read.
    memory.cited = cited;
  }
  const load = { id, again: false };
  memory.loading = load;
  memory.stale = false;
  renderChatMemory();
  do {
    load.again = false;
    try {
      const panel = await api(`/api/chat/conversations/${encodeURIComponent(id)}/memory`);
      if (authLost || memory.loading !== load) return;
      memory.panel = panel;
      memory.error = "";
    } catch (err) {
      if (authLost || memory.loading !== load) return;
      memory.error = err.message;
    }
  } while (load.again && !authLost);
  memory.loading = null;
  chatMemoryShow();
}

/** A live update: what conversation `msg.conversation` remembers changed (an update of it ended,
 * or the owner changed it in another tab). The agent says which conversation, never what it
 * remembers. Not shown now, it is read again once it shows. */
function onChatMemoryEvent(msg) {
  const memory = chat.memory;
  if (authLost || !memory || !msg.conversation || msg.conversation !== memory.for) return;
  if (memory.open && chatMemoryShownId() === memory.for) loadChatMemory();
  else memory.stale = true;
}

/** What it remembers, over the conversation: shows the panel, reading what the conversation
 * remembers, or hides it. This browser keeps the choice. */
function chatMemoryToggle() {
  const memory = chat.memory;
  memory.open = !memory.open;
  localStorage.setItem(CHAT_MEMORY_KEY, memory.open ? "open" : "closed");
  if (memory.open) loadChatMemory();
  else chatMemoryUnframe();
  chatMemoryShow();
}

/** Shows or hides the conversation's forgotten items. */
function chatMemoryToggleShelf() {
  chat.memory.shelf = !chat.memory.shelf;
  renderChatMemory();
}

function initChatMemory() {
  chat.memory.open = localStorage.getItem(CHAT_MEMORY_KEY) === "open";
  $("#chat-memory-toggle").addEventListener("click", chatMemoryToggle);
  $("#chat-memory-retry").addEventListener("click", () => loadChatMemory());
  $("#chat-memory-choose").addEventListener("click", openChatMemoryModel);
  $("#chat-memory-panel-off").addEventListener("click", () => saveChatMemorySetting("panel-off", { memory_model: null }));
  $("#chat-memory-forgotten-toggle").addEventListener("click", chatMemoryToggleShelf);
  renderChatMemory();
}

/** Draws the panel, and the conversation again when what it shows of the panel changed. */
function chatMemoryShow() {
  renderChatMemory();
  chatMemoryRedrawFeed();
}

/** What the conversation shows of the panel: Mark as correction under its answers, which answers
 * are marked, what runs or failed for them, and the turn an item's link showed. */
function chatMemoryFeedKey() {
  const memory = chat.memory;
  const view = chatMemoryView();
  if (!view) return "";
  return JSON.stringify([memory.for, (view.corrections ?? []).map((c) => c.answer), [...memory.marking],
    [...memory.markErrors], memory.cited]);
}

function chatMemoryRedrawFeed() {
  const key = chatMemoryFeedKey();
  if (key === chat.memory.feedKey) return;
  chat.memory.feedKey = key;
  renderAskConversation();
}

/** The item of the panel with id `id`, at hand or forgotten. */
function chatMemoryItem(id) {
  const view = chatMemoryView();
  return [...(view?.items ?? []), ...(view?.forgotten ?? [])].find((item) => item.id === id) ?? null;
}

/** The turn of the open conversation that message `id` is part of (its question or its answer),
 * once the page has read it. */
function chatMemoryTurnOf(id) {
  return id ? chat.thread.turns.find((t) => t.question === id || t.answer === id) ?? null : null;
}

/** `text` on one line, cut short, to name a turn or an item by. */
function chatMemoryCut(text) {
  const said = String(text ?? "").replace(/\s+/g, " ").trim();
  return said.length > 60 ? `${said.slice(0, 59).trimEnd()}…` : said;
}

/** A question's words, quoted and cut short, to name its turn by. */
function chatMemoryQuote(text) {
  const said = chatMemoryCut(text);
  return said ? `“${said}”` : "Your question";
}

/** A message the page hasn't read yet, by who wrote it (`role`). */
function chatMemoryEarlier(role) {
  return { owner: "An earlier question", answer: "An earlier answer" }[role] ?? "An earlier message";
}

/** The Microsoft 365 sensitivity labels of what an item cites, in words (`unknown`: content
 * without label information). */
function chatMemoryLabelWords(labels) {
  const known = labels.filter((label) => !/^(unknown|no label information)$/i.test(label.trim()));
  if (!known.length) return "Microsoft 365 content without label information";
  const unknown = known.length < labels.length ? ", some without label information" : "";
  return `Microsoft 365 content labeled ${andList.format(known)}${unknown}`;
}

/** Whether `turn` is the one a link of the panel or of an answer's receipt showed last, while
 * either shows. */
function chatMemoryCites(turn) {
  const cited = chat.memory?.cited;
  return Boolean(cited) && (turn.question === cited || turn.answer === cited)
    && (chatMemoryPanelOpen() || chatReceiptShown());
}

/** The panel or a receipt closed: once neither shows, the turn a link showed loses its frame. */
function chatMemoryUnframe() {
  if (!chat.memory?.cited || chatMemoryPanelOpen() || chatReceiptShown()) return;
  chat.memory.cited = null;
  $("#ask-feed").querySelector("[data-cited]")?.removeAttribute("data-cited");
}

/** Under an answer of the open conversation, while the panel shows what it remembers: Mark as
 * correction, or Unmark correction once marked, saying while it runs; null otherwise (a question
 * that got no answer has none). */
function chatMemoryCorrectionButton(turn) {
  const view = chatMemoryView();
  const answer = turn.answer;
  if (!view || !turn.kept || !answer || turn.task?.status !== "done" || turn.task.id == null) return null;
  const memory = chat.memory;
  const marked = (view.corrections ?? []).some((c) => c.answer === answer);
  const busy = memory.marking.get(answer);
  return el("button", {
    type: "button", class: "btn small", id: `ask-correction-${turn.task.id}`, "aria-pressed": String(marked),
    ...drawnBusy(busy),
    title: marked ? "No longer read this answer as a correction"
      : "This answer corrects what came before: the next update of what this conversation remembers reads it again as a correction",
    onclick: () => chatMemoryMarkCorrection(answer, !marked, `ask-correction-${turn.task.id}`),
  }, busy ? (busy === "mark" ? "Marking…" : "Unmarking…") : marked ? "Unmark correction" : "Mark as correction");
}

/** Why the answer of `turn` couldn't be marked or unmarked, in the agent's words; null when
 * nothing failed. */
function chatMemoryMarkError(turn) {
  const error = chatMemoryView() && turn.answer ? chat.memory.markErrors.get(turn.answer) : null;
  return error ? el("p", { class: "form-error", role: "alert", text: error }) : null;
}

/** Marks answer `answer` of the conversation shown as a correction (`marked`), or no longer: the
 * next update reads its turn again as one, and the panel shows the items it updated once it ends.
 * A refusal shows under the answer, in the agent's words. The focus goes back to `focus`: the
 * answer's button (an element's id) or the panel's control (its data-focus), else the panel's
 * title once that is gone. */
async function chatMemoryMarkCorrection(answer, marked, focus) {
  const memory = chat.memory;
  const id = memory.for;
  if (!id || memory.marking.has(answer)) return;
  memory.marking.set(answer, marked ? "mark" : "unmark");
  memory.markErrors.delete(answer);
  chatMemoryShow();
  try {
    const panel = await api(`/api/chat/conversations/${encodeURIComponent(id)}/messages/${encodeURIComponent(answer)}/correction`, {
      method: "POST", body: JSON.stringify({ correction: marked }),
    });
    if (authLost || memory.for !== id) return;
    memory.panel = panel;
  } catch (err) {
    if (authLost || memory.for !== id) return;
    memory.markErrors.set(answer, err.message);
  } finally {
    memory.marking.delete(answer);
  }
  chatMemoryShow();
  const button = document.getElementById(focus);
  if (button) button.focus();
  else chatMemoryFocus(focus, $("#chat-memory-h"));
}

/** Whether `thread` has yet to read the question of the turn of message `cite`: the message is
 * among its older pages, or it is an answer whose question is, as when a page starts with it. */
function chatMemoryUnread(thread, cite) {
  const messages = thread.conversation?.messages ?? [];
  if (!messages.length || cite.seq == null) return false;
  if (cite.seq < messages[0].seq) return true;
  const at = messages.findIndex((m) => m.id === cite.id);
  const { role, task } = messages[at] ?? {};
  return role === "answer" && task != null && !messages.slice(0, at).some((m) => m.role === "owner" && m.task === task);
}

/** Shows the turn of message `cite` (as an item cites it, or a receipt names it) in the
 * conversation, reading its older pages until the page has it, and focuses it; it stays marked
 * while the panel or a receipt shows. */
async function chatMemoryShowTurn(cite) {
  const memory = chat.memory;
  const thread = chat.thread;
  memory.cited = cite.id;
  while (!chatMemoryTurnOf(cite.id) && thread === chat.thread && thread.conversation?.more && !thread.older?.error
    && chatMemoryUnread(thread, cite)) {
    const first = thread.conversation.messages[0].seq;
    await chatLoadOlder(thread);
    if (thread.conversation?.messages?.[0]?.seq === first) break;
  }
  if (thread !== chat.thread || memory.cited !== cite.id) return;
  memory.feedKey = chatMemoryFeedKey();
  renderAskConversation();
  const turn = chatMemoryTurnOf(cite.id);
  const node = turn?.task?.id != null ? document.getElementById(`ask-turn-${turn.task.id}`) : null;
  node?.focus();
}

/** Focuses the panel's control `key` (its data-focus), its caret at `caret`, else `fallback`. */
function chatMemoryFocus(key, fallback = null, caret = null) {
  const panel = $("#chat-memory");
  const node = key ? [...(panel?.querySelectorAll("[data-focus]") ?? [])].find((n) => n.getAttribute("data-focus") === key) : null;
  const target = node ?? fallback;
  if (target && document.activeElement !== target) target.focus();
  if (node && caret) node.setSelectionRange?.(...caret);
}

/** Shows What it remembers over a kept Ask conversation, and the panel beside it while the owner
 * has it open, drawn again whole: the focus stays on the control it was on, the caret where it
 * was in a field. What the panel shows is read when it shows: what was read before it was hidden
 * (as for another view of the page) is read again, keeping a form open in it. */
function renderChatMemory() {
  const memory = chat.memory;
  const toggle = $("#chat-memory-toggle");
  const panel = $("#chat-memory");
  if (!memory || !toggle || !panel) return;
  const id = chatMemoryShownId();
  const shown = Boolean(id && memory.open);
  toggle.hidden = !id;
  toggle.setAttribute("aria-expanded", String(shown));
  panel.hidden = !shown;
  if (!shown) {
    if (memory.for) memory.stale = true;
    return;
  }
  if (memory.loading?.id !== id && (memory.for !== id || memory.stale)) {
    loadChatMemory();
    return;
  }
  const active = document.activeElement;
  const focused = active && panel.contains(active) ? active.getAttribute?.("data-focus") : null;
  const caret = focused ? chatCaret(active) : null;
  const view = memory.panel;
  // A form open on an item no longer at hand (an update dropped it, or it was forgotten) goes.
  const atHand = new Set((view?.items ?? []).map((item) => item.id));
  if (view && memory.editing && !atHand.has(memory.editing.item)) memory.editing = null;
  if (view && memory.keeping && !atHand.has(memory.keeping.item)) memory.keeping = null;
  chatSetText($("#chat-memory-status"), chatMemoryStatus(view, Boolean(memory.loading)));
  const choose = $("#chat-memory-choose");
  const off = $("#chat-memory-panel-off");
  choose.hidden = !view || view.light_model;
  off.hidden = !view?.light_model;
  if (choose.hidden && active === choose) $("#chat-memory-h").focus();
  if (off.hidden && active === off) choose.focus();
  if (off.hidden) $("#chat-memory-panel-off-error").textContent = "";
  $("#chat-memory-failed").hidden = !memory.error;
  chatSetText($("#chat-memory-error"), memory.error);
  $("#chat-memory-retry").disabled = Boolean(memory.loading);
  renderChatMemoryUndo(view);
  const offered = view ? chatMemoryOffered(view) : [];
  $("#chat-memory-offer").hidden = !offered.length;
  $("#chat-memory-candidates").replaceChildren(...offered.map(([item, candidate]) => chatMemoryOfferNode(item, candidate)));
  $("#chat-memory-items").replaceChildren(...chatMemoryItemNodes(view));
  const marked = view?.corrections ?? [];
  $("#chat-memory-marked").hidden = !marked.length;
  $("#chat-memory-corrections").replaceChildren(...marked.map(chatMemoryCorrectionNode));
  const forgotten = view?.forgotten ?? [];
  if (!forgotten.length) memory.shelf = false;
  const shelf = $("#chat-memory-forgotten-toggle");
  shelf.hidden = !forgotten.length;
  shelf.setAttribute("aria-expanded", String(memory.shelf));
  chatSetText(shelf, memory.shelf ? "Hide forgotten items" : `Show forgotten items (${forgotten.length})`);
  $("#chat-memory-forgotten").hidden = !memory.shelf;
  $("#chat-memory-forgotten-list").replaceChildren(...(memory.shelf ? forgotten.map((item) => chatMemoryItemNode(item)) : []));
  if (focused) chatMemoryFocus(focused, $("#chat-memory-h"), caret);
}

/** The line under the panel's title: how much it holds, and whether it is being updated or is
 * behind the conversation; while it is read the first time, that it is. */
function chatMemoryStatus(view, loading) {
  if (!view) return loading ? "Reading what this conversation remembers…" : "";
  const said = [];
  if (!view.light_model) said.push("Memory is off because no light model is selected on this agent.");
  const items = view.items?.length ?? 0;
  if (view.state === "kept" && (items || view.forgotten?.length)) {
    said.push(`${nOf(items, "item")}, ${Number(view.chars ?? 0).toLocaleString()} of ${Number(view.limit ?? 0).toLocaleString()} characters.`);
  }
  const behind = Number(view.behind?.turns ?? 0);
  if (view.updating) said.push("Updating from the latest answers…");
  else if (view.light_model && behind) {
    said.push(behind === 1 ? "The latest turn isn't taken in yet." : `The latest ${behind} turns aren't taken in yet.`);
  }
  return said.join(" ");
}

/** The items at hand, else what the panel says instead: that its memory can't be read, that the
 * owner forgot every item, or what fills it. */
function chatMemoryItemNodes(view) {
  if (!view) return [];
  const items = view.items ?? [];
  if (items.length) return items.map((item) => chatMemoryItemNode(item));
  let said;
  if (view.state === "corrupt") {
    said = `What it remembered can't be read${view.why ? ` (${view.why})` : ""}: the next update makes it again from this conversation.`;
  } else if (view.forgotten?.length) {
    said = "Nothing remembered now: you forgot every item. Show the forgotten items to restore one.";
  } else if (view.light_model) {
    said = "Nothing remembered yet. After each answer, the light model on this agent notes this conversation's goals, decisions, facts and steps here, each with the turns it comes from.";
  } else {
    return [];
  }
  return [el("li", { class: `chat-memory-empty small ${view.state === "corrupt" ? "warn-text" : "muted"}` }, ...wholeWords(said))];
}

// ---------- Settings › Chat and the panel's light model picker ----------
function initChatMemorySettings() {
  whenSettingsReady(() => {
    $("#chat-memory-model-change").addEventListener("click", openChatMemoryModel);
    $("#chat-memory-chars-change").addEventListener("click", openChatMemoryChars);
    $("#chat-memory-off").addEventListener("click", () => saveChatMemorySetting("off", { memory_model: null }));
    renderChatMemorySettings();
  });
  for (const kind of ["model", "chars"]) {
    const id = `#chat-memory-${kind}`;
    onDialogReady(`${id}-dialog`, () => {
      $(`${id}-cancel`).addEventListener("click", () => $(`${id}-dialog`).close());
      $(`${id}-form`).addEventListener("submit", (event) => {
        event.preventDefault();
        return kind === "model" ? submitChatMemoryModel() : submitChatMemoryChars();
      });
    });
  }
}

function renderChatMemorySettings() {
  if (settingsTemplate()) return; // initChatMemorySettings draws the latest values on first visit.
  const off = $("#chat-memory-off");
  if (!off) return;
  if (chatList.settings && typeof settingsHistoryWatch === "function") {
    settingsHistoryWatch("chat.memory_model", chatList.settings.memory_model);
    settingsHistoryWatch("chat.memory_chars", chatList.settings.memory_chars);
  }
  const change = $("#chat-memory-model-change");
  chatSetText($("#chat-memory-settings-error"), chatList.settingsError);
  change.disabled = $("#chat-memory-chars-change").disabled = !chatList.settings || chatList.memorySaving;
  if (off.hasAttribute("data-busy")) return;
  off.disabled = chatList.memorySaving;
  if (!chatList.settings?.memory_model && document.activeElement === off) change.focus();
  off.hidden = !chatList.settings?.memory_model;
  if (off.hidden) $("#chat-memory-off-error").textContent = "";
}

function chatMemoryModels(me) {
  const choices = [];
  for (const provider of me?.providers ?? []) {
    // An empty Copilot list means none are available, even with a configured default.
    if (provider === "copilot" && !me.offers?.copilot?.length) continue;
    const { models, defaultModel } = chatModelMenu(me, provider);
    // Claude and Codex list no models: with none configured, the choice is the provider's own
    // default, which has no name.
    if (!models.length && !me.offers?.[provider]?.length) models.push({ id: defaultModel ?? "" });
    for (const model of models) {
      choices.push({
        value: `${provider}:${model.id}`, text: `${modelOptionText(model) || "Default model"} (${providerLabel(provider)})`,
        light: /haiku|luna|flash|mini/i.test(`${model.id} ${model.name ?? ""}`),
      });
    }
  }
  return choices.sort((a, b) => Number(b.light) - Number(a.light));
}

async function fillChatMemoryModels(select, saved) {
  let me = state.me;
  const error = $("#chat-memory-model-error");
  const save = $("#chat-memory-model-save");
  error.textContent = "";
  // Join a list still loading at startup, or retry one that failed.
  if (me?.providers?.includes("copilot") && !me.offers?.copilot) {
    const loading = el("option", { value: "", text: "Listing models…", disabled: true });
    select.replaceChildren(loading);
    save.disabled = true;
    try {
      const answer = await api("/api/models");
      if (authLost || !select.contains(loading)) return;
      const copilot = (answer.listed?.copilot ?? []).filter((m) => !m.policy);
      me = { ...me, offers: { ...me.offers, copilot } };
      error.textContent = answer.errors?.copilot ?? "";
    } catch (err) {
      if (authLost || !select.contains(loading)) return;
      error.textContent = err.message;
    }
  }
  const choices = chatMemoryModels(me);
  const current = saved && choices.find((c) => sameModel(c.value, `${saved.provider}:${saved.model ?? ""}`));
  const options = choices.map(({ value, text }) => el("option", { value, text }));
  if (!current) options.unshift(el("option", {
    value: "", text: saved?.model ? `${saved.model} (unavailable)` : "Choose a model", disabled: true,
  }));
  select.replaceChildren(...options);
  select.value = current?.value ?? "";
  save.disabled = !choices.length;
  if (!choices.length && !error.textContent) error.textContent = "This agent lists no models. Check Settings › Models and providers.";
}

function openChatMemoryModel(event) {
  const dialog = prepareDialog("#chat-memory-model-dialog");
  const select = $("#chat-memory-model");
  const saved = event.currentTarget === $("#chat-memory-choose") ? null : chatList.settings?.memory_model;
  fillChatMemoryModels(select, saved);
  $("#chat-memory-all-labels").hidden = !saved || saved.labels != null;
  const allowed = saved?.labels ?? ["General", "unlabeled"];
  const checked = new Set(allowed.map((label) => label.toLowerCase()));
  const names = new Map();
  for (const label of ["General", "unlabeled", "Public", "Confidential", "Highly Confidential", ...allowed]) {
    names.set(label.toLowerCase(), label);
  }
  $("#chat-memory-labels").replaceChildren(...Array.from(names, ([key, label]) => el("label", { class: "check" },
    el("input", { type: "checkbox", value: label, checked: checked.has(key) }), label)));
  $("#chat-memory-other-labels").value = "";
  showChatMemoryDialog(dialog, select, event.currentTarget);
}

function submitChatMemoryModel() {
  const select = $("#chat-memory-model");
  if (!select.value) {
    $("#chat-memory-model-error").textContent = "Choose a model on this agent.";
    select.focus();
    return;
  }
  const [provider, ...name] = select.value.split(":");
  const model = name.join(":");
  const labels = [...$("#chat-memory-labels").querySelectorAll("input:checked")].map((n) => n.value);
  labels.push(...$("#chat-memory-other-labels").value.split(",").map((s) => s.trim()).filter(Boolean));
  return saveChatMemorySetting("model", {
    memory_model: { provider, ...(model ? { model } : {}), labels: [...new Set(labels)] },
  });
}

function openChatMemoryChars(event) {
  const dialog = prepareDialog("#chat-memory-chars-dialog");
  const input = $("#chat-memory-chars");
  const limits = chatList.limits;
  const min = limits?.memory_chars_min ?? 500;
  const max = limits?.memory_chars ?? 20000;
  const usual = limits?.memory_chars_default ?? 2000;
  input.min = String(min);
  input.max = String(max);
  input.value = String(chatList.settings.memory_chars ?? usual);
  input.removeAttribute("aria-invalid");
  $("#chat-memory-chars-hint").textContent = `From ${min.toLocaleString()} to ${max.toLocaleString()}. The default is ${usual.toLocaleString()}.`;
  $("#chat-memory-chars-error").textContent = "";
  showChatMemoryDialog(dialog, input, event.currentTarget);
}

function showChatMemoryDialog(dialog, field, opener) {
  dialog.addEventListener("close", () => {
    if (dialog.contains(document.activeElement) || focusLost()) {
      (opener.hidden ? $("#chat-memory-h") : opener).focus({ preventScroll: !opener.hidden });
    }
  }, { once: true });
  dialog.showModal();
  field.focus();
}

function submitChatMemoryChars() {
  const input = $("#chat-memory-chars");
  const chars = Number(input.value);
  if (!/^\d+$/.test(input.value) || chars < Number(input.min) || chars > Number(input.max)) {
    $("#chat-memory-chars-error").textContent = `Enter a whole number from ${Number(input.min).toLocaleString()} to ${Number(input.max).toLocaleString()}.`;
    input.setAttribute("aria-invalid", "true");
    input.focus();
    return;
  }
  input.removeAttribute("aria-invalid");
  return saveChatMemorySetting("chars", { memory_chars: chars });
}

async function saveChatMemorySetting(kind, body) {
  if (chatList.memorySaving) return;
  const id = `#chat-memory-${kind}`;
  const off = kind === "off" || kind === "panel-off";
  const dialog = off ? null : $(`${id}-dialog`);
  const button = $(off ? id : `${id}-save`);
  const error = $(`${id}-error`);
  error.textContent = "";
  chatList.memorySaving = true;
  const restore = markBusy(button, off ? "Turning off…" : "Saving…");
  const release = holdButtons([$("#chat-memory-choose"), $("#chat-memory-panel-off")]);
  renderChatMemorySettings();
  const revision = chatList.settingsRevision;
  let answer;
  try {
    answer = await api("/api/chat/settings", { method: "POST", body: JSON.stringify(body) });
    if (authLost) return;
    chatList.settingsError = "";
    // Saving the default over an unset limit is a change that the values shown don't tell.
    if (typeof settingsHistoryChanged === "function") settingsHistoryChanged();
    await chatSettingsSaved(revision, body, answer);
    if (authLost) return;
  } catch (err) {
    if (authLost) return;
    if (dialog && !dialog.open) toast(err.message, "error");
    else {
      error.textContent = err.message;
      if (dialog) $(id).focus();
    }
    return;
  } finally {
    restore();
    chatList.memorySaving = false;
    release();
    renderChatMemorySettings();
  }
  if (answer.deleted?.length) {
    chatRetentionDeleted(answer.deleted);
    renderChatList();
    loadChats();
  }
  dialog?.close();
  if (!settingsTemplate()) settingsRefresh();
  loadChatMemory();
  toast(off ? "Memory turned off" : kind === "model" ? "Light model saved" : "Memory size limit saved");
}

/** The item forgotten last, with Restore, said once (a polite status) each time it changes; gone
 * once it is restored, here or in another tab. */
function renderChatMemoryUndo(view) {
  const memory = chat.memory;
  if (memory.undo && view && !(view.forgotten ?? []).some((item) => item.id === memory.undo.item)) memory.undo = null;
  const undo = memory.undo;
  const busy = undo ? memory.busy.get(undo.item) === "restore" : false;
  const key = undo ? JSON.stringify([undo.item, undo.text, busy]) : "";
  if (key === memory.undoKey) return;
  memory.undoKey = key;
  const box = $("#chat-memory-undo");
  if (!undo) {
    box.replaceChildren();
    return;
  }
  box.replaceChildren(
    el("span", {}, ...wholeWords(`“${chatMemoryCut(undo.text)}” forgotten: no question takes it now.`)),
    el("button", {
      type: "button", class: "btn small", "data-focus": "undo", ...drawnBusy(busy), onclick: () => chatMemoryRestore(undo.item),
    }, busy ? "Restoring…" : "Restore"));
}

/** The items offered to keep at the end of a long conversation, each with why: those the panel
 * has at hand. */
function chatMemoryOffered(view) {
  const items = new Map((view.items ?? []).map((item) => [item.id, item]));
  return (view.candidates ?? []).filter((c) => items.has(c.item)).map((c) => [items.get(c.item), c]);
}

/** An item offered to keep: why (a correction the owner marked, or a step of a procedure), its kind
 * and words, and Keep this, which opens the form where the owner chooses where; offered, nothing is
 * kept. */
function chatMemoryOfferNode(item, candidate) {
  const memory = chat.memory;
  const id = item.id;
  const head = `chat-memory-offer-${id}`;
  const keeping = memory.keeping?.item === id && memory.keeping.where === "offer" ? memory.keeping : null;
  const node = el("li", { class: "chat-memory-item chat-memory-offered", "data-memory-offer": id },
    el("p", { class: "chat-memory-why", text: candidate.why === "correction" ? "A correction you marked" : "A step of a procedure" }),
    el("p", { class: "chat-memory-text", id: `${head}-t` },
      el("span", { class: "chat-memory-kind", text: `${chatMemoryKindName(item.kind)}: ` }), ...wholeWords(item.text)));
  if (keeping) {
    node.append(chatMemoryKeepForm(item, keeping, head));
    return node;
  }
  node.append(el("div", { class: "chat-memory-actions" }, el("button", {
    type: "button", class: "btn small", "data-icon": "save", "data-focus": `${id}:offer-keep`, "aria-describedby": `${head}-t`,
    onclick: () => chatMemoryStartKeep(id, "offer", candidate.to),
  }, "Keep this…")));
  return node;
}

/** An item: its kind and what was done to it, its words (or the form that edits them), the turns it
 * comes from, the Microsoft 365 labels of what it cites, its actions (Restore, once forgotten) and
 * why the last one failed, and Keep this's form while it is open on it. */
function chatMemoryItemNode(item) {
  const memory = chat.memory;
  const id = item.id;
  const head = `chat-memory-${id}`;
  const forgotten = item.status === "forgotten";
  const editing = !forgotten && memory.editing?.item === id ? memory.editing : null;
  const keeping = !forgotten && memory.keeping?.item === id && memory.keeping.where === "items" ? memory.keeping : null;
  const kept = item.by_owner?.kept?.at(-1);
  const node = el("li", { class: "chat-memory-item", "data-memory-item": id, "data-status": item.status ?? "active" },
    el("div", { class: "chat-memory-item-top" },
      el("span", { class: "chat-memory-kind", text: chatMemoryKindName(item.kind) }),
      item.status === "resolved" ? el("span", { class: "badge neutral", text: "Resolved" }) : null,
      item.pinned ? el("span", { class: "badge", text: "Pinned" }) : null,
      item.correction ? el("span", { class: "badge", text: "Correction", title: "It cites an answer you marked as a correction" }) : null,
      item.by_owner?.edited_ms ? el("span", { class: "badge neutral", text: "Edited", title: `You edited it ${stamp(item.by_owner.edited_ms)}` }) : null,
      kept ? el("span", { class: "badge ok", title: `You kept it ${stamp(kept.at_ms)}` }, ...wholeWords(`Kept in ${chatMemoryPlace(kept.topic)}`)) : null));
  if (editing) {
    node.append(chatMemoryEditForm(item, editing, head));
    return node;
  }
  node.append(el("p", { class: "chat-memory-text", id: `${head}-t` }, ...wholeWords(item.text)));
  const from = chatMemorySourcesNode(item);
  if (from) node.append(from);
  if (item.labels?.length) node.append(el("p", { class: "chat-memory-labels", text: chatMemoryLabelWords(item.labels) }));
  node.append(chatMemoryActions(item, head));
  node.append(el("p", { class: "form-error", id: `${head}-error`, role: "alert", text: memory.errors.get(id) ?? "" }));
  if (keeping) node.append(chatMemoryKeepForm(item, keeping, head));
  return node;
}

/** The turns item `item` comes from, each a link that shows it in the conversation: named by its
 * question's words where the page has read it, else by what the message is. A message the
 * conversation doesn't hold isn't linked. */
function chatMemorySourcesNode(item) {
  const links = [];
  const turns = new Set();
  for (const [at, cite] of (item.cites ?? []).entries()) {
    if (cite.seq == null) {
      links.push(el("span", { class: "muted", text: "a message this conversation doesn't hold" }));
      continue;
    }
    const turn = chatMemoryTurnOf(cite.id);
    if (turn && turns.has(turn)) continue;
    if (turn) turns.add(turn);
    links.push(el("button", {
      type: "button", class: "btn link", "data-focus": `${item.id}:cite-${at}`, title: "Show this turn in the conversation",
      onclick: () => chatMemoryShowTurn(cite),
    }, ...wholeWords(turn ? chatMemoryQuote(turn.task?.prompt) : chatMemoryEarlier(cite.role))));
  }
  if (!links.length) return null;
  if (links.length === 1) return el("p", { class: "chat-memory-from" }, "From ", links[0]);
  return el("div", { class: "chat-memory-from" }, el("p", { text: "From these turns:" }),
    el("ul", {}, ...links.map((link) => el("li", {}, link))));
}

/** An item's actions, each described by its words: Edit, Pin (Unpin), Forget and Keep this; once
 * forgotten, Restore. The one that runs says so. */
function chatMemoryActions(item, head) {
  const id = item.id;
  const busy = chat.memory.busy.get(id);
  const action = (name, text, onclick, more = {}) => el("button", {
    type: "button", class: "btn link", "data-focus": `${id}:${name}`, "aria-describedby": `${head}-t`,
    ...drawnBusy(busy), onclick, ...(more.attrs ?? {}),
  }, busy && busy === (more.busy ?? name) ? chatMemoryBusyWords(busy) : text);
  if (item.status === "forgotten") {
    return el("div", { class: "chat-memory-actions" }, action("restore", "Restore", () => chatMemoryRestore(id)));
  }
  return el("div", { class: "chat-memory-actions" },
    action("edit", "Edit", () => chatMemoryStartEdit(id)),
    action("pin", item.pinned ? "Unpin" : "Pin", () => chatMemoryPin(id, !item.pinned), {
      busy: item.pinned ? "unpin" : "pin", attrs: { "aria-pressed": String(Boolean(item.pinned)) },
    }),
    action("forget", "Forget", () => chatMemoryForget(id)),
    action("keep", "Keep this…", () => chatMemoryStartKeep(id, "items")));
}

/** A marked answer: a link to its turn, whether the next update still has to read it again, and
 * Unmark. */
function chatMemoryCorrectionNode(correction) {
  const memory = chat.memory;
  const answer = correction.answer;
  const turn = chatMemoryTurnOf(answer);
  const busy = memory.marking.get(answer);
  const error = memory.markErrors.get(answer) ?? "";
  return el("li", { class: "chat-memory-correction", "data-correction": answer },
    correction.seq == null ? el("span", { class: "muted", text: "An answer this conversation doesn't hold" })
      : el("button", {
        type: "button", class: "btn link", "data-focus": `${answer}:show`, title: "Show this turn in the conversation",
        onclick: () => chatMemoryShowTurn({ id: answer, seq: correction.seq, role: "answer" }),
      }, ...wholeWords(turn ? chatMemoryQuote(turn.task?.prompt) : chatMemoryEarlier("answer"))),
    el("span", {
      class: "muted small",
      text: correction.pending ? "The next update reads it again." : `Marked ${stamp(correction.at_ms)}, and read again.`,
    }),
    el("button", {
      type: "button", class: "btn link", "data-focus": `${answer}:unmark`, ...drawnBusy(busy),
      onclick: () => chatMemoryMarkCorrection(answer, false, `${answer}:unmark`),
    }, busy === "unmark" ? "Unmarking…" : "Unmark"),
    error ? el("p", { class: "form-error", role: "alert", text: error }) : null);
}

/** Sends a change to item `id` (`path` under it, `body`) while its row says what runs (`doing`):
 * the panel as the agent answers it, or null when refused, the error said under the item in the
 * agent's words. */
async function chatMemoryAct(id, doing, path, body) {
  const memory = chat.memory;
  const conversation = memory.for;
  if (!conversation || memory.busy.has(id)) return null;
  memory.busy.set(id, doing);
  memory.errors.delete(id);
  renderChatMemory();
  try {
    const panel = await api(`/api/chat/conversations/${encodeURIComponent(conversation)}/memory/items/${encodeURIComponent(id)}${path}`, {
      method: "POST", body: JSON.stringify(body),
    });
    if (authLost || memory.for !== conversation) return null;
    memory.panel = panel;
    return panel;
  } catch (err) {
    if (authLost || memory.for !== conversation) return null;
    memory.errors.set(id, err.message);
    return null;
  } finally {
    memory.busy.delete(id);
  }
}

/** Pins an item, which goes with each question to the responders that may see what it cites, or
 * unpins it. */
async function chatMemoryPin(id, pinned) {
  await chatMemoryAct(id, pinned ? "pin" : "unpin", "/pin", { pinned });
  chatMemoryShow();
  chatMemoryFocus(`${id}:pin`, $("#chat-memory-h"));
}

/** Forgets an item: no question takes it until it is restored, from the line that says so, or
 * from the forgotten items, where it stays. */
async function chatMemoryForget(id) {
  const text = chatMemoryItem(id)?.text ?? "";
  const panel = await chatMemoryAct(id, "forget", "/forget", { forgotten: true });
  if (panel) chat.memory.undo = { item: id, text };
  chatMemoryShow();
  chatMemoryFocus(panel ? "undo" : `${id}:forget`, $("#chat-memory-h"));
}

/** Restores a forgotten item as it was before. */
async function chatMemoryRestore(id) {
  const memory = chat.memory;
  const from = document.activeElement?.getAttribute?.("data-focus") ?? null;
  const panel = await chatMemoryAct(id, "restore", "/forget", { forgotten: false });
  if (panel && memory.undo?.item === id) memory.undo = null;
  chatMemoryShow();
  chatMemoryFocus(panel ? `${id}:forget` : from, $("#chat-memory-h"));
}

/** Edit: the item's words and kind in a form in its place, the words focused. */
function chatMemoryStartEdit(id) {
  const memory = chat.memory;
  const item = chatMemoryItem(id);
  if (!item || memory.busy.has(id)) return;
  memory.editing = { item: id, text: item.text, kind: item.kind, error: "", saving: false };
  memory.keeping = null;
  memory.errors.delete(id);
  renderChatMemory();
  const text = $(`#chat-memory-${id}-text`);
  text?.focus();
  text?.setSelectionRange?.(text.value.length, text.value.length);
}

function chatMemoryCancelEdit() {
  const memory = chat.memory;
  const id = memory.editing?.item;
  memory.editing = null;
  renderChatMemory();
  chatMemoryFocus(`${id}:edit`, $("#chat-memory-h"));
}

/** Saves the words (and kind) the owner gave an item: no later update changes them. A refusal
 * shows under the form, in the agent's words, keeping what was typed. */
async function chatMemorySaveEdit() {
  const memory = chat.memory;
  const editing = memory.editing;
  const conversation = memory.for;
  if (!editing || editing.saving || !conversation) return;
  const item = chatMemoryItem(editing.item);
  const id = editing.item;
  if (item && editing.text.trim() === item.text && editing.kind === item.kind) {
    chatMemoryCancelEdit();
    return;
  }
  editing.saving = true;
  editing.error = "";
  renderChatMemory();
  try {
    const body = { text: editing.text, ...(item && editing.kind !== item.kind ? { kind: editing.kind } : {}) };
    const panel = await api(`/api/chat/conversations/${encodeURIComponent(conversation)}/memory/items/${encodeURIComponent(id)}`, {
      method: "POST", body: JSON.stringify(body),
    });
    if (authLost || memory.for !== conversation) return;
    memory.panel = panel;
    if (memory.editing === editing) memory.editing = null;
    chatMemoryShow();
    chatMemoryFocus(`${id}:edit`, $("#chat-memory-h"));
  } catch (err) {
    if (authLost || memory.for !== conversation) return;
    editing.saving = false;
    editing.error = err.message;
    renderChatMemory();
    chatMemoryFocus(`${id}:text`);
  }
}

/** The form that edits an item in its place: What it says (Enter saves, Escape cancels), its kind,
 * the agent's refusal, Cancel and Save item. */
function chatMemoryEditForm(item, editing, head) {
  const id = item.id;
  const text = el("textarea", {
    id: `${head}-text`, rows: "3", maxlength: "500", "data-focus": `${id}:text`,
    "aria-describedby": `${head}-text-hint ${head}-form-error`,
  });
  text.value = editing.text;
  text.addEventListener("input", () => { editing.text = text.value; });
  text.addEventListener("keydown", (press) => {
    if (press.key !== "Enter" || press.isComposing) return;
    press.preventDefault();
    chatMemorySaveEdit();
  });
  const kind = el("select", { id: `${head}-kind`, "data-focus": `${id}:kind` },
    ...chatMemoryKinds().map((value) => el("option", { value, text: chatMemoryKindName(value) })));
  kind.value = editing.kind;
  kind.addEventListener("change", () => { editing.kind = kind.value; });
  const form = el("form", { class: "chat-memory-form" },
    el("div", { class: "chat-memory-field" },
      el("label", { for: `${head}-text` }, "What it says"),
      text,
      el("p", { class: "muted small", id: `${head}-text-hint`, text: "In your words, on one line: no later update changes them. Enter saves." })),
    el("div", { class: "chat-memory-field" },
      el("label", { for: `${head}-kind` }, "Kind"),
      kind),
    el("p", { class: "form-error", id: `${head}-form-error`, role: "alert", text: editing.error }),
    el("div", { class: "chat-memory-form-buttons" },
      el("button", {
        type: "button", class: "btn small", "data-focus": `${id}:cancel`, ...drawnBusy(editing.saving), onclick: chatMemoryCancelEdit,
      }, "Cancel"),
      el("button", {
        type: "submit", class: "btn small primary", "data-icon": "save", "data-focus": `${id}:save`, ...drawnBusy(editing.saving),
      }, editing.saving ? "Saving…" : "Save item")));
  form.addEventListener("submit", (submit) => {
    submit.preventDefault();
    chatMemorySaveEdit();
  });
  form.addEventListener("keydown", (press) => {
    if (press.key !== "Escape") return;
    press.preventDefault();
    press.stopPropagation();
    chatMemoryCancelEdit();
  });
  return form;
}

/** Keep this: the form under the item (`where`: in the items, or among those offered) where the
 * owner chooses where to keep it, a knowledge topic or their decisions, as offered (`suggested`).
 * An item from labeled Microsoft 365 content goes in a topic kept private, unless the owner says
 * otherwise: their decisions carry no label. */
function chatMemoryStartKeep(id, where, suggested = "topic") {
  const memory = chat.memory;
  const item = chatMemoryItem(id);
  if (!item) return;
  const labeled = Boolean(item.labels?.length);
  memory.keeping = {
    item: id, where, to: labeled || suggested !== "decisions" ? "topic" : "decisions", topic: "", private: labeled,
    error: "", saving: false,
  };
  memory.editing = null;
  renderChatMemory();
  chatMemoryFocus(`${id}:to-${memory.keeping.to}`);
}

function chatMemoryCancelKeep() {
  const memory = chat.memory;
  const keeping = memory.keeping;
  memory.keeping = null;
  renderChatMemory();
  if (keeping) chatMemoryFocus(`${keeping.item}:${keeping.where === "offer" ? "offer-keep" : "keep"}`, $("#chat-memory-h"));
}

/** Keeps the item where the form says, only now, on the owner's click: the agent writes it in the
 * topic (or as a decision) naming this conversation and the messages it cites. A refusal shows in
 * the form, in the agent's words, keeping what was chosen and typed. */
async function chatMemoryKeep() {
  const memory = chat.memory;
  const keeping = memory.keeping;
  const conversation = memory.for;
  if (!keeping || keeping.saving || !conversation) return;
  const id = keeping.item;
  const body = keeping.to === "decisions" ? { to: "decisions" }
    : { to: "topic", topic: keeping.topic.trim(), ...(keeping.private ? { scope: "private" } : {}) };
  keeping.saving = true;
  keeping.error = "";
  renderChatMemory();
  try {
    const answer = await api(`/api/chat/conversations/${encodeURIComponent(conversation)}/memory/items/${encodeURIComponent(id)}/keep`, {
      method: "POST", body: JSON.stringify(body),
    });
    if (authLost || memory.for !== conversation) return;
    const { kept, ...panel } = answer;
    memory.panel = panel;
    if (memory.keeping === keeping) memory.keeping = null;
    toast(`Kept in ${chatMemoryPlace(kept?.topic ?? body.topic ?? "owner-decisions")}`);
    chatMemoryShow();
    chatMemoryFocus(`${id}:keep`, $("#chat-memory-h"));
  } catch (err) {
    if (authLost || memory.for !== conversation) return;
    keeping.saving = false;
    keeping.error = err.message;
    renderChatMemory();
    chatMemoryFocus(keeping.to === "topic" ? `${id}:topic` : `${id}:to-decisions`);
  }
}

/** Keep this's form: Keep it in a knowledge topic (named, one of the owner's or a new one, kept
 * private if they say) or their decisions (not for labeled Microsoft 365 content, saying why),
 * what keeping it writes, the agent's refusal, Cancel, and the button that keeps it there. */
function chatMemoryKeepForm(item, keeping, head) {
  const id = item.id;
  const labeled = Boolean(item.labels?.length);
  const decisions = keeping.to === "decisions";
  const radio = (value, text, more = {}) => {
    const input = el("input", {
      type: "radio", name: `${head}-to`, value, id: `${head}-to-${value}`, "data-focus": `${id}:to-${value}`,
      disabled: Boolean(more.disabled), "aria-describedby": more.describedby,
    });
    input.checked = keeping.to === value;
    input.addEventListener("change", () => {
      if (!input.checked) return;
      keeping.to = value;
      keeping.error = "";
      renderChatMemory();
    });
    return el("label", { class: "check" }, input, el("span", { text }));
  };
  const topics = (state.knowledge ?? []).map((k) => k.name).filter((name) => name && name !== "owner-decisions");
  const topic = el("input", {
    type: "text", id: `${head}-topic`, list: `${head}-topics`, maxlength: "64", spellcheck: "false", autocomplete: "off",
    placeholder: "e.g. launch-notes…", "data-focus": `${id}:topic`, "aria-describedby": `${head}-topic-hint ${head}-keep-error`,
  });
  topic.value = keeping.topic;
  topic.addEventListener("input", () => { keeping.topic = topic.value; });
  const privately = el("input", {
    type: "checkbox", id: `${head}-private`, "data-focus": `${id}:private`, "aria-describedby": `${head}-private-hint`,
  });
  privately.checked = keeping.private;
  privately.addEventListener("change", () => { keeping.private = privately.checked; });
  const form = el("form", { class: "chat-memory-form chat-memory-keep" },
    el("fieldset", { class: "chat-memory-to" },
      el("legend", { text: "Keep it in" }),
      radio("topic", "A knowledge topic"),
      radio("decisions", "Your decisions", { disabled: labeled, describedby: labeled ? `${head}-to-why` : null }),
      labeled ? el("p", {
        class: "muted small", id: `${head}-to-why`,
        text: "Your decisions carry no sensitivity label: an item from labeled Microsoft 365 content goes in a topic, which carries its labels.",
      }) : null),
    decisions ? null : el("div", { class: "chat-memory-field" },
      el("label", { for: `${head}-topic` }, "Topic"),
      topic,
      el("datalist", { id: `${head}-topics` }, ...topics.map((name) => el("option", { value: name }))),
      el("p", { class: "muted small", id: `${head}-topic-hint` },
        ...wholeWords("One of yours gets a line saying it; a new one starts shared with your own peers. Letters, digits, '-', '_' or '.' only."))),
    decisions ? null : el("label", { class: "check" }, privately, el("span", { text: "Private to you" })),
    decisions ? null : el("p", { class: "muted small", id: `${head}-private-hint`, text: "No plan step gives the topic to a peer." }),
    el("p", { class: "muted small", text: "It names this conversation and the messages it comes from. Nothing is kept until you press Keep." }),
    el("p", { class: "form-error", id: `${head}-keep-error`, role: "alert", text: keeping.error }),
    el("div", { class: "chat-memory-form-buttons" },
      el("button", {
        type: "button", class: "btn small", "data-focus": `${id}:keep-cancel`, ...drawnBusy(keeping.saving), onclick: chatMemoryCancelKeep,
      }, "Cancel"),
      el("button", {
        type: "submit", class: "btn small primary", "data-icon": "save", "data-focus": `${id}:keep-save`, ...drawnBusy(keeping.saving),
      }, keeping.saving ? "Keeping…" : decisions ? "Keep as a decision" : "Keep in topic")));
  form.addEventListener("submit", (submit) => {
    submit.preventDefault();
    chatMemoryKeep();
  });
  form.addEventListener("keydown", (press) => {
    if (press.key !== "Escape") return;
    press.preventDefault();
    press.stopPropagation();
    chatMemoryCancelKeep();
  });
  return form;
}
