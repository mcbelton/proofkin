// Get started (#start; issue #1151): one page of steps from a model sign-in to the first plan on
// the owner's repository, each done or saying what's missing, with its action in place. It opens
// by itself while the agent has no linked repository or shared folder, can be left and resumed
// (Get started at the top, until its steps are done), and signs in, links or chooses nothing
// until the owner clicks. The steps come from the agent (GET /api/start, src/start.rs).
"use strict";

const START_KEY = "proofkin-start";
/** How often the page, shown, reads the steps when no live event said they changed. */
const START_POLL_MS = 30000;
/** How soon the page load asks again when its first read of the steps failed. */
const START_RETRY_MS = 5000;
/** Live events that come together (a link sends several) make one read. */
const START_EVENT_WAIT_MS = 300;
/** How long, and how often, an action waits for the agent to work the steps out again. */
const START_SETTLE_MS = 300;
const START_SETTLE_TRIES = 50;
/** The live events that may change the steps: a GitHub sign-in or a folder linked, shared or
 * unlinked (start), folders changed (tools), the models or a folder's checks changed (me),
 * and invites made or used (invites). The allowlist, in peers, is compared apart. */
const START_EVENTS = new Set(["start", "tools", "me", "invites"]);
/** Step 3's button, by what to work on. */
const START_REPO_BUTTONS = { github: "Link repository", folder: "Share folder", new: "New repository…" };
const startPage = {
  data: null, key: "", open: false, timer: null, soon: null, reading: false, again: false,
  allowlist: null, win: null, quiet: false,
  kind: "github", searchSeq: 0, searchTimer: null, linkSeq: 0, firstLoaded: false, firstTimer: null,
  firstWaiting: false,
  // The folder step 3's form was opened to share (startShareFolder), null without one.
  share: null,
};

/** Whether the address opens the page. */
function startRoute(hash) {
  return hash === "#start";
}

/** Asks the agent for the steps again and shows them. The agent answers from the steps as it
 * last worked them out (#3180): with none yet (`state_at_ms` null) the page keeps what it has, and
 * a `start` event says when they change. Returns what the agent answered, or null. */
async function startLoad() {
  // What the allowlist was as the agent read the steps: a peer joining since reads them again.
  startPage.allowlist = startAllowlist(state.trusted);
  let data;
  let failed = null;
  try {
    data = await api("/api/start");
    $("#start-error").textContent = "";
  } catch (err) {
    failed = err;
  }
  startPoll();
  if (failed) {
    if (startPage.open) $("#start-error").textContent = failed.message;
    return null;
  }
  if (data.state_at_ms === null) return data;
  startPage.data = data;
  startRender();
  return data;
}

/** After an action that changed the steps: shows them once the agent has worked them out again,
 * while the page is live (a tab shown again reads them, and a `start` event says when they
 * change). */
async function startSettle() {
  for (let tries = 0; tries < START_SETTLE_TRIES; tries++) {
    const data = await startLoad();
    if (!data?.state_refreshing || !startLive()) return;
    await new Promise((resolve) => setTimeout(resolve, START_SETTLE_MS));
    if (!startLive()) return;
  }
}

/** The allowlisted peers, as a key that changes when one joins or leaves. */
function startAllowlist(trusted) {
  return JSON.stringify((trusted ?? []).map((p) => p.id).sort());
}

/** Whether the page reads the steps: it is shown, in a tab that is shown. */
function startLive() {
  return startPage.open && startPage.win?.document?.visibilityState !== "hidden";
}

/** Stops reading the steps: no read waits for a poll or a live event. */
function startStop() {
  const win = startPage.win;
  if (startPage.timer !== null) win?.clearTimeout?.(startPage.timer);
  if (startPage.soon !== null) win?.clearTimeout?.(startPage.soon);
  startPage.timer = null;
  startPage.soon = null;
}

/** Reads the steps again START_POLL_MS after the last read while the page is live, and stops
 * reading them otherwise. */
function startPoll() {
  const win = startPage.win;
  if (startPage.timer !== null) win?.clearTimeout?.(startPage.timer);
  startPage.timer = null;
  if (!startLive()) {
    startStop();
    return;
  }
  if (win?.setTimeout) {
    startPage.timer = win.setTimeout(() => {
      startPage.timer = null;
      startRead();
    }, START_POLL_MS);
  }
}

/** Reads the steps soon, once for the live events that come together, while the page is live. */
function startSoon() {
  const win = startPage.win;
  if (!startLive() || startPage.soon !== null || !win?.setTimeout) return;
  startPage.soon = win.setTimeout(() => {
    startPage.soon = null;
    startRead();
  }, START_EVENT_WAIT_MS);
}

/** One read of the steps at a time for polls and live events: one asked during a read follows it. */
async function startRead() {
  if (!startLive()) return;
  if (startPage.reading) {
    startPage.again = true;
    return;
  }
  startPage.reading = true;
  try {
    await startLoad();
  } finally {
    startPage.reading = false;
  }
  if (startPage.again) {
    startPage.again = false;
    startSoon();
  }
}

/** A live event from the agent (ui/app/70-live.js): those that change the steps read them
 * again while the page is live; a peers event does when the allowlist changed. */
function startOnEvent(msg) {
  if (msg?.type === "peers") {
    if (startAllowlist(msg.trusted) === startPage.allowlist) return;
  } else if (!START_EVENTS.has(msg?.type)) {
    return;
  }
  // The agent worked the steps out (#3182): the page load, waiting for them, reads them now.
  if (msg.type === "start" && startPage.firstTimer !== null && startPage.win) {
    startPage.win.clearTimeout?.(startPage.firstTimer);
    startPage.firstTimer = null;
    startFirstLoad(startPage.win);
  }
  startSoon();
}

/** Shown again, the page reads the steps at once (they may have changed while the tab was
 * hidden); hidden, it stops reading them. The first load's next try waits likewise. */
function startVisibility() {
  const win = startPage.win;
  const hidden = win?.document?.visibilityState === "hidden";
  if (hidden && startPage.firstTimer !== null) {
    win?.clearTimeout?.(startPage.firstTimer);
    startPage.firstTimer = null;
    startPage.firstWaiting = true;
  } else if (!hidden && startPage.firstWaiting) {
    // It reads the steps, and polls them while the page is live.
    startPage.firstWaiting = false;
    startFirstLoad(win);
    return;
  }
  if (startLive()) startSoon();
  else startStop();
}

/** Shows Get started at the top while it shows by itself or was begun and has steps to do, and
 * draws the steps when they changed (keeping what the owner typed and where focus was). */
function startRender() {
  const data = startPage.data;
  if (!data) return;
  const steps = startSteps(data);
  if (steps.every((s) => s.done)) localStorage.removeItem(START_KEY);
  const begun = localStorage.getItem(START_KEY) === "begun";
  $("#start-open").hidden = !(data.show || begun || startPage.open);
  if (!startPage.open) return;
  startMoreRender();
  const { share } = startPage;
  const key = JSON.stringify([steps, data.facts, data.accounts.map((a) => [a.login, a.host, a.active]),
    share && [share.name, share.path]]);
  if (key === startPage.key) return;
  startPage.key = key;
  const list = $("#start-steps");
  const typed = [...list.querySelectorAll("input:not([type=radio]), textarea, select")]
    .filter((f) => f.id).map((f) => [f.id, f.value]);
  const focused = list.contains(document.activeElement) ? document.activeElement.id : "";
  list.replaceChildren(...steps.map((step, i) => startStepNode(step, i + 1, data)));
  for (const [id, value] of typed) {
    const field = document.getElementById(id);
    if (!field || !list.contains(field)) continue;
    if (field.tagName !== "SELECT" || [...field.options].some((o) => o.value === value)) field.value = value;
  }
  startReplacesRender();
  if (focused) document.getElementById(focused)?.focus();
  const left = steps.filter((s) => !s.done).length;
  $("#start-summary").textContent = left
    ? `${steps.length - left} of ${steps.length} steps done.`
    : "All steps done: the lead drafts your plans on the Lead tab.";
  if (share && !share.shown) {
    share.shown = true;
    $("#start-path")?.focus();
  }
}

/** The steps as the page shows them: the agent's, with where the folders' checks run (step 3)
 * and the machines that run the work (step 4) as the peers this page knows say them. */
function startSteps(data) {
  const workers = startWorkers();
  return data.steps.map((step) => {
    if (step.id === "repository") return startRepositoryStep(step, data.facts, workers.connected);
    if (step.id === "machines") return startMachinesStep(step, data.facts, workers);
    return step;
  });
}

/** The allowlist's machines that run the work: the connected coding peers (those with a folder
 * to work in), and the names of the offline ones apart. Microsoft 365 digital workers share no
 * folder to build or check, so they are neither. */
function startWorkers() {
  const connected = state.peers.filter((p) => (p.shares ?? []).length);
  const offline = state.trusted.filter((t) => !t.connected && !t.m365).map((t) => t.name);
  return { connected, offline };
}

/** "a", "a and b", "a, b and c". */
function startList(items) {
  return items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/** Where `folder`'s checks run, each place with its checks' names: this machine with the
 * folder's own, and each connected worker whose folder of that name or repository has some. */
function startCheckPlaces(folder, workers) {
  const places = [];
  const own = Object.keys(folder.checks ?? {});
  if (own.length) places.push({ where: "this machine", checks: own });
  const repo = folder.repo?.toLowerCase();
  for (const peer of workers) {
    const shares = peer.shares.filter((s) => s.name === folder.name || (repo && s.repo?.toLowerCase() === repo));
    const checks = [...new Set(shares.flatMap((s) => s.checks ?? []))];
    if (checks.length) places.push({ where: peer.name, checks });
  }
  return places;
}

/** Step 3: done once a folder is linked or shared with checks where they run, here or on the
 * workers' folders, naming them by place; a folder without checks anywhere says so. */
function startRepositoryStep(step, facts, workers) {
  if (!facts.folders.length) return step;
  let checked = false;
  const parts = facts.folders.map((folder) => {
    const what = folder.repo ? `${folder.repo} as folder ${folder.name}` : `folder ${folder.name}`;
    const places = startCheckPlaces(folder, workers);
    if (!places.length) return `${what}, with no checks yet`;
    checked = true;
    return `${what}, checked on ${startList(places.map((p) => `${p.where} (${p.checks.join(", ")})`))}`;
  });
  const detail = parts.join("; ");
  return {
    ...step,
    done: checked,
    detail: checked ? detail : `${detail}: add the checks that prove its work in Settings, or connect a worker whose folder has them`,
  };
}

/** Step 4: done once this machine is chosen or a coding peer is connected to run the work. */
function startMachinesStep(step, facts, { connected, offline }) {
  const names = connected.map((p) => p.name);
  const parts = [];
  if (facts.here) parts.push(`This machine (${facts.limits})`);
  if (names.length) parts.push(`${parts.length ? "workers" : "Workers"}: ${names.join(", ")}`);
  const done = parts.length > 0;
  if (!done) parts.push("Not chosen yet: run the work on this machine, or invite a worker");
  if (offline.length) parts.push(`offline, so running no work now: ${offline.join(", ")}`);
  const invites = facts.invites ?? 0;
  if (invites) {
    parts.push(invites === 1 ? "1 invite is waiting for its machine" : `${invites} invites are waiting for their machine`);
  }
  return { ...step, done, detail: parts.join("; ") };
}

function startStepNode(step, n, data) {
  const id = `start-${step.id}`;
  return el("li", { class: "start-step", "data-done": String(step.done), "aria-labelledby": `${id}-h` },
    el("span", { class: "step-mark", "aria-hidden": "true", text: step.done ? "✓" : String(n) }),
    el("div", { class: "start-step-body" },
      el("h2", { id: `${id}-h`, tabindex: "-1", text: `${n}. ${step.title}` }),
      el("p", { class: "muted small", text: step.why }),
      el("p", { class: "start-status" }, el("strong", { text: step.done ? "Done: " : "Missing: " }), ...wholeWords(step.detail)),
      startAction(step, data)));
}

/** The step's action in place: none once done, but where work runs and what to build. */
function startAction(step, data) {
  if (step.id === "provider") return step.done ? null : startProviderAction(data);
  if (step.id === "github") return step.done ? null : startGithubAction(data);
  if (step.id === "repository") {
    if (startPage.share) return startRepoAction(data);
    if (step.done) return null;
    return data.facts.folders.length ? startChecksAction() : startRepoAction(data);
  }
  if (step.id === "machines") return startMachineAction(data);
  if (step.id === "build") return startBuildAction(data);
  return null;
}

/** Moves focus to the first step still to do, once one was done. */
function startFocusNext() {
  const next = startPage.data && startSteps(startPage.data).find((s) => !s.done);
  document.getElementById(next ? `start-${next.id}-h` : "start-title")?.focus();
}

// ---------- 1. a model provider ----------

function startProviderAction(data) {
  const terminal = el("p", { class: "muted small" }, "Claude and Codex sign in from a terminal: ",
    el("span", { class: "mono", text: `proofkin auth login claude --profile ${data.facts.profile}` }), ".");
  if (!data.accounts.length) {
    return el("div", { class: "start-action" },
      el("p", { class: "small" }, "To use Copilot, sign the GitHub CLI in to an account with Copilot (",
        el("span", { class: "mono", text: "gh auth login" }), "); this step then offers it."),
      terminal);
  }
  const preferred = data.accounts.find((a) => a.active && a.host === "github.com")
    ?? data.accounts.find((a) => a.active) ?? data.accounts[0];
  const pick = el("select", { id: "start-copilot-account", "aria-describedby": "start-copilot-hint" },
    ...data.accounts.map((a) => el("option", {
      value: `${a.login}@${a.host}`, selected: a === preferred || undefined, text: `${a.login} on ${a.host}`,
    })));
  const error = el("p", { class: "form-error", id: "start-provider-error", role: "alert" });
  const button = el("button", { "data-icon": "sign-in", type: "button", class: "btn primary", onclick: (e) => startSignInCopilot(pick, e.currentTarget, error) },
    "Sign in to Copilot");
  return el("div", { class: "start-action" },
    el("label", { for: "start-copilot-account", text: "GitHub account with Copilot" }),
    pick,
    el("p", { class: "muted small", id: "start-copilot-hint", text: "An account the GitHub CLI signed in on this machine." }),
    error,
    el("div", { class: "start-buttons" }, button),
    terminal);
}

async function startSignInCopilot(pick, button, error) {
  const [user, host] = pick.value.split("@");
  if (buttonBusy(button)) return;
  error.textContent = "";
  const restore = markBusy(button, "Signing in…");
  try {
    const res = await api("/api/sign-in/copilot", { method: "POST", body: JSON.stringify({ user, host }) });
    toast(`Signed in to Copilot as ${res.account}`);
    await startSettle();
    startFocusNext();
  } catch (err) {
    error.textContent = err.message;
    restore();
  }
}

// ---------- 2. GitHub ----------

function startGithubAction(data) {
  const account = data.facts.github;
  const error = el("p", { class: "form-error", id: "start-github-error", role: "alert" });
  if (account?.scopes) {
    const missing = data.scopes.filter((s) => !account.scopes.includes(s));
    const button = el("button", { type: "button", class: "btn primary", onclick: (e) => startGrant(missing, e.currentTarget, error) },
      `Grant ${missing.join(" and ")}`);
    return el("div", { class: "start-action" },
      el("p", { class: "muted small", text: "GitHub shows a code to enter at github.com/login/device; nothing changes until you approve it there." }),
      error,
      el("div", { class: "start-buttons" }, button));
  }
  const button = el("button", { type: "button", class: "btn primary", onclick: (e) => startOpenGithub(e.currentTarget) },
    account ? "Change account…" : "Sign in to GitHub…");
  return el("div", { class: "start-action" },
    el("p", { class: "muted small", text: "Pick an account the GitHub CLI signed in on this machine, or sign another in." }),
    error,
    el("div", { class: "start-buttons" }, button));
}

async function startOpenGithub(button) {
  await loadGithub().catch(() => {});
  $("#github-dialog").addEventListener("close", async () => {
    await startSettle();
    if (button.isConnected) button.focus({ preventScroll: true });
    else startFocusNext();
  }, { once: true });
  openGithubLogin();
}

async function startGrant(scopes, button, error) {
  if (buttonBusy(button)) return;
  error.textContent = "";
  const restore = markBusy(button, "Asking GitHub…");
  try {
    const res = await api("/api/github/grant", { method: "POST", body: JSON.stringify({ scopes }) });
    showGhFlow(res.flow);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    restore();
  }
}

// ---------- 3. a repository ----------

/** Opens step 3's form, filled in, to share `folder` ({ name, path }), which only the digital
 * worker `worker` shares (#4549). It shares nothing: the owner reviews it and chooses Share
 * folder, or Cancel, and either goes back to where the owner was. */
function startShareFolder({ name, path }, worker) {
  startPage.share = { name, path, worker, from: startGuideHere(), kind: startPage.kind, shown: false };
  startPage.kind = "folder";
  // What was typed there before is about another folder.
  $("#start-steps").replaceChildren();
  startPage.win.location.hash = "#start";
}

/** Goes back from the form of startShareFolder, with focus on its worker's Edit…. */
async function startShareLeave(share) {
  startPage.quiet = true;
  await startGuideGo(share.from);
  document.getElementById(`worker-edit-${share.worker}`)?.focus();
}

/** That sharing `path` as `name` replaces another folder the owner shares by that name, in words;
 * "" when it doesn't. */
function startShareReplaces(name, path) {
  const other = typeof workerState === "undefined" ? null
    : workerState.folders.find((f) => f.name === name.trim() && f.path !== path.trim());
  return other ? `You already share another folder as ${other.name} (${other.path}). Sharing this one replaces it: ${other.name} becomes this folder, with the checks below, for you and the digital workers that have it.` : "";
}

/** Shows that warning for the name and path in the form now, or hides it. */
function startReplacesRender() {
  const replaces = $("#start-replaces");
  if (!replaces) return;
  replaces.textContent = startShareReplaces($("#start-name").value, $("#start-path").value);
  replaces.hidden = !replaces.textContent;
}

function startRepoAction(data) {
  const { share } = startPage;
  const signedIn = Boolean(data.facts.github);
  const kind = startPage.kind;
  const error = el("p", { class: "form-error", id: "start-repo-error", role: "alert" });
  const github = el("div", { class: "start-fields", id: "start-repo-fields", hidden: kind !== "github" },
    el("label", { for: "start-repo", text: "Repository" }),
    el("input", {
      type: "text", id: "start-repo", placeholder: "owner/repo", spellcheck: "false", autocapitalize: "off",
      autocomplete: "off", "aria-describedby": "start-repo-hint",
      oninput: () => clearRepoLinkError(error),
    }),
    el("p", {
      class: "muted small", id: "start-repo-hint",
      text: signedIn
        ? "Type owner/repo, or find it among your repositories below. It's cloned on this machine, with a worktree per task."
        : "Type owner/repo. Once you're signed in to GitHub (step 2), you can find it among your repositories here.",
    }),
    signedIn ? el("label", { for: "start-search", text: "Find one of your repositories" }) : null,
    signedIn ? el("input", {
      type: "search", id: "start-search", autocomplete: "off", spellcheck: "false", "aria-describedby": "start-search-status",
      oninput: startSearchSoon, onfocus: () => { if (!$("#start-results").children.length) startSearch(); },
    }) : null,
    signedIn ? el("p", { class: "muted small", id: "start-search-status", role: "status" }) : null,
    signedIn ? el("ul", { class: "start-results", id: "start-results", "aria-label": "Your repositories" }) : null);
  const local = el("div", { class: "start-fields", id: "start-folder-fields", hidden: kind !== "folder" },
    share ? el("p", {
      class: "small", id: "start-share-note",
      text: `Only ${share.worker} shares ${share.name}. Share it with this name and path to make it one of your folders too. Nothing is shared until you choose Share folder.`,
    }) : null,
    el("label", { for: "start-path", text: "Folder on this machine" }),
    el("input", {
      type: "text", id: "start-path", value: share?.path, spellcheck: "false", autocomplete: "off",
      "aria-describedby": "start-path-hint", oninput: startReplacesRender,
    }),
    el("p", { class: "muted small", id: "start-path-hint", text: "Its full path. Tasks may edit its files; peers get it only if you grant it to them." }),
    el("label", { for: "start-name", text: "Name peers use" }),
    el("input", {
      type: "text", id: "start-name", value: share?.name, spellcheck: "false", autocomplete: "off",
      "aria-describedby": "start-name-hint start-replaces", oninput: startReplacesRender,
    }),
    el("p", { class: "muted small", id: "start-name-hint", text: "Letters, digits, - and _, such as web-app." }),
    el("p", { class: "note", id: "start-replaces", role: "status", hidden: true }));
  // New repository (#1155) asks for the rest in its own dialog; its starter brings the checks.
  const fresh = el("div", { class: "start-fields", id: "start-new-fields", hidden: kind !== "new" },
    el("p", {
      class: "muted small", id: "start-new-hint",
      text: signedIn
        ? "Made on GitHub with your account from a starter (a Node, Python, Go or .NET service, a static web app, or empty), with its checks and CI, and linked here. Nothing is created until you confirm."
        : "Sign in to GitHub first (step 2): the repository is made with your account.",
    }));
  const checks = [
    el("label", { for: "start-checks", text: "Checks" }),
    el("textarea", { id: "start-checks", rows: "3", spellcheck: "false", placeholder: "test=cargo test", "aria-describedby": "start-checks-hint" }),
    el("p", {
      class: "muted small", id: "start-checks-hint",
      text: "One NAME=COMMAND a line, such as build=npm run build. They prove the work: a step's work counts only once they pass.",
    }),
  ];
  for (const node of checks) node.hidden = kind === "new";
  const button = el("button", {
    type: "button", class: "btn primary", id: "start-link",
    onclick: (e) => (startPage.kind === "new" ? startNewRepo(e.currentTarget) : startLink(e.currentTarget, error)),
  }, START_REPO_BUTTONS[kind]);
  const choice = (value, text) => el("label", { class: "check" },
    el("input", {
      type: "radio", name: "start-kind", id: `start-kind-${value}`, value, checked: kind === value,
      onchange: () => {
        startPage.kind = value;
        github.hidden = value !== "github";
        local.hidden = value !== "folder";
        fresh.hidden = value !== "new";
        for (const node of checks) node.hidden = value === "new";
        button.textContent = START_REPO_BUTTONS[value];
        clearRepoLinkError(error);
      },
    }),
    el("span", { text }));
  return el("div", { class: "start-action" },
    el("fieldset", { class: "start-kind", hidden: Boolean(share) },
      el("legend", { text: "What to work on" }),
      choice("github", "One of your GitHub repositories"),
      choice("folder", "A folder on this machine"),
      choice("new", "A new GitHub repository")),
    github,
    local,
    fresh,
    ...checks,
    error,
    el("div", { class: "start-buttons" },
      share ? el("button", { type: "button", class: "btn", id: "start-share-cancel", onclick: () => startShareLeave(share) }, "Cancel") : null,
      button));
}

/** Opens New repository (#1155) and shows the steps again once it closes, unless the owner
 * went on from it to Develop or New from an idea. */
function startNewRepo(button) {
  $("#repo-new-dialog").addEventListener("close", async () => {
    if (!startRoute(startPage.win.location.hash)) return;
    await startSettle();
    if (!startRoute(startPage.win.location.hash)) return;
    if (button.isConnected) button.focus({ preventScroll: true });
    else startFocusNext();
  }, { once: true });
  openRepoNewDialog({ currentTarget: button });
}

function startSearchSoon() {
  clearTimeout(startPage.searchTimer);
  startPage.searchTimer = setTimeout(startSearch, 300);
}

/** Lists the GitHub account's repositories that match the search, to pick one. */
async function startSearch() {
  const search = $("#start-search");
  const status = $("#start-search-status");
  const list = $("#start-results");
  if (!search || !status || !list) return;
  const query = search.value.trim();
  const seq = ++startPage.searchSeq;
  status.textContent = "Searching…";
  try {
    const res = await api(`/api/start/repos?q=${encodeURIComponent(query)}`);
    if (seq !== startPage.searchSeq) return;
    list.replaceChildren(...res.repos.map((r) => el("li", {},
      el("button", {
        type: "button", class: "btn small link", "aria-label": `Use ${r.slug}`,
        onclick: () => {
          $("#start-repo").value = r.slug;
          clearRepoLinkError($("#start-repo-error"));
          $("#start-repo").focus();
        },
      }, r.slug),
      r.private ? el("span", { class: "muted small", text: " · private" }) : null,
      r.description ? el("span", { class: "muted small", text: ` · ${r.description}` }) : null)));
    const n = res.repos.length;
    status.textContent = n
      ? `${n} ${n === 1 ? "repository matches" : "repositories match"}${query ? ` “${query}”` : ""}; pick one to link.`
      : `None of your latest repositories matches “${query}”. Type its owner/repo above.`;
  } catch (err) {
    if (seq === startPage.searchSeq) status.textContent = err.message;
  }
}

/** Links the repository, or shares the folder, with its checks. */
async function startLink(button, error) {
  const { share } = startPage;
  const folder = startPage.kind === "folder";
  const repo = $("#start-repo").value.trim();
  const checks = $("#start-checks").value.split("\n");
  if (buttonBusy(button)) return;
  clearRepoLinkError(error);
  const seq = ++startPage.linkSeq;
  const restore = markBusy(button, folder ? "Sharing…" : "Cloning…");
  try {
    const res = folder
      ? await api("/api/start/folder", {
        method: "POST",
        body: JSON.stringify({ name: $("#start-name").value.trim(), path: $("#start-path").value.trim(), checks }),
      })
      : await api("/api/repos", {
        method: "POST",
        body: JSON.stringify({ repo, access: "workspace-write", checks }),
      });
    toast(folder ? `Shared as folder ${res.name}` : `Linked as folder ${res.name} (${res.branch})`);
    loadGithub().catch(() => {});
    if (share) {
      // With the accounts, the agent answers from its folders as they are now, not as last read.
      await loadWorkers(true).catch((err) => toast(err.message, "error"));
      if (startPage.share === share) await startShareLeave(share);
      return;
    }
    await startSettle();
    startFocusNext();
  } catch (err) {
    restore();
    if (folder) error.textContent = err.message;
    else if (seq === startPage.linkSeq && startPage.kind === "github" && $("#start-repo")?.value.trim() === repo) {
      // A live update may have drawn the step again meanwhile: use the nodes shown now.
      showRepoLinkError($("#start-repo-error"), err, $("#start-link"));
    }
  }
}

/** Step 3 with a folder but no checks anywhere: where to add them. */
function startChecksAction() {
  return el("div", { class: "start-action" },
    el("p", { class: "muted small", text: "Checks such as build=npm run build prove the work: a step's work counts only once they pass." }),
    el("div", { class: "start-buttons" },
      el("a", { class: "btn primary", href: "#settings/folders", text: "Add checks in Settings" })));
}

// ---------- 4. where work runs ----------

function startMachineAction(data) {
  const f = data.facts;
  const { connected, offline } = startWorkers();
  const error = el("p", { class: "form-error", id: "start-machine-error", role: "alert" });
  const here = el("button", {
    type: "button", class: f.here ? "btn" : "btn primary", id: "start-here",
    onclick: (e) => startChooseHere(!f.here, e.currentTarget, error),
  }, f.here ? "Stop running work here" : "Run work on this machine");
  const invite = el("button", { "data-icon": "invite", type: "button", class: "btn", id: "start-invite", onclick: (e) => startInvite(e.currentTarget) },
    "Invite a worker…");
  return el("div", { class: "start-action" },
    el("p", { class: "small" }, el("strong", { text: "This machine: " }), f.limits),
    connected.length
      ? el("p", { class: "small", id: "start-workers" }, el("strong", { text: "Workers: " }), ...wholeWords(connected.map((p) => p.name).join(", ")))
      : null,
    offline.length
      ? el("p", { class: "small", id: "start-offline" }, el("strong", { text: "Offline: " }),
        ...wholeWords(`${offline.join(", ")} (${offline.length === 1 ? "it runs" : "they run"} work once connected)`))
      : null,
    el("p", { class: "muted small", text: "A worker is another machine you invite: it joins with a code, sets up your folders and runs their checks." }),
    error,
    el("div", { class: "start-buttons" }, invite, here));
}

async function startChooseHere(here, button, error) {
  if (buttonBusy(button)) return;
  error.textContent = "";
  const restore = markBusy(button, "Saving…");
  try {
    startPage.data = await api("/api/start/machine", { method: "PUT", body: JSON.stringify({ here }) });
    startRender();
    if (here) startFocusNext();
    else $("#start-here")?.focus();
  } catch (err) {
    error.textContent = err.message;
    restore();
  }
}

/** Opens the existing invite (Settings › Workers), and comes back here once it closes. */
function startInvite(button) {
  $("#invite-dialog").addEventListener("close", async () => {
    await startSettle();
    (button.isConnected ? button : $("#start-invite"))?.focus({ preventScroll: true });
  }, { once: true });
  openInviteDialog();
}

// ---------- 5. what to build ----------

function startBuildAction(data) {
  const folder = data.facts.folders.find((f) => f.repo);
  if (!folder) return null;
  const error = el("p", { class: "form-error", id: "start-build-error", role: "alert" });
  const text = el("textarea", { id: "start-build-text", rows: "3", "aria-describedby": "start-build-hint" });
  const button = el("button", { type: "button", class: "btn primary", onclick: () => startBuild(text, folder.name, error) },
    "Open in Lead");
  return el("div", { class: "start-action" },
    el("label", { for: "start-build-text", text: `Describe it in your words (in ${folder.repo})` }),
    text,
    el("p", {
      class: "muted small", id: "start-build-hint",
      text: `Opens Lead on ${folder.name} with your text. Send it there, and the lead drafts the first plan.`,
    }),
    error,
    el("div", { class: "start-buttons" }, button));
}

/** Opens Lead on `folder` with the owner's text in its message box: nothing is sent yet. */
async function startBuild(textarea, folder, error) {
  const text = textarea.value.trim();
  error.textContent = "";
  if (!text) {
    error.textContent = "Say what you want to build first.";
    textarea.focus();
    return;
  }
  await loadGithub().catch(() => {});
  startPage.quiet = true;
  startPage.win.location.hash = "";
  startApply("", false);
  document.querySelector('[data-mode="develop"]')?.click();
  await loadDevelop();
  await developOpen(null);
  const select = $("#develop-folder");
  if ([...select.options].some((o) => o.value === folder)) select.value = folder;
  const input = $("#develop-input");
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.focus();
  toast("Your text is in Lead: Send asks the lead for the first plan");
}

// ---------- Set up more ----------
// Get started's second part: what this agent can do besides building, each capability set up
// or saying what it needs, read from the agent's own settings (what Settings shows), with a
// button to its guided steps. The steps lead through the capability's settings page and act on
// that page's own controls (a step clicks or focuses them), so its forms are never copied.

const START_GUIDE_POLL_MS = 2000;
const START_DOCS = "https://github.com/mcbelton/proofkin/blob/main/docs/";
/** The capability whose guided steps show (`id`), what they showed last, and why a step
 * couldn't act. */
const startGuide = { id: null, key: "", moreKey: "", error: "" };

/** The agent's own settings Set up more reads, each undefined (or null) until it has loaded or
 * when its script isn't on the page. */
function startMoreSnapshot() {
  const read = (f) => {
    try {
      return f();
    } catch {
      return undefined;
    }
  };
  return {
    me: state.me,
    schedules: state.schedules,
    workiq: read(() => workiq),
    standin: read(() => standinState.info),
    workers: read(() => (workerState.loaded ? workerState : undefined)),
    tunnel: read(() => tunnelState),
    reviews: read(() => peerReviews),
  };
}

/** Each capability: its settings page (`route`), what it does, its state from the snapshot
 * (null while its settings load; else whether it's set up, in words, and what it still needs),
 * and its guided steps. A step acts on a control of its page (`control`, clicked or focused,
 * or `run` with it) at `route` (the capability's unless it names its own), or links to the
 * docs (`href`); a done step has no action. */
const START_MORE = [
  {
    id: "workiq", name: "Work IQ and Microsoft 365", route: "#settings/workiq",
    what: "Microsoft 365 answers in chat, and work context for plans from your mail, meetings and chats.",
    state: ({ workiq: w }) => {
      if (!w) return null;
      if (w.not_used) return { done: false, detail: `${w.not_used[0].toUpperCase()}${w.not_used.slice(1)}`, needs: [] };
      if (w.signed_in) return { done: true, detail: w.own ? `Signed in: ${w.line}` : `Uses ${w.holder}'s account: ${w.line}`, needs: [] };
      if (!w.own) {
        return { done: false, detail: `Uses ${w.holder}'s Work IQ account, which isn't signed in`, needs: [`${w.holder}'s Work IQ sign-in`] };
      }
      return {
        done: false, detail: "Not signed in to Microsoft 365",
        needs: ["a sign-in with your Microsoft 365 account, through Microsoft's Work IQ CLI or your organization's own app"],
      };
    },
    steps: ({ workiq: w }) => [
      {
        text: "Sign in with your Microsoft 365 account, through Microsoft's Work IQ CLI or your organization's own app.",
        label: "Sign in…", control: '#workiq [data-action="sign-in"]', act: "click", done: Boolean(w?.signed_in),
      },
      { text: "Check the connection step by step: the last check is one real Work IQ call.", label: "Check", control: '#workiq [data-action="check"]', act: "click" },
      { text: "Choose how many Work IQ calls a day and a run may make.", label: "Budget…", control: '#workiq [data-action="budget"]', act: "click" },
    ],
  },
  {
    id: "standin", name: "Stand-in", route: "#settings/standin",
    what: "Answers questions from Teams and peers while you're away, from the topics you choose, and keeps what it can't answer for you.",
    state: ({ standin: i, workiq: w }) => {
      if (!i) return null;
      const topics = i.topics.map((t) => t.name);
      if (i.enabled && topics.length) {
        const now = i.active ? "answering now" : `not answering now: ${startList(i.inactive.map((why) => why.reason))}`;
        return { done: true, detail: `On, with the topics ${startList(topics)}; ${now}`, needs: [] };
      }
      const needs = [];
      if (w && !w.signed_in) needs.push("a Work IQ sign-in: it reads and answers your Teams chats through Work IQ");
      if (!topics.length) needs.push("a topic to answer from");
      if (!i.enabled) needs.push("turning it on");
      return { done: false, detail: i.enabled ? "On, with no topic to answer from" : "Off", needs };
    },
    steps: ({ standin: i, workiq: w }) => [
      {
        text: "Sign in to Work IQ: the stand-in reads and answers your Teams chats through it.",
        label: "Sign in…", route: "#settings/workiq", control: '#workiq [data-action="sign-in"]', act: "click", done: Boolean(w?.signed_in),
      },
      {
        text: "Set it up: its topics, when you count as away, and the label its replies carry.",
        label: "Set up…", control: "#standin-open", act: "click", done: Boolean(i?.topics.length),
      },
      { text: "Turn it on.", label: "Turn on", control: "#standin-toggle", act: "click", done: Boolean(i?.enabled) },
      { text: "Try a question as someone would ask it; nothing is kept.", label: "Try a question…", control: "#standin-try-open", act: "click" },
    ],
  },
  {
    id: "workers", name: "Digital workers", route: "#settings/workers",
    what: "Agents of yours that run on your sign-ins and take your tasks, each with its own allowlist and folders.",
    state: ({ workers: ws }) => {
      if (!ws) return null;
      if (!ws.canOwn) {
        return {
          done: false, needs: [],
          detail: ws.owner ? `This agent is a digital worker of ${ws.owner}: only its owner creates workers` : "This agent can't start digital workers",
        };
      }
      if (ws.list.length) return { done: true, detail: `Yours: ${startList(ws.list.map((w) => w.name))}`, needs: [] };
      return { done: false, detail: "None yet", needs: ["a worker of yours: its name, the provider it runs on and the folders it may use"] };
    },
    steps: ({ workers: ws }) => [
      {
        text: "Create a worker: its name, the provider it runs on and the folders it may use.",
        label: "New worker…", control: "#add-worker-btn", act: "click", done: Boolean(ws?.list.length),
      },
      { text: "Start it, and see it online in the list.", label: "Show the workers", control: "#worker-list", act: "focus" },
    ],
  },
  {
    id: "mcp", name: "MCP servers", route: "#settings/tools",
    what: "Tools your peers' tasks may use in your shared folders, run on this machine with your sign-ins.",
    state: ({ me }) => {
      if (!me) return null;
      const offered = (me.shares ?? []).flatMap((s) => (s.mcp ?? []).map((m) => `${m.name} in ${s.name}`));
      if (offered.length) return { done: true, detail: `Offered: ${startList(offered)}`, needs: [] };
      return {
        done: false, detail: "None offered",
        needs: me.serving ? ["an MCP server offered in a shared folder: from a template, an MCP configuration file or by hand"]
          : ["this agent serving peers: start it with --serve", "an MCP server offered in a shared folder"],
      };
    },
    steps: ({ me }) => [
      {
        text: "Open Plugins & tools at MCP servers, and offer one in a shared folder: from a template, an MCP configuration file or by hand.",
        label: "Open MCP servers", control: "#tools-open", run: () => openTools("mcp"),
        done: (me?.shares ?? []).some((s) => (s.mcp ?? []).length),
      },
      { text: "Each shared folder lists the MCP servers it offers.", label: "Show the folders", route: "#settings/folders", control: "#facts-shares", act: "focus" },
    ],
  },
  {
    id: "access", name: "Remote access", route: "#settings/access",
    what: "Opens this web UI from your other devices, such as your phone, through a private Dev Tunnel.",
    state: ({ tunnel: t, me }) => {
      if (!t || !me) return null;
      if (t.remote) return { done: true, detail: "This tab is open at another host; the tunnel is set up only on this computer", needs: [] };
      const info = t.info;
      if (info?.tunnel && info.hosted) return { done: true, detail: `${tunnelSummary()}, at ${info.tunnel.url}`, needs: [] };
      const hosts = me.ui_hosts ?? [];
      if (hosts.length && !info?.tunnel) return { done: true, detail: `The web UI also answers at ${startList(hosts)}`, needs: [] };
      if (t.loadError) return { done: false, detail: t.loadError, needs: [] };
      if (!info) return null;
      const needs = [];
      if (info.ready === "not-installed") needs.push("the devtunnel CLI, installed and signed in");
      else if (info.ready === "signed-out") needs.push("a sign-in to the devtunnel CLI");
      needs.push(info.tunnel ? "the tunnel started" : "a private tunnel, set up and started");
      return { done: false, detail: tunnelSummary(), needs };
    },
    steps: ({ tunnel: t }) => {
      const info = t?.info;
      return [
        {
          text: "Install the devtunnel CLI and sign in to it: its card shows the commands to copy. Proofkin never signs in for you.",
          label: "Show the commands", control: "#tunnel", act: "focus", done: info?.ready === "ready" || Boolean(info?.tunnel),
        },
        { text: "Set up a private tunnel to this web UI.", label: "Set up", control: '#tunnel [data-tunnel-action="setup"]', act: "click", done: Boolean(info?.tunnel) },
        {
          text: "Start it: it's checked end to end, and its address opens this web UI.",
          label: "Start", control: '#tunnel [data-tunnel-action="start"]', act: "click", done: Boolean(info?.hosted),
        },
      ];
    },
  },
  {
    id: "approvals", name: "Peer approvals", route: "#settings/agent/pull-request-reviews",
    what: "This agent reviews your peers' pull requests with its own GitHub account, and approves them as you choose: asking you each time, or automatically on your conditions.",
    state: ({ reviews: r }) => {
      if (!r) return null;
      const approving = r.offers.filter(peerApprovesSomeone);
      if (approving.length) return { done: true, detail: approving.map((o) => `${o.repo}: ${peerApproveText(o)}`).join("; "), needs: [] };
      const needs = [];
      if (!r.serving) needs.push("this agent serving peers: start it with --serve");
      if (!r.login) needs.push("a GitHub sign-in, to post its reviews");
      if (!r.peers?.length) needs.push("a peer on the allowlist to review for");
      needs.push("a repository it reviews, with Approve chosen");
      const reviewing = r.offers.map((o) => o.repo);
      return { done: false, detail: reviewing.length ? `Reviews ${startList(reviewing)} without approving` : "Off", needs };
    },
    steps: ({ reviews: r }) => [
      {
        text: "Add the peer to your allowlist.", label: "Add peer…", route: "#settings/peers", control: "#add-peer-btn", act: "click",
        done: Boolean(r?.peers?.length),
      },
      {
        text: "Under Pull request reviews, choose linked folders, enter owner/repo for the diff only, or edit an existing review.",
        label: "Go to Repository", control: "#peer-reviews-repo", act: "focus",
      },
      { text: "Choose the peers it reviews for.", label: "Go to Review for", control: "#peer-reviews-peers input", act: "focus" },
      {
        text: "Under Approve, choose Ask me to approve each pull request, or Approve automatically when every condition holds, with its limits.",
        label: "Go to Approve", control: "#peer-reviews-approve", act: "focus", done: (r?.offers ?? []).some(peerApprovesSomeone),
      },
      { text: "Save it: Review pull requests.", label: "Go to Review pull requests", control: "#peer-reviews-save", act: "focus" },
    ],
  },
  {
    id: "schedules", name: "Schedules", route: "",
    what: "Plans this agent runs on its own at set times while it runs, such as every weekday at 09:00, each run kept as evidence.",
    state: ({ schedules: list }) => {
      if (!list) return null;
      const on = list.filter((s) => s.enabled);
      if (on.length) return { done: true, detail: on.map((s) => `${s.name} (${describeWhen(s.when_parts, s.when)})`).join("; "), needs: [] };
      if (list.length) return { done: false, detail: `All paused: ${startList(list.map((s) => s.name))}`, needs: ["one resumed, or a new one"] };
      return { done: false, detail: "None yet", needs: ["a plan, written or picked in Plan mode", "when it runs"] };
    },
    steps: ({ schedules: list }) => [
      { text: "Choose Plan mode, and write a plan or start from a playbook.", label: "Plan mode", control: '#composer [data-mode="plan"]', act: "click" },
      { text: "Press Schedule… and say when it runs.", label: "Schedule…", control: "#schedule-open", act: "click", done: Boolean(list?.length) },
      { text: "Your schedules list under Schedules: run one now, pause, edit or delete it.", label: "Show the schedules", control: "#schedules-h", act: "focus" },
    ],
  },
  {
    id: "conventions", name: "Plan conventions", route: "#settings/folders",
    what: "How plans for a repository are written: the squad its steps run on, their checks, waits and size. They live in the repository, in .proofkin/plan-conventions.md; the plan drafter applies them and the plan check warns where a plan departs from them.",
    state: ({ me }) => {
      if (!me) return null;
      const linked = (me.shares ?? []).filter((s) => s.plan_conventions);
      const kept = linked.filter((s) => s.plan_conventions.kept);
      if (kept.length) {
        const skipped = kept.flatMap((s) => (s.plan_conventions.skipped ?? []).map((why) => `in ${s.name}'s, ${why}`));
        return { done: true, detail: [`Kept by ${startList(kept.map((s) => s.name))}`, ...skipped].join("; "), needs: [] };
      }
      if (!linked.length) return { done: false, detail: "No linked repository", needs: ["a linked repository", ".proofkin/plan-conventions.md in it"] };
      const left = linked.filter((s) => s.plan_conventions.error);
      if (left.length) {
        return {
          done: false, needs: ["the file fixed, by pull request"],
          detail: left.map((s) => `${s.name}'s .proofkin/plan-conventions.md is left out: ${s.plan_conventions.error}`).join("; "),
        };
      }
      return { done: false, detail: `None in ${startList(linked.map((s) => s.name))}`, needs: [".proofkin/plan-conventions.md in the repository, by pull request"] };
    },
    steps: ({ me }) => {
      const linked = (me?.shares ?? []).filter((s) => s.plan_conventions);
      return [
        {
          text: "Link the repository: the plan drafter reads its conventions from its clone here.",
          label: "Link repo…", route: "#settings/github", control: "#link-repo-btn", act: "click", done: linked.length > 0,
        },
        {
          text: "Write .proofkin/plan-conventions.md in the repository and merge it: front matter with squad, checks, verify, wait, shared or steps, then your own words.",
          label: "How to write it", href: `${START_DOCS}plan-conventions.md`, done: linked.some((s) => s.plan_conventions.kept),
        },
        {
          text: "Each linked folder says whether its repository keeps them, and why its file or any key of it is left out.",
          label: "Show the folders", control: "#facts-shares", act: "focus",
        },
      ];
    },
  },
];

/** Draws Set up more when what it says changed. */
function startMoreRender() {
  const list = $("#start-more");
  if (!list) return;
  const snapshot = startMoreSnapshot();
  const items = START_MORE.map((cap) => [cap, cap.state(snapshot)]);
  const key = JSON.stringify(items.map(([cap, now]) => [cap.id, now]));
  if (key === startGuide.moreKey) return;
  startGuide.moreKey = key;
  const focused = list.contains(document.activeElement) ? document.activeElement.id : "";
  list.replaceChildren(...items.map(([cap, now]) => startMoreNode(cap, now)));
  if (focused) document.getElementById(focused)?.focus();
  const known = items.filter(([, now]) => now);
  const done = known.filter(([, now]) => now.done).length;
  $("#start-more-summary").textContent = known.length < items.length
    ? `${done} of ${items.length} set up so far; reading the rest of this agent's settings…`
    : `${done} of ${items.length} set up.`;
}

/** A capability: whether it's set up and what it needs, with the button to its guided steps. */
function startMoreNode(cap, now) {
  const id = `start-more-${cap.id}`;
  const done = Boolean(now?.done);
  const verb = done ? "Change" : "Set up";
  return el("li", { class: "start-step start-more-item", "data-done": now ? String(done) : "unknown", "aria-labelledby": `${id}-h` },
    el("span", { class: "step-mark", "aria-hidden": "true", text: done ? "✓" : "•" }),
    el("div", { class: "start-step-body" },
      el("h3", { id: `${id}-h`, text: cap.name }),
      el("p", { class: "muted small", text: cap.what }),
      el("p", { class: "start-status", id: `${id}-status` },
        ...(now ? [el("strong", { text: done ? "Set up: " : "Not set up: " }), ...wholeWords(now.detail)] : ["Reading its settings…"])),
      now && !done && now.needs.length
        ? el("p", { class: "small", id: `${id}-needs` }, el("strong", { text: "Needs: " }), ...wholeWords(startList(now.needs)))
        : null,
      el("div", { class: "start-buttons" },
        el("button", {
          type: "button", class: "btn", id: `${id}-open`, "aria-label": `${verb} ${cap.name}`,
          title: "Its guided steps, on its settings page", onclick: () => startGuideOpen(cap.id),
        }, verb))));
}

/** Where the page is: its address, "" for the main page. */
function startGuideHere() {
  const hash = startPage.win?.location.hash ?? "";
  return hash === "#" ? "" : hash;
}

/** Goes to `route` unless the page is there, and resolves once the page followed it (its
 * hashchange handled, Settings' own too, which moves focus to the section it shows). */
function startGuideGo(route) {
  const win = startPage.win;
  if (!win || startGuideHere() === route) return Promise.resolve();
  const moved = new Promise((resolve) => win.addEventListener("hashchange", () => resolve(), { once: true }));
  win.location.hash = route;
  return moved;
}

/** Whether step `step` can act now: its control is on the page and enabled, and shown unless
 * the step goes to another page first, which shows it. */
function startGuideReady(cap, step) {
  if (step.href) return true;
  const target = document.querySelector(step.control);
  if (!target || target.disabled) return false;
  return startGuideHere() !== (step.route ?? cap.route) || !target.closest("[hidden]");
}

/** Opens capability `id`'s guided steps on its settings page, with focus on them. */
async function startGuideOpen(id) {
  const cap = START_MORE.find((c) => c.id === id);
  startGuide.id = id;
  startGuide.key = "";
  startGuide.error = "";
  await startGuideGo(cap.route);
  startGuideRender();
  $("#setup-guide-h")?.focus();
}

/** Closes the guided steps; focus goes to the page under them when it was in them. */
function startGuideClose(focus = true) {
  const box = $("#setup-guide");
  const had = Boolean(box?.contains(document.activeElement));
  startGuide.id = null;
  startGuide.key = "";
  startGuide.error = "";
  if (!box) return;
  box.hidden = true;
  box.replaceChildren();
  if (focus && had) {
    (document.querySelector("#settings:not([hidden]) .settings-section:not([hidden]) h2") ?? $("#composer-input"))?.focus();
  }
}

/** Draws the guided steps of the capability open, when what they say changed (or `force`). */
function startGuideRender(force = false) {
  const box = $("#setup-guide");
  const cap = START_MORE.find((c) => c.id === startGuide.id);
  if (!box || !cap) return;
  box.hidden = startPage.open;
  if (startPage.open) return;
  const snapshot = startMoreSnapshot();
  const now = cap.state(snapshot);
  const steps = cap.steps(snapshot).map((step) => ({ ...step, ready: startGuideReady(cap, step) }));
  const key = JSON.stringify([cap.id, now, steps, startGuide.error, startGuideHere()]);
  if (!force && key === startGuide.key) return;
  startGuide.key = key;
  const focused = box.contains(document.activeElement) ? document.activeElement.id : "";
  box.replaceChildren(
    el("div", { class: "setup-guide-top" },
      el("h2", { id: "setup-guide-h", tabindex: "-1", text: `Set up ${cap.name}` }),
      el("div", { class: "setup-guide-actions" },
        el("a", { class: "btn small", id: "setup-guide-back", href: "#start", text: "Back to Get started" }),
        el("button", { "data-icon": "close", type: "button", class: "btn small", id: "setup-guide-close", onclick: () => startGuideClose() }, "Close"))),
    el("p", { class: "small", id: "setup-guide-status" },
      ...(now ? [el("strong", { text: now.done ? "Set up: " : "Not set up: " }), ...wholeWords(now.detail)] : ["Reading its settings…"]),
      now && !now.done && now.needs.length ? `; it needs ${startList(now.needs)}` : ""),
    el("ol", { class: "setup-guide-steps", id: "setup-guide-steps" },
      ...steps.map((step, i) => startGuideStepNode(cap, step, i + 1))),
    el("p", { class: "form-error", id: "setup-guide-error", role: "alert", text: startGuide.error }));
  if (focused) document.getElementById(focused)?.focus();
}

/** A guided step: what to do, done or with its action. */
function startGuideStepNode(cap, step, n) {
  const id = `setup-guide-${cap.id}-${n}`;
  let action = null;
  if (step.done) action = null;
  else if (step.href) action = externalLink(step.href, step.label, step.label, { class: "btn small", id: `${id}-go` });
  else {
    action = el("button", {
      type: "button", class: "btn small", id: `${id}-go`, disabled: !step.ready, "aria-describedby": `${id}-text`,
      onclick: () => startGuideAct(cap, step),
    }, step.label);
  }
  return el("li", { class: "setup-guide-step", "data-done": String(Boolean(step.done)) },
    el("span", { class: "step-mark", "aria-hidden": "true", text: step.done ? "✓" : String(n) }),
    el("p", { class: "small", id: `${id}-text` }, step.done ? el("strong", { text: "Done: " }) : null, step.text),
    action);
}

/** Does step `step` on its settings page: goes there, then clicks or focuses its control. */
async function startGuideAct(cap, step) {
  startGuide.error = "";
  await startGuideGo(step.route ?? cap.route);
  const target = document.querySelector(step.control);
  if (!target || target.disabled || target.closest("[hidden]")) {
    startGuide.error = `${step.label} isn't on its page now: do the steps before it first.`;
    startGuideRender(true);
    return;
  }
  target.scrollIntoView?.({ block: "center" });
  if (step.run) step.run();
  else if (step.act === "click") target.click();
  else {
    if (!target.matches("a[href], button, input, select, textarea, [tabindex]")) target.setAttribute("tabindex", "-1");
    target.focus();
  }
  startGuideRender();
}

// ---------- the page ----------

/** Opens or closes the page as the address says (`#start`), moving focus to its title, or back
 * to Get started at the top once it closes. */
function startApply(hash, focus = true) {
  const open = startRoute(hash);
  const was = startPage.open;
  startPage.open = open;
  const page = $("#start");
  const opener = $("#start-open");
  page.hidden = !open;
  // Set up more draws the agent's settings: they are read as it first shows (#3182).
  if (open && typeof readsShown === "function") readsShown();
  const main = document.querySelector(".layout");
  if (open && main) main.hidden = true;
  // Settings shows the main page again on its own, and the Inbox's page (#3523) hides it:
  // leaving for either leaves it to them.
  else if (was && main && !hash.startsWith("#settings") && !/^#inbox(?:[/?]|$)/.test(hash)) main.hidden = false;
  if (open) opener.setAttribute("aria-current", "page");
  else opener.removeAttribute("aria-current");
  // Only the page, shown, reads the steps (startLoad below, then its poll and live events).
  if (!open) startStop();
  if (!open && startPage.share) {
    startPage.kind = startPage.share.kind;
    startPage.share = null;
    $("#start-steps").replaceChildren();
  }
  if (open) {
    // Back from a capability's guided steps: they close, and focus goes back to its button.
    const back = startGuide.id;
    startGuideClose(false);
    // Opened to share a folder, its steps weren't begun.
    if (!startPage.share) localStorage.setItem(START_KEY, "begun");
    startPage.key = "";
    startGuide.moreKey = "";
    startRender();
    if (!was) startLoad();
    if (focus && !startPage.share?.shown) ((back && document.getElementById(`start-more-${back}-open`)) || $("#start-title")).focus();
  } else {
    startGuideRender();
  }
  if (!open && was) {
    startRender();
    if (focus && !startPage.quiet && (page.contains(document.activeElement) || document.activeElement === document.body)) {
      (opener.hidden ? $("#composer-input") : opener)?.focus();
    }
  }
  startPage.quiet = false;
}

/** Set up more, or the guided steps shown, follow the settings as they load and change. */
function startMoreTick() {
  if (startPage.open) startMoreRender();
  else startGuideRender();
}

/** Wires the page to the address (`win`: the window). */
function initStart(win) {
  startPage.win = win;
  win.setInterval?.(startMoreTick, START_GUIDE_POLL_MS);
  // A view change reads nothing from the agent: Get started at the top shows from the steps
  // last read, and the page reads them again as it opens.
  win.addEventListener("hashchange", () => startApply(win.location.hash));
  win.document?.addEventListener?.("visibilitychange", startVisibility);
  startApply(win.location.hash, false);
  startFirstLoad(win);
}

/** Loads the steps once the tab is signed in, and opens the page by itself for an agent with no
 * linked repository or shared folder when the address asks for nothing else. Until the agent has
 * worked the steps out it asks again, one try waiting at a time, and none while the tab is
 * hidden: shown again, it asks at once (see startVisibility). While the agent works them out, it
 * asks again as its `start` event says they are (#3182), or after START_RETRY_MS if the event
 * came before the page's stream opened. */
async function startFirstLoad(win) {
  if (startPage.firstLoaded) return;
  const answer = await startLoad();
  if (startPage.firstLoaded) return;
  if (!startPage.data) {
    if (authLost || startPage.firstTimer !== null || startPage.firstWaiting) return;
    if (win.document?.visibilityState === "hidden") {
      startPage.firstWaiting = true;
      return;
    }
    // No steps worked out yet: asked again soon. A failed request, or one the agent's event
    // will say is worked out, waits longer.
    startPage.firstTimer = win.setTimeout(() => {
      startPage.firstTimer = null;
      startFirstLoad(win);
    }, answer && !answer.state_refreshing ? START_SETTLE_MS : START_RETRY_MS);
    return;
  }
  startPage.firstLoaded = true;
  startPage.firstWaiting = false;
  if (startPage.firstTimer !== null) win.clearTimeout?.(startPage.firstTimer);
  startPage.firstTimer = null;
  if (startPage.data.show && !startPage.open && !win.location.hash) win.location.hash = "#start";
}

if (typeof window !== "undefined" && document.getElementById("start")) initStart(window);
