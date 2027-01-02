// ---------- Settings › Merging › Ask code owners for approval (#4783) ----------
// One row for each repository: whether a Teams channel gets messages that ask a pull request's
// code owners for their approval and whether those who can give it get them by mail, where each
// value comes from with its own Reset, its last change with History…, and the last messages.
// Edit… and Set up… open a dialog with one Save: the channel (chosen or typed), mention the
// whole channel, mail, the reminder with its working hours, a preview, and a test to the owner
// alone. Confirm people… in it opens another, where the owner says whose login each code owner
// is (openApprovalPeople). The API is src/ui/approval_messages.rs. Names from Teams and GitHub,
// the preview and the agent's words are shown as text, never as markup. A pull request step's
// card says what became of its own message in one line (approvalCardNode), with Not this one
// while it waits, and under a sent one what becomes of its reminder, with Don't remind. Ask for
// approval…, here and in the More… menu of that card, sends one message for any open pull
// requests, shown first (openApprovalAsk).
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

const APPROVAL_DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// The working hours a reminder waits when it is turned on, until the owner gives others.
const APPROVAL_REMIND_HOURS = 8;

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
  // Only the owner at this machine can ask.
  const ask = $("#approval-ask-open")?.closest(".approval-ask-open");
  if (ask) ask.hidden = info?.can_change === false;
  if (info && typeof settingsHistoryWatch === "function") {
    settingsHistoryWatch("approval_messages.", info.repos.map((r) => [r.repo, r.on, r.channel, r.mention_channel, r.mail, r.remind, r.working_hours,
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
    if (info?.messages_unread) {
      nodes.push(el("p", { class: "warn-text small", id: "approval-messages-unread" }, ...wholeWords(info.messages_unread)));
    }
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
  const target = scope.querySelector(action === "history" ? "[data-history-open]" : `[data-action="${action}"]`)
    ?? scope.querySelector(`[data-origin-key="${value}"]`) ?? scope.querySelector('button[data-action="edit"]')
    ?? scope.querySelector("button") ?? heading;
  if (target === heading) heading.setAttribute("tabindex", "-1");
  target.focus({ preventScroll: true });
}

/// The repository's last messages, newest first: when one was last sent, and for each when, for
/// which pull requests, how it ended (why it can't be sent, say), and a link to it in Teams once
/// it was sent.
function approvalLast(row) {
  if (!row.messages?.length) return null;
  const last = row.messages.find((message) => message.state === "sent");
  const link = (url, text, label, action) => (/^https:\/\//.test(url ?? "")
    ? externalLink(url, text, label, { "data-action": action }) : text && el("span", { text }));
  return el("div", { class: "approval-last small" },
    el("p", { class: "muted", text: last ? `Last messages · last sent ${stamp(last.at_ms)}` : "Last messages" }),
    el("ul", { class: "setting-origins", role: "list", "aria-label": `Last messages of ${row.repo}` },
      row.messages.map((message) => el("li", {},
        el("span", { class: "muted", text: stamp(message.at_ms) }),
        message.pulls.map((pull) => link(pull.url, `#${pull.number}`, `#${pull.number} of ${row.repo}`,
          `pull-${message.at_ms}-${pull.number}`)),
        el("span", { class: message.state === "sent" || message.state === "sending" ? null : "warn-text", text: message.text }),
        message.link ? link(message.link, "Open in Teams", `Open in Teams: message of ${stamp(message.at_ms)}`,
          `teams-${message.at_ms}`) : null))));
}

/// After how many working hours the messages of `row` are followed by a reminder; 0 for none.
function approvalRemindHours(row) {
  return row.remind === "off" ? 0 : parseInt(row.remind, 10);
}

function approvalRow(row, canChange) {
  const { repo, origins } = row;
  const busy = approvalMessages.busy.get(repo);
  const said = approvalMessages.said.get(repo);
  const problem = approvalMessages.problems.get(repo);
  const limits = row.limits.filter((limit) => !row.shown.includes(limit));
  const reminds = approvalRemindHours(row);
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
        ? value("mention_channel", "Mention the whole channel", row.mention_channel ? "on" : "off") : null,
      row.mail || origins.mail?.source === "set" ? value("mail", "Mail", row.mail ? "on" : "off") : null,
      reminds || origins.remind?.source === "set"
        ? value("remind", "Reminder", reminds ? `after ${reminds} working ${reminds === 1 ? "hour" : "hours"}` : "off") : null,
      reminds || origins.working_hours?.source === "set"
        ? value("working_hours", "Working hours", row.working_hours_shown) : null),
    typeof settingsHistoryHolder === "function"
      ? settingsHistoryHolder(`approval_messages.${repo.toLowerCase()}.`, `the messages to the code owners of ${repo}`) : null,
    limits.length ? el("p", { class: "muted small", text: `${row.on ? "Also limited by" : "Limited by"}: ${limits.join("; ")}` }) : null,
    said ? el("div", { class: "approval-said small" },
      said.warnings.map((text) => el("p", { class: "warn-text", text: `Warning: ${text}` })),
      said.unknown ? el("p", { class: "muted", text: `Not known yet: ${said.unknown}` }) : null) : null,
    problem ? el("p", { class: "form-error", role: "alert", text: problem.text }) : null,
    approvalLast(row),
    canChange ? el("div", { class: "approval-actions" },
      button("edit", row.channel || row.mail ? "Edit…" : "Set up…", "", () => approvalStart(row), {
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
  // A change's answer doesn't list the last messages.
  if (info) info.repos = info.repos.map((r) => (r.repo === row.repo ? { ...row, messages: r.messages } : r));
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
/// (they turn on, go to another channel or by mail, or start to mention the whole one), the agent first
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

// ---------- the line on a pull request step's card ----------

/// The running pull request steps whose cards were drawn, by task. Each has its pull request
/// (`repo` as HOST/SLUG, `number`), what the agent said last of its message (`card`), why it
/// couldn't be read (`error`), why one of its buttons failed (`problem`, { text, unsure, kind })
/// and which one runs (`going`, its kind: see approvalStop), whether its step reports that it waits for an approval or can't tell
/// (`waits`), and `node`, the element of its card that says so: it changes in place, as Tasks
/// keeps the card of a step that didn't change.
function approvalCards() {
  approvalCards.state ??= new Map();
  return approvalCards.state;
}

/// The open pull request of running step `t` as the API names it, or null.
function approvalPullOf(t) {
  if (t.status !== "running" || !t.pull_request || t.plan == null || t.for_peer) return null;
  const pull = approvalPullNamed(t);
  return pull && { repo: pull.repo, number: pull.number };
}

/// Step `t`'s pull request: its repository as the API names it, its number and its link, or null.
function approvalPullNamed(t) {
  const pull = t.progress?.pull ?? t.pull ?? t.card?.continuing_pull;
  const url = pull?.url ?? "";
  const github = /^https:\/\/([^/?#]+)\/([^/?#]+\/[^/?#]+)\/pull\/\d+/.exec(url);
  const azure = /^https:\/\/([^/?#]+)\/([^/?#]+\/[^/?#]+)\/_git\/([^/?#]+)\/pullrequest\/\d+/.exec(url);
  const [page, host, slug, name] = github ?? azure ?? [];
  if (!host || !pull.number) return null;
  try {
    // A worker reports the address: only the pull request's own page of it counts.
    return { repo: `${host.toLowerCase()}/${decodeURIComponent(name ? `${slug}/${name}` : slug)}`, number: pull.number, url: page };
  } catch {
    return null;
  }
}

/// What step `t`'s card says of the message that asks for its pull request's approval, or null
/// for a step without one. It is read when the card is first drawn and once the step reports
/// something else of its approval.
function approvalCardNode(t) {
  const cards = approvalCards();
  const pull = approvalPullOf(t);
  let entry = cards.get(t.id);
  if (entry && (entry.repo !== pull?.repo || entry.number !== pull.number)) {
    approvalCardForget(entry);
    entry = null;
  }
  if (!pull) return null;
  if (!entry) {
    entry = {
      ...pull, id: t.id, card: null, error: null, problem: null, going: null, node: null,
      waits: false, reports: null, expects: false, tries: 0, asks: 0, reading: false, again: false, timer: null,
    };
    cards.set(t.id, entry);
  }
  const approval = t.progress?.approval;
  entry.waits = Boolean(approval?.needed || approval?.unread);
  entry.node = el("div", { class: "approval-card" });
  drawApprovalCard(entry);
  const reports = JSON.stringify([approval ?? null, t.progress?.approvals?.ready ?? null]);
  if (entry.reports !== reports) {
    // The boss acts on a report a moment after the page has it: with one, `none` is read again.
    Object.assign(entry, { reports, expects: !approval || entry.waits, tries: 0 });
    approvalCardRead(entry);
  }
  return entry.node;
}

/// What `card` says: of the channel's message, and of its mail where that says something else.
function approvalCardParts(card) {
  return [card, card?.mail].filter((part) => part && part.state !== "none");
}

function approvalCardWaits(card) {
  return approvalCardParts(card).some((part) => part.state === "waiting");
}

/// What `card` says of the reminders: one for each message that was sent, the way it went.
function approvalCardReminders(card) {
  return approvalCardParts(card).map((part) => part.reminder).filter(Boolean);
}

/// Whether `reminder` can still go out: it waits until it is due, or until what stops it is over.
function approvalReminderWaits(reminder) {
  return reminder.state === "waiting" || (reminder.state === "cant-send" && reminder.pending === true);
}

/// What the button of `kind` on a card stops for its pull request: `not-this` its message while
/// it waits, `dont-remind` its reminder. `waits(card)` is whether there is still something to
/// stop, `said(card)` what became of it, and `ask` what confirmDialog asks first.
function approvalStop(kind, { repo, number }) {
  if (kind === "dont-remind") {
    return {
      path: "dont-remind", label: "Don't remind", busy: "Stopping it…",
      hint: "Asks first: no reminder follows for this pull request's approval",
      waits: (card) => approvalCardReminders(card).some(approvalReminderWaits),
      said: approvalCardReminders,
      ask: {
        title: `Send no reminder for pull request #${number}?`,
        body: `The code owners of ${repo} get no reminder for it, in the channel or by mail, and this can't be undone. `
          + "What was already sent stays. Until you confirm, the reminder can still go out.",
        confirm: `Don't remind for #${number}`, irreversible: true,
      },
      missed: `The reminder for pull request #${number} wasn't stopped.`, gone: "No reminder waits for it any more.",
    };
  }
  return {
    path: "leave-out", label: "Not this one", busy: "Leaving it out…",
    hint: "Asks first: no message asks for this pull request's approval",
    waits: approvalCardWaits, said: approvalCardParts,
    ask: {
      title: `Send no message for pull request #${number}?`,
      body: `Proofkin leaves it out of every later message to the code owners of ${repo}, and this can't be undone. `
        + "The pull request and its review requests stay as they are. Until you confirm, the message can still go out.",
      confirm: `Leave out #${number}`, irreversible: true,
    },
    missed: `Pull request #${number} wasn't left out.`, gone: "No message waits for it any more.",
  };
}

/// When something is to come, within a sentence: "today at 14:00", "tomorrow at 09:00" or
/// "on Mar 3 at 09:00".
function approvalWhen(ms) {
  const day = new Date(ms).toDateString();
  const next = new Date(Date.now());
  next.setDate(next.getDate() + 1);
  if (day === stampDay()) return `today at ${clock(ms)}`;
  if (day === next.toDateString()) return `tomorrow at ${clock(ms)}`;
  return `on ${stamp(ms).replace(/, (?=[^,]*$)/, " at ")}`;
}

function approvalCardForget(entry) {
  clearTimeout(entry.timer);
  if (approvalCards().get(entry.id) === entry) approvalCards().delete(entry.id);
}

/// Reads again what became of the messages the cards show, as one was sent, a setting changed or
/// the page connected again. A step that ended is forgotten.
function approvalCardsRead() {
  for (const entry of [...approvalCards().values()]) {
    entry.tries = 0;
    approvalCardAgain(entry);
  }
}

function approvalCardAgain(entry) {
  const t = state.tasks.find((task) => task.id === entry.id);
  if (t && approvalPullOf(t)) return approvalCardRead(entry);
  approvalCardForget(entry);
  return null;
}

/// Reads `entry`'s message, one read at a time: one asked for meanwhile follows it. An answer
/// from before one of its buttons' is dropped.
async function approvalCardRead(entry) {
  if (entry.reading || entry.going) {
    entry.again = true;
    return;
  }
  clearTimeout(entry.timer);
  entry.reading = true;
  do {
    entry.again = false;
    const { asks } = entry;
    let card = null;
    let error = null;
    try {
      card = await api(`/api/approval-messages/pull?repo=${encodeURIComponent(entry.repo)}&number=${entry.number}`);
    } catch (err) {
      error = err.message;
    }
    if (approvalCards().get(entry.id) !== entry) return;
    if (asks === entry.asks) approvalCardTake(entry, card, error);
  } while (entry.again && !entry.going);
  entry.reading = false;
  approvalCardNext(entry);
}

/// Shows `card`, or that it couldn't be read. A later change is said once to screen readers.
function approvalCardTake(entry, card, error = null) {
  const before = entry.card;
  entry.error = error;
  if (card) {
    entry.card = card;
    if (entry.problem && (entry.problem.unsure || !approvalStop(entry.problem.kind, entry).waits(card))) entry.problem = null;
  }
  const focused = entry.node.contains(document.activeElement);
  drawApprovalCard(entry);
  // That a reminder will follow comes with its message: only what becomes of it is news.
  const pairs = before && card ? [[before, card], [before.mail, card.mail],
    ...[[before, card], [before.mail, card.mail]].map((two) => two.map((part) => part?.reminder)).filter(([was]) => was)] : [];
  const news = pairs.filter(([was, now]) => now?.text && now.state !== was?.state).map(([, now]) => now.text).join(" ");
  if (news && entry.node.isConnected && !focused) announcePolitely(`Pull request #${entry.number}: ${news}`);
}

/// Reads `entry` again later, where no event says that its state changed.
function approvalCardNext(entry) {
  clearTimeout(entry.timer);
  entry.timer = null;
  if (approvalCards().get(entry.id) !== entry || entry.going) return;
  const { card, tries } = entry;
  const waitFor = ({ state, at_ms: at }) => {
    if (state === "waiting") {
      const due = at - Date.now();
      return tries === 0 ? 3000 : due > 0 ? Math.min(due + 3000, 3_600_000) : 60_000;
    }
    if (state === "sending") return 15_000;
    if (state === "cant-send") return 600_000;
    // The boss looks every 30 seconds at what waits.
    return state === "none" && entry.expects ? [3000, 35_000][tries] ?? null : null;
  };
  const waits = entry.error ? [60_000] : [card, card.mail, ...approvalCardReminders(card)].filter(Boolean)
    .map(waitFor).filter((wait) => wait !== null);
  if (!waits.length) return;
  entry.timer = setTimeout(() => {
    entry.tries += 1;
    approvalCardAgain(entry);
  }, Math.min(...waits));
}

/// Draws `entry`'s line into its node, unless it says the same already. A control that had the
/// focus keeps it; once it is gone, the line has it, else the step's card.
function drawApprovalCard(entry) {
  const { id, node, card, error, problem, going, number } = entry;
  const parts = approvalCardParts(card);
  const ahead = (part) => part?.state === "waiting" && part.at_ms > Date.now();
  const waits = parts.map(ahead);
  const says = JSON.stringify([card, error, problem, going, waits, parts.map((part) => ahead(part.reminder)), stampDay()]);
  if (node.approvalSays === says) return;
  node.approvalSays = says;
  const active = node.contains(document.activeElement) ? document.activeElement : null;
  const nodes = [];
  const button = (kind) => {
    const { label, busy, hint } = approvalStop(kind, entry);
    const words = going === kind ? busy : label;
    return el("button", {
      type: "button", class: "btn small", "data-focus": `approval-${kind}:${id}`, title: hint,
      "aria-label": `${words} ${kind === "dont-remind" ? "for " : ""}pull request #${number}`,
      "aria-disabled": going && "true", ...drawnBusy(going === kind), onclick: () => approvalStopAsk(entry, kind),
    }, words);
  };
  const tones = {
    sent: " sent", "cant-send": " warns", "may-have-been-sent": " warns", unreported: " warns", "left-out": " quiet", off: " quiet",
  };
  // One Not this one leaves it out of both, and one Don't remind stops both reminders.
  const first = parts.find((part) => part.state === "waiting");
  const firstReminder = approvalCardReminders(card).find(approvalReminderWaits);
  for (const [i, part] of parts.entries()) {
    const tone = tones[part.state] ?? "";
    let text = part.text;
    if (waits[i]) text += ` It goes out at ${stamp(part.at_ms)} or later.`;
    else if (part.at_ms && part.state !== "waiting") text += ` (${stamp(part.at_ms)})`;
    nodes.push(el("p", { class: `task-progress approval-line${tone}`, tabindex: "-1", "data-focus": `approval${i ? "-mail" : ""}:${id}` },
      el("span", {}, ...wholeWords(text)),
      /^https:\/\//.test(part.link ?? "") ? externalLink(part.link, "Open in Teams",
        `Open in Teams: the message for pull request #${number}`, { "data-focus": `approval-link:${id}` }) : null,
      part === first ? button("not-this") : null));
    const { reminder } = part;
    if (!reminder) continue;
    let then = reminder.text;
    // Only a mail says whom it left out.
    if (ahead(reminder)) then = `Reminds them${part.left_out ? " by mail" : ""} ${approvalWhen(reminder.at_ms)}, unless the approval comes first.`;
    else if (reminder.at_ms && reminder.state !== "waiting") then += ` (${stamp(reminder.at_ms)})`;
    nodes.push(el("p", {
      class: `task-progress approval-line${tones[reminder.state] ?? ""}`, tabindex: "-1", "data-reminder": "",
      "data-focus": `approval${i ? "-mail" : ""}-reminder:${id}`,
    },
      el("span", {}, ...wholeWords(then)),
      /^https:\/\//.test(reminder.link ?? "") ? externalLink(reminder.link, "Open in Teams",
        `Open in Teams: the reminder for pull request #${number}`, { "data-focus": `approval-reminder-link:${id}` }) : null,
      reminder === firstReminder ? button("dont-remind") : null));
  }
  if (problem) nodes.push(el("p", { class: "form-error", role: "alert", text: problem.text }));
  // Until something was read, only a step that waits for an approval says that it couldn't be.
  if (error && (nodes.length || (!card && entry.waits))) {
    nodes.push(el("p", { class: "form-error approval-line", role: "alert" },
      el("span", { text: `Couldn't read what became of the message for its approval: ${error}` }),
      el("button", {
        type: "button", class: "btn small", "data-focus": `approval-again:${id}`,
        "aria-label": `Try again to read the message for pull request #${number}`,
        onclick: (e) => busyButton(e.currentTarget, "Trying again…", () => approvalCardRead(entry)),
      }, "Try again")));
  }
  const step = node.closest("[data-task]");
  node.replaceChildren(...nodes);
  node.hidden = nodes.length === 0;
  if (!active) return;
  const key = active.getAttribute("data-focus");
  const same = [...node.querySelectorAll("[data-focus]")].find((n) => n.getAttribute("data-focus") === key);
  const line = key?.startsWith("approval-dont-remind:") ? node.querySelector("[data-reminder]") : null;
  (same ?? line ?? node.querySelector("p[tabindex]") ?? step)?.focus({ preventScroll: true });
}

/// Not this one and Don't remind, by `kind`: once confirmed, as nothing takes it back, no
/// message asks for the approval of `entry`'s pull request any more, or no reminder follows.
/// What was sent while it asked is said, and nothing changes.
async function approvalStopAsk(entry, kind) {
  if (entry.going) return;
  const { id, repo, number } = entry;
  const stop = approvalStop(kind, entry);
  const current = () => approvalCards().get(id) === entry;
  const find = (key) => [...entry.node.querySelectorAll("[data-focus]")].find((n) => n.getAttribute("data-focus") === key);
  const yes = await confirmDialog({
    ...stop.ask,
    focusFallback: () => find(`approval-${kind}:${id}`) ?? (kind === "dont-remind" ? entry.node.querySelector("[data-reminder]") : null)
      ?? entry.node.querySelector("button") ?? entry.node.querySelector("p[tabindex]"),
  });
  if (!yes || !current() || entry.going) return;
  if (!stop.waits(entry.card)) {
    const said = stop.said(entry.card).map((part) => part.text).join(" ");
    toast(`${stop.missed} ${said || stop.gone}`, "error");
    return;
  }
  Object.assign(entry, { going: kind, problem: null });
  drawApprovalCard(entry);
  try {
    const card = await api(`/api/approval-messages/${stop.path}`, { method: "POST", body: JSON.stringify({ repo, number }) });
    Object.assign(entry, { going: null, asks: entry.asks + 1 });
    approvalCardTake(entry, card);
  } catch (err) {
    const unsure = Boolean(err.unanswered || err.late);
    Object.assign(entry, { going: null, problem: { text: err.message, unsure, kind } });
    if (unsure) entry.again = true;
    drawApprovalCard(entry);
  }
  if (!current() || entry.reading) return;
  if (entry.again) await approvalCardRead(entry);
  else approvalCardNext(entry);
}

// ---------- the dialog ----------

function approvalStart(row) {
  if (approvalMessages.busy.has(row.repo)) return;
  const dialog = prepareDialog("#approval-messages-dialog");
  const form = $("#approval-messages-form");
  const open = {
    row, teams: null, channels: null, asks: 0, previewAsks: 0, previewed: null, timer: null, start: "",
    hours: "", people: null, peopleAsks: 0, person: "", removing: null,
  };
  approvalMessages.dialog = open;
  form.reset();
  for (const field of form.querySelectorAll("[data-problem-for]")) {
    fieldProblem(document.getElementById(field.getAttribute("data-problem-for")), "");
  }
  $("#approval-messages-h").textContent = `Messages to the code owners of ${row.repo}`;
  $("#approval-messages-on").checked = row.on || !(row.channel || row.mail);
  $("#approval-messages-mention").checked = row.mention_channel;
  $("#approval-messages-mail").checked = Boolean(row.mail);
  $("#approval-messages-remind").checked = row.remind !== "off";
  $("#approval-messages-remind-after").value = String(approvalRemindHours(row) || APPROVAL_REMIND_HOURS);
  const { days, from, to, zone } = row.working_hours_parts;
  for (const day of APPROVAL_DAYS) $(`#approval-messages-day-${day}`).checked = days.includes(day);
  $("#approval-messages-from").value = from;
  $("#approval-messages-to").value = to;
  $("#approval-messages-zone").value = zone ?? "";
  $("#approval-messages-remind-fields").hidden = row.remind === "off";
  open.hours = approvalHours();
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
  approvalPeopleRead(open);
  $("#approval-messages-on").focus();
}

/// Whether `open` is still what the dialog shows, after a wait.
function approvalOpen(open) {
  return approvalMessages.dialog === open && $("#approval-messages-dialog").open;
}

/// What the form holds, to tell whether it changed.
function approvalTyped() {
  return JSON.stringify([
    $("#approval-messages-on").checked, $("#approval-messages-mention").checked, $("#approval-messages-mail").checked,
    $("#approval-messages-way-pick").checked
      ? [$("#approval-messages-team").value ?? "", $("#approval-messages-channel").value ?? ""]
      : [$("#approval-messages-type-team").value.trim(), $("#approval-messages-type-channel").value.trim()],
    approvalRemind(), approvalRemind() === "off" ? "" : approvalHours(),
  ].flat());
}

/// The reminder as the form has it: "off", or "8h". Its working hours count only while it is on.
function approvalRemind() {
  return $("#approval-messages-remind").checked ? `${$("#approval-messages-remind-after").value.trim()}h` : "off";
}

/// The minutes from midnight of a time such as "09:00", up to 24:00; null for anything else.
function approvalMinutes(text) {
  const [, hours, minutes] = /^(\d{1,2}):([0-5]\d)$/.exec(text.trim()) ?? [];
  const at = Number(hours) * 60 + Number(minutes);
  return at <= 24 * 60 ? at : null;
}

/// The working hours as the form has them, as the agent reads them: "mon,tue 09:00-17:00", with
/// the time zone if one is given.
function approvalHours() {
  const days = APPROVAL_DAYS.filter((day) => $(`#approval-messages-day-${day}`).checked);
  const time = (id) => $(id).value.trim().padStart(5, "0");
  const zone = $("#approval-messages-zone").value.trim();
  return `${days.join(",")} ${time("#approval-messages-from")}-${time("#approval-messages-to")}${zone ? ` ${zone}` : ""}`;
}

/// What is wrong with the reminder's fields, while it is on. The agent knows the time zones.
function approvalReminderProblems() {
  if (!$("#approval-messages-remind").checked) return [];
  const problems = [];
  const after = Number($("#approval-messages-remind-after").value.trim());
  if (!Number.isInteger(after) || after < 1 || after > 40) {
    problems.push({ field: "approval-messages-remind-after", text: "give a whole number from 1 to 40" });
  }
  if (!APPROVAL_DAYS.some((day) => $(`#approval-messages-day-${day}`).checked)) {
    problems.push({ field: "approval-messages-day-mon", text: "choose this or another working day" });
  }
  const from = approvalMinutes($("#approval-messages-from").value);
  const to = approvalMinutes($("#approval-messages-to").value);
  if (from === null) problems.push({ field: "approval-messages-from", text: "give a time such as 09:00" });
  if (to === null) problems.push({ field: "approval-messages-to", text: "give a time such as 17:00" });
  else if (from !== null && to - from < 60) {
    problems.push({ field: "approval-messages-to", text: "give a time at least an hour after From, on the same day" });
  }
  return problems;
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
    if (e.target.id === "approval-messages-remind") $("#approval-messages-remind-fields").hidden = !e.target.checked;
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
    mention_channel: $("#approval-messages-mention").checked, mail: $("#approval-messages-mail").checked,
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
    const place = reply.to ? `In ${reply.to}. ` : reply.subject ? "No channel: only by mail. " : "No channel is chosen yet. ";
    note.textContent = `${place}${reply.subject ? `The mail's subject: ${reply.subject}. ` : ""}${reply.note}`;
  } catch (err) {
    if (!approvalOpen(open) || ask !== open.previewAsks) return;
    open.previewed = null;
    box.textContent = "";
    note.className = "warn-text small";
    note.textContent = `Couldn't make the preview: ${err.message}`;
  }
}

/// Shows the agent's refusal `err` in the dialog, at the field it is about. Of the working hours
/// only the time zone isn't checked before.
function approvalRefused(err) {
  showRequestError($("#approval-messages-error"), err);
  const about = {
    channel: approvalChannelField(), channels: approvalChannelField(),
    remind: "approval-messages-remind-after", working_hours: "approval-messages-zone",
  }[err.body?.field];
  const field = about && document.getElementById(about);
  if (!field || field.closest("[hidden]")) return;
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
  if (!formReady($("#approval-messages-form"), () => approvalChannelProblems(!$("#approval-messages-mail").checked,
    "choose one first, or turn mail on: the test says where the messages would go"))) return;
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
        mail: $("#approval-messages-mail").checked,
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
  const mail = $("#approval-messages-mail").checked;
  const { channel } = approvalChannel(open);
  if (on !== row.on) change.on = on;
  if (!approvalSameChannel(channel, row.channel)) change.channel = channel;
  if (mention !== row.mention_channel) change.mention_channel = mention;
  if (mail !== Boolean(row.mail)) change.mail = mail;
  const remind = approvalRemind();
  if (remind !== row.remind) change.remind = remind;
  if (remind !== "off" && approvalHours() !== open.hours) change.working_hours = approvalHours();
  return change;
}

/// What the owner is asked before `change` makes the messages of `repo` reach more: the title and
/// the action, as the agent says the effect.
function approvalAsk(repo, change) {
  if (change.on) return { title: `Turn on messages to the code owners of ${repo}?`, confirm: "Turn on messages", irreversible: true };
  if (change.channel) return { title: `Change the channel for messages of ${repo}?`, confirm: "Change the channel", irreversible: true };
  if (change.mention_channel) return { title: `Mention the whole channel for ${repo}?`, confirm: "Mention the whole channel", irreversible: true };
  if (change.mail) return { title: `Mail the code owners of ${repo} too?`, confirm: "Turn on mail", irreversible: true };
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
  const problems = () => [
    ...approvalChannelProblems($("#approval-messages-on").checked && !$("#approval-messages-mail").checked,
      "choose one, turn mail on, or turn the messages off here"),
    ...approvalReminderProblems(),
  ];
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
  $("#approval-messages-people").addEventListener("click", openApprovalPeople);
  $("#approval-messages-cancel").addEventListener("click", () => $("#approval-messages-dialog").close());
  $("#approval-messages-dialog").addEventListener("close", () => {
    const open = approvalMessages.dialog;
    if (!open) return;
    clearTimeout(open.timer);
    approvalMessages.dialog = null;
    approvalFocus(open.row.repo, "edit");
  });
});

// ---------- who the code owners are ----------
// GitHub gives a code owner's login alone. The owner says here whose it is: a name, and an
// address the organization's directory knows, which lets messages mention them and mail reach
// them. Nothing is saved before the owner confirmed it in the agent's words.

/// The host of the repository the dialog is about, which people are kept by.
function approvalPeopleHost(open) {
  return open.row.repo.split("/")[0];
}

/// Reads who is confirmed and how far that covers the repository's CODEOWNERS, which may take a
/// while. Until then, and when it fails, what was read before still shows.
async function approvalPeopleRead(open) {
  const ask = ++open.peopleAsks;
  const before = open.people?.info ?? null;
  open.people = { info: before, error: null, loading: true };
  approvalPeopleShow(open);
  let next;
  try {
    const info = await api(`/api/approval-messages/people?repo=${encodeURIComponent(open.row.repo)}`);
    next = { info, error: null, loading: false };
  } catch (err) {
    next = { info: before, error: err.message, loading: false };
  }
  if (!approvalOpen(open) || ask !== open.peopleAsks) return;
  open.people = next;
  approvalPeopleShow(open);
}

/// How many of the people CODEOWNERS names are confirmed, in a sentence.
function approvalPeopleWords({ owners }) {
  if (!owners) return "";
  if (owners.unread) return `${owners.text.replace(/\.$/, "")}. You can still confirm people by their login.`;
  if (!owners.people) return owners.teams.length ? "CODEOWNERS names only teams, not a person." : "CODEOWNERS names no one.";
  const without = owners.without_address.length;
  return `CODEOWNERS: ${owners.confirmed} confirmed${without ? `, ${without} of them without an address` : ""}, ${owners.unconfirmed.length} not confirmed.`;
}

/// Shows what was read of the people in both dialogs.
function approvalPeopleShow(open) {
  const { info, error, loading } = open.people;
  const said = $("#approval-messages-people-said");
  const refocus = said.contains(document.activeElement);
  said.replaceChildren(...(loading ? [el("p", { class: "muted small", text: "Looking up its code owners…" })]
    : error ? [el("p", { class: "warn-text small", text: `Couldn't look up its code owners: ${error}` }),
      el("button", { type: "button", class: "btn small", "data-icon": "refresh", onclick: () => approvalPeopleRead(open) }, "Try again")]
      : [el("p", { class: "small", text: approvalPeopleWords(info) })]));
  if (refocus) $("#approval-messages-people").focus({ preventScroll: true });
  approvalPeopleList(open);
}

/// Draws the list of the people's dialog: who CODEOWNERS names that no one confirmed, who is
/// confirmed on its host, and the teams. A button that had the focus keeps it; once it is gone,
/// another of the same person has it, else the login's field.
function approvalPeopleList(open) {
  const box = $("#approval-people-list");
  if (!box) return;
  const { info, error, loading } = open.people;
  const host = approvalPeopleHost(open);
  const active = box.contains(document.activeElement) ? document.activeElement.getAttribute("data-person") : null;
  const button = (action, label, login, onclick, attrs = {}) => el("button", {
    type: "button", class: "btn small", "data-person": `${action}:${login}`, "aria-label": `${label} ${login}`, onclick, ...attrs,
  }, label);
  const rows = (id, heading, items) => [el("h3", { id, text: heading }), el("ul", { role: "list", "aria-labelledby": id }, items)];
  const nodes = [];
  if (error) {
    nodes.push(el("p", { class: "warn-text small", role: "alert", text: `Couldn't look up the code owners: ${error}` }),
      button("again", "Try again", "", () => approvalPeopleRead(open), { "data-icon": "refresh", "aria-label": null }));
  }
  if (loading && !info) nodes.push(el("p", { class: "muted small", text: "Looking up the code owners…" }));
  if (info) {
    const { owners } = info;
    const people = info.people.filter((person) => person.host === host);
    nodes.push(el("p", { class: "small", text: approvalPeopleWords(info) }));
    if (owners?.unconfirmed.length) {
      nodes.push(...rows("approval-people-unconfirmed-h", "Not confirmed", owners.unconfirmed.map((login) => el("li", {},
        el("span", { class: "mono", text: login }),
        button("confirm", "Confirm…", login, () => approvalPersonPick(open, { login }), { "data-icon": "invite" })))));
    }
    if (people.length) {
      nodes.push(...rows("approval-people-confirmed-h", `Confirmed on ${host}`, people.map((person) => {
        const going = open.removing === person.login;
        return el("li", {},
          el("span", {}, el("span", { class: "mono", text: person.login }), `: ${person.name}, ${person.address ?? "no address"}`,
            person.address && person.why_not ? el("span", { class: "warn-text", text: ` (not mentioned: ${person.why_not})` }) : null),
          button("edit", "Edit…", person.login, () => approvalPersonPick(open, person), { "data-icon": "edit" }),
          button("remove", going ? "Removing…" : "Remove…", person.login, () => approvalPersonRemove(open, person),
            { "data-icon": "trash", ...drawnBusy(going) }));
      })));
    } else nodes.push(el("p", { class: "muted small", text: `No one is confirmed on ${host} yet.` }));
    if (owners?.teams.length) {
      nodes.push(el("p", { class: "muted small", text: `Teams are only named, as their members aren't looked up: ${owners.teams.join(", ")}.` }));
    }
  }
  box.replaceChildren(...nodes);
  if (active) approvalPeopleFocus(active);
}

/// Focuses the list's button `key` ("edit:octocat"), else another of that person, else the
/// login's field.
function approvalPeopleFocus(key) {
  const buttons = [...$("#approval-people-list").querySelectorAll("[data-person]")];
  const of = (button) => button.getAttribute("data-person");
  const login = (text) => text.slice(text.indexOf(":") + 1).toLowerCase();
  (buttons.find((button) => of(button) === key) ?? buttons.find((button) => login(key) && login(of(button)) === login(key))
    ?? $("#approval-person-login")).focus({ preventScroll: true });
}

function openApprovalPeople() {
  const open = approvalMessages.dialog;
  const dialog = prepareDialog("#approval-people-dialog");
  if (!open || dialog.open) return;
  const host = approvalPeopleHost(open);
  $("#approval-people-h").textContent = `Who the code owners of ${open.row.repo} are`;
  $("#approval-person-login-hint").textContent = host === "dev.azure.com"
    ? "The address they sign in to Azure DevOps with." : `On ${host}, a person's: a team can't be confirmed.`;
  approvalPersonFill(open);
  approvalPeopleList(open);
  $("#approval-people-form").hasUnsavedChanges = () => approvalMessages.dialog !== null
    && approvalPersonTyped() !== approvalMessages.dialog.person;
  dialog.showModal();
  ($("#approval-people-list").querySelector("button") ?? $("#approval-person-login")).focus();
}

function approvalPersonTyped() {
  return JSON.stringify(["login", "name", "address"].map((field) => $(`#approval-person-${field}`).value.trim()));
}

function approvalPersonClear() {
  $("#approval-people-error").textContent = "";
  for (const field of $("#approval-people-form").querySelectorAll("[data-refused]")) {
    field.removeAttribute("data-refused");
    field.removeAttribute("aria-invalid");
  }
}

/// Puts a person's values in the form, or none.
function approvalPersonFill(open, { login = "", name = "", address = "" } = {}) {
  for (const field of ["login", "name", "address"]) fieldProblem($(`#approval-person-${field}`), "");
  approvalPersonClear();
  $("#approval-person-login").value = login;
  $("#approval-person-name").value = name;
  $("#approval-person-address").value = address ?? "";
  $("#approval-person-h").textContent = !login ? "Confirm a person" : name ? `Change who ${login} is` : `Confirm who ${login} is`;
  open.person = approvalPersonTyped();
}

/// Confirm… and Edit… of a row: fills the form in with that person, and asks before what is
/// typed there is lost.
async function approvalPersonPick(open, person) {
  if (buttonBusy($("#approval-people-save"))) return;
  if (approvalPersonTyped() !== open.person && !(await confirmDialog({
    title: "Discard what you typed about this person?", body: "It isn't saved, and is lost.",
    confirm: "Discard", cancel: "Keep editing", danger: true, irreversible: true,
  }))) return;
  if (!approvalPeopleOpen(open)) return;
  approvalPersonFill(open, person);
  $("#approval-person-name").focus();
}

function approvalPeopleOpen(open) {
  return approvalOpen(open) && $("#approval-people-dialog").open;
}

async function submitApprovalPerson(e) {
  e.preventDefault();
  const open = approvalMessages.dialog;
  const button = $("#approval-people-save");
  if (!open || buttonBusy(button)) return;
  approvalPersonClear();
  const value = (field) => $(`#approval-person-${field}`).value.trim();
  if (!formReady($("#approval-people-form"), () => [
    value("login") ? null : { field: "approval-person-login", text: "give whose name you confirm" },
    value("name") ? null : { field: "approval-person-name", text: "give the person's name" },
  ].filter(Boolean))) return;
  const host = approvalPeopleHost(open);
  const person = { host, login: value("login").replace(/^@/, ""), name: value("name"), address: value("address") || null };
  const typed = approvalPersonTyped();
  try {
    const saved = await busyButton(button, "Checking…", () => approvalAgreed(
      { title: `Is ${person.login} ${person.name}?`, confirm: `Confirm ${person.login}`, irreversible: true },
      (agreed) => api("/api/approval-messages/people", {
        method: "PUT", body: JSON.stringify({ ...person, ...(agreed ? { agreed } : {}) }),
      }), () => approvalPeopleOpen(open)));
    if (!saved) return;
    toast(`Confirmed ${saved.login} as ${saved.name}`);
    if (!approvalOpen(open)) return;
    approvalPeopleChanged(open, saved.login, saved);
    if (!approvalPeopleOpen(open) || approvalPersonTyped() !== typed) return;
    approvalPersonFill(open);
    approvalPeopleFocus(`edit:${saved.login}`);
  } catch (err) {
    if (!approvalPeopleOpen(open)) {
      toast(err.message, "error");
      return;
    }
    showRequestError($("#approval-people-error"), err);
    const field = ["login", "name", "address"].includes(err.body?.field) && $(`#approval-person-${err.body.field}`);
    if (field) {
      field.setAttribute("aria-invalid", "true");
      field.setAttribute("data-refused", "");
      field.focus();
    }
    if (err.unanswered || err.late) approvalPeopleRead(open);
  }
}

/// Shows `person` in place of who `login` was, or no one once removed, and counts again how far
/// CODEOWNERS is covered, which has to be read for that.
function approvalPeopleChanged(open, login, person) {
  const { info } = open.people;
  if (info) {
    const host = approvalPeopleHost(open);
    const same = (other) => other.toLowerCase() === login.toLowerCase();
    info.people = [...info.people.filter((other) => other.host !== host || !same(other.login)), ...(person ? [person] : [])]
      .sort((a, b) => a.login.localeCompare(b.login));
    if (person && info.owners) info.owners.unconfirmed = info.owners.unconfirmed.filter((other) => !same(other));
  }
  approvalPeopleRead(open);
}

async function approvalPersonRemove(open, person) {
  if (open.removing) return;
  const { host, login, name } = person;
  const yes = await confirmDialog({
    title: `Remove ${login}?`,
    body: `Messages to code owners no longer mention ${name}, and no mail reaches them, in any repository on ${host}. `
      + "Their address is deleted, also from the settings history.",
    confirm: `Remove ${login}`, danger: true, irreversible: true,
    focusFallback: () => $("#approval-people-list").querySelector("button") ?? $("#approval-person-login"),
  });
  if (!yes || open.removing || !approvalPeopleOpen(open)) return;
  approvalPersonClear();
  open.removing = login;
  approvalPeopleList(open);
  try {
    await api(`/api/approval-messages/people?host=${encodeURIComponent(host)}&login=${encodeURIComponent(login)}`, { method: "DELETE" });
    open.removing = null;
    toast(`Removed ${login}`);
    if (approvalOpen(open)) approvalPeopleChanged(open, login, null);
  } catch (err) {
    open.removing = null;
    if (!approvalPeopleOpen(open)) {
      toast(err.message, "error");
      return;
    }
    showRequestError($("#approval-people-error"), err);
    if (err.unanswered || err.late) approvalPeopleRead(open);
    else approvalPeopleList(open);
  }
}

onDialogReady("#approval-people-dialog", () => {
  const form = $("#approval-people-form");
  form.addEventListener("submit", submitApprovalPerson);
  form.addEventListener("input", approvalPersonClear);
  $("#approval-people-cancel").addEventListener("click", () => $("#approval-people-dialog").close());
  $("#approval-people-dialog").addEventListener("close", () => {
    if (approvalMessages.dialog) $("#approval-messages-people").focus({ preventScroll: true });
  });
});

// ---------- Ask for approval… ----------
// One message for open pull requests named by their links: looked up first, which sends
// nothing, then sent once as shown. When it would be another one by then, nothing is sent and
// the new one shows.

/// The menu of step `t`'s card while its pull request can be asked for, else null.
function approvalAskMenu(t) {
  if (typeof menuButton !== "function" || t.plan == null || t.for_peer || !t.pull_request || t.status === "done") return null;
  const pull = approvalPullNamed(t);
  if (!pull) return null;
  const id = `step-more-${t.id}`;
  return menuButton({
    id, label: "More…", ariaLabel: `More… for pull request #${pull.number}`,
    items: [{
      text: "Ask for approval…", hint: "In the repository's Teams channel, and by mail where that is on. You see the message first.",
      onclick: () => openApprovalAsk({
        link: pull.url, back: () => document.getElementById(id) ?? document.getElementById(`task-${t.id}`),
      }),
    }],
  });
}

/// The open dialog: `shown`, the preview it can send; `asks`, which counts the lookups so that
/// an answer for earlier links is dropped; `looking`, which stops the one that runs; and
/// `back()`, what has the focus once it closes. Null while it is closed.
function approvalAsking(next) {
  if (next !== undefined) approvalAsking.open = next;
  return approvalAsking.open ?? null;
}

/// Opens it with `link` filled in and looked up, or empty.
function openApprovalAsk({ link = "", back }) {
  const dialog = prepareDialog("#approval-ask-dialog");
  if (dialog.open) return;
  const open = approvalAsking({ shown: null, asks: 0, looking: null, back });
  const field = $("#approval-ask-links");
  field.value = link;
  field.readOnly = false;
  approvalAskClear(open);
  dialog.showModal();
  if (link) {
    $("#approval-ask-show").focus();
    approvalAskLook(open);
  } else field.focus();
}

/// Back to the first step, as what is shown isn't about the links any more.
function approvalAskClear(open) {
  open.asks += 1;
  open.looking?.abort();
  open.looking = null;
  approvalAskDraw(open, null);
  approvalAskSay("");
  $("#approval-ask-error").textContent = "";
  $("#approval-ask-links").removeAttribute("aria-invalid");
  fieldProblem($("#approval-ask-links"), "");
  $("#approval-ask-show").textContent = "Show the message";
  $("#approval-ask-show").hidden = false;
  $("#approval-ask-cancel").textContent = "Cancel";
}

function approvalAskSay(text, warns = false, link = null) {
  const said = $("#approval-ask-said");
  said.className = `small approval-ask-said${warns ? " warn-text" : ""}`;
  said.replaceChildren(...(text ? [el("span", { text })] : []),
    ...(/^https:\/\//.test(link ?? "") ? [externalLink(link, "Open in Teams", "Open in Teams: the message")] : []));
}

/// Shows `preview`, with Send only when there is a message, or takes it away with none.
function approvalAskDraw(open, preview) {
  open.shown = preview?.id ? preview : null;
  $("#approval-ask-shown").hidden = !preview;
  $("#approval-ask-send").hidden = !open.shown;
  $("#approval-ask-show").hidden = Boolean(open.shown);
  $("#approval-ask-shown-h").textContent = open.shown ? "What it will send" : "Nothing to send yet";
  $("#approval-ask-parts").replaceChildren(...(preview ? approvalAskParts(preview) : []));
}

/// What `preview` says, all of it as text: where it goes, what to know first, whom it asks, and
/// the message.
function approvalAskParts(preview) {
  const pullLink = (pull) => (/^https:\/\//.test(pull.url ?? "")
    ? externalLink(pull.url, `#${pull.number}`, `Pull request #${pull.number}`) : el("span", { text: `#${pull.number}` }));
  const list = (title, rows) => (rows.length ? [
    el("h4", { text: title }),
    el("ul", { class: "setting-origins small", role: "list", "aria-label": title }, rows.map((row) => el("li", {}, row))),
  ] : []);
  const ready = Boolean(preview.id);
  const { mail } = preview;
  const posts = ready && typeof preview.text === "string";
  const mails = ready && typeof mail?.text === "string";
  const mentions = preview.mentions_channel ? "It mentions the whole channel." : "It doesn't mention the whole channel.";
  const people = mail?.to.length === 1 ? "1 person" : `${mail?.to.length} people`;
  return [
    ready ? null : el("p", { class: "small", text: `None of these pull requests of ${preview.repo} can be asked for now.` }),
    posts ? el("p", { class: "small", text: `In ${preview.to}, as ${preview.posts_as}, once. ${mentions}` }) : null,
    mails ? el("p", { class: "small", text: `By mail to ${people}, as ${preview.posts_as}, once.` }) : null,
    preview.no_post ? el("p", { class: "warn-text small", text: `Not in the channel: ${preview.no_post}` }) : null,
    mail?.why_not ? el("p", { class: "warn-text small", text: `Not by mail: ${mail.why_not}` }) : null,
    ...preview.warnings.map((text) => el("p", { class: "warn-text small", text: `Warning: ${text}` })),
    ...list(ready ? "Not ready, so left out" : "Not ready", preview.not_ready.map((pull) => [pullLink(pull), el("span", { text: pull.why })])),
    ...list("Asked before", preview.earlier.map((message) => [
      el("span", { text: `${message.at_ms ? `${stamp(message.at_ms)}, ` : ""}${(message.pulls ?? []).map((n) => `#${n}`).join(", ")}: ${message.text}` }),
      /^https:\/\//.test(message.link ?? "") ? externalLink(message.link, "Open in Teams", "Open in Teams: the earlier message") : null,
    ])),
    ...list("Who it asks", preview.pulls.map((pull) => [
      pullLink(pull), el("span", { text: pull.people.length ? pull.people.join(", ") : "nobody by name" }),
    ])),
    ...list("Who gets the mail", mails ? mail.to.map((one) => [el("span", { text: `${one.name}, ${one.address}` })]) : []),
    ...list("Not mailed", (mail?.left_out ?? []).map((one) => [el("span", { text: `${one.name}: ${one.why}` })])),
    ...(posts ? [
      el("h4", { text: "The message" }),
      el("div", { class: "message-preview", role: "group", "aria-label": "The message", text: preview.text }),
    ] : []),
    ...(mails ? [
      el("h4", { text: "The mail" }),
      el("p", { class: "small", text: `Subject: ${mail.subject}` }),
      el("div", { class: "message-preview", role: "group", "aria-label": "The mail", text: mail.text }),
    ] : []),
  ].filter(Boolean);
}

/// Whether `preview` has all that approvalAskParts shows: an answer cut short reads as {}.
function approvalAskWhole(preview) {
  const mail = preview?.mail;
  const lists = [preview?.warnings, preview?.not_ready, preview?.earlier, preview?.pulls, ...(mail ? [mail.to, mail.left_out] : [])];
  // A message in the channel, a mail or both.
  const mails = typeof mail?.text === "string" && typeof mail.subject === "string" && mail.to?.length > 0;
  const posts = typeof preview?.text === "string" && (!mail || mails || typeof mail.why_not === "string");
  return lists.every((rows) => Array.isArray(rows) && rows.every(Boolean))
    && preview.pulls.every((pull) => Array.isArray(pull.people))
    && (!preview.id || (typeof preview.mentions_channel === "boolean"
      && [preview.to, preview.posts_as].every((said) => typeof said === "string") && (posts || mails)));
}

/// Whether `reply` says how sending ended, in words, with all of the new preview when it changed.
function approvalAskAnswered(reply) {
  if (typeof reply?.text !== "string") return false;
  return reply.state === "changed" ? approvalAskWhole(reply.preview)
    : ["sent", "cant-send", "may-have-been-sent"].includes(reply.state);
}

/// Looks the links up and shows the message they would make. It sends nothing.
async function approvalAskLook(open) {
  const button = $("#approval-ask-show");
  const field = $("#approval-ask-links");
  if (buttonBusy(button) || open.shown) return;
  approvalAskClear(open);
  const links = () => field.value.split(/\s+/).filter(Boolean);
  if (!formReady($("#approval-ask-form"), () => (links().length ? [] : [{ field, text: "give the link of an open pull request" }]))) return;
  const ask = open.asks;
  const looking = open.looking = new AbortController();
  const current = () => approvalAsking() === open && ask === open.asks;
  approvalAskSay("Looking at the pull requests. Nothing is sent.");
  let preview = null;
  let error = null;
  try {
    preview = await busyButton(button, "Looking…", () => api("/api/approval-messages/ask", {
      method: "POST", body: JSON.stringify({ links: links() }), signal: looking.signal,
    }));
    if (!approvalAskWhole(preview)) throw new Error("Proofkin's answer was incomplete, so there is no message to show. Nothing was sent: try again.");
  } catch (err) {
    error = err;
  }
  if (!current()) return;
  open.looking = null;
  approvalAskSay("");
  const stayed = focusLost() || document.activeElement === button;
  if (error) {
    approvalAskRefused(error);
    return;
  }
  approvalAskDraw(open, preview);
  if (!preview.id) button.textContent = "Look again";
  if (stayed) $("#approval-ask-shown-h").focus();
}

/// Shows the agent's refusal `err`, at the links when it is about them.
function approvalAskRefused(err) {
  showRequestError($("#approval-ask-error"), err);
  if (err.body?.field !== "links") return;
  $("#approval-ask-links").setAttribute("aria-invalid", "true");
  $("#approval-ask-links").focus();
}

/// Sends the message shown, once. However that ends, the same one isn't sent again from here:
/// without an answer that says how it ended, it may have been sent.
async function approvalAskSend() {
  const open = approvalAsking();
  const button = $("#approval-ask-send");
  if (!open?.shown || buttonBusy(button)) return;
  const { id, to, text, mail } = open.shown;
  const places = [typeof text === "string" && to, typeof mail?.text === "string" && "your Sent Items"].filter(Boolean).join(" and in ");
  const field = $("#approval-ask-links");
  const isOpen = () => approvalAsking() === open;
  $("#approval-ask-error").textContent = "";
  approvalAskSay("");
  // An edit would hide what is being sent.
  field.readOnly = true;
  let reply = null;
  let error = null;
  let unsure = null;
  try {
    reply = await busyButton(button, "Sending…", () => api("/api/approval-messages/ask/confirm", {
      method: "POST", body: JSON.stringify({ id }), bodyLimit: 15_000,
    }));
    if (!approvalAskAnswered(reply)) unsure = "Proofkin's answer was cut short.";
  } catch (err) {
    if (err.unanswered || err.late || err.status >= 500) unsure = err.message.replace(/\.?$/, ".");
    else error = err;
  }
  if (unsure) {
    reply = {
      state: "may-have-been-sent",
      text: `${unsure} It isn't known whether the message was sent: look in ${places} before you ask again.`,
    };
  }
  if (isOpen()) {
    field.readOnly = false;
    approvalAskEnded(open, reply, error);
  } else {
    toast(error?.message ?? reply.text, reply?.state === "sent" ? "" : "error");
  }
  approvalCardsRead();
  await loadApprovalMessages();
}

/// Shows how sending ended: the new preview when it changed, else what became of the message.
function approvalAskEnded(open, reply, error) {
  const show = $("#approval-ask-show");
  if (reply?.state === "changed") {
    approvalAskDraw(open, reply.preview);
    approvalAskSay(reply.text, true);
    if (!open.shown) show.textContent = "Look again";
    // Away from Send, so that Enter pressed again doesn't send what wasn't looked at.
    $("#approval-ask-shown-h").focus();
    return;
  }
  approvalAskDraw(open, null);
  if (error || reply.state === "cant-send") {
    show.textContent = "Look again";
    if (error) approvalAskRefused(error);
    else approvalAskSay(reply.text, true);
    if (error?.body?.field !== "links") show.focus();
    return;
  }
  // Another send needs the links changed, or the dialog opened again.
  approvalAskSay(reply.text, reply.state !== "sent", reply.link);
  show.hidden = true;
  $("#approval-ask-cancel").textContent = "Close";
  $("#approval-ask-cancel").focus();
}

onDialogReady("#approval-ask-dialog", () => {
  $("#approval-ask-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const open = approvalAsking();
    // Once the message shows, only its button sends it, never Enter in the form.
    if (open && !$("#approval-ask-show").hidden) approvalAskLook(open);
  });
  $("#approval-ask-links").addEventListener("input", () => {
    const open = approvalAsking();
    if (open) approvalAskClear(open);
  });
  $("#approval-ask-send").addEventListener("click", approvalAskSend);
  $("#approval-ask-cancel").addEventListener("click", () => $("#approval-ask-dialog").close());
  $("#approval-ask-dialog").addEventListener("close", () => {
    const open = approvalAsking();
    if (!open) return;
    open.looking?.abort();
    approvalAsking(null);
    open.back()?.focus({ preventScroll: true });
  });
});

whenSettingsReady(() => {
  const button = $("#approval-ask-open");
  button.addEventListener("click", () => openApprovalAsk({ back: () => $("#approval-ask-open") }));
});
