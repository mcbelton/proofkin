// ---------- repository accounts and trackers (#2197) ----------
// Settings › GitHub and the tracker: Repository accounts shows the owner's accounts per host,
// each with the repositories mapped to it, and each repository's one account; Repository
// trackers shows each tracker with the repositories mapped to it, and each repository's
// tracker. Change sets either through /api/repo-accounts (src/ui/repo_settings.rs): an account
// must reach the repository again, as Connect checks it, and a tracker must pass the privacy
// guard, as `proofkin tracker link <tracker> --repo` checks it. Each refusal shows in the
// dialog, in the agent's words, and changes nothing. The Merging card shows, from the same read,
// whether each repository's merges wait for a worker's review of the head (#4770), with Change.
const repoSettings = { info: null, error: null, account: null, tracker: null, review: null };

/** Reads the repositories, their accounts and their trackers, and draws both cards. A read that
 * fails says so in the cards, not in a toast: the rest of Settings still works. */
async function loadRepoAccounts() {
  const ask = loadRepoAccounts.asks = (loadRepoAccounts.asks || 0) + 1;
  let info;
  try {
    info = await api("/api/repo-accounts");
  } catch (err) {
    info = { error: err.message };
  }
  if (ask === loadRepoAccounts.asks) showRepoAccounts(info);
}

function showRepoAccounts(info) {
  const before = repoSettings.info;
  repoSettings.error = info.error ?? null;
  if (!repoSettings.error) repoSettings.info = info.state_at_ms === null ? null : info;
  // A repository connected to an account, or no longer, changes the ones with Inbox settings.
  const after = repoSettings.info;
  if (before && after && JSON.stringify(before.repos) !== JSON.stringify(after.repos)) inboxReposStale();
  renderRepoAccounts();
  renderRepoTrackers();
  renderRepoReviews();
  renderGithubEvents();
}

/** A refresh can finish before the GET that started it reaches the page. */
function onRepoAccounts(info) {
  if (typeof settingsPage === "undefined" || !settingsPage.reads.has("accounts")) return;
  loadRepoAccounts.asks++;
  showRepoAccounts(info);
  settingsRefresh();
}

/** `row`'s repository as Change sends it: `host/owner/repo` on GitHub, its URL on Azure Repos. */
function repoSettingsArg(row) {
  if (row.host !== "dev.azure.com") return row.repo;
  const [organization, project, repository] = row.slug.split("/");
  return `https://dev.azure.com/${[organization, project, "_git", repository].map(encodeURIComponent).join("/")}`;
}

/** What an account of `kind` is, in words. */
function repoAccountKind(kind) {
  return {
    "gh-auth": "GitHub CLI account",
    "github-token": "GitHub token",
    "az-login": "Azure CLI account",
    "azure-token": "Azure DevOps token",
  }[kind] ?? kind;
}

/** The account `row`'s repository uses now, in words. */
function repoAccountNow(row) {
  if (row.account_label) return row.account_label;
  const d = repoSettings.info?.default;
  if (row.by_default && d) return `${d.user} on ${d.host}, the profile's GitHub account, as it is connected to no account`;
  return "none: it is connected to no account";
}

/** The status line or error of a card that has nothing to draw yet. */
function repoSettingsWaiting(what) {
  return repoSettings.error
    ? el("p", { class: "warn-text small", text: `Couldn't read ${what}: ${repoSettings.error}` })
    : el("p", { class: "muted small", text: "Loading…" });
}

/** A host's id part, for its heading's id. */
function repoSettingsId(text) {
  return String(text).toLowerCase().replace(/[^a-z0-9]+/g, "-");
}

/** Repository accounts: the profile's default for new repositories, the accounts per host side
 * by side with their repositories, and each repository's account with Change. */
function renderRepoAccounts() {
  const box = $("#repo-accounts");
  if (!box) return;
  const info = repoSettings.info;
  if (!info) {
    box.replaceChildren(repoSettingsWaiting("your repositories' accounts"));
    return;
  }
  const d = info.default;
  const parts = [d
    ? el("p", { class: "small", id: "repo-accounts-default" }, "New repositories on ", el("strong", { text: d.host }),
      " are linked with ", el("strong", { text: d.user }),
      ", the profile's GitHub account (GitHub, above). It isn't every repository's account: each repository uses the one it shows below.")
    : el("p", { class: "muted small", id: "repo-accounts-default", text: "The profile has no GitHub account to link new repositories with: sign in to GitHub above, or give each repository its own account here." })];
  if (!info.hosts.length) parts.push(el("p", { class: "muted small", text: "No account yet: sign in to GitHub above, or connect a repository with its account." }));
  for (const host of info.hosts) {
    const id = `repo-accounts-host-${repoSettingsId(host.host)}`;
    parts.push(el("section", { class: "repo-host", "aria-labelledby": id },
      el("h4", { id, text: `${host.service} · ${host.host}` }),
      el("ul", { class: "repo-account-list", role: "list" }, ...host.accounts.map((a) => repoAccountTile(a, host)))));
  }
  parts.push(el("h4", { id: "repo-accounts-repos-h", text: "Each repository's account" }));
  parts.push(info.repos.length
    ? el("ul", { class: "repo-settings-rows", role: "list", "aria-labelledby": "repo-accounts-repos-h" }, ...info.repos.map((row) =>
      el("li", { class: "repo-settings-row", "data-repo": row.repo },
        repoSettingsName(row), " ",
        el("span", { class: "small repo-settings-now", text: `Account: ${repoAccountNow(row)}` }), " ",
        el("button", {
          type: "button", class: "btn small", "data-change": "account", "aria-label": `Change the account of ${row.repo}`,
          onclick: (e) => openRepoAccountDialog(row, e.currentTarget),
        }, "Change"))))
    : el("p", { class: "muted small", text: "No repository yet: connect or link one above." }));
  box.replaceChildren(...parts);
}

/** One account of `host`, with the repositories mapped to it. */
function repoAccountTile(a, host) {
  const token = a.kind.endsWith("-token");
  const byDefault = a.default
    ? (repoSettings.info?.repos ?? []).filter((r) => r.by_default && r.host === host.host).map((r) => r.repo)
    : [];
  return el("li", { class: "repo-account" },
    el("p", { class: "repo-account-head" },
      el("strong", { text: token ? "Token" : a.login }), " ",
      el("span", { class: "muted small", text: repoAccountKind(a.kind) }),
      a.default ? [" ", el("span", { class: "badge ok", text: "Default for new repositories" })] : null,
      a.signed_in === false ? [" ", el("span", {
        class: "badge warn", text: "Not signed in here",
        title: a.kind === "az-login" ? "The Azure CLI on this computer isn't signed in as this account: az login" : `The GitHub CLI on this computer hasn't signed this account in: gh auth login --hostname ${host.host}`,
      })] : null),
    a.repos.length
      ? el("ul", { class: "repo-account-repos small", "aria-label": `Repositories of ${token ? a.label : a.login}` }, ...a.repos.map((r) => el("li", { class: "mono", text: r })))
      : el("p", { class: "muted small", text: a.default ? "No repository connected to it." : "No repository uses it." }),
    byDefault.length
      ? el("p", { class: "muted small", text: `Also reached with it, as they are connected to no account: ${byDefault.join(", ")}` })
      : null);
}

/** A repository's name in a card's row, with its folder when it is linked. */
function repoSettingsName(row) {
  return el("span", { class: "repo-settings-name" }, el("span", { class: "mono", text: row.repo }),
    row.folder ? el("span", { class: "muted small", text: ` (folder ${row.folder})` }) : null);
}

/** Change an account: the accounts of `row`'s host (the GitHub CLI's, or the Azure CLI's), or a
 * token, the one it uses now picked. `opener` gets the focus back once it closes. */
function openRepoAccountDialog(row, opener) {
  prepareDialog("#repo-account-dialog");
  repoSettings.account = { row, opener };
  const azure = row.host === "dev.azure.com";
  $("#repo-account-form").reset();
  $("#repo-account-error").textContent = "";
  $("#repo-account-h").textContent = `Change the account of ${row.repo}`;
  $("#repo-account-desc").textContent = `It uses ${repoAccountNow(row)}.`;
  const cliKind = azure ? "az-login" : "gh-auth";
  const tokenKind = azure ? "azure-token" : "github-token";
  const host = repoSettings.info?.hosts.find((h) => h.host === row.host);
  const accounts = (host?.accounts ?? []).filter((a) => a.kind === cliKind);
  const now = row.account;
  const choice = (value, text, note, checked) => el("label", { class: "check" },
    el("input", { type: "radio", name: "repo-account-choice", value, checked: checked || undefined }),
    el("span", {}, text, note ? el("span", { class: "muted small", text: ` (${note})` }) : null));
  const choices = accounts.map((a) => choice(`${cliKind}:${a.login}`, a.login,
    [a.default ? "the profile's GitHub account" : null, a.signed_in === false ? "not signed in here" : null].filter(Boolean).join(", "),
    now?.kind === cliKind && now.user?.toLowerCase() === a.login.toLowerCase()));
  if (!accounts.length) {
    choices.push(el("p", { class: "muted small", text: azure
      ? "The Azure CLI isn't signed in on this computer: run az login, or give a token."
      : `The GitHub CLI has no account on ${row.host} here: run gh auth login --hostname ${row.host}, or give a token.` }));
  }
  choices.push(choice(tokenKind, azure ? "An Azure DevOps token" : "A GitHub token", "for this repository only", now?.kind === tokenKind));
  $("#repo-account-choices").replaceChildren(...choices);
  $("#repo-account-token-label").textContent = azure ? "Azure DevOps token" : "GitHub token";
  $("#repo-account-token-hint").textContent = azure
    ? "A personal access token with Code (Read & write). It is kept in this computer's credential store for this repository, never in a file."
    : "A personal access token that can read and write this repository. It is kept in this computer's credential store for this repository, never in a file.";
  repoAccountChoiceChanged();
  $("#repo-account-dialog").showModal();
  ($("#repo-account-choices").querySelector("input:checked") ?? $("#repo-account-choices").querySelector("input"))?.focus();
}

/** The account picked in the dialog (`{kind, user}`), or null. */
function repoAccountPicked() {
  const value = $("#repo-account-choices").querySelector("input[name=repo-account-choice]:checked")?.value;
  if (!value) return null;
  const at = value.indexOf(":");
  return at < 0 ? { kind: value } : { kind: value.slice(0, at), user: value.slice(at + 1) };
}

/** The token's field shows only for a token. */
function repoAccountChoiceChanged() {
  const token = repoAccountPicked()?.kind.endsWith("-token") ?? false;
  $("#repo-account-token-field").hidden = !token;
}

async function submitRepoAccount(e) {
  e.preventDefault();
  const open = repoSettings.account;
  const button = $("#repo-account-submit");
  if (!open || buttonBusy(button)) return;
  const error = $("#repo-account-error");
  error.textContent = "";
  const account = repoAccountPicked();
  if (!account) {
    error.textContent = "Choose the account it uses.";
    return;
  }
  const token = account.kind.endsWith("-token") ? $("#repo-account-token").value.trim() : "";
  if (account.kind.endsWith("-token") && !token) {
    error.textContent = "Give the token.";
    $("#repo-account-token").focus();
    return;
  }
  try {
    const res = await busyButton(button, "Checking access…", () => api("/api/repo-accounts/account", {
      method: "POST",
      body: JSON.stringify({ repo: repoSettingsArg(open.row), account, ...(token ? { token } : {}) }),
    }));
    const read = res.reach?.permission === "read" ? ": it can only read it, so pushes and pull requests will be refused" : "";
    // Drawn again first, so the focus goes back to its Change as the dialog closes.
    await loadRepoAccounts();
    $("#repo-account-dialog").close();
    toast(`${open.row.repo} now uses ${account.user ?? repoAccountKind(account.kind)}${read}`);
  } catch (err) {
    // What was picked and typed stays; the agent says why it refused.
    error.textContent = err.message;
  }
}

/** A tracker (`own`, `off`, `host/owner/repo`, `ado:…`) in words, for repository `row`. */
function repoTrackerWords(tracker, row = null) {
  if (tracker === "own") return row?.host === "dev.azure.com" ? "its project's Azure Boards" : "its own issues";
  if (tracker === "off") return "not tracked";
  if (tracker.startsWith("ado:")) return `the Azure Boards of ${tracker.slice(4)}`;
  return `the issues of ${tracker}`;
}

/** Where `row`'s runs are tracked now, in words. */
function repoTrackerNow(row) {
  if (row.tracker_mapped) return repoTrackerWords(row.tracker, row);
  if (row.tracker === "none") return "nowhere: it has no tracker of its own, and the profile's tracker isn't on its host";
  const link = repoSettings.info?.trackers.find((t) => t.link === row.tracker);
  return `${link ? link.tracker : "the profile's tracker"}, the profile's tracker, as it has no tracker of its own`;
}

/** Repository trackers: each tracker side by side with the repositories mapped to it, and each
 * repository's tracker with Change. */
function renderRepoTrackers() {
  const box = $("#repo-trackers");
  if (!box) return;
  const info = repoSettings.info;
  if (!info) {
    box.replaceChildren(repoSettingsWaiting("your repositories' trackers"));
    return;
  }
  const parts = [el("h4", { id: "repo-trackers-list-h", text: "Trackers" })];
  parts.push(info.trackers.length
    ? el("ul", { class: "repo-account-list", role: "list", "aria-labelledby": "repo-trackers-list-h" }, ...info.trackers.map(repoTrackerTile))
    : el("p", { class: "muted small", text: "No tracker yet: link one above, or map a repository to one below." }));
  parts.push(el("h4", { id: "repo-trackers-repos-h", text: "Each repository's tracker" }));
  parts.push(info.repos.length
    ? el("ul", { class: "repo-settings-rows", role: "list", "aria-labelledby": "repo-trackers-repos-h" }, ...info.repos.map((row) =>
      el("li", { class: "repo-settings-row", "data-repo": row.repo },
        repoSettingsName(row), " ",
        el("span", { class: "small repo-settings-now", text: `Tracked in: ${repoTrackerNow(row)}` }), " ",
        el("button", {
          type: "button", class: "btn small", "data-change": "tracker", "aria-label": `Change the tracker of ${row.repo}`,
          onclick: (e) => openRepoTrackerDialog(row, e.currentTarget),
        }, "Change"))))
    : el("p", { class: "muted small", text: "No repository yet: connect or link one above." }));
  box.replaceChildren(...parts);
}

/** GitHub events (#2522): each repository's event subscription, as `events` on
 * /api/repo-accounts gives it (src/github_events.rs's statuses): listening since when, with
 * the events heard, or why its parts look every minute instead, with what fixes it. */
function renderGithubEvents() {
  const box = $("#github-events");
  if (!box) return;
  const info = repoSettings.info;
  if (!info) {
    box.replaceChildren(repoSettingsWaiting("your repositories' GitHub events"));
    return;
  }
  if (!Array.isArray(info.events)) {
    box.replaceChildren(el("p", { class: "muted small", text: "This agent doesn't say whether it hears GitHub events: its parts look every minute." }));
    return;
  }
  box.replaceChildren(info.events.length
    ? el("ul", { class: "repo-settings-rows", role: "list", "aria-labelledby": "github-events-h" }, ...info.events.map(githubEventsRow))
    : el("p", { class: "muted small", text: "No repository needs one now: a repository's subscription starts when a plan's pull request step, Fix main first, the tracker or the Inbox needs it, and stops when none does." }));
}

/** One repository's subscription: Listening or Looking, and what it heard or why it looks. */
function githubEventsRow(s) {
  const listening = s.state === "listening";
  return el("li", { class: "repo-settings-row", "data-repo": s.repo },
    el("span", { class: "repo-settings-name mono", text: s.repo }), " ",
    el("span", { class: `badge ${listening ? "ok" : "warn"}`, text: listening ? "Listening" : "Looking" }),
    el("div", { class: "repo-events-detail small" }, ...(listening ? githubEventsHeard(s) : githubEventsLooking(s))));
}

/** A listening subscription: since when, and how many of each event it heard. */
function githubEventsHeard(s) {
  const heard = Object.entries(s.heard ?? {});
  const total = heard.reduce((n, [, count]) => n + count, 0);
  return [
    el("p", { text: `Since ${stamp(s.since * 1000)}. Its parts still look every 5 to 10 minutes, in case an event is missed.` }),
    heard.length
      ? el("p", {}, `Heard ${total} ${total === 1 ? "event" : "events"}: `,
        ...heard.flatMap(([name, count], i) => [i ? ", " : null, el("code", { text: name }), ` (${count})`]))
      : el("p", { class: "muted", text: "No event heard yet." }),
  ];
}

/** A looking subscription: why, with gh's words, and the command that lets it listen. */
function githubEventsLooking(s) {
  return [
    el("p", { text: `Its parts look every minute instead, as ${s.says ?? s.why}.` }),
    s.detail ? el("p", { class: "muted" }, ...wholeWords(`Details: ${s.detail}`)) : null,
    s.fix ? el("p", {}, "To listen, run ", el("code", {}, ...wholeWords(s.fix)), " on this computer.") : null,
  ].filter(Boolean);
}
function repoTrackerTile(t) {
  const name = t.tracker.startsWith("ado:") ? `Azure Boards of ${t.tracker.slice(4)}` : t.tracker;
  const link = { tracker: "The profile's tracker", "tasks tracker": "The tasks tracker" }[t.link] ?? null;
  return el("li", { class: "repo-account" },
    el("p", { class: "repo-account-head" }, el("strong", { class: "mono", text: name }),
      link ? [" ", el("span", { class: "badge neutral", text: link })] : null),
    t.board ? el("p", { class: "muted small", text: `On the board ${t.board}` }) : null,
    t.account ? el("p", { class: "muted small", text: `Acts as ${t.account}` }) : null,
    t.link === "tracker" ? el("p", { class: "muted small", text: "It tracks the runs of the repositories on its host that have no tracker of their own." }) : null,
    t.repos.length
      ? el("ul", { class: "repo-account-repos small", "aria-label": `Repositories tracked in ${name}` }, ...t.repos.map((r) => el("li", { class: "mono", text: r })))
      : el("p", { class: "muted small", text: "No repository is mapped to it." }));
}

/** Change a tracker: its own issues (on Azure Repos, its project's Azure Boards), a GitHub
 * repository's issues, an Azure DevOps project's Azure Boards, or off; the one it has picked. */
function openRepoTrackerDialog(row, opener) {
  prepareDialog("#repo-tracker-dialog");
  repoSettings.tracker = { row, opener };
  $("#repo-tracker-form").reset();
  $("#repo-tracker-error").textContent = "";
  $("#repo-tracker-fixes").hidden = true;
  $("#repo-tracker-h").textContent = `Change the tracker of ${row.repo}`;
  $("#repo-tracker-desc").textContent = `Its runs are tracked in ${repoTrackerNow(row)}.`;
  $("#repo-tracker-own-label").textContent = row.host === "dev.azure.com" ? "Its project's Azure Boards" : "Its own issues";
  $("#repo-tracker-own-fix").textContent = row.host === "dev.azure.com" ? "Track it in its project's Azure Boards" : "Track it in its own issues";
  const known = repoSettings.info?.trackers.map((t) => t.tracker) ?? [];
  $("#repo-tracker-github-known").replaceChildren(...[...new Set(known.filter((t) => !t.startsWith("ado:")))].map((t) => el("option", { value: t })));
  $("#repo-tracker-boards-known").replaceChildren(...[...new Set(known.filter((t) => t.startsWith("ado:")).map((t) => t.slice(4)))].map((t) => el("option", { value: t })));
  const tracker = row.tracker_mapped ? row.tracker : null;
  const kind = !tracker ? null : ["own", "off"].includes(tracker) ? tracker : tracker.startsWith("ado:") ? "boards" : "github";
  for (const input of $("#repo-tracker-form").querySelectorAll("input[name=repo-tracker-kind]")) input.checked = input.value === kind;
  if (kind === "github") $("#repo-tracker-github").value = tracker;
  if (kind === "boards") $("#repo-tracker-boards").value = tracker.slice(4);
  repoTrackerKindChanged();
  $("#repo-tracker-dialog").showModal();
  ($("#repo-tracker-form").querySelector("input[name=repo-tracker-kind]:checked") ?? $("#repo-tracker-form").querySelector("input[name=repo-tracker-kind]"))?.focus();
}

function repoTrackerKind() {
  return $("#repo-tracker-form").querySelector("input[name=repo-tracker-kind]:checked")?.value ?? null;
}

/** Only the picked kind's field shows. */
function repoTrackerKindChanged() {
  const kind = repoTrackerKind();
  $("#repo-tracker-github-field").hidden = kind !== "github";
  $("#repo-tracker-boards-field").hidden = kind !== "boards";
}

/** The tracker the dialog sends (as `proofkin tracker link` takes it), or why it can't. */
function repoTrackerPicked() {
  const kind = repoTrackerKind();
  if (!kind) return { error: "Choose where its runs are tracked." };
  if (kind === "own" || kind === "off") return { tracker: kind };
  if (kind === "github") {
    const repo = $("#repo-tracker-github").value.trim();
    return repo ? { tracker: repo } : { error: "Name the GitHub repository whose issues track its runs.", field: "#repo-tracker-github" };
  }
  const project = $("#repo-tracker-boards").value.trim().replace(/^ado:/i, "");
  return project ? { tracker: `ado:${project}` } : { error: "Name the Azure DevOps project as organization/project.", field: "#repo-tracker-boards" };
}

async function submitRepoTracker(e) {
  e?.preventDefault();
  const open = repoSettings.tracker;
  const button = $("#repo-tracker-submit");
  if (!open || buttonBusy(button)) return;
  const error = $("#repo-tracker-error");
  const fixes = $("#repo-tracker-fixes");
  error.textContent = "";
  fixes.hidden = true;
  const picked = repoTrackerPicked();
  if (picked.error) {
    error.textContent = picked.error;
    if (picked.field) $(picked.field).focus();
    return;
  }
  try {
    const res = await busyButton(button, "Checking and saving…", () => api("/api/repo-accounts/tracker", {
      method: "POST", body: JSON.stringify({ repo: repoSettingsArg(open.row), tracker: picked.tracker }),
    }));
    await loadRepoAccounts();
    $("#repo-tracker-dialog").close();
    toast(res.tracker === "off" ? `${open.row.repo}'s runs aren't tracked` : `${open.row.repo}'s runs are tracked in ${repoTrackerWords(res.tracker, open.row)}`);
  } catch (err) {
    // The privacy guard (or the tracker) refused it: its reason, and the choices it always takes.
    error.textContent = err.message;
    fixes.hidden = picked.tracker === "own" || picked.tracker === "off";
  }
}

/** One of the privacy guard's fixes in the dialog: pick `kind` (own or off) and change to it. */
function repoTrackerFix(kind) {
  for (const input of $("#repo-tracker-form").querySelectorAll("input[name=repo-tracker-kind]")) input.checked = input.value === kind;
  repoTrackerKindChanged();
  return submitRepoTracker(null);
}

/** Whether `row`'s merges wait for a worker's review of the head, in words. */
function repoReviewNow(row) {
  if (!row.merge_after_peer_review) return "Off: merges don't wait for a worker's review";
  const minutes = row.peer_review_limit_minutes ?? 60;
  return `On: a merge waits up to ${minutes} ${minutes === 1 ? "minute" : "minutes"} for a worker's review of the head`;
}

/** The Merging card's Worker reviews (#4770): for each repository linked on GitHub, whether its
 * merges wait for a worker's review of the head, with Change. Hidden while no repository reports
 * the setting, as with an older agent. The focus stays on the Change it was on. */
function renderRepoReviews() {
  const box = $("#repo-reviews");
  if (!box) return;
  const rows = (repoSettings.info?.repos ?? []).filter((row) => row.folder && typeof row.merge_after_peer_review === "boolean");
  box.hidden = !rows.length;
  if (!rows.length) {
    box.replaceChildren();
    return;
  }
  const focused = box.contains(document.activeElement) ? document.activeElement.getAttribute("aria-label") : null;
  box.replaceChildren(
    el("h4", { class: "merge-holds-h", id: "repo-reviews-h", text: "Worker reviews before merging" }),
    el("p", { class: "muted small", id: "repo-reviews-hint", text: "Off by default, for each repository. On: the boss merges a pull request only after a worker that didn't do the work reviewed its head, which is its latest commit. The Peers card's Details say which peers can review each repository's pull requests." }),
    el("ul", { class: "repo-settings-rows", role: "list", "aria-labelledby": "repo-reviews-h", "aria-describedby": "repo-reviews-hint" }, ...rows.map((row) =>
      el("li", { class: "repo-settings-row", "data-repo": row.repo },
        repoSettingsName(row), " ",
        el("span", { class: "small repo-settings-now", text: repoReviewNow(row) }), " ",
        el("button", {
          type: "button", class: "btn small", "data-change": "review", "aria-label": `Change worker reviews of ${row.repo}`,
          onclick: (e) => openRepoReviewDialog(row, e.currentTarget),
        }, "Change")))));
  if (focused) {
    [...box.querySelectorAll("button")].find((b) => b.getAttribute("aria-label") === focused)?.focus({ preventScroll: true });
  }
}

/** Change whether `row`'s merges wait for a worker's review of the head, and for how long. */
function openRepoReviewDialog(row, opener) {
  prepareDialog("#repo-review-dialog");
  repoSettings.review = { row, opener };
  drawFormProblems($("#repo-review-form"), []);
  $("#repo-review-error").textContent = "";
  $("#repo-review-h").textContent = `Change worker reviews of ${row.repo}`;
  $("#repo-review-on").checked = row.merge_after_peer_review;
  $("#repo-review-limit").value = String(row.peer_review_limit_minutes ?? 60);
  repoReviewToggled();
  $("#repo-review-dialog").showModal();
  $("#repo-review-on").focus();
}

/** The limit shows only while the setting is on. */
function repoReviewToggled() {
  $("#repo-review-limit-field").hidden = !$("#repo-review-on").checked;
}

function repoReviewProblems() {
  if (!$("#repo-review-on").checked) return [];
  const minutes = Number($("#repo-review-limit").value);
  return Number.isSafeInteger(minutes) && minutes >= 1 ? []
    : [{ field: "repo-review-limit", text: "enter a whole number, 1 or more." }];
}

async function submitRepoReview(e) {
  e.preventDefault();
  const open = repoSettings.review;
  const button = $("#repo-review-submit");
  if (!open || buttonBusy(button)) return;
  const error = $("#repo-review-error");
  error.textContent = "";
  if (!formReady($("#repo-review-form"), repoReviewProblems)) return;
  const on = $("#repo-review-on").checked;
  // Off, the limit is hidden: the one the repository has is kept, whatever was typed.
  const minutes = on ? Number($("#repo-review-limit").value) : open.row.peer_review_limit_minutes ?? 60;
  try {
    const saved = await busyButton(button, "Saving…", () => api(`/api/repos/${encodeURIComponent(open.row.folder)}/merge-after-review`, {
      method: "PUT",
      body: JSON.stringify({ merge_after_peer_review: on, peer_review_limit_minutes: minutes }),
    }));
    repoReviewSaved(open.row.repo, saved);
    $("#repo-review-dialog").close();
    toast(on ? `${open.row.repo}'s merges wait for a worker's review` : `${open.row.repo}'s merges don't wait for a worker's review`);
  } catch (err) {
    error.textContent = err.message;
  }
}

/** Shows at once what the agent `saved` for repository `repo`: the repositories it reads again
 * after a change come later, as an event. */
function repoReviewSaved(repo, saved) {
  // The answer of a read that began before the change would show the old setting again.
  loadRepoAccounts.asks = (loadRepoAccounts.asks || 0) + 1;
  const row = (repoSettings.info?.repos ?? []).find((r) => r.repo === repo);
  if (row) Object.assign(row, saved);
  renderRepoReviews();
}

/** Back to the Change button that opened dialog `which` (`account`, `tracker` or `review`),
 * drawn again by now: found by its label. */
function repoSettingsClosed(which) {
  const open = repoSettings[which];
  repoSettings[which] = null;
  if (!open) return;
  const label = open.opener?.getAttribute("aria-label");
  const back = open.opener?.isConnected ? open.opener
    : [...document.querySelectorAll(`button[data-change="${which}"]`)].find((b) => b.getAttribute("aria-label") === label);
  back?.focus({ preventScroll: true });
}

function initRepoAccounts() {
  onDialogReady("#repo-account-dialog", () => {
    $("#repo-account-form").addEventListener("submit", submitRepoAccount);
    $("#repo-account-choices").addEventListener("change", repoAccountChoiceChanged);
    $("#repo-account-cancel").addEventListener("click", () => $("#repo-account-dialog").close());
    $("#repo-account-dialog").addEventListener("close", () => repoSettingsClosed("account"));
  });
  onDialogReady("#repo-tracker-dialog", () => {
    $("#repo-tracker-form").addEventListener("submit", submitRepoTracker);
    $("#repo-tracker-choices").addEventListener("change", repoTrackerKindChanged);
    $("#repo-tracker-own-fix").addEventListener("click", () => repoTrackerFix("own"));
    $("#repo-tracker-off-fix").addEventListener("click", () => repoTrackerFix("off"));
    $("#repo-tracker-cancel").addEventListener("click", () => $("#repo-tracker-dialog").close());
    $("#repo-tracker-dialog").addEventListener("close", () => repoSettingsClosed("tracker"));
  });
  onDialogReady("#repo-review-dialog", () => {
    $("#repo-review-form").addEventListener("submit", submitRepoReview);
    $("#repo-review-on").addEventListener("change", repoReviewToggled);
    $("#repo-review-cancel").addEventListener("click", () => $("#repo-review-dialog").close());
    $("#repo-review-dialog").addEventListener("close", () => repoSettingsClosed("review"));
  });
}

/** The privacy guard's plan-check errors (#2197: `tracker_host`, `tracker_readers`) are fixed by
 * mapping the repository to a tracker: a button to Settings › Repository trackers for them,
 * null for any other problem. */
function planCheckTrackerButton(p) {
  if (!["tracker_host", "tracker_readers"].includes(p.code)) return null;
  return el("button", { type: "button", class: "btn small", onclick: (e) => openRepoTrackers(e.currentTarget) }, "Change its tracker in Settings");
}

/** The fixes of plan-check problem `p` as buttons (`fix` makes one of the check's own, or null
 * where the plan can't be edited), with the button to Settings for a tracker error; null if none. */
function planCheckFixes(p, fix) {
  const buttons = [...(p.fixes ?? []).map(fix), planCheckTrackerButton(p)].filter(Boolean);
  return buttons.length ? el("span", { class: "fixes plan-check-fixes" }, ...buttons) : null;
}

/** A problem's details (#2562), such as each member it is about and the command a grant would
 * take, folded under it: null when it has none. */
function planCheckDetails(p) {
  if (!p.details?.length) return null;
  // An overlap warning counts the files it shares; its details list them (#2739).
  const what = p.code === "plan_overlap" ? "Shared files" : "Members and commands";
  return el("details", { class: "plan-check-details small" },
    el("summary", { text: `${what} (${p.details.length})` }),
    el("ul", {}, ...p.details.map((d) => el("li", { class: "mono", text: d }))));
}

/** Opens Settings › GitHub and the tracker at Repository trackers, closing the dialog `from` is
 * in (the plan editor gives its plan back to the composer as it closes). */
function openRepoTrackers(from) {
  const dialog = from?.closest?.("dialog");
  if (dialog?.open) dialog.close();
  const focus = () => $("#repo-trackers-h")?.focus();
  if (location.hash === "#settings/github") {
    focus();
    return;
  }
  // After Settings has moved the focus to the section's heading.
  window.addEventListener("hashchange", focus, { once: true });
  location.hash = "#settings/github";
}
