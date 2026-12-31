// ---------- Work IQ ----------
let workiq = null;
// What the doctor's checks said last (and when), and whether they are running now.
let workiqReport = null;
let workiqChecking = false;
const WORKIQ_RESULT = { ok: ["done", "Passed"], failed: ["failed", "Failed"], skipped: ["skipped", "Skipped"] };
const WORKIQ_FIXER = { user: "you", admin: "admin", support: "support" };

function workiqPeopleAvailable() {
  return typeof workiq !== "undefined" && workiq?.people_search === true && !authLost
    && workiq.signed_in && workiq.own && workiq.changes;
}

/** One directory read at a time across the page. Only the latest edit waits behind a read.
 * Calls show(people, failed) only while current() says the text and destination still match.
 * Call the returned cancel function, if any, when dismissing the list. */
function searchWorkiqPeople(query, current, show) {
  const search = searchWorkiqPeople;
  search.pending?.cancel();
  if (!query.trim() || !workiqPeopleAvailable()) return;
  const account = workiq;
  const job = {
    cancel() {
      clearTimeout(job.timer);
      if (search.pending === job) search.pending = null;
    },
    async run() {
      if (search.busy || search.pending !== job || job.timer !== null) return;
      if (!workiqPeopleAvailable() || workiq.user !== account.user || !current()) return job.cancel();
      search.busy = true;
      let reply;
      try {
        // Keep prefixes out of URLs (including the browser's resource timings) and load caches.
        reply = await api("/api/workiq/people", {
          method: "POST", cache: "no-store", body: JSON.stringify({ q: query }),
        });
      } catch {
        // A directory failure doesn't take away the local choices.
        reply = null;
      } finally {
        search.busy = false;
        if (reply?.available === false && workiq === account) workiq.people_search = false;
        if (search.pending !== job) search.pending?.run();
      }
      if (search.pending !== job) return;
      search.pending = null;
      if (workiqPeopleAvailable() && workiq.user === account.user && current()) {
        show(reply?.available === true ? reply.people : [], !reply);
      }
    },
  };
  search.pending = job;
  job.timer = setTimeout(() => {
    job.timer = null;
    return job.run();
  }, 400);
  return job.cancel;
}

/** The Work IQ card: the account this agent uses for Microsoft 365 work context (a digital
 * worker may use its owner's), how it connects, and today's calls against its budgets. */
async function loadWorkiq() {
  workiq = await api("/api/workiq");
  renderWorkiq();
  if (!authLost) syncChatWorkiq();
}

function renderWorkiq() {
  if (deferUntilSettings(renderWorkiq)) return;
  const w = workiq;
  const box = $("#workiq");
  // Rebuilt, the card keeps focus on the button that had it (or the one in its place).
  const focused = box.contains(document.activeElement) ? document.activeElement.dataset.action ?? "" : null;
  const button = (action, label, onclick, kind = "") => el("button", {
    type: "button", class: `btn small${kind ? ` ${kind}` : ""}`, "data-action": action, onclick,
  }, label);
  const check = () => el("button", {
    type: "button", class: "btn small", "data-action": "check",
    "aria-disabled": workiqChecking && "true", "data-busy": workiqChecking && "",
    title: "Checks the connection step by step; the last check is one real Work IQ call, counted against today's budget",
    onclick: (e) => runWorkiqDoctor(e.currentTarget),
  }, workiqChecking ? "Checking…" : "Check");
  let nodes;
  if (w.not_used) {
    nodes = [el("p", { class: "small", text: `${w.not_used[0].toUpperCase()}${w.not_used.slice(1)}` })];
  } else if (!w.own && !w.signed_in) {
    nodes = [el("p", { class: "small", text: `Uses ${w.holder}'s Work IQ account, which isn't signed in. Sign it in on ${w.holder}'s Work IQ card, or in a terminal:` }),
      workiqCommand(`${w.hint} --cli`)];
  } else if (!w.own) {
    nodes = [el("p", { class: "small", text: `Uses ${w.holder}'s account: ${w.line}` }), workiqCliPath(w), workiqChanges(w), workiqNotices(w),
      el("div", { class: "workiq-actions" }, check())];
  } else if (!w.signed_in) {
    nodes = [el("p", { class: "muted small", text: "Microsoft 365 answers in chat and work context for plans, through Microsoft's Work IQ CLI or your organization's own app." }),
      button("sign-in", "Sign in…", openWorkiqSignIn, "primary")];
  } else {
    nodes = [el("p", { class: "small", text: `Signed in: ${w.line}` }), workiqCliPath(w), workiqUsage(w.usage), workiqChanges(w), workiqNotices(w),
      el("div", { class: "workiq-actions" }, check(),
        button("channel-check", "Check a channel…", openWorkiqChannel),
        button("budget", "Budget…", openWorkiqBudget),
        button("sign-out", "Sign out", signOutWorkiq, "danger"))];
  }
  box.replaceChildren(...nodes.flat().filter(Boolean));
  if (focused !== null) focusWorkiq(focused);
}

/** Whether Microsoft 365 changes are allowed (`workiq changes on|off`): plans make the ones you
 *  sign off, and a digital worker's task for you each one you sign off, waiting this long. */
function workiqChanges(w) {
  if (w.changes) {
    const wait = nOf(w.change_wait_minutes ?? 5, "minute");
    return el("p", { class: "small", text: `Changes: on. A plan's @workiq apply= step makes the Microsoft 365 changes you signed off, once. A digital worker's task for you, in a folder whose workiq server has --changes, asks you to sign off each change and waits up to ${wait} for you.` });
  }
  return [el("p", { class: "muted small", text: "Changes: off. Plans and digital workers' tasks make no Microsoft 365 changes; to let them make the ones you sign off, run:" }),
    workiqCommand(`proofkin workiq changes on --profile ${w.profile ?? w.holder}`)];
}

/** Where sign-off notices go (`workiq notices`): by mail or in a Teams chat, once for each
 *  sign-off that waits for you; you still answer it in Proofkin. A digital worker that uses
 *  its owner's account follows its owner's setting. */
function workiqNotices(w) {
  if (w.notices_line) {
    return el("p", { class: "small", text: `Sign-off notices: ${w.notices_line}. Each sign-off that waits for you is also told there, once (never what you sign off); you still answer it in Proofkin.` });
  }
  return [el("p", { class: "muted small", text: "Sign-off notices: off. To also be told by mail (or in a Teams chat) when a sign-off waits for you, run:" }),
    workiqCommand(`proofkin workiq notices mail --profile ${w.holder}`)];
}

/** Today's Work IQ calls against the budgets, and a warning once the day's are used up. */
function workiqUsage(usage) {
  if (!usage) return el("p", { class: "warn-text small", text: "Today's Work IQ calls are unknown: the profile's Work IQ audit file can't be read." });
  const line = el("p", { class: "small", text: `Today: ${usage.today} of ${nOf(usage.per_day, "Work IQ call")} (at most ${usage.per_run} per run)` });
  return usage.today < usage.per_day ? line
    : [line, el("p", { class: "warn-text small", text: "Today's budget is used up: Work IQ calls are refused until tomorrow, unless you raise it (Budget…)." })];
}

/** Where the Work IQ CLI the account runs is, when the sign-in found it. */
function workiqCliPath(w) {
  return w.cli?.path ? el("p", { class: "muted small workiq-path" }, "Work IQ CLI at ", el("span", { class: "mono", text: w.cli.path })) : null;
}

/** A command to run in a terminal, with a button that copies it. */
function workiqCommand(command) {
  return el("p", { class: "workiq-command small" }, el("code", { class: "mono", text: command }),
    el("button", { "data-icon": "copy", type: "button", class: "btn small", onclick: () => copy(command, "Command") }, "Copy command"));
}

/** Focus goes to the card's `action` button, else its first, else its heading. */
function focusWorkiq(action) {
  const box = $("#workiq");
  const back = box.querySelector(`button[data-action="${action}"]`);
  (back ?? box.querySelector("button") ?? $("#workiq-h")).focus({ preventScroll: Boolean(back) });
}

/** Whether focus went nowhere (the control that had it was disabled or removed). */
function focusLost() {
  return !document.activeElement || document.activeElement === document.body;
}

/** What the doctor's checks said last, under the card: each check's result and detail, and
 * for the one that failed, who makes the fix and how. */
function renderWorkiqChecks() {
  const box = $("#workiq-checks");
  const report = workiqReport;
  if (!report) {
    box.replaceChildren();
    return;
  }
  box.replaceChildren(
    el("p", { class: "small" }, el("strong", {
      text: report.ok ? "Work IQ is ready." : "Work IQ is not ready: make the fix for the failed check, then check again.",
    })),
    el("p", { class: "task-meta", text: `Checked: ${stamp(report.at)}` }),
    el("ul", { class: "workiq-check-list" }, ...report.checks.map((c) => {
      const [cls, label] = WORKIQ_RESULT[c.result] ?? ["skipped", c.result];
      return el("li", { class: "workiq-check" },
        el("span", { class: `tag ${cls}`, text: label }),
        el("span", { class: "mono", text: c.name }),
        el("span", { class: "workiq-detail", text: c.detail }),
        c.fix ? el("span", { class: "workiq-fix", text: `Fix (${WORKIQ_FIXER[c.fix.who] ?? c.fix.who}): ${c.fix.action}` }) : null);
    })));
}

/** Runs the doctor's checks (the last is one real Work IQ call) and lists what they say. */
async function runWorkiqDoctor(button) {
  if (workiqChecking) return;
  const refocus = document.activeElement === button;
  workiqChecking = true;
  // Busy (#2670): it keeps its focus, and a click meanwhile does nothing.
  button.setAttribute("aria-disabled", "true");
  button.setAttribute("data-busy", "");
  button.textContent = "Checking…";
  try {
    workiqReport = { ...(await api("/api/workiq/doctor", { method: "POST" })), at: Date.now() };
    renderWorkiqChecks();
  } catch (err) {
    toast(err.message, "error");
  } finally {
    workiqChecking = false;
  }
  // Its call counts against today's budget.
  await loadWorkiq().catch((err) => {
    renderWorkiq();
    toast(err.message, "error");
  });
  if (refocus && focusLost()) focusWorkiq("check");
}

/** The command that signs this agent in with the organization's own app, in a terminal. */
function workiqHostedCommand() {
  const login = workiq?.hint ?? "proofkin auth login workiq --profile <name>";
  return `${login} --tenant <id-or-domain> --client-id <app-id> --device-code`;
}

function openWorkiqSignIn() {
  prepareDialog("#workiq-dialog");
  // What was typed stays (a sign-in that failed is tried again as it was).
  $("#workiq-error").textContent = "";
  $("#workiq-account").removeAttribute("aria-invalid");
  $("#workiq-hosted-command").textContent = workiqHostedCommand();
  $("#workiq-dialog").showModal();
  $("#workiq-account").focus();
}

/** Signs this agent in through the Work IQ CLI, which Work IQ checks right away. */
async function submitWorkiqSignIn(e) {
  e.preventDefault();
  const button = $("#workiq-submit");
  if (buttonBusy(button)) return;
  const dialog = $("#workiq-dialog");
  const error = $("#workiq-error");
  const account = $("#workiq-account");
  error.textContent = "";
  account.removeAttribute("aria-invalid");
  if (account.validity.typeMismatch) {
    error.textContent = "Enter the account as an email address, e.g. ada@contoso.com, or leave it empty for the CLI's default account.";
    account.setAttribute("aria-invalid", "true");
    account.focus();
    return;
  }
  try {
    const res = await busyButton(button, "Signing in…", async () => {
      const res = await api("/api/workiq/sign-in", {
        method: "POST",
        body: JSON.stringify({ account: account.value.trim(), cli_path: $("#workiq-cli-path").value.trim() }),
      });
      workiqReport = null;
      renderWorkiqChecks();
      await loadWorkiq().catch((err) => toast(err.message, "error"));
      return res;
    });
    if (dialog.open) dialog.close();
    toast(`Signed in to Work IQ: ${res.line ?? res.who}`);
  } catch (err) {
    // Closed while it ran: the error is the toast's.
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    if (dialog.open && focusLost()) button.focus();
  }
}

function openWorkiqBudget() {
  prepareDialog("#workiq-budget-dialog");
  const usage = workiq?.usage;
  $("#workiq-budget-error").textContent = "";
  for (const [id, value] of [["#workiq-per-day", usage?.per_day], ["#workiq-per-run", usage?.per_run]]) {
    $(id).value = value ?? "";
    $(id).removeAttribute("aria-invalid");
  }
  $("#workiq-budget-dialog").showModal();
  $("#workiq-per-day").focus();
}

/** What is wrong with a budget as typed, if anything: it is a whole number of calls from 1. */
function workiqCallsProblem(text) {
  if (!/^\d+$/.test(text) || Number(text) < 1) return "enter a whole number of calls, at least 1";
  if (Number(text) > 4294967295) return `enter at most ${(4294967295).toLocaleString()} calls`;
  return null;
}

/** Saves the Work IQ budgets: calls a day and per run. */
async function submitWorkiqBudget(e) {
  e.preventDefault();
  const button = $("#workiq-budget-submit");
  if (buttonBusy(button)) return;
  const dialog = $("#workiq-budget-dialog");
  const error = $("#workiq-budget-error");
  const fields = [[$("#workiq-per-day"), "Calls a day"], [$("#workiq-per-run"), "Calls per run"]];
  error.textContent = "";
  for (const [input] of fields) input.removeAttribute("aria-invalid");
  for (const [input, label] of fields) {
    const problem = workiqCallsProblem(input.value.trim());
    if (!problem) continue;
    error.textContent = `${label}: ${problem}.`;
    input.setAttribute("aria-invalid", "true");
    input.focus();
    return;
  }
  const [perDay, perRun] = fields.map(([input]) => Number(input.value.trim()));
  try {
    const res = await busyButton(button, "Saving…", () =>
      api("/api/workiq/budget", { method: "PUT", body: JSON.stringify({ per_day: perDay, per_run: perRun }) }));
    if (dialog.open) dialog.close();
    toast(`Work IQ budget saved: ${nOf(res.per_day, "call")} a day, at most ${res.per_run} per run`);
    await loadWorkiq().catch((err) => toast(err.message, "error"));
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    if (dialog.open && focusLost()) button.focus();
  }
}

/** The check of a Teams channel (#4783) the dialog shows: `shown` is the message looked up and not
 * posted yet, `asks` counts the lookups, so that an answer for an earlier channel is dropped,
 * and `opening` tells one opening of the dialog from the next. */
function workiqChannel() {
  return (workiqChannel.state ??= { shown: null, asks: 0, opening: 0 });
}

function openWorkiqChannel() {
  prepareDialog("#workiq-channel-dialog");
  workiqChannel().opening += 1;
  $("#workiq-channel-name").value = "";
  $("#workiq-channel-name").readOnly = false;
  workiqChannelEdited();
  $("#workiq-channel-dialog").showModal();
  $("#workiq-channel-name").focus();
}

function workiqChannelClosed() {
  const check = workiqChannel();
  check.opening += 1;
  check.asks += 1;
  check.shown = null;
  focusWorkiq("channel-check");
}

/** Back to the first step: another channel's message isn't the one shown. */
function workiqChannelEdited() {
  workiqChannel().asks += 1;
  $("#workiq-channel-error").textContent = "";
  $("#workiq-channel-said").textContent = "";
  $("#workiq-channel-said").className = "small workiq-channel-said";
  $("#workiq-channel-name").removeAttribute("aria-invalid");
  $("#workiq-channel-cancel").textContent = "Cancel";
  drawWorkiqChannel(null);
}

/** Shows message `shown` with its Post, or, with none, the lookup's button. */
function drawWorkiqChannel(shown) {
  workiqChannel().shown = shown;
  $("#workiq-channel-shown").hidden = !shown;
  $("#workiq-channel-post").hidden = !shown;
  $("#workiq-channel-show").hidden = Boolean(shown);
  if (!shown) return;
  $("#workiq-channel-where").textContent = `In ${shown.team}/${shown.channel}, as ${shown.account}, once. Everyone who can read the channel sees it. It mentions nobody, and stays there until you delete it in Teams.`;
  $("#workiq-channel-text").textContent = shown.text;
  $("#workiq-channel-unknown").textContent = `Not known yet: ${shown.unknown}`;
}

/** Looks the channel up and shows exactly what would be posted there. It posts nothing. */
async function showWorkiqChannel(e) {
  e.preventDefault();
  const button = $("#workiq-channel-show");
  const check = workiqChannel();
  // Enter in the field once the message shows never posts it.
  if (buttonBusy(button) || check.shown) return;
  const field = $("#workiq-channel-name");
  const error = $("#workiq-channel-error");
  workiqChannelEdited();
  const channel = field.value.trim();
  const refuse = (text) => {
    error.textContent = text;
    field.setAttribute("aria-invalid", "true");
    field.focus();
  };
  if (!channel) {
    refuse("Channel: give its team and its name, such as Payments/Releases, or its ID.");
    return;
  }
  const ask = check.asks;
  try {
    const shown = await busyButton(button, "Looking it up…", () =>
      api("/api/workiq/channel-check", { method: "POST", body: JSON.stringify({ channel }) }));
    if (ask !== check.asks) return;
    drawWorkiqChannel(shown);
    $("#workiq-channel-shown-h").focus();
  } catch (err) {
    if (ask === check.asks) refuse(err.message);
  }
}

/** Posts the message shown, once, and says what Work IQ answered. However it ends, it isn't
 * posted again from here: the channel is looked up anew. */
async function postWorkiqChannel() {
  const button = $("#workiq-channel-post");
  const check = workiqChannel();
  const { shown, opening } = check;
  if (!shown || buttonBusy(button)) return;
  const field = $("#workiq-channel-name");
  $("#workiq-channel-error").textContent = "";
  // The channel stays as it is until the answer: an edit would hide what is being posted.
  field.readOnly = true;
  let said = "";
  let posted = false;
  try {
    const report = await busyButton(button, "Posting…", () =>
      api("/api/workiq/channel-check/post", { method: "POST", body: JSON.stringify({ marker: shown.marker }) }));
    said = report.line;
    posted = report.result === "posted";
  } catch (err) {
    said = err.message;
    if (err.unanswered || err.late) {
      said = `${err.message} It isn't known whether the message was posted: look for ${shown.marker} in ${shown.team}/${shown.channel} before you check the channel again.`;
    }
  }
  if (opening === check.opening) {
    field.readOnly = false;
    drawWorkiqChannel(null);
    // What came of it isn't an error of the form, so Close asks about no change.
    $("#workiq-channel-said").textContent = said;
    $("#workiq-channel-said").className = `small workiq-channel-said${posted ? "" : " warn-text"}`;
    $("#workiq-channel-cancel").textContent = "Close";
    $("#workiq-channel-cancel").focus();
  } else {
    toast(said, posted ? "" : "error");
  }
  // Its calls count against today's budget.
  await loadWorkiq().catch((err) => toast(err.message, "error"));
}

/** Signs this agent out of Work IQ once confirmed, saying what that stops and what stays. */
async function signOutWorkiq() {
  const ok = await confirmDialog({
    title: "Sign out of Work IQ?",
    body: "Plans on this agent, and digital workers that use its account, can't use Microsoft 365 work context until you sign in again. "
      + (workiq?.connection === "hosted" ? "Its token is removed from this machine." : "The Work IQ CLI itself stays signed in.")
      + " The budgets and the audit file stay.",
    confirm: "Sign out of Work IQ",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  try {
    await api("/api/workiq", { method: "DELETE" });
    workiq.people_search = false;
    workiqReport = null;
    renderWorkiqChecks();
    toast("Signed out of Work IQ");
    await loadWorkiq();
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- tracker ----------
let tracker = null;
/// A `tracker` event: what the agent found on the trackers changed (#3180), so the card loads
/// again once it was ever asked for, even while that first answer is on its way.
function onTrackerEvent() {
  if (loadTracker.asks) loadTracker().catch(() => {});
}

/// Loads the Tracker card: `loadTracker.asks` counts its asks, and an answer older than the one
/// it shows (`loadTracker.shown`) is dropped.
async function loadTracker() {
  const ask = loadTracker.asks = (loadTracker.asks || 0) + 1;
  const answer = await api("/api/tracker");
  if (ask < (loadTracker.shown || 0)) return;
  loadTracker.shown = ask;
  tracker = answer;
  // Messages link #N to the tracker's issues.
  redrawChats();
  trackRepoLookups.clear();
  planTrack.sync();
  editorTrack.sync();
  syncPlanKind();
  syncEditorKind();
  // Plan › From an issue… lists the open issues of the tracker's GitHub repository to plan.
  $("#plan-from-issue").hidden = !tracker.linked || trackerInBoards(tracker.tracker);
  whenSettingsReady(renderTrackerCard);
}

function renderTrackerCard() {
  const box = $("#tracker");
  box.replaceChildren();
  const btn = $("#tracker-btn");
  // Linking a GitHub repository needs a GitHub sign-in; an Azure DevOps project doesn't (#1891).
  // Not before the agent read the trackers, so a link isn't made over one it hasn't shown.
  btn.hidden = tracker.state_at_ms === null;
  const linked = tracker.linked || Boolean(tracker.tasks);
  btn.textContent = linked ? "Change" : "Link";
  btn.setAttribute("aria-label", linked ? "Change the tracker" : "Link a tracker");
  // The agent hasn't read the trackers yet: a tracker event loads the card once it has.
  if (tracker.state_at_ms === null) {
    box.append(el("p", { class: "muted small", role: "status", text: "Reading the trackers…" }));
    return;
  }
  if (!tracker.linked) {
    box.append(el("p", { class: "muted small", text: "Choose a repository in a plan, or link a tracker to use it by default: a GitHub repository, where a tracked run gets an issue with a sub-issue per step, or an Azure DevOps project, where it gets a work item in Azure Boards with a Task per step." }));
    if (!tracker.signed_in) box.append(el("p", { class: "muted small", text: "To track runs on GitHub, sign in to GitHub first (above)." }));
  } else {
    renderTracker(box, tracker.tracker, tracker);
    const host = trackerInBoards(tracker.tracker) ? "Azure Repos" : tracker.tracker?.host || "its host";
    box.append(el("p", { class: "muted small", text: `It tracks the runs of the repositories on ${host} that have no tracker of their own. Repository trackers, below, maps a repository to another one.` }));
  }
  if (tracker.tasks) renderTracker(box, tracker.tasks, tracker.tasks, true);
  const other = tracker.other ?? [];
  for (const repo of other.filter((r) => r.error)) {
    box.append(el("p", { class: "warn-text small", text: `Couldn't read open runs in ${repo.repo}: ${repo.error}` }));
  }
  const waiting = other.flatMap((repo) => repo.waiting.map((run) => ({ ...run, repo: repo.repo })));
  if (waiting.length) box.append(waitingRuns(waiting));
  renderGithubScopes();
}

function renderTracker(box, t, status, tasks = false) {
  if (trackerInBoards(t)) {
    renderBoardsTracker(box, t, status, tasks);
    return;
  }
  const link = (href, text) => externalLink(href, text);
  box.append(el("p", { class: "small" }, tasks ? "Tasks: issues in " : "Issues in ", link(t.repo_url || `https://${t.host}/${t.repo}`, t.repo),
    tasks && t.visibility ? ` (${t.visibility})` : "",
    t.login ? `, assigned to ${t.login}` : ""));
  if (status.error) {
    box.append(el("p", { class: "warn-text small", text: `GitHub can't be reached with it now: ${status.error}` }));
  } else if (t.board) {
    box.append(el("p", { class: "small" }, "On the board ", link(t.board.url, t.board.title),
      t.board.statuses.length ? ` (${t.board.statuses.join(", ")})` : ""));
  } else if (t.board_problem) {
    box.append(boardProblem(t));
  } else {
    box.append(el("p", { class: "muted small", text: "No board: issues only. Choose Change to add your project's address." }));
  }
  if (status.waiting_error) {
    box.append(el("p", { class: "warn-text small", text: `What the open runs wait for can't be read now: ${status.waiting_error}` }));
  }
  if (status.waiting?.length) box.append(waitingRuns(status.waiting));
  box.append(el("div", { class: "repo-actions" },
    tasks ? null : el("button", { type: "button", class: "btn small", onclick: openTrackerItems }, t.board ? "Board items" : "Open issues"),
    !tasks && t.board ? el("button", { "data-icon": "add", type: "button", class: "btn small", id: "board-add-btn", onclick: () => openBoardAddDialog(t) }, "Add existing issues") : null,
    el("button", { type: "button", class: "btn small danger", onclick: () => unlinkTracker(tasks) }, tasks ? "Stop tracking tasks" : "Stop tracking")));
  if (!tasks && t.board) box.append(boardAddStatus(t, status.board_add));
}

/** Whether tracker link `t` (GET /api/tracker's) names an Azure DevOps project, whose Azure
 * Boards track the runs (#1891), rather than a GitHub repository. */
function trackerInBoards(t) {
  return t?.kind === "azure-boards";
}

/** The Tracker card's lines for a link to an Azure DevOps project (#1891): the project's Azure
 * Boards, the type of each run's work item (the link's, else the process's backlog type), the
 * repository account the work items are made with, which needs Work Items (Read & write) there,
 * and why it can't reach them now. */
function renderBoardsTracker(box, t, status, tasks) {
  const name = `${t.organization}/${t.project}`;
  const type = t.work_item_type;
  const each = type
    ? `${planText.withArticle(type)}${t.process_type ? " (the process's backlog type)" : ""}`
    : "a work item of the process's backlog type";
  box.append(el("p", { class: "small" }, tasks ? "Tasks: work items in " : "Work items in ",
    externalLink(t.repo_url, name, `${name}'s Azure Boards`), "'s Azure Boards"));
  box.append(el("p", { class: "small", text: `Each run gets ${each}, and each step a Task under it.` }));
  box.append(el("p", { class: "muted small", text: t.login
    ? `They are made with ${t.login}, the account of a repository connected in the project. It needs Work Items (Read & write) there.`
    : "They are made with the account of a repository connected in the project, which needs Work Items (Read & write) there." }));
  if (status.error) {
    box.append(el("p", { class: "warn-text small", text: `Azure Boards can't be reached with it now: ${status.error}` }));
  }
  box.append(el("div", { class: "repo-actions" },
    el("button", { type: "button", class: "btn small danger", onclick: () => unlinkTracker(tasks) }, tasks ? "Stop tracking tasks" : "Stop tracking")));
}

/** The run issues left open, what each waits for, and the button that checks now. */
function waitingRuns(runs) {
  return el("div", { class: "tracker-waiting small" },
    el("p", { class: "tracker-waiting-h", text: "Left open until their sub-issues close" }),
    el("ul", { class: "tracker-waiting-list" }, ...runs.map((run) => {
      const open = run.sub_issues.filter((s) => s.open);
      return el("li", {},
        externalLink(run.url, `${run.repo ?? ""}#${run.number} ${run.title}`),
        `: ${run.sub_issues.length - open.length} of ${nOf(run.sub_issues.length, "sub-issue")} closed`,
        open.length ? el("ul", {}, ...open.map((s) => el("li", {},
          externalLink(s.url, `#${s.number} ${s.title}`),
          s.pull_requests.length ? `: pull request ${s.pull_requests.map((n) => `#${n}`).join(", ")}` : ": no pull request yet"))) : null);
    })),
    el("p", { class: "muted small", text: "Proofkin closes each one when all its sub-issues are closed. It looks every 10 minutes; Check now looks at once." }),
    el("button", { "data-icon": "refresh", type: "button", class: "btn small", onclick: (e) => syncTracker(e.currentTarget) }, "Check now"));
}

// ---------- Add existing issues (#2814) ----------
// Which count of the dialog is the latest, its answer and the choice it counted, the wait
// before counting typed numbers, and the wait before looking again at a running add.
const boardAdd = { seq: 0, preview: null, counted: null, typing: null, watch: null };

/** Opens Add existing issues for tracker link `t`, with what was chosen last time, and counts
 * what that adds. */
function openBoardAddDialog(t) {
  prepareDialog("#board-add-dialog");
  $("#board-add-desc").textContent = `Puts issues of ${t.repo} on the board ${t.board.title}.`;
  $("#board-add-error").textContent = "";
  syncBoardAddFields();
  $("#board-add-dialog").showModal();
  $("#board-add-form").querySelector("input[name=board-add-which]:checked")?.focus();
  return countBoardAdd();
}

/** The dialog's choice: `open` (open issues not on the board), `numbers` or `all`. */
function boardAddWhich() {
  return $("#board-add-form").querySelector("input[name=board-add-which]:checked")?.value ?? "open";
}

/** Shows the numbers field while numbers are chosen. */
function syncBoardAddFields() {
  $("#board-add-numbers-field").hidden = boardAddWhich() !== "numbers";
}

/** The issue numbers in `text` ("2804, 2805", "#2804 #2805"), each once: `{ numbers }`, or
 * `{ problem }` in words. */
function boardAddNumbers(text) {
  const words = text.split(/[\s,;]+/).filter(Boolean);
  if (!words.length) return { problem: "Type the numbers of the issues to add, such as 2804, 2805." };
  const numbers = [];
  for (const word of words) {
    const digits = word.replace(/^#/, "");
    if (!/^\d+$/.test(digits) || Number(digits) < 1) {
      return { problem: `${word} isn't an issue number: type numbers such as 2804, 2805.` };
    }
    if (!numbers.includes(Number(digits))) numbers.push(Number(digits));
  }
  if (numbers.length > 100) return { problem: `That's ${numbers.length} numbers: add up to 100 at a time.` };
  return { numbers };
}

/** What POST /api/tracker/add (and its preview) gets for the dialog's choice: `{ body }`, or
 * `{ problem }` with the numbers typed. */
function boardAddChoice() {
  const which = boardAddWhich();
  if (which === "all") return { body: { open: true, closed: true } };
  if (which === "numbers") {
    const typed = boardAddNumbers($("#board-add-numbers").value);
    return typed.problem ? typed : { body: { numbers: typed.numbers } };
  }
  return { body: { open_issues: true } };
}

/** Says `text` on the numbers field, or nothing. */
function boardAddProblem(text) {
  const field = $("#board-add-numbers");
  $("#board-add-numbers-error").textContent = text;
  if (text) field.setAttribute("aria-invalid", "true");
  else field.removeAttribute("aria-invalid");
}

/** Counts what the dialog's choice adds, adding nothing, and says it; the Add button says how
 * many it adds. An answer to an earlier choice is dropped. */
async function countBoardAdd() {
  clearTimeout(boardAdd.typing);
  const seq = ++boardAdd.seq;
  const count = $("#board-add-count");
  const submit = $("#board-add-submit");
  boardAdd.preview = null;
  submit.textContent = "Add";
  $("#board-add-error").textContent = "";
  boardAddProblem("");
  const choice = boardAddChoice();
  if (choice.problem) {
    count.textContent = "";
    // Nothing typed yet isn't a mistake until Add is pressed.
    if ($("#board-add-numbers").value.trim()) boardAddProblem(choice.problem);
    return;
  }
  count.textContent = "Counting…";
  try {
    const preview = await api("/api/tracker/add/preview", { method: "POST", body: JSON.stringify(choice.body) });
    if (seq !== boardAdd.seq) return;
    boardAdd.preview = preview;
    boardAdd.counted = JSON.stringify(choice.body);
    count.textContent = preview.text;
    if (preview.adding) submit.textContent = `Add ${nOf(preview.adding, "item")}`;
  } catch (err) {
    if (seq !== boardAdd.seq) return;
    count.textContent = "";
    $("#board-add-error").textContent = err.message;
  }
}

/** Counts again a moment after the numbers are typed; until then, what was counted is gone. */
function boardAddTyped() {
  clearTimeout(boardAdd.typing);
  boardAdd.preview = null;
  $("#board-add-submit").textContent = "Add";
  boardAdd.typing = setTimeout(countBoardAdd, 400);
}

/** Starts the add the dialog chose, once it is counted: Add before then counts it first, adding
 * nothing. It runs on in the agent: the card shows how far it is. */
async function submitBoardAdd(e) {
  e.preventDefault();
  const button = $("#board-add-submit");
  if (buttonBusy(button)) return;
  $("#board-add-error").textContent = "";
  const choice = boardAddChoice();
  if (choice.problem) {
    boardAddProblem(choice.problem);
    $("#board-add-numbers").focus();
    return;
  }
  boardAddProblem("");
  if (!boardAdd.preview || boardAdd.counted !== JSON.stringify(choice.body)) {
    await countBoardAdd();
    return;
  }
  try {
    const res = await busyButton(button, "Adding…", () =>
      api("/api/tracker/add", { method: "POST", body: JSON.stringify(choice.body) }));
    if (!res) return;
    boardAdd.seq += 1;
    $("#board-add-dialog").close();
    showBoardAdd(res.add);
  } catch (err) {
    $("#board-add-error").textContent = err.message;
  }
}

/** The Tracker card's lines for Add existing issues of tracker link `t`: how far the running add
 * (`add`, GET /api/tracker/add's) is, else what the last one did. */
function boardAddStatus(t, add) {
  const box = el("div", { id: "board-add-status", class: "small", "data-repo": t.repo });
  fillBoardAdd(box, add);
  return box;
}

/** Shows `add` in `box`, and looks again in a moment while it runs. */
function fillBoardAdd(box, add) {
  const mine = add && add.repo === box.getAttribute("data-repo") ? add : null;
  box.replaceChildren(...(mine ? boardAddLines(mine) : []));
  clearTimeout(boardAdd.watch);
  boardAdd.watch = mine?.state === "running" ? setTimeout(lookAtBoardAdd, 2000) : null;
}

/** Shows `add` (GET /api/tracker/add's) on the Tracker card; once the add it watched ends, says
 * what it did. */
function showBoardAdd(add) {
  const was = tracker?.board_add;
  if (tracker) tracker.board_add = add;
  const box = $("#board-add-status");
  if (box) fillBoardAdd(box, add);
  if (add && add.state !== "running" && was?.state === "running" && was.started_ms === add.started_ms) {
    toast(add.error ? `Adding ${add.what} to the board failed: ${add.error}` : add.summary, add.error ? "error" : undefined);
  }
}

/** Looks how far the running add is. */
async function lookAtBoardAdd() {
  boardAdd.watch = null;
  try {
    const res = await api("/api/tracker/add");
    showBoardAdd(res.add);
  } catch {
    // The agent may be busy or restarting: look again later.
    boardAdd.watch = setTimeout(lookAtBoardAdd, 10_000);
  }
}

/** What the card says of `add`. */
function boardAddLines(add) {
  if (add.state === "running") {
    const far = add.total == null ? "Reading what to add…" : `Added ${add.done} of ${add.total}…`;
    const stop = el("button", { type: "button", class: "btn small", onclick: (e) => stopBoardAdd(e.currentTarget) }, "Stop adding");
    if (add.stopping) markBusy(stop, "Stopping…");
    return [
      el("p", {}, `Adding ${add.what} to the board, since ${stamp(add.started_ms)}. ${far}`),
      el("p", { class: "muted" }, "It keeps going if you leave this page."),
      el("div", { class: "repo-actions" }, stop),
    ];
  }
  const when = add.ended_ms ? ` (${stamp(add.ended_ms)})` : "";
  if (add.state === "failed") {
    return [el("p", { class: "warn-text" }, `Adding ${add.what} to the board failed${when}: ${add.error}`)];
  }
  return [
    el("p", {}, `${add.summary}${when}`),
    add.problems.length ? el("ul", { class: "warn-text" }, ...add.problems.map((p) => el("li", { text: p }))) : null,
  ];
}

/** Stops the running add before its next batch. */
async function stopBoardAdd(button) {
  if (buttonBusy(button)) return;
  try {
    const res = await busyButton(button, "Stopping…", () => api("/api/tracker/add", { method: "DELETE" }));
    if (res) showBoardAdd(res.add);
  } catch (err) {
    toast(err.message, "error");
  }
}

/** Why the board isn't updated. A missing scope comes with Grant access (and the gh
 * commands to run in a terminal instead); anything else with the command it names. */
function boardProblem(t) {
  if (t.board_scope) {
    const commands = el("pre", { class: "mono" });
    // Filled in when opened: by then the GitHub card knows gh's active account.
    const terminal = el("details", {
      ontoggle: (e) => {
        if (!e.currentTarget.open) return;
        const active = github?.accounts?.find((a) => a.active && a.host === t.host)?.login;
        const away = !active || active.toLowerCase() !== t.login.toLowerCase();
        const lines = [
          ...(away ? [`gh auth switch --hostname ${t.host} --user ${t.login}`] : []),
          `gh auth refresh --hostname ${t.host} --scopes ${t.board_scope}`,
          ...(away ? [`gh auth switch --hostname ${t.host} --user ${active ?? "<the account you use>"}`] : []),
        ];
        commands.textContent = lines.join("\n");
      },
    }, el("summary", { text: "Or in a terminal" }), commands,
    el("button", { type: "button", class: "btn small", onclick: () => copy(commands.textContent, "Commands") }, icon(ICONS.copy), "Copy"));
    return el("div", { class: "tracker-problem small", role: "status" },
      el("p", {}, "The board isn't updated: ", el("strong", { text: t.login }), "'s GitHub token lacks the ",
        el("span", { class: "mono", text: t.board_scope }), " scope."),
      el("p", { class: "command" },
        el("button", { type: "button", class: "btn small primary", onclick: () => grantScope(t.board_scope) }, "Grant access"),
        el("span", { class: "muted", text: "You approve it on GitHub with a code." })),
      terminal);
  }
  const problem = t.board_problem;
  const command = problem.match(/`([^`]+)`/)?.[1];
  return el("div", { class: "tracker-problem small", role: "status" },
    el("p", { text: `The board isn't updated: ${command ? problem.replace(/`[^`]+`/, "the command below") : problem}` }),
    command ? el("p", { class: "command" }, el("code", { class: "mono", text: command }),
      el("button", { type: "button", class: "btn small", onclick: () => copy(command, "Command") }, icon(ICONS.copy), "Copy")) : null);
}

function openTrackerDialog() {
  prepareDialog("#tracker-dialog");
  $("#tracker-error").textContent = "";
  const main = tracker?.tracker;
  const tasks = tracker?.tasks;
  // A GitHub repository's board; an Azure DevOps project (#1891) has none, but may have a type of
  // its own for its runs' work items (none: the process's backlog type).
  const address = (t) => (trackerInBoards(t) ? ""
    : t?.board?.url ?? (t?.project ? `https://${t.host}/users/${t.project.owner}/projects/${t.project.number}` : ""));
  const type = (t) => (trackerInBoards(t) && !t.process_type ? t.work_item_type ?? "" : "");
  $("#tracker-repo").value = main?.repo ?? (tasks ? "" : github?.repos?.[0]?.slug ?? "");
  $("#tracker-project").value = address(main);
  $("#tracker-type").value = type(main);
  $("#tracker-tasks-repo").value = tasks?.repo ?? "";
  $("#tracker-tasks-project").value = address(tasks);
  $("#tracker-tasks-type").value = type(tasks);
  syncTrackerFields();
  $("#tracker-submit").textContent = main || tasks ? "Save" : "Link";
  $("#tracker-dialog").showModal();
  $("#tracker-repo").focus();
}

/** Shows the tracker dialog's fields for what each link names (#1891): a project board for a
 * GitHub repository, the work item type for an Azure DevOps project, and, while one names a
 * project, which account reaches its Azure Boards. */
function syncTrackerFields() {
  const main = planText.namesBoards($("#tracker-repo").value);
  const tasks = planText.namesBoards($("#tracker-tasks-repo").value);
  $("#tracker-project-field").hidden = main;
  $("#tracker-type-field").hidden = !main;
  $("#tracker-type-hint").hidden = !main;
  $("#tracker-tasks-project-field").hidden = tasks;
  $("#tracker-tasks-type-field").hidden = !tasks;
  $("#tracker-tasks-type-hint").hidden = !tasks;
  $("#tracker-board-note").hidden = main && tasks;
  $("#tracker-boards-note").hidden = !main && !tasks;
}

/** What the tracker dialog sends for a link (PUT /api/tracker) from its fields (`repo`, `board`
 * and `type`, their selectors): a GitHub repository with its board, or an Azure DevOps project
 * (#1891) with its runs' work item type. A field hidden for the other kind keeps what was typed
 * in it, but isn't sent. */
function trackerLinkBody(repo, board, type) {
  const name = $(repo).value.trim();
  const boards = planText.namesBoards(name);
  return {
    repo: name,
    project: boards ? null : $(board).value.trim() || null,
    work_item_type: boards ? $(type).value.trim() || null : null,
  };
}

async function submitTracker(e) {
  e.preventDefault();
  const button = $("#tracker-submit");
  if (buttonBusy(button)) return;
  $("#tracker-error").textContent = "";
  try {
    await busyButton(button, "Saving…", () => api("/api/tracker", {
      method: "PUT",
      body: JSON.stringify({
        ...trackerLinkBody("#tracker-repo", "#tracker-project", "#tracker-type"),
        tasks: trackerLinkBody("#tracker-tasks-repo", "#tracker-tasks-project", "#tracker-tasks-type"),
      }),
    }));
    $("#tracker-dialog").close();
    toast("Tracker settings saved");
    await loadTracker().catch((err) => toast(err.message, "error"));
  } catch (err) {
    $("#tracker-error").textContent = err.message;
  }
}

async function unlinkTracker(tasks) {
  const t = tasks ? tracker.tasks : tracker.tracker;
  const next = tasks && tracker.tracker
    ? `Task plans will use ${tracker.tracker.repo} unless tracking is off.`
    : !tasks && tracker.tasks ? "Task plans will still use the tasks tracker."
      : `New plan runs without a tracker won't get ${trackerInBoards(t) ? "work items" : "issues"}.`;
  const made = trackerInBoards(t)
    ? "The work items made so far stay in Azure Boards."
    : "The issues made so far stay on GitHub.";
  const confirm = tasks ? "Stop tracking tasks" : "Stop tracking plans";
  const ok = await confirmDialog({
    title: tasks ? "Unlink the tasks tracker?" : "Unlink the main tracker?",
    body: `${next} ${made}`,
    confirm,
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  try {
    await api(`/api/tracker${tasks ? "?for=tasks" : ""}`, { method: "DELETE" });
    await loadTracker();
  } catch (err) {
    toast(err.message, "error");
  }
}

async function syncTracker(button) {
  try {
    const res = await busyButton(button, "Checking…", () => api("/api/tracker/sync", { method: "POST" }));
    if (!res) return;
    const waiting = [...res.waiting, ...(res.tasks?.waiting ?? []), ...res.other.flatMap((r) => r.waiting)];
    const stillOpen = waiting.reduce((n, run) => n + run.sub_issues.filter((s) => s.open).length, 0);
    const closed = [...res.closed.map((n) => `${tracker.tracker?.repo ?? ""}#${n}`),
      ...(res.tasks?.closed ?? []).map((n) => `${tracker.tasks?.repo ?? ""}#${n}`),
      ...res.other.flatMap((r) => r.closed.map((n) => `${r.repo}#${n}`))];
    toast(closed.length
      ? `Closed ${closed.join(", ")}: all their sub-issues are closed`
      : `Nothing could be closed yet: ${nOf(stillOpen, "sub-issue")} still open`);
    await loadTracker();
  } catch (err) {
    toast(err.message, "error");
  }
}

// Board items as GET /api/tracker/items answered them last, by what the page asked (the Show
// closed sub-issues switch), kept between opens so the dialog shows them at once; the answer
// shown; the trees the owner opened or closed (by item); the sub-issue trees read past the
// first level as they opened (by item id: { closed, tree, error, reading }); and whether the
// All sub-issues done group is open, until the dialog opens again.
const trackerKept = new Map();
let trackerBoard = null;
const trackerTreeOpen = new Map();
const trackerTrees = new Map();
let trackerDoneOpen = false;
// The load whose answers the dialog shows (a later one, or closing it, leaves an earlier's
// unshown), and its next ask while more items are coming or a refresh runs.
let trackerLoad = 0;
let trackerPoll = null;
// Whether Board items shows closed sub-issues ("shown"), remembered by the page.
const TRACKER_CLOSED_KEY = "p2pagents-board-closed";
// The most open sub-issues a tree shows open at first.
const TRACKER_TREE_OPEN = 5;
// How long Board items waits to ask again while more items are coming or a refresh runs.
const TRACKER_POLL_MS = 1500;

async function openTrackerItems() {
  prepareDialog("#tracker-items-dialog");
  $("#tracker-items-status").textContent = "";
  $("#tracker-items-filter").value = "";
  $("#tracker-items-closed").checked = localStorage.getItem(TRACKER_CLOSED_KEY) === "shown";
  trackerBoard = null;
  trackerTreeOpen.clear();
  trackerTrees.clear();
  trackerDoneOpen = false;
  clearTrackerSuggestions();
  $("#tracker-items-dialog").showModal();
  $("#tracker-items-close").focus();
  await loadTrackerItems();
}

/** What Board items asks GET /api/tracker/items for: the open items, closed sub-issues only
 * while Show closed sub-issues is on (`closed`), and one level of sub-issues (the rest is
 * read as a tree opens, readTrackerTree). */
function trackerItemsPath(closed) {
  return `/api/tracker/items?state=open&closed=${closed}&depth=1`;
}

/** Asks for Board items as the Show closed sub-issues switch says. Meanwhile the list kept
 * from the last answer shows at once (or the list shown stays; "Loading…" only while there
 * is none), with when it was read and that it is refreshing, and the answer takes its
 * place: the dialog never goes blank. */
async function loadTrackerItems() {
  const path = trackerItemsPath($("#tracker-items-closed").checked);
  const load = ++trackerLoad;
  clearTimeout(trackerPoll);
  $("#tracker-items-error").textContent = "";
  const kept = trackerKept.get(path) ?? (trackerBoard ? null : [...trackerKept.values()].at(-1));
  if (kept) showTrackerItems(kept);
  else if (!trackerBoard) {
    $("#tracker-items-desc").textContent = "";
    $("#tracker-items").replaceChildren(el("li", { class: "muted small", text: "Loading board items…" }));
  }
  trackerFreshness(trackerBoard, true);
  await askTrackerItems(path, load);
}

/** Asks `path` for load `load`, keeps the answer, and shows it while that load is the
 * dialog's; asks again while the agent says more items are coming (a first load shows them
 * as pages arrive) or a refresh runs. An error shows above the list, which stays. */
async function askTrackerItems(path, load) {
  const list = $("#tracker-items");
  list.setAttribute("aria-busy", "true");
  let res;
  try {
    res = await api(path);
  } catch (err) {
    if (load !== trackerLoad) return;
    list.removeAttribute("aria-busy");
    trackerFreshness(trackerBoard, false);
    if (!trackerBoard) list.replaceChildren(el("li", { class: "muted small", text: "No items read." }));
    $("#tracker-items-error").textContent = err.message;
    return;
  }
  trackerKept.set(path, res);
  if (load !== trackerLoad) return;
  const more = Boolean(res.more || res.refreshing);
  showTrackerItems(res);
  trackerFreshness(res, more);
  $("#tracker-items-error").textContent = res.refresh_error ? `Couldn't refresh the list: ${res.refresh_error}` : "";
  if (more && $("#tracker-items-dialog").open) {
    trackerPoll = setTimeout(() => askTrackerItems(path, load), TRACKER_POLL_MS);
  } else list.removeAttribute("aria-busy");
}

/** Shows Board items' answer `res`: its heading, what it says, and its list, drawn again only
 * when its items or notes changed (the filter, the switch and the trees opened stay). */
function showTrackerItems(res) {
  const was = trackerBoard;
  trackerBoard = res;
  if (was && was.repo === res.repo && was.board?.title === res.board?.title
    && JSON.stringify([was.items, was.notes]) === JSON.stringify([res.items, res.notes])) return;
  const open = res.items.filter((i) => i.open);
  $("#tracker-items-h").textContent = res.board ? "Board items" : "Open issues";
  $("#tracker-items-desc").textContent = res.board
    ? `${nOf(open.length, "open item")} on ${res.board.title}.`
    : `${nOf(open.length, "open issue")} of ${res.repo} (no board).`;
  if (res.notes?.length) {
    const sentences = res.notes.map((n) => (/[.!?]$/.test(n) ? n : `${n}.`));
    $("#tracker-items-desc").textContent += ` ${sentences.join(" ")}`;
  }
  renderTrackerItems();
}

/** Says when Board items' list `res` was read ("Updated 3 minutes ago", its time in the
 * tooltip) and, while `busy`, that more items are coming or that it is refreshing. */
function trackerFreshness(res, busy) {
  const line = $("#tracker-items-fresh");
  if (!res) {
    line.textContent = busy ? "Reading the board…" : "";
    return;
  }
  const ms = res.read_at ? Date.parse(res.read_at) : NaN;
  const when = Number.isNaN(ms) ? null
    : el("time", { datetime: new Date(ms).toISOString(), title: stamp(ms) }, fromNow(ms / 1000));
  const doing = !busy ? null : res.more ? "more items coming…" : "refreshing…";
  line.replaceChildren(...[when ? "Updated " : null, when, when && doing ? " · " : null, doing].filter(Boolean));
}

/** Board items' filter redraws the list as it changes, from the items shown, asking nothing;
 * the Show closed sub-issues switch shows or hides the closed ones shown at once, then asks
 * for the list as it says; the page remembers the switch. Closing the dialog stops asking. */
function wireTrackerItems() {
  $("#tracker-items-filter").addEventListener("input", renderTrackerItems);
  $("#tracker-items-closed").addEventListener("change", () => {
    localStorage.setItem(TRACKER_CLOSED_KEY, $("#tracker-items-closed").checked ? "shown" : "hidden");
    renderTrackerItems();
    return loadTrackerItems();
  });
  $("#tracker-suggest").addEventListener("click", suggestTrackerNext);
  $("#tracker-items-dialog").addEventListener("close", () => {
    trackerLoad += 1;
    stopTrackerSuggest();
    clearTimeout(trackerPoll);
    $("#tracker-items").removeAttribute("aria-busy");
  });
}

/** Board items' list `res`'s items, each with the sub-issue tree read for it as it opened
 * (readTrackerTree) in place of its first level, its sub-issues' board status taken from
 * their own items. */
function trackerItemsWithTrees(res) {
  if (![...trackerTrees.values()].some((t) => t.tree)) return res.items;
  const key = (i) => `${(i.repo ?? "").toLowerCase()}#${i.number}`;
  const statuses = new Map(res.items.filter((i) => i.number && i.status).map((i) => [key(i), i.status]));
  const withStatus = (s) => ({
    ...s, status: s.status ?? statuses.get(key(s)) ?? null, children: (s.children ?? []).map(withStatus),
  });
  return res.items.map((i) => {
    const tree = i.id ? trackerTrees.get(i.id)?.tree : null;
    return tree
      ? { ...i, children: tree.children.map(withStatus), more_children: tree.more_children, more_closed: tree.more_closed }
      : i;
  });
}

/** Whether item `i`'s tree goes past what was read of it: a sub-issue of its first level has
 * sub-issues not read (closed ones count only with `closed`), and no read of its tree has
 * them. */
function trackerNeedsTree(i, closed) {
  if (!i.id || i.kind !== "issue") return false;
  const read = trackerTrees.get(i.id);
  if (read?.tree && (read.closed || !closed)) return false;
  return (i.children ?? []).some((c) => (c.more_children ?? 0) > (closed ? 0 : c.more_closed ?? 0));
}

/** Reads item `i`'s sub-issue tree three levels down (GET /api/tracker/items/tree), closed
 * sub-issues only while Show closed sub-issues is on, and draws the list again with it. Its
 * row says it is reading, and an error stays in its row. */
function readTrackerTree(i) {
  const was = trackerTrees.get(i.id);
  if (was?.reading) return was.reading;
  const closed = $("#tracker-items-closed").checked;
  const reading = (async () => {
    try {
      const tree = await api(`/api/tracker/items/tree?id=${encodeURIComponent(i.id)}&closed=${closed}`);
      trackerTrees.set(i.id, { closed, tree });
    } catch (err) {
      trackerTrees.set(i.id, { ...was, reading: null, error: err.message });
    }
    renderTrackerItems();
  })();
  trackerTrees.set(i.id, { ...was, error: null, reading });
  renderTrackerItems();
  return reading;
}

/** The node of issue `key` in `view` (planTree.shown), or null. */
function trackerNodeOf(view, key) {
  if (view.key === key) return view;
  for (const c of view.children) {
    const found = trackerNodeOf(c, key);
    if (found) return found;
  }
  return null;
}

/** Runs `act(item, all, at)` with issue `key`'s plan item `item` of Board items' row
 * `ctx.item`, on the list `ctx.all`, with what to say in `at`. When the row's tree is read
 * only to its first level, it reads the rest first (readTrackerTree), so Plan it and Draft
 * with a model… see the whole tree: then `item` is made again from it, and `at` is its row. */
async function trackerWholeTree(ctx, key, item, at, act) {
  if (!trackerNeedsTree(ctx.item, $("#tracker-items-closed").checked)) return act(item, ctx.all, at);
  await readTrackerTree(ctx.item);
  if (!trackerTrees.get(ctx.item.id)?.tree || !trackerBoard) return null;
  const all = trackerItemsWithTrees(trackerBoard);
  const whole = all.find((i) => i.id === ctx.item.id);
  const node = whole ? trackerNodeOf(planTree.shown(whole, all, ctx.repo, ctx.claimed), key) : null;
  if (!node?.plan) return null;
  const row = [...$("#tracker-items").querySelectorAll("li.tracker-item")].find((r) => r.getAttribute("data-id") === whole.id);
  return act(node.plan.item, all, row ?? null);
}

/** Board items' list: the open items the filter keeps, by status (or all as Open without a
 * board), then those with every sub-issue done in a last group, closed at first; each group
 * in the order trackerCompare sets. An item that
 * shows in another's sub-issue tree shows only there (trackerNested). Each says what plan has
 * it and its sub-issues (planTree.claims of the plans in Tasks). What had focus in the list
 * keeps it. */
function renderTrackerItems() {
  const res = trackerBoard;
  if (!res) return;
  const list = $("#tracker-items");
  const focusKey = (n) => `${n.localName} ${n.getAttribute("aria-label") ?? n.textContent}`;
  const focused = list.contains(document.activeElement) ? focusKey(document.activeElement) : null;
  const shows = { closed: $("#tracker-items-closed").checked, query: $("#tracker-items-filter").value };
  const claimed = planTree.claims(state.tasks ?? []);
  const items = trackerItemsWithTrees(res);
  const nested = trackerNested(items, res.repo);
  const groups = new Map();
  const done = [];
  for (const i of items.filter((item) => item.open && !nested.has(item))) {
    const row = trackerItemNode(i, items, res.repo, shows, claimed);
    if (!row) continue;
    if (trackerAllDone(i)) {
      done.push({ i, row });
      continue;
    }
    const key = res.board ? i.status || "No status" : "Open";
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push({ i, row });
  }
  const ordered = (entries) => [...entries].sort((a, b) => trackerCompare(a.i, b.i)).map((e) => e.row);
  const shown = [...groups].map(([status, rows]) => el("li", { class: "tracker-group" },
    el("h3", { text: `${status} (${rows.length})` }),
    el("ul", { class: "list" }, ...ordered(rows))));
  if (done.length) {
    const rows = el("ul", { class: "list", id: "tracker-items-done", hidden: !trackerDoneOpen }, ...ordered(done));
    const toggle = el("button", {
      type: "button", class: "btn link small tracker-toggle", "aria-expanded": String(trackerDoneOpen),
      "aria-controls": "tracker-items-done",
      title: "Items still open with every sub-issue done: they can be closed",
      onclick: () => {
        trackerDoneOpen = !trackerDoneOpen;
        rows.hidden = !trackerDoneOpen;
        toggle.setAttribute("aria-expanded", String(trackerDoneOpen));
      },
    }, `All sub-issues done (${done.length})`);
    shown.push(el("li", { class: "tracker-group" }, el("h3", {}, toggle), rows));
  }
  const empty = planTree.matches("", shows.query) ? "Nothing open." : "No item or open sub-issue matches the filter.";
  list.replaceChildren(...(shown.length ? shown : [el("li", { class: "muted small", text: empty })]));
  if (focused) [...list.querySelectorAll("a, button")].find((n) => focusKey(n) === focused)?.focus();
  const kept = [...groups.values()].reduce((n, rows) => n + rows.length, done.length);
  $("#tracker-items-status").textContent = shows.query.trim()
    ? `${nOf(kept, "item")} ${kept === 1 ? "matches" : "match"} the filter.` : "";
}

/** Whether item `i` is still open with every sub-issue done: nothing is left to plan, and it
 * can be closed. */
function trackerAllDone(i) {
  return Boolean(i.sub_issues && i.sub_issues[1] > 0 && i.sub_issues[0] >= i.sub_issues[1]);
}

/** What label `name` says on Board items: { kind, rank } with `kind` "priority" (P0 to P4,
 * ranked 0 to 4), "severity" (Sev1 to Sev4, ranked 1 to 4), "kind" (bug, enhancement,
 * documentation, ranked in that order) or "label" for any other. */
function trackerLabel(name) {
  const priority = /^p([0-4])$/i.exec(name);
  if (priority) return { kind: "priority", rank: Number(priority[1]) };
  const severity = /^sev[ -]?([1-4])$/i.exec(name);
  if (severity) return { kind: "severity", rank: Number(severity[1]) };
  const kind = ["bug", "enhancement", "documentation"].indexOf(name.toLowerCase());
  return kind >= 0 ? { kind: "kind", rank: kind } : { kind: "label", rank: 0 };
}

/** Where `labels` put an issue among others: [priority, severity, kind], each its best label's
 * rank, and past every rank without one. */
function trackerRank(labels = []) {
  const said = labels.map(trackerLabel);
  const best = (kind, none) => Math.min(none, ...said.filter((l) => l.kind === kind).map((l) => l.rank));
  return [best("priority", 5), best("severity", 5), best("kind", 3)];
}

/** The order of Board items `a` and `b` (items, or tree nodes of planTree.shown): by priority
 * (P0 first, none last), then severity (Sev1 first, none last), then kind (bugs, then
 * enhancements, then documentation), then the oldest first: the first opened (numbers say
 * which is older only within one repository), then, where GitHub didn't say when, the lowest
 * number. */
function trackerCompare(a, b) {
  const [x, y] = [trackerRank(a.labels), trackerRank(b.labels)];
  const far = Number.MAX_SAFE_INTEGER;
  const opened = (i) => {
    const at = Date.parse(i.created ?? "");
    return Number.isNaN(at) ? far : at;
  };
  return x[0] - y[0] || x[1] - y[1] || x[2] - y[2] || opened(a) - opened(b) || (a.number ?? far) - (b.number ?? far);
}

/** Issue labels `labels` as chips, or null for none: priority, then severity, then kind, then
 * the rest as GitHub lists them. Each shows the label's name, and says what it is to screen
 * readers ("priority P1", "severity Sev2", "kind bug", "label dogfood"), never by color. */
function trackerLabelChips(labels = []) {
  if (!labels.length) return null;
  const order = ["priority", "severity", "kind", "label"];
  const chips = labels.map((name) => ({ name, ...trackerLabel(name) }))
    .sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind) || a.rank - b.rank);
  return el("span", { class: "tracker-labels" }, ...chips.map((c) => el("span", { class: `tracker-label ${c.kind}` },
    el("span", { class: "visually-hidden", text: `${c.kind} ` }), c.name)));
}

/** Closes item `i` on GitHub (POST /api/tracker/close) once the owner confirms, with `button`
 * busy while it asks, then reads the list again. A refusal, such as a sub-issue still open,
 * shows in its row `row` (an item's, or a sub-issue's in a tree) in the agent's words. */
async function trackerCloseItem(i, row, button) {
  const ok = await confirmDialog({
    title: `Close #${i.number}?`,
    body: `Every sub-issue of #${i.number} is done, so nothing is left to plan. It is closed on GitHub, where you can reopen it.`,
    confirm: "Close the issue",
    irreversible: true,
  });
  if (!ok) return;
  // Its own refusal only, not one a sub-issue's row in its tree shows.
  [...row.querySelectorAll(".tracker-close-error")].find((n) => n.parentNode === row)?.remove();
  try {
    const closed = await busyButton(button, "Closing…", () => api("/api/tracker/close", {
      method: "POST", body: JSON.stringify({ number: i.number }),
    }));
    if (closed === undefined) return;
  } catch (err) {
    const said = el("p", { class: "form-error tracker-close-error", role: "alert" });
    showRequestError(said, err);
    row.append(said);
    return;
  }
  toast(`Closed #${i.number}`);
  await loadTrackerItems();
}

/** The open items of `items` (on the tracker `repo`) that show in the sub-issue tree of an
 * item listed on its own, as far as it was read (planTree.MAX_LEVELS levels): Board items
 * lists them only there, not again on their own (#2022). One that no such tree has (yet)
 * stays listed on its own, and its card says what it is part of. */
function trackerNested(items, repo) {
  const own = (r) => (!r || (repo && r.toLowerCase() === repo.toLowerCase()) ? "" : r.toLowerCase());
  const keyOf = (i) => `${own(i.repo)}#${i.number}`;
  const issues = items.filter((i) => i.open && i.kind === "issue" && i.number);
  const under = new Map(issues.map((i) => {
    const keys = new Set();
    const walk = (c, depth) => {
      keys.add(keyOf(c));
      if (depth < planTree.MAX_LEVELS) (c.children ?? []).forEach((k) => walk(k, depth + 1));
    };
    (i.children ?? []).forEach((c) => walk(c, 1));
    keys.delete(keyOf(i));
    return [i, keys];
  }));
  const inside = (i, parents) => parents.some((p) => p !== i && under.get(p).has(keyOf(i)));
  let nested = issues.filter((i) => inside(i, issues));
  const listed = issues.filter((i) => !nested.includes(i));
  for (;;) {
    // Those in no listed item's tree are listed on their own, the outermost first.
    const loose = nested.filter((i) => !inside(i, listed));
    if (!loose.length) break;
    const outer = loose.filter((i) => !inside(i, loose));
    const add = outer.length ? outer : loose;
    listed.push(...add);
    nested = nested.filter((i) => !add.includes(i));
  }
  return new Set(nested);
}

/** Facts `parts` for a line of Board items, set apart with " · " (the empty ones left out):
 * each text, a node, or a list of them. A text keeps a name with a hyphen or a slash, such as
 * acme/lib#5, whole (wholeWords), and an issue number never breaks. */
function trackerFacts(parts) {
  return parts.filter((p) => p && (!Array.isArray(p) || p.length)).flatMap((p, n) => [
    ...(n ? [" · "] : []), ...(typeof p === "string" ? wholeWords(p) : [p].flat()),
  ]);
}

/** How far the run that works on item `i` is: the newest plan in Tasks (`tasks`) whose steps'
 * run issue (plan_issue) is it, as [a link to its card, ": D of N steps done"]; null when no
 * plan's run works on it. */
function trackerRunFact(i, tasks = []) {
  const url = i.url?.toLowerCase();
  if (!url) return null;
  const plans = tasks.filter((t) => t.plan != null && t.plan_issue?.url?.toLowerCase() === url).map((t) => t.plan);
  if (!plans.length) return null;
  const plan = Math.max(...plans);
  const steps = tasks.filter((t) => t.plan === plan);
  const done = steps.filter((t) => t.status === "done").length;
  return [trackerPlanLink(plan), `: ${done} of ${nOf(steps.length, "step")} done`];
}

/** Item `i`'s "part of #N", with a link to that issue on GitHub when its own link says where
 * it is. */
function trackerPartOf(i) {
  const ref = `#${i.parent}`;
  const url = /\/issues\/\d+$/.test(i.url ?? "") ? i.url.replace(/\d+$/, String(i.parent)) : null;
  return ["part of ", url ? externalLink(url, ref, `${ref}, the issue it is part of`) : ref];
}

/** Board items' row for item `i` (of `all`, on the tracker `repo`, with what plan has each
 * issue, `claimed`: planTree.claims): a toggle for its sub-issue tree, then its number and
 * title (whole, wrapping between its words and never inside a name with a hyphen; the same in
 * its tooltip) with its facts, set apart with " · ", beside it or, when they don't fit, on a
 * line of their own under it: how many of its sub-issues are closed, how far the plan whose
 * run works on it is, its kind, repository, agent, assignees, what it is part of, the pull
 * requests that close it and its open needs; then its labels (trackerLabelChips); and Plan
 * it and Draft with a model… for an issue of the tracker's repository that can be planned as
 * one piece of work, or Close… for one whose sub-issues are all done. Under its
 * title: what plan has it or why it can't be planned, then its tree, as `shows` says (its
 * `closed` switch and filter `query`). A tree read only to its first level reads the rest as
 * it opens (readTrackerTree). Null when the filter keeps neither it nor a sub-issue. */
function trackerItemNode(i, all, repo, shows = {}, claimed = null) {
  const name = `${i.number ? `#${i.number} ` : ""}${i.title}`;
  const tree = i.kind === "issue" && i.number ? planTree.shown(i, all, repo, claimed) : null;
  const seen = tree ? planTree.visible(tree, shows) : null;
  if (!(seen ? seen.matches : planTree.keeps(i, name, shows.query))) return null;
  const sub = i.sub_issues;
  const facts = trackerFacts([
    sub ? el("span", { class: "tracker-item-done", title: "How many of its sub-issues are closed on GitHub: a step's closes when its pull request merges" },
      el("progress", { max: sub[1], value: sub[0], "aria-hidden": "true" }),
      `${sub[0]} of ${sub[1]} closed`) : null,
    trackerRunFact(i, state.tasks ?? []),
    i.kind === "pull_request" ? "pull request" : i.kind === "draft" ? "draft" : "",
    i.repo ?? "",
    i.agent ? `agent ${i.agent}` : "",
    i.assignees.length ? `assigned to ${i.assignees.join(", ")}` : "",
    i.parent ? trackerPartOf(i) : null,
    i.pull_requests.length ? `closed by ${i.pull_requests.map((n) => `#${n}`).join(", ")} when merged` : "",
    tree ? planTree.needsWords(tree.needs) : "",
  ]);
  const allDone = trackerAllDone(i);
  const own = i.kind === "issue" && !i.repo && Boolean(i.number);
  const plannable = own && !allDone && Boolean(tree?.plan?.can);
  const closable = own && allDone && !tree?.claim?.held;
  const key = `${i.repo ?? ""}#${i.number}`;
  const id = `tracker-tree-${key.replace(/[^A-Za-z0-9_-]/g, "-")}`;
  const more = trackerNeedsTree(i, Boolean(shows.closed)) ? () => readTrackerTree(i) : null;
  const ctx = { all, repo, claimed, row: i.number, item: i, root: tree?.key, more };
  const subs = seen ? trackerTreeNode(seen.tree, ctx, `Sub-issues of ${tree.ref}`, seen.hidden) : null;
  const row = el("li", { class: "tracker-item", "data-id": i.id });
  let toggle = el("span", { class: "tracker-toggle-space", "aria-hidden": "true" });
  if (subs) {
    const open = trackerTreeOpen.get(key) ?? (seen.rows > 0 && seen.open <= TRACKER_TREE_OPEN);
    subs.id = id;
    subs.hidden = !open;
    toggle = el("button", {
      type: "button", class: "btn link small tracker-toggle", "aria-expanded": String(open), "aria-controls": id,
      "aria-label": `Sub-issues of ${tree.ref}`, title: "Show or hide its sub-issues",
      onclick: () => {
        const now = subs.hidden;
        subs.hidden = !now;
        toggle.setAttribute("aria-expanded", String(now));
        trackerTreeOpen.set(key, now);
        return now && more ? more() : null;
      },
    });
  }
  const close = closable ? el("button", {
    type: "button", class: "btn small", "aria-label": `Close: #${i.number}`,
    title: "Every sub-issue of it is done: close it on GitHub, once you confirm",
    onclick: () => trackerCloseItem(i, row, close),
  }, "Close…") : null;
  row.append(
    el("div", { class: "tracker-item-line" },
      toggle,
      el("div", { class: "tracker-item-main" },
        i.url ? externalLink(i.url, wholeWords(name), name, { class: "task-title tracker-item-title", title: name })
          : el("span", { class: "task-title tracker-item-title", title: name }, ...wholeWords(name)),
        facts.length ? el("span", { class: "tracker-item-facts muted small" }, ...facts) : null,
        trackerLabelChips(i.labels)),
      close ? el("span", { class: "tracker-item-actions" }, close) : null,
      plannable ? el("span", { class: "tracker-item-actions" },
        el("button", {
          type: "button", class: "btn small", "aria-label": `Plan it: #${i.number}`,
          title: "A plan that works on it: a step per open sub-issue at the bottom of its tree, after the steps for what each needs, with the folder's plan conventions applied, for you to check and run",
          onclick: (event) => busyButton(event.currentTarget, null, () => trackerWholeTree(ctx, tree.key, i, row,
            (item, every, at) => planFromItem(item, every, repo, at, { claimed }))),
        }, "Plan it"),
        el("button", {
          type: "button", class: "btn small", "aria-label": `Draft with a model: a plan for #${i.number}`,
          title: "Your profile's model reads the issue, its sub-issues and what they need, and writes a plan for it, for you to review and run",
          onclick: () => trackerWholeTree(ctx, tree.key, i, row, (item, every) => draftFromItem(item, every, repo, claimed)),
        }, "Draft with a model…")) : null));
  const note = tree ? trackerPlanNote(tree, "p") : null;
  if (note) row.append(note);
  const read = i.id ? trackerTrees.get(i.id) : null;
  if (read?.reading) row.append(el("p", { class: "muted small", text: "Reading its sub-issues…" }));
  if (read?.error) row.append(el("p", { class: "form-error", role: "alert", text: read.error }));
  if (read?.tree?.notes?.length) row.append(el("p", { class: "muted small", text: read.tree.notes.join(" ") }));
  if (subs) row.append(subs);
  return row;
}

/** The sub-issues of `node` (planTree.visible's tree) as nested lists, so Tab walks them in
 * tree order and screen readers say each list's level, in the order their needs set
 * (trackerOrder): each a link to the issue on GitHub (its title whole, wrapping between its
 * words) with its status, open needs and what plan has it, then its own; how many aren't
 * shown (with a button that reads them, while the row's tree is read only to its first
 * level), and at the top level how many closed ones are `hidden`. When they are separate
 * pieces of work, those that need one another show together as one (see trackerUnitNode).
 * `ctx` is the row's { all, repo, claimed, row: its item's number, item, root: its tree's
 * key, more: what reads the rest of its tree, if it needs reading }; `label` names the list.
 * Null for none. */
function trackerTreeNode(node, ctx, label = null, hidden = 0) {
  const byKey = new Map(node.children.map((c) => [c.key, c]));
  // While the filter leaves out some of a group, the sub-issues it keeps show on their own.
  const groups = node.plan && !node.plan.can
    ? node.plan.units.filter((u) => u.length > 1 && u.every((k) => byKey.has(k)))
    : [];
  const shownGroups = new Set();
  const kids = [];
  for (const c of trackerOrder(node.children)) {
    const group = groups.find((g) => g.includes(c.key));
    if (!group) kids.push(trackerSubNode(c, ctx));
    else if (!shownGroups.has(group)) {
      shownGroups.add(group);
      kids.push(trackerUnitNode(node, trackerOrder(group.map((k) => byKey.get(k))), ctx));
    }
  }
  if (node.unread > 0 && !node.below && ctx.more && node.key !== ctx.root) {
    const words = `Show ${nOf(node.unread, "more sub-issue")}`;
    kids.push(el("li", { class: "tracker-node" }, el("button", {
      type: "button", class: "btn link small", "aria-label": `${words} of ${node.ref}`,
      title: "Reads them from GitHub", onclick: ctx.more,
    }, words)));
  } else if (node.unread > 0) {
    kids.push(el("li", { class: "tracker-node muted small", text: node.below
      ? `${nOf(node.unread, "more sub-issue")} below the third level, not shown`
      : `${nOf(node.unread, "more sub-issue")} not read from GitHub` }));
  }
  if (hidden) {
    kids.push(el("li", { class: "tracker-node tracker-hidden muted small", text: `${nOf(hidden, "closed sub-issue")} hidden` }));
  }
  if (!kids.length) return null;
  return el("ul", { class: "tracker-tree", "aria-label": label }, ...kids);
}

/** Sub-issues `nodes` (planTree.visible's) in the order their needs set: one that another
 * needs (it or an issue under it, the other or an issue under that) comes first; otherwise,
 * and among those whose needs make a cycle, as trackerCompare orders items (priority,
 * severity, kind, then number). Where GitHub lists them, such as a sub-issue added before a
 * run's steps, doesn't count. */
function trackerOrder(nodes) {
  const all = (n, of, out = new Set()) => {
    of(n).forEach((r) => out.add(r));
    n.children.forEach((c) => all(c, of, out));
    return out;
  };
  const refs = new Map(nodes.map((n) => [n, all(n, (x) => [x.ref])]));
  const after = new Map(nodes.map((n) => {
    const needs = all(n, (x) => x.needs.map((need) => need.ref));
    return [n, nodes.filter((o) => o !== n && [...refs.get(o)].some((r) => needs.has(r)))];
  }));
  const left = [...nodes].sort((a, b) => trackerCompare(a, b) || a.ref.localeCompare(b.ref));
  const out = [];
  while (left.length) {
    const next = left.find((n) => after.get(n).every((o) => out.includes(o))) ?? left[0];
    out.push(next);
    left.splice(left.indexOf(next), 1);
  }
  return out;
}

/** Sub-issue `c`'s item in its tree: its link (its title whole, wrapping between its words,
 * the same in its tooltip), then its facts set apart with " · ": its status, open needs and
 * what plan has it or why it can't be planned; its labels (trackerLabelChips); its Plan… menu
 * when it can be (trackerPlanMenu), or Close… when every sub-issue of it is done
 * (trackerCloseItem), then its sub-issues. A cycle in what its issues need is
 * said in it. */
function trackerSubNode(c, ctx) {
  const name = `${c.ref} ${c.title}`;
  const facts = trackerFacts([c.open ? c.status ?? "open" : "closed", planTree.needsWords(c.needs), trackerPlanNote(c)]);
  const li = el("li", { class: c.open ? "tracker-node" : "tracker-node closed" });
  // As on an item's own row: an open issue of the tracker's that no plan holds (c.plan).
  const closable = Boolean(c.plan) && trackerAllDone(c);
  const close = closable ? el("button", {
    type: "button", class: "btn small", "aria-label": `Close: ${c.ref}`,
    title: "Every sub-issue of it is done: close it on GitHub, once you confirm",
    onclick: () => trackerCloseItem(c, li, close),
  }, "Close…") : null;
  li.append(el("span", { class: "tracker-node-line" },
    c.url ? externalLink(c.url, wholeWords(name), name, { title: name }) : el("span", { title: name }, ...wholeWords(name)),
    el("span", { class: "tracker-node-facts muted small" }, ...facts),
    trackerLabelChips(c.labels),
    close ?? (c.plan?.can ? trackerPlanMenu(c, ctx, li) : null)));
  const subs = trackerTreeNode(c, ctx);
  if (subs) li.append(subs);
  return li;
}

/** Sub-issues of `parent` (`members`) that need one another, together: a line that says
 * they are one piece of work with one Plan it, which plans `parent` with just them, then
 * each of them. */
function trackerUnitNode(parent, members, ctx) {
  const refs = members.map((m) => m.ref);
  const names = `${refs.slice(0, -1).join(", ")} and ${refs.at(-1)}`;
  const li = el("li", { class: "tracker-unit" });
  li.append(
    el("span", { class: "tracker-node-line tracker-unit-line" },
      el("span", { text: `One piece of work: ${names} need one another` }),
      el("button", {
        type: "button", class: "btn small", "aria-label": `Plan it: ${names} together`,
        title: `A plan for these sub-issues of ${parent.ref}: a step per open issue at the bottom of their trees, after the steps for what each needs`,
        onclick: (event) => busyButton(event.currentTarget, null, () => trackerWholeTree(ctx, parent.key, parent.plan.item, li,
          (item, every, at) => planFromItem(item, every, ctx.repo, at, { claimed: ctx.claimed, only: members.map((m) => m.key), name: names }))),
      }, "Plan it")),
    el("ul", { class: "tracker-tree", "aria-label": `${names}, one piece of work` }, ...members.map((m) => trackerSubNode(m, ctx))));
  return li;
}

/** Sub-issue `c`'s Plan… menu, named for it: Plan it and Draft with a model… on just it,
 * its open sub-issues and what they need. A cycle is said in `li`, its item. */
function trackerPlanMenu(c, ctx, li) {
  return menuButton({
    id: `tracker-plan-${ctx.row}-${c.key.replace(/[^A-Za-z0-9]/g, "-")}`,
    label: "Plan…",
    ariaLabel: `Plan ${c.ref}`,
    title: "Plan this issue on its own: its open sub-issues and what they need",
    items: [
      {
        text: "Plan it", hint: "A step per open sub-issue at the bottom of its tree, after what each needs",
        onclick: () => trackerWholeTree(ctx, c.key, c.plan.item, li,
          (item, every, at) => planFromItem(item, every, ctx.repo, at, { claimed: ctx.claimed })),
      },
      {
        text: "Draft with a model…", hint: "Your profile's model reads it and writes a plan for it",
        onclick: () => trackerWholeTree(ctx, c.key, c.plan.item, li,
          (item, every) => draftFromItem(item, every, ctx.repo, ctx.claimed)),
      },
    ],
  });
}

/** What plan has issue `node` (planTree.shown), with a link to that plan's card, and why it
 * can't be planned as one piece of work, as a `tag` element; null when there's nothing to
 * say. */
function trackerPlanNote(node, tag = "span") {
  const words = node.claim?.words;
  const why = node.plan?.why;
  if (!words && !why) return null;
  return el(tag, { class: "muted small tracker-plan-note" },
    words ? [words.lead, words.plan != null ? trackerPlanLink(words.plan) : null, words.tail] : null,
    words && why ? " · " : null,
    why);
}

/** A link to plan `plan`'s card in Tasks: it closes Board items and shows the card. */
function trackerPlanLink(plan) {
  return el("a", {
    href: `#plan-${plan}`, title: `Show plan ${plan} in Tasks`,
    onclick: (event) => {
      event.preventDefault();
      $("#tracker-items-dialog").close();
      taskGroupsReveal(`plan:${plan}`);
    },
  }, `plan ${plan}`);
}

/** The plan kind an issue's labels say (bug, feature, enhancement, documentation, task). */
function kindOfLabels(labels = []) {
  const names = labels.map((l) => l.toLowerCase());
  return planText.KINDS.find((k) => names.includes(k.label))?.value ?? null;
}

/** A plan that works on issue `item` (ui/plan-tree.js): a step per open issue at the bottom
 * of its open sub-issue tree (or one for it), after the steps for what it needs, on #any in
 * the first folder a worker shares, of the kind its labels say. The issues a plan has
 * (`claimed`) are left out; with `only`, so are the item's sub-issues it doesn't name, and
 * `name` says which sub-issues the plan is for. The agent then applies the folder's plan
 * conventions to it (POST /api/plans/conventions, #2890), as the plan check's Apply the
 * conventions does: their squad, verify=, checks:, and a pull request step with their
 * pr_labels where they ship through pull requests; a folder without conventions keeps it as
 * it is. A cycle in what its issues need, or the agent's refusal, shows in `row`, the item's
 * line, instead, and Board items stays open. */
async function planFromItem(item, all, repo, row, { claimed = null, only = null, name = null } = {}) {
  const workers = state.peers.filter((p) => p.capabilities.length);
  const share = workers.flatMap((p) => p.shares ?? []).find((s) => s.name !== "data");
  const kind = kindOfLabels(item.labels);
  const made = planTree.plan(item, all, { repo, target: share ? `#any:${share.name}` : "#any", kind, claimed, only });
  row?.querySelector(".form-error")?.remove();
  const failed = (message) => (row
    ? row.append(el("p", { class: "form-error", role: "alert", text: message }))
    : toast(message, "error"));
  if (made.error) {
    failed(made.error);
    return;
  }
  // Only the last Plan it asked for fills the composer.
  const ask = (planFromItem.asked = (planFromItem.asked ?? 0) + 1);
  let applied;
  try {
    applied = await api("/api/plans/conventions", { method: "POST", body: JSON.stringify({ text: made.text }) });
  } catch (err) {
    if (ask === planFromItem.asked) failed(err.message);
    return;
  }
  if (ask !== planFromItem.asked) return;
  $("#tracker-items-dialog").close();
  document.querySelector('[data-mode="plan"]')?.click();
  state.playbook = null;
  const composer = $("#composer-input");
  composer.value = applied.text;
  // Checks the plan and brings Track on GitHub and Kind up to date with it.
  composer.dispatchEvent(new Event("input", { bubbles: true }));
  composer.focus();
  const notes = applied.notes?.length ? `. ${applied.notes.join(". ")}.` : "";
  toast(`A plan for ${name ?? `#${item.number}`}: check who does each step and how it is checked, then run it${notes}`);
}

/** The issue Draft with a model… was opened on from Board items, with its tree and needs
 * as text (planTree.outline): sent with the draft while Describe still names that issue. */
let draftTree = null;

/** Opens Describe with issue `item` named: the profile's model reads it, with its sub-issues
 * and what they need (and what plan has any of them, `claimed`), and drafts the plan. */
function draftFromItem(item, all, repo, claimed = null) {
  draftTree = { issue: `#${item.number}`, text: planTree.outline(item, all, { repo, claimed }) };
  $("#tracker-items-dialog").close();
  document.querySelector('[data-mode="plan"]')?.click();
  openPlanDraft();
  const issue = $("#plan-draft-issue");
  issue.value = `#${item.number}`;
  issue.removeAttribute("aria-invalid");
  showPlanDraftIssueHint();
  // The editor opened on this issue: Discard keeps it, and the kept draft follows (#2894); a
  // drafting session for another issue ends.
  planDraftOpenedWith("issue");
  planDraftIssueChanged();
}

/** The tree and needs Draft with a model… sends for issue `issue` (as typed), if any. */
function draftTreeFor(issue) {
  const reference = planText.namedIssue(issue);
  return draftTree && reference && planText.issueRef(reference) === draftTree.issue ? draftTree.text : null;
}

// ---------- Board items › Suggest next (#2812) ----------
/** The current request and poll timer, and the time of the answer still on screen. */
function trackerSuggestState() {
  trackerSuggestState.s ??= { ask: null, at: null };
  return trackerSuggestState.s;
}

function stopTrackerSuggest() {
  const suggest = trackerSuggestState();
  const ask = suggest.ask;
  if (!ask) return;
  suggest.ask = null;
  clearTimeout(ask.poll);
  ask.controller.abort();
  ask.restore();
  $("#tracker-suggestions").removeAttribute("aria-busy");
}

function clearTrackerSuggestions() {
  stopTrackerSuggest();
  trackerSuggestState().at = null;
  $("#tracker-suggest-status").textContent = "";
  $("#tracker-suggest-status").title = "";
  $("#tracker-suggest-error").textContent = "";
  const list = $("#tracker-suggestions");
  list.replaceChildren();
  list.hidden = true;
}

/** Only the button starts a refresh. Polls read the last answer without asking the model again. */
function suggestTrackerNext() {
  const button = $("#tracker-suggest");
  if (buttonBusy(button)) return;
  const suggest = trackerSuggestState();
  suggest.ask = { controller: new AbortController(), restore: markBusy(button, "Suggesting…") };
  $("#tracker-suggest-error").textContent = "";
  trackerSuggestStatus(true);
  $("#tracker-suggestions").setAttribute("aria-busy", "true");
  return readTrackerSuggestions(suggest.ask, { method: "POST", body: JSON.stringify({}) });
}

async function readTrackerSuggestions(ask, options = {}) {
  const suggest = trackerSuggestState();
  const dialog = $("#tracker-items-dialog");
  if (ask !== suggest.ask || !dialog.open) return;
  let res;
  try {
    res = await api("/api/tracker/suggest", { ...options, signal: ask.controller.signal });
    if (!Array.isArray(res?.suggestions)) throw new Error("The agent didn't return a list of suggestions.");
  } catch (err) {
    if (ask !== suggest.ask || !dialog.open) return;
    stopTrackerSuggest();
    trackerSuggestStatus(false, true);
    showRequestError($("#tracker-suggest-error"), err);
    return;
  }
  if (ask !== suggest.ask || !dialog.open) return;
  // Even on a failed refresh the server filters the last good list for newly taken work.
  suggest.at = res.state_at_ms;
  showTrackerSuggestions(res.suggestions.filter(trackerSuggestRef));
  trackerSuggestStatus(res.state_refreshing, res.error);
  if (res.state_refreshing) {
    ask.poll = setTimeout(() => readTrackerSuggestions(ask), TRACKER_POLL_MS);
  } else {
    stopTrackerSuggest();
    if (res.error) $("#tracker-suggest-error").textContent = res.error;
  }
}

function trackerSuggestStatus(refreshing, failed) {
  const status = $("#tracker-suggest-status");
  const count = $("#tracker-suggestions").children.length;
  const at = trackerSuggestState().at;
  // Don't announce a new number of seconds on every poll.
  const age = count && at != null ? `Updated ${Date.now() - at < 60000 ? "just now" : fromNow(at / 1000)}` : "";
  const result = count
    ? `The model suggests ${nOf(count, "item")} to plan next, the first one first.`
    : "The model suggested nothing to plan next.";
  const text = refreshing ? [age, "updating…"].filter(Boolean).join(" · ")
    : failed ? age : [result, age].filter(Boolean).join(" ");
  if (status.textContent !== text) status.textContent = text;
  status.title = age ? stamp(at) : "";
}

/** Keep the board and its filter untouched, and follow a Draft button by repository and issue
 * even when its rank or target changes. */
function showTrackerSuggestions(shown) {
  const list = $("#tracker-suggestions");
  const focused = list.contains(document.activeElement);
  const restore = trackerSuggestionSelection(list);
  reconcileList(list, shown.map((s, n) => ({ s, n })), {
    key: ({ s }) => trackerSuggestRef(s),
    ...keyedRows(({ s, n }) => trackerSuggestionNode(s, n), JSON.stringify),
  });
  list.hidden = !shown.length;
  if (focused && !list.contains(document.activeElement)) $("#tracker-suggest").focus({ preventScroll: true });
  restore?.();
}

/** Moving or replacing a row can collapse a text selection. Restore its endpoints only where
 * the same text is still present in the same suggestion. */
function trackerSuggestionSelection(list) {
  const selection = document.getSelection?.();
  if (!selection || selection.isCollapsed) return;
  if (!list.contains(selection.anchorNode) || !list.contains(selection.focusNode)) return;
  const endpoint = (node) => {
    const path = [];
    let row = node;
    while (row !== list && row.parentNode !== list) {
      path.unshift([...row.parentNode.childNodes].indexOf(row));
      row = row.parentNode;
    }
    const key = row.getAttribute("data-key");
    return () => {
      const current = [...list.children].find((child) => child.getAttribute("data-key") === key);
      const found = path.reduce((part, index) => part?.childNodes?.[index], current);
      return found?.nodeType === node.nodeType && found.textContent === node.textContent
        && found.childNodes?.length === node.childNodes?.length ? found : null;
    };
  };
  const anchor = endpoint(selection.anchorNode);
  const focus = endpoint(selection.focusNode);
  const { anchorOffset, focusOffset } = selection;
  return () => {
    const a = anchor();
    const f = focus();
    if (a && f && (selection.anchorNode !== a || selection.focusNode !== f)) {
      selection.setBaseAndExtent(a, anchorOffset, f, focusOffset);
    }
  };
}

/** The model's `text` as inert text (never HTML, Markdown or a link), with each hidden
 * character shown as a marker (ui/markdown.js), where the page has it. */
function trackerSuggestText(text) {
  const words = String(text ?? "");
  return typeof mdShow === "function" ? mdShow(words, { untrusted: true }) : [words];
}

/** How Board items names suggested item `s` ({ item, repo }, as POST /api/tracker/suggest
 * answers it): "#N" in the tracker's repository, "owner/name#N" in another; null for any other
 * shape. */
function trackerSuggestRef(s) {
  if (!Number.isInteger(s?.item) || s.item <= 0) return null;
  if (s.repo == null) return `#${s.item}`;
  return typeof s.repo === "string" && /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(s.repo) ? `${s.repo}#${s.item}` : null;
}

/** A suggestion's target, as only the shapes Proofkin knows take it: where (a #squad, a
 * #any:folder or an @peer), its effort (low, medium or high) and the other items to plan with
 * it (their references, trackerSuggestRef). Any other target the model writes goes into no
 * draft. */
function trackerSuggestTarget(s) {
  const t = s.target && typeof s.target === "object" ? s.target : {};
  const typed = typeof t.where === "string" ? t.where.trim() : "";
  // As the agent checks it (PLACE in src/tracker/suggest.rs): a name, and a folder after it.
  const where = /^[#@][A-Za-z0-9_.-]{1,64}(:[A-Za-z0-9_.-]{1,64})?$/.test(typed) ? typed : null;
  const effort = ["low", "medium", "high"].includes(t.effort) ? t.effort : null;
  const own = trackerSuggestRef(s);
  const together = [...new Set((Array.isArray(t.together) ? t.together : [])
    .map(trackerSuggestRef).filter((ref) => ref && ref !== own))];
  return { where, effort, together };
}

/** "#1, #2 and #3", of references `refs`. */
function trackerRefs(refs) {
  return refs.length > 1 ? `${refs.slice(0, -1).join(", ")} and ${refs.at(-1)}` : refs.join("");
}

/** Suggestion `s` (the `n`th, from 0) as Board items shows it: marked as the model's, its item
 * (number and title), then short bullets: why now, and its target (where, effort, the items
 * to plan with it). All the model wrote is text, shown as it wrote it, even where it isn't a
 * target Proofkin knows; only its Draft with a model… comes from Proofkin. */
function trackerSuggestionNode(s, n) {
  const t = s.target && typeof s.target === "object" ? s.target : {};
  const known = trackerSuggestTarget(s);
  const why = (Array.isArray(s.why) ? s.why : [s.why]).filter((w) => typeof w === "string" && w.trim());
  const name = trackerSuggestRef(s);
  const target = [
    typeof t.where === "string" && t.where.trim() ? el("span", {}, "where: ", el("code", {}, ...trackerSuggestText(t.where.trim()))) : null,
    typeof t.effort === "string" && t.effort.trim() ? el("span", {}, "effort: ", ...trackerSuggestText(t.effort.trim())) : null,
    known.together.length ? el("span", { text: `plan together with ${trackerRefs(known.together)}` }) : null,
  ].filter(Boolean);
  return el("li", { class: "tracker-suggestion", "data-item": String(s.item) },
    el("div", { class: "tracker-suggestion-head" },
      el("span", { class: "badge tracker-suggestion-origin", text: `Model's suggestion ${n + 1}` }),
      el("span", { class: "tracker-suggestion-title" },
        el("span", { class: "tracker-suggestion-ref", text: name }),
        typeof s.title === "string" && s.title.trim() ? [" ", ...trackerSuggestText(s.title.trim())] : null),
      el("button", {
        type: "button", class: "btn small", "data-icon": "sparkle", "data-focus": "draft",
        "aria-label": `Draft with a model: the suggested plan for ${name}`,
        title: "Opens Draft with a model… on this item and its target, for you to check and send: nothing is drafted yet",
        onclick: () => draftFromSuggestion(s),
      }, "Draft with a model…")),
    el("ul", { class: "tracker-suggestion-points" },
      why.length ? el("li", {}, el("span", { class: "tracker-suggestion-key", text: "Why now: " }),
        why.length === 1 ? trackerSuggestText(why[0].trim())
          : el("ul", {}, ...why.map((w) => el("li", {}, ...trackerSuggestText(w.trim()))))) : null,
      target.length ? el("li", {}, el("span", { class: "tracker-suggestion-key", text: "Target: " }),
        ...target.flatMap((part, k) => [k ? " · " : "", part])) : null));
}

/** What Draft with a model… says the plan should do for suggestion `s`: built only from its
 * item's number and the target's shapes Proofkin knows (trackerSuggestTarget), never from the
 * model's own words, which go to no prompt as the owner's. */
function trackerSuggestGoal(s) {
  const { where, effort, together } = trackerSuggestTarget(s);
  const parts = [`Plan ${trackerSuggestRef(s)}`];
  if (together.length) parts.push(` together with ${trackerRefs(together)}`);
  if (where) parts.push(`, on ${where}`);
  if (effort) parts.push(`, as ${effort} effort`);
  return `${parts.join("")}.`;
}

/** Draft with a model… on suggestion `s`: Describe opens with its item named (with its tree
 * and needs, as a row's Draft with a model… sends them, when Board items lists it) and what
 * the plan should do filled in from its target. It drafts and submits nothing: Draft plan
 * stays the owner's click. */
function draftFromSuggestion(s) {
  const all = trackerBoard ? trackerItemsWithTrees(trackerBoard) : [];
  const item = s.repo == null && all.find((i) => i.kind === "issue" && !i.repo && i.number === s.item);
  if (item) draftFromItem(item, all, trackerBoard.repo, planTree.claims(state.tasks ?? []));
  else {
    draftTree = null;
    $("#tracker-items-dialog").close();
    document.querySelector('[data-mode="plan"]')?.click();
    openPlanDraft();
    const issue = $("#plan-draft-issue");
    issue.value = trackerSuggestRef(s);
    issue.removeAttribute("aria-invalid");
    showPlanDraftIssueHint();
    planDraftOpenedWith("issue");
    planDraftIssueChanged();
  }
  $("#plan-draft-goal").value = trackerSuggestGoal(s);
  planDraftOpenedWith("goal");
}

// ---------- audit log ----------
const OUTCOME_TEXT = { done: "Done", failed: "Failed", cancelled: "Cancelled", refused: "Refused" };
const OUTCOME_CLASS = { done: "done", failed: "failed", cancelled: "cancelled", refused: "failed" };
const openAuditNotes = new Set();

/** What the boss's model said when it answered a delegated sign-off: folded, as a review
 * can run to pages, and kept open across reloads of the log. Its words are the model's, so
 * nothing in them is linked. */
function auditNote(e) {
  const key = `${e.ts_ms}:${e.task_id}`;
  const details = el("details", { class: "audit-note", open: openAuditNotes.has(key) || undefined },
    el("summary", { text: "What the model said" }),
    markdownShown.note(e.approval_note));
  details.addEventListener("toggle", () => {
    if (details.open) openAuditNotes.add(key); else openAuditNotes.delete(key);
  });
  return details;
}

async function loadAudit() {
  // The section asks for its own page of the log, as its toolbar and the find ask (#2499).
  const pages = typeof panePagesSection === "function" ? panePagesSection("audit") : null;
  if (pages) return pages.reload();
  const res = await api("/api/audit?limit=50");
  const panel = $("#audit-panel");
  panel.hidden = !res.enabled;
  if (!res.enabled) return;
  const list = $("#audit-list");
  list.replaceChildren();
  $("#audit-count").textContent = res.entries.length;
  if (!res.entries.length) {
    list.append(el("li", { class: "empty", text: "No peer has run a task on this agent yet." }));
  }
  for (const e of res.entries) list.append(auditItem(e));
}

/** Audit log entry `e`'s card (GET /api/audit's entries). */
function auditItem(e) {
  // The stand-in decided a question: the audit log notes only the kind of decision.
  if (e.standin) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: `Stand-in decision: ${e.standin}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: its owner held or released a pull request's merge, or every merge (#1125).
  if (e.merge_hold) {
    // Where it came from (#1198).
    const from = { web_ui: " from the web UI", command_line: " from the command line", api: " from the API", lead: " from the lead tools" }[e.from] ?? "";
    const by = `${e.by}${from}`;
    const text = {
      hold: `Merge held by ${by}`,
      release: `Merge hold released by ${by}`,
      freeze: `All merges held by ${by}`,
      thaw: `All merges released by ${by}; pull requests held one by one stay held`,
      step_hold: `Step held by ${by}`,
    }[e.merge_hold] ?? `Merge ${e.merge_hold} by ${by}`;
    // A hold a resumed run carried over names the run it came from, and its plan (#2454).
    const carried = e.carried
      ? `, carried over from ${e.carried.plan != null ? `plan ${e.carried.plan}'s run` : "run"} ${e.carried.run}`
      : "";
    const where = e.step ? ` · step ${e.step}${e.run ? ` of run ${e.run}` : ""}` : "";
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: `${text}${carried}` }),
      el("div", { class: "task-meta" }, `${stamp(e.ts_ms)}${where}`,
        e.pull ? " · " : null, e.pull ? externalLink(e.pull, "pull request", "Its pull request on GitHub") : null));
  }
  if (e.limits_by) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.limits_text ?? `${e.limits_by} set this agent's limits` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: this agent reviewed a peer's pull request with its GitHub account (#1127).
  if (e.peer_review) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.peer_review_text ?? `Reviewed a pull request for ${e.requester}` }),
      el("div", { class: "task-meta" }, stamp(e.ts_ms),
        e.review_url ? " · " : null,
        e.review_url ? externalLink(e.review_url, "review", "The review on GitHub") : null));
  }
  // Not a task: this agent approved, or declined approving, a peer's pull request (#1128),
  // or commented, its owner having it post automatic decisions as comments (#1209).
  if (e.peer_approval) {
    const problem = e.peer_approval !== "approved" && !e.commented;
    const posted = e.commented ? "comment" : "approval";
    return el("li", { class: `audit-item peer-approval-entry${problem ? " declined" : ""}` },
      el("span", { class: "task-title", text: e.peer_approval_text ?? `${problem ? "Didn't approve" : e.commented ? "Commented on" : "Approved"} a pull request for ${e.requester}` }),
      el("div", { class: "task-meta" }, stamp(e.ts_ms),
        e.url ? " · " : null,
        e.url ? externalLink(e.url, posted, e.commented ? "The comment on GitHub" : "The approval on GitHub, an approving review") : null));
  }
  // Not a task: a peer proved its GitHub account, or was paused until it proves it again (#1204).
  if (e.peer_account) {
    const paused = e.peer_account === "paused";
    return el("li", { class: `audit-item${paused ? " peer-account-paused" : ""}` },
      el("span", { class: "task-title", text: e.peer_account_text ?? `${e.peer}: GitHub account ${e.peer_account}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: a plan step took a topic or skill of yours to a peer (#1551), named by its
  // name, size and hash, never its text, with who approved it beyond its scope.
  if (e.knowledge_share) {
    return el("li", { class: "audit-item knowledge-share-entry" },
      el("span", { class: "task-title", text: e.knowledge_share_text ?? `Shared ${e.knowledge_share} ${e.name} with ${e.peer}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: a change the owner made from an answer's card in Chat (#1745), by its kind,
  // tool and path and how it ended, never its words. Its conversation's id is no conversation
  // record's: it comes first.
  if (e.chat_action) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.chat_action_text ?? `Chat action ${e.action} (${e.kind}): ${e.tool} ${e.path}, ${e.chat_action}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: one of the owner's chat conversations was archived, deleted or removed for
  // good (#1744), named by its id only.
  if (e.conversation) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.conversation_text ?? `Chat conversation ${e.id} ${e.conversation}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: a manual change to a plan's waits or priority.
  if (e.plan_wait) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.plan_wait_text }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: a plan or a step was paused or resumed, and from where (#4359).
  if (e.plan_pause) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.plan_pause_text }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  if (e.plan_priority) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.plan_priority_text ?? `Plan ${e.plan}'s priority set to ${e.plan_priority}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: the boss took a P0 issue, triaged it or started its plan (#1879).
  if (e.fix_main) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.fix_main_text ?? `Fix main first: ${e.repo}#${e.issue} ${e.fix_main}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: the owner approved a step's .proofkin/ change to merge as owner, or the boss
  // dropped that approval when the change differed (#3040).
  if (e.owner_merge) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.owner_merge_text ?? `Merge as owner: step ${e.step} ${e.owner_merge}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: the Inbox looked at GitHub or Azure DevOps with the owner's account (#2192),
  // never saying what it read.
  if (e.inbox_call) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.inbox_call_text ?? `Inbox: ${e.call} on ${e.target}: ${e.outcome}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: one of the owner's Inbox handlers ran on a request (#2188), never saying what
  // the request or its proposals say.
  if (e.inbox_run) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.inbox_run_text ?? `Inbox: the handler ${e.inbox_run} ran on request ${e.request}: ${e.outcome}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: one of the owner's Inbox handlers made a change, signed off or on its own
  // (#2188), never saying what it says.
  if (e.inbox_act) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.inbox_act_text ?? `Inbox: the handler ${e.inbox_act}'s ${e.action} on ${e.target}: ${e.status}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // The owner deleted requests, marked them done or undid either, by Inbox ID only.
  if (e.inbox_delete || e.inbox_done) {
    const text = e.inbox_delete_text ?? e.inbox_done_text
      ?? `Inbox: ${e.count} requests ${e.inbox_delete ?? e.inbox_done}: ${(e.requests ?? []).join(", ")}`;
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: housekeeping deleted a local task branch (#4182), and why.
  if (e.branch_removed) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.branch_removed_text ?? `Housekeeping removed task branch ${e.branch_removed}: ${e.why}` }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: its owner changed this digital worker's settings (#4325), and what.
  if (e.worker_edit) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: e.worker_edit_text ?? "Its owner changed this digital worker's settings" }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  if (e.requested_by || e.event) {
    const status = e.status;
    const text = e.event ? (e.event === "pause" ? "Paused by its owner" : "Resumed by its owner")
      : status.state === "applied" ? `${e.requested_by} set this agent to ${e.state}`
      : status.state === "waiting" ? `${e.requested_by} asked to go offline when idle`
      : status.state === "timed_out" ? `${e.requested_by} asked to go offline: not idle within 6 hours`
      : `${e.requested_by} asked to go ${e.state}: ${status.reason}`;
    const why = e.origin ? ` (asked by plan run ${e.origin.run} step ${e.origin.step})` : "";
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: text + why }),
      el("div", { class: "task-meta", text: stamp(e.ts_ms) }));
  }
  // Not a task: the boss merged a plan's pull request (older entries say so only in words).
  // The words are the boss's: its pull request, run and head link or shorten as in the feed.
  if (e.automatic_merge || e.origin?.startsWith("The boss automatically merged ")) {
    return el("li", { class: "audit-item" },
      el("span", { class: "task-title", text: "Automatic merge" }),
      el("div", { class: "task-meta" }, `${stamp(e.ts_ms)} · `, ...feedParts(e.origin)));
  }
  const access = e.access ? ACCESS_SHORT[e.access] ?? e.access : "no access";
  // A plan the profile's model drafted (Plan › Draft with a model…) is no peer's task.
  const draft = e.origin === "a plan draft";
  const origin = e.approval_note ? e.origin : draft
    ? `A plan draft ${e.peer} asked for, in ${e.attempts ?? 1} ${e.attempts === 1 ? "try" : "tries"}`
    : `Part of ${e.origin} on ${e.peer}`;
  return el("li", { class: "audit-item" },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", text: `${e.peer} · ${draft ? "Plan draft" : `#${e.task_id}`} · ${e.team ? "Team step" : providerLabel(e.provider)}${e.model ? ` · ${e.model}` : ""}` }),
      el("span", { class: `tag ${OUTCOME_CLASS[e.outcome] ?? ""}`, text: OUTCOME_TEXT[e.outcome] ?? e.outcome })),
    el("div", { class: "task-meta", text: `${stamp(e.ts_ms)} · ${access} · ${duration(e.duration_ms)} · ${e.prompt_chars} chars, sha256 ${e.prompt_sha256.slice(0, 10)}` }),
    e.usage ? el("div", { class: "task-meta", title: "As its provider reported it", text: `Used ${usageText(e.usage)}` }) : null,
    e.origin ? el("div", { class: "task-meta", text: origin }) : null,
    e.approval_note ? auditNote(e) : null,
    e.error ? el("div", { class: e.outcome === "cancelled" ? "audit-note" : "audit-error", text: e.error }) : null);
}

