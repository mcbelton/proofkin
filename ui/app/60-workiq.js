// ---------- Work IQ ----------
let workiq = null;
// What the doctor's checks said last (and when), and whether they are running now.
let workiqReport = null;
let workiqChecking = false;
const WORKIQ_RESULT = { ok: ["done", "Passed"], failed: ["failed", "Failed"], skipped: ["skipped", "Skipped"] };
const WORKIQ_FIXER = { user: "you", admin: "admin", support: "support" };

/** The Work IQ card: the account this agent uses for Microsoft 365 work context (a digital
 * worker may use its owner's), how it connects, and today's calls against its budgets. */
async function loadWorkiq() {
  workiq = await api("/api/workiq");
  renderWorkiq();
  if (!authLost) syncChatWorkiq();
}

function renderWorkiq() {
  const w = workiq;
  const box = $("#workiq");
  // Rebuilt, the card keeps focus on the button that had it (or the one in its place).
  const focused = box.contains(document.activeElement) ? document.activeElement.dataset.action ?? "" : null;
  const button = (action, label, onclick, kind = "") => el("button", {
    type: "button", class: `btn small${kind ? ` ${kind}` : ""}`, "data-action": action, onclick,
  }, label);
  const check = () => el("button", {
    type: "button", class: "btn small", "data-action": "check", disabled: workiqChecking,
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
      el("div", { class: "workiq-actions" }, check(), button("budget", "Budget…", openWorkiqBudget),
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
  (box.querySelector(`button[data-action="${action}"]`) ?? box.querySelector("button") ?? $("#workiq-h")).focus();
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
        el("span", { class: `status ${cls}`, text: label }),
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
  button.disabled = true;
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
  if (button.disabled) return;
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
  button.disabled = true;
  button.textContent = "Signing in…";
  try {
    const res = await api("/api/workiq/sign-in", {
      method: "POST",
      body: JSON.stringify({ account: account.value.trim(), cli_path: $("#workiq-cli-path").value.trim() }),
    });
    workiqReport = null;
    renderWorkiqChecks();
    await loadWorkiq().catch((err) => toast(err.message, "error"));
    if (dialog.open) dialog.close();
    toast(`Signed in to Work IQ: ${res.line ?? res.who}`);
  } catch (err) {
    // Closed while it ran: the error is the toast's.
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    button.disabled = false;
    button.textContent = "Sign in";
    if (dialog.open && focusLost()) button.focus();
  }
}

function openWorkiqBudget() {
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
  if (button.disabled) return;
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
  button.disabled = true;
  button.textContent = "Saving…";
  try {
    const res = await api("/api/workiq/budget", { method: "PUT", body: JSON.stringify({ per_day: perDay, per_run: perRun }) });
    if (dialog.open) dialog.close();
    toast(`Work IQ budget saved: ${nOf(res.per_day, "call")} a day, at most ${res.per_run} per run`);
    await loadWorkiq().catch((err) => toast(err.message, "error"));
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    button.disabled = false;
    button.textContent = "Save budget";
    if (dialog.open && focusLost()) button.focus();
  }
}

/** Signs this agent out of Work IQ once confirmed, saying what that stops and what stays. */
async function signOutWorkiq() {
  const ok = await confirmDialog({
    title: "Sign out of Work IQ?",
    body: "Plans on this agent, and digital workers that use its account, can't use Microsoft 365 work context until you sign in again. "
      + (workiq?.connection === "hosted" ? "Its token is removed from this machine." : "The Work IQ CLI itself stays signed in.")
      + " The budgets and the audit file stay.",
    confirm: "Sign out",
    danger: true,
  });
  if (!ok) return;
  try {
    await api("/api/workiq", { method: "DELETE" });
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
async function loadTracker() {
  tracker = await api("/api/tracker");
  // Messages link #N to the tracker's issues.
  redrawChats();
  trackRepoLookups.clear();
  planTrack.sync();
  editorTrack.sync();
  syncPlanKind();
  syncEditorKind();
  const box = $("#tracker");
  box.replaceChildren();
  const btn = $("#tracker-btn");
  // Linking a GitHub repository needs a GitHub sign-in; an Azure DevOps project doesn't (#1891).
  btn.hidden = false;
  // Plan › From an issue… lists the open issues of the tracker's GitHub repository to plan.
  $("#plan-from-issue").hidden = !tracker.linked || trackerInBoards(tracker.tracker);
  const linked = tracker.linked || Boolean(tracker.tasks);
  btn.textContent = linked ? "Change" : "Link";
  btn.setAttribute("aria-label", linked ? "Change the tracker" : "Link a tracker");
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
  // The repositories that fall to the profile's tracker follow its link.
  repoSettingsStale();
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
    !tasks && t.board ? el("button", { "data-icon": "add", type: "button", class: "btn small", onclick: (e) => addAllToBoard(t, e.currentTarget) }, "Add existing issues") : null,
    el("button", { type: "button", class: "btn small danger", onclick: () => unlinkTracker(tasks) }, tasks ? "Stop tracking tasks" : "Stop tracking")));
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

/** Puts every issue and pull request of the tracker's repository on its board. */
async function addAllToBoard(t, button) {
  const ok = await confirmDialog({
    title: `Put ${t.repo}'s issues on the board?`,
    body: "Every issue and pull request goes on it: open issues to do, open pull requests in review, closed and merged ones done. Statuses already set stay.",
    confirm: "Put them on the board",
  });
  if (!ok) return;
  button.disabled = true;
  try {
    const res = await api("/api/tracker/add", { method: "POST", body: JSON.stringify({ open: true, closed: true }) });
    const added = res.added.filter((a) => !a.already).length;
    toast(`Put ${added} on ${t.board.title}; ${res.added.length - added} were on it already${res.problems.length ? ` (${nOf(res.problems.length, "problem")}: see the activity feed)` : ""}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    button.disabled = false;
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
  const label = button.textContent;
  button.disabled = true;
  button.textContent = "Saving…";
  $("#tracker-error").textContent = "";
  try {
    await api("/api/tracker", {
      method: "PUT",
      body: JSON.stringify({
        ...trackerLinkBody("#tracker-repo", "#tracker-project", "#tracker-type"),
        tasks: trackerLinkBody("#tracker-tasks-repo", "#tracker-tasks-project", "#tracker-tasks-type"),
      }),
    });
    $("#tracker-dialog").close();
    toast("Tracker settings saved");
    await loadTracker().catch((err) => toast(err.message, "error"));
  } catch (err) {
    $("#tracker-error").textContent = err.message;
  } finally {
    button.disabled = false;
    button.textContent = label;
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
  const confirm = tasks ? "Stop tracking tasks" : "Stop tracking";
  const ok = await confirmDialog({
    title: tasks ? "Unlink the tasks tracker?" : "Unlink the main tracker?",
    body: `${next} ${made}`,
    confirm,
    danger: true,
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
  button.disabled = true;
  button.textContent = "Checking…";
  try {
    const res = await api("/api/tracker/sync", { method: "POST" });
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
  } finally {
    button.disabled = false;
    button.textContent = "Check now";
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
  $("#tracker-items-status").textContent = "";
  $("#tracker-items-filter").value = "";
  $("#tracker-items-closed").checked = localStorage.getItem(TRACKER_CLOSED_KEY) === "shown";
  trackerBoard = null;
  trackerTreeOpen.clear();
  trackerTrees.clear();
  trackerDoneOpen = false;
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
  $("#tracker-items-dialog").addEventListener("close", () => {
    trackerLoad += 1;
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
 * board), then those with every sub-issue done in a last group, closed at first. An item that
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
    if (i.sub_issues && i.sub_issues[1] > 0 && i.sub_issues[0] >= i.sub_issues[1]) {
      done.push(row);
      continue;
    }
    const key = res.board ? i.status || "No status" : "Open";
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(row);
  }
  const shown = [...groups].map(([status, rows]) => el("li", { class: "tracker-group" },
    el("h3", { text: `${status} (${rows.length})` }),
    el("ul", { class: "list" }, ...rows)));
  if (done.length) {
    const rows = el("ul", { class: "list", id: "tracker-items-done", hidden: !trackerDoneOpen }, ...done);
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
 * requests that close it and its open needs; and Plan it and Draft with a model… for an
 * issue of the tracker's repository that can be planned as one piece of work. Under its
 * title: what plan has it or why it can't be planned, then its tree, as `shows` says (its
 * `closed` switch and filter `query`). A tree read only to its first level reads the rest as
 * it opens (readTrackerTree). Null when the filter keeps neither it nor a sub-issue. */
function trackerItemNode(i, all, repo, shows = {}, claimed = null) {
  const name = `${i.number ? `#${i.number} ` : ""}${i.title}`;
  const tree = i.kind === "issue" && i.number ? planTree.shown(i, all, repo, claimed) : null;
  const seen = tree ? planTree.visible(tree, shows) : null;
  if (!(seen ? seen.matches : planTree.matches(name, shows.query))) return null;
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
  const plannable = i.kind === "issue" && !i.repo && Boolean(tree?.plan?.can);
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
  row.append(
    el("div", { class: "tracker-item-line" },
      toggle,
      el("div", { class: "tracker-item-main" },
        i.url ? externalLink(i.url, wholeWords(name), name, { class: "task-title tracker-item-title", title: name })
          : el("span", { class: "task-title tracker-item-title", title: name }, ...wholeWords(name)),
        facts.length ? el("span", { class: "tracker-item-facts muted small" }, ...facts) : null),
      plannable ? el("span", { class: "tracker-item-actions" },
        el("button", {
          type: "button", class: "btn small", "aria-label": `Plan it: #${i.number}`,
          title: "A plan that works on it: a step per open sub-issue at the bottom of its tree, after the steps for what each needs, for you to check and run",
          onclick: () => trackerWholeTree(ctx, tree.key, i, row,
            (item, every, at) => planFromItem(item, every, repo, at, { claimed })),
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
 * and among those whose needs make a cycle, by number. Where GitHub lists them, such as a
 * sub-issue added before a run's steps, doesn't count. */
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
  const left = [...nodes].sort((a, b) => (a.number ?? 0) - (b.number ?? 0) || a.ref.localeCompare(b.ref));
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
 * what plan has it or why it can't be planned; its Plan… menu when it can be
 * (trackerPlanMenu), then its sub-issues. A cycle in what its issues need is said in it. */
function trackerSubNode(c, ctx) {
  const name = `${c.ref} ${c.title}`;
  const facts = trackerFacts([c.open ? c.status ?? "open" : "closed", planTree.needsWords(c.needs), trackerPlanNote(c)]);
  const li = el("li", { class: c.open ? "tracker-node" : "tracker-node closed" });
  li.append(el("span", { class: "tracker-node-line" },
    c.url ? externalLink(c.url, wholeWords(name), name, { title: name }) : el("span", { title: name }, ...wholeWords(name)),
    el("span", { class: "tracker-node-facts muted small" }, ...facts),
    c.plan?.can ? trackerPlanMenu(c, ctx, li) : null));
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
        onclick: () => trackerWholeTree(ctx, parent.key, parent.plan.item, li,
          (item, every, at) => planFromItem(item, every, ctx.repo, at, { claimed: ctx.claimed, only: members.map((m) => m.key), name: names })),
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
      const card = document.getElementById(`plan-${plan}`);
      if (!card) {
        toast(`Plan ${plan} isn't in Tasks any more`, "error");
        return;
      }
      card.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
      card.focus();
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
 * `name` says which sub-issues the plan is for. A cycle in what its issues need shows in
 * `row`, the item's line, instead. */
function planFromItem(item, all, repo, row, { claimed = null, only = null, name = null } = {}) {
  const workers = state.peers.filter((p) => p.capabilities.length);
  const share = workers.flatMap((p) => p.shares ?? []).find((s) => s.name !== "data");
  const kind = kindOfLabels(item.labels);
  const made = planTree.plan(item, all, { repo, target: share ? `#any:${share.name}` : "#any", kind, claimed, only });
  row?.querySelector(".form-error")?.remove();
  if (made.error) {
    row?.append(el("p", { class: "form-error", role: "alert", text: made.error }));
    return;
  }
  $("#tracker-items-dialog").close();
  document.querySelector('[data-mode="plan"]')?.click();
  state.playbook = null;
  const composer = $("#composer-input");
  composer.value = made.text;
  // Checks the plan and brings Track on GitHub and Kind up to date with it.
  composer.dispatchEvent(new Event("input", { bubbles: true }));
  composer.focus();
  toast(`A plan for ${name ?? `#${item.number}`}: check who does each step and how it is checked, then run it`);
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
}

/** The tree and needs Draft with a model… sends for issue `issue` (as typed), if any. */
function draftTreeFor(issue) {
  const reference = planText.namedIssue(issue);
  return draftTree && reference && planText.issueRef(reference) === draftTree.issue ? draftTree.text : null;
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
  for (const e of res.entries) {
    // The stand-in decided a question: the audit log notes only the kind of decision.
    if (e.standin) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: `Stand-in decision: ${e.standin}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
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
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: `${text}${carried}` }),
        el("div", { class: "task-meta" }, `${stamp(e.ts_ms)}${where}`,
          e.pull ? " · " : null, e.pull ? externalLink(e.pull, "pull request", "Its pull request on GitHub") : null)));
      continue;
    }
    if (e.limits_by) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.limits_text ?? `${e.limits_by} set this agent's limits` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: this agent reviewed a peer's pull request with its GitHub account (#1127).
    if (e.peer_review) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.peer_review_text ?? `Reviewed a pull request for ${e.requester}` }),
        el("div", { class: "task-meta" }, stamp(e.ts_ms),
          e.review_url ? " · " : null,
          e.review_url ? externalLink(e.review_url, "review", "The review on GitHub") : null)));
      continue;
    }
    // Not a task: this agent approved, or declined approving, a peer's pull request (#1128),
    // or commented, its owner having it post automatic decisions as comments (#1209).
    if (e.peer_approval) {
      const problem = e.peer_approval !== "approved" && !e.commented;
      const posted = e.commented ? "comment" : "approval";
      list.append(el("li", { class: `audit-item peer-approval-entry${problem ? " declined" : ""}` },
        el("span", { class: "task-title", text: e.peer_approval_text ?? `${problem ? "Didn't approve" : e.commented ? "Commented on" : "Approved"} a pull request for ${e.requester}` }),
        el("div", { class: "task-meta" }, stamp(e.ts_ms),
          e.url ? " · " : null,
          e.url ? externalLink(e.url, posted, e.commented ? "The comment on GitHub" : "The approval on GitHub, an approving review") : null)));
      continue;
    }
    // Not a task: a peer proved its GitHub account, or was paused until it proves it again (#1204).
    if (e.peer_account) {
      const paused = e.peer_account === "paused";
      list.append(el("li", { class: `audit-item${paused ? " peer-account-paused" : ""}` },
        el("span", { class: "task-title", text: e.peer_account_text ?? `${e.peer}: GitHub account ${e.peer_account}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: a plan step took a topic or skill of yours to a peer (#1551), named by its
    // name, size and hash, never its text, with who approved it beyond its scope.
    if (e.knowledge_share) {
      list.append(el("li", { class: "audit-item knowledge-share-entry" },
        el("span", { class: "task-title", text: e.knowledge_share_text ?? `Shared ${e.knowledge_share} ${e.name} with ${e.peer}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: a change the owner made from an answer's card in Chat (#1745), by its kind,
    // tool and path and how it ended, never its words. Its conversation's id is no conversation
    // record's: it comes first.
    if (e.chat_action) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.chat_action_text ?? `Chat action ${e.action} (${e.kind}): ${e.tool} ${e.path}, ${e.chat_action}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: one of the owner's chat conversations was archived, deleted or removed for
    // good (#1744), named by its id only.
    if (e.conversation) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.conversation_text ?? `Chat conversation ${e.id} ${e.conversation}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: its owner changed a plan's priority (#1839).
    if (e.plan_priority) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.plan_priority_text ?? `Plan ${e.plan}'s priority set to ${e.plan_priority}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: the boss took a P0 issue, triaged it or started its plan (#1879).
    if (e.fix_main) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.fix_main_text ?? `Fix main first: ${e.repo}#${e.issue} ${e.fix_main}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: the Inbox looked at GitHub or Azure DevOps with the owner's account (#2192),
    // never saying what it read.
    if (e.inbox_call) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.inbox_call_text ?? `Inbox: ${e.call} on ${e.target}: ${e.outcome}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: one of the owner's Inbox handlers ran on a request (#2188), never saying what
    // the request or its proposals say.
    if (e.inbox_run) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.inbox_run_text ?? `Inbox: the handler ${e.inbox_run} ran on request ${e.request}: ${e.outcome}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: one of the owner's Inbox handlers made a change, signed off or on its own
    // (#2188), never saying what it says.
    if (e.inbox_act) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: e.inbox_act_text ?? `Inbox: the handler ${e.inbox_act}'s ${e.action} on ${e.target}: ${e.status}` }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    if (e.requested_by || e.event) {
      const status = e.status;
      const text = e.event ? (e.event === "pause" ? "Paused by its owner" : "Resumed by its owner")
        : status.state === "applied" ? `${e.requested_by} set this agent to ${e.state}`
        : status.state === "waiting" ? `${e.requested_by} asked to go offline when idle`
        : status.state === "timed_out" ? `${e.requested_by} asked to go offline: not idle within 6 hours`
        : `${e.requested_by} asked to go ${e.state}: ${status.reason}`;
      const why = e.origin ? ` (asked by plan run ${e.origin.run} step ${e.origin.step})` : "";
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: text + why }),
        el("div", { class: "task-meta", text: stamp(e.ts_ms) })));
      continue;
    }
    // Not a task: the boss merged a plan's pull request (older entries say so only in words).
    // The words are the boss's: its pull request, run and head link or shorten as in the feed.
    if (e.automatic_merge || e.origin?.startsWith("The boss automatically merged ")) {
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text: "Automatic merge" }),
        el("div", { class: "task-meta" }, `${stamp(e.ts_ms)} · `, ...feedParts(e.origin))));
      continue;
    }
    const access = e.access ? ACCESS_SHORT[e.access] ?? e.access : "no access";
    // A plan the profile's model drafted (Plan › Draft with a model…) is no peer's task.
    const draft = e.origin === "a plan draft";
    const origin = e.approval_note ? e.origin : draft
      ? `A plan draft ${e.peer} asked for, in ${e.attempts ?? 1} ${e.attempts === 1 ? "try" : "tries"}`
      : `Part of ${e.origin} on ${e.peer}`;
    list.append(el("li", { class: "audit-item" },
      el("div", { class: "task-top" },
        el("span", { class: "task-title", text: `${e.peer} · ${draft ? "Plan draft" : `#${e.task_id}`} · ${e.team ? "Team step" : providerLabel(e.provider)}${e.model ? ` · ${e.model}` : ""}` }),
        el("span", { class: `status ${OUTCOME_CLASS[e.outcome] ?? ""}`, text: OUTCOME_TEXT[e.outcome] ?? e.outcome })),
      el("div", { class: "task-meta", text: `${stamp(e.ts_ms)} · ${access} · ${duration(e.duration_ms)} · ${e.prompt_chars} chars, sha256 ${e.prompt_sha256.slice(0, 10)}` }),
      e.usage ? el("div", { class: "task-meta", title: "As its provider reported it", text: `Used ${usageText(e.usage)}` }) : null,
      e.origin ? el("div", { class: "task-meta", text: origin }) : null,
      e.approval_note ? auditNote(e) : null,
      e.error ? el("div", { class: e.outcome === "cancelled" ? "audit-note" : "audit-error", text: e.error }) : null));
  }
}

