// Proofkin web UI: the settings history (#2622) in Settings. Each Inbox handler's policies, the
// stand-in's settings and instructions, chat memory and each allowlisted peer show their last change in
// words ("Changed by you yesterday, 09:00 · web UI"), with History…, which lists the setting's
// changes the agent keeps (its last 20) and offers Restore previous value on the change that
// still holds; on any other it says why not. Uses app.js helpers: $, el, api, busyButton,
// confirmAsYou, confirmDialog, showRequestError, stamp and toast. The cards that show a change
// (ui/inbox.js, ui/standin.js, ui/index.html's stand-in card and app.js's allowlist) call
// settingsHistoryHolder and settingsHistoryWatch only when this script is on the page, as chat
// memory's saves call settingsHistoryChanged.
"use strict";

/// The history as the agent last answered it (`answer`), whether a card changed since
/// (`stale`), what each card last drew (`seen`), the newest read (`seq`), and the setting the
/// dialog shows (`open`: its key, its name in words, and the button that opened it).
const settingsHistory = { answer: null, stale: false, seen: new Map(), seq: 0, open: null };

/// Reads the history, then fills each card's last change and the dialog open. An agent before
/// #2622 has none, and a read that fails keeps what loaded: the lines only add to the cards.
/// A read a card's change asked for that fails is tried again on the page's next tick, unless
/// the agent has no history.
async function loadSettingsHistory() {
  const seq = ++settingsHistory.seq;
  const wanted = settingsHistory.stale;
  settingsHistory.stale = false;
  let answer;
  try {
    answer = await api("/api/settings/history");
  } catch (error) {
    if (seq === settingsHistory.seq && wanted && error?.status !== 404) settingsHistory.stale = true;
    return;
  }
  if (seq !== settingsHistory.seq) return;
  settingsHistory.answer = answer;
  settingsHistoryFill();
  if ($("#settings-history-dialog")?.open) renderSettingsHistoryDialog();
}

/// Reads the history again if a card drew a change since the last read (the Settings page's
/// timer calls this while it shows).
function settingsHistoryReload() {
  if (settingsHistory.stale) loadSettingsHistory();
}

/// Notes what the card of `key` draws now, `value`: once it differs from what it drew before,
/// changed in another tab, by the CLI or by a peer, the history is read again.
function settingsHistoryWatch(key, value) {
  const now = JSON.stringify(value ?? null);
  const before = settingsHistory.seen.get(key);
  settingsHistory.seen.set(key, now);
  if (before !== undefined && before !== now) settingsHistory.stale = true;
}

/// Notes that a setting was saved here, so the history is read again even when the value its card
/// draws stays the same.
function settingsHistoryChanged() {
  settingsHistory.stale = true;
}

/// The changes of setting `key`, or of each setting under it when it ends in "." (the
/// stand-in's, "standin."), newest first: each with its setting's key and label.
function settingsHistoryChanges(key) {
  const group = key.endsWith(".");
  return (settingsHistory.answer?.settings ?? [])
    .filter((s) => (group ? s.setting.startsWith(key) : s.setting === key))
    .flatMap((s) => (s.changes ?? []).map((change) => ({ setting: s.setting, label: s.label, change })))
    .sort((a, b) => b.change.at_ms - a.change.at_ms || b.change.id - a.change.id);
}

/// When, after "by you": "at 09:00" today, "yesterday, 09:00", or "on Nov 18, 09:00".
function settingsHistoryWhen(ms) {
  const at = stamp(ms);
  const d = new Date(ms);
  const now = new Date();
  const days = Math.round((new Date(now.getFullYear(), now.getMonth(), now.getDate())
    - new Date(d.getFullYear(), d.getMonth(), d.getDate())) / 86_400_000);
  if (days === 0) return `at ${at}`;
  if (Math.abs(days) === 1) return `${at.charAt(0).toLocaleLowerCase()}${at.slice(1)}`;
  return `on ${at}`;
}

/// `text` with its first letter in upper case.
function settingsHistoryCap(text) {
  return `${text.charAt(0).toLocaleUpperCase()}${text.slice(1)}`;
}

/// A setting's label without what it belongs to: "Stand-in: away message" → "Away message".
function settingsHistoryName(label) {
  return settingsHistoryCap(String(label ?? "").replace(/^[^:]*:\s*/, ""));
}

/// One change, in words: "Changed by you yesterday, 09:00 · web UI", "Restored by …" for a
/// restore; with its setting's name first in a group ("Away message changed by …").
function settingsHistoryWords(item, group) {
  const { change } = item;
  const verb = change.restores == null ? "changed" : "restored";
  const what = group ? `${settingsHistoryName(item.label)} ${verb}` : settingsHistoryCap(verb);
  return `${what} by ${change.by_shown} ${settingsHistoryWhen(change.at_ms)} · ${change.via_shown}`;
}

/// A value as the history shows it: "Not set" for none, text as it is, On or Off, and the
/// rest as compact JSON.
function settingsHistoryValue(value) {
  if (value === null || value === undefined) return "Not set";
  if (typeof value === "string") return value === "" ? "Empty" : value;
  if (typeof value === "boolean") return value ? "On" : "Off";
  return JSON.stringify(value);
}

/// What a change changed, as lines: of two objects, each field that differs ("Access: from
/// read-only to workspace-write"); else the value before and after.
function settingsHistoryLines(change) {
  const { before, after } = change;
  const object = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
  if (object(before) && object(after)) {
    const keys = [...new Set([...Object.keys(before), ...Object.keys(after)])]
      .filter((k) => JSON.stringify(before[k] ?? null) !== JSON.stringify(after[k] ?? null));
    if (keys.length) {
      return keys.map((k) => `${settingsHistoryCap(k.replaceAll("_", " "))}: from ${settingsHistoryValue(before[k])} to ${settingsHistoryValue(after[k])}`);
    }
  }
  return [`Before: ${settingsHistoryValue(before)}`, `After: ${settingsHistoryValue(after)}`];
}

/// The line of a card's last change, `key`'s (a setting, or a group ending in "."), with
/// History…, which names it as `name` ("alice's allowlist entry"); hidden while it has none.
function settingsHistoryHolder(key, name) {
  const holder = el("div", { class: "settings-history-line", "data-history": key, "data-history-name": name, hidden: true });
  settingsHistoryFillOne(holder);
  return holder;
}

/// Fills each card's line of its last change.
function settingsHistoryFill() {
  for (const holder of document.querySelectorAll("[data-history]")) settingsHistoryFillOne(holder);
}

/// Fills `holder`'s line from the history read last, keeping its History… button (and its
/// focus) when it has one.
function settingsHistoryFillOne(holder) {
  const key = holder.getAttribute("data-history");
  const name = holder.getAttribute("data-history-name");
  const [latest] = settingsHistoryChanges(key);
  holder.hidden = !latest;
  if (!latest) {
    holder.replaceChildren();
    return;
  }
  const text = settingsHistoryWords(latest, key.endsWith("."));
  const line = holder.querySelector(".settings-history-when");
  if (line) {
    if (line.textContent !== text) line.textContent = text;
    return;
  }
  holder.replaceChildren(
    el("span", { class: "muted small settings-history-when", text }),
    el("button", {
      type: "button", class: "btn small link", "data-history-open": "", "data-inbox-focus": "history",
      "aria-label": `History… of ${name}`,
      onclick: (e) => openSettingsHistory(key, name, e.currentTarget),
    }, "History…"));
}

/// Opens the changes of `key` (named `name`), from `opener`: shown at once from the history
/// read last, then read again.
function openSettingsHistory(key, name, opener) {
  settingsHistory.open = { key, name, opener };
  const dialog = prepareDialog("#settings-history-dialog");
  $("#settings-history-h").textContent = `History of ${name}`;
  $("#settings-history-error").textContent = "";
  renderSettingsHistoryDialog();
  if (!dialog.open) dialog.showModal();
  $("#settings-history-h").focus();
  return loadSettingsHistory();
}

/// Draws the dialog's list: each change of the setting shown, newest first, with what it
/// changed, and Restore previous value where it still holds, else why not. Focus on a change's
/// button stays on that change.
function renderSettingsHistoryDialog() {
  const open = settingsHistory.open;
  if (!open) return;
  const list = $("#settings-history-list");
  const focusedOn = list.contains(document.activeElement) ? document.activeElement.closest("[data-change]")?.getAttribute("data-change") : null;
  const group = open.key.endsWith(".");
  const keep = settingsHistory.answer?.keep ?? 20;
  $("#settings-history-desc").textContent = `Its last ${keep} changes${group ? " of each setting" : ""}, newest first. Restore previous value sets a setting back to what it was before its last change, while that change still holds.`;
  const items = settingsHistoryChanges(open.key);
  list.replaceChildren(...(items.length ? items.map((item) => settingsHistoryItem(item, group)) : [
    el("li", { class: "empty muted small", text: settingsHistory.answer ? "No change kept yet." : "Loading…" }),
  ]));
  if (focusedOn === null || focusedOn === undefined) return;
  const again = list.querySelector(`[data-change="${focusedOn}"] button`);
  (again ?? $("#settings-history-h")).focus();
}

/// One change in the dialog.
function settingsHistoryItem(item, group) {
  const { change } = item;
  const id = `settings-history-change-${change.id}`;
  return el("li", { class: "settings-history-change", "data-change": String(change.id) },
    el("p", { class: "settings-history-who", id }, settingsHistoryWords(item, group)),
    ...settingsHistoryLines(change).map((text) => el("p", { class: "small settings-history-value", text })),
    change.restorable
      ? el("button", {
        type: "button", class: "btn small", "data-history-restore": "", "aria-describedby": id,
        onclick: (e) => restoreSettingsHistory(item, e.currentTarget),
      }, "Restore previous value")
      : el("p", { class: "muted small settings-history-why", text: `Can't be restored: ${change.why_not ?? "it no longer holds"}.` }));
}

/// Whether restoring `item` gives another person's peer full access again, which lets its tasks
/// run shell commands here: the owner chooses that explicitly (as the allowlist's Change… asks).
function settingsHistoryGivesShell(item) {
  const before = item.change.before;
  return item.setting.startsWith("peer.") && Boolean(before?.can_delegate && before.other_person && before.access === "full");
}

/// What restoring `item`, an Inbox handler's policies, raises: each action that would then do
/// more than now, for other repositories or in a repository ("review at auto, not ask"), and
/// its auto actions acting always, not only while you are away. Empty for any other setting.
function settingsHistoryRaises(item) {
  const kind = /^handler\.(.+)\.policies$/.exec(item.setting)?.[1];
  const { before, after } = item.change;
  if (!kind || !before || !after) return [];
  const rank = (policy) => ["off", "practice", "ask", "auto"].indexOf(policy);
  const policy = (a) => (typeof a === "string" ? a : a?.policy);
  const repos = (a) => Object.fromEntries(Object.entries(a?.repos ?? {}).map(([r, p]) => [r.toLowerCase(), p]));
  const raises = [];
  const autoActs = (actions) => Object.values(actions ?? {}).some((a) => policy(a) === "auto" || Object.values(a?.repos ?? {}).includes("auto"));
  for (const [action, back] of Object.entries(before.actions ?? {})) {
    const now = after.actions?.[action];
    const name = (typeof inboxAction === "function" ? inboxAction(action)?.name : null) ?? action;
    if (rank(policy(back)) > rank(policy(now))) raises.push(`${name} at ${policy(back)}, not ${policy(now) ?? "off"}`);
    const [was, is] = [repos(back), repos(now)];
    for (const repo of new Set([...Object.keys(was), ...Object.keys(is)])) {
      const [then, today] = [was[repo] ?? policy(back), is[repo] ?? policy(now)];
      if (rank(then) > rank(today)) raises.push(`${name} in ${repo} at ${then}, not ${today ?? "off"}`);
    }
  }
  if (before.auto === "always" && after.auto !== "always" && autoActs(before.actions)) {
    raises.push("its auto actions acting always, not only while you are away");
  }
  return raises;
}

/// Restore previous value of `item`, from `button`: busy meanwhile ("Restoring…"); confirmed,
/// as the allowlist's Change… is, where it lets another person's peer act as you or run shell
/// commands, as a handler's Reset is where it raises what its actions do, and as Remove is
/// where it takes a peer off the allowlist. Done, the list and the cards show it; refused, the
/// agent's words show in the dialog, and its list is read again.
async function restoreSettingsHistory(item, button) {
  if (buttonBusy(button)) return;
  const error = $("#settings-history-error");
  error.textContent = "";
  const shell = settingsHistoryGivesShell(item);
  if (shell && !(await confirmDialog({
    title: `Give ${item.change.before.name ?? "this peer"} full access again?`,
    body: "Its earlier settings give another person's peer full access: its tasks may run shell commands on this machine (in an offline sandbox).",
    confirm: "Restore full access",
    irreversible: true,
  }))) return;
  const raises = settingsHistoryRaises(item);
  if (raises.length && !(await confirmDialog({
    title: `Restore the handler ${/^handler\.(.+)\.policies$/.exec(item.setting)[1]}'s earlier policies?`,
    body: `They do more than its policies now: ${raises.join("; ")}.`,
    confirm: "Restore policies",
    irreversible: true,
  }))) return;
  const peerName = item.change.after?.name ?? "this peer";
  if (item.setting.startsWith("peer.") && item.change.before == null && !(await confirmDialog({
    title: `Remove ${peerName} from the allowlist?`,
    body: `That change added ${peerName}: restoring it disconnects it, and it can no longer connect or run tasks here. You can add it again with its ticket.`,
    confirm: "Remove peer",
    danger: true,
    irreversible: true,
  }))) return;
  let answer;
  try {
    answer = await busyButton(button, "Restoring…", () => confirmAsYou((confirm) => api("/api/settings/history/restore", {
      method: "POST",
      body: JSON.stringify({ setting: item.setting, change: item.change.id, confirm, ...(shell ? { allow_shell: true } : {}) }),
    })));
  } catch (err) {
    showRequestError(error, err);
    await loadSettingsHistory();
    return;
  }
  if (!answer) return;
  // A read sent before this restore answers what was before it.
  settingsHistory.seq += 1;
  settingsHistoryMerge(answer);
  renderSettingsHistoryDialog();
  settingsHistoryFill();
  toast(`Restored the previous value of ${item.label}`);
  if (item.setting.startsWith("chat.")) {
    chatList.settingsRevision++;
    loadChatSettings().then(settingsRefresh);
    loadChatMemory();
  }
  if (item.setting.startsWith("standin.") && typeof loadStandin === "function") loadStandin().catch(() => {});
  if (item.setting.startsWith("handler.") && typeof loadInboxHandlers === "function") loadInboxHandlers().catch(() => {});
  $("#settings-history-h").focus();
}

/// Puts the history of the settings in `answer` (a restore's) in place of what was read.
function settingsHistoryMerge(answer) {
  const settings = [...(settingsHistory.answer?.settings ?? [])];
  for (const s of answer.settings ?? []) {
    const at = settings.findIndex((x) => x.setting === s.setting);
    if (at < 0) settings.push(s);
    else settings[at] = s;
  }
  settingsHistory.answer = { ...(settingsHistory.answer ?? {}), keep: answer.keep, settings };
}

/// Wires the dialog: Close, and the focus back to the History… that opened it, or to the one
/// drawn again in its place.
function initSettingsHistory() {
  const dialog = $("#settings-history-dialog");
  onDialogReady("#settings-history-dialog", () => {
    $("#settings-history-close").addEventListener("click", () => dialog.close());
    dialog.addEventListener("close", () => {
      const open = settingsHistory.open;
      if (!open) return;
      const back = open.opener?.isConnected ? open.opener
        : [...document.querySelectorAll("[data-history]")].find((h) => h.getAttribute("data-history") === open.key)?.querySelector("[data-history-open]");
      back?.focus();
    });
  });
  settingsHistoryFill();
}

if (typeof window !== "undefined" && document.getElementById("settings-history-dialog")) initSettingsHistory();
