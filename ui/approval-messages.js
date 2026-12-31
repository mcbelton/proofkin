// ---------- Settings › Merging › Ask code owners for approval (#4783) ----------
// One row for each repository: whether a Teams channel gets messages that ask a pull request's
// code owners for their approval, where each value comes from with its own Reset, and its last
// change with History…. Edit… and Set up… open a dialog with one Save: the channel (chosen or
// typed), mention the whole channel, a preview, and a test to the owner alone. The API is
// src/ui/approval_messages.rs. Names from Teams, the preview and the agent's words are shown as
// text, never as markup.
"use strict";

/// `info` is the last list read, kept while a later read fails with `error`. By repository:
/// `said`, the warnings its last save came with; `problems`, why its last change failed, as
/// { text, unsure }, `unsure` when its answer was lost; and `busy`, the action that runs.
/// `dialog` is what the open dialog edits.
const approvalMessages = {
  info: null, error: null, said: new Map(), problems: new Map(), busy: new Map(), dialog: null,
};

/// How long typing pauses before the preview is made again.
const APPROVAL_PREVIEW_MS = 400;

/// Reads the repositories' messages. A read that fails says so in the card, which keeps the
/// rows it had; a reply that a later read or change overtook is dropped.
async function loadApprovalMessages() {
  const ask = loadApprovalMessages.asks = (loadApprovalMessages.asks || 0) + 1;
  let info = null;
  let error = null;
  try {
    info = await api("/api/approval-messages");
  } catch (err) {
    error = err.message;
  }
  if (ask !== loadApprovalMessages.asks) return;
  approvalMessages.error = error;
  if (info) {
    approvalMessages.info = info;
    // A warning is about the channel it was saved with.
    for (const [repo, said] of approvalMessages.said) {
      const row = info.repos.find((r) => r.repo === repo);
      if (!row?.on || row.channel_shown !== said.channel) approvalMessages.said.delete(repo);
    }
    // The rows now say whether a change whose answer was lost was saved.
    for (const [repo, problem] of approvalMessages.problems) {
      if (problem.unsure) approvalMessages.problems.delete(repo);
    }
  }
  renderApprovalMessages();
}

function renderApprovalMessages() {
  if (deferUntilSettings(renderApprovalMessages)) return;
  const box = $("#approval-messages");
  const { info, error } = approvalMessages;
  if (info && typeof settingsHistoryWatch === "function") {
    settingsHistoryWatch("approval_messages.", info.repos.map((r) => [r.repo, r.on, r.channel, r.mention_channel,
      Object.values(r.origins).map((origin) => origin?.source)]));
  }
  const active = box.contains(document.activeElement) ? document.activeElement : null;
  const focused = active && {
    repo: active.closest("[data-repo]")?.dataset.repo,
    action: active.hasAttribute("data-history-open") ? "history" : active.dataset.action ?? active.dataset.originKey,
  };
  const nodes = [];
  if (error) {
    nodes.push(el("p", { class: "form-error", role: "alert" }, ...wholeWords(`Couldn't read these settings: ${error}`)),
      el("button", {
        type: "button", class: "btn small", "data-icon": "refresh", "data-action": "again",
        onclick: (e) => busyButton(e.currentTarget, "Trying again…", loadApprovalMessages),
      }, "Try again"));
  }
  if (!info && !error) nodes.push(el("p", { class: "muted small", text: "Loading…" }));
  if (info && !info.can_change && info.why_not) nodes.push(el("p", { class: "small", id: "approval-messages-why-not", text: info.why_not }));
  if (info?.repos.length) {
    nodes.push(el("ul", { class: "repo-settings-rows", role: "list", "aria-labelledby": "setting-approval-messages-h" },
      info.repos.map((row) => approvalRow(row, info.can_change))));
  } else if (info) {
    nodes.push(el("p", { class: "muted small", text: "No repository yet: connect or link one under GitHub, on this page." }));
  }
  box.replaceChildren(...nodes);
  if (focused) approvalFocus(focused.repo, focused.action);
}

/// Focus goes to `repo`'s button for `action`, or once a value's Reset is gone to that value;
/// else to its Edit…, its first button, or the card's heading.
function approvalFocus(repo, action) {
  const row = [...$("#approval-messages").querySelectorAll("li[data-repo]")].find((n) => n.dataset.repo === repo);
  const scope = row ?? $("#approval-messages");
  const heading = $("#setting-approval-messages-h");
  const value = String(action).replace(/^reset-/, "");
  const target = scope.querySelector(action === "history" ? "[data-history-open]" : `button[data-action="${action}"]`)
    ?? scope.querySelector(`[data-origin-key="${value}"]`) ?? scope.querySelector('button[data-action="edit"]')
    ?? scope.querySelector("button") ?? heading;
  if (target === heading) heading.setAttribute("tabindex", "-1");
  target.focus({ preventScroll: true });
}

function approvalRow(row, canChange) {
  const { repo, origins } = row;
  const busy = approvalMessages.busy.get(repo);
  const said = approvalMessages.said.get(repo);
  const problem = approvalMessages.problems.get(repo);
  const limits = row.limits.filter((limit) => !row.shown.includes(limit));
  // A value with where it comes from, and its own Reset once it is set for the repository.
  const value = (setting, name, shown) => {
    const action = `reset-${setting}`;
    const line = originLine(origins[setting], {
      name: `${name} of ${repo}`,
      reset: canChange ? () => approvalLower(row, action, { [setting]: null }, `Reset ${name} for ${repo}`) : null,
    });
    const reset = line?.querySelector("[data-reset]");
    reset?.setAttribute("data-action", action);
    if (reset && busy) reset.setAttribute("aria-disabled", "true");
    if (reset && busy === action) {
      reset.setAttribute("data-busy", "");
      reset.setAttribute("aria-label", `Resetting… ${name} of ${repo}`);
      reset.textContent = "Resetting…";
    }
    return el("li", { "data-origin-key": setting, tabindex: "-1" }, el("span", { text: `${name}: ${shown}` }), line);
  };
  const button = (action, label, busyLabel, onclick, attrs = {}) => el("button", {
    type: "button", class: "btn small", "data-action": action,
    "aria-label": `${busy === action ? busyLabel : label} messages of ${repo}`,
    "data-busy": busy === action && "", "aria-disabled": busy && "true", onclick, ...attrs,
  }, busy === action ? busyLabel : label);
  return el("li", { class: "repo-settings-row approval-row", "data-repo": repo },
    el("span", { class: "repo-settings-name mono", text: repo }),
    el("p", { class: `small approval-state${row.on && !row.sends ? " warn-text" : ""}`, text: row.shown }),
    el("ul", { class: "setting-origins", role: "list" },
      value("on", "Messages", row.on ? "on" : "off"),
      row.channel || origins.channel?.source === "set" ? value("channel", "Channel", row.channel_shown ?? "none") : null,
      row.mention_channel || origins.mention_channel?.source === "set"
        ? value("mention_channel", "Mention the whole channel", row.mention_channel ? "on" : "off") : null),
    typeof settingsHistoryHolder === "function"
      ? settingsHistoryHolder(`approval_messages.${repo.toLowerCase()}.`, `the messages to the code owners of ${repo}`) : null,
    limits.length ? el("p", { class: "muted small", text: `${row.on ? "Also limited by" : "Limited by"}: ${limits.join("; ")}` }) : null,
    said ? el("div", { class: "approval-said small" },
      said.warnings.map((text) => el("p", { class: "warn-text", text: `Warning: ${text}` })),
      said.unknown ? el("p", { class: "muted", text: `Not known yet: ${said.unknown}` }) : null) : null,
    problem ? el("p", { class: "form-error", role: "alert", text: problem.text }) : null,
    canChange ? el("div", { class: "approval-actions" },
      button("edit", row.channel ? "Edit…" : "Set up…", "", () => approvalStart(row), {
        "data-icon": "edit",
      }),
      row.on ? button("off", "Turn off", "Turning off…",
        () => approvalLower(row, "off", { on: false }, `Messages to the code owners of ${repo} are off`),
        { "data-icon": "power" }) : null) : null);
}

/// Puts `reply`, the repository as a change left it, in its row. An older read is dropped.
function approvalChanged(reply) {
  const { warnings = [], unknown = null, ...row } = reply;
  loadApprovalMessages.asks = (loadApprovalMessages.asks || 0) + 1;
  const { info, said, problems } = approvalMessages;
  if (info) info.repos = info.repos.map((r) => (r.repo === row.repo ? row : r));
  problems.delete(row.repo);
  if (warnings.length || unknown) said.set(row.repo, { warnings, unknown, channel: row.channel_shown });
  else said.delete(row.repo);
  renderApprovalMessages();
  if (typeof settingsRefresh === "function") settingsRefresh();
  return warnings.length > 0;
}

/// Turn off and a value's Reset, which only lower what Proofkin may do: they apply at once, and
/// `done` says so.
async function approvalLower(row, action, change, done) {
  const { busy, problems } = approvalMessages;
  if (busy.has(row.repo)) return;
  busy.set(row.repo, action);
  problems.delete(row.repo);
  renderApprovalMessages();
  try {
    const reply = await api("/api/approval-messages", {
      method: "PUT", body: JSON.stringify({ repo: row.repo, ...change }),
    });
    busy.delete(row.repo);
    approvalChanged(reply);
    toast(done);
  } catch (err) {
    busy.delete(row.repo);
    const unsure = Boolean(err.unanswered || err.late);
    problems.set(row.repo, { text: err.message, unsure });
    renderApprovalMessages();
    if (unsure) loadApprovalMessages();
  }
}

/// Sends a change of these settings with `send(agreed)`. When messages would reach more with it
/// (they turn on, go to another channel or start to mention the whole one), the agent first
/// checks the channel, changes nothing and answers 409 with what the owner agrees to (`agree`),
/// such as that people outside the organization can read it. The page asks in those words, with
/// `ask`'s title, action and `irreversible`, and sends them back as `agreed`: should the agent's differ by then,
/// it asks again with the new ones. Resolves null when the owner says no, or when what asked no
/// longer `shows`.
async function approvalAgreed(ask, send, shows) {
  let agreed = null;
  for (;;) {
    try {
      return await send(agreed);
    } catch (err) {
      const agree = err.status === 409 && Array.isArray(err.body?.agree) ? err.body.agree : null;
      if (!agree) throw err;
      if (!shows() || $("#confirm-dialog").open) return null;
      const body = [...(agreed ? ["This changed since you looked."] : []), ...agree].join("\n");
      if (!(await confirmDialog({ ...ask, body })) || !shows()) return null;
      agreed = agree;
    }
  }
}

// ---------- the dialog ----------

function approvalStart(row) {
  if (approvalMessages.busy.has(row.repo)) return;
  const dialog = prepareDialog("#approval-messages-dialog");
  const form = $("#approval-messages-form");
  const open = {
    row, teams: null, channels: null, asks: 0, previewAsks: 0, previewed: null, timer: null, start: "",
  };
  approvalMessages.dialog = open;
  form.reset();
  for (const field of form.querySelectorAll("[data-problem-for]")) {
    fieldProblem(document.getElementById(field.getAttribute("data-problem-for")), "");
  }
  $("#approval-messages-h").textContent = `Messages to the code owners of ${row.repo}`;
  $("#approval-messages-on").checked = row.on || !row.channel;
  $("#approval-messages-mention").checked = row.mention_channel;
  $("#approval-messages-way-type").checked = Boolean(row.channel);
  $("#approval-messages-way-pick").checked = !row.channel;
  $("#approval-messages-type-team").value = row.channel?.team ?? "";
  $("#approval-messages-type-channel").value = row.channel?.channel || row.channel?.channel_id || "";
  $("#approval-messages-team").replaceChildren();
  $("#approval-messages-channel").replaceChildren();
  $("#approval-messages-preview").textContent = "";
  $("#approval-messages-preview-note").textContent = "";
  $("#approval-messages-teams-said").replaceChildren();
  approvalClear();
  open.start = approvalTyped();
  form.hasUnsavedChanges = () => approvalMessages.dialog !== null && approvalTyped() !== approvalMessages.dialog.start;
  dialog.showModal();
  approvalWay(open);
  approvalPreview(open);
  $("#approval-messages-on").focus();
}

/// Whether `open` is still what the dialog shows, after a wait.
function approvalOpen(open) {
  return approvalMessages.dialog === open && $("#approval-messages-dialog").open;
}

/// What the form holds, to tell whether it changed.
function approvalTyped() {
  return JSON.stringify([
    $("#approval-messages-on").checked, $("#approval-messages-mention").checked,
    $("#approval-messages-way-pick").checked
      ? [$("#approval-messages-team").value ?? "", $("#approval-messages-channel").value ?? ""]
      : [$("#approval-messages-type-team").value.trim(), $("#approval-messages-type-channel").value.trim()],
  ].flat());
}

/// Takes away what the agent said about the values as they were.
function approvalClear() {
  $("#approval-messages-error").textContent = "";
  $("#approval-messages-test-said").textContent = "";
  $("#approval-messages-test-said").className = "small";
  for (const field of $("#approval-messages-form").querySelectorAll("[data-refused]")) {
    field.removeAttribute("data-refused");
    field.removeAttribute("aria-invalid");
  }
}

/// The channel as chosen or typed: `{ channel }`, complete, or null for none; else `{ field,
/// text }`, what is missing. A saved channel left as it is keeps its IDs.
function approvalChannel(open) {
  const saved = open.row.channel ?? null;
  if ($("#approval-messages-way-pick").checked) {
    const team = open.teams?.find((t) => t.id === $("#approval-messages-team").value);
    if (!team) return { channel: saved };
    const channel = open.channels?.find((c) => c.id === $("#approval-messages-channel").value);
    if (!channel) {
      return $("#approval-messages-channel-field").hidden
        ? { field: "approval-messages-team", text: "its channels aren't listed yet: wait for them, choose another team, or type the channel" }
        : { field: "approval-messages-channel", text: "choose one, or type it" };
    }
    return { channel: { team: team.name, team_id: team.id, channel: channel.name, channel_id: channel.id } };
  }
  const team = $("#approval-messages-type-team").value.trim();
  const name = $("#approval-messages-type-channel").value.trim();
  if (saved && team === (saved.team ?? "") && name === (saved.channel || saved.channel_id || "")) return { channel: saved };
  if (!team && !name) return { channel: null };
  if (name.startsWith("19:")) return { channel: team ? { team, channel_id: name } : { channel_id: name } };
  if (!team) return { field: "approval-messages-type-team", text: "give the team the channel is in" };
  if (!name) return { field: "approval-messages-type-channel", text: "give the channel's name or ID" };
  return { channel: { team, channel: name } };
}

/// The field that holds the channel now, one that shows: while no team is listed, the choice to
/// pick from them.
function approvalChannelField() {
  if (!$("#approval-messages-way-pick").checked) return "approval-messages-type-channel";
  if ($("#approval-messages-team-field").hidden) return "approval-messages-way-pick";
  return $("#approval-messages-channel-field").hidden ? "approval-messages-team" : "approval-messages-channel";
}

function approvalChannelProblems(needed, text) {
  const chosen = approvalChannel(approvalMessages.dialog);
  if (chosen.field) return [chosen];
  if (!needed || chosen.channel) return [];
  const field = approvalChannelField();
  return [{ field, text: field === "approval-messages-way-pick" ? "no team is listed to choose from: type the channel instead" : text }];
}

/// A channel in words: "Payments/Releases", or its ID.
function approvalChannelWords(channel) {
  if (!channel) return "no channel";
  const name = channel.channel || channel.channel_id;
  return channel.team ? `${channel.team}/${name}` : name;
}

function approvalSameChannel(a, b) {
  const parts = (c) => c && JSON.stringify([c.team ?? "", c.team_id ?? "", c.channel ?? "", c.channel_id ?? ""]);
  if (a?.channel_id && a.channel_id === b?.channel_id && (a.team_id ?? "") === (b.team_id ?? "")) return true;
  return parts(a ?? null) === parts(b ?? null);
}

/// Shows the fields of the way chosen, and reads the teams once they are needed.
function approvalWay(open) {
  const pick = $("#approval-messages-way-pick").checked;
  $("#approval-messages-pick-fields").hidden = !pick;
  $("#approval-messages-type-fields").hidden = pick;
  $("#approval-messages-pick-hint").textContent = open.row.channel
    ? `Until you choose one, it stays ${approvalChannelWords(open.row.channel)}.`
    : "The teams your Work IQ account is a member of.";
  if (pick && !open.teams) approvalTeams(open);
}

/// Fills `select` with `choices` ({ id, name }), none picked.
function approvalChoices(select, first, choices) {
  select.replaceChildren(el("option", { value: "", text: first }),
    ...choices.map(({ id, name }) => el("option", { value: id, text: name })));
  select.value = "";
}

/// Reads what a list offers at `path`, saying in the dialog that it loads, or why it failed,
/// with Try again. A reply for another team, or another opening, is dropped.
async function approvalList(open, path, what, again) {
  const said = $("#approval-messages-teams-said");
  const ask = ++open.asks;
  const refocus = said.contains(document.activeElement);
  said.replaceChildren(el("p", { class: "muted small", text: `Loading ${what}…` }));
  if (refocus) $("#approval-messages-way-pick").focus();
  try {
    const reply = await api(path);
    if (!approvalOpen(open) || ask !== open.asks) return null;
    said.replaceChildren();
    return reply;
  } catch (err) {
    if (!approvalOpen(open) || ask !== open.asks) return null;
    said.replaceChildren(el("p", { class: "warn-text small", text: `Couldn't list ${what}: ${err.message}` }),
      el("button", { type: "button", class: "btn small", "data-icon": "refresh", onclick: again }, "Try again"));
    return null;
  }
}

function approvalListNote(text) {
  $("#approval-messages-teams-said").replaceChildren(el("p", { class: "muted small", text }));
}

async function approvalTeams(open) {
  $("#approval-messages-team-field").hidden = true;
  $("#approval-messages-channel-field").hidden = true;
  const reply = await approvalList(open, "/api/approval-messages/teams", "your teams", () => approvalTeams(open));
  if (!reply) return;
  open.teams = reply.teams;
  approvalChoices($("#approval-messages-team"), "Choose a team…", reply.teams);
  $("#approval-messages-team-field").hidden = reply.teams.length === 0;
  if (reply.teams.length) fieldProblem($("#approval-messages-way-pick"), "");
  if (!reply.teams.length) approvalListNote("Your Work IQ account is a member of no team it can list. You can still type the channel.");
  else if (reply.more) approvalListNote(`Only the first ${reply.teams.length} teams are listed. If yours isn't here, type the channel.`);
}

async function approvalChannels(open) {
  const id = $("#approval-messages-team").value;
  open.channels = null;
  approvalChoices($("#approval-messages-channel"), "Choose a channel…", []);
  $("#approval-messages-channel-field").hidden = true;
  if (!id) {
    open.asks += 1;
    $("#approval-messages-teams-said").replaceChildren();
    return;
  }
  const team = open.teams.find((t) => t.id === id);
  const reply = await approvalList(open, `/api/approval-messages/teams/${encodeURIComponent(id)}/channels`,
    `the channels of ${team.name}`, () => approvalChannels(open));
  if (!reply) return;
  open.channels = reply.channels;
  approvalChoices($("#approval-messages-channel"), "Choose a channel…", reply.channels);
  $("#approval-messages-channel-field").hidden = reply.channels.length === 0;
  if (!reply.channels.length) approvalListNote(`${team.name} has no channel your account can list. You can still type it.`);
  else if (reply.more) approvalListNote(`Only the first ${reply.channels.length} channels are listed. If yours isn't here, type it.`);
}

/// A value changed: what was said about the ones before goes, and the preview follows.
function approvalEdited(e) {
  const open = approvalMessages.dialog;
  if (!open) return;
  approvalClear();
  if (e.type === "change") {
    if (e.target.name === "approval-messages-way") approvalWay(open);
    if (e.target.id === "approval-messages-team") approvalChannels(open);
  }
  clearTimeout(open.timer);
  open.timer = setTimeout(() => approvalPreview(open), APPROVAL_PREVIEW_MS);
}

/// The message as it would look with the values typed. Nothing is saved or sent. It is
/// asked for as off, so that it shows before a channel is chosen too.
async function approvalPreview(open) {
  clearTimeout(open.timer);
  if (!approvalOpen(open)) return;
  const body = JSON.stringify({
    repo: open.row.repo, on: false, channel: approvalChannel(open).channel ?? null,
    mention_channel: $("#approval-messages-mention").checked,
  });
  if (body === open.previewed) return;
  open.previewed = body;
  const ask = ++open.previewAsks;
  const box = $("#approval-messages-preview");
  const note = $("#approval-messages-preview-note");
  note.className = "muted small";
  note.textContent = box.textContent ? "Updating the preview…" : "Loading the preview…";
  try {
    const reply = await api("/api/approval-messages/preview", { method: "POST", body });
    if (!approvalOpen(open) || ask !== open.previewAsks) return;
    box.textContent = reply.text;
    note.textContent = `${reply.to ? `In ${reply.to}. ` : "No channel is chosen yet. "}${reply.note}`;
  } catch (err) {
    if (!approvalOpen(open) || ask !== open.previewAsks) return;
    open.previewed = null;
    box.textContent = "";
    note.className = "warn-text small";
    note.textContent = `Couldn't make the preview: ${err.message}`;
  }
}

/// Shows the agent's refusal `err` in the dialog, at the channel when it is about it.
function approvalRefused(err) {
  showRequestError($("#approval-messages-error"), err);
  if (err.body?.field !== "channel" && err.body?.field !== "channels") return;
  const field = document.getElementById(approvalChannelField());
  field.setAttribute("aria-invalid", "true");
  field.setAttribute("data-refused", "");
  field.focus();
}

/// Sends the made-up message to the owner alone, with the values typed, which stay unsaved.
async function approvalTest(e) {
  const open = approvalMessages.dialog;
  const button = e.currentTarget;
  if (buttonBusy(button)) return;
  approvalClear();
  const said = $("#approval-messages-test-said");
  if (!formReady($("#approval-messages-form"), () => approvalChannelProblems(true, "choose one first: the test says where the messages would go"))) return;
  const typed = approvalTyped();
  const show = (text, kind) => {
    if (!approvalOpen(open)) {
      toast(text, kind === "warn-text" ? "error" : "");
      return;
    }
    said.className = `small ${kind}`;
    said.textContent = approvalTyped() === typed ? text : `With the values before your last change: ${text}`;
    // It is under the button, which may be at the end of what the dialog shows of its fields.
    said.scrollIntoView?.({ block: "nearest" });
  };
  try {
    const reply = await busyButton(button, "Sending…", () => api("/api/approval-messages/test", {
      method: "POST",
      body: JSON.stringify({
        repo: open.row.repo, channel: approvalChannel(open).channel, mention_channel: $("#approval-messages-mention").checked,
      }),
    }));
    show(reply.line, reply.result === "sent" ? "" : "warn-text");
  } catch (err) {
    if (err.unanswered || err.late) {
      show(`${err.message} It isn't known whether the test was sent: look in your inbox before you send another.`, "warn-text");
    } else if (approvalOpen(open)) {
      approvalRefused(err);
    } else {
      toast(err.message, "error");
    }
  }
}

/// What Save changes: only the values that differ from the saved ones.
function approvalChange(open) {
  const { row } = open;
  const change = {};
  const on = $("#approval-messages-on").checked;
  const mention = $("#approval-messages-mention").checked;
  const { channel } = approvalChannel(open);
  if (on !== row.on) change.on = on;
  if (!approvalSameChannel(channel, row.channel)) change.channel = channel;
  if (mention !== row.mention_channel) change.mention_channel = mention;
  return change;
}

/// What the owner is asked before `change` makes the messages of `repo` reach more: the title and
/// the action, as the agent says the effect.
function approvalAsk(repo, change) {
  if (change.on) return { title: `Turn on messages to the code owners of ${repo}?`, confirm: "Turn on messages", irreversible: true };
  if (change.channel) return { title: `Change the channel for messages of ${repo}?`, confirm: "Change the channel", irreversible: true };
  if (change.mention_channel) return { title: `Mention the whole channel for ${repo}?`, confirm: "Mention the whole channel", irreversible: true };
  return { title: `Change the messages to the code owners of ${repo}?`, confirm: "Change the messages", irreversible: true };
}

async function submitApprovalMessages(e) {
  e.preventDefault();
  const open = approvalMessages.dialog;
  const button = $("#approval-messages-save");
  const dialog = $("#approval-messages-dialog");
  if (!open || buttonBusy(button)) return;
  const { repo } = open.row;
  approvalClear();
  const problems = () => approvalChannelProblems($("#approval-messages-on").checked, "choose one, or turn the messages off here");
  if (!formReady($("#approval-messages-form"), problems)) return;
  const change = approvalChange(open);
  if (!Object.keys(change).length) {
    dialog.close();
    return;
  }
  try {
    const reply = await busyButton(button, "Saving…", () => approvalAgreed(approvalAsk(repo, change),
      (agreed) => api("/api/approval-messages", {
        method: "PUT", body: JSON.stringify({ repo, ...change, ...(agreed ? { agreed } : {}) }),
      }), () => approvalOpen(open)));
    if (!reply) return;
    const warned = approvalChanged(reply);
    if (approvalOpen(open)) dialog.close();
    toast(warned ? `Saved the messages of ${repo}, with a warning in its row` : `Saved the messages of ${repo}`);
  } catch (err) {
    if (approvalOpen(open)) approvalRefused(err);
    else toast(err.message, "error");
    // The change may have been saved without its answer: the row shows what is.
    if (err.unanswered || err.late) loadApprovalMessages();
  }
}

onDialogReady("#approval-messages-dialog", () => {
  const form = $("#approval-messages-form");
  form.addEventListener("submit", submitApprovalMessages);
  form.addEventListener("input", approvalEdited);
  form.addEventListener("change", approvalEdited);
  $("#approval-messages-test").addEventListener("click", approvalTest);
  $("#approval-messages-cancel").addEventListener("click", () => $("#approval-messages-dialog").close());
  $("#approval-messages-dialog").addEventListener("close", () => {
    const open = approvalMessages.dialog;
    if (!open) return;
    clearTimeout(open.timer);
    approvalMessages.dialog = null;
    approvalFocus(open.row.repo, "edit");
  });
});
