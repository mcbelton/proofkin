// Get started (#start; issue #1151): one page of steps from a model sign-in to the first plan on
// the owner's repository, each done or saying what's missing, with its action in place. It opens
// by itself while the agent has no linked repository or shared folder, can be left and resumed
// (Get started at the top, until its steps are done), and signs in, links or chooses nothing
// until the owner clicks. The steps come from the agent (GET /api/start, src/start.rs).
"use strict";

const START_KEY = "proofkin-start";
const START_POLL_MS = 5000;
/** Step 3's button, by what to work on. */
const START_REPO_BUTTONS = { github: "Link repository", folder: "Share folder", new: "New repository…" };
const startPage = {
  data: null, key: "", open: false, timer: null, win: null, quiet: false,
  kind: "github", searchSeq: 0, searchTimer: null,
};

/** Whether the address opens the page. */
function startRoute(hash) {
  return hash === "#start";
}

/** Asks the agent for the steps again and shows them. */
async function startLoad() {
  try {
    startPage.data = await api("/api/start");
    $("#start-error").textContent = "";
  } catch (err) {
    if (startPage.open) $("#start-error").textContent = err.message;
    return;
  }
  startRender();
}

/** Shows Get started at the top while it shows by itself or was begun and has steps to do, and
 * draws the steps when they changed (keeping what the owner typed and where focus was). */
function startRender() {
  const data = startPage.data;
  if (!data) return;
  if (data.steps.every((s) => s.done)) localStorage.removeItem(START_KEY);
  const begun = localStorage.getItem(START_KEY) === "begun";
  $("#start-open").hidden = !(data.show || begun || startPage.open);
  if (!startPage.open) return;
  const key = JSON.stringify([data.steps, data.facts, data.accounts.map((a) => [a.login, a.host, a.active])]);
  if (key === startPage.key) return;
  startPage.key = key;
  const list = $("#start-steps");
  const typed = [...list.querySelectorAll("input:not([type=radio]), textarea, select")]
    .filter((f) => f.id).map((f) => [f.id, f.value]);
  const focused = list.contains(document.activeElement) ? document.activeElement.id : "";
  list.replaceChildren(...data.steps.map((step, i) => startStepNode(step, i + 1, data)));
  for (const [id, value] of typed) {
    const field = document.getElementById(id);
    if (!field || !list.contains(field)) continue;
    if (field.tagName !== "SELECT" || [...field.options].some((o) => o.value === value)) field.value = value;
  }
  if (focused) document.getElementById(focused)?.focus();
  const left = data.steps.filter((s) => !s.done).length;
  $("#start-summary").textContent = left
    ? `${data.steps.length - left} of ${data.steps.length} steps done.`
    : "All steps done: the lead drafts your plans in Develop.";
}

function startStepNode(step, n, data) {
  const id = `start-${step.id}`;
  return el("li", { class: "start-step", "data-done": String(step.done), "aria-labelledby": `${id}-h` },
    el("span", { class: "step-mark", "aria-hidden": "true", text: step.done ? "✓" : String(n) }),
    el("div", { class: "start-step-body" },
      el("h2", { id: `${id}-h`, tabindex: "-1", text: `${n}. ${step.title}` }),
      el("p", { class: "muted small", text: step.why }),
      el("p", { class: "start-status" }, el("strong", { text: step.done ? "Done: " : "Missing: " }), step.detail),
      startAction(step, data)));
}

/** The step's action in place: none once done, but where work runs and what to build. */
function startAction(step, data) {
  if (step.id === "provider") return step.done ? null : startProviderAction(data);
  if (step.id === "github") return step.done ? null : startGithubAction(data);
  if (step.id === "repository") return step.done ? null : startRepoAction(data);
  if (step.id === "machines") return startMachineAction(data);
  if (step.id === "build") return startBuildAction(data);
  return null;
}

/** Moves focus to the first step still to do, once one was done. */
function startFocusNext() {
  const next = startPage.data?.steps.find((s) => !s.done);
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
  const button = el("button", { type: "button", class: "btn primary", onclick: (e) => startSignInCopilot(pick, e.currentTarget, error) },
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
  error.textContent = "";
  button.disabled = true;
  button.textContent = "Signing in…";
  try {
    const res = await api("/api/sign-in/copilot", { method: "POST", body: JSON.stringify({ user, host }) });
    toast(`Signed in to Copilot as ${res.account}`);
    await startLoad();
    startFocusNext();
  } catch (err) {
    error.textContent = err.message;
    button.disabled = false;
    button.textContent = "Sign in to Copilot";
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
    await startLoad();
    if (button.isConnected) button.focus();
    else startFocusNext();
  }, { once: true });
  openGithubLogin();
}

async function startGrant(scopes, button, error) {
  const label = button.textContent;
  error.textContent = "";
  button.disabled = true;
  button.textContent = "Asking GitHub…";
  try {
    const res = await api("/api/github/grant", { method: "POST", body: JSON.stringify({ scopes }) });
    showGhFlow(res.flow);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    button.disabled = false;
    button.textContent = label;
  }
}

// ---------- 3. a repository ----------

function startRepoAction(data) {
  const signedIn = Boolean(data.facts.github);
  const kind = startPage.kind;
  const github = el("div", { class: "start-fields", id: "start-repo-fields", hidden: kind !== "github" },
    el("label", { for: "start-repo", text: "Repository" }),
    el("input", {
      type: "text", id: "start-repo", placeholder: "owner/repo", spellcheck: "false", autocapitalize: "off",
      autocomplete: "off", "aria-describedby": "start-repo-hint",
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
    el("label", { for: "start-path", text: "Folder on this machine" }),
    el("input", { type: "text", id: "start-path", spellcheck: "false", autocomplete: "off", "aria-describedby": "start-path-hint" }),
    el("p", { class: "muted small", id: "start-path-hint", text: "Its full path. Tasks may edit its files; peers get it only if you grant it to them." }),
    el("label", { for: "start-name", text: "Name peers use" }),
    el("input", { type: "text", id: "start-name", spellcheck: "false", autocomplete: "off", "aria-describedby": "start-name-hint" }),
    el("p", { class: "muted small", id: "start-name-hint", text: "Letters, digits, - and _, such as web-app." }));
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
  const error = el("p", { class: "form-error", id: "start-repo-error", role: "alert" });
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
        error.textContent = "";
      },
    }),
    el("span", { text }));
  return el("div", { class: "start-action" },
    el("fieldset", { class: "start-kind" },
      el("legend", { text: "What to work on" }),
      choice("github", "One of your GitHub repositories"),
      choice("folder", "A folder on this machine"),
      choice("new", "A new GitHub repository")),
    github,
    local,
    fresh,
    ...checks,
    error,
    el("div", { class: "start-buttons" }, button));
}

/** Opens New repository (#1155) and shows the steps again once it closes, unless the owner
 * went on from it to Develop or New from an idea. */
function startNewRepo(button) {
  $("#repo-new-dialog").addEventListener("close", async () => {
    if (!startRoute(startPage.win.location.hash)) return;
    await startLoad();
    if (!startRoute(startPage.win.location.hash)) return;
    if (button.isConnected) button.focus();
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
  const folder = startPage.kind === "folder";
  const checks = $("#start-checks").value.split("\n");
  error.textContent = "";
  button.disabled = true;
  button.textContent = folder ? "Sharing…" : "Cloning…";
  try {
    const res = folder
      ? await api("/api/start/folder", {
        method: "POST",
        body: JSON.stringify({ name: $("#start-name").value.trim(), path: $("#start-path").value.trim(), checks }),
      })
      : await api("/api/repos", {
        method: "POST",
        body: JSON.stringify({ repo: $("#start-repo").value.trim(), access: "workspace-write", checks }),
      });
    toast(folder ? `Shared as folder ${res.name}` : `Linked as folder ${res.name} (${res.branch})`);
    loadGithub().catch(() => {});
    await startLoad();
    startFocusNext();
  } catch (err) {
    error.textContent = err.message;
    button.disabled = false;
    button.textContent = folder ? "Share folder" : "Link repository";
  }
}

// ---------- 4. where work runs ----------

function startMachineAction(data) {
  const f = data.facts;
  const error = el("p", { class: "form-error", id: "start-machine-error", role: "alert" });
  const here = el("button", {
    type: "button", class: f.here ? "btn" : "btn primary", id: "start-here",
    onclick: (e) => startChooseHere(!f.here, e.currentTarget, error),
  }, f.here ? "Stop running work here" : "Run work on this machine");
  const invite = el("button", { type: "button", class: "btn", id: "start-invite", onclick: (e) => startInvite(e.currentTarget) },
    "Invite a worker…");
  return el("div", { class: "start-action" },
    el("p", { class: "small" }, el("strong", { text: "This machine: " }), f.limits),
    f.workers.length ? el("p", { class: "small" }, el("strong", { text: "Workers: " }), f.workers.join(", ")) : null,
    el("p", { class: "muted small", text: "A worker is another machine you invite: it joins with a code, sets up your folders and runs their checks." }),
    error,
    el("div", { class: "start-buttons" }, invite, here));
}

async function startChooseHere(here, button, error) {
  error.textContent = "";
  button.disabled = true;
  button.textContent = "Saving…";
  try {
    startPage.data = await api("/api/start/machine", { method: "PUT", body: JSON.stringify({ here }) });
    startRender();
    if (here) startFocusNext();
    else $("#start-here")?.focus();
  } catch (err) {
    error.textContent = err.message;
    button.disabled = false;
    button.textContent = here ? "Run work on this machine" : "Stop running work here";
  }
}

/** Opens the existing invite (Settings › Workers), and comes back here once it closes. */
function startInvite(button) {
  $("#invite-dialog").addEventListener("close", async () => {
    await startLoad();
    (button.isConnected ? button : $("#start-invite"))?.focus();
  }, { once: true });
  $("#invite-open").click();
}

// ---------- 5. what to build ----------

function startBuildAction(data) {
  const folder = data.facts.folders.find((f) => f.repo);
  if (!folder) return null;
  const error = el("p", { class: "form-error", id: "start-build-error", role: "alert" });
  const text = el("textarea", { id: "start-build-text", rows: "3", "aria-describedby": "start-build-hint" });
  const button = el("button", { type: "button", class: "btn primary", onclick: () => startBuild(text, folder.name, error) },
    "Open in Develop");
  return el("div", { class: "start-action" },
    el("label", { for: "start-build-text", text: `Describe it in your words (in ${folder.repo})` }),
    text,
    el("p", {
      class: "muted small", id: "start-build-hint",
      text: `Opens Develop on ${folder.name} with your text. Send it there, and the lead drafts the first plan.`,
    }),
    error,
    el("div", { class: "start-buttons" }, button));
}

/** Opens Develop on `folder` with the owner's text in its message box: nothing is sent yet. */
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
  toast("Your text is in Develop: Send asks the lead for the first plan");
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
  const main = document.querySelector(".layout");
  if (open && main) main.hidden = true;
  // Settings shows the main page again on its own; leaving for it keeps it hidden.
  else if (was && main && !hash.startsWith("#settings")) main.hidden = false;
  if (open) opener.setAttribute("aria-current", "page");
  else opener.removeAttribute("aria-current");
  const win = startPage.win;
  if (open && startPage.timer === null && win?.setInterval) {
    startPage.timer = win.setInterval(startLoad, START_POLL_MS);
  } else if (!open && startPage.timer !== null) {
    win?.clearInterval?.(startPage.timer);
    startPage.timer = null;
  }
  if (open) {
    localStorage.setItem(START_KEY, "begun");
    startPage.key = "";
    startRender();
    if (!was) startLoad();
    if (focus) $("#start-title").focus();
  } else if (was) {
    startRender();
    if (focus && !startPage.quiet && (page.contains(document.activeElement) || document.activeElement === document.body)) {
      (opener.hidden ? $("#composer-input") : opener)?.focus();
    }
  }
  startPage.quiet = false;
}

/** Wires the page to the address (`win`: the window). */
function initStart(win) {
  startPage.win = win;
  win.addEventListener("hashchange", () => {
    startApply(win.location.hash);
    // Settings may have linked a repository: Get started at the top follows.
    if (!startPage.open) startLoad();
  });
  startApply(win.location.hash, false);
  startFirstLoad(win);
}

/** Loads the steps once the tab is signed in, and opens the page by itself for an agent with no
 * linked repository or shared folder when the address asks for nothing else. */
async function startFirstLoad(win) {
  await startLoad();
  if (!startPage.data) {
    if (!authLost) win.setTimeout(() => startFirstLoad(win), START_POLL_MS);
    return;
  }
  if (startPage.data.show && !startPage.open && !win.location.hash) win.location.hash = "#start";
}

if (typeof window !== "undefined" && document.getElementById("start")) initStart(window);
