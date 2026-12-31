// ---------- GitHub ----------
let github = null;
/// A `github` event: what the agent found of the GitHub CLI's accounts or the task branches
/// changed (#3180), so the card loads again once it was ever asked for, even while that first
/// answer is on its way. With `fresh` (the slow refresh, a reconnect), the task branches' status
/// is read again too: no event says a pull request opened, closed or merged.
function onGithubEvent(fresh = false) {
  if (fresh) loadGithub.fresh = true;
  if (loadGithub.asks) loadGithub().catch(() => {});
}

/// Loads the GitHub card: `loadGithub.asks` counts its asks, and an answer older than the one
/// it shows (`loadGithub.shown`) is dropped.
async function loadGithub() {
  const ask = loadGithub.asks = (loadGithub.asks || 0) + 1;
  const answer = await api("/api/github");
  if (ask < (loadGithub.shown || 0)) return;
  loadGithub.shown = ask;
  github = answer;
  // A pending sign-in belongs to the whole page, even before Settings opens.
  if ((github.account?.user || github.account?.owner) && github.flow?.state === "waiting"
      && !$("#gh-flow-dialog").open && github.flow.code !== ghFlow?.code) {
    showGhFlow(github.flow);
  }
  whenSettingsReady(renderGithubCard);
  if (typeof developFoldersLoaded === "function") developFoldersLoaded();
}

function renderGithubCard() {
  // The Merging card lists each linked GitHub repository for its dependency bots (#2529).
  renderDepsRepos();
  renderReleaseRepos();
  if (typeof peerReviews !== "undefined" && peerReviews) renderPeerReviewFolders();
  const fresh = loadGithub.fresh;
  loadGithub.fresh = false;
  const previous = loadGithub.branches;
  loadGithub.branches = [];
  // A repository linked or unlinked changes which ones have Inbox settings (#2192). With no
  // Settings page to share its visit's read, each draw reads them.
  const linked = JSON.stringify((github.repos ?? []).map((r) => `${r.host}/${r.slug}`));
  if (linked !== loadGithub.linked || typeof settingsPage === "undefined") inboxReposStale(true);
  loadGithub.linked = linked;
  const box = $("#github");
  box.replaceChildren();
  const signedIn = github.account && (github.account.user || github.account.owner);
  $("#link-repo-btn").hidden = !signedIn;
  $("#new-repo-btn").hidden = !signedIn;
  if (!signedIn) {
    box.append(el("p", { class: "muted small", text: "Sign in to clone your repositories, let agents work on them on their own branches, and open pull requests." }),
      el("button", { "data-icon": "sign-in", type: "button", class: "btn small primary", onclick: openGithubLogin }, "Sign in to GitHub"),
      githubCopilotReview());
    // Repositories connected to another account still have their Inbox settings (#2192).
    if (typeof renderInboxRepos === "function") renderInboxRepos();
    return;
  }
  box.append(el("p", { class: "small" }, github.account.user
    ? ["Default account for new repositories on ", el("strong", { text: github.account.host }), ": ",
      el("strong", { text: github.account.user }), " ",
      el("button", { type: "button", class: "btn small", onclick: openGithubLogin }, "Change account")]
    : `Uses ${github.account.owner}'s GitHub account (digital worker)`));
  if (github.account.user) {
    box.append(el("p", { class: "muted small", text: "The profile's GitHub account. New repositories on its host are linked with it, and a repository connected to no account is reached with it. Each repository's own account is under Repository accounts, below." }));
  }
  if (github.account.user) box.append(el("div", { id: "github-scopes" }));
  renderGithubScopes();
  box.append(githubCopilotReview());
  if (!github.serving) box.append(el("p", { class: "muted small", text: "This agent doesn't run peers' tasks (start it with --serve) so linked repositories are for your own use." }));
  // The agent hasn't read the task branches yet: a github event loads the card once it has.
  if (github.state_at_ms === null && github.repos.length) {
    box.append(el("p", { class: "muted small", role: "status", text: "Reading the task branches…" }));
  }
  if (!github.repos.length) box.append(el("p", { class: "muted small", text: "No linked repositories yet." }));
  for (const r of github.repos) {
    const branches = r.branches.slice(0, 5).map((b) => el("li", { class: "branch", "data-branch": b.name },
      el("span", { class: "mono small", text: b.name }),
      el("span", { class: "muted small", text: ` ${stamp(b.unix * 1000)} · ${b.subject}` }),
      b.issues?.length ? el("span", { class: "muted small", text: ` · closes ${shortRefs(b.issues, r.slug).join(", ")}` }) : null,
      el("span", { class: "small branch-state" }),
      el("span", { class: "branch-actions" }, ...branchActions(r, b, null))));
    const more = r.branches.length - branches.length;
    if (more > 0) branches.push(el("li", { class: "muted small", text: `${more} older task branch${more === 1 ? "" : "es"} not shown` }));
    const list = branches.length ? el("ul", { class: "branch-list" }, ...branches) : null;
    box.append(el("div", { class: "repo" },
      el("div", { class: "task-top" },
        el("span", { class: "task-title", text: `${r.name} · ${r.slug}` }),
        el("span", { class: "badge neutral", text: r.branch }),
        r.no_ci ? el("span", {
          class: "badge neutral",
          title: "Its default branch has no GitHub Actions workflow, so the boss doesn't merge plans' pull requests here by itself: add CI, or let it merge on the checks of the agent that opened them",
          text: "No CI",
        }) : null),
      // Its Inbox settings (#2192), once it is connected to an account: ui/inbox.js fills it.
      el("div", { class: "repo-inbox", "data-inbox-repo": `${r.host}/${r.slug}`, hidden: true }),
      el("div", { class: "repo-actions" },
        el("button", { "data-icon": "refresh", type: "button", class: "btn small", onclick: (e) => syncRepo(r, e.currentTarget) }, "Sync"),
        r.no_ci ? addCiButton(r.name) : null,
        el("button", {
          "data-icon": "documents",
          type: "button", class: "btn small", "aria-label": `Documents of ${r.slug}`,
          title: "Read its Markdown documents and diagrams at a branch or a pull request, through GitHub",
          onclick: (e) => docsView.open({ repo: r.name }, e.currentTarget),
        }, "Documents"),
        el("button", {
          type: "button", class: "btn small", "data-repo-skill": r.name,
          title: "Your model drafts a skill for this folder's tasks from the repository's docs and build files; nothing uses it until you save it",
          onclick: (e) => openRepoSkill(r, e.currentTarget),
        }, repoSkillLabel(r)),
        el("button", {
          type: "button", class: "btn small", "data-repo-lessons": r.name, "aria-label": `Lessons of ${r.slug}`,
          title: "The lessons your model drew from this repository's merged pull requests, which the boss proposes to its development skill by pull request, and the switch that turns them on or off",
          onclick: (e) => openRepoLessons(r, e.currentTarget),
        }, "Lessons"),
        el("button", { type: "button", class: "btn small danger", onclick: () => unlinkRepo(r) }, "Unlink")),
      list ?? el("p", { class: "muted small", text: "No task branches yet: agents' editing tasks in this folder commit to p2p/… branches." })));
    if (list) loadGithub.branches.push({ repo: r, list });
  }
  if (typeof renderInboxRepos === "function") renderInboxRepos();
  // The rows may arrive after the section opened, or replace rows already drawn.
  if (typeof settingsPage !== "undefined" && settingsPage.route.open) {
    const prior = new Map(previous?.map(({ repo }) => [repo.name, repo]));
    for (const { repo } of loadGithub.branches) {
      const path = branchPath(repo);
      if (settingsPage.reads.has(path) && (fresh || JSON.stringify(prior.get(repo.name)) !== JSON.stringify(repo))) {
        settingsPage.reads.delete(path);
      }
    }
    settingRead("branches", loadGithubBranches);
  }
}

/** The repositories' Inbox settings (ui/inbox.js) are stale: their connections changed. Settings
 * reads them again if its visit read them, now if they show, else once they do. With no Settings
 * page, `now` reads them at once. */
function inboxReposStale(now = false) {
  if (typeof loadInboxRepos !== "function") return;
  if (typeof settingsPage === "undefined") {
    if (now) loadInboxRepos().catch(() => {});
    return;
  }
  if (settingsPage.reads.has("inbox-repos")) settingRead("inbox-repos", loadInboxRepos);
}

function branchPath(repo) {
  return `/api/repos/${encodeURIComponent(repo.name)}/branches`;
}

/** Branch status belongs only to the GitHub card, not to the main page's GitHub read. */
async function loadGithubBranches() {
  await Promise.all((loadGithub.branches ?? []).map(({ repo, list }) => loadBranchStates(repo, list)));
}

function githubCopilotReview() {
  const error = el("p", { class: "form-error", role: "alert" });
  const saving = el("span", { class: "muted small", role: "status" });
  const toggle = el("input", { type: "checkbox", role: "switch", "aria-describedby": "github-copilot-review-hint" });
  toggle.checked = github.copilot_review;
  toggle.addEventListener("change", async () => {
    const enabled = toggle.checked;
    error.textContent = "";
    toggle.disabled = true;
    saving.textContent = "Saving…";
    try {
      const saved = await api("/api/github/copilot-review", { method: "PUT", body: JSON.stringify({ enabled }) });
      github.copilot_review = toggle.checked = saved.copilot_review;
    } catch (err) {
      toggle.checked = github.copilot_review;
      error.textContent = err.message;
    } finally {
      toggle.disabled = false;
      saving.textContent = "";
    }
  });
  return el("div", { class: "github-review" },
    el("label", { class: "check" }, toggle, "Ask Copilot to review each pull request your plans open, on any of your peers"),
    el("p", { class: "muted small", id: "github-copilot-review-hint", text: "Each of your peers asks with its own GitHub account, and waits for the review. Another person's peers follow their own setting. Your repository must support Copilot code review." }),
    saving, error);
}

/** The Add CI button of linked repository `name`, which has no CI workflow (#1153). */
function addCiButton(name) {
  return el("button", {
    type: "button", class: "btn small", "aria-label": `Add CI to ${name}`,
    title: "Open a pull request that adds a GitHub Actions workflow running this folder's checks on pull requests and on its default branch",
    onclick: (e) => openAddCi(name, e.currentTarget),
  }, "Add CI…");
}

/** Add CI (#1153): says what the workflow for linked repository `name` runs, and opens the
 * pull request that adds it once confirmed. `button` says what it is doing meanwhile. */
async function openAddCi(name, button) {
  const label = button.textContent;
  const busy = (text) => {
    button.disabled = Boolean(text);
    button.textContent = text || label;
  };
  const path = `/api/repos/${encodeURIComponent(name)}/add-ci`;
  let res;
  busy("Checking…");
  try {
    res = await api(path);
  } catch (err) {
    toast(err.message, "error");
    return;
  } finally {
    busy(null);
  }
  if (!res.offer) {
    toast(`${name} has a CI workflow already`);
    loadState().catch(() => {});
    if (github) loadGithub().catch(() => {});
    return;
  }
  const ok = await confirmDialog({
    title: `Add CI to ${name}?`, body: res.summary, confirm: "Open pull request", irreversible: true, focusFallback: () => button,
  });
  if (!ok) return;
  busy("Opening…");
  try {
    const opened = await api(path, { method: "POST" });
    toast(`Opened ${opened.url}: it adds CI to ${name}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    busy(null);
  }
}

/// Says where each listed task branch's work is (a pull request open or merged, its
/// commit or its changes on the repository's branch already, or what isn't there yet),
/// and offers what fits it (see branchButtons): only Delete branch once its work is
/// there, Review changes and Delete branch once its pull request or its issues are
/// closed, and Open PR while there is work to merge and no pull request is open.
async function loadBranchStates(r, list) {
  let res;
  try {
    const path = branchPath(r);
    res = await loadRead(settingsPage, path, () => api(path));
  } catch {
    return;
  }
  for (const li of list.querySelectorAll("li[data-branch]")) {
    const b = r.branches.find((x) => x.name === li.dataset.branch);
    const st = res.states?.[b?.name];
    if (!st) continue;
    taskBranchStates.set(branchKey(r, b.name), st);
    const shown = branchStatusNodes(r, b);
    li.querySelector(".branch-state").replaceChildren(" · ", ...shown.nodes);
    li.querySelector(".branch-actions").replaceChildren(...branchActions(r, b, shown.status));
  }
  if (res.error) list.append(el("li", { class: "muted small", text: `GitHub can't say where their work is now: ${res.error}` }));
  if (res.fetch_error) {
    list.append(el("li", { class: "muted small", text: `As of this clone's last fetch: ${r.branch} couldn't be fetched (${res.fetch_error}).` }));
  }
}

/** A task branch's buttons for `status` (null: not known yet), as branchButtons says:
 * Review changes while there is something to review, Open PR while there is work to merge
 * and no pull request is open, Delete branch once it is done with (its confirmation says
 * what that loses). */
function branchActions(r, b, status) {
  const make = {
    review: () => el("button", {
      type: "button", class: "btn small", "aria-label": `Review changes on ${b.name}`,
      onclick: (e) => openBranchReview(r, b, e.currentTarget),
    }, "Review changes"),
    pr: () => el("button", { type: "button", class: "btn small", "aria-label": `Open a pull request from ${b.name}`, onclick: () => openPr(r, b) }, "Open PR"),
    delete: () => el("button", {
      type: "button", class: "btn small danger", "aria-label": `Delete branch ${b.name}`,
      onclick: () => deleteBranch(r, b),
    }, "Delete branch"),
  };
  return branchButtons(status).map((name) => make[name]());
}

/** Deletes task branch `b` of `r` once confirmed, saying what that loses; whether it did. */
async function deleteBranch(r, b) {
  const ok = await confirmDialog({
    title: `Delete ${b.name}?`,
    body: branchDeleteNote(taskBranchStates.get(branchKey(r, b.name)) ?? null, r.branch, r.slug),
    confirm: "Delete branch",
    danger: true,
    irreversible: true,
  });
  if (!ok) return false;
  try {
    await api(`/api/repos/${encodeURIComponent(r.name)}/branches?branch=${encodeURIComponent(b.name)}`, { method: "DELETE" });
    taskBranchStates.delete(branchKey(r, b.name));
    toast(`Deleted ${b.name}`);
    await loadGithub();
    return true;
  } catch (err) {
    toast(err.message, "error");
    return false;
  }
}

function openGithubLogin() {
  prepareDialog("#github-dialog");
  $("#github-error").textContent = "";
  const accounts = github?.accounts ?? [];
  // Preselect one: the profile's account, else gh's active one on github.com, else the first.
  const current = github?.account?.user
    ? accounts.findIndex((a) => a.login === github.account.user && a.host === github.account.host) : -1;
  const active = accounts.findIndex((a) => a.active && a.host === "github.com");
  const picked = current >= 0 ? current : active >= 0 ? active : 0;
  $("#github-accounts").replaceChildren(...(accounts.length
    ? accounts.map((a, i) => el("label", { class: "check" },
      el("input", { type: "radio", name: "gh-account", value: `${a.login}@${a.host}`, checked: i === picked || undefined }),
      el("span", { text: `${a.login} on ${a.host}${a.active ? " (active)" : ""}` })))
    : [el("span", { class: "muted small", text: "No GitHub CLI account on this machine yet: sign one in below." })]));
  $("#github-new-host").value = github?.account?.host || "github.com";
  $("#github-dialog").showModal();
}

// ---------- GitHub token scopes and sign-ins without a terminal ----------
/** What each scope of the GitHub account's token is for, in Proofkin. */
const SCOPE_USES = {
  repo: "clone, push branches and open pull requests",
  workflow: "push changes to GitHub Actions workflows",
  project: "the tracker's board",
};

/** The GitHub card's account details: its token's scopes, a Grant access button when
 * the linked tracker's board needs one it lacks, and gh's active account if another. */
function renderGithubScopes() {
  const box = $("#github-scopes");
  if (!box || !github?.account?.user) return;
  const same = (a, b) => a?.toLowerCase() === b?.toLowerCase();
  const mine = github.accounts.find((a) => same(a.login, github.account.user) && a.host === github.account.host);
  const active = github.accounts.find((a) => a.active && a.host === github.account.host);
  const parts = [];
  if (mine) {
    const known = Object.keys(SCOPE_USES).filter((s) => mine.scopes.includes(s));
    parts.push(el("p", { class: "muted small" }, known.length ? "Its token may: " : "Its token has none of the scopes Proofkin uses.",
      ...known.flatMap((s, i) => [i ? "; " : "", el("span", { class: "mono", text: s }), ` (${SCOPE_USES[s]})`]),
      known.length ? "." : ""));
    // The Tracker card says so too; here it's next to the account it is about.
    const need = tracker?.tracker?.board_scope ?? tracker?.tasks?.board_scope;
    if (need && !mine.scopes.includes(need)) {
      parts.push(el("p", { class: "small" }, "It lacks ", el("span", { class: "mono", text: need }),
        ", which the tracker's board needs."),
      el("p", {}, el("button", { type: "button", class: "btn small", onclick: () => grantScope(need) }, "Grant access")));
    }
  }
  if (active && !same(active.login, github.account.user)) {
    parts.push(el("p", { class: "muted small", text: `The GitHub CLI's active account here is ${active.login}; Proofkin uses ${github.account.user}'s token without switching to it.` }));
  }
  box.replaceChildren(...parts);
}

let ghFlow = null;
let ghFlowTimer = null;

/** Gives the profile's GitHub account `scope` (gh's device flow, shown in a dialog). */
async function grantScope(scope) {
  try {
    const res = await api("/api/github/grant", { method: "POST", body: JSON.stringify({ scopes: [scope] }) });
    showGhFlow(res.flow);
  } catch (err) {
    toast(err.message, "error");
  }
}

/** Signs another account in to the GitHub CLI for this agent (from the Change account dialog). */
async function signInAnother() {
  const scopes = [["#github-new-project", "project"], ["#github-new-workflow", "workflow"]]
    .filter(([id]) => $(id).checked).map(([, scope]) => scope);
  const button = $("#github-new-btn");
  if (buttonBusy(button)) return;
  $("#github-error").textContent = "";
  try {
    const res = await busyButton(button, "Signing in…", () => api("/api/github/login/new", {
      method: "POST", body: JSON.stringify({ host: $("#github-new-host").value.trim() || "github.com", scopes }),
    }));
    $("#github-dialog").close();
    showGhFlow(res.flow);
  } catch (err) {
    $("#github-error").textContent = err.message;
  }
}

function showGhFlow(flow) {
  prepareDialog("#gh-flow-dialog");
  ghFlow = flow;
  const grant = flow.kind === "grant";
  $("#gh-flow-h").textContent = grant ? "Grant access on GitHub" : "Sign in to GitHub";
  $("#gh-flow-what").textContent = grant
    ? `Enter this code on GitHub to give ${flow.login}'s token the ${flow.scopes.join(", ")} scope.`
    : "Enter this code on GitHub while signed in there as the account to add.";
  $("#gh-flow-code").textContent = flow.code;
  const open = $("#gh-flow-open");
  open.href = flow.url;
  open.setAttribute("aria-label", `Open ${flow.url} (opens a new tab)`);
  const back = flow.active_before;
  $("#gh-flow-note").textContent = grant
    ? (back && back.toLowerCase() !== flow.login.toLowerCase()
      ? `Until you finish, the GitHub CLI's active account here is ${flow.login}; then it is ${back} again.` : "")
    : `When you finish, this agent uses the new account${back ? `, and the GitHub CLI's active account here is ${back} again` : ""}.`;
  setGhFlowStatus(flow);
  const dialog = $("#gh-flow-dialog");
  if (!dialog.open) dialog.showModal();
  if (flow.state === "waiting") pollGhFlow();
}

function setGhFlowStatus(flow) {
  const waiting = flow.state === "waiting";
  const status = $("#gh-flow-status");
  status.replaceChildren(...(waiting
    ? [el("span", { class: "spinner", "aria-hidden": "true" }), "Waiting for you to approve on GitHub…"]
    : flow.state === "failed" ? [`It didn't work: ${flow.reason}`] : []));
  status.classList.toggle("warn-text", flow.state === "failed");
  $("#gh-flow-cancel").textContent = waiting ? "Cancel" : "Close";
}

function pollGhFlow() {
  clearTimeout(ghFlowTimer);
  if (authLost) return;
  ghFlowTimer = setTimeout(async () => {
    let flow;
    try {
      flow = (await api("/api/github/flow")).flow;
    } catch {
      pollGhFlow();
      return;
    }
    if (!flow || flow.code !== ghFlow?.code) return;
    ghFlow = flow;
    if (flow.state === "waiting") pollGhFlow();
    else ghFlowEnded(flow);
  }, 2000);
}

async function ghFlowEnded(flow) {
  clearTimeout(ghFlowTimer);
  const dialog = $("#gh-flow-dialog");
  if (flow.state === "done") {
    if (dialog.open) dialog.close();
    toast(flow.kind === "grant"
      ? `${flow.login}'s token now has the ${flow.scopes.join(", ")} scope`
      : `Signed in to GitHub as ${flow.login}`);
  } else if (flow.state === "cancelled") {
    if (dialog.open) dialog.close();
  } else {
    setGhFlowStatus(flow);
  }
  // A new account is the profile's once GitHub accepts its token: look until it is.
  for (let i = 0; i < 5; i++) {
    await loadGithub().catch(() => {});
    if (flow.kind === "grant" || flow.state !== "done" || github?.account?.user?.toLowerCase() === flow.login?.toLowerCase()) break;
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  loadTracker().catch(() => {});
}

/** Closing the dialog while the sign-in waits cancels it, so gh is switched back now. */
async function ghFlowClosed() {
  clearTimeout(ghFlowTimer);
  if (ghFlow?.state !== "waiting") return;
  ghFlow = { ...ghFlow, state: "cancelled" };
  try {
    await api("/api/github/flow", { method: "DELETE" });
  } catch {
    // It ended meanwhile.
  }
  loadGithub().catch(() => {});
}

async function submitGithubLogin(e) {
  e.preventDefault();
  const picked = document.querySelector("input[name=gh-account]:checked")?.value;
  if (!picked) return;
  const at = picked.lastIndexOf("@");
  try {
    await api("/api/github/login", { method: "POST", body: JSON.stringify({ user: picked.slice(0, at), host: picked.slice(at + 1) }) });
    $("#github-dialog").close();
    toast("Signed in to GitHub");
    await loadGithub();
    loadTracker().catch(() => {});
  } catch (err) {
    $("#github-error").textContent = err.message;
  }
}

function openRepoDialog() {
  prepareDialog("#repo-dialog");
  $("#repo-form").reset();
  clearRepoLinkError($("#repo-error"));
  const peers = state.trusted.filter((t) => t.can_delegate);
  $("#repo-grant").replaceChildren(...(peers.length
    ? peers.map((t) => el("label", { class: "check" }, el("input", { type: "checkbox", value: t.name }),
      el("span", { ...peerRealName(t.name), text: `${peerShown(t.name)} (${ACCESS_SHORT[t.access] ?? t.access})` })))
    : [el("span", { class: "muted small", text: "No peer may delegate tasks to this agent yet; grant the folder later." })]));
  $("#repo-dialog").showModal();
  $("#repo-slug").focus();
}

function clearRepoLinkError(error) {
  error.textContent = "";
  error.parentNode.querySelector(".repo-connect-instead")?.remove();
}

/** Link repo and Get started get the same offer for another GitHub host. */
function showRepoLinkError(error, err, submit) {
  const connect = err.body?.connect;
  if (!connect) {
    showRequestError(error, err);
    return;
  }
  const { reason, account, host, login_command, work, work_note, url } = connect;
  error.replaceChildren(reason, el("br"), account
    ? `Connect a repository offers the GitHub CLI account ${account} on ${host}.`
    : el("span", {}, "To sign in, run: ", el("code", {}, ...wholeWords(login_command))));
  if (work && work_note) error.append(el("br"), work_note);
  const button = el("button", {
    type: "button", class: "btn small repo-connect-instead", "aria-describedby": error.id,
    onclick: (e) => openRepoConnect(e, url, account),
  }, "Connect a repository…");
  error.after(button);
  if (document.activeElement === submit) button.focus();
}

async function submitRepo(e) {
  e.preventDefault();
  const button = $("#repo-submit");
  if (buttonBusy(button)) return;
  const error = $("#repo-error");
  const repo = $("#repo-slug").value.trim();
  clearRepoLinkError(error);
  error.textContent = "Cloning…";
  try {
    const res = await busyButton(button, "Cloning…", () => api("/api/repos", {
      method: "POST",
      body: JSON.stringify({
        repo,
        name: $("#repo-name").value.trim() || null,
        access: $("#repo-access").value,
        checks: $("#repo-checks").value.split("\n"),
        grant: [...document.querySelectorAll("#repo-grant input:checked")].map((i) => i.value),
      }),
    }));
    $("#repo-dialog").close();
    toast(`Linked as folder ${res.name} (${res.branch})`);
    await loadGithub();
    // The checks its files propose, for its owner to keep, edit or drop; then, as nothing tells
    // its tasks yet how it is laid out, built and checked, an offer to learn it.
    const linked = res.name;
    openChecksDetect(linked, $("#link-repo-btn"), true).then((shown) => {
      if (!shown) offerRepoSkill(linked);
      else $("#checks-detect-dialog").addEventListener("close", () => offerRepoSkill(linked), { once: true });
    });
  } catch (err) {
    if ($("#repo-dialog").open && $("#repo-slug").value.trim() === repo) showRepoLinkError(error, err, button);
  }
}

async function syncRepo(r, button) {
  try {
    const res = await busyButton(button, "Syncing…", () =>
      api(`/api/repos/${encodeURIComponent(r.name)}/sync`, { method: "POST" }));
    if (res) toast(`${r.name}: ${res.branch} at ${res.head}`);
  } catch (err) {
    toast(err.message, "error");
  }
}

async function unlinkRepo(r) {
  const ok = await confirmDialog({
    title: `Stop sharing ${r.slug}?`,
    body: `Peers can no longer use the folder ${r.name}. The clone and its branches stay on this machine.`,
    confirm: "Stop sharing repository",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  try {
    await api(`/api/repos/${encodeURIComponent(r.name)}`, { method: "DELETE" });
    await loadGithub();
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- New repository (#1155) ----------
const REPO_NEW_STARTERS = {
  empty: "No checks and no CI yet: add them once you pick a stack.",
  node: "Checks test (npm test) and lint (tsc), which its CI workflow runs on every push to main and every pull request.",
  python: "Checks test (unittest) and lint (compileall), with nothing to install, run by its CI workflow on every push and pull request.",
  go: "Checks test (go test) and lint (go vet), which its CI workflow runs on every push to main and every pull request.",
  dotnet: "Checks test (dotnet test) and lint (a build with warnings as errors), run by its CI workflow on every push and pull request.",
  static: "Checks test (node --test) and lint (node --check), which its CI workflow runs on every push to main and every pull request.",
};
const repoNew = { opener: null, busy: false, made: null };

function repoNewStarterHint() {
  $("#repo-new-starter-hint").textContent = REPO_NEW_STARTERS[$("#repo-new-starter").value] ?? "";
}

function repoNewPeerChanged() {
  $("#repo-new-access-field").hidden = Boolean($("#repo-new-peer").value);
}

/** Opens New repository, the form first. `opener` gets focus back once it closes. */
function openRepoNewDialog(e) {
  prepareDialog("#repo-new-dialog");
  repoNew.opener = e?.currentTarget ?? null;
  repoNew.made = null;
  $("#repo-new-form").reset();
  $("#repo-new-form").hidden = false;
  $("#repo-new-done").hidden = true;
  $("#repo-new-error").textContent = github && !(github.account?.user || github.account?.owner)
    ? "Sign in to GitHub first (Settings › GitHub): the repository is made with your account."
    : "";
  const workers = typeof workerState === "undefined" ? [] : workerState.list ?? [];
  $("#repo-new-peer").replaceChildren(el("option", { value: "" }, "This agent"),
    ...workers.map((w) => el("option", { value: w.name }, `${w.name} (your digital worker)`)));
  repoNewStarterHint();
  repoNewPeerChanged();
  $("#repo-new-dialog").showModal();
  $("#repo-new-name").focus();
}

function repoNewBody() {
  const visibility = document.querySelector('input[name="repo-new-visibility"]:checked')?.value ?? "private";
  return {
    name: $("#repo-new-name").value.trim(),
    owner: $("#repo-new-owner").value.trim() || null,
    private: visibility !== "public",
    starter: $("#repo-new-starter").value,
    license: $("#repo-new-license").value || null,
    spec: $("#repo-new-spec").checked,
    folder: $("#repo-new-folder").value.trim() || null,
    peer: $("#repo-new-peer").value || null,
    access: $("#repo-new-access").value,
  };
}

/** Says what would be made and asks; only then makes it. Nothing is made before. */
async function submitRepoNew(e) {
  e.preventDefault();
  if (repoNew.busy) return;
  const error = $("#repo-new-error");
  error.textContent = "";
  const body = repoNewBody();
  if (!body.name) {
    error.textContent = "Name the repository.";
    $("#repo-new-name").focus();
    return;
  }
  const button = $("#repo-new-submit");
  repoNew.busy = true;
  try {
    await busyButton(button, "Checking…", async () => {
      const { plan } = await api("/api/new-repo", { method: "POST", body: JSON.stringify({ ...body, confirm: false }) });
      const ok = await confirmDialog({
        title: `Create ${plan.visibility} ${plan.slug}?`,
        body: `${plan.summary} Its first commit: ${plan.files.join(", ")}.`,
        confirm: "Create repository",
        irreversible: true,
        focusFallback: () => $("#repo-new-submit"),
      });
      if (!ok) {
        error.textContent = "Nothing was created.";
        return;
      }
      button.textContent = "Creating…";
      const answer = await api("/api/new-repo", { method: "POST", body: JSON.stringify({ ...body, confirm: true }) });
      repoNewDone(answer);
      loadGithub().catch(() => {});
    });
  } catch (err) {
    // What was typed stays; the server says what is wrong.
    error.textContent = err.message;
  } finally {
    repoNew.busy = false;
    button.textContent = "Review and create…";
  }
}

/** The dialog's second view: what was made, a link to it, and what to do next. */
function repoNewDone(answer) {
  repoNew.made = { ...answer.made, peer: answer.peer ?? null };
  $("#repo-new-form").hidden = true;
  $("#repo-new-done").hidden = false;
  $("#repo-new-made").textContent = answer.message;
  const link = $("#repo-new-link");
  link.href = answer.made.url;
  link.textContent = `${answer.made.slug} on GitHub`;
  link.setAttribute("aria-label", `${answer.made.slug} (opens GitHub in a new tab)`);
  $("#repo-new-develop").hidden = Boolean(answer.peer);
  $("#repo-new-done-h").focus();
}

/** Develop, with the new folder chosen as the lead's. */
function repoNewDevelop() {
  const made = repoNew.made;
  repoNew.opener = null;
  $("#repo-new-dialog").close();
  if (location.hash.startsWith("#settings") || location.hash === "#start") location.hash = "";
  document.querySelector('[data-mode="develop"]')?.click();
  const folder = $("#develop-folder");
  if (made && [...folder.options].some((o) => o.value === made.folder)) folder.value = made.folder;
  $("#develop-input").focus();
}

/** New from an idea, in the new repository's folder when its peer is connected. */
function repoNewIdea() {
  const made = repoNew.made;
  repoNew.opener = null;
  $("#repo-new-dialog").close();
  if (location.hash.startsWith("#settings") || location.hash === "#start") location.hash = "";
  if (typeof openIdeaNew !== "function") return;
  openIdeaNew();
  if (!made?.peer) return;
  const peer = $("#idea-peer");
  if (![...peer.options].some((o) => o.value === made.peer)) {
    $("#idea-new-error").textContent = `${made.peer} isn't connected yet: start or restart it, then pick it and its folder ${made.folder}.`;
    return;
  }
  peer.value = made.peer;
  ideaFillFolders();
  const folder = $("#idea-folder");
  if ([...folder.options].some((o) => o.value === made.folder)) folder.value = made.folder;
  ideaFillFolders();
}

let prTarget = null;
async function openPr(r, b) {
  prepareDialog("#pr-dialog");
  prTarget = { repo: r, branch: b.name };
  $("#pr-desc").textContent = `${b.name} → ${r.branch} in ${r.slug}`;
  // What it would change, and where to look at it first.
  const st = taskBranchStates.get(branchKey(r, b.name));
  const changes = st ? branchChangeText(st) : null;
  $("#pr-changes").replaceChildren(...(changes ? [`It changes ${changes}. `,
    el("button", { type: "button", class: "btn link", onclick: () => { $("#pr-dialog").close(); openBranchReview(r, b, null); } }, "Review changes")] : []));
  $("#pr-changes").hidden = !changes;
  $("#pr-title").value = b.subject.replace(/^(proofkin|p2pagents): /, "");
  // The issues the commit is for: the pull request closes them when it merges.
  const closes = shortRefs(b.issues ?? [], r.slug).map((ref) => `Closes ${ref}`);
  $("#pr-body").value = [...closes, ...(closes.length ? [""] : []), "Made with Proofkin."].join("\n");
  $("#pr-error").textContent = "";
  // The proof comes from the commit's signed record, checked by the server.
  $("#pr-proof").checked = false;
  $("#pr-proof").disabled = true;
  $("#pr-proof-status").textContent = "Checking the commit's signed record…";
  $("#pr-dialog").showModal();
  $("#pr-title").focus();
  try {
    const res = await api(`/api/repos/${encodeURIComponent(r.name)}/proof?branch=${encodeURIComponent(b.name)}`);
    if (prTarget?.branch !== b.name) return;
    $("#pr-proof").disabled = !res.proof;
    $("#pr-proof").checked = Boolean(res.proof);
    $("#pr-proof-status").textContent = res.proof ? res.proof.summary : `No proof to add: ${res.reason}`;
  } catch (err) {
    $("#pr-proof-status").textContent = `No proof to add: ${err.message}`;
  }
}

async function submitPr(e) {
  e.preventDefault();
  if (!prTarget) return;
  const button = $("#pr-submit");
  if (buttonBusy(button)) return;
  $("#pr-error").textContent = "Pushing…";
  try {
    const res = await busyButton(button, "Pushing…", () => api(`/api/repos/${encodeURIComponent(prTarget.repo.name)}/pr`, {
      method: "POST",
      body: JSON.stringify({
        branch: prTarget.branch, title: $("#pr-title").value, body: $("#pr-body").value, proof: $("#pr-proof").checked,
      }),
    }));
    $("#pr-dialog").close();
    toast(`Pull request opened${res.proof ? " with its proof" : ""}: ${res.url}`);
    window.open(res.url, "_blank", "noopener");
  } catch (err) {
    $("#pr-error").textContent = err.message;
  }
}

/** Issue references as the repository `slug` writes them: `#N` for its own. */
function shortRefs(refs, slug) {
  return refs.map((r) => {
    const [repo, n] = r.split("#");
    return repo.toLowerCase() === slug.toLowerCase() ? `#${n}` : r;
  });
}

/** A link that leaves Proofkin (to GitHub): it opens a new tab, and says so. */
function externalLink(href, text, label = text, attrs = {}) {
  return el("a", { href, target: "_blank", rel: "noopener", "aria-label": `${label} (opens a new tab)`, ...attrs }, text);
}

