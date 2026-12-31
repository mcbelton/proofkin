// ---------- composer ----------
function availableProviders() {
  const set = new Set(state.me?.providers || []);
  for (const p of state.peers) for (const c of p.capabilities) set.add(c);
  return [...set];
}

function renderTaskOptions() {
  const providerSel = $("#provider");
  const targetSel = $("#target");
  const prevProvider = providerSel.value;
  const prevTarget = targetSel.value;
  const providers = availableProviders();
  providerSel.replaceChildren(...providers.map((p) => el("option", { value: p, text: providerLabel(p) })));
  if (providers.includes(prevProvider)) providerSel.value = prevProvider;

  const provider = providerSel.value;
  const targets = [];
  if (provider && state.me?.providers.includes(provider)) targets.push(["local", "This agent"]);
  const serving = state.peers.filter((p) => !p.availability?.standby && p.capabilities.includes(provider));
  if (serving.length > 1) targets.push(["auto", "Any peer"]);
  // A deployed factory agent says which release it runs: "fin-analyst (1.2.0)".
  const release = (p) => (!p.agent ? "" : p.agent.startsWith(`${p.name}@`) ? ` (${p.agent.slice(p.name.length + 1)})` : ` (${p.agent})`);
  for (const p of serving) targets.push([p.id, `${peerShown(p.name)}${release(p)}`, p.name]);
  // Squads with an online member that serves the provider: the task goes to the least busy.
  const squads = (state.squads ?? []).filter((s) => squadServing(s, provider).length)
    .map((s) => [`#${s.name}`, `#${s.name} · ${squadOnline(s)}`]);
  // A peer you show by another name has its real name in its tooltip (#1890).
  const option = ([v, label, real]) => el("option", { value: v, ...(real ? peerRealName(real) : {}), text: label });
  targetSel.replaceChildren(...targets.map(option),
    ...(squads.length ? [el("optgroup", { label: "Squads" }, ...squads.map(option))] : []));
  if ([...targets, ...squads].some(([v]) => v === prevTarget)) targetSel.value = prevTarget;
  renderShareOptions();
  renderModelOptions();
  updateComposer();
}

/** The connected members of `squad` that serve `provider`. */
function squadServing(squad, provider) {
  const names = new Set(squad.members.filter((m) => m.online).map((m) => m.name));
  return state.peers.filter((p) => names.has(p.name) && p.capabilities.includes(provider));
}

/** The squad the task form's Run on names, if it names one. */
function targetSquad() {
  const target = $("#target").value;
  return target.startsWith("#") ? (state.squads ?? []).find((s) => `#${s.name}` === target) : null;
}

const taskModelPicker = modelPicker("");

/** The agents a task to `target` may go to, as they say what they offer: this agent, a
 * peer, the connected peers that serve the provider (Any peer), or a squad's online
 * members that do. */
function targetAgents(target, provider) {
  if (target === "local") return state.me ? [state.me] : [];
  if (target === "auto") return state.peers.filter((p) => p.capabilities.includes(provider));
  const squad = targetSquad();
  if (squad) return squadServing(squad, provider);
  return state.peers.filter((p) => p.id === target);
}

function renderModelOptions() {
  const provider = $("#provider").value;
  const target = $("#target").value;
  taskModelPicker.render(target ? targetAgents(target, provider) : [], target ? provider : "", target === "local");
  $("#model-field").hidden = !target;
  $("#effort-field").hidden = !target;
}

function folderChoiceLabel(share, { details = false, lowerAccess = false } = {}) {
  const access = ACCESS_SHORT[share.access] ?? share.access;
  const parts = [lowerAccess ? access.toLowerCase() : access, share.repo];
  if (details) {
    if (share.worktrees) parts.push("worktrees");
    if (share.checks?.length) parts.push(`checks: ${share.checks.join(", ")}`);
    if (share.ci_checks?.length) parts.push(`its pull requests' CI also runs: ${share.ci_checks.join(", ")}`);
    if (share.mcp?.length) parts.push(`MCP: ${share.mcp.join(", ")}`);
  }
  return `${share.name} (${parts.filter(Boolean).join(", ")})`;
}

/** Folder picker for a peer target: the folders that peer shares with this agent; for
 * a squad, those its members that serve the provider share (the task goes to one that
 * shares the folder). */
function renderShareOptions() {
  const sel = $("#share");
  const prev = sel.value;
  const peer = state.peers.find((p) => p.id === $("#target").value);
  const squad = targetSquad();
  let shares = peer?.shares ?? [];
  if (squad) {
    const members = squadServing(squad, $("#provider").value);
    const names = [...new Set(members.flatMap((m) => m.shares.map((s) => s.name)))];
    shares = names.map((name) => {
      const n = members.filter((m) => m.shares.some((s) => s.name === name)).length;
      return { name, label: `${name} (${n} of ${members.length} member${members.length === 1 ? "" : "s"})` };
    });
  }
  $("#share-field").hidden = !(peer || squad) || !shares.length;
  sel.replaceChildren(...shares.map((s) =>
    el("option", { value: s.name, text: s.label ?? folderChoiceLabel(s, { lowerAccess: true }) })));
  if (shares.some((s) => s.name === prev)) sel.value = prev;
  renderMcpOptions();
  renderCheckOptions();
}

/** Checks of the chosen folder its peer's runtime runs after the model, as evidence.
 * A folder's own checks run its code, so they are offered only with full access. */
function renderCheckOptions() {
  const peer = state.peers.find((p) => p.id === $("#target").value);
  const share = (peer?.shares ?? []).find((s) => s.name === $("#share").value);
  const checks = $("#share-field").hidden || share?.access !== "full" ? [] : share?.checks ?? [];
  const checked = new Set(selectedChecks());
  $("#checks-field").hidden = !checks.length;
  $("#check-options").replaceChildren(...checks.map((name) =>
    el("label", { class: "mcp-chip", title: `${peer.name}'s runtime runs ${name} after the model: the task is proven only if it passes` },
      el("input", { type: "checkbox", value: name, checked: checked.has(name), onchange: syncAttempts }),
      el("span", { class: "mono", text: name }))));
  syncAttempts();
}

function selectedChecks() {
  if ($("#checks-field").hidden) return [];
  return [...$("#check-options").querySelectorAll("input:checked")].map((i) => i.value);
}

function syncAttempts() {
  $("#attempts-field").hidden = !selectedChecks().length;
}

/** MCP servers the chosen folder offers (Copilot and Claude tasks only), with what
 * their owner says each is for. */
function renderMcpOptions() {
  const peer = state.peers.find((p) => p.id === $("#target").value);
  const share = (peer?.shares ?? []).find((s) => s.name === $("#share").value);
  const servers = $("#share-field").hidden || $("#provider").value === "codex" ? [] : share?.mcp ?? [];
  const checked = new Set(selectedMcp());
  $("#mcp-field").hidden = !servers.length;
  $("#mcp-options").replaceChildren(...servers.map((name) => {
    const about = share?.mcp_about?.[name];
    return el("label", { class: "mcp-chip", title: about ? `${name}: ${about}` : `MCP server ${name}` },
      el("input", { type: "checkbox", value: name, checked: checked.has(name) }),
      el("span", { class: "mono", text: name }),
      about ? el("span", { class: "about", text: about }) : null);
  }));
}

function selectedMcp() {
  if ($("#mcp-field").hidden) return [];
  return [...$("#mcp-options").querySelectorAll("input:checked")].map((i) => i.value);
}

const PLAN_EXAMPLE = "fix @alice:app skill=implement-change verify=test claims=C-1 Make the parser accept empty input";

let composerBusy = false;

/** A peer mentioned in prose, not in code or in an address. Use the same names and
 * punctuation as the Markdown chips. An ordinary mention doesn't reroute a message. */
function questionPeer(text) {
  const prose = text.replace(/<[^<>\s@]+@[^<>\s@]+>/g, " ");
  for (const match of prose.matchAll(MD_REFS)) {
    let name = match.groups.name;
    while (name) {
      const peer = state.trusted.find((p) => p.name === name) ?? state.peers.find((p) => p.name === name);
      if (peer && planText.mentionAt(prose, match.index + match[0].length)) return peer;
      if (!/[._-]$/.test(name)) break;
      name = name.slice(0, -1);
    }
  }
  return null;
}

function wireChatPeople() {
  if (typeof planSuggest === "undefined" || typeof planText === "undefined") return;
  const input = $("#chat-input");
  const responder = $("#chat-responder");
  const picks = new Map();
  let pending = 0;
  const asking = () => state.mode === "chat" && chat.active === "ask" && !authLost;
  const own = (target) => target?.target === "local" || target?.workiq === true;
  const allowed = () => asking() && !composerBusy && workiqPeopleAvailable()
    && own(chatAskTargets().get(responder.value)) && !questionPeer(input.value);
  planSuggest.on(input, true, null, { people: {
    allowed, account: () => workiq.user, search: searchWorkiqPeople,
    pick({ label, address }) {
      // Keep only the pick for this draft (including undo), not the search or title.
      // Match the address even after edits to the name or brackets, never part of
      // another address like joana@example.org or o'ana@example.org for ana@example.org.
      // An apostrophe that only quotes the address or follows it ('s) isn't part of it.
      const mail = address.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const token = new RegExp(` ?<${mail}>|(?<![\\p{L}\\p{N}_.+%-]'?)${mail}(?![\\p{L}\\p{N}_-]|\\.[\\p{L}\\p{N}_])`, "giu");
      picks.set(address.toLowerCase(), { name: label, address, token });
    },
  } });

  function picked(text = input.value) {
    return [...picks.values()].filter(({ token }) => text.search(token) >= 0);
  }

  let hold;
  let localChoice;
  function destination(targets) {
    const selected = targets.get(responder.value);
    if (selected && !own(selected)) return { key: responder.value, name: selected.name };
    const peer = questionPeer(input.value);
    if (!peer || (localChoice && own(selected))) return null;
    const key = [...targets].find(([, t]) => t.target === peer.id)?.[0];
    return { key, name: peerShown(peer.name) };
  }

  function resolve(here, button) {
    // Recheck the destination: a live change can replace the choices.
    if (!asking() || composerBusy || !sync() || !button.isConnected) return;
    const targets = chatAskTargets();
    const key = here ? hold.local : hold.key;
    if (!here) {
      let draft = input.value;
      for (const { token } of picked()) draft = draft.replace(token, "");
      input.value = draft;
      sizeChatQuestion(input);
    }
    localChoice = here ? { key, text: input.value } : null;
    responder.value = key ?? "";
    showChatContext();
    updateChatAudience();
    syncComposerImages();
    input.focus();
    if (!targets.has(key)) return responder.focus();
    // Removing addresses can re-enable the shared-notes lookup. Wait for its new preview.
    if (chat.lookup && !chat.lookup.result) {
      const draft = input.value;
      const thread = chat.thread;
      chat.lookup.onReady = () => {
        if (asking() && chat.thread === thread && responder.value === key && input.value === draft) return submitComposer();
      };
    } else return submitComposer();
  }

  function sync(sending = false) {
    if (authLost) picks.clear();
    planSuggest.refreshPeople(input);
    const people = asking() ? picked() : [];
    mdPreview.people(input, allowed(), people);
    if (localChoice && (!people.length || responder.value !== localChoice.key || input.value !== localChoice.text)) {
      localChoice = null;
    }
    const targets = people.length ? chatAskTargets() : null;
    const peer = targets && destination(targets);
    if (!peer) {
      if (hold) {
        hold.node.replaceChildren();
        hold.node.hidden = true;
        mdPreview.describe(input, hold.node.id, false);
        input.removeAttribute("aria-invalid");
        hold = null;
      }
      return false;
    }
    const local = targets.get(responder.value)?.target === "local" ? responder.value
      : [...targets].find(([, t]) => own(t))?.[0];
    if (!hold || hold.name !== peer.name || hold.key !== peer.key || hold.local !== local) {
      let node = $("#chat-address-hold");
      if (!node) {
        node = el("div", { id: "chat-address-hold", class: "form-error", role: "alert" });
        $("#composer").append(node);
      }
      const remove = el("button", { type: "button", class: "btn small", onclick: (e) => resolve(false, e.currentTarget) },
        peer.key ? `Remove addresses and ask ${peer.name}` : "Remove addresses");
      const who = targets.get(local)?.workiq ? targets.get(local).name : "this agent";
      const here = el("button", { type: "button", class: "btn small", onclick: (e) => resolve(true, e.currentTarget) },
        `Ask ${who} instead`);
      node.hidden = false;
      node.replaceChildren(`Not sent. The addresses you picked would go to ${peer.name}. `, remove, " ", here);
      hold = { ...peer, local, node, remove };
      mdPreview.describe(input, node.id, true);
      input.setAttribute("aria-invalid", "true");
    }
    if (sending) hold.remove.focus();
    return true;
  }

  chat.people = {
    sync, picked,
    // Microsoft 365 clears the box immediately but can restore the question on failure.
    // A second send in the meantime must not forget the first question's picks.
    sending() {
      pending++;
      return () => {
        pending--;
        chat.people.sent();
      };
    },
    sent() {
      if (pending || !picks.size) return;
      const draft = chat.active === "ask" ? input.value : chat.drafts.get("ask") ?? "";
      const drafts = [draft, ...Array.from(chat.quotedDrafts.values(), (d) => d.draft)];
      const kept = new Set(drafts.flatMap(picked));
      for (const [key, person] of picks) if (!kept.has(person)) picks.delete(key);
    },
  };
  mdPreview.attach(input, {}).onValue = () => sync();
}

function wireComposerFrame() {
  wireChatPeople();
  const split = $("#composer-split");
  const reset = () => setLayout({ ...paneLayout, composer: { ...paneLayout.composer, height: null } });
  split.addEventListener("dblclick", reset);
  split.addEventListener("keydown", (e) => {
    if (e.key === "Enter") reset();
  });

  // Move the switches once, after both Markdown boxes have been wired. Live updates
  // mustn't detach the focused control or lose a preview's selection.
  for (const mode of ["chat", "develop"]) {
    const box = mdPreview.boxOf($(`#${mode}-input`));
    const bar = box.querySelector(".md-switch-bar");
    bar.classList.add(`${mode}-markdown`);
    $("#composer .composer-footer").prepend(bar);
    $("#chat-help").append(box.querySelector(".md-hint"));
  }
  if (globalThis.CSS?.supports?.("field-sizing", "content")) return;
  for (const input of document.querySelectorAll(".composer-card textarea")) {
    const resize = () => {
      if (input.id !== "composer-input" || state.mode !== "plan") sizeChatQuestion(input);
    };
    input.addEventListener("input", resize);
    let width = 0;
    new ResizeObserver(([entry]) => {
      if (entry.contentRect.width === width) return;
      width = entry.contentRect.width;
      if (width) resize();
    }).observe(input);
  }
}

/** Wires the message box's mode switch (Chat, Run task, Plan, Develop) as a radio group: the
 * mode chosen, by a click or the arrow keys, is the one checked and the switch's one tab stop.
 * Only the switch's own radios: the box carries its mode in data-mode, for its layout, and its
 * form role allows no aria-checked (#1676); the factory's Form and JSON are a switch of their
 * own. */
function wireModeSwitch() {
  const modes = $(".segmented");
  const radios = () => modes.querySelectorAll('[role="radio"]');
  radioGroup(modes, (btn, viaKeyboard) => {
    setComposerMode(btn.dataset.mode);
    // Keyboard users stay in the switch (arrow keys); mouse users go straight to typing.
    if (!viaKeyboard) {
      $(state.mode === "chat" ? "#chat-input" : state.mode === "develop" ? "#develop-input" : "#composer-input").focus();
    }
    if (state.mode === "develop") developShown();
  });
  for (const b of radios()) b.tabIndex = b.dataset.mode === state.mode ? 0 : -1;
}

/** Puts the message box in `mode` (chat, task, plan or develop), as its switch does: that mode's
 * radio checked and the switch's one tab stop, and the box drawn for it. */
function setComposerMode(mode) {
  const wasPlan = state.mode === "plan";
  state.mode = mode;
  for (const b of $(".segmented").querySelectorAll('[role="radio"]')) {
    b.setAttribute("aria-checked", String(b.dataset.mode === mode));
    b.tabIndex = b.dataset.mode === mode ? 0 : -1;
  }
  renderTaskOptions();
  if (wasPlan !== (mode === "plan")) schedulePlanCheck();
}

function updateComposer() {
  const chatting = state.mode === "chat";
  const asking = chatting && chat.active === "ask";
  const task = state.mode === "task";
  const plan = state.mode === "plan";
  const developing = state.mode === "develop";
  const input = $("#composer-input");
  input.hidden = chatting || developing;
  $("#composer-label").hidden = chatting || developing;
  $("#chat-label").hidden = !chatting;
  $("#chat-label").textContent = asking ? "Question" : "Message";
  const chatInput = $("#chat-input");
  if (!asking) chat.people?.sync();
  mdPreview.boxOf(chatInput).hidden = !chatting;
  chatInput.readOnly = composerBusy;
  chatInput.placeholder = asking ? "Write a question…"
    : chat.active === "all" ? "Message all connected peers…" : "Write a private message…";
  $("#chat-options").hidden = !chatting || authLost;
  // The kept conversations beside the chat (#1744), and the chat's feeds unless Develop's show.
  $("#chat-list").hidden = !chatting || authLost;
  $("#chat-view").hidden = developing;
  $("#chat-ask").hidden = !asking;
  $("#chat-lookup-options").hidden = !asking || authLost;
  if (!asking || authLost) {
    clearChatLookup();
    showChatContext();
    $("#ask-feed").hidden = true;
  }
  $("#chat-error").hidden = !chatting;
  $("#chat-conversation").disabled = composerBusy || authLost;
  const showPrivate = chatting && !asking && chat.active !== "all" && !authLost;
  const showing = !$("#private-feed").hidden;
  $("#private-feed").hidden = !showPrivate;
  $("#feed").hidden = showPrivate || !$("#ask-feed").hidden || developing;
  if (showPrivate && !showing) renderPrivateFeed(true);
  if (!showPrivate && showing) $("#feed").scrollTop = $("#feed").scrollHeight;
  // What the Ask conversation shown remembers, beside it (ui/app/23-chat-memory.js).
  renderChatMemory();
  // The Develop tab's pane, conversation and text box (ui/develop.js), and why it can't send.
  const developWhy = developComposer(developing);
  for (const button of document.querySelectorAll("[data-mode]")) button.disabled = composerBusy || authLost;
  const noProviders = task && !availableProviders().length;
  $("#task-opts").hidden = !task;
  $("#playbook-opts").hidden = !plan;
  // The playbooks and skills a plan's options draw are read as they first show (#3182).
  if (plan && typeof readsShown === "function") readsShown();
  const form = $("#composer");
  const changedMode = form.dataset.mode !== state.mode;
  if (changedMode) {
    form.querySelector(".composer-help-text:popover-open")?.hidePopover();
    form.dataset.mode = state.mode;
  }
  if (!plan) $("#plan-problems").hidden = true;
  renderPlanExplain();
  if (plan) input.rows = 6;
  else if (task && (changedMode || !input.value)) {
    input.rows = 1;
    if (input.value) sizeChatQuestion(input);
  }
  if (developing && !$("#develop-input").value) $("#develop-input").rows = 1;
  // A plan is colored as it is typed; a task prompt is plain text.
  planLayer()?.on(input, plan);
  // So are suggestions after @ and # (who runs a step).
  planSuggestions()?.on(input, plan, PLAN_SUGGEST_SOURCES);
  showPlanHint(input, $("#composer-plan-hint"), plan);
  input.placeholder = plan
    ? `Start from a playbook, or write a plan: claim lines, then one step per line, e.g.\nclaim: C-1 The parser handles empty input\n${PLAN_EXAMPLE}`
    : noProviders
      ? "No provider here yet: connect a peer that runs one, or create a digital worker (it runs on your own sign-ins)"
      : "Describe the task…";
  $("#composer-label").textContent = plan ? "Plan" : "Task prompt";
  if (!asking) {
    const send = $("#send-btn");
    send.querySelector("span").textContent = plan ? "Run plan" : task ? "Run"
      : composerBusy ? "Sending…" : "Send";
    setButtonBusy(send, composerBusy,
      authLost || noProviders || (task && !$("#target").value) || Boolean(developWhy));
  }
  if (chatting) {
    renderChatPicker();
    renderChatRecipients();
    updateChatAudience();
    if (!chatInput.value && chatInput.rows !== 1) chatInput.rows = 1;
  }
  $("#composer-hint").textContent = plan
    ? "Ctrl+Enter to run · claims are proven only by checks peers run (verify=) or a sign-off (approve) · the run is saved under Evidence runs"
    : "Enter to send · Shift+Enter for a new line";
  syncComposerImages();
  planTrack.sync();
}

/** The composer's images (#1401), for Run task, Plan, Develop and Chat's Ask an agent, and what
 * else is attached (#1840): made the first time, in place of #composer-images, with its + button
 * in the footer; null on a page without it. */
function composerImages() {
  if (composerImages.box) return composerImages.box;
  const slot = $("#composer-images");
  if (!slot) return null;
  const box = imageAttacher("composer-images", { attach: true });
  slot.replaceWith(box.node);
  $("#composer .composer-footer").prepend(box.plus);
  $("#chat-help").append(box.node.querySelector(".image-attach-bar"), $("#composer-images-note"));
  for (const id of ["#chat-input", "#develop-input", "#composer-input"]) box.watch($(id));
  box.dropOn($("#composer"));
  box.onSend(() => submitComposer());
  // A change of provider, peer or model may change whether the images can go.
  $("#composer").addEventListener("change", syncComposerImages);
  composerImages.box = box;
  return box;
}

/** Shows the composer's images where its message goes to a model, and asks whether the chosen
 * provider and model take them. */
function syncComposerImages() {
  const box = composerImages();
  if (!box) return;
  const asking = state.mode === "chat" && chat.active === "ask";
  const on = !authLost && (asking || ["task", "plan", "develop"].includes(state.mode));
  box.show(on);
  box.disable(composerBusy);
  box.note(state.mode === "plan" ? "They are kept with the plan and go to each step a model runs." : "");
  box.attachable(composerAttachable(asking));
  if (on) box.ask(composerImagesQuery());
}

/** Why the composer's message takes nothing but images now ("" when it takes documents,
 * knowledge topics and links too): Run plan, and a Microsoft 365 responder. */
function composerAttachable(asking) {
  if (state.mode === "plan") return "Run plan takes images only";
  if (asking && chatAskTargets().get($("#chat-responder").value)?.workiq) return "Microsoft 365 responders take no attachments";
  return "";
}

/** What GET /api/images/takes is asked for the composer's choice now: where the task, the
 * question or the lead's turn goes, with its provider and model; an answer known without
 * asking; or null when the agent decides as the message is sent (a plan's steps). */
function composerImagesQuery() {
  const query = (params) => Object.entries(params).filter(([, v]) => v)
    .map(([k, v]) => `${k}=${encodeURIComponent(v)}`).join("&");
  if (state.mode === "task") {
    const target = $("#target").value;
    const provider = $("#provider").value;
    return target && provider ? query({ target, provider, model: taskModelPicker.selected().model }) : null;
  }
  if (state.mode === "chat") {
    const chosen = chatAskTargets().get($("#chat-responder").value);
    if (!chosen) return null;
    if (chosen.workiq) return { takes: false, reason: "a Microsoft 365 responder takes no images" };
    return query({ target: chosen.target, provider: chosen.provider, model: $("#chat-model").value });
  }
  if (state.mode === "develop") return developImagesQuery(query);
  return null;
}

/** The images that go with the composer's message in `box` (its image box, if the page made
 * one), or null when it mustn't be sent: the chosen provider or model doesn't take them (the box
 * says so, with Send without images). */
function composerImagesToSend(box) {
  if (!box?.shown()) return [];
  if (box.blocked()) {
    box.point();
    return null;
  }
  return box.payload();
}

/** Sets `button`, whose busy state its own code keeps (the composer's Send, #2670): busy, it
 * stays enabled and focusable, aria-disabled, and its code does nothing with it; disabled only
 * while it can't act at all, `off` (signed out, no one to send to, nothing to save). */
function setButtonBusy(button, busy, off) {
  button.disabled = !busy && Boolean(off);
  if (busy) {
    button.setAttribute("aria-disabled", "true");
    button.setAttribute("data-busy", "");
  } else {
    button.removeAttribute("aria-disabled");
    button.removeAttribute("data-busy");
  }
}

/** The id a public or private chat message `text` to `to` goes with (send_id): the one it went
 * with before when it is sent again, as after a send that failed but may have reached the agent,
 * so that it goes once; else a new one. */
function chatMessageSendId(text, to) {
  if (chat.unsentMessage?.text !== text || chat.unsentMessage?.to !== to) {
    chat.unsentMessage = { text, to, id: chatUlid() };
  }
  return chat.unsentMessage.id;
}

async function submitComposer(e) {
  e?.preventDefault();
  const chatting = state.mode === "chat";
  const developing = state.mode === "develop";
  const input = $(chatting ? "#chat-input" : developing ? "#develop-input" : "#composer-input");
  const text = input.value.trim();
  const send = $("#send-btn");
  if (chatting && chat.active === "ask" && chat.people?.sync(true)) return;
  if (!text || composerBusy || buttonBusy(send) || send.disabled) return;
  // An existing issue chosen without its number: the choice asks for it.
  if (state.mode === "plan" && !planTrack.ready()) return;
  const audience = chat.active;
  const asking = chatting && audience === "ask";
  const chosen = asking && chatAskTargets().get($("#chat-responder").value);
  if (asking && !chosen) return;
  const quotes = asking ? chatQuestionQuotes(input) : [];
  const quote = quotes[0];
  if (quotes.some((q) => q.message !== quote.message)) return;
  const pickedPeople = asking && Boolean(chat.people?.picked().length);
  const lookupContext = asking && !chosen.workiq && !quote?.m365 && !pickedPeople && $("#chat-lookup").checked;
  const preview = chat.lookup;
  if (lookupContext && (!preview?.result || preview.target !== chosen.target || preview.prompt !== text)) return;
  const privateMessage = chatting && !asking && audience !== "all" ? privateChatAudience() : null;
  if (privateMessage && !privateMessage.canSend) return;
  // Its images, with a message a model answers (in the box updateComposer shows): none when the
  // chosen model can't take them.
  const imageBox = composerImages.box;
  const images = composerImagesToSend(imageBox);
  if (!images) return;
  const withImages = images.length ? { images } : {};
  // What else is attached (#1840), where the message takes it.
  if (imageBox?.shown() && imageBox.attachBlocked()) {
    imageBox.pointAttachments();
    return;
  }
  const attachments = imageBox?.shown() ? imageBox.attachments() : null;
  const withAttachments = attachments ? { attachments } : {};
  // Keep a quoted question in the box until the agent has checked its source, even for Work IQ.
  if (chosen?.workiq && !quote) {
    // The question shows at once and the box clears; the ask runs as a task.
    const settled = chat.people?.sending();
    askWorkiq(chosen, text, input).finally(settled);
    imageBox?.sent();
    return;
  }
  let refused = false;
  let askedIn = null;
  // The plan it starts, as the agent answered (Run plan in the plan editor shows it in Tasks).
  let started = null;
  composerBusy = true;
  updateComposer();
  try {
    if (chatting) {
      $("#chat-error").textContent = "";
      if (audience === "ask") {
        const { target, provider } = chosen;
        const thread = chat.thread;
        askedIn = thread;
        const responder = $("#chat-responder").value;
        if (chatQuoteNeedsConfirmation(chosen, quote)) {
          const agreed = await confirmDialog({
            title: `Send the quote to ${chosen.name}?`,
            body: `${chosen.name} isn't your own peer. Your question includes ${chatMemoryLabelWords(quote.labels)}. You can't take it back once sent.`,
            confirm: `Send to ${chosen.name}`, irreversible: true,
          });
          if (!agreed || authLost || chat.thread !== thread || chat.active !== "ask" || state.mode !== "chat"
              || $("#chat-responder").value !== responder || input.value.trim() !== text) return;
        }
        showChatContext();
        // Its id, made when it is written: sent again (a retry), the agent asks it once (#2064).
        const question = chatQuestionId(thread, text, responder, quote?.message);
        const body = {
          target, prompt: text,
          ...(pickedPeople ? { picked_people: true } : {}),
          ...(quote ? { quote: { message: quote.message } } : {}),
          ...(chosen.workiq ? {} : {
            provider,
            model: $("#chat-model").value || null,
            effort: $("#chat-effort").value || null,
            lookup_context: lookupContext,
            ...(lookupContext ? { context_peers: preview.result.peers } : {}),
            ...withImages,
            ...withAttachments,
          }),
          question_id: question,
          // Which earlier turns go along is separate from the quote in the question.
          ...(thread.id === null ? {} : { conversation: thread.id }),
        };
        let reply;
        try {
          reply = await api("/api/chat/ask", { method: "POST", body: JSON.stringify(body) });
        } catch (err) {
          if (quote && err.status >= 400 && err.status < 500 && err.body?.code === "quote_withheld") {
            offerWithoutQuote(err, quotes, thread, responder);
            return;
          }
          const sent = chatSentAlready(err);
          if (!sent) throw err;
          // Sent already, by a retry or another tab: it shows once, where the agent kept it.
          if (quote) clearSentQuestion(input, thread, text);
          else input.value = "";
          chat.people?.sent();
          imageBox?.sent();
          chatAskedAlready(thread, sent);
          return;
        }
        if (thread.unsent?.id === question) thread.unsent = null;
        const { context, conversation, archived_conversation: archived, ...task } = reply;
        if (!authLost && !state.tasks.some((existing) => existing.id === task.id)) upsertTask(task);
        if (!authLost && state.mode === "chat" && chat.active === "ask") showChatContext(context);
        // The question shows in its conversation, and its answer as it comes.
        if (!authLost && thread === chat.thread) askAsked(thread, task, chosen, conversation, archived, question);
      } else if (audience === "all") {
        const sendId = chatMessageSendId(text, "all");
        const res = await api("/api/chat", { method: "POST", body: JSON.stringify({ text, send_id: sendId }) });
        if (chat.unsentMessage?.id === sendId) chat.unsentMessage = null;
        if (res.sent === 0) $("#chat-error").textContent = "No peers were connected, so nobody received the message.";
      } else {
        const sendId = chatMessageSendId(text, chatKey(privateMessage.recipients));
        const res = await api(PRIVATE_CHAT, {
          method: "POST", body: JSON.stringify({ text, recipients: privateMessage.recipients, send_id: sendId }),
        });
        if (chat.unsentMessage?.id === sendId) chat.unsentMessage = null;
        rememberPrivate([res.item]);
        if (audience === "new" && !authLost) {
          input.value = "";
          chat.selected.clear();
          // Its members' conversation, as the agent kept it: the one it went on in, or a new one.
          chooseChat(chatKey(res.item.members), res.item.conversation ?? null);
          return;
        }
      }
    } else if (developing) {
      await developSend(text, images, attachments);
    } else if (state.mode === "plan") {
      if (!(await checkPlan(text))) {
        toast("Fix the plan's errors first (listed under the plan)", "error");
        return;
      }
      // The images are kept with the plan, and each step a model runs carries them all.
      const steps = images.length
        ? { step_images: Object.fromEntries(planText.modelSteps(text).map((s) => [s.id, images.map((_, at) => ({ request: at }))])) }
        : {};
      const res = await api("/api/plans", { method: "POST", body: JSON.stringify({ text, ...withImages, ...steps }) });
      started = res;
      const n = Object.keys(res.steps).length;
      toast(`Plan started: ${n} step${n === 1 ? "" : "s"}`);
      $("#plan-problems").hidden = true;
      state.playbook = null;
      // Run, the plan editor no longer keeps it as unsaved.
      planDraftDone(text);
    } else {
      const checks = selectedChecks();
      const task = await api("/api/tasks", {
        method: "POST",
        body: JSON.stringify({
          provider: $("#provider").value,
          target: $("#target").value,
          share: $("#share-field").hidden ? null : $("#share").value,
          mcp: selectedMcp(),
          checks,
          attempts: checks.length ? Number($("#attempts").value) : null,
          ...taskModelPicker.selected(),
          prompt: text,
          ...withImages,
          ...withAttachments,
        }),
      });
      upsertTask(task);
      toast(checks.length
        ? `Task #${task.id} started on ${task.target}; it is proven only if ${checks.join(", ")} pass${checks.length === 1 ? "es" : ""}`
        : `Task #${task.id} started on ${task.target}`);
    }
    if (quote) clearSentQuestion(input, askedIn, text);
    else input.value = "";
    if (asking) chat.people?.sent();
    imageBox?.sent();
  } catch (err) {
    // Images the agent refused: the box says so in its words, with Send without images.
    refused = Boolean(imageBox?.failed(err));
    if (refused) return;
    if (chatting) showRequestError($("#chat-error"), err);
    else if (developing) showRequestError($("#develop-error"), err);
    else toast(err.message, isRestarting(err) ? "" : "error");
  } finally {
    composerBusy = false;
    updateComposer();
    if (refused) imageBox.point();
    else if (!authLost) input.focus();
  }
  return started;
}

// ---------- allowlist ----------
const ACCESS_SHORT = { "read-only": "Read only", "workspace-write": "Edit files", full: "Full" };

function syncDelegateFields() {
  const on = $("#add-delegate").checked;
  $("#rate-field").hidden = !on;
  $("#access-field").hidden = !on;
  $("#shares-field").hidden = !on;
  const chosen = $("#add-access").value;
  // Full access for another person's peer needs an explicit choice (#1211).
  $("#shell-field").hidden = !(on && chosen === "full" && $("#add-other").checked);
  // Only another person's peer can go without this machine's readings (#1214).
  $("#readings-field").hidden = !$("#add-other").checked;
  const hint = [];
  if (chosen === "full") {
    hint.push("Shell commands run in an OS sandbox: writes only in the folder, no network.");
  }
  hint.push("Their tasks run only in the folders you tick below; files outside them and credential files (.env, keys, .ssh…) are always refused.");
  $("#access-hint").textContent = hint.join(" ");
}

/** A Microsoft 365 grant's labels and Work IQ tools show while its checkbox is ticked. */
function syncM365Fields() {
  $("#m365-grant-fields").hidden = !$("#add-m365").checked;
}

/** Adding a peer, its defaults follow whose machine it is: least privilege for another person's. */
function syncOtherPerson() {
  if (!grantPeer) {
    const other = $("#add-other").checked;
    $("#add-access").value = other ? "workspace-write" : "read-only";
    $("#add-rate").value = other ? 5 : 20;
  }
  syncDelegateFields();
}

/** A peer is one of yours or another person's, not both: ticking one unticks the other. */
function syncOwnOrOther(e) {
  const own = $("#add-own");
  const other = $("#add-other");
  if (e.currentTarget === own && own.checked && other.checked) {
    other.checked = false;
    syncOtherPerson();
  } else if (e.currentTarget === other && other.checked) {
    own.checked = false;
  }
}

/** Ticks the folders in `selected` (default: the data folder). */
function renderShareChecks(selected = ["data"]) {
  const box = $("#add-shares");
  box.replaceChildren(...(state.me?.shares ?? []).map((s) =>
    el("label", { class: "check" },
      el("input", { type: "checkbox", value: s.name, checked: selected.includes(s.name) || undefined }),
      el("span", {}, el("strong", { text: s.name }), ` · at most ${(ACCESS_SHORT[s.max_access] ?? s.max_access).toLowerCase()} · `,
        el("span", { class: "mono", text: s.path })))));
}

// The allowlisted peer the dialog changes (null: it adds one), and what opened it.
let grantPeer = null;
let grantOpener = null;

/** The dialog adds a peer (`peer` null) or changes what `peer` may do. */
function setAddMode(peer) {
  grantPeer = peer;
  $("#add-h").textContent = peer ? `Change what ${peerShown(peer.name)} may do` : "Add a peer to the allowlist";
  $("#add-intro").hidden = !!peer;
  $("#grant-intro").hidden = !peer;
  $("#grant-intro").textContent = peer
    ? `${peerShown(peer.name)} stays ${peer.connected ? "connected" : "on the allowlist"}, and the change applies at once.`
    : "";
  $("#ticket-field").hidden = !!peer;
  $("#name-field").hidden = !!peer;
  $("#management-field").hidden = !peer;
  $("#add-submit").textContent = peer ? "Save" : "Add peer";
}

/** `endpoint`: a peer's endpoint id to start from (one that tried to connect). */
function openAddDialog(endpoint) {
  prepareDialog("#add-dialog");
  $("#add-form").reset();
  setAddMode(null);
  grantOpener = null;
  renderShareChecks();
  syncDelegateFields();
  syncM365Fields();
  $("#add-m365-labels").removeAttribute("aria-invalid");
  $("#add-error").textContent = "";
  $("#add-dialog").showModal();
  if (typeof endpoint === "string") {
    $("#add-ticket").value = endpoint;
    $("#add-name").focus();
  } else {
    $("#add-ticket").focus();
  }
}

function openGrantDialog(peer, opener) {
  prepareDialog("#add-dialog");
  $("#add-form").reset();
  setAddMode(peer);
  grantOpener = opener;
  renderShareChecks(peer.shares?.length ? peer.shares : ["data"]);
  $("#add-delegate").checked = !!peer.can_delegate;
  $("#add-other").checked = !!peer.other_person;
  $("#add-readings").checked = !!peer.other_person && !!peer.machine_readings;
  $("#add-follow-ups").checked = peer.follow_ups !== false;
  // Full access it already has was chosen explicitly.
  $("#add-allow-shell").checked = !!peer.other_person && !!peer.can_delegate && peer.access === "full";
  $("#add-rate").value = peer.tasks_per_hour ?? 20;
  $("#add-access").value = peer.can_delegate ? peer.access ?? "read-only" : "read-only";
  $("#add-own").checked = !!peer.own;
  $("#add-github").value = peer.github ?? "";
  $("#add-m365").checked = !!peer.m365;
  $("#add-m365-labels").value = peer.m365?.labels?.join(", ") ?? "";
  $("#add-m365-labels").removeAttribute("aria-invalid");
  $("#add-m365-tools").checked = !!peer.m365?.tools;
  $("#add-upgrade").checked = !!peer.can_upgrade;
  $("#add-upgrade-label").textContent = `Let ${peerShown(peer.name)} upgrade this agent`;
  $("#add-control").checked = !!peer.can_control && peer.control_scope?.availability !== false;
  $("#add-control-label").textContent = `Let ${peerShown(peer.name)} set this agent's availability`;
  $("#add-control-limits").checked = !!peer.can_control && peer.control_scope?.limits !== false;
  $("#add-control-limits-label").textContent = `Let ${peerShown(peer.name)} change this agent's limits, within your ranges`;
  syncDelegateFields();
  syncM365Fields();
  $("#add-error").textContent = "";
  $("#add-dialog").showModal();
  $("#add-delegate").focus();
}

async function submitAdd(e) {
  e.preventDefault();
  const button = $("#add-submit");
  if (buttonBusy(button)) return;
  const dialog = $("#add-dialog");
  const errorBox = $("#add-error");
  const labelsInput = $("#add-m365-labels");
  errorBox.textContent = "";
  labelsInput.removeAttribute("aria-invalid");
  const delegate = $("#add-delegate").checked;
  const own = $("#add-own").checked;
  const other = $("#add-other").checked;
  const grant = {
    delegate,
    tasks_per_hour: delegate ? Number($("#add-rate").value) || (other ? 5 : 20) : null,
    access: delegate ? $("#add-access").value : "read-only",
    shares: delegate ? [...document.querySelectorAll("#add-shares input:checked")].map((i) => i.value) : null,
    other_person: other,
    machine_readings: other && $("#add-readings").checked,
    follow_ups: $("#add-follow-ups").checked,
    allow_shell: !$("#shell-field").hidden && $("#add-allow-shell").checked,
  };
  // Empty forgets a peer's account when changing it; adding a peer again keeps the one it had.
  const github = $("#add-github").value.trim().replace(/^@/, "");
  const peer = grantPeer;
  const ticket = $("#add-ticket").value.trim();
  if (!peer && !ticket) {
    errorBox.textContent = "Paste the peer's ticket or endpoint id.";
    $("#add-ticket").focus();
    return;
  }
  // Unticked, changing a peer removes its grant (null, like --m365 off), and adding a peer again
  // keeps the one it had (left out, like no --m365).
  let m365 = peer ? null : undefined;
  if ($("#add-m365").checked) {
    const labels = labelsInput.value.split(",").map((l) => l.trim()).filter(Boolean);
    if (!labels.length) {
      errorBox.textContent = "Enter the sensitivity labels it may receive, e.g. General, Public, unlabeled.";
      labelsInput.setAttribute("aria-invalid", "true");
      labelsInput.focus();
      return;
    }
    m365 = { labels, tools: $("#add-m365-tools").checked };
  }
  await busyButton(button, peer ? "Saving…" : "Adding…", async () => {
    try {
      if (peer) {
        const upgrade = $("#add-upgrade").checked;
        // What its control grant covers (#1107): its availability, its limits or both.
        const availability = $("#add-control").checked;
        const limits = $("#add-control-limits").checked;
        const control = availability || limits;
        const had = {
          availability: !!peer.can_control && peer.control_scope?.availability !== false,
          limits: !!peer.can_control && peer.control_scope?.limits !== false,
        };
        const scopeChanged = availability !== had.availability || limits !== had.limits;
        const readings = grant.machine_readings;
        const hadReadings = !!peer.other_person && !!peer.machine_readings;
        const followUps = grant.follow_ups;
        const hadFollowUps = peer.follow_ups !== false;
        const saved = await confirmAsYou((confirm) => api(`/api/trust/${encodeURIComponent(peer.id)}`, {
          method: "PUT",
          body: JSON.stringify({
            ...grant, m365, github, own, confirm,
            // Don't overwrite a CLI change to a permission that wasn't edited here.
            can_upgrade: upgrade !== !!peer.can_upgrade ? upgrade : undefined,
            can_control: control !== !!peer.can_control ? control : undefined,
            control_scope: control && scopeChanged ? { availability, limits } : undefined,
            machine_readings: readings !== hadReadings ? readings : undefined,
            follow_ups: followUps !== hadFollowUps ? followUps : undefined,
          }),
        }));
        if (!saved) return;
        if (dialog.open) dialog.close();
        toast(`Saved what ${peerShown(peer.name)} may do`);
      } else {
        // Ticked, adding a peer again keeps what it had: chat follow-ups you turned off for it
        // stay off until Change… turns them on (#2061).
        const followUps = grant.follow_ups ? undefined : false;
        const res = await confirmAsYou((confirm) => api("/api/trust", {
          method: "POST",
          body: JSON.stringify({
            ticket, name: $("#add-name").value.trim() || null, github: github || null, own, m365, confirm, ...grant,
            follow_ups: followUps,
          }),
        }));
        if (!res) return;
        if (dialog.open) dialog.close();
        toast(`${res.name} added to the allowlist`);
      }
    } catch (err) {
      // Closed while it ran: the error is the toast's.
      if (dialog.open) errorBox.textContent = err.message;
      else toast(err.message, "error");
    }
  });
  if (dialog.open && focusLost()) button.focus();
}

async function removePeer(t) {
  const ok = await confirmDialog({
    title: `Remove ${peerShown(t.name)} from the allowlist?`,
    body: "It is disconnected and can no longer connect or run tasks here. You can add it again with its ticket.",
    confirm: "Remove peer",
    danger: true,
    irreversible: true,
    focusFallback: () => document.getElementById(`trust-more-${t.id}`),
  });
  if (!ok) return;
  try {
    await api(`/api/trust/${encodeURIComponent(t.id)}`, { method: "DELETE" });
    toast(`${peerShown(t.name)} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- machine invites ----------
let listedInvites = null;
let inviteRequest = 0;

async function loadInvites() {
  if (settingsTemplate()) return;
  const panel = $("#machine-invites");
  if (!panel) return;
  panel.hidden = !state.me?.can_invite;
  if (panel.hidden || authLost) return;
  const request = ++inviteRequest;
  const list = $("#invite-list");
  const error = $("#invite-list-error");
  try {
    const invites = await api("/api/invites");
    if (request !== inviteRequest) return;
    error.textContent = "";
    const snapshot = JSON.stringify(invites);
    if (snapshot === listedInvites) return;
    listedInvites = snapshot;
    const focused = document.activeElement?.dataset.invite;
    list.replaceChildren(...(invites.length ? invites.map((invite) => el("li", {},
      el("div", { class: "who" },
        el("span", { class: "name", title: invite.name, text: invite.name }),
        el("span", { class: "sub" }, "Expires ", el("time", {
          datetime: new Date(invite.expires_at * 1000).toISOString(), text: stamp(invite.expires_at * 1000),
        }))),
      el("button", {
        class: "btn small danger", type: "button", "data-invite": invite.name,
        "aria-label": `Revoke invite for ${invite.name}`,
        onclick: (e) => revokeInvite(invite.name, e.currentTarget),
      }, "Revoke"))) : [el("li", { class: "empty", text: "No open invites. Invite a machine to add a worker." })]));
    if (focused) {
      const back = [...list.querySelectorAll("button")].find((b) => b.dataset.invite === focused);
      (back ?? $("#invite-open")).focus();
    }
  } catch (err) {
    if (request !== inviteRequest || authLost) return;
    if (listedInvites === null) list.replaceChildren();
    error.textContent = err.message;
  }
}

async function revokeInvite(name, button) {
  if (buttonBusy(button)) return;
  const ok = await confirmDialog({
    title: `Revoke the invite for ${name}?`,
    body: "The join command will stop working. If the machine has already joined, it stays on the allowlist.",
    confirm: "Revoke invite",
    danger: true,
    irreversible: true,
  });
  if (!ok) {
    if (!button.isConnected && focusLost()) $("#invite-open").focus();
    return;
  }
  const error = $("#invite-list-error");
  error.textContent = "";
  await busyButton(button, "Revoking…", async () => {
    try {
      await api(`/api/invites/${encodeURIComponent(name)}`, { method: "DELETE" });
      await loadInvites();
      toast(`Revoked the invite for ${name}`);
    } catch (err) {
      error.textContent = err.message;
    }
  });
  if (focusLost()) (button.isConnected ? button : $("#invite-open")).focus();
}

function addInviteRow(kind, opener) {
  const folder = kind === "folder";
  const name = el("input", { type: "text", maxlength: 64, spellcheck: "false", autocomplete: "off",
    autocapitalize: "off", placeholder: folder ? "e.g. shop…" : "e.g. test…" });
  const detail = el("input", { type: "text", spellcheck: "false", autocomplete: "off",
    autocapitalize: "off", class: "mono", placeholder: folder ? "acme/shop…" : "npm test…" });
  const row = el("div", { class: "pair-row" },
    el("label", { class: "field" }, el("span", { text: folder ? "Folder name" : "Check name" }), name),
    el("label", { class: "field" }, el("span", { text: folder ? "Repository" : "Command" }), detail),
    el("button", { "data-icon": "trash", type: "button", class: "btn small", "aria-label": `Remove ${kind} entry`, onclick: () => {
      row.remove();
      opener.focus();
    } }, "Remove"));
  $(folder ? "#invite-folders" : "#invite-checks").append(row);
  name.focus();
}

function showInviteError(message, input) {
  const error = $("#invite-error");
  error.textContent = message;
  input?.setAttribute("aria-invalid", "true");
  (input ?? error).focus();
  return null;
}

function inviteNameOk(name) {
  return /^[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,63}$/.test(name);
}

const INVITE_NAME_HINT = "Use up to 64 letters, digits, hyphens, underscores or dots, without a leading dot.";

function inviteDefinitions(list, kind) {
  const defs = [];
  const names = new Set();
  for (const row of list.children) {
    const [name, detail] = row.querySelectorAll("input");
    const key = name.value.trim();
    const value = detail.value.trim();
    if (!key && !value) continue;
    if (!key) return showInviteError(`Enter a name for this ${kind}.`, name);
    if (!inviteNameOk(key)) return showInviteError(INVITE_NAME_HINT, name);
    if (names.has(key)) return showInviteError(`The ${kind} '${key}' is listed twice.`, name);
    if (kind === "check" && !value) return showInviteError("Enter a command for this check.", detail);
    names.add(key);
    defs.push(value ? `${key}=${value}` : key);
  }
  return defs;
}

function clearInviteCommand() {
  $("#invite-command").value = "";
  $("#invite-copy-error").textContent = "";
  $("#invite-result").hidden = true;
  $("#invite-form").hidden = false;
  $("#invite-dialog").setAttribute("aria-labelledby", "invite-h");
}

async function submitInvite(e) {
  e.preventDefault();
  const button = $("#invite-submit");
  if (buttonBusy(button)) return;
  const dialog = $("#invite-dialog");
  $("#invite-error").textContent = "";
  for (const field of e.currentTarget.querySelectorAll("[aria-invalid]")) field.removeAttribute("aria-invalid");
  const nameInput = $("#invite-name");
  const name = nameInput.value.trim();
  if (name && !inviteNameOk(name)) { showInviteError(INVITE_NAME_HINT, nameInput); return; }
  const shares = inviteDefinitions($("#invite-folders"), "folder");
  if (!shares) return;
  const checks = inviteDefinitions($("#invite-checks"), "check");
  if (!checks) return;
  if (checks.length && !shares.length) {
    showInviteError("Add a folder where the checks can run.", $("#invite-add-folder"));
    return;
  }
  const form = e.currentTarget;
  const body = {
    name: name || null, shares, checks, model: $("#invite-model").value.trim() || null,
    effort: $("#invite-effort").value || null, expires: $("#invite-expires").value.trim() || null,
  };
  await busyButton(button, "Creating…", async () => {
    try {
      const { code } = await api("/api/invites", { method: "POST", body: JSON.stringify(body) });
      form.reset();
      $("#invite-folders").replaceChildren();
      $("#invite-checks").replaceChildren();
      if (dialog.open) {
        $("#invite-command").value = `proofkin join ${code}`;
        form.hidden = true;
        $("#invite-result").hidden = false;
        dialog.setAttribute("aria-labelledby", "invite-result-h");
        $("#invite-copy").focus();
      } else if (!authLost) {
        toast("Invite created after you closed the dialog. Revoke it and create another to get a new join command.");
      }
      loadInvites();
    } catch (err) {
      if (dialog.open) showInviteError(err.message);
      else if (!authLost) {
        $("#invite-error").textContent = err.message;
        toast(err.message, "error");
      }
    }
  });
  if (dialog.open && !form.hidden && focusLost()) button.focus();
}

async function copyInviteCommand() {
  const command = $("#invite-command");
  const text = command.value;
  if (!text) return;
  const error = $("#invite-copy-error");
  error.textContent = "";
  try {
    await navigator.clipboard.writeText(text);
    if (command.value === text) toast("Join command copied");
  } catch {
    if (command.value !== text) return;
    error.textContent = "Could not copy the command. Select and copy it by hand.";
    command.focus();
    command.select();
  }
}

