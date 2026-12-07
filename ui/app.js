// Proofkin web UI. Plain JS, no build step. All peer-provided text is rendered
// with textContent (never innerHTML), so chat and task output can't inject markup.
"use strict";

function $(sel) {
  return document.querySelector(sel);
}

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

function icon(paths) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  for (const d of paths) {
    const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    p.setAttribute("d", d);
    svg.append(p);
  }
  return svg;
}
const ICONS = {
  trash: ["M4 7h16", "M10 11v6M14 11v6", "M6 7l1 13h10l1-13", "M9 7V4h6v3"],
  copy: ["M9 9h11v11H9z", "M5 15V5a2 2 0 0 1 2-2h10"],
  stop: ["M6 6h12v12H6z"],
  peers: ["M8 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6z", "M16 11a3 3 0 1 0 0-6", "M2 20a6 6 0 0 1 12 0", "M15 14a6 6 0 0 1 7 6"],
  expand: ["M15 3h6v6", "M9 21H3v-6", "M21 3l-7 7", "M3 21l7-7"],
  download: ["M12 4v12", "M7 11l5 5 5-5", "M5 20h14"],
};

// ---------- theme ----------
const THEME_KEY = "p2pagents-theme";
const media = window.matchMedia("(prefers-color-scheme: dark)");
function themeChoice() {
  const saved = localStorage.getItem(THEME_KEY);
  return ["light", "dark", "system"].includes(saved) ? saved : "system";
}
function applyTheme() {
  const choice = themeChoice();
  const effective = choice === "system" ? (media.matches ? "dark" : "light") : choice;
  document.documentElement.dataset.theme = effective;
  $("#theme-color")?.setAttribute("content", effective === "dark" ? "#0d1016" : "#f5f6f8");
  for (const btn of document.querySelectorAll("[data-theme-choice]")) {
    const on = btn.dataset.themeChoice === choice;
    btn.setAttribute("aria-checked", String(on));
    btn.tabIndex = on ? 0 : -1;
  }
}
media.addEventListener("change", applyTheme);

// ---------- dialogs ----------
/// Asks before something is lost, in the page (never window.confirm). Resolves
/// true when confirmed. `body` says what is lost and what stays.
function confirmDialog({ title, body, confirm = "Confirm", danger = false, focusFallback }) {
  const dialog = $("#confirm-dialog");
  const opener = document.activeElement;
  $("#confirm-h").textContent = title;
  $("#confirm-body").textContent = body;
  const ok = $("#confirm-ok");
  ok.textContent = confirm;
  ok.classList.toggle("danger-fill", danger);
  ok.classList.toggle("primary", !danger);
  dialog.returnValue = "";
  return new Promise((resolve) => {
    dialog.addEventListener("close", () => {
      resolve(dialog.returnValue === "ok");
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
      else focusFallback?.()?.focus();
    }, { once: true });
    dialog.showModal();
    (danger ? $("#confirm-cancel") : ok).focus();
  });
}

/// A dialog closes on a backdrop click only while nothing was typed in it, so a
/// stray click never discards input. Escape and Cancel always close it (not every
/// browser closes a modal dialog on Escape by itself).
function guardDialog(dialog) {
  let dirty = false;
  dialog.addEventListener("input", () => { dirty = true; });
  dialog.addEventListener("close", () => { dirty = false; });
  dialog.addEventListener("click", (e) => {
    if (e.target === dialog && !dirty) dialog.close();
  });
  dialog.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !e.defaultPrevented) {
      e.preventDefault();
      dialog.close();
    }
  });
}

// Radio groups: click and arrow keys (WAI-ARIA radiogroup pattern).
function radioGroup(container, onSelect) {
  const buttons = () => [...container.querySelectorAll('[role="radio"]')];
  container.addEventListener("click", (e) => {
    const btn = e.target.closest('[role="radio"]');
    if (btn) onSelect(btn, false);
  });
  container.addEventListener("keydown", (e) => {
    const keys = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };
    if (!(e.key in keys)) return;
    e.preventDefault();
    const list = buttons();
    const i = list.indexOf(document.activeElement);
    const next = list[(i + keys[e.key] + list.length) % list.length];
    next.focus();
    onSelect(next, true);
  });
}

// Markdown rendering (renderMarkdown, inlineMd) lives in ui/markdown.js.

// ---------- API ----------
let token = sessionStorage.getItem(UI_SESSION_KEY) || "";
function takeHashToken() {
  const link = new URLSearchParams(location.hash.slice(1)).get("t");
  if (link) history.replaceState(null, "", location.pathname);
  return link;
}
// At an allowed host that isn't this computer, tabs sign in with GitHub (GET /api/sign-in):
// the agent's link opens nothing there.
let githubHere = false;
// The GitHub sign-in waiting for its code to be entered at GitHub: { flow, timer }, or null.
let githubFlow = null;
async function signInMethod() {
  if (location.hostname === "127.0.0.1" || location.hostname === "localhost") return { github: false };
  try {
    const res = await fetch("/api/sign-in", { redirect: "error" });
    return res.ok ? await res.json() : { github: false };
  } catch {
    return { github: false };
  }
}
// A link the page opened with (or an older page's, in its old storage key) is exchanged for a
// session at once. Calls made meanwhile wait for it (see api) instead of failing, and an expired
// link ends the session before they go on. At an allowed host where tabs sign in with GitHub a
// link opens nothing: a tab without a session shows the GitHub sign-in instead.
const signIn = (() => {
  const link = takeHashToken() || sessionStorage.getItem("p2pagents-token");
  sessionStorage.removeItem("p2pagents-token");
  return signInMethod().then((method) => {
    if (method.github) {
      showGithubSignIn(method.error);
      return null;
    }
    if (!link) return null;
    return exchangeLink(link).then((session) => {
      token = session;
      return null;
    }, (err) => {
      if (!token && err.status === 401) showAuthError();
      return err;
    });
  });
})();

// Opening a new link in this tab changes only the hash.
window.addEventListener("hashchange", async () => {
  const link = takeHashToken();
  if (!link) return;
  try {
    await exchangeLink(link);
    location.replace(location.pathname);
  } catch (err) {
    if (!token && err.status === 401) showAuthError();
    if (authLost) $("#session-error").textContent = err.message;
    else toast(err.message, "error");
  }
});

const SESSION_ENDED = "This tab is signed out";
// A request no answer came back to: the browser's own words ("Failed to fetch") don't say why.
const UNREACHABLE = "Can't reach this agent: it may have stopped or be restarting. Try again once it's running.";
let authLost = false;
// The page's timers: the health panel's refresh, and the running tasks' elapsed times.
let opsRefresh = null;
let elapsedTicker = null;
function showAuthError() {
  if (authLost) return;
  authLost = true;
  if (sessionStorage.getItem(UI_SESSION_KEY) === token) sessionStorage.removeItem(UI_SESSION_KEY);
  token = "";
  events?.close();
  clearTimeout(eventsRetry);
  clearTimeout(streamWatch);
  clearInterval(delayedRefresh);
  clearInterval(opsRefresh);
  clearInterval(elapsedTicker);
  clearTimeout(ghFlowTimer);
  endPrivateChat();
  const pill = $("#net-status");
  pill.dataset.state = "offline";
  pill.querySelector(".label").textContent = "Signed out";
  for (const c of document.querySelectorAll("#composer textarea, #composer button, #composer select, #composer fieldset, #add-peer-btn")) c.disabled = true;
  $("#update-banner").hidden = true;
  // Inert before the dialogs close, so their openers don't take the focus back.
  for (const part of document.querySelectorAll("body > :not(#session-banner):not(#github-signin-banner):not(dialog):not(#toasts)")) part.inert = true;
  for (const dialog of document.querySelectorAll("dialog[open]")) dialog.close();
  document.body.classList.add("session-ended");
  if (githubHere) {
    showGithubSignInBanner();
  } else {
    $("#session-banner").hidden = false;
  }
}

function showGithubSignInBanner() {
  $("#github-signin-banner").hidden = false;
  $("#github-signin-start").focus();
}

/** At an allowed host where tabs sign in with GitHub (not this computer), a tab without a
 * session shows the sign-in, with why nothing opens the web UI here yet if the agent says. */
function showGithubSignIn(error) {
  githubHere = true;
  $("#github-signin-error").textContent = error ?? "";
  if (!token) showAuthError();
}

/** The GitHub sign-in's button: the agent asks GitHub for a code, shown here with where to
 * enter it, and this tab asks the agent every 2 seconds whether it was entered. */
async function startGithubSignIn() {
  if (githubFlow) return;
  const start = $("#github-signin-start");
  start.disabled = true;
  start.textContent = "Starting…";
  $("#github-signin-error").textContent = "";
  let res;
  try {
    res = await fetch("/api/sign-in/github", { method: "POST", redirect: "error" });
  } catch {
    endGithubSignIn(UNREACHABLE);
    return;
  }
  const body = await res.json().catch(() => ({}));
  const verify = typeof body.verification_uri === "string" && body.verification_uri.startsWith("https://");
  if (!res.ok || !body.flow || !body.user_code || !verify) {
    endGithubSignIn(body.error || `${res.status} ${res.statusText}`);
    return;
  }
  $("#github-signin-user-code").textContent = body.user_code;
  const link = $("#github-signin-verify");
  const where = body.verification_uri.replace(/^https:\/\//, "");
  link.href = body.verification_uri;
  link.textContent = where;
  link.setAttribute("aria-label", `${where} (opens GitHub in a new tab)`);
  const minutes = Math.max(1, Math.round((body.expires_in || 900) / 60));
  $("#github-signin-status").textContent = `Waiting for the code to be entered at GitHub (it works for ${minutes} minutes)…`;
  $("#github-signin-next").hidden = true;
  $("#github-signin-code").hidden = false;
  $("#github-signin-cancel").hidden = false;
  start.textContent = "Waiting for GitHub…";
  pollGithubSignIn(body.flow);
  // The start button is disabled now: the next step is the link to GitHub.
  link.focus();
}

function pollGithubSignIn(flow) {
  const timer = setTimeout(async () => {
    if (githubFlow?.flow !== flow) return;
    const path = `/api/sign-in/github/${encodeURIComponent(flow)}`;
    let res;
    try {
      res = await fetch(path, { redirect: "error", cache: "no-store" });
    } catch {
      // The agent may be restarting: ask again.
      if (githubFlow?.flow === flow) pollGithubSignIn(flow);
      return;
    }
    const body = await res.json().catch(() => ({}));
    if (githubFlow?.flow !== flow) return;
    if (res.ok && body.state === "waiting") {
      pollGithubSignIn(flow);
      return;
    }
    githubFlow = null;
    if (res.ok && body.state === "signed-in" && /^[0-9a-f]{64}$/.test(body.session ?? "")) {
      sessionStorage.setItem(UI_SESSION_KEY, body.session);
      $("#github-signin-status").textContent = `Signed in as @${body.login}. Opening…`;
      location.replace(location.pathname);
      return;
    }
    endGithubSignIn(body.error || `${res.status} ${res.statusText}`);
  }, 2000);
  githubFlow = { flow, timer };
}

/** Cancel: the agent stops waiting for the code too. */
function cancelGithubSignIn() {
  const flow = githubFlow?.flow;
  if (!flow) return;
  clearTimeout(githubFlow.timer);
  githubFlow = null;
  fetch(`/api/sign-in/github/${encodeURIComponent(flow)}`, { method: "DELETE", redirect: "error" }).catch(() => {});
  endGithubSignIn("");
}

/** The sign-in stopped: its code goes, `error` (the agent's words) shows, and focus goes back
 * to the button that starts it again. */
function endGithubSignIn(error) {
  $("#github-signin-code").hidden = true;
  $("#github-signin-cancel").hidden = true;
  $("#github-signin-next").hidden = false;
  $("#github-signin-status").textContent = "";
  $("#github-signin-error").textContent = error;
  const start = $("#github-signin-start");
  start.disabled = false;
  start.textContent = "Sign in with GitHub";
  start.focus();
}

/** Private chat is for the owner alone: once the session has ended, the page forgets
 * it (history, drafts, picks and lookups) and shows the public feed as it last was. */
function endPrivateChat() {
  chat.source?.close();
  chat.history.clear();
  chat.drafts.clear();
  chat.unread.clear();
  chat.selected.clear();
  chat.active = "all";
  $("#chat-options").hidden = true;
  showChatContext();
  clearChatLookup();
  $("#chat-lookup-options").hidden = true;
  $("#private-feed").replaceChildren();
  $("#private-feed").hidden = true;
  chat.m365 = { account: null, agents: [] };
  resetWorkiqConversation();
  $("#ask-feed").hidden = true;
  $("#feed").hidden = false;
  $("#chat-input").value = "";
}

/** The banner's New link: its token opens the page again, as opening the link in this tab
 * does; a link for another agent, or text without a token, is refused under the field. */
async function openNewLink(e) {
  e.preventDefault();
  const input = $("#session-link");
  const link = linkToken(input.value, location.href);
  $("#session-error").textContent = link.error ?? "";
  if (link.error) {
    input.setAttribute("aria-invalid", "true");
    input.focus();
    return;
  }
  const open = $("#session-open");
  open.disabled = true;
  open.textContent = "Opening…";
  try {
    await exchangeLink(link.token);
    location.replace(location.pathname);
  } catch (err) {
    $("#session-error").textContent = err.message;
    if (err.status === 401) input.setAttribute("aria-invalid", "true");
  } finally {
    open.disabled = false;
    open.textContent = "Open";
  }
}

async function api(path, options = {}) {
  await signIn;
  // Once the session has ended nothing more goes out: the agent refuses the token.
  if (authLost) throw new Error(SESSION_ENDED);
  if (!token) throw new Error("Open the agent's link to sign in.");
  let res;
  try {
    res = await fetch(path, {
      ...options,
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}`, ...(options.headers || {}) },
    });
  } catch (err) {
    // A request the page cancelled stays cancelled.
    if (err?.name === "AbortError") throw err;
    throw new Error(UNREACHABLE);
  }
  if (res.status === 401) {
    showAuthError();
    throw new Error(SESSION_ENDED);
  }
  const body = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(body.error || `${res.status} ${res.statusText}`);
    err.body = body;
    err.status = res.status;
    throw err;
  }
  return body;
}

/// Sends a change with `send(confirm)`. If it would let another person's peer act with your
/// accounts, the agent answers 409 with what each would get (`confirm`): the page asks, in
/// those words, and sends it again confirmed. Resolves null when the owner says no.
async function confirmAsYou(send) {
  try {
    return await send(false);
  } catch (err) {
    const sentences = err.status === 409 && Array.isArray(err.body?.confirm) ? err.body.confirm : null;
    if (!sentences) throw err;
    const ok = await confirmDialog({
      title: "Let another person's peer act as you?",
      body: `${sentences.join(". ")}. Its tasks act with your sign-ins, which that person's own account might not reach. Each use is audited with their account.`,
      confirm: "Allow as me",
    });
    return ok ? send(true) : null;
  }
}

// ---------- state ----------
const state = { me: null, peers: [], trusted: [], ignored: [], feed: [], tasks: [], runs: [], mode: "chat", playbook: null };

/** The SVG element `tag`, with `attrs` and `children` (SVG lives in its own namespace). */
function svgNode(tag, attrs = {}, ...children) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
  node.append(...children);
  return node;
}
/** Whether the agent with endpoint id `id` is a digital worker or not, as far as this page
 * knows: this agent, a connected peer, or one of this agent's own digital workers. */
function agentKind(id) {
  if (!id) return "agent";
  const workers = typeof workerState === "undefined" ? null : workerState;
  if (id === state.me?.id) return workers?.owner ? "worker" : "agent";
  const peer = state.peers?.find((p) => p.id === id);
  if (peer) return peer.owner ? "worker" : "agent";
  return workers?.list?.some((w) => w.id === id) ? "worker" : "agent";
}
/** The picture of an agent (`id`, its endpoint id), or of a squad or factory agent (`key`):
 * drawn from its key (ui/avatars.js), with its presence when `online` is given. Its `kind`
 * gives its shape: agents are circles, digital workers and factory agents hexagons, squads
 * rounded squares. It's decorative: its name is always beside it. */
function avatar({ id, key = id, kind = agentKind(id) }, online, size) {
  const design = avatars.design(key ?? "");
  const node = el("span", { class: size ? `avatar ${size}` : "avatar", "data-kind": kind, "aria-hidden": "true" },
    el("span", { class: "avatar-face" },
      svgNode("svg", { viewBox: "0 0 8 8" }, svgNode("path", { d: avatars.glyph(design.cells) }))),
    online === undefined ? null : el("span", { class: `presence${online ? " on" : ""}` }));
  // CSSOM, not a style attribute: the page's CSP forbids inline style attributes.
  for (const [n, [hue, light]] of [["1", design.from], ["2", design.to]]) {
    node.style.setProperty(`--h${n}`, String(hue));
    node.style.setProperty(`--l${n}`, `${light}%`);
  }
  return node;
}
let shownFavicon = null;
/** This agent's avatar beside its name, and as the tab's icon: tabs of different agents
 * (a boss, its workers, a devbox) stand apart. */
function renderMeAvatar() {
  const me = state.me;
  if (!me) return;
  const kind = agentKind(me.id);
  $("#me-avatar").replaceChildren(avatar({ id: me.id, kind }));
  if (shownFavicon === `${kind} ${me.id}`) return;
  shownFavicon = `${kind} ${me.id}`;
  const design = avatars.design(me.id);
  const color = ([hue, light]) => `hsl(${hue} 70% ${light}%)`;
  const icon = svgNode("svg", { xmlns: "http://www.w3.org/2000/svg", viewBox: "0 0 8 8" },
    svgNode("defs", {}, svgNode("linearGradient", { id: "g", x2: "1", y2: "1" },
      svgNode("stop", { offset: "0", "stop-color": color(design.from) }),
      svgNode("stop", { offset: "1", "stop-color": color(design.to) }))),
    kind === "worker"
      ? svgNode("polygon", { points: "4,0 7.46,2 7.46,6 4,8 0.54,6 0.54,2", fill: "url(#g)" })
      : svgNode("circle", { cx: "4", cy: "4", r: "4", fill: "url(#g)" }),
    svgNode("path", { d: avatars.glyph(design.cells), fill: "#fff" }));
  $("#favicon").href = `data:image/svg+xml,${encodeURIComponent(new XMLSerializer().serializeToString(icon))}`;
}
function providerLabel(p) {
  return { copilot: "Copilot", claude: "Claude", codex: "Codex" }[p] || p;
}
function clock(ms) {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}
const dayWords = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
/** When something happened: its time, with its day unless it is today ("Yesterday, 9:25 PM",
 * "Nov 18, 9:25 PM"). Times to come use when(). */
function stamp(ms) {
  const d = new Date(ms);
  const now = new Date();
  const days = Math.round((new Date(now.getFullYear(), now.getMonth(), now.getDate())
    - new Date(d.getFullYear(), d.getMonth(), d.getDate())) / 86_400_000);
  if (days === 0) return clock(ms);
  if (Math.abs(days) === 1) {
    const word = dayWords.format(-days, "day");
    return `${word.charAt(0).toLocaleUpperCase()}${word.slice(1)}, ${clock(ms)}`;
  }
  const date = d.toLocaleDateString([], {
    month: "short", day: "numeric", ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
  return `${date}, ${clock(ms)}`;
}
function duration(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
// "2 done, 1 failed": the counts that aren't zero, named.
function counts(pairs) {
  return pairs.filter(([n]) => n).map(([n, what]) => `${n} ${what}`).join(", ");
}

function toast(text, kind = "") {
  const node = el("div", { class: `toast ${kind}`, role: kind === "error" ? "alert" : "status", text });
  $("#toasts").append(node);
  setTimeout(() => node.remove(), kind === "error" ? 6000 : 2600);
}
async function copy(text, what) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied`);
  } catch {
    toast(`Could not copy ${what.toLowerCase()}`, "error");
  }
}

// A UX prototype or a review pack opens in a new tab. The server sandboxes it
// (opaque origin, no network), and the tab is cut off from this page before it loads.
async function openPreview(body, button) {
  const tab = window.open("", "_blank");
  if (tab) tab.opener = null;
  if (button) button.disabled = true;
  try {
    const { url } = await api("/api/previews", { method: "POST", body: JSON.stringify(body) });
    if (tab) tab.location.replace(url);
    else window.open(url, "_blank", "noopener");
  } catch (err) {
    tab?.close();
    toast(err.message, "error");
  } finally {
    if (button) button.disabled = false;
  }
}

function previewLink(href, label = "Open prototype") {
  return el("a", { class: "btn small", href, target: "_blank", rel: "noopener noreferrer" }, label);
}

/// Button text for a preview: "prototype" or "review pack".
function previewText(label) {
  return label === "review pack" ? "Open review pack" : "Open prototype";
}

// ---------- rendering ----------
let savingPause = false;

async function changeAgentPause() {
  savingPause = true;
  renderMe();
  try {
    const changed = await api("/api/pause", {
      method: "PUT", body: JSON.stringify({ paused: !state.me.paused }),
    });
    state.me.paused = changed.paused;
    state.me.standby = changed.standby;
  } catch (err) {
    toast(err.message, "error");
  } finally {
    savingPause = false;
    renderMe();
    if (focusLost()) $("#pause-agent")?.focus();
  }
}

function renderMe() {
  const me = state.me;
  if (!me) return;
  document.title = `${me.name} · Proofkin`;
  $("#me-name").textContent = me.name;
  renderMeAvatar();
  const idChip = $("#me-id");
  idChip.textContent = me.short;
  idChip.title = `Endpoint id ${me.id} (click to copy)`;
  $("#ticket").textContent = me.ticket;

  const pill = $("#net-status");
  // While live updates are held back, the pill says so (see showStreamDelayed).
  if (pill.dataset.state !== "delayed") {
    const online = me.network === "local" || !!me.relay;
    pill.dataset.state = online ? "online" : "offline";
    pill.querySelector(".label").textContent =
      me.network === "local" ? "Local network" : me.relay ? "Online" : "Offline";
    pill.title = me.relay ? `Home relay: ${me.relay}` : me.network === "local" ? "Direct IP connections only" : "No relay reachable";
  }

  // Settings › This agent, Remote access, Models and providers, and Shared folders and checks.
  const list = (id) => {
    const dl = $(id);
    dl.replaceChildren();
    return (k, v) => dl.append(el("dt", { text: k }), el("dd", {}, v));
  };
  const fact = list("#facts");
  fact("Profile", me.profile);
  fact("Network", me.network === "local" ? "Local (direct IPs)" : "Internet");
  list("#facts-access")("Web UI", webUiAccess(me));
  const serviceProfile = me.profile.startsWith("-") ? `--profile=${me.profile}` : `--profile ${me.profile}`;
  fact("Start at sign-in", me.service
    ? "The sign-in service runs this agent and restarts it after a failure."
    : me.service_configured
      ? el("span", {}, "Set up, but this copy was started by hand. Check it with ",
        el("code", { text: `proofkin service status ${serviceProfile}` }), ".")
      : el("span", {}, "Not set up. To start at sign-in and restart after a failure, run ",
        el("code", { text: `proofkin service install ${serviceProfile} -- --ui` }),
        " here, with your usual start options after --."));
  fact("Work from peers", el("div", { class: "row-actions" },
    el("span", { role: "status", text: me.standby ? "Offline (standby)" : me.paused ? "Paused" : "Not paused" }),
    el("button", {
      id: "pause-agent", type: "button", class: "btn small", disabled: savingPause,
      "aria-label": me.standby ? "Bring this agent online" : me.paused ? "Resume this agent" : "Pause this agent",
      title: me.paused ? "Take new work from peers again" : "Finish accepted work without taking new work from peers",
      onclick: changeAgentPause,
    }, savingPause ? "Saving…" : me.standby ? "Online" : me.paused ? "Resume" : "Pause")));
  const model = list("#facts-models");
  const shared = list("#facts-shares");
  if (me.providers.length) {
    model("Providers", me.providers.map(providerLabel).join(", "));
    for (const a of me.accounts) model(providerLabel(a.provider), a.account);
    // The model and reasoning effort each provider's tasks run at unless they ask for
    // others, and what peers may ask for.
    model("Models", el("div", { class: "facts-models" },
      el("ul", { class: "share-list" }, ...me.providers.map((p) =>
        el("li", { text: `${providerLabel(p)}: ${modelsSummary(me.models?.[p])}` }))),
      el("button", {
        type: "button", class: "btn small", "aria-label": "Models of this agent",
        title: me.serving ? "Choose the models and reasoning levels peers may ask this agent for, and its defaults"
          : "Choose the models and reasoning levels your tasks here run with",
        onclick: (e) => openModelsDialog(null, e.currentTarget),
      }, "Models…")));
    model("Your own tasks", el("span", {}, `${ACCESS_SHORT[me.access] ?? me.access} in `,
      el("span", { class: "mono", text: me.workspace })));
    shared("Serves peers", me.serving ? "Yes" : "No: start this agent with --serve to run peers' tasks in shared folders.");
    if (me.serving) {
      shared("Shared folders", el("ul", { class: "share-list" },
        ...me.shares.map((s) => el("li", {},
          el("strong", { text: s.name }), ` · at most ${ACCESS_SHORT[s.max_access] ?? s.max_access}`,
          el("div", { class: "mono small", text: s.path }),
          shareChecksLine(s),
          (s.mcp ?? []).length ? el("div", { class: "small muted" }, "MCP servers: ",
            ...s.mcp.flatMap((m, i) => [i ? ", " : "", el("span", {
              class: "mono",
              title: `${m.describe}\nTools: ${m.tools.length ? m.tools.join(", ") : "all"}\nFor tasks with at least ${ACCESS_SHORT[m.access] ?? m.access} access`,
              text: m.name,
            })])) : null,
          s.preview ? el("button", {
            type: "button", class: "btn small link",
            title: s.preview === "review pack"
              ? "Preview this folder's review decks, design documents and prototype in a sandboxed tab"
              : "Preview prototype/index.html of this folder in a sandboxed tab",
            onclick: (e) => openPreview({ share: s.name }, e.currentTarget),
          }, s.preview === "review pack" ? "Preview review pack" : "Preview prototype") : null,
          el("button", {
            type: "button", class: "btn small link",
            title: "Read this folder's Markdown documents and their diagrams, drawn in a sandbox",
            "aria-label": `Documents of ${s.name}`,
            onclick: (e) => docsView.open({ share: s.name }, e.currentTarget),
          }, "Documents"),
          s.name === "data" ? null : el("div", { class: "share-team" },
            el("button", {
              type: "button", class: "btn small", "aria-label": `Checks of ${s.name}`,
              title: "See the checks this folder's files propose, keep, edit or drop them, and try them once",
              onclick: (e) => openChecksDetect(s.name, e.currentTarget),
            }, "Checks…"),
            el("span", { class: "muted small", text: "Propose checks from its files and try them once" })),
          s.name === "data" ? null : el("div", { class: "share-team" },
            el("button", {
              type: "button", class: "btn small", "aria-label": `Editing task limit for ${s.name}`,
              onclick: () => openShareTasks(s),
            }, "Task limit…"),
            el("span", { class: "muted small", text: `Editing tasks at once: ${s.task_limit ?? "any"}` })),
          s.name === "data" || !["workspace-write", "full"].includes(s.max_access) ? null : el("div", { class: "share-team" },
            el("button", {
              type: "button", class: "btn small", "aria-label": `Team plan for ${s.name}`,
              title: "Set what this agent's team does when a peer hands this folder a team step",
              onclick: (e) => openTeamDialog(s, e.currentTarget),
            }, "Team plan…"),
            teamLine(s) ? el("span", { class: "small muted", text: teamLine(s) }) : null),
          s.no_ci ? el("div", { class: "share-team" }, addCiButton(s.name),
            el("span", { class: "muted small", text: noCiLine(s) })) : null,
          s.worktrees && ["workspace-write", "full"].includes(s.max_access) ? el("div", { class: "share-team" }, pullRequestsToggle(s)) : null))));
    }
  } else {
    model("Providers", "None (delegates only)");
    // Its settings are its digital workers' (they run on its accounts) unless they set their own.
    const set = Object.entries(me.models ?? {}).map(([p, m]) => `${providerLabel(p)}: ${modelsSummary(m)}`);
    model("Digital workers run", el("div", { class: "facts-models" },
      set.length ? el("ul", { class: "share-list" }, ...set.map((t) => el("li", { text: t })))
        : el("span", { class: "muted", text: "Each provider's defaults" }),
      el("button", {
        type: "button", class: "btn small", "aria-label": "Models of this agent",
        title: "Choose the models and reasoning levels your digital workers use, unless they have their own",
        onclick: (e) => openModelsDialog(null, e.currentTarget),
      }, "Models…")));
    shared("Serves peers", "No: without a provider of its own, this agent runs no peers' tasks.");
  }
}

/** A shared folder's checks (each named, its command in its tooltip) and, if it takes pull
 * request steps, the ones every round on its open pull requests runs too (#1018), and whose
 * review comments those rounds act on (#1213). */
function shareChecksLine(s) {
  const names = Object.keys(s.checks ?? {});
  const named = (list) => list.flatMap((name, i) => [i ? ", " : "",
    el("span", { class: "mono", title: s.checks?.[name] ?? "", text: name })]);
  const reviewFrom = ["Copilot", "you", "the person who asked", "the step's reviewers",
    ...(s.review_from ?? []).map((login) => `@${login}`)].join(", ");
  return el("div", { class: "small muted share-checks" },
    names.length ? el("div", {}, "Checks: ", ...named(names)) : el("div", { text: "Checks: only the built-in ones" }),
    s.pull_requests ? el("div", {}, "Pull request rounds also run: ",
      ...(s.pull_request_checks?.length ? named(s.pull_request_checks) : ["only their step's checks"])) : null,
    s.pull_requests ? el("div", {
      title: "Threads with anyone else's comments wait on the step's card for you. Name more accounts with: proofkin share pull-requests <folder> --review-from <logins>",
      text: `Review rounds act on comments from: ${reviewFrom}`,
    }) : null);
}

// The host whose Remove runs now, or null.
let removingUiHost = null;

/** How the web UI is protected, with the host names it also answers (e.g. a private Dev
 * Tunnel's, added with `proofkin ui hosts add`), each with how a tab signs in there and
 * Remove. */
function webUiAccess(me) {
  const hosts = me.ui_hosts ?? [];
  if (!hosts.length) return "Only on this computer (127.0.0.1); each tab needs this agent's link to sign in.";
  const linkOnly = me.ui_hosts_link_only ?? [];
  const how = (host) => {
    if (linkOnly.includes(host)) return "the agent's link alone, no GitHub sign-in";
    if (me.ui_github_app === false) return "needs a GitHub sign-in, but no GitHub app is set, so nothing opens it yet (proofkin ui github-app)";
    return "needs a GitHub sign-in";
  };
  return el("div", { class: "facts-models" },
    el("span", { text: "On this computer (127.0.0.1) with this agent's link, and also at these host names, where a tab signs in with GitHub as an account this profile allows unless the host says otherwise." }),
    el("ul", { class: "share-list ui-hosts" }, ...hosts.map((host) => el("li", {},
      el("span", { class: "mono", text: host }),
      el("span", { class: "muted small", text: how(host) }),
      el("button", {
        type: "button", class: "btn small danger", disabled: removingUiHost !== null,
        "aria-label": `Remove host ${host}`,
        title: "Stop the web UI answering at this host name",
        onclick: () => removeUiHost(host),
      }, removingUiHost === host ? "Removing…" : "Remove")))),
    el("span", { class: "muted small", text: "Keep a tunnel to it private, and remove its host when you're done." }));
}

async function removeUiHost(host) {
  const ok = await confirmDialog({
    title: `Remove host ${host}?`,
    body: "The web UI stops answering at this host name, so tabs opened through it stop working. It still answers on this computer, and its other hosts stay.",
    confirm: "Remove host",
    danger: true,
  });
  if (!ok) return;
  removingUiHost = host;
  renderMe();
  try {
    const res = await api(`/api/ui-hosts/${encodeURIComponent(host)}`, { method: "DELETE" });
    state.me.ui_hosts = res.ui_hosts;
    state.me.ui_hosts_link_only = res.ui_hosts_link_only ?? [];
    toast(`The web UI no longer answers at ${host}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    removingUiHost = null;
    renderMe();
    if (focusLost()) ($(".ui-hosts button") ?? $("#settings-access-h"))?.focus();
  }
}

function availabilityNotice(availability) {
  if (availability?.standby) return availability.pause === "at_your_request" ? "offline at your request" : "offline (standby)";
  const n = availability?.waiting_for_idle;
  return n == null ? null : `going offline when idle · ${n} ${n === 1 ? "step" : "steps"} left`;
}

function peerReportsPause(peer) {
  const report = peer.availability?.pause;
  return report == null ? !!peer.load?.paused : report !== "online";
}

/** How busy the peer says it is, with the latest progress of our own tasks there. */
function peerState(peer, tasks) {
  const control = availabilityNotice(peer.availability);
  if (control) return { kind: "paused", text: control, squad: control, title: control };
  const load = peer.load ?? {};
  const { running = 0, queued = 0, slots = 0, yours = 0, waiting } = load;
  // A peer that reports its queue's limit (#1107): "2 of 10 queued"; an older one, "2 queued".
  const limit = typeof load.queue_limit === "number" ? load.queue_limit : null;
  const full = limit != null && queued >= limit;
  const own = tasks.filter((t) => t.status === "running" && !t.workiq && !t.availability
    && t.target.split(":", 1)[0] === peer.name);
  const waits = [
    [waiting?.github, "on GitHub"],
    [waiting?.owner, "for its owner"],
    [waiting?.team, "on its team"],
  ].filter(([n]) => n > 0);
  const total = waits.reduce((sum, [n]) => sum + n, 0);
  const inferred = !running && !queued && !waiting && own.length > 0;
  const lines = peer.load ? [
    `${running} running in ${slots} task slots; ${queued} queued for a slot${limit != null ? `; at most ${limit} may wait` : ""}${yours ? `; ${yours} of those are yours` : ""}`,
  ] : [];
  if (full) lines.push("Its queue is full: a task sent now is refused, and a plan's step waits here for room.");
  // Another person's peer that shares only its slots and whether it has room (#1214).
  if (load.machine_withheld) lines.push(load.room ? "It has room for a task now." : "It has no room for a task now.");
  lines.push(...waits.map(([n, where]) => `${n} waiting ${where} (not using a slot)`));
  if (inferred) lines.push("This peer hasn't reported what your tasks are waiting for.");
  for (const t of own) {
    const name = t.step ? `step ${t.step}` : `task #${t.id}`;
    lines.push(t.progress?.text ? `${name}: ${t.progress.text}` : name);
  }
  const remotePause = peerReportsPause(peer);
  if (peer.paused || remotePause) {
    if (remotePause) lines.unshift(peer.availability?.pause === "at_your_request"
      ? "Paused at your request" : "Paused by its owner");
    if (peer.paused) lines.unshift("Paused by you");
    const finishing = Math.max(running + queued + total, own.length);
    const text = finishing ? `paused · finishing ${finishing}` : "paused";
    return { kind: "paused", text, squad: text, title: lines.join(String.fromCharCode(10)) };
  }
  const title = lines.join(String.fromCharCode(10));
  if (running || queued) {
    const details = waits.map(([n, where]) => `${n} ${where}`);
    if (queued) details.unshift(limit != null ? `${queued} of ${limit} queued` : `${queued} queued`);
    return { kind: "busy", text: [`${running}/${slots} busy`, ...details].join(" · "),
      squad: [`${running} running`, ...details].join(" · "), title };
  }
  const kind = total || inferred ? "waiting" : "idle";
  const text = waits.length === 1 ? `${total === 1 ? "" : `${total} `}waiting ${waits[0][1]}`
    : total ? `${total} waiting` : kind;
  return { kind, text, squad: text, title };
}

function loadBadge(p) {
  const { kind, text, title } = peerState(p, state.tasks);
  const waiting = p.load?.waiting;
  let wait = null;
  if (kind === "waiting") {
    if (waiting?.owner > 0) wait = "person";
    else if (waiting?.github > 0 || waiting?.team > 0) wait = "external";
  }
  return el("span", { id: `peer-load-${p.id}`, class: `badge ${kind === "idle" ? "neutral" : kind}`,
    "data-wait": wait, hidden: kind === "idle" && (!p.load || !p.capabilities.length), title, text });
}

/** The machine a peer runs on, short: who shares it, only the work running there now and
 * what it has left; every count and number in its tooltip. */
function machineLine(peer) {
  const m = peer.machine;
  if (!m) return null;
  const others = state.peers.filter((p) => p.id !== peer.id && p.machine?.id === m.id);
  const shared = others.length ? `shared with ${others.map((p) => p.name).join(", ")}` : null;
  const count = (n, item) => `${n} ${item}${n === 1 ? "" : "s"}`;
  const busy = [
    m.tasks_running ? `${count(m.tasks_running, "task")} running` : null,
    m.checks_running ? `${count(m.checks_running, "check")} running` : null,
    m.checks_waiting ? `${count(m.checks_waiting, "check")} waiting for a slot` : null,
  ];
  const resources = machineResources(m.resources);
  return el("span", {
    class: "peer-machine",
    title: [`Machine ${m.id}`, shared, `${count(m.tasks_running, "task")} running, ` +
      `${count(m.checks_running, "check")} running, ${count(m.checks_waiting, "check")} waiting for a slot`,
    resources.full].filter(Boolean).join(" · "),
    text: [`Machine ${m.id.slice(0, 8)}`, shared, ...busy, resources.short].filter(Boolean).join(" · "),
  });
}

/** Bytes in GiB to a tenth, rounded down, as the worker says it: "1.4 GiB", "2 GiB". */
function machineGib(bytes) {
  const tenths = Math.floor((bytes * 10) / 2 ** 30);
  return `${Math.floor(tenths / 10)}${tenths % 10 ? `.${tenths % 10}` : ""} GiB`;
}

/** A machine's processors, memory and disk space: short for its line, in full for its
 * tooltip, or that its agent (an older one) reported none. */
function machineResources(r) {
  const short = [];
  const full = [];
  const n = (value) => typeof value === "number";
  if (n(r?.processors) || n(r?.cpu_percent)) {
    const processors = n(r.processors)
      ? `${r.processors} processor${r.processors === 1 ? "" : "s"}` : "processors";
    const cpu = n(r.cpu_percent) ? `${r.cpu_percent}% busy` : null;
    short.push([processors, cpu].filter(Boolean).join(", "));
    full.push([processors, cpu && `${cpu} over the last minute`].filter(Boolean).join(", "));
  }
  if (n(r?.memory_total) && n(r?.memory_available)) {
    const memory = `${machineGib(r.memory_available)} of ${machineGib(r.memory_total)} memory available`;
    short.push(memory);
    full.push(memory);
  }
  const disks = [r?.home_disk, ...(r?.worktree_disks || [])].filter(Boolean);
  if (disks.length) {
    const fullest = disks.reduce((a, b) => (b.free < a.free ? b : a));
    short.push(`${machineGib(fullest.free)} of ${machineGib(fullest.total)} disk free`);
    full.push(`disk: ${disks.map((d) => `${machineGib(d.free)} of ${machineGib(d.total)} free`).join(", ")}`);
  }
  if (n(r?.worktrees_size)) full.push(`worktrees take ${machineGib(r.worktrees_size)}`);
  if (!full.length) return { short: "resources not reported", full: "resources not reported" };
  return { short: short.join(" · "), full: full.join("; ") };
}

const peerUpgradePending = new Set();
const peerUpgradeErrors = new Map();

async function requestPeerUpgrade(peer, now = false) {
  if (now && !(await confirmDialog({
    title: `Upgrade ${peer.name} now?`,
    body: `It stops the tasks it runs for peers now, installs Proofkin v${peer.upgrade_to} and restarts, as proofkin --upgrade does on its machine. The plans that sent those tasks see them stopped. Its own work still ends first.`,
    confirm: "Upgrade now",
    danger: true,
  }))) return;
  peerUpgradePending.add(peer.id);
  peerUpgradeErrors.delete(peer.id);
  renderPeers();
  try {
    await api("/api/peers/upgrade", {
      method: "POST", body: JSON.stringify(now ? { peer: peer.id, now: true } : { peer: peer.id }),
    });
  } catch (err) {
    peerUpgradeErrors.set(peer.id, err.message);
  } finally {
    peerUpgradePending.delete(peer.id);
    renderPeers();
  }
}

// How long an upgrade request has waited: "45 min", "2 h 5 min".
function upgradeWaited(sinceMs, nowMs = Date.now()) {
  const minutes = Math.max(0, Math.floor((nowMs - sinceMs) / 60000));
  if (minutes < 1) return "less than a minute";
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (!h) return `${m} min`;
  return m ? `${h} h ${m} min` : `${h} h`;
}

// What its accepted upgrade request is doing, how long it has waited, and, while it drains,
// how many of this boss's steps it still has.
function peerUpgradeWaitText(p, nowMs = Date.now()) {
  const wait = p.upgrade_wait;
  if (!wait) return null;
  if (wait.installing) return `installing v${wait.version}`;
  const waited = `waited ${upgradeWaited(wait.since_ms, nowMs)}`;
  if (wait.now) return `stopping its tasks to upgrade to v${wait.version} now · ${waited}`;
  if (wait.draining) {
    const left = wait.steps_left === 1 ? "1 step left" : `${wait.steps_left} steps left`;
    return `draining to upgrade to v${wait.version} · ${left} · ${waited}`;
  }
  return `upgrading to v${wait.version} when idle · ${waited}`;
}

const peerPausePending = new Set();

function peerPauseButton(peer, connected) {
  const action = peer.paused ? "Resume" : "Pause";
  return el("button", {
    id: `${connected ? "peer" : "trusted"}-pause-${peer.id}`,
    type: "button", class: "btn small", disabled: peerPausePending.has(peer.id),
    "aria-label": `${action} ${peer.name} for this agent`,
    title: peer.paused ? "Send this peer new work again if its owner allows it"
      : "Only stops this boss from sending it new work. The peer isn't told, and its own availability doesn't change.",
    onclick: (event) => changePeerPause(peer, event.currentTarget.id),
  }, peerPausePending.has(peer.id) ? "Saving…" : action);
}

async function changePeerPause(peer, buttonId) {
  peerPausePending.add(peer.id);
  renderPeers();
  try {
    const { paused } = await api(`/api/trust/${encodeURIComponent(peer.id)}/pause`, {
      method: "PUT", body: JSON.stringify({ paused: !peer.paused }),
    });
    for (const p of [...state.peers, ...state.trusted]) if (p.id === peer.id) p.paused = paused;
  } catch (err) {
    toast(err.message, "error");
  } finally {
    peerPausePending.delete(peer.id);
    renderPeers();
    if (focusLost()) document.getElementById(buttonId)?.focus();
  }
}

const availabilityPending = new Set();
const availabilityErrors = new Map();

/** A peer's or digital worker's availability, as a setting: each choice says what it does to
 * the work running there. Its status (busy, paused, going offline) is the chip beside its name. */
function availabilityMenu({ name, key, route, availability, paused, offline, disabled, render, refresh }) {
  const pending = availabilityPending.has(key);
  const draining = availability?.waiting_for_idle != null;
  const current = offline ? "off" : draining ? "offline" : paused ? "paused" : "online";
  const choose = (choice) => () => choice === current ? undefined
    : setAvailability({ name, key, route, availability, render, refresh }, choice);
  return el("div", { class: "availability-control" },
    menuButton({
      id: key, label: pending ? "Saving…" : "Availability", ariaLabel: `Availability for ${name}`,
      title: "Keep it online, pause its new work, or take it offline", disabled: pending || disabled,
      items: [
        { text: "Online", hint: "Takes new work", checked: current === "online", onclick: choose("online") },
        { text: "Paused", hint: "Finishes what it's running; takes no new work", checked: current === "paused",
          disabled: offline, onclick: choose("paused") },
        { text: "Offline when idle", hint: "Goes offline once its work is done", checked: current === "offline",
          disabled: offline, onclick: choose("offline") },
        offline
          ? { text: "Offline", hint: "Choose Online to bring it back", checked: true, disabled: true, onclick: choose("off") }
          : { text: "Offline now…", hint: "Stops what it's running now", checked: false, danger: true, onclick: choose("now") },
      ],
    }),
    availabilityErrors.has(key) ? el("span", {
      class: "form-error", role: "alert", text: availabilityErrors.get(key),
    }) : null);
}

function offlineNowText(name, availability) {
  const steps = availability?.steps ?? [];
  const other = Math.max(0, (availability?.steps_left ?? 0) - steps.length);
  const work = steps.length ? ` This stops ${steps.join(", ")}${other ? ` and ${other} more` : ""}.`
    : " This stops any work still running there.";
  return `${name} will go offline now.${work} Auto-resume picks up interrupted runs when a worker can take them.`;
}

async function setAvailability({ name, key, route, availability, render, refresh }, choice) {
  const now = choice === "now";
  if (now && !await confirmDialog({
    title: `Take ${name} offline now?`, body: offlineNowText(name, availability),
    confirm: "Take offline now", danger: true,
  })) return;
  availabilityErrors.delete(key);
  availabilityPending.add(key);
  render();
  try {
    await api(route, {
      method: "POST", body: JSON.stringify({ state: now ? "offline" : choice, now }),
    });
    if (refresh) await refresh();
  } catch (err) {
    availabilityErrors.set(key, err.message);
  } finally {
    availabilityPending.delete(key);
    render();
    if (focusLost()) document.getElementById(key)?.focus();
  }
}

function peerAvailabilityMenu(peer) {
  // A grant for its limits only doesn't let this agent set its availability (#1107).
  if (!peer.can_control || peer.control_scope?.availability === false) {
    // Sharing chat context isn't the same as offering a chat responder.
    const offersWork = peer.capabilities.length || peer.shares?.length || peer.chat_workiq;
    return peer.paused || offersWork ? peerPauseButton(peer, true) : null;
  }
  return availabilityMenu({
    name: peer.name, key: `peer-control-${peer.id}`, route: `/api/peers/${encodeURIComponent(peer.id)}/control`,
    availability: peer.availability, paused: peerReportsPause(peer), offline: peer.availability?.standby,
    render: renderPeers,
  });
}

const peerDescriptionsOpen = new Set();

/** A peer's description: two lines, and More to read the rest. */
function peerDescription(p) {
  const long = p.role.length > 90;
  const open = peerDescriptionsOpen.has(p.id);
  const id = `peer-desc-${p.id}`;
  return el("span", { class: "peer-desc" },
    el("span", { class: long && !open ? "peer-desc-text clamped" : "peer-desc-text", text: p.role }),
    long ? el("button", {
      type: "button", id, class: "btn link small", "aria-expanded": String(open),
      "aria-label": open ? `Show less of ${p.name}'s description` : `Show all of ${p.name}'s description`,
      onclick: () => {
        if (open) peerDescriptionsOpen.delete(p.id);
        else peerDescriptionsOpen.add(p.id);
        renderPeers();
        document.getElementById(id)?.focus();
      },
    }, open ? "Less" : "More") : null);
}

function renderPeers() {
  // An open availability menu stays put: the list redraws once it closes.
  if (deferWhileMenuOpen([$("#peer-list")], renderPeers)) return;
  const list = $("#peer-list");
  list.replaceChildren();
  $("#peer-count").textContent = state.peers.length;
  $("#peer-count").setAttribute("aria-label", `${state.peers.length} connected`);
  if (!state.peers.length) {
    list.append(el("li", { class: "empty" },
      state.trusted.length
        ? "Waiting for allowlisted peers to come online…"
        : el("span", {}, "No peers yet. ", el("a", { href: "#settings/peers", text: "Add a peer" }), " to the allowlist and share your ticket.")));
  }
  // This boss's name, once the page's state has it.
  const boss = state.me?.name;
  // Peers go in the list, or in their machine's column once peers report machines.
  let into = list;
  for (const row of peerRows(state.peers, state.machineHistory, state.machineHistoryNow)) {
    // A machine's column (#1240): its heading row, then the peers on it. In the pane's full
    // view the columns stand side by side.
    if (!row.peer) {
      into = el("ul", { class: "list machine-peers", "aria-label": row.title }, machineGroupRow(row));
      list.append(el("li", { class: "machine-column" }, into));
      continue;
    }
    const p = row.peer;
    const canAskForUpgrade = p.upgrade_requests && p.can_upgrade;
    const about = [p.owner ? `Digital worker of ${p.owner}` : null, p.agent ? `runs ${p.agent}` : null]
      .filter(Boolean).join(" · ");
    const actions = [
      peerAvailabilityMenu(p),
      p.can_control && p.paused ? peerPauseButton(p, true) : null,
      p.can_control && p.control_scope?.limits !== false ? peerLimitsButton(p) : null,
      p.check_runs && checkRunShares(p).length ? checksRunButton(p) : null,
      // Its plan steps move elsewhere at once, when its machine must go away (#1309).
      typeof movePeerStepsButton === "function" ? movePeerStepsButton(p) : null,
      p.older_than_boss && canAskForUpgrade && !p.availability?.standby ? el("button", {
        type: "button", class: "btn small",
        disabled: !!p.upgrade_status || peerUpgradePending.has(p.id),
        onclick: () => requestPeerUpgrade(p),
      }, peerUpgradePending.has(p.id) ? "Asking…" : `Upgrade to v${p.upgrade_to}`) : null,
      // Upgrade now: what proofkin --upgrade does on it, for a peer that lets this boss
      // control it.
      p.older_than_boss && p.upgrade_requests && p.can_control && !p.availability?.standby
        && !p.upgrade_wait?.installing && !p.upgrade_wait?.now ? el("button", {
          type: "button", class: "btn small danger",
          title: "Stop the tasks it runs for peers, install this boss's release and restart it",
          disabled: peerUpgradePending.has(p.id),
          onclick: () => requestPeerUpgrade(p, true),
        }, peerUpgradePending.has(p.id) ? "Asking…" : "Upgrade now") : null,
    ].filter(Boolean);
    const upgradeWait = peerUpgradeWaitText(p);
    // Compact: its name and what it's doing, then its version and status. What it is, its
    // machine, hints and actions open with Details.
    const open = peerDetailsOpen.has(p.id);
    const detailsId = `peer-details-${p.id}`;
    into.append(el("li", { class: "peer" },
      avatar({ id: p.id, kind: p.owner ? "worker" : "agent" }, !p.availability?.standby),
      el("div", { class: "who" },
        el("span", { class: "peer-head" },
          el("span", { class: "name", text: p.name, title: p.name }),
          loadBadge(p),
          peerReviewsBadge(p),
          peerApprovesBadge(p),
          peerDetailsToggle(p, detailsId, open)),
        el("span", { class: "peer-meta" },
          p.version ? `Proofkin v${p.version}` : "Version not reported",
          p.older_than_boss ? el("span", { class: "warn-text", text: " · older than this boss" }) : null,
          upgradeWait ? el("span", {
            class: p.upgrade_wait.draining ? "warn-text" : null,
            title: p.upgrade_wait.draining
              ? "No new squad, #any or fallback steps go to it until it upgrades; steps named for it and the work it has go on"
              : null,
            text: ` · ${upgradeWait}`,
          }) : null,
          p.availability?.service ? el("span", {
            title: "A sign-in service on its machine restarts its agent after a failure or an upgrade",
            text: " · restarts on its own",
          }) : null),
        el("div", { class: "peer-details", id: detailsId, hidden: !open },
          el("span", { class: "peer-id" }, "Endpoint id ",
            el("span", { class: "mono", text: p.short, title: `Endpoint id ${p.id}` })),
          el("span", { class: "sub" },
            p.capabilities.length
              ? p.capabilities.map((c) => el("span", { class: "badge", text: providerLabel(c) }))
              : el("span", { class: "badge neutral", text: "no providers" })),
          about ? el("span", { class: "peer-about", text: about }) : null,
          p.role ? peerDescription(p) : null,
          machineLine(p),
          peerToolchainWarnings(p),
          peerGithubWarnings(p),
          p.upgrade_status && !upgradeWait ? el("span", { class: "peer-about", text: p.upgrade_status === "waiting"
            ? "Upgrading when idle" : "Installing upgrade" }) : null,
          p.older_than_boss && !canAskForUpgrade ? el("span", { class: "peer-about" },
            p.upgrade_requests
              ? ["If its web UI has the setting, open Allowlist → Change… for this boss. ",
                boss ? `Turn on “Let ${boss} upgrade this agent” and save. Or, on its machine, run `
                  : "Turn on the setting that lets this boss upgrade the agent and save. Or, on its machine, run ",
                el("code", { text: `proofkin peers upgrades ${boss ?? "BOSS"} on` }),
                boss ? "." : ", with this boss's name for BOSS."]
              : ["Run ", el("code", { text: "proofkin --upgrade" }), " on this peer, then restart its agent."])
            : null,
          actions.length ? el("div", { class: "peer-actions" }, actions) : null,
          peerControlHint(p, boss)),
        peerUpgradeErrors.has(p.id) ? el("span", { class: "form-error", role: "alert",
          text: peerUpgradeErrors.get(p.id) }) : null)));
  }

  const trust = $("#trust-list");
  trust.replaceChildren();
  if (!state.trusted.length) {
    trust.append(el("li", { class: "empty", text: "Only allowlisted peers can connect to this agent." }));
  }
  for (const t of state.trusted) {
    trust.append(el("li", { class: "peer" },
      avatar({ id: t.id }, t.connected),
      el("div", { class: "who" },
        el("span", { class: "peer-head" },
          el("span", { class: "name", text: t.name, title: t.name }),
          t.other_person ? el("span", { class: "badge neutral", title: "Another person's machine: it gets least privilege by default", text: "another person's" }) : null,
          t.other_person && t.machine_readings ? el("span", { class: "badge neutral", title: "You chose to share this machine's readings and their last hour with it", text: "gets machine readings" }) : null,
          t.paused || t.hold
            ? el("span", {
              class: "badge paused",
              title: t.hold
                ? "Paused until it proves its GitHub account again: it gets no tasks, folders or grants"
                : "Paused by you: this agent sends it no new work",
              text: "paused",
            })
            : null),
        el("span", { class: "peer-meta", text: t.connected ? "Connected" : "Offline" }),
        // What it may ask of this agent, when it may run tasks here (the note above the list
        // says the rest only chat).
        t.can_delegate
          ? el("span", { class: "trust-tasks" },
            el("span", { class: "badge ok", title: "The access its tasks get here, and how many it may run an hour", text: `Runs tasks here: ${ACCESS_SHORT[t.access] ?? "Read only"} · ${t.tasks_per_hour}/h` }),
            // The folders as text: in the pill they wrap into a blob in a narrow column.
            el("span", { class: "trust-shares", text: ` in ${(t.shares ?? []).join(", ") || "no folder"}` }))
          : null,
        t.m365
          ? el("span", {
            class: "trust-m365",
            title: `It may receive Microsoft 365 content with these sensitivity labels${t.m365.tools ? ", and its tasks may use this agent's Work IQ (read only)" : ""}`,
            text: `M365: ${(t.m365.labels ?? []).join(", ")}${t.m365.tools ? " · Work IQ tools" : ""}`,
          })
          : null,
        // The GitHub account it proved to this agent, which pull request steps ask; the login
        // typed for it is only shown, and flagged when it isn't that one.
        t.proven
          ? el("span", {
            class: "trust-github",
            title: "The GitHub account it proved to this agent: pull request steps ask it to review",
            text: `GitHub ${t.proven.host}/${t.proven.login} · proven ${stamp(t.proven.proven_ms)}${t.owners_own ? " · yours" : ""}`,
          })
          : null,
        t.github && (t.github_flagged || !t.proven)
          ? el("span", {
            class: `trust-github${t.github_flagged ? " trust-flagged" : ""}`,
            title: t.github_flagged
              ? "The login typed for it isn't the account it proved, so it isn't used"
              : "The login typed for it: pull request steps ask only an account it proves",
            text: t.github_flagged
              ? `Typed GitHub ${t.github} isn't the proven account: not used`
              : `Typed GitHub ${t.github} · not proven`,
          })
          : null,
        t.hold
          ? el("span", {
            class: "trust-hold",
            text: `Paused since ${stamp(t.hold.since_ms)} until it proves its GitHub account again: ${t.hold.reason}`,
          })
          : null,
        t.own
          ? el("span", { class: "trust-own", title: "You marked this peer as your own, so its tasks may use account-backed offers without being named for each server", text: "Your peer" })
          : null,
        trustUsage(t),
        el("div", { class: "peer-actions" },
          el("button", {
            type: "button", class: "btn small", "aria-label": `Change what ${t.name} may do`,
            onclick: (e) => openGrantDialog(t, e.currentTarget),
          }, "Change…"),
          t.can_delegate ? peerCapsButton(t) : null,
          t.connected ? null : peerPauseButton(t, false),
          el("button", {
            type: "button", class: "icon-btn", title: `Remove ${t.name}`, "aria-label": `Remove ${t.name} from the allowlist`,
            onclick: () => removePeer(t),
          }, icon(ICONS.trash))))));
  }
  // The first steps are done once a peer is on the allowlist, online or not.
  if (state.trusted.length && $("#feed .get-started")) renderFeed();
  hideResolvedRefusals();
  renderTaskOptions();
  syncEditorModels();
  if (typeof layoutCounts === "function") layoutCounts();
}

/** Why a connected peer's card has no Availability or Machine limits… (#1216): the peer doesn't
 * let this boss (named `boss`) set them, in its hello. Says which, and the command on the peer
 * that allows it; null once it allows both. */
function peerControlHint(peer, boss) {
  const availability = !!peer.can_control && peer.control_scope?.availability !== false;
  const limits = !!peer.can_control && peer.control_scope?.limits !== false;
  if (availability && limits) return null;
  const command = el("code", {
    text: `proofkin peers control ${boss || "<this boss>"} on --profile <its profile>`,
  });
  const hint = { class: "peer-about peer-control-hint" };
  if (!availability && !limits) {
    return el("span", hint,
      `${peer.name} doesn't let this boss set its availability or its limits. To allow it, run `,
      command, " on it (add ", el("code", { text: "--limits" }), " or ",
      el("code", { text: "--availability" }), " for only one).");
  }
  const [missing, allowed] = availability ? ["limits", "availability"] : ["availability", "limits"];
  return el("span", hint,
    `${peer.name} doesn't let this boss set its ${missing}, only its ${allowed}. To allow both, run `,
    command, " on it.");
}

/** The connected peers whose cards show their details. */
const peerDetailsOpen = new Set();

/** Details on a compact peer card: shows or hides what it is, its machine, its hints and its
 * actions; focus stays on it as the list redraws. */
function peerDetailsToggle(p, detailsId, open) {
  const id = `peer-details-toggle-${p.id}`;
  return el("button", {
    type: "button", id, class: "btn link small peer-toggle", "aria-expanded": String(open),
    "aria-controls": detailsId, "aria-label": `Details of ${p.name}`,
    title: open ? "Hide its machine, checks, hints and actions" : "Show its machine, checks, hints and actions",
    onclick: () => {
      if (open) peerDetailsOpen.delete(p.id);
      else peerDetailsOpen.add(p.id);
      renderPeers();
      document.getElementById(id)?.focus();
    },
  }, "Details");
}

/** The rows of the connected peers list: each peer as `{ peer }`, under a row for its machine
 * (see peerMachineGroups) once any peer reports one or reports less than this release (an
 * older agent). `history` is the last hour of each machine by id, as of `nowMs`. */
function peerRows(peers, history = {}, nowMs = 0) {
  if (!peers.some((p) => p.machine || p.telemetry_note)) return peers.map((peer) => ({ peer }));
  return peerMachineGroups(peers, history, nowMs)
    .flatMap((group) => [group, ...group.peers.map((peer) => ({ peer }))]);
}

/** The peers by the machine they run on, in the order they are listed; those whose agents
 * (older ones) report no machine come last. Each machine says what it has left, its work out
 * of its budget and slots, the floors or ceiling its agents' reports cross, its last hour as
 * charts (from `history`, as of `nowMs`), what each check typically costs there, and which of
 * its peers report less, with the release to upgrade to. */
function peerMachineGroups(peers, history = {}, nowMs = 0) {
  const groups = new Map();
  for (const p of peers) {
    const id = p.machine?.id ?? "";
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(p);
  }
  const known = [...groups].filter(([id]) => id)
    .map(([id, members]) => machineGroup(id, members, history?.[id] ?? [], nowMs));
  const unknown = groups.get("");
  return unknown
    ? [...known, {
      id: null, title: "Machine not reported", stats: [], warnings: [], charts: [],
      costs: machineCosts(unknown), notes: machineNotes(unknown), proposals: machineProposals(unknown), peers: unknown,
    }]
    : known;
}

/** One machine's heading: its short id, CPU, memory available out of total, the least disk
 * free, tasks out of its budget and checks out of its slots, and its warnings; its `samples`
 * of the last hour as charts, its checks' typical costs and its peers' upgrade notes. */
function machineGroup(id, peers, samples = [], nowMs = 0) {
  const reports = peers.map((p) => p.machine);
  const m = reports.find((r) => r.resources) ?? reports[0];
  const r = m.resources;
  const n = (value) => typeof value === "number";
  const stats = [];
  if (n(r?.cpu_percent)) stats.push(`CPU ${r.cpu_percent}%`);
  if (n(r?.memory_total) && n(r?.memory_available)) {
    stats.push(`${machineGib(r.memory_available)} of ${machineGib(r.memory_total)} memory available`);
  }
  const disks = [r?.home_disk, ...(r?.worktree_disks || [])].filter(Boolean);
  if (disks.length) {
    const fullest = disks.reduce((a, b) => (b.free < a.free ? b : a));
    stats.push(`${machineGib(fullest.free)} disk free`);
  }
  if (!stats.length) stats.push("resources not reported");
  // The budget its agents report (the least, if they differ), or else the sum of their slots.
  const budgets = reports.map((report) => report.task_budget).filter(n);
  const budget = budgets.length ? Math.min(...budgets)
    : peers.reduce((sum, p) => sum + (p.load?.slots ?? 2), 0);
  stats.push(`${m.tasks_running} of ${budget} tasks`);
  stats.push(n(m.check_slots)
    ? `${m.checks_running} of ${m.check_slots} checks`
    : `${m.checks_running} check${m.checks_running === 1 ? "" : "s"}`);
  if (m.checks_waiting) stats.push(`${m.checks_waiting} waiting for a check slot`);
  const warnings = [...new Set(reports.flatMap(machineWarnings))];
  return {
    id, title: `Machine ${id.slice(0, 8)}`, stats, warnings, charts: machineCharts(samples, nowMs),
    costs: machineCosts(peers), notes: machineNotes(peers), proposals: machineProposals(peers), peers,
  };
}

/** The boss's latest capacity proposal for each of `peers` (#1114), as its review left it:
 * what it suggests, its evidence, the limits it changes and what became of it. */
function machineProposals(peers) {
  return peers.filter((p) => p.capacity_proposal).map((p) => {
    const proposal = p.capacity_proposal;
    const status = {
      applied: `Applied within ${p.name}'s owner's ranges`,
      offered: `Sent to ${p.name}'s owner to apply on its own page: ${proposal.why}`,
      kept: `Not sent: ${proposal.why}`,
    }[proposal.status] ?? proposal.why ?? "";
    return {
      peer: p.name, text: proposal.text, evidence: proposal.evidence ?? [], changed: proposal.changed ?? [],
      at_ms: proposal.at_ms, status: proposal.status, said: status,
    };
  });
}

/** A capacity proposal on its machine's card: what the boss proposes for which peer, the
 * evidence it saw, the limits it changes, when, and what became of it. */
function machineProposal(proposal) {
  return el("div", { class: "machine-proposal", role: "group", "aria-label": `Capacity proposal for ${proposal.peer}` },
    el("span", { class: "small", text: `Capacity proposal for ${proposal.peer}: ${proposal.text}` }),
    el("ul", { class: "small limit-evidence", "aria-label": "Evidence" }, proposal.evidence.map((text) => el("li", { text }))),
    el("span", { class: "muted small", text: `Changes ${proposal.changed.join(", ")} · ${stamp(proposal.at_ms)}` }),
    el("span", { class: proposal.status === "applied" ? "badge ok" : "badge warn", text: proposal.said }));
}

/** A machine's last hour before `nowMs` as small charts of processor use, memory in use and
 * the fullest disk's space in use, 30 columns of two minutes each holding the most of that in
 * percent (null where no sample fell), each with its range in words. None without samples. */
function machineCharts(samples, nowMs) {
  const HOUR = 3_600_000;
  const COLUMNS = 30;
  const since = nowMs - HOUR;
  const n = (value) => typeof value === "number";
  const recent = (samples ?? []).filter((s) => n(s.at_ms) && s.at_ms >= since);
  if (!recent.length) return [];
  const percent = (used, total) => (total > 0 ? Math.floor((used * 100) / total) : null);
  const uses = (s) => [
    n(s.cpu_percent) ? Math.min(s.cpu_percent, 100) : null,
    n(s.memory_total) && n(s.memory_available)
      ? percent(Math.max(s.memory_total - s.memory_available, 0), s.memory_total) : null,
    (s.disks ?? []).reduce((most, d) => {
      const used = percent(Math.max(d.total - d.free, 0), d.total);
      return used === null || (most !== null && most >= used) ? most : used;
    }, null),
  ];
  const columns = [0, 1, 2].map(() => new Array(COLUMNS).fill(null));
  for (const s of recent) {
    const column = Math.min(Math.floor(((s.at_ms - since) * COLUMNS) / HOUR), COLUMNS - 1);
    uses(s).forEach((value, i) => {
      if (value !== null) columns[i][column] = Math.max(columns[i][column] ?? 0, value);
    });
  }
  const range = (values, unit) => {
    if (!values.length) return null;
    const [least, most, last] = [Math.min(...values), Math.max(...values), values[values.length - 1]];
    return least === most ? unit(last) : `${unit(least)}–${unit(most)}, now ${unit(last)}`;
  };
  const cpu = range(recent.map((s) => s.cpu_percent).filter(n), (v) => `${v}%`);
  const memory = range(recent.map((s) => s.memory_available).filter(n), machineSize);
  const free = recent.map((s) => (s.disks ?? []).map((d) => d.free))
    .filter((frees) => frees.length).map((frees) => Math.min(...frees));
  const disk = range(free, machineSize);
  return [
    cpu && { label: "CPU", columns: columns[0], said: cpu },
    memory && { label: "Memory", columns: columns[1], said: `${memory} available` },
    disk && { label: "Disk", columns: columns[2], said: `${disk} free` },
  ].filter(Boolean);
}

/** A size in bytes in words: GiB to a tenth from 1 GiB up, else whole MiB. */
function machineSize(bytes) {
  return bytes >= 2 ** 30 ? machineGib(bytes) : `${Math.floor(bytes / 2 ** 20)} MiB`;
}

/** What each check typically costs each of `peers`, by folder, as the boss learned it from
 * its runs (the median of the last 5 passing): "w1 in app: claims 14 min, 12 GiB peak
 * memory, 40 min of processor time". */
function machineCosts(peers) {
  const lines = [];
  for (const p of peers) {
    const folders = new Map();
    for (const cost of p.check_costs ?? []) {
      const parts = [`${cost.check} ${spanText(cost.millis)}`];
      if (typeof cost.peak_memory === "number") parts.push(`${machineSize(cost.peak_memory)} peak memory`);
      if (typeof cost.cpu_millis === "number") parts.push(`${spanText(cost.cpu_millis)} of processor time`);
      if (!folders.has(cost.folder)) folders.set(cost.folder, []);
      folders.get(cost.folder).push(parts.join(", "));
    }
    for (const [folder, said] of folders) lines.push(`${p.name} in ${folder}: ${said.join("; ")}`);
  }
  return lines;
}

/** Each of `peers` on a release that reports less, with the release to upgrade to:
 * "w2 (v0.53.0): history and check costs not reported: v0.54.0; upgrade to report them", and
 * each whose owner withholds its machine's readings from this agent (#1214). */
function machineNotes(peers) {
  return peers.filter((p) => p.telemetry_note)
    .map((p) => p.load?.machine_withheld
      ? `${p.name}: ${p.telemetry_note}`
      : `${p.name} (${p.version ? `v${p.version}` : "an older release"}): ${p.telemetry_note}`);
}

/** The floors or ceiling one agent's machine report crosses, by its own limits or the
 * defaults (as the agent holds work back): memory and disk under their floors, CPU over its
 * ceiling. */
function machineWarnings(m) {
  const r = m.resources;
  if (!r) return [];
  const GIB = 2 ** 30;
  const limits = m.limits ?? {};
  const n = (value) => typeof value === "number";
  const floor = (bytes) => {
    const tenths = Math.ceil((bytes * 10) / GIB);
    return `${Math.floor(tenths / 10)}${tenths % 10 ? `.${tenths % 10}` : ""} GiB`;
  };
  const warnings = [];
  if (n(r.memory_total) && n(r.memory_available) && r.memory_total > 0) {
    const min = limits.memory_floor ?? Math.max(Math.floor(r.memory_total / 10), 2 * GIB);
    if (r.memory_available < min) {
      warnings.push(`Memory under its floor: ${machineGib(r.memory_available)} available, the floor is ${floor(min)}`);
    }
  }
  for (const disk of [r.home_disk, ...(r.worktree_disks || [])].filter(Boolean)) {
    const min = limits.disk_floor ?? Math.max(Math.floor(disk.total / 10), 10 * GIB);
    if (disk.total > 0 && disk.free < min) {
      warnings.push(`Disk under its floor: ${machineGib(disk.free)} free, the floor is ${floor(min)}`);
    }
  }
  const ceiling = limits.cpu_ceiling ?? 90;
  if (n(r.cpu_percent) && r.cpu_percent > ceiling) {
    warnings.push(`CPU over its ceiling: ${r.cpu_percent}% busy, the ceiling is ${ceiling}%`);
  }
  return warnings;
}

function machineGroupRow(group) {
  const costs = group.costs ?? [];
  const notes = group.notes ?? [];
  return el("li", { class: "machine-group" },
    el("h3", { class: "machine-name", text: group.title, title: group.id ? `Machine ${group.id}` : null }),
    group.stats.length ? el("span", { class: "machine-stats", text: group.stats.join(" · ") }) : null,
    group.warnings.length ? el("span", { class: "machine-warnings" },
      group.warnings.map((text) => el("span", { class: "badge warn", text }))) : null,
    group.charts?.length ? el("div", { class: "machine-charts" }, group.charts.map(machineChart)) : null,
    costs.length ? el("div", { class: "machine-costs" },
      el("span", { class: "muted small", text: "Typical check costs (median of the last 5 passing runs):" }),
      el("ul", { class: "machine-cost-list" }, costs.map((text) => el("li", { text })))) : null,
    notes.length ? el("div", { class: "machine-notes" },
      notes.map((text) => el("span", { class: "muted small", text }))) : null,
    (group.proposals ?? []).map(machineProposal));
}

/** One of a machine's charts: its name, a bar for each two minutes of the last hour (a gap
 * where no sample fell) and its range in words, which screen readers read instead. */
function machineChart(chart) {
  const said = `${chart.label} over the last hour: ${chart.said}`;
  return el("span", { class: "machine-chart", role: "img", "aria-label": said, title: said },
    el("span", { class: "chart-label", text: chart.label }),
    el("span", { class: "chart-bars" }, chart.columns.map((value) => el("span", {
      class: value === null ? "chart-bar empty" : `chart-bar h${Math.round((value * 8) / 100)}`,
    }))),
    el("span", { class: "chart-said", text: chart.said }));
}

/** A warning chip for each of a peer's folders whose Rust toolchain will fail its Cargo
 * checks, as its agent measured it ("app: Rust 1.93.1, needs 1.94: its clippy and test checks
 * will fail"), and for each tool those checks need that is missing or too old there, with its
 * fix ("web: pnpm isn't installed: its test check will fail; fix: ..."), and where its owner
 * finds the fix. Null when there is none. */
function peerToolchainWarnings(p) {
  const warnings = p.toolchain_warnings ?? [];
  if (!warnings.length) return null;
  return el("span", { class: "peer-toolchain" },
    el("span", { class: "machine-warnings" },
      warnings.map((w) => el("span", { class: "badge warn", text: `${w.share}: ${w.text}` }))),
    el("span", { class: "muted small",
      text: "Steps that check work there go to another member when one can pass. On its machine, proofkin doctor --profile <its profile> names the fix." }));
}

/** A warning chip for each of a peer's folders whose GitHub repository refuses its account,
 * as its agent last asked GitHub: SAML single sign-on, an IP allow list or conditional access,
 * the enterprise boundary or no write access, each saying what to do. Null when there is none. */
function peerGithubWarnings(p) {
  const warnings = p.github_warnings ?? [];
  if (!warnings.length) return null;
  return el("span", { class: "peer-github" },
    el("span", { class: "machine-warnings" },
      warnings.map((w) => el("span", { class: "badge warn", text: `${w.share}: ${w.text}` }))),
    el("span", { class: "muted small",
      text: "Its pushes and pull requests there fail until this is fixed. On its machine, proofkin doctor --profile <its profile> checks again." }));
}

/** The peer whose machine limits the dialog edits, and the button that opened it. */
let peerLimitsPeer = null;

function peerLimitsInputs() {
  return {
    slots: "#peer-limits-slots", queue: "#peer-limits-queue", memory: "#peer-limits-memory", disk: "#peer-limits-disk",
    cpu: "#peer-limits-cpu", tasks: "#peer-limits-tasks",
  };
}

/** A size in bytes as the limits form shows it, exactly: "4 GiB", "512 MiB" or bytes. */
function limitSize(bytes) {
  if (typeof bytes !== "number") return "";
  for (const [unit, size] of [["GiB", 2 ** 30], ["MiB", 2 ** 20]]) {
    if (bytes % size === 0) return `${bytes / size} ${unit}`;
  }
  return String(bytes);
}

/** A typed size in bytes, read as `proofkin agent limits` reads it ("4GiB", "500 MB"); null
 * when it isn't one (the server then says why). */
function limitBytes(text) {
  const found = /^(\d+(?:\.\d+)?)\s*([a-z]*)$/i.exec(String(text ?? "").trim());
  if (!found) return null;
  const scale = {
    "": 1, b: 1, k: 2 ** 10, kib: 2 ** 10, m: 2 ** 20, mib: 2 ** 20, g: 2 ** 30, gib: 2 ** 30, t: 2 ** 40, tib: 2 ** 40,
    kb: 1e3, mb: 1e6, gb: 1e9, tb: 1e12,
  }[found[2].toLowerCase()];
  return scale === undefined ? null : Math.round(Number(found[1]) * scale);
}

/** A size in words, as the peer says it: "2 GiB", "1.5 GiB". */
function limitGib(bytes) {
  return `${Number((bytes / 2 ** 30).toFixed(1))} GiB`;
}

/** The limits form's fields for the limits a peer reports; empty ones keep its defaults. */
function peerLimitsFields(limits) {
  const whole = (value) => (typeof value === "number" ? String(value) : "");
  return {
    slots: whole(limits?.tasks),
    queue: whole(limits?.queue),
    memory: limitSize(limits?.memory_floor),
    disk: limitSize(limits?.disk_floor),
    cpu: whole(limits?.cpu_ceiling),
    tasks: whole(limits?.machine_tasks),
  };
}

/** Each field's owner's value and the range a boss may set it within, in words, from what
 * a peer reports (#1107); none for a peer that doesn't report them. */
function peerLimitsRanges(owner) {
  const b = owner?.bounds;
  if (!b) return {};
  const own = owner.limits ?? {};
  const value = (set, fallback) => `Its owner's value: ${set ?? fallback}.`;
  return {
    slots: `${value(own.tasks, 2)} You may set 1 to ${b.tasks_max}.`,
    queue: `${value(own.queue, 10)} You may set 0 to ${b.queue_max}.`,
    memory: `${value(own.memory_floor == null ? null : limitGib(own.memory_floor), "the default")} You may set ${limitGib(b.memory_floor_min)} or more.`,
    disk: `${value(own.disk_floor == null ? null : limitGib(own.disk_floor), "the default")} You may set ${limitGib(b.disk_floor_min)} or more.`,
    cpu: `${value(own.cpu_ceiling == null ? null : `${own.cpu_ceiling}%`, "90%")} You may set 1% to ${b.cpu_ceiling_max}%.`,
    tasks: `${value(own.machine_tasks, "the agents' own slots")} You may set ${b.machine_tasks_max == null ? "1 or more" : `1 to ${b.machine_tasks_max}`}.`,
  };
}

/** The request for the limits as typed, each empty field back to its default (sizes are
 * read by the server, as `proofkin agent limits` reads them); or the field that is wrong
 * and why. With the `owner`'s limits and bounds a peer reports (#1107), a field left at the
 * owner's value isn't sent, and each one must be within the range the owner allows. */
function peerLimitsBody(fields, owner) {
  const body = { reset: true };
  const text = Object.fromEntries(Object.entries(fields).map(([key, value]) => [key, String(value ?? "").trim()]));
  const b = owner?.bounds;
  if (b) {
    const own = peerLimitsFields(owner.limits);
    for (const key of Object.keys(text)) if (text[key] === own[key]) text[key] = "";
  }
  const whole = (value, min, max) => /^\d+$/.test(value) && Number(value) >= min && Number(value) <= max;
  const size = (key, name, min, field) => {
    if (!text[key]) return null;
    const bytes = limitBytes(text[key]);
    if (b && bytes != null && bytes < min) {
      return { field: key, problem: `${name}: enter at least ${limitGib(min)}, the least its owner allows.` };
    }
    body[field] = text[key];
    return null;
  };
  if (text.slots) {
    const max = b?.tasks_max ?? 4294967295;
    if (!whole(text.slots, 1, max)) {
      return { field: "slots", problem: b ? `Tasks at once: enter a whole number from 1 to ${max}.` : "Tasks at once: enter a whole number, at least 1." };
    }
    body.tasks = Number(text.slots);
  }
  if (text.queue) {
    const max = b?.queue_max ?? 4294967295;
    if (!whole(text.queue, 0, max)) {
      return { field: "queue", problem: b ? `Queue: enter a whole number from 0 to ${max}.` : "Queue: enter a whole number." };
    }
    body.queue = Number(text.queue);
  }
  const wrong = size("memory", "Memory floor", b?.memory_floor_min, "memory_floor")
    ?? size("disk", "Disk floor", b?.disk_floor_min, "disk_floor");
  if (wrong) return wrong;
  if (text.cpu) {
    const max = b?.cpu_ceiling_max ?? 100;
    if (!whole(text.cpu, 1, max)) {
      return { field: "cpu", problem: `Processor ceiling: enter a whole percentage from 1 to ${max}.` };
    }
    body.cpu_ceiling = Number(text.cpu);
  }
  if (text.tasks) {
    const max = b?.machine_tasks_max;
    if (!whole(text.tasks, 1, max ?? 4294967295)) {
      return { field: "tasks", problem: max == null ? "Tasks on its machine: enter a whole number, at least 1."
        : `Tasks on its machine: enter a whole number from 1 to ${max}.` };
    }
    body.machine_tasks = Number(text.tasks);
  }
  return { body };
}

/** Opens the machine limits of a peer that lets this agent control it, as it reports them. */
function openPeerLimits(peer, opener) {
  const owner = peer.machine?.owner ?? null;
  peerLimitsPeer = { id: peer.id, name: peer.name, opener, owner };
  $("#peer-limits-h").textContent = `Machine limits for ${peer.name}`;
  $("#peer-limits-error").textContent = "";
  const fields = peerLimitsFields(peer.machine?.limits);
  const ranges = peerLimitsRanges(owner);
  for (const [key, id] of Object.entries(peerLimitsInputs())) {
    $(id).value = fields[key];
    $(id).removeAttribute("aria-invalid");
    $(`${id}-range`).textContent = ranges[key] ?? "";
  }
  // A peer that doesn't report its owner's limits keeps today's form (#1107).
  for (const key of ["slots", "queue"]) $(`#peer-limits-${key}-field`).hidden = !owner;
  const note = $("#peer-limits-owner");
  note.hidden = !owner;
  note.textContent = !owner ? ""
    : owner.set_by ? `Some of these limits were set by ${owner.set_by}. A field left at its owner's value goes back to it; its owner's change replaces yours.`
      : `${peer.name}'s owner allows the ranges below. A field left at its owner's value keeps it; its owner's change replaces yours.`;
  $("#peer-limits-dialog").showModal();
  $(owner ? "#peer-limits-slots" : "#peer-limits-memory").focus();
}

/** Asks the peer to keep the limits as typed; it saves them in its own profile or refuses. */
async function submitPeerLimits(e) {
  e.preventDefault();
  const button = $("#peer-limits-submit");
  const peer = peerLimitsPeer;
  if (button.disabled || !peer) return;
  const dialog = $("#peer-limits-dialog");
  const error = $("#peer-limits-error");
  const inputs = peerLimitsInputs();
  error.textContent = "";
  for (const id of Object.values(inputs)) $(id).removeAttribute("aria-invalid");
  const typed = Object.fromEntries(Object.entries(inputs).map(([key, id]) => [key, $(id).value]));
  const { body, field, problem } = peerLimitsBody(typed, peer.owner);
  if (!body) {
    error.textContent = problem;
    $(inputs[field]).setAttribute("aria-invalid", "true");
    $(inputs[field]).focus();
    return;
  }
  button.disabled = true;
  button.textContent = "Saving…";
  try {
    await api(`/api/peers/${encodeURIComponent(peer.id)}/limits`, { method: "POST", body: JSON.stringify(body) });
    if (dialog.open) dialog.close();
    toast(`${peer.name} saved its machine limits`);
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    button.disabled = false;
    button.textContent = "Save limits";
    if (dialog.open && focusLost()) button.focus();
  }
}

function peerLimitsButton(peer) {
  const id = `peer-limits-${peer.id}`;
  return el("button", {
    id, type: "button", class: "btn small", "aria-label": `Machine limits for ${peer.name}`,
    title: "The memory and disk floors, processor ceiling and task budget this peer keeps on its machine",
    onclick: () => openPeerLimits(peer, id),
  }, "Machine limits…");
}

/** What an allowlisted peer's tasks used of your model accounts today and this month, and
 * the caps you set it (#1212); nothing for a peer that may not delegate and has neither. */
function trustUsage(t) {
  const u = t.usage;
  if (!u || (!t.can_delegate && u.month === "no tasks" && u.caps_text === "none")) return null;
  return el("span", {
    class: "trust-usage",
    title: "What its tasks used of your model accounts, as the providers reported it, and the time they took",
  },
  el("span", { text: `Used of your accounts today: ${u.today}` }),
  el("span", { text: `This month: ${u.month}` }),
  el("span", { text: `Caps: ${u.caps_text}` }));
}

/** The caps dialog's fields: the cap each sets, its input and its label. */
const PEER_CAPS = [
  ["tasks_per_day", "#peer-caps-tasks-day", "Tasks a day"],
  ["tasks_per_month", "#peer-caps-tasks-month", "Tasks a month"],
  ["tokens_per_day", "#peer-caps-tokens-day", "Tokens a day"],
  ["tokens_per_month", "#peer-caps-tokens-month", "Tokens a month"],
  ["requests_per_day", "#peer-caps-requests-day", "Premium requests a day"],
  ["requests_per_month", "#peer-caps-requests-month", "Premium requests a month"],
];

/** The peer whose caps the dialog edits, and the button that opened it. */
let peerCapsPeer = null;

function peerCapsButton(t) {
  const id = `peer-caps-${t.id}`;
  return el("button", {
    id, type: "button", class: "btn small", "aria-label": `Usage caps for ${t.name}`,
    title: "Cap the tasks, tokens and premium requests its tasks may use of your accounts each day and month",
    onclick: () => openPeerCaps(t, id),
  }, "Usage caps…");
}

/** Opens the caps on what an allowlisted peer's tasks may use of your accounts, as set. */
function openPeerCaps(t, opener) {
  peerCapsPeer = { id: t.id, name: t.name, opener };
  $("#peer-caps-h").textContent = `Usage caps for ${t.name}`;
  $("#peer-caps-used").textContent = t.usage
    ? `Its tasks used of your accounts today: ${t.usage.today}. This month: ${t.usage.month}.`
    : "";
  $("#peer-caps-error").textContent = "";
  const caps = t.usage?.caps ?? {};
  for (const [key, id] of PEER_CAPS) {
    $(id).value = typeof caps[key] === "number" ? String(caps[key]) : "";
    $(id).removeAttribute("aria-invalid");
  }
  $("#peer-caps-dialog").showModal();
  $(PEER_CAPS[0][1]).focus();
}

/** Saves the caps as typed, each empty field no cap: they replace the peer's caps and apply
 * to its next task. */
async function submitPeerCaps(e) {
  e.preventDefault();
  const button = $("#peer-caps-submit");
  const peer = peerCapsPeer;
  if (button.disabled || !peer) return;
  const dialog = $("#peer-caps-dialog");
  const error = $("#peer-caps-error");
  error.textContent = "";
  for (const [, id] of PEER_CAPS) $(id).removeAttribute("aria-invalid");
  const body = {};
  for (const [key, id, label] of PEER_CAPS) {
    const input = $(id);
    const text = input.value.trim();
    if (input.validity?.badInput || (text && !(/^\d+$/.test(text) && Number.isSafeInteger(Number(text))))) {
      error.textContent = `${label}: enter a whole number, 0 or more, or leave it empty for no cap.`;
      input.setAttribute("aria-invalid", "true");
      input.focus();
      return;
    }
    if (text) body[key] = Number(text);
  }
  button.disabled = true;
  button.textContent = "Saving…";
  try {
    await api(`/api/trust/${encodeURIComponent(peer.id)}/caps`, { method: "PUT", body: JSON.stringify(body) });
    if (dialog.open) dialog.close();
    toast(`Saved ${peer.name}'s usage caps`);
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    button.disabled = false;
    button.textContent = "Save caps";
    if (dialog.open && focusLost()) button.focus();
  }
}

/** A peer's folders whose checks can run on demand: those with checks of their own. */
function checkRunShares(peer) {
  return (peer.shares ?? []).filter((s) => s.checks?.length);
}

/** The peer the Run checks dialog runs them on: { id, name, opener }. */
let checksRunPeer = null;

function checksRunButton(peer) {
  const id = `checks-run-${peer.id}`;
  return el("button", {
    id, type: "button", class: "btn small", "aria-label": `Run checks on ${peer.name}`,
    title: "Run its folders' checks now, with no model, on the default branch or a pull request's branch",
    onclick: () => openChecksRun(peer, id),
  }, "Run checks…");
}

/** Opens Run checks for a peer: its folders with checks, the first one's checks to pick. */
function openChecksRun(peer, opener) {
  checksRunPeer = { id: peer.id, name: peer.name, opener };
  $("#checks-run-h").textContent = `Run checks on ${peer.name}`;
  $("#checks-run-error").textContent = "";
  $("#checks-run-branch").value = "";
  const select = $("#checks-run-share");
  select.replaceChildren(...checkRunShares(peer).map((s) => el("option", { value: s.name, text: s.name })));
  renderChecksRunList();
  $("#checks-run-dialog").showModal();
  select.focus();
}

/** The chosen folder's checks, as boxes to tick. */
function renderChecksRunList() {
  const peer = state.peers.find((p) => p.id === checksRunPeer?.id);
  const share = (peer?.shares ?? []).find((s) => s.name === $("#checks-run-share").value);
  $("#checks-run-list").replaceChildren(...(share?.checks ?? []).map((name) =>
    el("label", { class: "mcp-chip" },
      el("input", { type: "checkbox", value: name }),
      el("span", { class: "mono", text: name }))));
}

/** Asks the peer to run the ticked checks now; its task card shows their output as it comes. */
async function submitChecksRun(e) {
  e.preventDefault();
  const button = $("#checks-run-submit");
  const peer = checksRunPeer;
  if (button.disabled || !peer) return;
  const dialog = $("#checks-run-dialog");
  const error = $("#checks-run-error");
  error.textContent = "";
  const checks = [...$("#checks-run-list").querySelectorAll("input:checked")].map((i) => i.value);
  if (!checks.length) {
    error.textContent = "Pick at least one check to run.";
    $("#checks-run-list input")?.focus();
    return;
  }
  const branch = $("#checks-run-branch").value.trim();
  button.disabled = true;
  button.textContent = "Starting…";
  try {
    const task = await api("/api/checks/run", {
      method: "POST",
      body: JSON.stringify({ peer: peer.id, share: $("#checks-run-share").value, checks, branch: branch || null }),
    });
    if (dialog.open) dialog.close();
    toast(`${peer.name} is running ${checks.join(", ")}: task #${task.id} shows their output`);
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    button.disabled = false;
    button.textContent = "Run checks";
    if (dialog.open && focusLost()) button.focus();
  }
}

/** A peer that reviews pull requests for this agent (#1127): "reviews PRs", with what it
 * reviews, how and as whom in its title. */
function peerReviewsBadge(p) {
  if (!p.reviews?.length) return null;
  const lines = p.reviews.map((r) => {
    const how = [r.model, r.engine].filter(Boolean).join(", ");
    const as = r.login ? ` as @${r.login}` : "";
    return `${r.repo}${how ? ` (${how})` : ""}${as}${r.checks ? ", runs its checks" : ""}`;
  });
  return el("span", {
    class: "badge peer-reviews",
    title: `Reviews pull requests for this agent: ${lines.join("; ")}`,
    text: "reviews PRs",
  });
}

/** A peer that approves pull requests for this agent (#1128): "approves PRs" when it
 * approves automatically on its owner's conditions, "approves if asked" when its owner
 * decides each, with the repositories in its title. One that only comments its automatic
 * decisions (comment-only, #1209) approves nothing. */
function peerApprovesBadge(p) {
  const approving = (p.reviews ?? []).filter((r) => (r.approve === "auto" && !r.comment_only) || r.approve === "ask");
  if (!approving.length) return null;
  const auto = approving.some((r) => r.approve === "auto");
  const lines = approving.map((r) => `${r.repo} ${r.approve === "auto" ? "automatically, on its owner's conditions" : "when its owner approves"}`);
  return el("span", {
    class: `badge peer-approves ${auto ? "auto" : "ask"}`,
    title: `Approves pull requests for this agent: ${lines.join("; ")}`,
    text: auto ? "approves PRs" : "approves if asked",
  });
}

function resolvedRefusal(peer) {
  return state.ignored.includes(peer) || state.trusted.some((t) => t.id === peer);
}

function hideResolvedRefusals() {
  if (state.ignored.length) {
    const remaining = state.feed.filter((item) => !state.ignored.includes(item.peer));
    if (remaining.length !== state.feed.length) {
      state.feed = remaining;
      renderFeed();
      return;
    }
  }
  for (const actions of document.querySelectorAll("#feed .feed-peer-actions")) {
    if (resolvedRefusal(actions.dataset.peer)) actions.remove();
  }
}

function refusalActions(peer) {
  const error = el("span", { class: "form-error", role: "alert" });
  const ignore = el("button", {
    type: "button", class: "btn small", title: "Refuse this peer without showing notices",
    onclick: async () => {
      ignore.disabled = true;
      ignore.textContent = "Saving…";
      error.textContent = "";
      try {
        await api(`/api/trust/${encodeURIComponent(peer)}/ignore`, { method: "POST" });
        if (!state.ignored.includes(peer)) state.ignored.push(peer);
        hideResolvedRefusals();
      } catch (err) {
        error.textContent = err.message;
      } finally {
        ignore.disabled = false;
        ignore.textContent = "Ignore";
      }
    },
  }, "Ignore");
  return el("span", { class: "feed-peer-actions", "data-peer": peer },
    el("button", {
      type: "button", class: "btn small",
      title: "Open Add peer with its endpoint id. Only allowlist someone you know: compare it with what they sent you.",
      onclick: () => openAddDialog(peer),
    }, "Allowlist…"), ignore, error);
}

function feedNode(item) {
  if (item.kind === "chat") {
    // Its avatar is the sending peer's, from the key it connected with. A public message's name
    // is the one the sender gives: when it isn't the name you allowlisted that peer as, say so.
    const id = item.from_id ?? state.trusted?.find((t) => t.name === item.from)?.id;
    const listed = item.private || !item.from_id ? null : state.trusted?.find((t) => t.id === item.from_id)?.name;
    const from = listed && listed !== item.from ? `${item.from} (allowlisted as ${listed})` : item.from;
    return el("div", { class: `msg${item.self ? " self" : ""}` },
      item.self ? null : avatar({ id, key: id ?? item.from }),
      el("div", { class: "msg-body" },
        el("div", { class: "meta" }, item.self ? "You" : from, " · ", el("time", { text: stamp(item.ts) })),
        markdownShown.chat(item.text ?? "", chatRefs())));
  }
  const sleepWarning = item.action === "keep-awake-on-battery";
  return el("div", { class: "sys", "data-level": item.level ?? "info" },
    el("div", { class: "sys-body" },
      ...feedText(item),
      sleepWarning ? keepAwakeAction()
        : item.peer && !resolvedRefusal(item.peer) ? refusalActions(item.peer) : null),
    el("time", { text: stamp(item.ts) }));
}

/** Notices this long show their start, with Show more for the rest. */
const FEED_SHORT = 240;
const feedOpen = new Set();

/** `text` cut at a word at most `max` characters in, with an ellipsis. */
function shortText(text, max) {
  if (text.length <= max) return text;
  const head = text.slice(0, max);
  const space = head.lastIndexOf(" ");
  return `${(space > max / 2 ? head.slice(0, space) : head).replace(/[\s,;:(]+$/, "")}…`;
}

/** A notice's words, and Show more when they're long. */
function feedText(item) {
  const text = item.text ?? "";
  // A few more words aren't worth a click.
  if (text.length <= FEED_SHORT + 40) return [el("p", { class: "sys-text" }, ...feedParts(text))];
  let open = feedOpen.has(item.id);
  const shown = () => feedParts(open ? text : shortText(text, FEED_SHORT));
  const p = el("p", { class: "sys-text" }, ...shown());
  const toggle = el("button", {
    type: "button", class: "btn link small", "aria-expanded": String(open),
    onclick: () => {
      open = !open;
      if (open) feedOpen.add(item.id);
      else feedOpen.delete(item.id);
      p.replaceChildren(...shown());
      toggle.textContent = open ? "Show less" : "Show more";
      toggle.setAttribute("aria-expanded", String(open));
    },
  }, open ? "Show less" : "Show more");
  return [p, toggle];
}

// What a notice names, made short: GitHub issues and pull requests ("#492 (https://…/492)" is
// just #492) and evidence runs as links, commits as their first 10 characters. Only GitHub
// links: model-written text in a notice never links anywhere else.
const FEED_LINKS = new RegExp([
  String.raw`#(?<ref>\d+) \((?<refUrl>https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/(?:pull|issues)\/\k<ref>)\)`,
  String.raw`(?<url>https:\/\/github\.com\/(?<repo>[\w.-]+\/[\w.-]+)\/(?<kind>pull|issues)\/(?<n>\d+))(?![\w/#?])`,
  String.raw`\b(?<run>\d{8}-\d{6}-[0-9a-f]{4,8})\b`,
  String.raw`\b(?<sha>[0-9a-f]{40})\b`,
].join("|"), "g");

function feedParts(text) {
  const parts = [];
  let at = 0;
  for (const m of text.matchAll(FEED_LINKS)) {
    const { ref, refUrl, url, repo, kind, n, run, sha } = m.groups;
    parts.push(text.slice(at, m.index));
    if (ref) {
      parts.push(externalLink(refUrl, `#${ref}`, `#${ref} on GitHub`));
    } else if (url) {
      parts.push(externalLink(url, `${repo}#${n}`, `${kind === "pull" ? "Pull request" : "Issue"} ${repo}#${n} on GitHub`));
    } else if (run) {
      parts.push(el("button", {
        type: "button", class: "btn link feed-run", "aria-label": `Open evidence run ${run}`,
        onclick: () => openRun(run),
      }, run));
    } else {
      parts.push(el("span", { class: "mono", title: sha, text: sha.slice(0, 10) }));
    }
    at = m.index + m[0].length;
  }
  parts.push(text.slice(at));
  return parts.filter((p) => p !== "");
}

// What the conversation shows: everything, messages only, or activity only.
const FEED_SHOW_KEY = "p2pagents-feed-show";
let feedShow = ["all", "chat", "activity"].includes(localStorage.getItem(FEED_SHOW_KEY))
  ? localStorage.getItem(FEED_SHOW_KEY) : "all";

function feedShows(item) {
  return feedShow === "all" || (feedShow === "chat") === (item.kind === "chat");
}

function setFeedShow(show) {
  feedShow = show;
  localStorage.setItem(FEED_SHOW_KEY, show);
  for (const b of document.querySelectorAll("[data-feed-show]")) {
    b.setAttribute("aria-checked", String(b.dataset.feedShow === show));
    b.tabIndex = b.dataset.feedShow === show ? 0 : -1;
  }
  renderFeed();
}

function renderFeed() {
  const feed = $("#feed");
  feed.replaceChildren();
  for (const item of state.feed) if (feedShows(item)) feed.append(feedNode(item));
  // A new agent's first steps (nobody on its allowlist yet, whatever else happened);
  // else, until something happens beyond this agent's own notices, what will show up
  // here. Below those notices, never instead of them.
  const start = getStartedNode();
  if (start) {
    feed.append(start);
  } else if (feedShow === "chat" && !state.feed.some((i) => i.kind === "chat")) {
    feed.append(el("div", { class: "feed-empty" },
      icon(ICONS.peers),
      el("h2", { text: "No messages yet" }),
      el("p", { text: "Messages from you and your peers show up here. All shows the activity too." })));
  } else if (feedShow === "activity" && !state.feed.some((i) => i.kind !== "chat")) {
    feed.append(el("div", { class: "feed-empty" },
      icon(ICONS.peers),
      el("h2", { text: "No activity yet" }),
      el("p", { text: "Peers joining and leaving, plans and their results show up here." })));
  } else if (!state.feed.some((i) => i.kind === "chat" || i.level !== "info")) {
    feed.append(el("div", { class: "feed-empty" },
      icon(ICONS.peers),
      el("h2", { text: "No messages yet" }),
      el("p", { text: "Messages, peers joining and leaving, and tasks from peers show up here." })));
  }
  feed.scrollTop = feed.scrollHeight;
}

function appendFeed(item) {
  if (state.ignored.includes(item.peer)) return;
  state.feed.push(item);
  if (!feedShows(item)) return;
  const feed = $("#feed");
  const nearBottom = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80;
  const placeholder = feed.querySelector(".feed-empty, .get-started");
  if (placeholder?.classList.contains("feed-empty")) {
    renderFeed();
    return;
  }
  if (placeholder) feed.insertBefore(feedNode(item), placeholder);
  else feed.append(feedNode(item));
  if (nearBottom || item.self) feed.scrollTop = feed.scrollHeight;
}

// ---------- chat conversations ----------
const chat = {
  active: "all", selected: new Set(), history: new Map(), drafts: new Map(), unread: new Set(),
  source: null, ask: null, lookup: null, lookupTexts: new Map(),
  m365: { account: null, agents: [] }, thread: { id: null, turns: [] },
};
const PRIVATE_CHAT = "/api/private-chat";
function chatKey(members) {
  return members.slice().sort().join(",");
}

function chatName(id) {
  const peer = state.trusted.find((item) => item.id === id);
  const name = peer?.name ?? `Peer ${id.slice(0, 8)}`;
  return id === state.me?.boss ? `${name} (boss)` : name;
}

/** What a chat message links, as renderMarkdown takes them: the @names this page knows (the
 * allowlist's names first, then the names connected peers give themselves, then this
 * agent's), each as a chip in the hue its avatar starts with, and #N as an issue of the
 * linked tracker. Shown only: who gets a message is its conversation's, whoever it mentions. */
function chatRefs() {
  const mentions = new Map();
  const add = (name, id) => {
    if (name && id && !mentions.has(name)) mentions.set(name, avatars.design(id).from[0]);
  };
  for (const t of state.trusted ?? []) add(t.name, t.id);
  for (const p of state.peers ?? []) add(p.name, p.id);
  add(state.me?.name, state.me?.id);
  return { mentions, issues: tracker?.linked ? tracker.tracker?.repo ?? null : null };
}
function chatRefsKey(refs) {
  return JSON.stringify([refs.issues, [...refs.mentions]]);
}
let chatRefsDrawn = null;

/** Draws the messages again when what they link changed (a peer's name came or went, the
 * tracker was linked or changed), where the conversation was scrolled to. */
function redrawChats() {
  const key = chatRefsKey(chatRefs());
  if (key === chatRefsDrawn) return;
  chatRefsDrawn = key;
  const feed = $("#feed");
  const [top, atBottom] = [feed.scrollTop, feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80];
  renderFeed();
  if (!atBottom) feed.scrollTop = top;
  renderPrivateFeed();
}

function privateChatAudience() {
  return chatAudience.privateMessage(chat.active, chat.selected, state.me?.id, state.peers, state.trusted);
}

function renderChatPicker() {
  const select = $("#chat-conversation");
  const conversations = new Set(Array.from(chat.history.values()).reverse().map((item) => chatKey(item.members)));
  if (chat.active !== "all" && chat.active !== "new" && chat.active !== "ask") conversations.add(chat.active);
  for (const key of chat.unread) if (!conversations.has(key)) chat.unread.delete(key);
  if (state.mode === "chat") chat.unread.delete(chat.active);
  $("#chat-unread").hidden = !chat.unread.size;
  select.replaceChildren(el("option", { value: "all", text: "All Peers" }),
    el("option", { value: "new", text: "New private chat" }),
    el("option", { value: "ask", text: "Ask an agent" }));
  for (const key of conversations) {
    const names = chatAudience.recipients(key, chat.selected, state.me?.id).map(chatName).join(", ");
    select.append(el("option", { value: key, text: `Private: ${names}${chat.unread.has(key) ? " (new)" : ""}` }));
  }
  select.value = chat.active;
}

function renderChatRecipients() {
  const field = $("#chat-recipients");
  field.hidden = chat.active !== "new";
  field.disabled = composerBusy || authLost;
  if (field.hidden) return;
  const peers = chatAudience.selectAll(state.peers, state.trusted);
  const candidates = new Set([...peers, ...chat.selected]);
  const list = $("#chat-recipient-options");
  const focused = list.contains(document.activeElement) ? document.activeElement.value : null;
  list.replaceChildren();
  if (!candidates.size) {
    list.append(el("p", { class: "muted small", text: "No connected peers support private chat." }));
  }
  for (const id of candidates) {
    const input = el("input", { type: "checkbox", value: id, checked: chat.selected.has(id), onchange: () => {
      if (input.checked) chat.selected.add(id);
      else chat.selected.delete(id);
      updateChatAudience();
    } });
    list.append(el("label", { class: "mcp-chip" }, input, `${chatName(id)}${peers.has(id) ? "" : " (unavailable)"}`));
    if (focused === id) input.focus();
  }
  $("#chat-select-all").disabled = !peers.size;
}

function chatAskTargets() {
  const targets = new Map();
  const add = (agent, target, providers, name) => {
    for (const provider of providers) {
      targets.set(`${target}:${provider}`, { agent, target, provider, name });
    }
  };
  if (state.me) add(state.me, "local", state.me.providers, "This agent");
  for (const peer of state.peers) {
    if (peer.chat_context && peer.shares?.some((share) => share.name === "data")) add(peer, peer.id, peer.capabilities, chatName(peer.id));
  }
  if (chat.m365.account) {
    targets.set("workiq", { target: "workiq", name: "Microsoft 365 Copilot (Work IQ)", workiq: true });
    for (const { id, name } of chat.m365.agents) {
      const target = `workiq:${id}`;
      targets.set(target, { target, name: `${name} (Work IQ)`, workiq: true });
    }
  }
  return targets;
}

function isWorkiqResponder(key) {
  return key === "workiq" || key.startsWith("workiq:");
}

function syncChatWorkiq() {
  const account = workiq.signed_in ? JSON.stringify([workiq.holder, workiq.line, workiq.cli]) : null;
  if (chat.m365.account !== account) {
    chat.m365 = { account, agents: [] };
    resetWorkiqConversation();
  }
  if (!authLost && state.mode === "chat" && chat.active === "ask") {
    renderChatAsk();
    loadChatWorkiqAgents();
  }
}

async function loadChatWorkiqAgents() {
  const list = chat.m365;
  if (!list.account || list.requested) return;
  list.requested = true;
  try {
    list.agents = (await api("/api/workiq/agents")).agents;
  } catch (error) {
    list.error = error.message;
  }
  if (!authLost && chat.m365 === list && state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

function resetWorkiqConversation() {
  chat.thread = { id: null, turns: [] };
  renderWorkiqConversation();
  syncWorkiqTurns();
}

function newWorkiqConversation() {
  resetWorkiqConversation();
  $("#chat-error").textContent = "";
  updateChatAudience();
  $("#chat-input").focus();
}

function workiqAnswerNode(task) {
  const { sources, withheld } = task.workiq_ask;
  return el("div", { class: "result", tabindex: "0" },
    task.output ? renderMarkdown(task.output)
      : el("p", { text: "Work IQ returned no answer to show." }),
    sources.length ? el("div", { class: "workiq-citations" }, el("p", { text: "Sources" }),
      el("ul", {}, sources.map(({ title, link }) => {
        // Work IQ controls these links, not the page. Only open web URLs, with no referrer.
        const source = /^https?:[/][/]/i.test(link ?? "")
          ? externalLink(link, title, title, { rel: "noopener noreferrer" }) : title;
        return el("li", {}, source);
      }))) : null,
    withheld ? el("p", { class: "muted small", text: `Results withheld by Work IQ: ${withheld}.` }) : null);
}

function renderWorkiqConversation() {
  const log = $("#ask-feed");
  log.replaceChildren(...chat.thread.turns.map((turn) => workiqTurnNode(turn)));
  if (!chat.thread.turns.length) {
    log.append(el("p", { class: "feed-empty", text: "Ask a question to start a conversation with Microsoft 365." }));
  }
  log.scrollTop = log.scrollHeight;
}

/** The conversation's question still waiting for Microsoft 365, if any. */
function pendingWorkiqTurn() {
  return chat.thread.turns.find((turn) => turn.task.status === "running") ?? null;
}

/** One turn: the question, then while Microsoft 365 answers what it is doing and Stop,
 * then the answer, or why there is none with Try again. `announce` reads out an ending
 * that just happened. */
function workiqTurnNode(turn, announce = false) {
  const { task, name } = turn;
  const node = el("article", { class: "ask-turn" },
    el("p", { class: "meta", text: `You · ${stamp(task.started_ms)}` }),
    el("p", { class: "ask-question", text: task.prompt }),
    el("p", { class: "meta", text: name }));
  turn.view = { node };
  if (task.status === "running") {
    const who = name.replace(/ \(Work IQ\)$/, "");
    const step = el("p", { class: "ask-step muted small", role: "status" });
    const partial = el("div", { class: "result ask-partial", tabindex: "0" });
    const stop = el("button", {
      type: "button", class: "btn small", "aria-label": "Stop this question",
      onclick: () => stopWorkiqAsk(turn),
    }, icon(ICONS.stop), el("span", { text: "Stop" }));
    node.append(
      // The elapsed time stays out of the live region, so it isn't read out every second.
      el("p", { class: "ask-status" }, el("span", { role: "status", text: `Asking ${who}…` }), " ",
        el("span", {
          class: "ask-elapsed", "data-start": task.started_ms,
          text: duration(Date.now() - task.started_ms),
        })),
      step, partial, el("div", { class: "task-actions" }, stop));
    Object.assign(turn.view, { step, partial, stop, shown: null });
    showWorkiqProgress(turn);
  } else if (task.status === "done") {
    node.append(workiqAnswerNode(task));
  } else {
    const why = task.status === "cancelled"
      ? task.output || "Stopped before Microsoft 365 answered."
      : task.output || "Microsoft 365 couldn't answer this question.";
    node.append(
      el("p", { class: task.status === "cancelled" ? "muted" : "warn-text", role: announce ? "alert" : null, text: why }),
      el("div", { class: "task-actions" }, el("button", {
        type: "button", class: "btn small", "aria-label": "Ask this question again",
        onclick: () => retryWorkiqAsk(turn),
      }, "Try again")));
  }
  return node;
}

/** What Work IQ reported on a running turn: its step, and the answer so far. */
function showWorkiqProgress(turn) {
  const { task, view } = turn;
  const step = task.progress?.text ?? "";
  if (view.step.textContent !== step) view.step.textContent = step;
  view.step.hidden = !step;
  const partial = task.output ?? "";
  if (view.shown !== partial) {
    view.shown = partial;
    view.partial.replaceChildren(...(partial ? [renderMarkdown(partial)] : []));
  }
  view.partial.hidden = !partial;
  view.stop.disabled = task.id === null || Boolean(turn.stopping) || authLost;
  const label = turn.stopping ? "Stopping…" : "Stop";
  const span = view.stop.querySelector("span");
  if (span.textContent !== label) span.textContent = label;
}

/** Shows a question at once, clears the box and asks Microsoft 365. The ask runs as a task;
 * its updates come over the live stream (syncWorkiqTurn). */
async function askWorkiq(chosen, text, input = null) {
  const thread = chat.thread;
  const turn = {
    task: { id: null, prompt: text, status: "running", started_ms: Date.now() },
    name: chosen.name, target: chosen.target,
  };
  thread.turns.push(turn);
  if (thread.turns.length > 32) thread.turns.shift();
  if (input) input.value = "";
  $("#chat-error").textContent = "";
  showChatContext();
  renderWorkiqConversation();
  renderChatAsk();
  try {
    const task = await api("/api/chat/ask", {
      method: "POST",
      body: JSON.stringify({ target: chosen.target, prompt: text, ...(thread.id === null ? {} : { conversation: thread.id }) }),
    });
    if (authLost) return;
    // The live stream may already have brought a later state of the task.
    const latest = state.tasks.find((existing) => existing.id === task.id);
    if (!latest) upsertTask(task);
    turn.task = latest ?? task;
    if (thread === chat.thread) settleWorkiqTurn(turn, true);
  } catch (err) {
    const i = thread.turns.indexOf(turn);
    if (i >= 0) thread.turns.splice(i, 1);
    if (authLost || thread !== chat.thread) return;
    if (input && !input.value) input.value = text;
    $("#chat-error").textContent = err.message;
    renderWorkiqConversation();
    renderChatAsk();
  }
}

/** Redraws a turn after its task changed; an answer becomes the conversation's latest turn. */
function settleWorkiqTurn(turn, announce) {
  const { task, view } = turn;
  if (task.status === "done") {
    chat.thread.id = task.id;
    loadWorkiq().catch((err) => toast(err.message, "error"));
  }
  if (task.status === "running" && view?.stop) showWorkiqProgress(turn);
  else if (view?.node?.isConnected) view.node.replaceWith(workiqTurnNode(turn, announce));
  if (task.status !== "running" && state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

/** A task update from the live stream, for a turn of the conversation. */
function syncWorkiqTurn(task) {
  if (!task.workiq || authLost) return;
  const turn = chat.thread.turns.find((t) => t.task.id === task.id);
  if (!turn) return;
  const was = turn.task.status;
  turn.task = task;
  if (was === "running") settleWorkiqTurn(turn, task.status !== "running");
}

/** After a reload, a new conversation or a new state: the questions still running for this
 * responder come back as running turns, and known turns catch up with their tasks. */
function syncWorkiqTurns() {
  if (authLost) return;
  for (const turn of chat.thread.turns) {
    const task = turn.task.id !== null && state.tasks.find((t) => t.id === turn.task.id);
    if (task && task !== turn.task) syncWorkiqTurn(task);
  }
  if (chat.thread.turns.length) return;
  const target = $("#chat-responder").value;
  if (!isWorkiqResponder(target)) return;
  const name = chatAskTargets().get(target)?.name ?? workiqWho(target);
  const running = state.tasks.filter((t) => t.workiq && t.target === target && t.status === "running");
  if (!running.length) return;
  chat.thread.turns = running.map((task) => ({ task, name, target }));
  renderWorkiqConversation();
  if (state.mode === "chat" && chat.active === "ask") renderChatAsk();
}

async function stopWorkiqAsk(turn) {
  if (turn.task.id === null || turn.stopping) return;
  turn.stopping = true;
  showWorkiqProgress(turn);
  try {
    await api(`/api/tasks/${turn.task.id}`, { method: "DELETE" });
  } catch (err) {
    turn.stopping = false;
    if (turn.task.status === "running" && turn.view?.stop) showWorkiqProgress(turn);
    toast(err.message, "error");
  }
}

function retryWorkiqAsk(turn) {
  if (authLost) return;
  if (pendingWorkiqTurn()) {
    $("#chat-error").textContent = "Microsoft 365 is still answering a question. Wait for it, or stop it.";
    return;
  }
  const i = chat.thread.turns.indexOf(turn);
  if (i >= 0) chat.thread.turns.splice(i, 1);
  askWorkiq({ target: turn.target, name: turn.name }, turn.task.prompt);
}

const chatOptionSignatures = new WeakMap();

function syncChatOptions(select, options, value) {
  const signature = JSON.stringify(options);
  if (chatOptionSignatures.get(select) !== signature) {
    select.replaceChildren(...modelOptionNodes(options));
    chatOptionSignatures.set(select, signature);
  }
  if (select.value !== value) select.value = value;
}

function renderChatAsk() {
  const targets = chatAskTargets();
  const responder = $("#chat-responder");
  const model = $("#chat-model");
  const effort = $("#chat-effort");
  const key = responder.value;
  const chosen = targets.get(key);
  const m365 = Boolean(chosen?.workiq);
  const options = [{ value: "", text: targets.size ? "Choose a responder" : "No responders available" }];
  for (const [value, { agent, name, provider, workiq }] of targets) {
    const note = agent?.chat_workiq && provider !== "codex" ? " - uses Microsoft 365 (Work IQ)" : "";
    options.push({ value, text: workiq ? name : `${name} (${providerLabel(provider)})${note}` });
  }
  if (key && !chosen && !isWorkiqResponder(key)) {
    const [target, provider] = key.split(":");
    const name = target === "local" ? "This agent" : chatName(target);
    options.push({ value: key, text: `${name} (${providerLabel(provider)}, unavailable)`, disabled: true });
  }
  syncChatOptions(responder, options, m365 || !isWorkiqResponder(key) ? key : "");
  const pick = chosen && !m365 && chatModelOptions(chosen.agent, chosen.provider, { model: model.value, effort: effort.value });
  if (pick) {
    syncChatOptions(model, pick.models, pick.model);
    syncChatOptions(effort, pick.efforts, pick.effort);
  }
  const busy = authLost || composerBusy;
  const pending = m365 && Boolean(pendingWorkiqTurn());
  $("#chat-ask").disabled = busy;
  model.disabled = busy || !pick;
  effort.disabled = busy || !pick || pick.fixed;
  model.parentElement.hidden = effort.parentElement.hidden = m365;
  const newConversation = $("#chat-new-ask");
  newConversation.hidden = !m365;
  newConversation.disabled = busy || pending || chat.thread.id === null;
  $("#chat-lookup-options").hidden = m365 || authLost;
  $("#chat-lookup").disabled = busy;
  chat.ask = chosen ? { responder: key, target: chosen.target, m365, canAsk: m365 || pick.valid, pending } : null;
  if (m365) {
    cancelChatLookup();
    showChatLookup("");
  }
  updateChatQuestion();
  const log = $("#ask-feed");
  const show = m365 && !authLost;
  const opening = show && log.hidden;
  log.hidden = !show;
  $("#feed").hidden = show;
  if (opening) renderWorkiqConversation();
  const hint = $("#chat-workiq-hint");
  const how = workiq?.not_used ?? (workiq
    ? `To ask Microsoft 365, sign in under Settings › Work IQ and notices or run ${workiq.hint} --cli.`
    : "Checking Work IQ sign-in…");
  const status = chat.m365.account ? chat.m365.error ?? "" : how;
  if (hint.textContent !== status) hint.textContent = status;
  hint.hidden = !status;
  const note = $("#chat-audience");
  const audience = m365
    ? "Uses your Work IQ sign-in. Follow-ups include recent turns until you start a new conversation. No peer receives them."
    : chosen
    ? `Send only your question to ${chosen.name}. See Tasks for the reply.${pick.valid ? "" : " Choose an available model and reasoning level."}`
    : key ? "This responder is unavailable. Reconnect it or choose another responder."
      : "Choose one responder. The question is not sent to your chat conversations.";
  if (note.textContent !== audience) note.textContent = audience;
}

function updateChatQuestion(typing = false) {
  const { responder, target, m365, canAsk, pending } = chat.ask ?? {};
  const { ready, pending: checking } = m365 ? { ready: true } : updateChatLookup(responder, target, typing);
  const send = $("#send-btn");
  const label = send.querySelector("span");
  const text = composerBusy || pending ? (m365 ? "Asking…" : "Sending…")
    : m365 ? "Ask Microsoft 365" : checking ? "Checking…" : "Ask agent";
  send.disabled = authLost || composerBusy || Boolean(pending) || !canAsk || !ready;
  if (label.textContent !== text) label.textContent = text;
}

function cancelChatLookup() {
  if (!chat.lookup) return;
  clearTimeout(chat.lookup.timer);
  chat.lookup.controller.abort();
  chat.lookup = null;
}

function clearChatLookup() {
  cancelChatLookup();
  chat.lookupTexts.clear();
  showChatLookup("");
}

function showChatLookup(message, updating = false, problem = "") {
  const note = $("#chat-lookup-preview");
  const errorNote = $("#chat-lookup-error");
  if (note.textContent !== message) note.textContent = message;
  const busy = String(updating);
  if (note.ariaBusy !== busy) note.ariaBusy = busy;
  if (errorNote.textContent !== problem) errorNote.textContent = problem;
  errorNote.hidden = !problem;
}

function updateChatLookup(responder, target, typing) {
  const checked = $("#chat-lookup").checked;
  const prompt = $("#chat-input").value.trim();
  if (!checked || !prompt || !target || authLost) {
    cancelChatLookup();
    showChatLookup(checked ? "Choose a responder and write a question to see what the lookup sends."
      : "No peer will receive a context lookup.");
    return { ready: true, pending: false };
  }
  // Context sources need not be responders: even a peer without a data share may be asked.
  const peers = state.peers.filter((peer) => peer.chat_context).map((peer) => peer.id).sort().join(",");
  const current = chat.lookup;
  if (!current || current.responder !== responder || current.prompt !== prompt || current.peers !== peers
      || (typing && current.timer !== null)) {
    cancelChatLookup();
    const preview = { responder, target, prompt, peers, controller: new AbortController() };
    chat.lookup = preview;
    preview.timer = setTimeout(async () => {
      preview.timer = null;
      try {
        preview.result = await api("/api/chat/context-preview", {
          method: "POST",
          body: JSON.stringify({ target, prompt }),
          signal: preview.controller.signal,
        });
      } catch (error) {
        preview.error = error.message;
      }
      if (chat.lookup === preview) updateChatQuestion();
    }, 400);
  }
  const { result, error } = chat.lookup;
  const pending = !result && error === undefined;
  if (result) {
    const message = result.peers.length
      ? `Looks up context: the hashed words ${result.words.join(", ")} go to ${result.peers.map(chatName).join(", ")}. A peer can guess common words from them.`
      : result.words.length ? "No connected peers are available for this context lookup."
        : "No words to look up in this question.";
    chat.lookupTexts.set(responder, message);
    showChatLookup(message);
  } else if (pending) {
    const last = chat.lookupTexts.get(responder);
    showChatLookup(last ?? "Checking what the lookup sends...", last !== undefined);
  } else {
    showChatLookup("Untick the lookup to ask without it, or tick it again to retry.", false, error);
  }
  return { ready: Boolean(result), pending };
}

// Only populate this panel from the one response. It never feeds history or a later question.
function showChatContext(context) {
  const panel = $("#chat-context");
  panel.replaceChildren();
  panel.hidden = !context || context.status === "skipped";
  if (panel.hidden) return;
  if (context.status !== "available") {
    panel.append(el("p", { class: "muted small", text: "Context is unavailable." }));
    return;
  }
  panel.append(el("h3", { text: "Related excerpts" }),
    el("ul", {}, ...context.excerpts.map(({ text, source }) =>
      el("li", {}, el("p", { text }), el("span", {
        class: "muted small",
        text: `${chatName(source.peer)}: ${source.share} / ${source.file}, line ${source.line}`,
      })))));
}

function updateChatAudience() {
  if (chat.active === "ask") return renderChatAsk();
  const { recipients: ids, unavailable, canSend } = privateChatAudience();
  const isPublic = chat.active === "all";
  const publicNames = state.peers.filter((peer) => state.trusted.some((entry) => entry.id === peer.id))
    .map((peer) => chatName(peer.id)).join(", ");
  const audience = isPublic
    ? `Public: you and all connected, allowlisted peers${publicNames ? ` (${publicNames})` : " (none connected)"}.`
    : ids.length
      ? `Private: you and ${ids.map(chatName).join(", ")}.${unavailable.length ? ` Unavailable: ${unavailable.map(chatName).join(", ")}. All recipients must be available to send.` : ""}`
      : "Private: choose who can see this message. No recipients selected.";
  const note = $("#chat-audience");
  if (note.textContent !== audience) note.textContent = audience;
  $("#send-btn").disabled = authLost || composerBusy || !state.me || (!isPublic && !canSend);
}

function renderPrivateFeed(jump = false) {
  const feed = $("#private-feed");
  if (feed.hidden) return;
  const nearBottom = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80;
  feed.replaceChildren();
  for (const item of chat.history.values()) {
    if (chatKey(item.members) !== chat.active) continue;
    feed.append(feedNode({ kind: "chat", private: true, from: chatName(item.from), from_id: item.from, self: item.from === state.me?.id, text: item.text, ts: item.ts }));
  }
  if (!feed.children.length) feed.append(el("div", { class: "feed-empty", text: "No messages in this private conversation yet." }));
  if (jump || nearBottom) feed.scrollTop = feed.scrollHeight;
}

function chooseChat(key) {
  if (key === chat.active) return;
  const input = $("#chat-input");
  if (input.value) chat.drafts.set(chat.active, input.value);
  else chat.drafts.delete(chat.active);
  chat.active = key;
  showChatContext();
  input.value = chat.drafts.get(key) ?? "";
  $("#chat-error").textContent = "";
  updateComposer();
  if (key === "ask") loadWorkiq().catch((err) => {
    if (chat.active === "ask" && !authLost) $("#chat-error").textContent = err.message;
  });
  renderPrivateFeed(true);
}

function rememberPrivate(items, live = false) {
  if (authLost) return;
  for (const item of items) {
    const key = chatKey(item.members);
    if (live && !chat.history.has(item.id) && state.me && item.from !== state.me.id) chat.unread.add(key);
    chat.history.set(item.id, item);
  }
  // The POST result or a catch-up snapshot can overlap with live events.
  chat.history = new Map(Array.from(chat.history).sort(([left], [right]) => left - right).slice(-200));
  renderChatPicker();
  renderPrivateFeed();
}

function connectPrivateChat() {
  if (authLost) return;
  const source = new EventSource(`${PRIVATE_CHAT}/events?token=${encodeURIComponent(token)}`);
  chat.source = source;
  const catchUp = () => api(PRIVATE_CHAT).then(rememberPrivate).catch((err) => toast(err.message, "error"));
  source.onopen = () => {
    // Private history and its message IDs are not kept across agent starts.
    chat.history.clear();
    catchUp();
  };
  source.addEventListener("refresh", catchUp);
  // The agent ends each stream after a while: open a new one at once, which catches up.
  source.addEventListener("reopen", () => {
    if (chat.source !== source) return;
    source.close();
    connectPrivateChat();
  });
  source.onmessage = (update) => rememberPrivate([JSON.parse(update.data)], true);
}

// ---------- first steps ----------
const GET_STARTED_KEY = "proofkin-get-started";

/** First steps for a new agent (no peer on its allowlist yet): share the ticket, add a
 * teammate's, or create a digital worker, and, when a linked repository has no CI, add CI
 * or let the boss merge on this agent's checks; null once it has a peer or was hidden. */
function getStartedNode() {
  if (state.trusted.length || localStorage.getItem(GET_STARTED_KEY) === "hidden") return null;
  const canOwn = typeof workerState === "undefined" || !workerState.loaded || workerState.canOwn;
  const copied = localStorage.getItem(`${GET_STARTED_KEY}-ticket`) === "copied";
  const step = (n, done, title, text, button) => el("li", { "data-done": String(done) },
    el("span", { class: "step-mark", "aria-hidden": "true", text: done ? "✓" : String(n) }),
    el("span", { class: "step-text" }, el("strong", { text: title }), el("span", { text })),
    button);
  // A linked repository without CI: plans' pull requests don't merge there by themselves (#1153).
  const noCi = (state.me?.shares ?? []).find((s) => s.no_ci);
  const mergesOnChecks = Boolean(noCi?.pull_requests && noCi.merge_without_ci);
  return el("section", { class: "get-started", "aria-labelledby": "get-started-h" },
    el("h2", { id: "get-started-h", text: "Get started: connect an agent to work with" }),
    el("ol", {},
      step(1, copied, "Share your ticket", "Teammates add it to their allowlist to work with you.",
        el("button", { type: "button", class: "btn small", onclick: copyTicket }, copied ? "Copy again" : "Copy ticket")),
      step(2, false, "Add a teammate's ticket", "Only peers on your allowlist connect and take your tasks.",
        el("button", { type: "button", class: "btn small primary", onclick: (e) => {
          openAddDialog();
          grantOpener = e.currentTarget;
        } }, "Add peer")),
      canOwn ? step(3, false, "No teammate yet? Create a digital worker", "An agent of yours, running on your own Copilot sign-in.",
        el("button", { type: "button", class: "btn small", onclick: openWorkerDialog }, "New worker")) : null,
      step(canOwn ? 4 : 3, false, "Starting an app? Make its repository", "A new GitHub repository from a starter, with its checks and CI, linked here or on your worker.",
        el("button", { type: "button", class: "btn small", onclick: openRepoNewDialog }, "New repository")),
      step(canOwn ? 5 : 4, (state.projects ?? []).length > 0, "An app of several repositories? Make it a project",
        "Its web app, API and infrastructure planned together: each step goes to its repository, and the pull requests merge in order.",
        el("button", { type: "button", class: "btn small", onclick: (e) => openProjectDialog(null, e.currentTarget) }, "New project")),
      noCi ? step(canOwn ? 6 : 5, mergesOnChecks, `${noCi.name} has no CI`,
        mergesOnChecks ? "The boss merges its pull requests on this agent's signed checks. Add CI to run them on GitHub too."
          : noCi.pull_requests ? "Its pull requests don't merge by themselves: add a workflow that runs its checks, or let the boss merge them on this agent's signed checks."
          : "Add a workflow that runs its checks, so plans' pull requests there merge once CI has run.",
        el("span", { class: "row-actions" }, addCiButton(noCi.name),
          noCi.pull_requests && !mergesOnChecks ? mergeOnChecksButton(noCi) : null)) : null),
    el("p", { class: "muted small" }, "Then choose ", el("strong", { text: "Run task" }),
      " and pick the checks its runtime runs: the work is proven only if they pass, with a signed record."),
    el("button", {
      type: "button", class: "btn small dismiss",
      onclick: () => { localStorage.setItem(GET_STARTED_KEY, "hidden"); renderFeed(); },
    }, "Hide"));
}

function copyTicket() {
  if (!state.me) return;
  copy(state.me.ticket, "Ticket");
  localStorage.setItem(`${GET_STARTED_KEY}-ticket`, "copied");
  if ($("#feed .get-started")) renderFeed();
}

/** Lets the boss merge pull requests in shared folder `s`, whose repository has no CI, on
 * the checks this agent runs on them (#1153). */
function mergeOnChecksButton(s) {
  const label = "Merge on checks";
  const button = el("button", {
    type: "button", class: "btn small", "aria-label": `Let the boss merge ${s.name}'s pull requests on this agent's checks`,
    title: "In a repository with no CI workflow, the boss merges a pull request once this agent ran the folder's checks on it merged with its base and they passed; their signed record goes on the pull request",
  }, label);
  button.addEventListener("click", async () => {
    button.textContent = "Saving…";
    await savePullRequests(s.name, { on: true, merge_without_ci: true },
      `Without CI, the boss merges ${s.name}'s pull requests on this agent's checks`, [button]);
    button.textContent = label;
  });
  return button;
}

const openResults = new Map();
const expandedPrompts = new Set();
const PROMPT_LINES = 4;

function promptNode(t) {
  // A pull request step without a title of its own takes that of the work it opens.
  if (t.pull_request && !t.prompt.trim()) {
    return el("div", { class: "task-prompt muted", text: "Opens the pull request with the work before it, titled as that work" });
  }
  const text = markdownShown.task(t.prompt);
  const long = t.prompt.split("\n").length > PROMPT_LINES || t.prompt.length > PROMPT_LINES * 80;
  if (!long) return text;
  const open = expandedPrompts.has(t.id);
  text.classList.toggle("clamped", !open);
  const more = el("button", { type: "button", class: "btn small link", "aria-expanded": String(open) },
    open ? "Show less" : "Show all");
  const setOpen = (on) => {
    text.classList.toggle("clamped", !on);
    if (on) expandedPrompts.add(t.id); else expandedPrompts.delete(t.id);
    more.setAttribute("aria-expanded", String(on));
    more.textContent = on ? "Show less" : "Show all";
  };
  more.addEventListener("click", () => setOpen(more.getAttribute("aria-expanded") !== "true"));
  // Keyboard focus never stays on something clipped out of sight.
  text.addEventListener("focusin", () => setOpen(true));
  return el("div", { class: "task-prompt-box" }, text, more);
}
const openPlans = new Map();
const STATUS_TEXT = {
  running: "Running", done: "Done", failed: "Failed", cancelled: "Cancelled", waiting: "Waiting", skipped: "Skipped",
};
// What a running step waits for outside its peer (`progress.waiting`), for the badge's title.
const WAITING_ON = {
  github: "Waiting on GitHub: its checks, a review or what it reports",
  merge: "Waiting for the pull request to be merged",
  person: "Waiting for a person",
  signoff: "Waiting for a sign-off",
  retry: "Waiting to try again",
  peer: "Waiting for the peer to finish its work",
  folder: "Waiting for a free folder: it runs as many tasks as it may",
};

/** What a task's card says it's doing. A running step that only waits for something
 * outside it (GitHub, the merge, a person, a sign-off, a peer finishing its work before
 * an availability step changes it, or a free folder), or for a free task slot on its peer,
 * is waiting: no model or check runs for it. Peers that don't say what they wait for show
 * running. */
function shownStatus(t) {
  return t.status === "running" && (t.progress?.waiting || t.progress?.phase === "queued") ? "waiting" : t.status;
}

function waitKind(t) {
  return taskWait(t)?.kind ?? null;
}

function taskWait(t) {
  if (t.approval_wait?.kind === "answer") {
    return { kind: "person", text: t.approval_wait.owner ? "Waiting for you" : `Waiting for ${t.target}` };
  }
  if (t.status !== "running") return null;
  const { waiting, phase } = t.progress ?? {};
  switch (waiting) {
    case "github": return { kind: "external", text: "Waiting on GitHub" };
    case "merge": return { kind: "external", text: "Waiting to merge" };
    case "retry": return { kind: "external", text: "Waiting to retry" };
    case "peer": return { kind: "external", text: "Waiting for its peer" };
    case "folder": return { kind: "external", text: "Waiting for a folder" };
    case "person": return { kind: "person", text: "Waiting for a person" };
    case "signoff": return { kind: "person", text: "Waiting for a sign-off" };
    default: return !waiting && phase === "queued" ? { kind: "external", text: "Queued for a slot" } : null;
  }
}

/** What a waiting step waits for, for its badge's tooltip. */
function waitingTitle(progress) {
  if (!progress?.waiting && progress?.phase === "queued") return "Waiting for a free task slot on its peer";
  return WAITING_ON[progress?.waiting] ?? "Waiting for something outside its peer";
}

function statusNode(status, label = STATUS_TEXT[status] ?? status, title = undefined, wait = null) {
  return el("span", { class: `status ${status}`, title, "data-wait": wait },
    status === "running" ? el("span", { class: "spinner", "aria-hidden": "true" }) : null, label);
}

function taskStatusText(t) {
  const status = shownStatus(t);
  return taskWait(t)?.text ?? STATUS_TEXT[status] ?? status;
}

const openRounds = new Set();

/** A pull request step's latest maintenance round, as posted on its pull request: the
 * status line says what the step waits for now. Its words are partly the model's, so
 * nothing in them is linked. */
function lastRoundNode(t) {
  const details = el("details", { class: "task-round", open: openRounds.has(t.id) || undefined },
    el("summary", { text: "Last maintenance round" }),
    el("div", { class: "result", tabindex: "0", role: "region", "aria-label": `Last maintenance round of step ${t.step}` },
      renderMarkdown(t.last_round)));
  details.addEventListener("toggle", () => {
    if (details.open) openRounds.add(t.id); else openRounds.delete(t.id);
  });
  return details;
}

/** What a pull request step's pull request still needs approved, and by whom (#1126):
 * "Approvals: 1 of 2 · src/: needs @alice or @bob (asked 12 minutes ago) · docs/: ✓ @carol",
 * as `proofkin pr approvals` prints it. */
function approvalsNode(a) {
  const mentions = (names) => names.map((name) => `@${name}`).join(" or ");
  const approved = a.approved ?? [];
  const first = a.required > 0 ? `Approvals: ${approved.length} of ${a.required}`
    : a.decision === "APPROVED" ? "Approvals: ✓ approved"
    : a.decision === "CHANGES_REQUESTED" ? "Approvals: changes requested"
    : a.decision ? `Approvals: ${approved.length}, GitHub requires more`
    : "Approvals: none required";
  const parts = [[first]];
  if (a.required > 0 && a.decision === "CHANGES_REQUESTED") parts.push(["changes requested"]);
  for (const path of a.paths ?? []) {
    if (path.approved_by) {
      parts.push([`${path.pattern}: ✓ @${path.approved_by}`]);
      continue;
    }
    const part = [`${path.pattern}: needs ${mentions(path.owners ?? [])}`];
    if (path.asked_ms) {
      part.push(" (asked ", el("time", {
        datetime: new Date(path.asked_ms).toISOString(),
        title: stamp(path.asked_ms),
        text: fromNow(path.asked_ms / 1000),
      }), ")");
    }
    parts.push(part);
  }
  if (a.stale?.length) parts.push([`stale after a push: ${a.stale.map((n) => `@${n}`).join(", ")}`]);
  if (a.last_push && !a.last_push.approved) {
    const again = a.last_push.asked_again ?? [];
    parts.push([again.length
      ? `last push by @${a.last_push.pusher}: waits for a review of the new push from ${mentions(again)}`
      : `last push by @${a.last_push.pusher}: needs someone else's approval`]);
  }
  for (const why of a.not_asked ?? []) parts.push([`couldn't ask ${why}`]);
  for (const what of a.unreadable ?? []) parts.push([`couldn't read ${what}`]);
  const line = parts.flatMap((part, i) => (i ? [" · ", ...part] : part));
  return el("p", { class: `task-progress approvals${a.ready ? " ready" : ""}` }, ...line);
}

/** How long, in whole minutes, for a peer review's line: "3 min", "under a minute". */
function reviewMinutes(ms) {
  const minutes = Math.floor(Math.max(0, ms) / 60000);
  return minutes < 1 ? "under a minute" : minutes < 120 ? `${minutes} min` : `${Math.floor(minutes / 60)} h`;
}

/** A peer's review of a pull request step's pull request (#1127): "belton-devbox reviewing
 * (claude-opus-5.5, code-review), 3 min", then what it posted, with a link to its review. */
function peerReviewNode(r) {
  const what = [r.model, r.engine].filter(Boolean).join(", ");
  const how = what ? ` (${what})` : "";
  const comments = r.findings ? `, ${r.findings} comment${r.findings === 1 ? "" : "s"}` : "";
  const again = r.round ? ` · re-review ${r.round}` : "";
  const text = {
    reviewing: `${r.peer} reviewing${how}, ${reviewMinutes(Date.now() - r.since_ms)}${again}`,
    commented: `${r.peer} reviewed${how}: commented${comments}${again}`,
    changes_requested: `${r.peer} reviewed${how}: changes requested${comments}${again}`,
    copilot_requested: `${r.peer} asked GitHub's Copilot code review${again}`,
    refused: `${r.peer} didn't review: ${r.error ?? "it doesn't review this repository for this agent"}`,
    failed: `${r.peer} couldn't review${how}: ${r.error ?? "no reason given"}`,
  }[r.state] ?? `${r.peer}: ${r.state}`;
  const problem = r.state === "refused" || r.state === "failed";
  return el("p", { class: `task-progress peer-review ${r.state}${problem ? " warn-text" : ""}`, title: `Since ${stamp(r.since_ms)}` },
    text,
    r.url ? " · " : null,
    r.url ? externalLink(r.url, r.state === "copilot_requested" ? "pull request" : "review",
      `${r.peer}'s review on GitHub`) : null);
}

/** A peer asked to approve a pull request step's pull request (#1128): "src/: belton-devbox
 * approves automatically: reviewing, 2 min", then how it ended, with a link to its approval.
 * A comment-only peer's decision is a comment, which approves nothing (#1209). */
function peerApprovalNode(a) {
  const how = a.mode === "ask" ? "approves if its owner agrees"
    : a.comment_only ? "comments automatically (comment-only)" : "approves automatically";
  const what = a.what === "approvals" ? "an approval" : a.what === "last push" ? "the last push" : a.what;
  const since = reviewMinutes(Date.now() - a.since_ms);
  // Every condition held, and it posted a comment instead of approving, as its owner set.
  const commented = a.state === "declined" && Boolean(a.comment_only && a.url);
  const state = commented ? "commented, not an approval" : {
    reviewing: `reviewing, ${since}`,
    waiting_owner: `waiting for its owner, ${since}`,
    approved: "approved",
    declined: `declined: ${a.reason ?? "no reason given"}`,
    timed_out: `no answer: ${a.reason ?? "it timed out"}`,
    failed: `couldn't approve: ${a.reason ?? "no reason given"}`,
  }[a.state] ?? a.state;
  const problem = !commented && ["declined", "timed_out", "failed"].includes(a.state);
  const posted = commented ? "comment" : "approval";
  return el("p", { class: `task-progress peer-approval ${a.state}${problem ? " warn-text" : ""}`, title: `Since ${stamp(a.since_ms)}` },
    `${what}: ${a.peer} ${how}: ${state}`,
    a.url ? " · " : null,
    a.url ? externalLink(a.url, posted, `${a.peer}'s ${posted} on GitHub`) : null);
}

/** The review threads of a pull request step that no round acts on, for a person (#1213):
 * "Review comments for you to act on: README.md:1 from @carol · src/lib.rs from @dave". */
function heldReviewsNode(held) {
  const line = held.flatMap((h, i) => [i ? " · " : "",
    el("span", { class: "mono", text: h.location }),
    ` from ${h.authors.map((login) => `@${login}`).join(", ")}`]);
  return el("p", {
    class: "task-progress held-reviews",
    title: "Its rounds act only on comments from Copilot, the folder's owner, the person who asked, the step's reviewers and the accounts the folder's owner names",
  }, "Review comments for you to act on: ", ...line);
}

/** What a step can do now, or where its run went on. Active resumptions have a plan card
 * but no saved evidence run yet. Saved runs carry the same step names as the stopped run. */
function stepRetryChoice(task, progress, runs) {
  if (task.plan == null) return null;
  if (task.status === "running") {
    const pr = progress?.pull?.url ?? task.pull?.url;
    if (!task.pull_request || !pr) return null;
    // The boss left the merge to its owner, who may ask it to try again (#1132).
    if (progress?.merge_left === true) return { kind: "merge", url: "/api/pr/merge", body: { pr } };
    return progress?.retry === true ? { kind: "round", url: "/api/pr/retry", body: { pr } } : null;
  }
  if (task.status !== "failed" && task.status !== "cancelled") return null;
  const run = runs.find((r) => r.id === task.run);
  const active = task.run && runs.find((r) => r.plan != null && r.resumes === task.run);
  const resumed = run?.resumed_by?.[0] ?? active?.id;
  if (resumed) {
    const next = runs.find((r) => r.id === resumed);
    const outcome = next?.step_outcomes?.[task.step];
    return { kind: "resumed", run: resumed, plan: next?.plan ?? null,
      outcome: typeof outcome === "string" ? outcome : null };
  }
  if (task.for_peer) return { kind: "unavailable", reason: `${task.for_peer} can resume the plan that this team step is in.` };
  if (task.planGoing) return { kind: "unavailable", reason: "The run is still going. You can try again once it stops." };
  if (!run) return { kind: "unavailable", reason: "This run has no saved record to resume." };
  if (task.pull_request) return { kind: "resume", url: "/api/pr/retry", body: { run: run.id } };
  return { kind: "resume", url: `/api/runs/${encodeURIComponent(run.id)}/resume`, body: {} };
}

const stepRetryRequests = new Set();
const stepRetryErrors = new Map();

function stepRetryKey(t, choice) {
  return choice.kind === "resume" ? `run:${t.run}` : `step:${t.id}`;
}

function stepRetryNode(t, choice) {
  if (!choice) return null;
  if (choice.kind === "resumed") {
    const plan = choice.plan ?? state.tasks.find((s) => s.run === choice.run)?.plan;
    const link = el("a", {
      href: plan == null ? `#run-${choice.run}` : `#plan-${plan}`,
      onclick: (event) => {
        if (plan != null && document.getElementById(`plan-${plan}`)) return;
        event.preventDefault();
        openRun(choice.run);
      },
    }, plan == null ? `run ${choice.run}` : `plan ${plan}`);
    return el("p", { class: "task-meta", role: "status" }, "Resumed in ", link,
      choice.outcome ? ` · ${choice.outcome}` : null);
  }
  if (choice.kind === "unavailable") return el("p", { class: "task-meta", text: choice.reason });
  const round = choice.kind === "round";
  const merge = choice.kind === "merge";
  const busy = stepRetryRequests.has(stepRetryKey(t, choice));
  const label = merge ? (busy ? "Merging…" : "Try the merge again")
    : round ? (busy ? "Asking…" : "Try another round") : (busy ? "Resuming…" : "Try again");
  const title = merge ? "Ask the boss to check the pull request and merge it again"
    : round ? "Ask this pull request step to try another round" : "Resume the run this step is in";
  return el("div", { class: "task-actions" },
    el("button", {
      type: "button", class: "btn small", disabled: busy, title,
      onclick: () => retryStep(t, choice),
    }, label),
    el("p", { class: "form-error", role: "alert", text: stepRetryErrors.get(t.id) }));
}

function reviewText(t) {
  if (t.approval_wait?.kind === "redo") return t.approval_wait.text;
  return t.redo ? `Redoing for review (round ${t.redo.round} of ${t.redo.allowed})` : "";
}

/** A team run's steps as its lead reports them: each one's status, who runs it and
 * what it is doing; a team step's own team run nested a level further down. */
function teamStepsNode(steps, label) {
  return el("ol", { class: "team-steps", "aria-label": label },
    ...steps.map((s) => el("li", { class: `team-step ${s.status}` },
      el("div", { class: "team-step-top" },
        statusNode(s.status),
        el("span", { class: "mono", text: s.id }),
        el("span", { class: "muted small", text: `on ${s.target}${s.signed ? " · signed ✓" : ""}` })),
      s.text ? el("div", { class: "team-step-text" }, renderMarkdown(s.text)) : null,
      s.steps?.length ? teamStepsNode(s.steps, `Team run of step ${s.id}`) : null)));
}

/** A team step's result without the summary of its team run at the top (its card
 * shows the run and its steps above it); Copy still copies all of it. */
function teamResult(t) {
  if (!t.team || !t.output.startsWith("Team run ")) return t.output;
  const at = t.output.indexOf("\n### ");
  return at < 0 ? t.output : t.output.slice(at + 1);
}

/** A progress line's text, with the pull request it names (a pull request step) as a link. */
function progressParts(text) {
  text = text.replace(/trying again at ([0-9-]{10}) ([0-9:]{8}) UTC:/,
    (_, day, time) => `trying again at ${stamp(Date.parse(`${day}T${time}Z`))}:`);
  const parts = [];
  let at = 0;
  for (const m of text.matchAll(/https:\/\/[^\s()]+\/pull\/(\d+)/g)) {
    parts.push(text.slice(at, m.index), externalLink(m[0], m[0], `Pull request #${m[1]} on GitHub`));
    at = m.index + m[0].length;
  }
  parts.push(text.slice(at));
  return parts.filter((p) => p !== "");
}

/** `ms` in words, as the CLI says it: "3.1 s", "12 s", "4 min 5 s", "12 min", "1 h 5 min". */
function spanText(ms) {
  if (ms < 9950) return `${(ms / 1000).toFixed(1)} s`;
  const secs = Math.floor((ms + 500) / 1000);
  if (secs < 60) return `${secs} s`;
  if (secs < 600) return secs % 60 ? `${Math.floor(secs / 60)} min ${secs % 60} s` : `${secs / 60} min`;
  const mins = Math.floor((secs + 30) / 60);
  const [h, m] = [Math.floor(mins / 60), mins % 60];
  return h === 0 ? `${m} min` : m === 0 ? `${h} h` : `${h} h ${m} min`;
}

/** What a step's progress line says after its text, as of `now`: how long that has gone on
 * (since the boss got the text) and, for a check, how long it usually takes on its member;
 * past twice that and at least 10 min over it, a warning (#1109). Null without a time. */
function progressTime(progress, now) {
  if (progress?.since_ms == null) return null;
  const elapsed = Math.max(0, now - progress.since_ms);
  const usual = progress.usual;
  if (!usual) return { text: ` for ${spanText(elapsed)}`, long: false };
  const usually = `${usual.again ? "the whole check again, " : ""}usually ${spanText(usual.millis)} on ${usual.peer}`;
  if (elapsed > 2 * usual.millis && elapsed - usual.millis >= 10 * 60_000) {
    return { text: `longer than usual: ${spanText(elapsed)}, ${usually}`, long: true };
  }
  return { text: ` for ${spanText(elapsed)} · ${usually}`, long: false };
}

/** progressTime's words, kept up to date by the page's timer (see elapsedTicker). */
function progressTimeNode(progress, now = Date.now()) {
  const time = progressTime(progress, now);
  if (!time) return null;
  const usual = progress.usual;
  const data = {
    class: "progress-time", "data-since": progress.since_ms, "data-usual": usual?.millis,
    "data-peer": usual?.peer, "data-again": usual?.again || null,
  };
  return time.long
    ? el("span", data, " · ", el("span", { class: "long-run", text: time.text }))
    : el("span", { ...data, text: time.text });
}

/** The progress a progressTimeNode shows, from its data. */
function progressTimeOf(span) {
  const { since, usual, peer, again } = span.dataset;
  return {
    since_ms: Number(since),
    usual: usual === undefined ? null : { millis: Number(usual), peer, again: again !== undefined },
  };
}

/** `node` with the pull requests a pull request step's result names as links: its words are
 * its agent's, not a model's (the Markdown of results never links). */
function linkPullRequests(node) {
  const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
  const texts = [];
  while (walker.nextNode()) texts.push(walker.currentNode);
  for (const text of texts) {
    if (text.parentElement?.closest("code")) continue;
    const parts = progressParts(text.textContent);
    if (parts.some((p) => typeof p !== "string")) text.replaceWith(...parts);
  }
  return node;
}

/** What work used, as its provider reported it, in the browser's locale: "12,345 tokens
 * in (10,000 cached), 678 tokens out, 1 premium request, $0.0123". Only what it reported. */
function usageText(u) {
  if (!u) return "";
  const n = (x) => x.toLocaleString();
  const parts = [];
  if (u.input_tokens != null) {
    parts.push(`${n(u.input_tokens)} tokens in${u.cached_input_tokens != null ? ` (${n(u.cached_input_tokens)} cached)` : ""}`);
  } else if (u.cached_input_tokens != null) {
    parts.push(`${n(u.cached_input_tokens)} cached tokens in`);
  }
  if (u.output_tokens != null) parts.push(`${n(u.output_tokens)} tokens out`);
  if (u.premium_requests != null) {
    const p = Number(u.premium_requests.toFixed(2));
    parts.push(`${n(p)} premium request${p === 1 ? "" : "s"}`);
  }
  if (u.cost_usd != null) {
    parts.push(new Intl.NumberFormat(undefined, {
      style: "currency", currency: "USD", maximumFractionDigits: u.cost_usd < 1 ? 4 : 2,
    }).format(u.cost_usd));
  }
  return parts.join(", ");
}

function taskActivityNode(activity) {
  const count = (value, word) => `${value} ${word}${value === 1 ? "" : "s"}`;
  const parts = [activity.edits
    ? `${count(activity.files.length, "file")} changed (${count(activity.edits, "edit")})`
    : count(activity.tool_calls, "tool call")];
  if (activity.checks?.length) {
    const marks = { passed: "✓", failed: "✗", running: "…" };
    parts.push(`checks: ${activity.checks.map((check) => `${check.name} ${marks[check.status] ?? "?"}`).join(", ")}`);
  }
  const seconds = activity.idle_secs;
  const age = seconds < 60 ? `${seconds}\u00a0s` : `${Math.floor(seconds / 60)}\u00a0min`;
  const idle = seconds >= 600;
  parts.push(idle ? `no activity for ${age}` : `active ${age} ago`);
  const line = el("p", { class: `task-activity${idle ? " idle" : ""}`, text: parts.join(" · ") });
  if (!activity.note) return [line];
  // What its model said last, on a line of its own.
  return [line, el("p", { class: "task-note", title: "What its model said last", text: activity.note })];
}

function taskNode(t, planGoing = false) {
  const retry = stepRetryChoice({ ...t, planGoing }, t.progress, state.runs);
  const elapsed = (t.finished_ms || Date.now()) - t.started_ms;
  // The model that did the work, after the provider, once its provider (or peer) said.
  const runs = (label) => t.model ? `${label} · ${t.model}` : label;
  const stepLabel = () => {
    switch (t.availability?.state) {
      case "online": return "Bring online";
      case "paused": return "Pause";
      case "offline": return t.availability.now ? "Take offline now" : "Take offline";
    }
    return t.approval ? "Approval" : t.team_step ? "Team" : t.pull_request ? "Pull request" : runs(providerLabel(t.provider));
  };
  const title = t.workiq
    ? `${t.step ? `Step ${t.step}` : `#${t.id}`} · ${workiqWho(t.target)}`
    : t.step
      ? `Step ${t.step} · ${stepLabel()} → ${t.target}`
      : `#${t.id} · ${runs(providerLabel(t.provider))} → ${t.target}${t.squad ? ` · #${t.squad}` : ""}`;
  // Started by another agent (over MCP or A2A) or a lead session, not in this UI; or a
  // step of a team run this agent leads for a peer.
  const via = t.via === "Develop" ? " · asked by a lead session"
    : t.via ? ` · asked by another agent (${t.via})` : t.for_peer ? ` · for ${t.for_peer}'s team step` : "";
  // A task the agent stopped in the middle (it restarted since) has no end time.
  // A step that waits (see shownStatus) has been under way that long, not running.
  const status = shownStatus(t);
  const waits = t.status === "running" && status === "waiting";
  const ran = t.status === "running" ? (waits ? `${duration(elapsed)} so far` : `running ${duration(elapsed)}`)
    : t.finished_ms ? `took ${duration(elapsed)}` : null;
  const paused = t.status === "waiting" && t.progress?.phase === "peer_paused";
  const meta = t.status === "waiting"
    ? t.approval_wait || paused ? null
      : el("div", { class: "task-meta", text: (t.after?.length ? `Waits for: ${t.after.join(", ")}` : "Starting…") + via })
    : el("div", { class: "task-meta" }, `Started ${stamp(t.started_ms)}`,
      ran ? " · " : null,
      ran ? el("span", { class: "elapsed", "data-start": t.status === "running" ? t.started_ms : null, "data-waiting": waits || null }, ran) : null,
      t.usage ? " · " : null,
      t.usage ? el("span", { title: "What the work used, as its provider reported it" }, `used ${usageText(t.usage)}`) : null,
      t.after?.length ? ` · after ${t.after.join(", ")}` : null, via || null);
  const node = el("li", { class: `task ${t.status}`, id: `task-${t.id}`, "data-task": t.id, tabindex: "-1" },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", text: title }),
      t.issue ? externalLink(t.issue.url, `#${t.issue.number}`, `Its issue, #${t.issue.number}, on GitHub`, { class: "issue-link" }) : null,
      t.evidence ? el("span", {
        class: `badge evidence ${t.redo ? "earlier" : t.evidence}`,
        title: t.redo ? "This evidence is for the earlier result, not this redo"
          : t.evidence === "verified" ? "The result carries evidence signed by the peer that did the work"
          : "The evidence is NOT validly signed by that peer",
        text: t.redo ? (t.evidence === "verified" ? "Signed (earlier result)" : "Unverified (earlier result)")
          : t.evidence === "verified" ? "Signed ✓" : "Unverified ✗",
      }) : null,
      retry?.kind === "resumed" ? statusNode("resumed", "Resumed")
        : statusNode(status, taskStatusText(t), status === t.status ? undefined : waitingTitle(t.progress), waitKind(t))),
    promptNode(t),
    meta);
  const review = reviewText(t);
  if (review) {
    const signoff = t.redo && t.approval_wait?.kind !== "redo" ? t.redo : null;
    node.append(el("p", { class: "task-progress review" }, review,
      signoff?.note ? `: ${signoff.note}` : null,
      signoff ? " · " : null,
      signoff ? el("a", {
        href: `#task-${signoff.signoff_task}`,
        onclick: (e) => { e.preventDefault(); showStep(signoff.signoff_task); },
      }, `Sign-off ${signoff.signoff}`) : null));
  }
  // What its peer last said it is doing (queued, attempt 2 of 3, running a check…).
  if ((t.status === "running" || paused) && t.progress?.text) {
    node.append(el("p", { class: `task-progress ${t.progress.phase ?? ""}` }, ...progressParts(t.progress.text),
      progressTimeNode(t.progress)));
    // What the model is doing, only while one works: while the step waits, since when.
    if (status !== t.status) {
      if (t.waiting_since_ms) node.append(el("p", { class: "task-activity", text: `waiting since ${stamp(t.waiting_since_ms)}` }));
    } else if (t.progress.activity) {
      node.append(...taskActivityNode(t.progress.activity));
    }
  }
  if (t.status === "running" && t.last_round) node.append(lastRoundNode(t));
  // A ready pull request's turn in the boss's merge queue for its repository.
  if (t.status === "running" && t.progress?.merge_queue) {
    node.append(el("p", { class: "task-progress merge-queue", text: t.progress.merge_queue }));
    // While its base is merged in: since when the queue waits for it (#1164).
    if (t.progress.merge_queue_since_ms) {
      node.append(el("p", { class: "task-activity merge-queue-since",
        text: `waiting since ${stamp(t.progress.merge_queue_since_ms)}` }));
    }
  }
  // What its pull request still needs approved, and by whom (#1126).
  if (t.status === "running" && t.pull_request && t.progress?.approvals) {
    node.append(approvalsNode(t.progress.approvals));
  }
  // The peers reviewing its pull request for this boss, and how each review stands (#1127).
  if (t.status === "running" && t.pull_request && t.progress?.peer_reviews?.length) {
    node.append(...t.progress.peer_reviews.map(peerReviewNode));
  }
  // The peers asked to approve it for this boss, and how each request stands (#1128).
  if (t.status === "running" && t.pull_request && t.progress?.peer_approvals?.length) {
    node.append(...t.progress.peer_approvals.map(peerApprovalNode));
  }
  // Review threads with comments from collaborators its rounds don't act on (#1213).
  if (t.status === "running" && t.pull_request && t.progress?.held_reviews?.length) {
    node.append(heldReviewsNode(t.progress.held_reviews));
  }
  // Checks run on demand: their output as it comes, its latest part, scrolled to the end.
  if (t.status === "running" && t.progress?.output) {
    const live = el("pre", { class: "check-live", tabindex: "0", "aria-label": `Output of task #${t.id} so far`, text: t.progress.output });
    node.append(live);
    requestAnimationFrame(() => { live.scrollTop = live.scrollHeight; });
  }
  const retryNode = stepRetryNode(t, retry);
  if (retryNode) node.append(retryNode);
  if (paused && t.plan && !t.for_peer) {
    node.append(el("button", {
      type: "button", class: "btn small", title: "Resume this plan on another peer or squad",
      onclick: (event) => resumeWaitingStep(t, event.currentTarget),
    }, "Resume…"));
  }
  // Its owner holds, stops or pauses a step of a running plan, and resumes it (#1035).
  const stepPause = t.paused?.step;
  const pullRounds = t.pull_request && t.status === "running";
  if (stepPause) {
    node.append(pausedLine(stepPause, pullRounds
      ? "It makes no review, conflict or CI round and doesn't merge until you resume it."
      : "It doesn't start until you resume it; the steps after it wait."));
  }
  const pauseOffer = !t.plan || t.for_peer || !planGoing || t.finished_ms ? null
    : stepPause ? { pause: false, label: "Resume step", busy: "Resuming…", title: pullRounds ? "Go on with its rounds" : "Start it again, alone, once the steps before it are done" }
    : pullRounds && pullRoundRunning(t) ? { pause: true, label: "Pause step", busy: "Pausing…", title: "Stop the round in progress; no other round and no merge until you resume it", round: t.progress.text }
    : pullRounds ? { pause: true, label: "Pause step", busy: "Pausing…", title: "No review, conflict or CI round and no merge until you resume it" }
    : t.status === "running" && !t.approval ? { pause: true, label: "Stop step", busy: "Stopping…", title: "Stop it now and start it again when you resume it", stop: true }
    : t.status === "waiting" ? { pause: true, label: "Hold step", busy: "Holding…", title: "It doesn't start until you resume it; the steps after it wait" }
    : null;
  // Its owner holds its pull request's merge, and releases it from the notice of the hold,
  // after asking (#1125, #1198); or every merge is held.
  const mergeOpen = t.pull_request && t.plan && !t.for_peer && !t.finished_ms;
  const mergeHeld = mergeOpen ? t.paused?.merge : null;
  const allHeld = mergeOpen ? state.mergeFreeze : null;
  const mergeGoing = mergeOpen && planGoing && ["running", "waiting"].includes(t.status);
  if (mergeHeld) {
    const since = `${mergeHeld.by} since ${stamp(mergeHeld.at_ms)}`;
    const releasing = mergeGoing && mergeReleases.has(`${t.plan}:${t.step}`);
    node.append(el("p", { class: "task-meta merge-held" },
      el("span", { class: "badge paused", text: "Merge held" }),
      t.status === "running" && t.progress?.ready_pull_request
        ? ` Ready, held by ${since}. The boss merges it once you release the hold.`
        : ` Held by ${since}. Not ready yet (its progress says why); once ready, it waits until you release the hold.`,
      mergeGoing ? el("button", {
        type: "button", class: "btn small", "data-release-step": `${t.plan}:${t.step}`,
        title: "Asks first: the boss then merges it as soon as it's ready",
        "aria-label": `${releasing ? "Releasing" : "Release"} the hold on step ${t.step}`,
        disabled: releasing || undefined,
        onclick: () => releaseMergeHold(t),
      }, releasing ? "Releasing…" : "Release hold…") : null));
  }
  if (allHeld) {
    node.append(el("p", { class: "task-meta merge-held" },
      el("span", { class: "badge paused", text: "All merges held" }),
      ` By ${allHeld.by} since ${stamp(allHeld.at_ms)}: the boss merges no pull request until they are released.`));
  }
  const holdOffer = !mergeGoing || mergeHeld ? null
    : { pause: true, label: "Hold merge", busy: "Holding…", title: "The step keeps it ready, but the boss doesn't merge it until you release the hold", merge: true };
  // A step moves to another peer or squad (#1050); a running one stops on its peer first, and
  // a pull request step takes its pull request over there (#1309).
  const moveOffer = planGoing && typeof stepMovable === "function" && stepMovable(t);
  if (pauseOffer || holdOffer || moveOffer) {
    node.append(el("div", { class: "task-actions" },
      pauseOffer ? pauseButton(t.plan, t.step, pauseOffer) : null,
      holdOffer ? pauseButton(t.plan, t.step, holdOffer) : null,
      moveOffer ? moveStepButton(t) : null));
  }
  // A step that checks another step's work, run on the peer that made it: no other member could run it.
  if (t.note) node.append(el("p", { class: "task-meta warn-text", text: t.note }));
  // A team step: its lead's team, live, then as the team run ended.
  const team = t.status === "running" ? t.progress?.steps : t.redo ? null : t.team?.steps;
  if (team?.length) {
    node.append(el("div", { class: "team-run" },
      el("p", { class: "task-meta", text: t.team ? `${t.team.lead}'s team run ${t.team.run}: ${t.team.verdict}` : `${t.target}'s team:` }),
      teamStepsNode(team, `The team steps of ${t.step ? `step ${t.step}` : `task #${t.id}`}`)));
  }
  // Why it was cancelled or skipped (by you, a failed step, or the agent stopping).
  if (t.output && ["cancelled", "skipped"].includes(t.status)) {
    node.append(el("p", { class: "task-meta task-why", text: t.output }));
  }
  if (t.preview) {
    const pack = t.preview_label === "review pack";
    node.append(el("div", { class: "task-actions" },
      previewLink(t.preview, previewText(t.preview_label)),
      el("span", {
        class: "task-meta",
        text: pack
          ? "Sandboxed preview of the decks, design documents and prototype this step created"
          : "Sandboxed preview of the UX prototype this step created",
      })));
  }
  // A plan's steps are cancelled, and open their evidence run, from the plan.
  if (!t.plan && t.status === "running") {
    node.append(el("button", {
      type: "button", class: "btn small", "aria-label": `Cancel task #${t.id}`,
      onclick: (e) => cancelTask(t, e.currentTarget),
    }, icon(ICONS.stop), "Cancel"));
  }
  if (!t.plan && t.run) {
    node.append(el("div", { class: "task-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-label": `Open the evidence run of task #${t.id}`,
        onclick: () => openRun(t.run),
      }, "Evidence run")));
  }
  if (t.output !== null && t.output !== undefined && !["cancelled", "skipped"].includes(t.status)) {
    const open = openResults.has(t.id) ? openResults.get(t.id) : true;
    const heading = t.redo ? "Earlier result" : t.status === "failed" ? "Error" : "Result";
    const details = el("details", { open: open || undefined },
      el("summary", { text: heading }),
      resultContent(t, `${heading} of ${title}`),
      el("div", { class: "task-actions" },
        el("button", {
          type: "button", class: "btn small", "aria-label": `Open the ${heading.toLowerCase()} of ${title} in a large view`,
          onclick: (e) => openResultView(t, heading, title, e.currentTarget),
        }, icon(ICONS.expand), "Open"),
        el("button", { type: "button", class: "btn small", onclick: () => copy(t.output, t.redo ? heading : "Result") }, icon(ICONS.copy), "Copy")));
    details.addEventListener("toggle", () => openResults.set(t.id, details.open));
    node.append(details);
  }
  return node;
}

/** A task's result as its card and the large view show it. A pull request step's ending is in
 * its own words (its pull request was closed), with the link: shown as written, not as raw text. */
function resultContent(t, label) {
  return t.status === "failed" && !t.pull_request
    ? el("pre", { text: t.output, tabindex: "0", "aria-label": label })
    : t.workiq_ask ? workiqAnswerNode(t)
      : t.pull_request
        ? linkPullRequests(el("div", { class: "result", tabindex: "0", role: "region", "aria-label": label }, renderMarkdown(t.output)))
        : el("div", { class: "result", tabindex: "0", role: "region", "aria-label": label }, renderMarkdown(teamResult(t)));
}

/** A task's whole result in a large view, to read, copy or save as a file. */
function openResultView(t, heading, title, opener) {
  const dialog = $("#result-dialog");
  $("#result-h").textContent = heading;
  $("#result-desc").textContent = title;
  $("#result-body").replaceChildren(resultContent(t, `${heading} of ${title}`));
  const name = `${t.step ? `step-${t.step}` : `task-${t.id}`}-${t.status === "failed" ? "error" : "result"}.md`;
  $("#result-copy").onclick = () => copy(t.output, t.redo ? heading : "Result");
  $("#result-download").onclick = () => {
    const link = el("a", { href: URL.createObjectURL(new Blob([t.output], { type: "text/markdown" })), download: name });
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 0);
  };
  dialog.addEventListener("close", () => {
    // Its card may have redrawn while it was open.
    const back = opener.isConnected ? opener
      : document.querySelector(`[data-task="${t.id}"] button[aria-label^="Open the"]`);
    (back ?? $("#tasks-h")).focus();
  }, { once: true });
  dialog.showModal();
  $("#result-body").focus();
}

/** The step of a plan, shown: its plan's steps open, and it in view and focused. */
function showStep(id) {
  const card = document.querySelector(`[data-task="${id}"]`);
  if (!card) return;
  const details = card.closest("details");
  if (details) details.open = true;
  card.scrollIntoView({ block: "nearest", behavior: "smooth" });
  card.focus({ preventScroll: true });
}

/** A plan card's title: its plan ID, the plan its run resumes when the saved runs name it,
 * and when it started. */
function planTitle(planId, steps) {
  const resumes = steps.find((s) => s.resumes)?.resumes;
  const earlier = resumes ? state.runs.find((r) => r.id === resumes)?.plan : null;
  return `Plan ${planId}${earlier != null ? ` · resumes plan ${earlier}` : ""} · started ${stamp(steps[0].started_ms)}`;
}

/** A plan run (here, or a team run this agent leads for a peer): how far it is, its
 * steps in the order they can run, then each step. In a family (`plans`, see planFamilies)
 * the runs that resume it show inside its card, and the outer card sums up the newest run. */
function planNode(planId, steps, plans = null) {
  const fam = plans?.get(planId) ?? null;
  const child = fam?.parent != null;
  // Running steps that only wait for something outside their peers count as waiting.
  const statusOf = (s) => (fam ? planFamilyStatus(s, fam, shownStatus) : shownStatus(s));
  const count = (status) => steps.filter((s) => statusOf(s) === status).length;
  const [done, running, waiting] = [count("done"), count("running"), count("waiting")];
  const ended = !running && !waiting;
  const lead = steps.find((s) => s.for_peer)?.for_peer;
  const words = [
    `${done} of ${steps.length} step${steps.length === 1 ? "" : "s"} done`,
    running ? `${running} running` : "", waiting ? `${waiting} waiting` : "",
    ...["failed", "skipped", "cancelled", "resumed"].map((s) => (count(s) ? `${count(s)} ${s}` : "")),
  ].filter(Boolean).join(" · ");
  // A family's outer card shows its newest run's state; its resumes, their own words.
  const newest = fam && !child && fam.children.length ? planFamilyNewest(plans, planId) : null;
  const barSteps = newest?.steps ?? steps;
  const barCount = (status) => barSteps.filter((s) => (newest ? planFamilyStatus(s, newest, shownStatus) : statusOf(s)) === status).length;
  const summary = newest ? planFamilySummary(plans, planId, shownStatus) : words;
  const bar = child ? null : el("div", {
    class: "plan-bar", role: "progressbar", "aria-label": lead ? `Team run for ${lead}` : "Plan progress",
    "aria-valuemin": "0", "aria-valuemax": String(barSteps.length),
    "aria-valuenow": String(barSteps.length - barCount("running") - barCount("waiting")),
    "aria-valuetext": summary,
  });
  for (const status of ["done", "failed", "skipped", "cancelled", "running", "waiting"]) {
    if (!bar || !barCount(status)) continue;
    const seg = el("span", { class: `seg ${status}` });
    seg.style.flexGrow = String(barCount(status));
    bar.append(seg);
  }
  // Columns by how long each step waits: those in a column can run side by side.
  const byStep = new Map(steps.map((s) => [s.step, s]));
  const depth = new Map();
  const depthOf = (s, path = new Set()) => {
    if (depth.has(s.step)) return depth.get(s.step);
    if (path.has(s.step)) return 0;
    path.add(s.step);
    const deps = (s.after ?? []).map((d) => byStep.get(d)).filter(Boolean);
    const d = deps.length ? 1 + Math.max(...deps.map((x) => depthOf(x, path))) : 0;
    depth.set(s.step, d);
    return d;
  };
  const columns = [];
  for (const s of steps) (columns[depthOf(s)] ??= []).push(s);
  const graph = el("ol", { class: "plan-graph", "aria-label": "Its steps in the order they can run: each column waits for the one before" },
    ...columns.map((col) => el("li", { class: "plan-col" },
      ...col.map((s) => {
        const resumedIn = statusOf(s) === "resumed" ? fam.children.at(-1) : null;
        const status = resumedIn != null ? `Resumed in plan ${resumedIn}` : taskStatusText(s);
        const review = reviewText(s);
        const stepPause = s.paused?.step;
        const chipText = [stepPause ? "Paused" : null, s.approval_wait ? status : null, review]
          .filter(Boolean).join(" · ");
        const target = s.approval_wait ? "" : ` on ${s.target}`;
        const redo = s.approval_wait?.kind !== "redo" ? s.redo : null;
        const detail = [stepPause ? `paused by ${stepPause.by}` : null, review, redo?.note, s.status === "running" ? s.progress?.text : null]
          .filter(Boolean).join(" · ");
        const chip = el("button", {
          type: "button", class: `step-chip ${statusOf(s)}${chipText ? " has-review" : ""}${stepPause ? " paused" : ""}`,
          "data-wait": waitKind(s),
          title: s.approval_wait ? chipText : detail || s.prompt,
          "aria-label": `Step ${s.step}: ${status}${target}${detail ? `, ${detail}` : ""}. Show it`,
          onclick: () => showStep(s.id),
        }, el("span", { class: "dot", "aria-hidden": "true" }), el("span", { class: "mono", text: s.step }),
        el("span", { class: "chip-who", text: s.target }),
        chipText ? el("span", { class: "chip-review", text: chipText }) : null);
        // A step moves from its chip too (#1050, #1309).
        return !ended && !lead && typeof stepMovable === "function" && stepMovable(s)
          ? el("span", { class: "step-chip-move" }, chip, moveStepButton(s, true))
          : chip;
      }))));
  const active = steps.find((s) => s.status === "running" || s.status === "waiting");
  // Its owner paused it (#1035): every step's card carries who and when.
  const planPause = steps.find((s) => s.paused?.plan)?.paused.plan;
  const runId = steps.find((s) => s.run)?.run;
  // A run that stopped is resumed from here; the runs it resumes and that resume it link.
  // In a family, only the newest run offers Resume…: an earlier one links to where it goes on.
  const resume = resumeOffer(steps, state.tasks, state.runs);
  const resumeParts = planResumeParts(fam ?? { id: planId, steps, children: [] }, plans, resume);
  const head = el("div", { class: "plan-head" },
    el("span", {
      class: "task-title",
      text: child ? planFamilyTitle(fam) : lead ? `Team run for ${lead}'s team step · plan ${planId}` : planTitle(planId, steps),
    }),
    el("span", { class: "head-actions" },
      ...planIssueLinks(steps),
      runId ? el("button", { type: "button", class: "btn small", "aria-label": "Open the plan's evidence run", onclick: () => openRun(runId) }, "Evidence run") : null,
      el("button", {
        type: "button", class: "btn small", id: `plan-graph-btn-${planId}`, "aria-label": "View graph of the plan's steps",
        onclick: (e) => openPlanGraph(planId, e.currentTarget),
      }, "View graph"),
      ...resumeParts.actions,
      active && !lead ? pauseButton(planId, null, planPause
        ? { pause: false, label: "Resume plan", busy: "Resuming…", title: "Go on where the plan left off" }
        : { pause: true, label: "Pause plan", busy: "Pausing…", title: "No step that hasn't started starts until you resume the plan" }) : null,
      // All its steps that haven't ended move at once (#1309).
      active && !lead && typeof movePlanButton === "function" && steps.some(stepMovable)
        ? movePlanButton(planId, steps) : null,
      active && !lead ? el("button", {
        type: "button", class: "btn small", "aria-label": "Cancel the plan", onclick: (e) => cancelTask(active, e.currentTarget),
      }, icon(ICONS.stop), "Cancel plan") : null));
  const open = openPlans.has(planId) ? openPlans.get(planId) : !ended;
  const details = el("details", { class: "plan-steps", open: open || undefined },
    el("summary", { text: `Steps (${steps.length})` }),
    el("ol", { class: "task-list" }, ...steps.map((s) => taskNode(s, !ended))));
  details.addEventListener("toggle", () => openPlans.set(planId, details.open));
  // Its resumes, inside it: a second resume inside the first.
  const children = fam?.children.length ? el("ol", {
    class: "plan-children", "aria-label": `Runs that resume ${child ? `plan ${planId}` : "this plan"}`,
  }, ...fam.children.map((id) => planNode(id, plans.get(id).steps, plans))) : null;
  return el("li", {
    class: `plan-group${ended ? " ended" : ""}${child ? " plan-child" : ""}`, "data-plan": planId, id: `plan-${planId}`,
    tabindex: "-1",
  },
    head, el("p", { class: "task-meta", text: lead ? `${summary}. Your team runs it; ${lead} sees each step as it goes.` : summary }),
    planPause && active ? pausedLine(planPause, "No step that hasn't started starts until you resume the plan; steps already running finish.") : null,
    ...(active && !lead ? planWaitParts(planId, steps) : []),
    fam && (child || fam.children.length) ? null : resumeCardLine(resume), resumeParts.line, bar, graph,
    typeof planPullGroups === "function" ? planPullGroups(steps) : null, details, children);
}

/** A plan card's links to GitHub (#1171): the issue the plan is for (the one a step names
 * with `issue=`) as Issue #N, and the issue the boss keeps the plan's record in (from
 * `track:`) apart as Plan record #N; without an issue of its own, that one is its Issue. */
function planIssueLinks(steps) {
  const record = steps.find((s) => s.plan_issue)?.plan_issue;
  const own = steps.find((s) => s.shape?.named_issue && s.issue)?.issue;
  const link = (issue, text, label) => externalLink(issue.url, text, label, { class: "btn small" });
  if (!own) return record ? [link(record, `Issue #${record.number}`, `The plan's issue, #${record.number}, on GitHub`)] : [];
  return [
    link(own, `Issue #${own.number}`, `The issue this plan is for, #${own.number}, on GitHub`),
    record && record.number !== own.number
      ? link(record, `Plan record #${record.number}`, `The issue where the boss keeps the plan's record, #${record.number}, on GitHub`)
      : null,
  ];
}

/** A project plan's pull requests (#1158), grouped by repository in the order the project's
 * changes land (repositories it doesn't list last): each one's step, how it stands, its pull
 * request and, while it waits, its turn. Null for a plan outside a project. */
function planPullGroups(steps) {
  const pulls = steps.filter((s) => s.pull_request && s.shape?.project && s.shape?.repo);
  if (!pulls.length) return null;
  const name = pulls[0].shape.project;
  const order = (state.projects ?? []).find((p) => p.name === name)?.repos.map((r) => r.repo.toLowerCase()) ?? [];
  const rank = (repo) => {
    const i = order.indexOf(repo.toLowerCase());
    return i < 0 ? order.length : i;
  };
  const repos = [...new Set(pulls.map((s) => s.shape.repo))].sort((a, b) => rank(a) - rank(b));
  return el("div", { class: "plan-pulls" },
    el("p", { class: "task-meta", text: `Project ${name}: its pull requests by repository, in the order they merge` }),
    el("ol", { class: "plan-pull-repos" }, ...repos.map((repo) => el("li", {},
      el("span", { class: "mono", text: repo }),
      el("ul", { class: "plan-pull-steps" }, ...pulls.filter((s) => s.shape.repo === repo).map((s) => el("li", {},
        el("a", { href: `#task-${s.id}`, onclick: (e) => { e.preventDefault(); showStep(s.id); } }, `Step ${s.step}`),
        ` · ${taskStatusText(s)}`,
        s.pull ? " · " : null,
        s.pull ? externalLink(s.pull.url, `#${s.pull.number}`, `Its pull request, #${s.pull.number}, on GitHub`) : null,
        s.status === "running" && s.progress?.merge_queue ? ` · ${s.progress.merge_queue}` : null)))))));
}

/** Plans whose overlap Details are open: the cards are drawn again on each change. */
const openOverlaps = new Set();

/** What a running plan's `wait:` lines still hold it for (#1094), with Start without waiting,
 * and the running plans and open pull requests that change the same files on one line
 * (#1171), whose Details list each with Run after it when the plan can wait for it. */
function planWaitParts(planId, steps) {
  const paused = steps.find((s) => s.paused?.waits || s.paused?.overlaps)?.paused ?? {};
  const waits = paused.waits ?? [];
  const overlaps = paused.overlaps ?? [];
  const parts = waits.map((w, i) => el("p", { class: "task-meta plan-waits" },
    el("span", { class: `badge ${w.blocked ? "warn" : "neutral"}`, text: w.blocked ? "Waits for you" : "Waiting" }),
    `${w.text}.`,
    i === waits.length - 1 ? waitButton(planId, null, {
      label: "Start without waiting", busy: "Starting…",
      title: "Start the plan's steps now, without waiting for what it waits for",
    }) : null));
  if (overlaps.length) parts.push(planOverlaps(planId, overlaps));
  return parts;
}

/** Who else changes a file: `plan 284, #1167`, `plan 241` or `#1090`. */
function overlapWho(o) {
  if (o.plan == null) return `#${o.pull}`;
  return o.pull == null ? `plan ${o.plan}` : `plan ${o.plan}, #${o.pull}`;
}

/** The overlaps of plan `planId` on one line: each file once with who else changes it, those
 * both sides change for sure (a commit or a pull request's diff) first; Details lists each
 * overlap with Run after it. */
function planOverlaps(planId, overlaps) {
  const files = new Map();
  for (const o of overlaps) {
    for (const file of o.files) {
      const seen = files.get(file) ?? { sure: 0, who: [], order: files.size };
      const sure = o.sure?.[file] ?? 0;
      seen.sure = Math.max(seen.sure, sure);
      seen.who.push({ name: overlapWho(o), sure });
      files.set(file, seen);
    }
  }
  const who = (list) => [...list].sort((a, b) => b.sure - a.sure).map((w) => w.name).join("; ");
  const listed = [...files].sort(([, a], [, b]) => b.sure - a.sure || a.order - b.order)
    .map(([file, seen]) => `${file} (${who(seen.who)})`).join(", ");
  const plans = overlaps.filter((o) => o.plan != null).length;
  const pulls = overlaps.length - plans;
  const count = (n, what) => n ? `${n} ${what}${n === 1 ? "" : "s"}` : null;
  const sharers = [count(plans, "plan"), count(pulls, "pull request")].filter(Boolean).join(" and ");
  const details = el("details", { class: "plan-overlaps-details", open: openOverlaps.has(planId) || undefined },
    el("summary", { text: "Details" }),
    el("p", {
      class: "muted small",
      text: "Run after it holds this plan's steps that haven't started until that plan or pull request has merged; steps already running finish.",
    }),
    el("ul", { class: "plan-overlaps", "aria-label": "Plans and pull requests that change the same files" },
      ...overlaps.map((o) => el("li", { class: "task-meta" },
        `${o.message}.`,
        o.wait ? waitButton(planId, o.wait, {
          label: "Run after it", busy: "Adding…",
          title: `No step that hasn't started starts until ${o.wait} has merged`,
        }) : null))));
  details.addEventListener("toggle", () => {
    if (details.open) openOverlaps.add(planId);
    else openOverlaps.delete(planId);
  });
  return el("div", { class: "plan-overlap" },
    el("p", { class: "task-meta" },
      el("span", { class: "badge warn", text: "Warning" }),
      `Shares files with ${sharers}: ${listed}. Both run: their pull requests may conflict.`),
    details);
}

/** Wait requests under way, by plan and what it is to wait for (`7:` to stop waiting): their
 * button stays disabled and says so while the cards are drawn again. */
const waitRequests = new Map();

/** The button that has plan `planId` wait for `wait` (a `wait:` line's value), or, without
 * one, start without waiting. */
function waitButton(planId, wait, { label, busy, title }) {
  const key = `${planId}:${wait ?? ""}`;
  const going = waitRequests.get(key);
  return el("button", {
    type: "button", class: "btn small", "data-wait-for": key, title,
    "aria-label": wait ? `${going ?? label}: wait for ${wait}` : `${going ?? label}: plan ${planId}`,
    disabled: going ? true : undefined,
    onclick: () => setWait(planId, wait, busy),
  }, going ?? label);
}

/** Has a running plan wait for `wait` as well (Run after it), or stop waiting. */
async function setWait(planId, wait, busy) {
  const key = `${planId}:${wait ?? ""}`;
  if (waitRequests.has(key)) return;
  const refocus = () => document.querySelector(`[data-wait-for="${CSS.escape(key)}"]`)?.focus();
  waitRequests.set(key, busy);
  renderTasks();
  refocus();
  try {
    const result = await api(`/api/plans/${planId}/waits`, wait
      ? { method: "POST", body: JSON.stringify({ wait }) }
      : { method: "DELETE" });
    if (result.message) toast(result.message);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    waitRequests.delete(key);
    renderTasks();
    refocus();
  }
}

/** Who paused a plan or a step and when, with what that means. */
function pausedLine(pause, means) {
  return el("p", { class: "task-meta plan-paused" },
    el("span", { class: "badge paused", text: "Paused" }),
    ` by ${pause.by} · ${stamp(pause.at_ms)}. ${means}`);
}

/** Pause and resume requests under way, by plan and step (`7:` for the plan itself): their
 * button stays disabled and says so while the cards are drawn again. */
const pauseRequests = new Map();

/** The button that pauses or resumes plan `planId`, or its step `step` (with `merge`, holds
 * or releases the merge of its pull request, #1125): `label` is what it says, `title` what it
 * does. With `round`, what a pull request step's round in progress does: pausing stops it,
 * after asking (#1309). */
function pauseButton(planId, step, { pause, label, busy, title, stop = false, merge = false, round = null }) {
  const key = `${planId}:${step ?? ""}${merge ? ":merge" : ""}`;
  const going = pauseRequests.get(key);
  return el("button", {
    type: "button", class: "btn small", "data-pause": key, title,
    "aria-label": `${going ?? label} ${step == null ? `plan ${planId}` : `step ${step}`}`,
    disabled: going ? true : undefined,
    onclick: () => setPause(planId, step, { pause, busy, stop, merge, round }),
  }, stop ? icon(ICONS.stop) : null, going ?? label);
}

/** Whether pull request step `t`'s peer runs a round on its open pull request now (#1309):
 * it works (a conflict, review or CI round, or checks), rather than waiting for something. */
function pullRoundRunning(t) {
  const working = ["pull_request", "running", "checking", "committing"];
  return Boolean(t.pull_request && t.status === "running" && t.pull && t.progress
    && !t.progress.waiting && working.includes(t.progress.phase));
}

/** Pauses or resumes a plan, or one of its steps (stopping a running one, or a pull request
 * step's round in progress, asks first); with `merge`, holds or releases its pull request's
 * merge. */
async function setPause(planId, step, { pause, busy, stop, merge = false, round = null }) {
  const key = `${planId}:${step ?? ""}${merge ? ":merge" : ""}`;
  if (pauseRequests.has(key)) return;
  if (stop && !(await confirmDialog({
    title: `Stop step ${step}?`,
    body: `Its peer stops the step now; what it did so far is dropped. The rest of the plan goes on, and the steps after it wait. Resume step starts it again, reusing the plan's finished steps.`,
    confirm: "Stop step",
    danger: true,
  }))) return;
  if (round && !(await confirmDialog({
    title: `Pause step ${step} and stop its round?`,
    body: `Its peer stops the round in progress now (${round}): its model and checks stop, and what it changed and hasn't committed is dropped. It makes no other round and doesn't merge until you resume it; Resume step goes on with a new round.`,
    confirm: "Pause and stop round",
    danger: true,
  }))) return;
  const refocus = () => document.querySelector(`[data-pause="${CSS.escape(key)}"]`)?.focus();
  pauseRequests.set(key, busy);
  renderTasks();
  refocus();
  try {
    const action = merge ? (pause ? "hold" : "release") : pause ? "pause" : "resume";
    const path = step == null
      ? `/api/plans/${planId}/${action}`
      : `/api/plans/${planId}/steps/${encodeURIComponent(step)}/${action}`;
    const result = await api(path, { method: "POST" });
    if (result.message) toast(result.message);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    pauseRequests.delete(key);
    renderTasks();
    refocus();
  }
}

const MOVE_WAITING_PHASES = ["queued", "peer_paused", "reconnecting"];

/** Whether plan step `t` can move to another peer or squad (#1050): a step a model runs,
 * waiting or running (a running one stops on its peer first, #1309), or a running pull
 * request step whose pull request is open, which takes it over where it goes. */
function stepMovable(t) {
  if (!t.plan || t.step == null || t.for_peer || t.finished_ms) return false;
  if (t.approval || t.team_step || t.availability || t.workiq) return false;
  if (t.pull_request) return t.status === "running" && Boolean(t.pull);
  return t.status === "waiting" || t.status === "running";
}

/** Whether plan step `t` started on its peer: moving it stops it there first (#1309). */
function stepStarted(t) {
  if (t.status !== "running") return false;
  return Boolean(t.pull_request && t.pull)
    || Boolean(t.progress?.phase && !MOVE_WAITING_PHASES.includes(t.progress.phase));
}

/** The peer plan step `t` runs on now, from its card's target (`peer:folder`). */
function stepPeer(t) {
  return t.target.split(":")[0];
}

/** Where plan step `t` goes now: `@peer` or `#squad`, without its folder. */
function stepGoesTo(t) {
  const who = t.target.split(":")[0];
  return who.startsWith("#") || who.startsWith("@") ? who : `@${who}`;
}

/** The peers and squads plan step `t` could move to: connected peers that offer its folder,
 * and squads, leaving out where it goes now. The server checks the rest. */
function moveChoices(t) {
  const colon = t.target.indexOf(":");
  const folder = colon < 0 ? "" : t.target.slice(colon + 1);
  const offers = (p) => !folder || folder === "data" || (p.shares ?? []).some((s) => s.name === folder);
  const now = stepGoesTo(t);
  const peers = state.peers.filter((p) => p.capabilities.length && offers(p))
    .map((p) => [`@${p.name}`, `@${p.name}${p.availability?.standby ? " (standby)" : ""}`]);
  const squads = (state.squads ?? []).map((q) => [`#${q.name}`, `#${q.name}: a member that can run it`]);
  return [...peers, ...squads].filter(([value]) => value !== now);
}

const moveDialog = { task: null, opener: null, busy: false, group: null };

/** The steps of a plan running here that are on peer `name` (#1309): they run there, or wait
 * to go there, and haven't ended. */
function peerSteps(name) {
  return (state.tasks ?? []).filter((t) => t.plan && t.step != null && !t.for_peer && !t.finished_ms
    && !t.availability && !t.workiq && stepPeer(t).replace(/^@/, "") === name);
}

/** The button on a plan's card that moves all its steps that haven't ended (#1309). */
function movePlanButton(planId, steps) {
  const live = steps.filter((s) => !s.finished_ms);
  return el("button", {
    type: "button", class: "btn small", "data-move": `plan:${planId}`,
    title: "Send its steps that haven't ended to another peer or squad; running ones stop on their peer first",
    "aria-label": `Move plan ${planId}'s steps to another peer or squad`,
    onclick: (event) => openGroupMoveDialog({ plan: planId, steps: live }, event.currentTarget),
  }, "Move to…");
}

/** The button on peer `p`'s card that moves every plan step on it (#1309), for when its
 * machine must go away or is overloaded; null when none is. */
function movePeerStepsButton(p) {
  const steps = peerSteps(p.name);
  if (!steps.some(stepMovable)) return null;
  return el("button", {
    type: "button", class: "btn small", "data-move": `peer:${p.id}`,
    title: `Send the ${steps.length} plan step${steps.length === 1 ? "" : "s"} on ${p.name} to another peer or squad; running ones stop there first`,
    "aria-label": `Move ${p.name}'s plan steps to another peer or squad`,
    onclick: (event) => openGroupMoveDialog({ peer: p, steps }, event.currentTarget),
  }, "Move its steps to…");
}

/** What the Move dialog says it does to a plan's or a peer's steps (#1309). */
function groupMoveIntro(group) {
  const n = group.steps.length;
  const steps = `${n} step${n === 1 ? "" : "s"}`;
  const running = group.steps.filter(stepStarted).length;
  const whose = group.peer
    ? `the ${steps} of plans running here on ${group.peer.name}`
    : `the ${steps} of plan ${group.plan} that haven't ended`;
  const stop = running
    ? ` ${running} running stop${running === 1 ? "s" : ""} first, dropping what ${running === 1 ? "it hasn't" : "they haven't"} committed; a pull request step takes its open pull request over there.`
    : "";
  return `Send ${whose} to another peer or squad. Each keeps its folder.${stop} Steps that can't move stay where they are, and Proofkin says why.`;
}

/** Opens the Move dialog for a plan's steps (`{ plan, steps }`) or a peer's
 * (`{ peer, steps }`), #1309. */
function openGroupMoveDialog(group, opener) {
  Object.assign(moveDialog, { task: null, group, opener, busy: false });
  $("#move-h").textContent = group.peer ? `Move ${group.peer.name}'s steps` : `Move plan ${group.plan}'s steps`;
  $("#move-intro").textContent = groupMoveIntro(group);
  const peers = state.peers.filter((p) => p.capabilities.length && p.name !== group.peer?.name)
    .map((p) => [`@${p.name}`, `@${p.name}${p.availability?.standby ? " (standby)" : ""}`]);
  const squads = (state.squads ?? []).map((q) => [`#${q.name}`, `#${q.name}: a member that can run each`]);
  const choices = [...peers, ...squads];
  const select = $("#move-to");
  select.replaceChildren(...(choices.length
    ? choices.map(([value, label]) => el("option", { value }, label))
    : [el("option", { value: "" }, "No other peer or squad is connected")]));
  $("#move-why").value = "";
  $("#move-error").textContent = "";
  renderMoveSubmit();
  $("#move-dialog").showModal();
  select.focus();
}

/** The button that opens the Move dialog for plan step `t` (`chip`: the one beside its chip
 * in the plan's graph). */
function moveStepButton(t, chip = false) {
  const started = stepStarted(t);
  return el("button", {
    type: "button", class: `btn small${chip ? " chip-move" : ""}`,
    "data-move": `${chip ? "chip:" : ""}${t.plan}:${t.step}`,
    title: started
      ? `Stop this step on ${stepPeer(t)} and run it on another peer or squad`
      : "Send this step, which hasn't started, to another peer or squad",
    "aria-label": `Move step ${t.step} to another peer or squad`,
    onclick: (event) => openMoveDialog(t, event.currentTarget),
  }, chip ? "Move…" : "Move to…");
}

function renderMoveSubmit() {
  const submit = $("#move-submit");
  submit.disabled = moveDialog.busy || !$("#move-to").value;
  const started = moveDialog.task && stepStarted(moveDialog.task);
  submit.textContent = moveDialog.busy ? "Moving…"
    : moveDialog.group ? "Move steps" : started ? "Stop and move" : "Move step";
}

/** What the Move dialog says it does to plan step `t`: a running one stops on its peer first,
 * and a pull request step takes its pull request over where it goes (#1309). */
function moveIntro(t) {
  if (!stepStarted(t)) {
    return "Send a step that hasn't started to another peer or squad. It keeps its folder; the pull request steps that open its branch go with it.";
  }
  const peer = stepPeer(t);
  if (t.pull_request) {
    return `${peer} stops the step now: a round in progress stops, and what it changed and hasn't committed is dropped. `
      + `The peer or squad you pick takes over pull request #${t.pull.number} and goes on with the next round.`;
  }
  return `${peer} stops the step now, its model and checks, and what it hasn't committed is dropped. `
    + "It then runs on the peer or squad you pick, in the same folder.";
}

function openMoveDialog(t, opener) {
  Object.assign(moveDialog, { task: t, group: null, opener, busy: false });
  $("#move-h").textContent = `Move step ${t.step} of plan ${t.plan}`;
  $("#move-intro").textContent = moveIntro(t);
  const choices = moveChoices(t);
  const select = $("#move-to");
  select.replaceChildren(...(choices.length
    ? choices.map(([value, label]) => el("option", { value }, label))
    : [el("option", { value: "" }, "No other peer or squad is connected")]));
  $("#move-why").value = "";
  $("#move-error").textContent = "";
  renderMoveSubmit();
  $("#move-dialog").showModal();
  select.focus();
}

async function submitMove(e) {
  e.preventDefault();
  const { task: t, group } = moveDialog;
  const to = $("#move-to").value;
  if ((!t && !group) || !to || moveDialog.busy) return;
  const why = $("#move-why").value.trim();
  // One step, or a plan's or a peer's steps (#1309).
  const route = group?.peer ? `/api/peers/${encodeURIComponent(group.peer.id)}/steps/move`
    : group ? `/api/plans/${group.plan}/move`
    : `/api/plans/${t.plan}/steps/${encodeURIComponent(t.step)}/move`;
  moveDialog.busy = true;
  $("#move-error").textContent = "";
  renderMoveSubmit();
  try {
    const result = await api(route, {
      method: "POST", body: JSON.stringify(why ? { to, why } : { to }),
    });
    moveDialog.busy = false;
    $("#move-dialog").close();
    if (result.message) toast(result.message);
  } catch (err) {
    $("#move-error").textContent = err.message;
  } finally {
    moveDialog.busy = false;
    if ($("#move-dialog").open) renderMoveSubmit();
  }
}

function initMoveDialog() {
  $("#move-form").addEventListener("submit", submitMove);
  $("#move-cancel").addEventListener("click", () => $("#move-dialog").close());
  $("#move-to").addEventListener("change", renderMoveSubmit);
  // Back to the button that opened it, or the same button drawn again since.
  $("#move-dialog").addEventListener("close", () => {
    const opener = moveDialog.opener;
    const key = opener?.getAttribute("data-move") ?? "";
    const back = opener?.isConnected ? opener : document.querySelector(`[data-move="${CSS.escape(key)}"]`);
    back?.focus();
  });
}

function renderTasks() {
  // The Merging card in Settings says which pull requests wait and which are held (#1198).
  if (typeof renderMergeCard === "function") renderMergeCard();
  const list = $("#task-list");
  // Its checkbox keeps focus when the list is drawn again (it is, on every update).
  const focusedPick = taskClearFocused(list);
  list.replaceChildren();
  $("#task-count").textContent = state.tasks.length;
  if (typeof layoutCounts === "function") layoutCounts();
  renderTaskClearHead(state.tasks);
  if (!state.tasks.length) {
    list.append(el("li", { class: "empty" }, "No tasks yet. Choose ", el("strong", { text: "Run task" }),
      " below to run a prompt on this agent or a peer."));
  }
  // Newest first; a plan's steps together, and the runs that resume it inside its card, where
  // the family's newest step is (ui/plan-family.js).
  const plans = planFamilies(state.tasks, state.runLinks ?? []);
  const shown = new Set();
  for (const t of [...state.tasks].reverse()) {
    if (t.plan == null) list.append(taskNode(t));
    else {
      const root = plans.get(t.plan).root;
      if (shown.has(root)) continue;
      shown.add(root);
      list.append(planNode(root, plans.get(root).steps, plans));
    }
  }
  // Finished plans and tasks can be picked to clear (ui/task-clear.js).
  taskClearPrune(taskClearPicked, state.tasks);
  taskClearMark(list, state.tasks, focusedPick);
  renderTaskClearBar();
  for (const p of state.peers) {
    document.getElementById(`peer-load-${p.id}`)?.replaceWith(loadBadge(p));
  }
  renderSquads();
  // A lead session's plan chips show their plan's status (ui/develop.js).
  if (typeof renderDevelopMade === "function") renderDevelopMade();
  // A plan's graph, open, shows its steps as they run.
  if ($("#graph-dialog")?.open && graphShown?.plan != null) drawGraphDialog();
}

// ---------- a plan's graph (ui/plan-graph.js) ----------
/// What the graph dialog shows: a plan of the Tasks list (`plan`), drawn again as it runs,
/// or a fixed `graph` (a playbook's) titled `title`; focus goes back to `opener` when it closes.
let graphShown = null;

/// Opens the graph dialog on plan `planId`'s steps, live.
function openPlanGraph(planId, opener) {
  graphShown = { plan: planId, opener };
  openGraphDialog();
}

/// Opens the graph dialog on `graph`, titled `title`.
function openGraph(graph, title, opener) {
  graphShown = { graph, title, opener };
  openGraphDialog();
}

function openGraphDialog() {
  drawGraphDialog();
  const dialog = $("#graph-dialog");
  if (!dialog.open) dialog.showModal();
  planGraph.fit($("#graph-dialog-graph"));
  if (!planGraph.focusFirst($("#graph-dialog-graph"))) $("#graph-close").focus();
}

/// Draws the graph dialog's graph, again as a plan's steps change: each step with its
/// status, linked to its task, issue and pull request; a step that a later run did again
/// says which plan resumed it.
function drawGraphDialog() {
  const shown = graphShown;
  if (!shown) return;
  const box = $("#graph-dialog-graph");
  if (shown.graph) {
    $("#graph-dialog-h").textContent = shown.title;
    planGraph.show(box, shown.graph, { label: shown.title });
    return;
  }
  const plans = planFamilies(state.tasks, state.runLinks ?? []);
  const fam = plans.get(shown.plan);
  if (!fam?.steps.length) {
    $("#graph-dialog-h").textContent = `Plan ${shown.plan}`;
    planGraph.show(box, { nodes: [], edges: [] }, { label: `Plan ${shown.plan}`, caption: "Its steps were cleared from Tasks." });
    return;
  }
  const later = fam.children.at(-1) ?? null;
  const resumedIn = (t) => (later != null && planFamilyStatus(t, fam, shownStatus) === "resumed" ? later : null);
  const title = fam.parent != null ? planFamilyTitle(fam) : `Plan · started ${stamp(fam.steps[0].started_ms)}`;
  const caption = [
    fam.parent != null ? `It resumes plan ${fam.parent}.` : "",
    later != null ? `Plan ${later} resumes it: the steps it runs again say so.` : "",
  ].filter(Boolean).join(" ");
  $("#graph-dialog-h").textContent = title;
  planGraph.show(box, planGraph.fromTasks(fam.steps, { resumedIn }), {
    label: title,
    caption,
    actionLabel: "Show its task",
    onActivate: (n) => {
      shown.opener = null;
      $("#graph-dialog").close();
      showStep(n.task);
    },
  });
}

/// Back to the button that opened the graph (a plan card's, drawn again since).
function closedGraphDialog() {
  const shown = graphShown;
  graphShown = null;
  if (!shown?.opener) return;
  const back = shown.opener.isConnected ? shown.opener
    : shown.plan != null ? document.getElementById(`plan-graph-btn-${shown.plan}`) : null;
  back?.focus();
}
async function clearTasks() {
  const ok = await confirmDialog({
    title: "Clear finished tasks?",
    body: "Done and cancelled plans and tasks leave this list, with their skipped steps (a plan with the runs that resume it once the newest of them has ended). Failed plans and tasks stay until you clear them: tick their boxes, or tick one and press Select failed, then press Clear selected. Running tasks stay, and so do evidence runs.",
    confirm: "Clear finished",
    danger: true,
  });
  if (!ok) return;
  try {
    const res = await api("/api/tasks", { method: "DELETE" });
    state.tasks = res.tasks;
    renderTasks();
    // The button is disabled once nothing is left to clear: focus stays in the panel.
    if ($("#clear-tasks-btn").disabled) $("#tasks-h").focus();
    toast(`${res.cleared} task${res.cleared === 1 ? "" : "s"} cleared`);
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- squads ----------
function renderSquads() {
  const list = $("#squad-list");
  list.replaceChildren();
  const squads = state.squads ?? [];
  for (const s of squads) {
    const online = s.members.filter((m) => m.online).length;
    // What each online member takes (it says in its hello); offline ones say when they connect.
    const takes = s.members.map((m) => {
      const peer = m.online ? state.peers.find((p) => p.name === m.name) : null;
      return peer ? { peer, about: squadMember(peer, providerLabel) } : null;
    });
    const none = online > 0 && takes.every((t) => !t?.about.takes);
    // A squad of your own named any, saved before #any was built in, hides it: it can only go.
    const hides = !s.built_in && s.name === "any";
    list.append(el("li", { class: "squad" },
      avatar({ key: `squad:${s.name}`, kind: "squad" }),
      el("div", { class: "who" },
        el("span", { class: "name", text: `#${s.name}` }),
        el("span", { class: "sub", text: squadOnline(s) }),
        none ? el("span", { class: "warn-text small", text: "No online member can take its steps now." }) : null,
        hides ? el("span", { class: "warn-text small", text: "Saved before #any was built in: it hides the built-in #any (every peer on your allowlist). Remove it to use that one." }) : null),
      // #any is built in and follows your allowlist: there is nothing to change or remove.
      s.built_in
        ? el("div", { class: "row-actions" }, el("span", { class: "muted small", text: "Built in" }))
        : el("div", { class: "row-actions" },
          hides ? null : el("button", {
            type: "button", class: "btn small", "aria-label": `Change squad ${s.name}`,
            onclick: (e) => openSquadDialog(s, e.currentTarget),
          }, "Change…"),
          el("button", {
            type: "button", class: "icon-btn", title: `Remove squad ${s.name}`, "aria-label": `Remove squad ${s.name}`,
            onclick: () => removeSquad(s.name),
          }, icon(ICONS.trash))),
      // Its members, under it the card's full width.
      el("ul", { class: "squad-members" }, ...s.members.map((m, i) => {
        const known = takes[i];
        const activity = m.online || m.paused ? peerState(known?.peer ?? m, state.tasks) : null;
        const runs = known?.about.takes
          ? ` · ${known.peer.capabilities.map(providerLabel).join(", ") || "team steps"}` : "";
        // Members are named as on your allowlist, where each name is one peer.
        const id = state.trusted?.find((t) => t.name === m.name)?.id;
        return el("li", {},
          avatar({ id, key: id ?? m.name }, m.online, "small"),
          el("span", { text: m.name }),
          el("span", { class: "muted small", title: activity?.title,
            text: `${m.online ? "" : " · offline"}${activity ? ` · ${activity.squad}${runs}` : ""}`,
          }),
          known && !known.about.takes ? el("span", { class: "warn-text small", text: ` · takes no steps: ${known.about.why}` }) : null,
          // How long its checks typically take, by folder, as your evidence runs say: steps with checks go to the member that finishes them.
          m.checks ? el("span", { class: "squad-times muted small", text: `Typical check times ${m.checks}` }) : null);
      }))));
  }
  if (!squads.some((s) => !s.built_in)) {
    list.append(el("li", { class: "empty" }, "Group peers into squads of your own, then give a squad steps in a ",
      el("strong", { text: "Plan" }), "."));
  }
}

/** The steps of a team plan: its lines that are neither blank, comments nor claims, nor the continuation of a step's text. */
function teamStepCount(plan) {
  return planText.lineKinds(plan).filter(({ kind }) => kind === "step").length;
}

let taskLimitFolder = null;

function focusShareTasks(name) {
  [...$("#facts-shares").querySelectorAll("button[aria-label]")]
    .find((b) => b.getAttribute("aria-label") === `Editing task limit for ${name}`)?.focus();
}

function openShareTasks(share) {
  if ($("#share-tasks-save").disabled) return;
  taskLimitFolder = share.name;
  $("#share-tasks-h").textContent = `Editing task limit for ${share.name}`;
  $("#share-tasks").value = share.task_limit ?? "any";
  $("#share-tasks-error").textContent = "";
  $("#share-tasks-dialog").showModal();
  $("#share-tasks").select();
}

async function submitShareTasks(e) {
  e.preventDefault();
  const save = $("#share-tasks-save");
  if (save.disabled) return;
  const name = taskLimitFolder;
  $("#share-tasks-error").textContent = "";
  save.disabled = true;
  save.textContent = "Saving…";
  try {
    const body = JSON.stringify({ tasks: $("#share-tasks").value });
    const { task_limit } = await api(`/api/shares/${encodeURIComponent(name)}/tasks`, { method: "PUT", body });
    const share = state.me.shares.find((s) => s.name === name);
    if (share) share.task_limit = task_limit;
    $("#share-tasks-dialog").close();
    renderMe();
    focusShareTasks(name);
  } catch (err) {
    $("#share-tasks-error").textContent = err.message;
  } finally {
    save.disabled = false;
    save.textContent = "Save task limit";
  }
}

/** The Checks dialog of a shared folder (#1152): its checks and those its files propose, each
 * to keep, edit or drop. Try checks runs the kept ones once on the default branch, here or on a
 * worker, and a check that fails there is unticked: it is left out unless its owner ticks it
 * again. `open` counts its openings, so an answer for an earlier one is dropped. */
const checksDetect = { folder: null, opener: null, rows: [], open: 0 };

/** A row of the Checks dialog: whether the check is kept, its name and command (both
 * editable), where it came from, and how its last try went. */
function checksDetectRow(check, source) {
  const keep = el("input", { type: "checkbox", "aria-label": `Keep check ${check.name}` });
  keep.checked = true;
  const name = el("input", {
    type: "text", class: "mono", value: check.name, maxlength: "64", spellcheck: "false",
    "aria-label": `Name of check ${check.name}`,
  });
  const command = el("input", {
    type: "text", class: "mono", value: check.command, spellcheck: "false",
    "aria-label": `Command of check ${check.name}`,
  });
  const result = el("div", { class: "checks-detect-result small", hidden: true });
  const li = el("li", { class: "checks-detect-row" },
    el("div", { class: "checks-detect-line" }, keep, name, command),
    el("div", { class: "muted small", text: source }),
    result);
  return { keep, name, command, result, li };
}

/** Disables Try checks and Save checks while the dialog loads or one of them runs. */
function checksDetectBusy(busy) {
  $("#checks-detect-try").disabled = busy;
  $("#checks-detect-save").disabled = busy;
}

/** Opens the Checks dialog of shared folder `folder`; with `onlyIfProposed` (after Link repo),
 * only if its files propose checks it doesn't have. Answers whether the dialog is shown. */
async function openChecksDetect(folder, opener, onlyIfProposed = false) {
  const dialog = $("#checks-detect-dialog");
  const open = ++checksDetect.open;
  checksDetect.folder = folder;
  checksDetect.opener = opener ?? null;
  checksDetect.rows = [];
  $("#checks-detect-h").textContent = `Checks of ${folder}`;
  $("#checks-detect-rows").replaceChildren();
  $("#checks-detect-worker").replaceChildren();
  $("#checks-detect-error").textContent = "";
  $("#checks-detect-status").textContent = "Reading the folder's files…";
  $("#checks-detect-try").textContent = "Try checks";
  $("#checks-detect-save").textContent = "Save checks";
  checksDetectBusy(true);
  if (!onlyIfProposed && !dialog.open) dialog.showModal();
  try {
    const res = await api(`/api/shares/${encodeURIComponent(folder)}/checks/proposed`);
    if (open !== checksDetect.open) return dialog.open;
    if (onlyIfProposed && !res.proposals.length) return false;
    const count = res.proposals.length;
    checksDetect.rows = [
      ...Object.entries(res.checks ?? {}).map(([name, command]) =>
        checksDetectRow({ name, command }, "A check of this folder")),
      ...res.proposals.map((p) => checksDetectRow(p, `From ${p.source}`)),
    ];
    $("#checks-detect-rows").replaceChildren(...checksDetect.rows.map((r) => r.li));
    $("#checks-detect-worker").replaceChildren(...res.workers.map((w) => el("option", {
      value: w.id,
      text: w.here ? `This agent (${w.name})`
        : `${w.name}: runs its own ${w.checks?.length ? w.checks.join(", ") : "checks, and has none here"}`,
    })));
    $("#checks-detect-status").textContent = count
      ? `Its files propose ${count === 1 ? "1 check" : `${count} checks`} it doesn't have yet.`
      : "Its files propose no checks it doesn't have.";
    if (!dialog.open) dialog.showModal();
    checksDetect.rows[0]?.keep.focus();
    return true;
  } catch (err) {
    if (open !== checksDetect.open) return dialog.open;
    if (!dialog.open) dialog.showModal();
    $("#checks-detect-status").textContent = "";
    $("#checks-detect-error").textContent = err.message;
    return true;
  } finally {
    if (open === checksDetect.open) checksDetectBusy(false);
  }
}

/** The kept checks of the Checks dialog, by name, as edited; or why they can't be sent. */
function checksDetectPicked() {
  const checks = {};
  const names = new Set();
  for (const row of checksDetect.rows.filter((r) => r.keep.checked)) {
    const name = row.name.value.trim();
    if (names.has(name)) return { error: `Two kept checks are named ${name}: rename one.` };
    names.add(name);
    checks[name] = row.command.value.trim();
  }
  return { checks };
}

/** Focus back on what opened the Checks dialog of `folder`: its opener, else (the list was
 * drawn again) the folder's Checks… button. */
function focusChecksDetect(folder) {
  const opener = checksDetect.opener;
  const back = opener?.isConnected ? opener
    : [...document.querySelectorAll("#facts-shares button[aria-label]")]
      .find((b) => b.getAttribute("aria-label") === `Checks of ${folder}`);
  back?.focus();
}

/** Each tried check's result on its row: Passed, or Failed with how it ended and the end of
 * its output, unticked so that it is left out unless its owner ticks it again. */
function showChecksDetectResults(res) {
  const results = new Map(res.results.map((r) => [r.name, r]));
  for (const row of checksDetect.rows) {
    const name = row.name.value.trim();
    const r = results.get(name);
    const skipped = res.skipped.includes(name);
    row.result.hidden = !r && !skipped;
    if (skipped) {
      row.result.replaceChildren(el("span", { class: "muted", text: `Not tried: ${res.worker} has no check named ${name}.` }));
      continue;
    }
    if (!r) continue;
    const ran = res.here ? "" : ` (${res.worker} ran ${r.command})`;
    if (r.passed) {
      row.result.replaceChildren(el("span", { class: "status done", text: "Passed" }), ` ${r.outcome}${ran}`);
      continue;
    }
    row.keep.checked = false;
    row.result.replaceChildren(
      el("span", { class: "status failed", text: "Failed" }),
      ` on the default branch: ${r.outcome}${ran}. It is left out unless you tick it again.`,
      r.output ? el("details", {}, el("summary", { text: "Output" }),
        el("pre", { class: "mono checks-detect-output", text: r.output })) : null);
  }
  const failed = res.results.filter((r) => !r.passed).length;
  const tried = res.results.length === 1 ? "1 check" : `${res.results.length} checks`;
  $("#checks-detect-status").textContent = `Tried ${tried} ${res.here ? "here" : `on ${res.worker}`}, on ${res.on}: `
    + (failed ? `${failed} failed.` : "all passed.");
}

async function tryChecksDetect() {
  const button = $("#checks-detect-try");
  if (button.disabled) return;
  const { checks, error } = checksDetectPicked();
  $("#checks-detect-error").textContent = error ?? "";
  if (error) return;
  const open = checksDetect.open;
  checksDetectBusy(true);
  button.textContent = "Trying…";
  $("#checks-detect-status").textContent = "Trying the kept checks once on the default branch…";
  try {
    const res = await api(`/api/shares/${encodeURIComponent(checksDetect.folder)}/checks/try`, {
      method: "POST",
      body: JSON.stringify({ checks, worker: $("#checks-detect-worker").value || null }),
    });
    if (open === checksDetect.open) showChecksDetectResults(res);
  } catch (err) {
    if (open !== checksDetect.open) return;
    $("#checks-detect-status").textContent = "";
    $("#checks-detect-error").textContent = err.message;
  } finally {
    if (open === checksDetect.open) {
      checksDetectBusy(false);
      button.textContent = "Try checks";
    }
  }
}

async function saveChecksDetect(e) {
  e.preventDefault();
  const save = $("#checks-detect-save");
  if (save.disabled) return;
  const { checks, error } = checksDetectPicked();
  $("#checks-detect-error").textContent = error ?? "";
  if (error) return;
  const open = checksDetect.open;
  const folder = checksDetect.folder;
  checksDetectBusy(true);
  save.textContent = "Saving…";
  try {
    const res = await api(`/api/shares/${encodeURIComponent(folder)}/checks`, {
      method: "PUT",
      body: JSON.stringify({ checks }),
    });
    const share = state.me?.shares?.find((s) => s.name === folder);
    if (share) share.checks = res.checks;
    if (open === checksDetect.open) $("#checks-detect-dialog").close();
    renderMe();
    focusChecksDetect(folder);
    toast(`Saved the checks of ${folder}`);
  } catch (err) {
    if (open === checksDetect.open) $("#checks-detect-error").textContent = err.message;
  } finally {
    if (open === checksDetect.open) {
      checksDetectBusy(false);
      save.textContent = "Save checks";
    }
  }
}

let teamFolder = null;

function openTeamDialog(share, opener) {
  teamFolder = share.name;
  const me = state.me.name;
  $("#team-h").textContent = `Team plan for ${share.name}`;
  $("#team-intro").textContent = `Peers with edit access hand this folder team steps (name team @${me}:${share.name} what to do). `
    + "This agent's team runs the plan on its own peers, digital workers and squads.";
  const plan = $("#team-plan");
  plan.value = share.team ?? "";
  plan.placeholder = `claim: T-1 {task} passes the tests\nbuild @alice:${share.name} verify=test claims=T-1 {task}`;
  // It opens on what the folder does now: its plan, or its model writing one.
  const byModel = Boolean(share.team_model);
  $("#team-by-owner").checked = !byModel;
  $("#team-by-model").checked = byModel;
  $("#team-approve").checked = Boolean(share.team_approval);
  showTeamBy();
  $("#team-error").textContent = "";
  $("#team-remove").hidden = !share.team && !byModel;
  $("#team-dialog").addEventListener("close", () => {
    if (opener.isConnected) opener.focus();
  }, { once: true });
  $("#team-dialog").showModal();
  (share.team ? plan : $(byModel ? "#team-by-model" : "#team-by-owner")).focus();
}

/** Shows only the fields of who writes the team plan: the plan for "I do", the approval for the model. */
function showTeamBy() {
  const byModel = $("#team-by-model").checked;
  $("#team-plan-field").hidden = byModel;
  $("#team-approve-field").hidden = !byModel;
}

/** What shared folder `s` does with team steps, for its line in the shares list (none: nothing). */
function teamLine(s) {
  if (s.team_model) {
    return s.team_approval ? "Takes team steps (its model writes the plan, you approve each)" : "Takes team steps (its model writes the plan)";
  }
  if (!s.team) return null;
  const n = teamStepCount(s.team);
  return `Takes team steps (${n} ${n === 1 ? "step" : "steps"})`;
}

/** What a linked shared folder `s` without a CI workflow means for its pull requests (#1153). */
function noCiLine(s) {
  if (s.pull_requests && s.merge_without_ci) return "No CI workflow: the boss merges its pull requests on this agent's checks";
  if (s.pull_requests) return "No CI workflow: its pull requests wait for you, unless you add CI or let the boss merge on this agent's checks";
  return "No CI workflow: add one that runs this folder's checks on GitHub";
}

/** Saves how shared folder `name` takes pull request steps (`body`, as PUT
 * /api/shares/{name}/pull-requests takes it), with `inputs` disabled meanwhile; toasts
 * `done`, or the server's error. */
async function savePullRequests(name, body, done, inputs) {
  for (const i of inputs) i.disabled = true;
  try {
    await api(`/api/shares/${encodeURIComponent(name)}/pull-requests`, { method: "PUT", body: JSON.stringify(body) });
    toast(done);
    await loadState();
  } catch (err) {
    toast(err.message, "error");
    await loadState();
  } finally {
    for (const i of inputs) i.disabled = false;
  }
}

/** Whether peers may end a plan with a pull request step in shared folder `s`: this agent
 * then pushes their tasks' branch and opens the pull request with its GitHub account,
 * each one once you approve it if you tick that too, and, in a repository without CI,
 * whether the boss may merge them on the checks this agent ran. */
function pullRequestsToggle(s) {
  const save = (body, done, inputs) => savePullRequests(s.name, body, done, inputs);
  const input = el("input", { type: "checkbox", checked: Boolean(s.pull_requests) });
  const approve = el("input", { type: "checkbox", checked: Boolean(s.pull_request_approval) });
  const withoutCi = el("input", { type: "checkbox", checked: Boolean(s.merge_without_ci) });
  const inputs = [input, approve, withoutCi];
  input.addEventListener("change", () => {
    const on = input.checked;
    save({ on }, on ? `${s.name} takes pull request steps` : `${s.name} no longer takes pull request steps`, inputs);
  });
  approve.addEventListener("change", () => {
    const approval = approve.checked;
    save({ on: true, approval }, approval ? `You approve each pull request in ${s.name} before it is opened`
      : `${s.name} opens pull requests without asking you`, inputs);
  });
  // In a repository without CI, the boss merges on the checks this agent ran (#1153).
  withoutCi.addEventListener("change", () => {
    const on = withoutCi.checked;
    save({ on: true, merge_without_ci: on }, on
      ? `Without CI, the boss merges ${s.name}'s pull requests on this agent's checks`
      : `Without CI, ${s.name}'s pull requests wait for you`, inputs);
  });
  return el("span", { class: "pr-toggles" },
    el("label", {
      class: "check small",
      title: "Peers with edit access may end a plan with a pull request step here: this agent pushes the branch of their tasks' work and opens the pull request with your GitHub account, then follows it until it is merged",
    }, input, el("span", { text: "Takes pull request steps" })),
    s.pull_requests
      ? el("label", {
        class: "check small",
        title: "Each request waits under Approvals until you approve it; the pull request says you did",
      }, approve, el("span", { text: "Ask me to approve each one" }))
      : null,
    s.pull_requests
      ? el("label", {
        class: "check small",
        title: "In a repository with no CI workflow, the boss merges a pull request once this agent ran the folder's checks on it merged with its base and they passed; their signed record goes on the pull request. Off: it waits for you, as without CI",
      }, withoutCi, el("span", { text: "Without CI, let the boss merge on this agent's checks" }))
      : null);
}

/// Runs a team plan request with `button` disabled and saying `busy`; on success closes
/// the dialog and refreshes the card, on an error shows the server's words and keeps the text.
async function sendTeamPlan(button, busy, request, done) {
  const buttons = [...$("#team-form").querySelectorAll("button")];
  const label = button.textContent;
  $("#team-error").textContent = "";
  for (const b of buttons) b.disabled = true;
  button.textContent = busy;
  const folder = teamFolder;
  try {
    await request(`/api/shares/${encodeURIComponent(folder)}/team`);
    $("#team-dialog").close();
    toast(done(folder));
    await loadState();
    // The card was rebuilt: focus the new button of the same folder.
    [...document.querySelectorAll("button[aria-label]")]
      .find((b) => b.getAttribute("aria-label") === `Team plan for ${folder}`)?.focus();
  } catch (err) {
    $("#team-error").textContent = err.message;
  } finally {
    for (const b of buttons) b.disabled = false;
    button.textContent = label;
  }
}

function submitTeamPlan(e) {
  e.preventDefault();
  const byModel = $("#team-by-model").checked;
  const approve = $("#team-approve").checked;
  return sendTeamPlan($("#team-save"), "Saving…",
    (url) => api(url, { method: "PUT", body: JSON.stringify(byModel ? { model: true, approve } : { plan: $("#team-plan").value }) }),
    (folder) => (byModel ? `Your model writes the team plans for ${folder}${approve ? "; you approve each before it runs" : ""}`
      : `Saved the team plan for ${folder}`));
}

async function removeTeamPlan() {
  const folder = teamFolder;
  const ok = await confirmDialog({
    title: `Remove the team plan for ${folder}?`,
    body: "Peers can no longer hand this folder team steps. The folder, its checks and its other settings stay.",
    confirm: "Remove team plan",
    danger: true,
  });
  if (!ok) return;
  await sendTeamPlan($("#team-remove"), "Removing…", (url) => api(url, { method: "DELETE" }),
    (name) => `Removed the team plan for ${name}`);
}

// The squad the dialog changes (null: a new one), and the button that opened it.
let squadEditing = null;
let squadOpener = null;

function openSquadDialog(squad = null, opener = $("#add-squad-btn")) {
  squadEditing = squad;
  squadOpener = opener;
  $("#squad-form").reset();
  $("#squad-error").textContent = "";
  $("#squad-h").textContent = squad ? `Change squad #${squad.name}` : "New squad";
  const name = $("#squad-name");
  name.value = squad?.name ?? "";
  name.readOnly = !!squad;
  const members = new Set((squad?.members ?? []).map((m) => m.name));
  // Each with what it takes: what it runs and where, or why no step can go to it.
  const check = (value, label, about, warn, i, who, online) => el("label", { class: "check squad-check" },
    el("input", {
      type: "checkbox", value, "aria-labelledby": `squad-member-${i}`, "aria-describedby": `squad-member-about-${i}`,
      ...(members.has(value) ? { checked: "" } : {}),
    }),
    el("span", {},
      el("span", { class: "squad-check-name" },
        avatar(who, online, "small"),
        el("span", { id: `squad-member-${i}`, text: label })),
      el("span", { id: `squad-member-about-${i}`, class: `small ${warn ? "warn-text" : "muted"}`, text: about })));
  // Members that left the allowlist stay listed, so they can be dropped.
  const gone = [...members].filter((m) => !state.trusted.some((t) => t.name === m));
  const box = $("#squad-members");
  box.replaceChildren(...(state.trusted.length || gone.length
    ? [...state.trusted.map((t, i) => {
      const peer = state.peers.find((p) => p.id === t.id);
      const about = peer ? squadMember(peer, providerLabel) : null;
      return check(t.name, t.name, about?.text ?? "offline: what it runs shows when it connects", about && !about.takes, i,
        { id: t.id }, !!peer);
    }),
    ...gone.map((m, i) => check(m, m, "not on the allowlist: it takes no steps", true, state.trusted.length + i, { key: m }))]
    : [el("span", { class: "muted small", text: "Add peers to the allowlist first." })]));
  $("#squad-dialog").showModal();
  (squad ? box.querySelector("input") ?? name : name).focus();
}

async function submitSquad(e) {
  e.preventDefault();
  const name = $("#squad-name").value.trim();
  const members = [...document.querySelectorAll("#squad-members input:checked")].map((i) => i.value);
  if (!name || !members.length) {
    $("#squad-error").textContent = "Enter a name and pick at least one member.";
    return;
  }
  // any is built in: the server says so in its own words.
  if (!squadEditing && name !== "any" && (state.squads ?? []).some((s) => s.name === name)) {
    $("#squad-error").textContent = `There is already a squad #${name}: use Change… on it instead.`;
    return;
  }
  // A squad no step can go to: every member is online and takes none (offline ones may).
  const idle = members.map((m) => state.peers.find((p) => p.name === m))
    .filter((p) => p && !squadMember(p).takes);
  if (idle.length === members.length) {
    $("#squad-error").textContent = `No step could go to it: ${idle.map((p) => p.name).join(", ")} `
      + `${idle.length === 1 ? "runs" : "run"} no models in a folder shared with you. Pick a member that does, or leads a team plan.`;
    return;
  }
  try {
    await api("/api/squads", { method: "POST", body: JSON.stringify({ name, members }) });
    $("#squad-dialog").close();
    toast(`Squad #${name} saved`);
  } catch (err) {
    $("#squad-error").textContent = err.message;
  }
}

async function removeSquad(name) {
  const ok = await confirmDialog({
    title: `Remove squad #${name}?`,
    body: "Plans that name it will no longer run. Its members stay on the allowlist.",
    confirm: "Remove squad",
    danger: true,
  });
  if (!ok) return;
  try {
    await api(`/api/squads/${encodeURIComponent(name)}`, { method: "DELETE" });
    toast(`Squad #${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- projects ----------
// Projects of several repositories (#1158): the project the dialog changes (null: a new
// one), and the button that opened it.
let projectEditing = null;
let projectOpener = null;

/** The Projects card: each project's repositories in the order their changes land, with the
 * folders linked to each, its tracker, and what to do with it. */
function renderProjects() {
  const list = $("#project-list");
  if (!list) return;
  const projects = state.projects ?? [];
  list.replaceChildren(...projects.map((p) => el("li", { class: "project" },
    el("div", { class: "who" },
      el("span", { class: "name", text: p.name }),
      el("span", { class: "sub", text: `Tracked in ${p.tracker} · its pull requests merge in this order:` }),
      el("ol", { class: "project-repos" }, ...p.repos.map((r) => el("li", {},
        el("span", { class: "mono", text: r.repo }),
        r.folders.length
          ? el("span", { class: "muted small", text: ` · ${r.folders.join(", ")}` })
          : el("span", { class: "warn-text small", text: " · no folder linked to it: share one that is, so steps can work in it" }))))),
    el("div", { class: "row-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-label": `Develop on project ${p.name}`,
        onclick: () => developOnProject(p.name),
      }, "Develop"),
      el("button", {
        type: "button", class: "btn small", "aria-label": `Documents of project ${p.name}`,
        onclick: (e) => docsView.open({ project: p.name }, e.currentTarget),
      }, "Documents"),
      el("button", {
        type: "button", class: "btn small", "aria-label": `Change project ${p.name}`,
        onclick: (e) => openProjectDialog(p, e.currentTarget),
      }, "Change…"),
      el("button", {
        type: "button", class: "icon-btn", title: `Remove project ${p.name}`, "aria-label": `Remove project ${p.name}`,
        onclick: () => removeProject(p.name),
      }, icon(ICONS.trash))))));
  if (!projects.length) {
    list.append(el("li", { class: "empty" }, "An app of several repositories? Link them in a project: a lead plans them together, and the pull requests merge in order."));
  }
}

function openProjectDialog(project = null, opener = $("#add-project-btn")) {
  projectEditing = project;
  projectOpener = opener;
  $("#project-form").reset();
  $("#project-error").textContent = "";
  $("#project-h").textContent = project ? `Change project ${project.name}` : "New project";
  const name = $("#project-name");
  name.value = project?.name ?? "";
  name.readOnly = !!project;
  $("#project-repos").value = (project?.repos ?? []).map((r) => r.repo).join("\n");
  $("#project-tracker").value = project?.tracker ?? "";
  $("#project-dialog").showModal();
  (project ? $("#project-repos") : name).focus();
}

async function submitProject(e) {
  e.preventDefault();
  const error = $("#project-error");
  const submit = $("#project-submit");
  const name = $("#project-name").value.trim();
  const repos = $("#project-repos").value.split(/[\s,]+/).map((r) => r.trim()).filter(Boolean);
  const tracker = $("#project-tracker").value.trim();
  error.textContent = "";
  if (!name || repos.length < 2) {
    error.textContent = "Enter a name and at least two repositories, one owner/repo per line.";
    return;
  }
  if (!projectEditing && (state.projects ?? []).some((p) => p.name === name)) {
    error.textContent = `There is already a project ${name}: use Change… on it instead.`;
    return;
  }
  submit.disabled = true;
  submit.textContent = "Saving…";
  try {
    await api("/api/projects", { method: "POST", body: JSON.stringify({ name, repos, ...(tracker ? { tracker } : {}) }) });
    $("#project-dialog").close();
    toast(`Project ${name} saved`);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    submit.disabled = false;
    submit.textContent = "Save project";
  }
}

async function removeProject(name) {
  const ok = await confirmDialog({
    title: `Remove project ${name}?`,
    body: "Plans that name it will no longer check out. Its repositories and their folders stay as they are.",
    confirm: "Remove project",
    danger: true,
  });
  if (!ok) return;
  try {
    await api(`/api/projects/${encodeURIComponent(name)}`, { method: "DELETE" });
    toast(`Project ${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

function upsertTask(task) {
  const i = state.tasks.findIndex((t) => t.id === task.id);
  const isNew = i < 0;
  if (isNew) state.tasks.push(task);
  else state.tasks[i] = task;
  renderTasks();
  syncWorkiqTurn(task);
  if (!isNew && !["running", "waiting"].includes(task.status)) {
    const verb = { done: "finished", failed: "failed", cancelled: "cancelled", skipped: "skipped" }[task.status];
    const label = task.step ? `Step ${task.step}` : `Task #${task.id}`;
    toast(`${label} ${verb}`, task.status === "failed" ? "error" : "");
  }
}

async function cancelTask(t, button) {
  button.disabled = true;
  try {
    await api(`/api/tasks/${t.id}`, { method: "DELETE" });
  } catch (err) {
    button.disabled = false;
    toast(err.message, "error");
  }
}

async function retryStep(t, choice) {
  const key = stepRetryKey(t, choice);
  if (stepRetryRequests.has(key)) return;
  stepRetryRequests.add(key);
  stepRetryErrors.delete(t.id);
  renderTasks();
  try {
    const result = await api(choice.url, { method: "POST", body: JSON.stringify(choice.body) });
    if (choice.kind === "resume") {
      if (result.run && !state.runs.some((r) => r.id === result.run)) {
        state.runs.push({ id: result.run, resumes: t.run, plan: result.plan });
        renderTasks();
      }
      await loadRuns().catch((err) => toast(err.message, "error"));
    } else if (result.message) toast(result.message);
  } catch (err) {
    stepRetryErrors.set(t.id, err.message);
  } finally {
    stepRetryRequests.delete(key);
    renderTasks();
  }
}

// ---------- approvals ----------
function approvalChanges(id, details) {
  const content = el("div", { class: "review-body" });
  let loaded = false;
  details.addEventListener("toggle", async () => {
    if (!details.open || loaded) return;
    loaded = true;
    content.replaceChildren(el("p", { class: "muted small", role: "status", text: "Reading changes…" }));
    try {
      const { steps } = await api(`/api/approvals/${id}/changes`);
      content.replaceChildren(...steps.map((step) => el("div", { class: "review-part" },
        el("h3", { text: `${step.step} · ${step.peer}` }),
        el("ul", { class: "review-list" }, ...step.files.map((file) => el("li", {},
          el("span", { class: "mono", translate: "no", text: file.path }), " ",
          file.added === null ? el("span", { class: "muted", text: "(line counts unavailable)" })
            : el("span", { class: "diff-counts" },
              el("span", { class: "diff-added", text: `+${file.added}` }), " ",
              el("span", { class: "diff-removed", text: `−${file.removed}` }))))),
        el("div", { class: "task-actions" }, step.verified && step.patch
          ? el("button", {
            type: "button", class: "btn small", "aria-label": `Changes from ${step.step} on ${step.peer}`,
            onclick: (e) => openApprovalPatch(step, e.currentTarget),
          }, "Changes")
          : el("p", { class: "warn-text small", text: step.reason })))));
    } catch (err) {
      content.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
      loaded = false;
    }
  });
  return content;
}

function openApprovalPatch(step, opener) {
  const files = diffFileNodes(diffSections(step.patch));
  const close = el("button", { type: "button", class: "btn small", onclick: () => dialog.close() }, "Close");
  const dialog = el("dialog", { class: "wide", "aria-labelledby": "approval-patch-h" },
    el("div", { class: "dialog-body" },
      el("div", { class: "card-head" },
        el("h2", { id: "approval-patch-h", text: `Changes from ${step.step} · ${step.peer}` }),
        el("span", { class: "head-actions" }, close)),
      el("div", { class: "review-body" }, files.length ? files
        : el("pre", { class: "diff", tabindex: "0", translate: "no", text: step.patch }))));
  guardDialog(dialog);
  dialog.addEventListener("close", () => {
    dialog.remove();
    if (opener.isConnected) opener.focus();
  });
  document.body.append(dialog);
  dialog.showModal();
  close.focus();
}

function delegationErrorText(reason) {
  return reason ? `The boss left this for you: ${reason}` : "";
}

function renderApprovals() {
  const list = $("#approvals-list");
  const approvals = state.approvals ?? [];
  $("#approvals-panel").hidden = !approvals.length;
  $("#approvals-count").textContent = approvals.length;
  list.replaceChildren(...approvals.map((a) => {
    // A peer's request to approve its pull request (#1128): Approve or Decline, a note optional.
    const pull = Boolean(a.pull_request);
    const note = el("textarea", {
      rows: "2", class: "approval-note", maxlength: "500", "aria-label": `Note for request ${a.id}`,
      placeholder: pull ? "Note (optional, sent with a decline)"
        : a.changes ? "Note (required to ask for changes or reject)" : "Note (required to reject)",
    });
    // Its note is Markdown: Write / Preview shows it as it will look.
    const noteBox = mdPreview.attach(note, { name: `the note for request ${a.id}`, shown: "note" }).box;
    const error = el("p", { class: "form-error", role: "alert" });
    // approve: true, "changes" or false (reject).
    const answer = async (how, button) => {
      if (how !== true && !pull && !note.value.trim()) {
        error.textContent = how === "changes" ? "Say what to change." : "Say why you reject it.";
        note.focus();
        return;
      }
      button.disabled = true;
      try {
        await api(`/api/approvals/${a.id}`, {
          method: "POST",
          body: JSON.stringify({ approved: how === true, changes: how === "changes", note: note.value }),
        });
        toast(pull
          ? how === true ? "Approved: it posts an approving review with its GitHub account" : "Declined: the boss asks someone else"
          : how === true ? "Approved" : how === "changes" ? "Asked for changes: the work is done again, then you're asked again" : "Rejected");
      } catch (err) {
        button.disabled = false;
        error.textContent = err.message;
      }
    };
    const details = el("details", { open: pull }, el("summary", { text: "What you're approving" }),
      el("div", { class: "result", tabindex: "0" }, renderMarkdown(a.text)));
    if (a.plan_signoff) details.append(approvalChanges(a.id, details));
    return el("li", { class: `task approval${pull ? " pull-approval" : ""}` },
      el("div", { class: "task-top" },
        el("span", { class: "task-title", text: `${a.title} · from ${a.from}` }),
        el("span", { class: "status waiting", text: "Needs you" })),
      pull ? el("p", { class: "task-meta" }, externalLink(a.pull_request, "Pull request", `The pull request ${a.from} asks you to approve`)) : null,
      el("p", {
        id: `approval-review-error-${a.id}`, class: "warn-text small",
        hidden: !a.delegation_error, text: delegationErrorText(a.delegation_error),
      }),
      details,
      a.preview ? el("div", { class: "task-actions" },
        el("button", { type: "button", class: "btn small", onclick: (e) => openPreview({ approval: a.id }, e.currentTarget) }, previewText(a.preview)),
        el("span", {
          class: "task-meta",
          text: a.preview === "review pack"
            ? "Read the decks and design documents, and click through the prototype, before you answer"
            : "Click through the UX prototype before you answer",
        })) : null,
      noteBox,
      error,
      el("div", { class: "approval-actions" },
        el("button", { type: "button", class: "btn primary small", onclick: (e) => answer(true, e.currentTarget) }, "Approve"),
        a.changes
          ? el("button", {
            type: "button", class: "btn small",
            title: "The work is done again with your note, then you're asked again",
            onclick: (e) => answer("changes", e.currentTarget),
          }, "Ask for changes")
          : null,
        el("button", { type: "button", class: "btn small danger", onclick: (e) => answer(false, e.currentTarget) }, pull ? "Decline" : "Reject")));
  }));
}

// ---------- evidence runs ----------
let runsRequest = 0;
async function loadRuns() {
  const request = ++runsRequest;
  const res = await api("/api/runs");
  if (request !== runsRequest) return;
  const list = $("#runs-list");
  // Keep active resumptions for their step links, but only list saved evidence runs here.
  const runs = [...res.runs, ...(res.resuming ?? [])];
  // How runs resume each other, and the automatic resumes still to come: the plan cards show them.
  const links = res.run_links ?? [];
  const pending = res.auto_resumes ?? [];
  const changed = JSON.stringify([runs, links, pending])
    !== JSON.stringify([state.runs, state.runLinks ?? [], state.autoResumes ?? []]);
  Object.assign(state, { runs, runLinks: links, autoResumes: pending });
  if (changed) renderTasks();
  $("#runs-count").textContent = res.runs.length;
  list.replaceChildren();
  if (!res.runs.length) {
    list.append(el("li", { class: "empty" }, "No runs yet. Run a ", el("strong", { text: "Plan" }),
      " with claim: lines and verify= checks to collect evidence."));
  }
  for (const r of res.runs.slice(0, 20)) {
    const verdict = r.pull_request_checks_passed ? "PR checks passed"
      : r.claims ? (r.passed ? "Pass" : "Fail") : "No claims";
    const status = r.passed || r.pull_request_checks_passed ? "done" : r.claims ? "failed" : "skipped";
    const links = [];
    if (r.resumes) links.push(" · Resumes run ", resumeRunLink(r.resumes));
    if (r.resumed_by?.length) links.push(" · Resumed by run ", ...r.resumed_by.flatMap((id, i) => [i ? ", " : null, resumeRunLink(id)]));
    list.append(el("li", { class: "run-item", id: `run-${r.id}` },
      el("button", { type: "button", class: "run-open", onclick: () => openRun(r.id), "aria-label": `Open evidence run ${r.id}: ${r.title}`, title: `Evidence run ${r.id}` },
        // What it was about is prose: its id only when it has no title.
        el("span", { class: r.title ? "task-title run-title" : "task-title", text: r.title || r.id }),
        el("span", { class: `status ${status}`, text: verdict })),
      el("div", { class: "task-meta" }, `${r.plan != null ? `Plan ${r.plan} · ` : ""}${stamp(r.started_unix * 1000)} · ${r.proven}/${r.claims} claims proven · ${r.steps_done}/${r.steps} steps done`, ...links)));
  }
}

// ---------- plan settings ----------
let autoResumeEnabled;
let savingAutoResume = false;

function renderAutoResume() {
  const btn = $("#plan-auto-resume");
  btn.disabled = savingAutoResume || autoResumeEnabled === undefined;
  btn.textContent = savingAutoResume ? "Saving…" : autoResumeEnabled === undefined ? "Loading…"
    : autoResumeEnabled ? "Turn off automatic resumes" : "Turn on automatic resumes";
}

async function loadAutoResume() {
  const before = autoResumeEnabled;
  try {
    const { enabled } = await api("/api/plans/auto-resume");
    if (!savingAutoResume) autoResumeEnabled = enabled;
    $("#plan-auto-resume-error").textContent = "";
  } catch (err) {
    $("#plan-auto-resume-error").textContent = err.message;
  }
  renderAutoResume();
  // A stopped plan's card says when automatic resumes are off.
  if (autoResumeEnabled !== before) renderTasks();
}

async function changeAutoResume() {
  savingAutoResume = true;
  $("#plan-auto-resume-error").textContent = "";
  renderAutoResume();
  try {
    const { enabled } = await api("/api/plans/auto-resume", {
      method: "PUT", body: JSON.stringify({ enabled: !autoResumeEnabled }),
    });
    autoResumeEnabled = enabled;
    renderTasks();
  } catch (err) {
    $("#plan-auto-resume-error").textContent = err.message;
  } finally {
    savingAutoResume = false;
    renderAutoResume();
  }
}

let delegateSetting;
let savingDelegate = false;

function renderDelegateSetting() {
  const button = $("#plan-delegate");
  button.disabled = savingDelegate || delegateSetting === undefined;
  button.textContent = savingDelegate ? "Saving…" : delegateSetting === undefined ? "Loading…"
    : `Turn ${delegateSetting ? "off" : "on"} delegated sign-offs`;
}

async function loadDelegateSetting() {
  try {
    const { enabled } = await api("/api/plans/delegate");
    if (!savingDelegate) delegateSetting = enabled;
    $("#plan-delegate-error").textContent = "";
  } catch (err) {
    $("#plan-delegate-error").textContent = err.message;
  }
  renderDelegateSetting();
}

async function changeDelegateSetting() {
  savingDelegate = true;
  $("#plan-delegate-error").textContent = "";
  renderDelegateSetting();
  try {
    const { enabled } = await api("/api/plans/delegate", {
      method: "PUT", body: JSON.stringify({ enabled: !delegateSetting }),
    });
    delegateSetting = enabled;
  } catch (err) {
    $("#plan-delegate-error").textContent = err.message;
  } finally {
    savingDelegate = false;
    renderDelegateSetting();
  }
}

// The Merging card (#1198): three switches that show their state, and the pull requests held
// one by one with Release… on each.
let mergeMode;
let savingMerge = false;

/** Shows switch `#id` on or off (aria-checked) and its state line `#id-state`: `text`, else On
 * or Off; `busy` while it saves. It is disabled while it saves, loads or is `blocked`. */
function renderMergeSwitch(id, { on, saving, busy = "Saving…", blocked = false, text }) {
  const button = $(`#${id}`);
  if (!button) return;
  button.disabled = saving || on === undefined || blocked;
  button.setAttribute("aria-checked", String(Boolean(on)));
  const said = saving ? busy : on === undefined ? "Loading…" : text ?? (on ? "On" : "Off");
  const line = $(`#${id}-state`);
  if (line.textContent !== said) line.textContent = said;
}

function renderMergeSetting() {
  renderMergeSwitch("plan-merge", {
    on: mergeMode === undefined ? undefined : mergeMode === "auto", saving: savingMerge,
  });
  // The merge queue works only with automatic merges.
  renderMergeQueueSetting();
}

async function loadMergeSetting() {
  try {
    const { mode } = await api("/api/plans/merge");
    if (!savingMerge) mergeMode = mode;
    $("#plan-merge-error").textContent = "";
  } catch (err) {
    $("#plan-merge-error").textContent = err.message;
  }
  renderMergeSetting();
}

async function changeMergeSetting() {
  if (savingMerge || mergeMode === undefined) return;
  savingMerge = true;
  $("#plan-merge-error").textContent = "";
  renderMergeSetting();
  try {
    const { mode } = await api("/api/plans/merge", {
      method: "PUT", body: JSON.stringify({ mode: mergeMode === "auto" ? "owner" : "auto" }),
    });
    mergeMode = mode;
  } catch (err) {
    $("#plan-merge-error").textContent = err.message;
  } finally {
    savingMerge = false;
    renderMergeSetting();
  }
}

// With automatic merges: whether ready pull requests take turns per repository (#1093).
let mergeQueueMode;
let savingMergeQueue = false;

function renderMergeQueueSetting() {
  const manual = mergeMode !== undefined && mergeMode !== "auto";
  renderMergeSwitch("plan-merge-queue", {
    on: mergeQueueMode === undefined ? undefined : mergeQueueMode === "strict",
    saving: savingMergeQueue, blocked: mergeMode === undefined || manual,
  });
  const why = $("#plan-merge-queue-why");
  if (why) {
    why.textContent = manual
      ? "Not used while automatic merges are off: you merge pull requests on GitHub. Turn on Merge pull requests automatically to change it."
      : "";
  }
}

async function loadMergeQueueSetting() {
  try {
    const { mode } = await api("/api/plans/merge-queue");
    if (!savingMergeQueue) mergeQueueMode = mode;
    $("#plan-merge-queue-error").textContent = "";
  } catch (err) {
    $("#plan-merge-queue-error").textContent = err.message;
  }
  renderMergeQueueSetting();
}

async function changeMergeQueueSetting() {
  if (savingMergeQueue || mergeQueueMode === undefined || mergeMode !== "auto") return;
  savingMergeQueue = true;
  $("#plan-merge-queue-error").textContent = "";
  renderMergeQueueSetting();
  try {
    const { mode } = await api("/api/plans/merge-queue", {
      method: "PUT", body: JSON.stringify({ mode: mergeQueueMode === "strict" ? "off" : "strict" }),
    });
    mergeQueueMode = mode;
  } catch (err) {
    $("#plan-merge-queue-error").textContent = err.message;
  } finally {
    savingMergeQueue = false;
    renderMergeQueueSetting();
  }
}

// Every merge held until released (proofkin plans merge freeze, #1125): state.mergeFreeze is
// who held them and since when, null when they aren't, undefined while it loads.
let savingMergeFreeze = false;

/** How many of your plans' pull requests are ready to merge and wait, as /api/state says. */
function mergeReadyCount() {
  return (state.tasks ?? []).filter((t) => t.pull_request && t.plan && !t.for_peer && !t.finished_ms
    && t.status === "running" && t.progress?.ready_pull_request).length;
}

function renderMergeFreezeSetting() {
  const freeze = state.mergeFreeze;
  renderMergeSwitch("plan-merge-freeze", {
    on: freeze === undefined ? undefined : Boolean(freeze), saving: savingMergeFreeze,
    busy: freeze ? "Releasing…" : "Holding…",
    text: freeze
      ? `On: held by ${freeze.by} since ${stamp(freeze.at_ms)} · ${mergeReadyCount()} ready and waiting`
      : "Off",
  });
}

async function loadMergeFreezeSetting() {
  try {
    const { freeze } = await api("/api/plans/merge-freeze");
    if (!savingMergeFreeze) state.mergeFreeze = freeze ?? null;
    $("#plan-merge-freeze-error").textContent = "";
  } catch (err) {
    $("#plan-merge-freeze-error").textContent = err.message;
  }
  renderMergeFreezeSetting();
  // The pull request steps' cards say every merge is held.
  renderTasks();
}

/** Holds every merge, or releases them after asking: the boss then merges each ready one. */
async function changeMergeFreezeSetting() {
  if (savingMergeFreeze || state.mergeFreeze === undefined) return;
  const frozen = !state.mergeFreeze;
  if (!frozen) {
    const ready = mergeReadyCount();
    const now = ready === 1 ? " 1 is ready now." : ready ? ` ${ready} are ready now.` : "";
    if (!(await confirmDialog({
      title: "Release all merges?",
      body: `The boss merges each pull request as soon as it's ready: CI passed and sign-offs approved.${now} Pull requests held one by one stay held.`,
      confirm: "Release all merges",
      focusFallback: () => $("#plan-merge-freeze"),
    }))) return;
    if (savingMergeFreeze || !state.mergeFreeze) return;
  }
  savingMergeFreeze = true;
  $("#plan-merge-freeze-error").textContent = "";
  renderMergeFreezeSetting();
  try {
    const { freeze } = await api("/api/plans/merge-freeze", {
      method: "PUT", body: JSON.stringify({ frozen, from: "web_ui" }),
    });
    state.mergeFreeze = freeze ?? null;
  } catch (err) {
    $("#plan-merge-freeze-error").textContent = err.message;
  } finally {
    savingMergeFreeze = false;
    renderMergeFreezeSetting();
    renderTasks();
  }
}

/** Releases of a step's merge hold under way, by `plan:step`: their buttons stay disabled and
 * say so while the cards are drawn again. */
const mergeReleases = new Set();
let mergeHoldsError = "";

/** Your plans' pull request steps whose merge is held one by one (#1125), as /api/state says. */
function mergeHeldSteps() {
  const seen = new Set();
  return (state.tasks ?? []).filter((t) => {
    if (!t.pull_request || !t.plan || t.for_peer || t.finished_ms || !t.paused?.merge) return false;
    const key = `${t.plan}:${t.step}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** What a step's held pull request is called: `#7`, or the step's pull request before it has one. */
function mergeHoldName(t) {
  const pull = t.progress?.pull;
  return pull ? `#${pull.number}` : `step ${t.step}'s pull request`;
}

/** A held pull request in the Merging card: the pull request (linked), its plan and step, who
 * held it and when, and Release…. */
function mergeHoldRow(t) {
  const key = `${t.plan}:${t.step}`;
  const pull = t.progress?.pull;
  const hold = t.paused.merge;
  const going = mergeReleases.has(key);
  return el("li", { class: "merge-hold" },
    el("p", {},
      pull ? externalLink(pull.url, `#${pull.number}`, `Pull request #${pull.number}`) : `Step ${t.step}'s pull request`,
      ` · plan ${t.plan}, step ${t.step}`),
    el("p", { class: "muted small", text: `Held by ${hold.by} · ${stamp(hold.at_ms)}` }),
    el("button", {
      type: "button", class: "btn small", "data-release-hold": key,
      "aria-label": `${going ? "Releasing" : "Release"} the hold on ${mergeHoldName(t)}`,
      disabled: going || undefined,
      onclick: () => releaseMergeHold(t, { inline: true }),
    }, going ? "Releasing…" : "Release…"));
}

function renderMergeHolds() {
  const list = $("#plan-merge-holds");
  if (!list) return;
  const held = mergeHeldSteps();
  // The Release… button that has focus keeps it when the list is drawn again.
  const focused = document.activeElement?.closest?.("[data-release-hold]");
  const key = focused && list.contains(focused) ? focused.getAttribute("data-release-hold") : null;
  list.replaceChildren(...(held.length ? held.map(mergeHoldRow)
    : [el("li", { class: "muted small", text: "None held. To hold one, use Hold merge on its step's card in Tasks." })]));
  if (key) list.querySelector(`[data-release-hold="${CSS.escape(key)}"]`)?.focus();
  $("#plan-merge-holds-error").textContent = mergeHoldsError;
}

/** Draws again what the Merging card says of the tasks: how many wait, and which are held. */
function renderMergeCard() {
  renderMergeFreezeSetting();
  renderMergeHolds();
}

/** Releases the hold on plan step `t`'s merge after asking (#1198), from the Merging card's
 * list (`inline`: an error shows there) or the step's card (in a toast). */
async function releaseMergeHold(t, { inline = false } = {}) {
  const key = `${t.plan}:${t.step}`;
  if (mergeReleases.has(key)) return;
  const mark = inline ? "data-release-hold" : "data-release-step";
  const button = () => document.querySelector(`[${mark}="${CSS.escape(key)}"]`);
  const holdButton = () => document.querySelector(`[data-pause="${CSS.escape(`${key}:merge`)}"]`);
  const all = state.mergeFreeze
    ? " All merges are held now too: it waits until you release them." : "";
  if (!(await confirmDialog({
    title: `Release the hold on ${mergeHoldName(t)}?`,
    body: `The boss merges it as soon as it's ready: CI passed and sign-offs approved.${all}`,
    confirm: "Release hold",
    focusFallback: () => button() ?? (inline ? $("#plan-merge-holds-h") : holdButton()),
  }))) return;
  if (mergeReleases.has(key)) return;
  mergeReleases.add(key);
  if (inline) mergeHoldsError = "";
  renderTasks();
  try {
    const path = `/api/plans/${t.plan}/steps/${encodeURIComponent(t.step)}/release`;
    const result = await api(path, { method: "POST" });
    if (result.message) toast(result.message);
  } catch (err) {
    if (inline) mergeHoldsError = err.message;
    else toast(err.message, "error");
  } finally {
    mergeReleases.delete(key);
    renderTasks();
    (button() ?? (inline ? $("#plan-merge-holds-h") : holdButton()))?.focus();
  }
}

// Whether pull request steps cancel CI on a head that conflicts with its base (#1145).
let cancelCiEnabled;
let savingCancelCi = false;

function renderCancelCiSetting() {
  const button = $("#plan-cancel-ci");
  button.disabled = savingCancelCi || cancelCiEnabled === undefined;
  button.textContent = savingCancelCi ? "Saving…" : cancelCiEnabled === undefined ? "Loading…"
    : cancelCiEnabled ? "Leave CI running on conflicts" : "Cancel CI on conflicts";
}

async function loadCancelCiSetting() {
  try {
    const { enabled } = await api("/api/plans/cancel-ci-on-conflict");
    if (!savingCancelCi) cancelCiEnabled = enabled;
    $("#plan-cancel-ci-error").textContent = "";
  } catch (err) {
    $("#plan-cancel-ci-error").textContent = err.message;
  }
  renderCancelCiSetting();
}

async function changeCancelCiSetting() {
  savingCancelCi = true;
  $("#plan-cancel-ci-error").textContent = "";
  renderCancelCiSetting();
  try {
    const { enabled } = await api("/api/plans/cancel-ci-on-conflict", {
      method: "PUT", body: JSON.stringify({ enabled: !cancelCiEnabled }),
    });
    cancelCiEnabled = enabled;
  } catch (err) {
    $("#plan-cancel-ci-error").textContent = err.message;
  } finally {
    savingCancelCi = false;
    renderCancelCiSetting();
  }
}

// Where the checks a folder's pull request CI also runs go (proofkin plan checks).
const CHECKS_PLACES = [
  { mode: "local", text: "On the worker", short: "on the worker",
    hint: "Steps run every check before the pull request, as without this setting." },
  { mode: "ci", text: "Left to the pull request's CI", short: "left to CI",
    hint: "Steps skip the checks the folder's CI also runs; that CI is their gate." },
  { mode: "auto", text: "Whichever is faster", short: "whichever is faster",
    hint: "By the recorded times of the worker's check and the CI job; CI while either is unknown." },
];
let checksMode;
let savingChecks = false;

function renderChecksSetting() {
  const place = CHECKS_PLACES.find((p) => p.mode === checksMode);
  const label = savingChecks ? "Saving…" : place ? `CI's checks: ${place.short}` : "Loading…";
  $("#plan-checks-control").replaceChildren(menuButton({
    id: "plan-checks", label,
    ariaLabel: `${label}. Where steps run the checks a folder's pull request CI also runs`,
    title: "Where steps run the checks a folder's pull request CI also runs",
    disabled: savingChecks || !place,
    items: CHECKS_PLACES.map((p) => ({
      text: p.text, hint: p.hint, checked: p.mode === checksMode,
      onclick: () => p.mode === checksMode ? undefined : changeChecksSetting(p.mode),
    })),
  }));
}

async function loadChecksSetting() {
  try {
    const { mode } = await api("/api/plans/checks");
    if (!savingChecks) checksMode = mode;
    $("#plan-checks-error").textContent = "";
  } catch (err) {
    $("#plan-checks-error").textContent = err.message;
  }
  renderChecksSetting();
}

async function changeChecksSetting(mode) {
  savingChecks = true;
  $("#plan-checks-error").textContent = "";
  renderChecksSetting();
  try {
    ({ mode: checksMode } = await api("/api/plans/checks", {
      method: "PUT", body: JSON.stringify({ mode }),
    }));
  } catch (err) {
    $("#plan-checks-error").textContent = err.message;
  } finally {
    savingChecks = false;
    renderChecksSetting();
    $("#plan-checks")?.focus();
  }
}

function upgradeToggle(name, label) {
  const selector = `#plan-${name}`;
  const path = `/api/plans/${name}`;
  let enabled;
  let saving = false;

  function render() {
    const button = $(selector);
    button.disabled = saving || enabled === undefined;
    button.textContent = saving ? "Saving…" : enabled === undefined ? "Loading…" : label(enabled);
  }

  return {
    enabled: () => enabled,
    async load() {
      try {
        const setting = await api(path);
        if (!saving) enabled = setting.enabled;
        $(`${selector}-error`).textContent = "";
      } catch (err) {
        $(`${selector}-error`).textContent = err.message;
      }
      render();
    },
    async change() {
      saving = true;
      $(`${selector}-error`).textContent = "";
      render();
      try {
        const setting = await api(path, { method: "PUT", body: JSON.stringify({ enabled: !enabled }) });
        enabled = setting.enabled;
      } catch (err) {
        $(`${selector}-error`).textContent = err.message;
      } finally {
        saving = false;
        render();
      }
    },
  };
}

const upgradePeersSetting = upgradeToggle("upgrade-peers", (enabled) =>
  `Turn ${enabled ? "off" : "on"} automatic peer upgrades`);
const installReleasesSetting = upgradeToggle("install-releases", (enabled) =>
  enabled ? "Stop installing new releases when idle" : "Install new releases when idle");
// Keep work off this machine (#1050): no squad, #any or fallback step goes to an agent here.
const workOffSetting = upgradeToggle("work-off", (enabled) =>
  enabled ? "Let work run on this machine" : "Keep work off this machine");
// Automatic limits (#1114): the boss applies its capacity proposals within the owners' ranges.
const autoLimitsSetting = upgradeToggle("auto-limits", (enabled) =>
  enabled ? "Only propose limits" : "Apply limits within the owners' ranges");

function loadUpgradeSettings() {
  return Promise.all([upgradePeersSetting.load(), installReleasesSetting.load(), workOffSetting.load(),
    autoLimitsSetting.load()]);
}

let keepAwake;
let savingKeepAwake = false;

function keepAwakeText({ status, plans, peer_tasks }) {
  switch (status) {
    case "off": return "Off";
    case "battery": return "This machine may sleep: it runs on battery";
    case "power-unknown": return "This machine may sleep: its power source is unknown";
    case "unavailable": return "This machine can't be kept awake";
    case "holding": {
      const work = [];
      if (plans) work.push(`${plans} ${plans === 1 ? "plan" : "plans"} running`);
      if (peer_tasks) work.push(peer_tasks === 1 ? "1 task for a peer" : `${peer_tasks} tasks for peers`);
      return work.length ? `Keeping this machine awake: ${work.join(", ")}`
        : "Keeping this machine awake briefly after work ended";
    }
    default: return "This machine may sleep: no plans or tasks for peers are running";
  }
}

function renderKeepAwakeButton(button) {
  const onBattery = keepAwake?.mode === "always";
  button.disabled = savingKeepAwake || onBattery;
  button.textContent = savingKeepAwake ? "Saving…"
    : onBattery ? "Keep awake on battery is on" : "Keep awake on battery";
}

function keepAwakeAction() {
  const error = el("p", { class: "form-error", role: "alert" });
  const button = el("button", {
    type: "button", class: "btn small keep-awake-action",
    onclick: async () => {
      if (savingKeepAwake || keepAwake?.mode === "always") return;
      error.textContent = "";
      try {
        await saveKeepAwake("always");
      } catch (err) {
        error.textContent = err.message;
      }
    },
  });
  renderKeepAwakeButton(button);
  return [button, error];
}

function renderKeepAwakeControls() {
  const select = $("#plan-keep-awake");
  select.disabled = savingKeepAwake || !keepAwake;
  const unchanged = select.disabled || select.value === keepAwake.mode;
  $("#plan-keep-awake-cancel").disabled = unchanged;
  const save = $("#plan-keep-awake-save");
  save.disabled = unchanged;
  save.textContent = savingKeepAwake ? "Saving…" : "Save";
  for (const button of document.querySelectorAll("#feed .keep-awake-action")) {
    renderKeepAwakeButton(button);
  }
}

function showKeepAwake(snapshot, reset = false) {
  const select = $("#plan-keep-awake");
  if (reset || !keepAwake || select.value === keepAwake.mode) select.value = snapshot.mode;
  if (!keepAwake) $("#plan-keep-awake-error").textContent = "";
  keepAwake = snapshot;
  $("#plan-keep-awake-status").textContent = keepAwakeText(snapshot);
  renderKeepAwakeControls();
}

async function loadKeepAwake() {
  const before = keepAwake;
  try {
    const snapshot = await api("/api/plans/keep-awake");
    if (keepAwake === before) showKeepAwake(snapshot);
  } catch (err) {
    if (!keepAwake) $("#plan-keep-awake-error").textContent = err.message;
  }
}

async function changeKeepAwake(event) {
  event.preventDefault();
  const mode = $("#plan-keep-awake").value;
  if (!keepAwake || mode === keepAwake.mode || savingKeepAwake) return;
  const error = $("#plan-keep-awake-error");
  error.textContent = "";
  try {
    await saveKeepAwake(mode);
  } catch (err) {
    error.textContent = err.message;
  }
}

async function saveKeepAwake(mode) {
  const before = keepAwake;
  savingKeepAwake = true;
  renderKeepAwakeControls();
  try {
    const saved = await api("/api/plans/keep-awake", {
      method: "PUT", body: JSON.stringify({ mode }),
    });
    showKeepAwake(keepAwake !== before && keepAwake.mode === saved.mode ? keepAwake : saved, true);
  } finally {
    savingKeepAwake = false;
    renderKeepAwakeControls();
  }
}

// This agent › Limits (#1107): the owner's own limits, the ranges a controlling boss may set
// them within, and a boss's changes in effect, with Reset to my values.
let agentLimits;
let savingAgentLimits = false;

/** Each field of the Limits form: its key in the owner's limits or ranges, and whether it is a
 * size, a percentage or a whole number at least `min`. */
const AGENT_LIMIT_FIELDS = [
  { id: "tasks", key: "tasks", name: "Tasks at once", min: 1 },
  { id: "queue", key: "queue", name: "Queue", min: 0 },
  { id: "memory", key: "memory_floor", name: "Memory floor", size: true },
  { id: "disk", key: "disk_floor", name: "Disk floor", size: true },
  { id: "cpu", key: "cpu_ceiling", name: "Processor ceiling", min: 1, max: 100 },
  { id: "machine-tasks", key: "machine_tasks", name: "Tasks on this machine", min: 1 },
];
const AGENT_LIMIT_RANGES = [
  { id: "tasks-max", key: "tasks_max", name: "Most tasks at once", min: 1 },
  { id: "queue-max", key: "queue_max", name: "Longest queue", min: 0 },
  { id: "machine-tasks-max", key: "machine_tasks_max", name: "Most tasks on this machine", min: 1 },
  { id: "cpu-ceiling-max", key: "cpu_ceiling_max", name: "Highest processor ceiling", min: 1, max: 100 },
  { id: "memory-floor-min", key: "memory_floor_min", name: "Lowest memory floor", size: true },
  { id: "disk-floor-min", key: "disk_floor_min", name: "Lowest disk floor", size: true },
];

/** The form's text for each field from `values` (the owner's limits or ranges). */
function agentLimitsText(fields, values) {
  return Object.fromEntries(fields.map((f) => [f.id,
    f.size ? limitSize(values?.[f.key]) : typeof values?.[f.key] === "number" ? String(values[f.key]) : ""]));
}

/** The request body for what is typed in `fields`, or the field that is wrong and why: whole
 * numbers are checked here, sizes by the agent (as `proofkin agent limits` reads them). */
function agentLimitsValues(fields, typed) {
  const out = {};
  for (const f of fields) {
    const text = String(typed[f.id] ?? "").trim();
    if (!text) continue;
    if (f.size) {
      out[f.key] = text;
      continue;
    }
    const max = f.max ?? 4294967295;
    if (!/^\d+$/.test(text) || Number(text) < f.min || Number(text) > max) {
      const range = f.max ? `from ${f.min} to ${f.max}` : `, at least ${f.min}`;
      return { field: f.id, problem: `${f.name}: enter a whole number${f.max ? " " : ""}${range}.` };
    }
    out[f.key] = Number(text);
  }
  return { values: out };
}

/** The request for the Limits form as typed against what the agent said (`info`): only the
 * part that changed goes, each as a whole (an empty field back to its default), so saving
 * the ranges alone keeps a boss's changes; or the field that is wrong and why. */
function agentLimitsBody(typed, info) {
  const limits = agentLimitsValues(AGENT_LIMIT_FIELDS, typed);
  if (!limits.values) return limits;
  const ranges = agentLimitsValues(AGENT_LIMIT_RANGES, typed);
  if (!ranges.values) return ranges;
  const same = (fields, values) => {
    const before = agentLimitsText(fields, values);
    return fields.every((f) => String(typed[f.id] ?? "").trim() === before[f.id]);
  };
  const body = {};
  if (!same(AGENT_LIMIT_FIELDS, info?.limits)) body.limits = { ...limits.values, reset: true };
  if (!same(AGENT_LIMIT_RANGES, info?.ranges)) Object.assign(body, ranges.values, { reset_ranges: true });
  return { body };
}

/** The lines the Limits card shows about a boss's changes: "Set by boss: tasks at once: 3
 * (within your range 1 to 4)"; none when the owner's own are in effect. */
function agentLimitsBossLines(info) {
  const boss = info?.boss;
  if (!boss) return [];
  const described = boss.described?.length ? boss.described : ["its changes"];
  return described.map((text) => `Set by ${boss.name}: ${text}`);
}

/** The Limits setting's value in words: "2 at once · queue of 10", with who set them. */
function agentLimitsValue(info) {
  if (!info) return null;
  const tasks = info.effective?.tasks ?? 2;
  const queue = info.effective?.queue ?? 10;
  return `${tasks} at once · queue of ${queue}${info.boss ? ` · set by ${info.boss.name}` : ""}`;
}

function agentLimitsInput(id) {
  return $(`#agent-limits-${id}`);
}

function renderAgentLimits(info, reset = false) {
  const before = agentLimits;
  agentLimits = info;
  const typed = Object.fromEntries([...AGENT_LIMIT_FIELDS, ...AGENT_LIMIT_RANGES]
    .map((f) => [f.id, agentLimitsInput(f.id).value]));
  const was = { ...agentLimitsText(AGENT_LIMIT_FIELDS, before?.limits), ...agentLimitsText(AGENT_LIMIT_RANGES, before?.ranges) };
  const now = { ...agentLimitsText(AGENT_LIMIT_FIELDS, info.limits), ...agentLimitsText(AGENT_LIMIT_RANGES, info.ranges) };
  // Keep what the owner is typing; refresh the fields they haven't changed.
  for (const [id, text] of Object.entries(now)) {
    if (reset || !before || typed[id] === was[id]) agentLimitsInput(id).value = text;
  }
  $("#agent-limits-summary").textContent = `In effect: ${info.summary}.`;
  $("#agent-limits-ranges-summary").textContent = `${info.ranges_summary.charAt(0).toUpperCase()}${info.ranges_summary.slice(1)}.`;
  const lines = agentLimitsBossLines(info);
  $("#agent-limits-boss").hidden = !lines.length;
  $("#agent-limits-boss-list").replaceChildren(...lines.map((text) => el("li", { text })));
  const proposals = info.proposals ?? [];
  $("#agent-limits-proposals").hidden = !proposals.length;
  $("#agent-limits-proposal-list").replaceChildren(...proposals.map(limitProposalItem));
  renderAgentLimitsControls();
}

/** A boss's proposal for this agent's limits (#1114): what it saw and suggests, its evidence,
 * and Dismiss and Apply (which makes the change the owner's own limits). */
function limitProposalItem(proposal) {
  const error = el("p", { class: "form-error", role: "alert" });
  const dismiss = el("button", { type: "button", class: "btn small", text: "Dismiss" });
  const apply = el("button", { type: "button", class: "btn small primary", text: "Apply" });
  const send = (action, button, busy) => async () => {
    if (button.disabled) return;
    error.textContent = "";
    dismiss.disabled = apply.disabled = true;
    const label = button.textContent;
    button.textContent = busy;
    try {
      renderAgentLimits(await api(`/api/limits/proposals/${action}`, {
        method: "POST", body: JSON.stringify({ from: proposal.from }),
      }));
      if (action === "apply") toast(`Applied ${proposal.from}'s proposal: ${proposal.changed.join(", ")}`);
      if (focusLost()) $("#agent-limits-save").focus();
    } catch (err) {
      error.textContent = err.message;
      dismiss.disabled = apply.disabled = false;
      button.textContent = label;
    }
  };
  dismiss.addEventListener("click", send("dismiss", dismiss, "Dismissing…"));
  apply.addEventListener("click", send("apply", apply, "Applying…"));
  return el("li", { class: "limit-proposal" },
    el("p", { class: "small", text: `${proposal.from} proposes: ${proposal.text}` }),
    el("ul", { class: "small limit-evidence", "aria-label": "Evidence" },
      (proposal.evidence ?? []).map((text) => el("li", { text }))),
    el("p", { class: "muted small", text: `Apply sets ${proposal.changed.join(", ")} · proposed ${stamp(proposal.at_ms)}` }),
    error,
    el("div", { class: "form-actions" }, dismiss, apply));
}

function renderAgentLimitsControls() {
  const save = $("#agent-limits-save");
  save.disabled = savingAgentLimits || !agentLimits;
  save.textContent = savingAgentLimits ? "Saving…" : "Save limits";
  $("#agent-limits-cancel").disabled = savingAgentLimits || !agentLimits;
}

async function loadAgentLimits() {
  try {
    const info = await api("/api/limits");
    if (!savingAgentLimits) renderAgentLimits(info);
  } catch (err) {
    if (!agentLimits) $("#agent-limits-error").textContent = err.message;
  }
}

async function saveAgentLimits(event) {
  event.preventDefault();
  if (savingAgentLimits || !agentLimits) return;
  const error = $("#agent-limits-error");
  error.textContent = "";
  const all = [...AGENT_LIMIT_FIELDS, ...AGENT_LIMIT_RANGES];
  for (const f of all) agentLimitsInput(f.id).removeAttribute("aria-invalid");
  const typed = Object.fromEntries(all.map((f) => [f.id, agentLimitsInput(f.id).value]));
  const { body, field, problem } = agentLimitsBody(typed, agentLimits);
  if (!body) {
    error.textContent = problem;
    agentLimitsInput(field).setAttribute("aria-invalid", "true");
    agentLimitsInput(field).focus();
    return;
  }
  if (!Object.keys(body).length) return;
  savingAgentLimits = true;
  renderAgentLimitsControls();
  try {
    const info = await api("/api/limits", { method: "POST", body: JSON.stringify(body) });
    savingAgentLimits = false;
    renderAgentLimits(info, true);
    toast("Saved this agent's limits");
  } catch (err) {
    error.textContent = err.message;
  } finally {
    savingAgentLimits = false;
    renderAgentLimitsControls();
  }
}

function cancelAgentLimits() {
  if (!agentLimits || savingAgentLimits) return;
  $("#agent-limits-error").textContent = "";
  for (const f of [...AGENT_LIMIT_FIELDS, ...AGENT_LIMIT_RANGES]) agentLimitsInput(f.id).removeAttribute("aria-invalid");
  renderAgentLimits(agentLimits, true);
}

/** Undoes a controlling boss's changes: the owner's own limits are in effect again. */
async function resetBossLimits() {
  const button = $("#agent-limits-reset-boss");
  if (button.disabled) return;
  const error = $("#agent-limits-error");
  error.textContent = "";
  button.disabled = true;
  button.textContent = "Resetting…";
  try {
    renderAgentLimits(await api("/api/limits/reset-boss", { method: "POST" }));
  } catch (err) {
    error.textContent = err.message;
  } finally {
    button.disabled = false;
    button.textContent = "Reset to my values";
    // The button hides with the boss's changes: focus goes on to the form.
    if (focusLost() || (document.activeElement === button && $("#agent-limits-boss").hidden)) {
      $("#agent-limits-save").focus();
    }
  }
}

// This agent › Pull request reviews (#1127): the repositories whose pull requests this agent
// reviews for which peers, how, and the form that opts it in. It posts with its own GitHub
// account, never approving.
let peerReviews;
let savingPeerReviews = false;
const PEER_REVIEW_HOW = {
  "code-review": { engine: () => "skill:code-review", name: null },
  skill: { engine: (name) => `skill:${name}`, name: "Skill" },
  agent: { engine: (name) => `agent:${name}`, name: "Agent role" },
  "copilot-review": { engine: () => "copilot-review", name: null },
};

/** The setting's value in words: "ada/app for boss, carol", or "Off". */
function peerReviewsValue(info) {
  if (!info) return null;
  if (!info.offers.length) return "Off";
  return info.offers.map((o) => `${o.repo} for ${o.requesters.join(", ")}`).join(" · ");
}

/** How it approves for each peer (#1128): "approves automatically for boss; asks you for carol";
 * "comments automatically for boss, never approving" when its owner has it post automatic
 * decisions as comments (comment-only, #1209). */
function peerApproveText(o) {
  const words = { auto: "approves automatically", ask: "asks you before approving" };
  const parts = Object.entries(o.approve ?? {}).filter(([, p]) => words[p.mode])
    .map(([name, p]) => (p.mode === "auto" && p.comment_only
      ? `comments automatically for ${name}, never approving`
      : `${words[p.mode]} for ${name}`));
  return parts.join("; ");
}

/** Whether an offer has this agent post approvals for someone: asking its owner, or
 * automatically and not comment-only. */
function peerApprovesSomeone(o) {
  return Object.values(o.approve ?? {}).some((p) => p.mode === "ask" || (p.mode === "auto" && !p.comment_only));
}

/** An offer in words: "ada/app for boss, carol · code-review (gpt-5) · runs the folder's checks". */
function peerReviewOfferText(o) {
  const how = o.model ? `${o.engine_label} (${o.model})` : o.engine_label;
  const approve = peerApproveText(o);
  return `${o.repo} for ${o.requesters.join(", ")} · ${how}${o.folder ? " · runs the folder's checks" : ""}${approve ? ` · ${approve}` : ""}`;
}

/** A whole number of at least 1 typed in `text`, null for none, or NaN when it isn't one. */
function peerApproveLimit(text) {
  const typed = String(text ?? "").trim();
  if (!typed) return null;
  return /^[0-9]+$/.test(typed) && Number(typed) >= 1 ? Number(typed) : NaN;
}

/** The form's request, or what is wrong with it: { body } or { problem }. */
function peerReviewsBody(typed) {
  const repo = typed.repo.trim();
  if (!repo) return { problem: "Name a shared folder or an owner/repo." };
  if (!typed.requesters.length) return { problem: "Choose at least one peer to review for." };
  const how = PEER_REVIEW_HOW[typed.how];
  const name = typed.name.trim();
  if (how.name && !name) return { problem: `Name the ${how.name.toLowerCase()} that reviews.` };
  const body = { repo, on: true, requesters: typed.requesters, engine: how.engine(name) };
  const model = typed.model.trim();
  if (model && typed.how !== "copilot-review") body.model = model;
  // Approving is off unless chosen: then the limits typed, the agent's defaults otherwise.
  if (typed.approve && typed.approve !== "off") {
    const maxLines = peerApproveLimit(typed.maxLines);
    const perHour = peerApproveLimit(typed.perHour);
    if (Number.isNaN(maxLines)) return { problem: "Most changed lines is a whole number of at least 1." };
    if (Number.isNaN(perHour)) return { problem: "Approvals per hour is a whole number of at least 1." };
    body.approve = typed.approve;
    const never = (typed.never ?? "").split(",").map((g) => g.trim()).filter(Boolean);
    if (never.length) body.never_approve = never;
    if (maxLines !== null) body.max_lines = maxLines;
    if (perHour !== null) body.per_hour = perHour;
    // Its automatic decisions as comments, never approvals (#1209).
    if (typed.approve === "auto" && typed.commentOnly) body.comment_only = true;
  }
  return { body };
}

/** The peers `body` newly turns approving automatically on for that are another person's
 * agents (#1209), with that person's GitHub login: [{ name, login }]. */
function peerReviewsPeople(info, body) {
  if (body.approve !== "auto") return [];
  const offer = (info?.offers ?? []).find((o) => o.repo.toLowerCase() === body.repo.toLowerCase());
  return body.requesters.filter((name) => info?.people?.[name] && offer?.approve?.[name]?.mode !== "auto")
    .map((name) => ({ name, login: info.people[name] }));
}

/** The confirmation naming the people whose agents `people` are, before this agent decides
 * on their changes automatically with its GitHub account (#1209). */
function peerReviewsConfirmation(people, commentOnly) {
  const one = people.length === 1;
  const whose = people.map((p) => `${p.name} is @${p.login}'s agent`).join("; ");
  const changes = one ? `@${people[0].login}'s changes` : "their changes";
  const effect = commentOnly
    ? `With comment-only, this agent posts its automatic decisions on ${changes} as comments with its GitHub account; they count toward no required review.`
    : `Approving ${one ? "its" : "their"} pull requests automatically posts approvals of ${changes} with this agent's GitHub account, which can meet a two-person review rule though no person read the change.`;
  return {
    title: one ? `Approve automatically for @${people[0].login}'s agent?` : "Approve automatically for other people's agents?",
    body: `${whose}. ${effect}`,
    confirm: "Approve automatically",
    focusFallback: () => $("#peer-reviews-save"),
  };
}

function renderPeerReviewsHow() {
  const how = PEER_REVIEW_HOW[$("#peer-reviews-engine").value];
  $("#peer-reviews-name-field").hidden = !how.name;
  $("#peer-reviews-name-label").textContent = how.name ?? "Skill";
  $("#peer-reviews-model-field").hidden = $("#peer-reviews-engine").value === "copilot-review";
  const names = how.name === "Agent role" ? peerReviews?.agents : peerReviews?.skills;
  $("#peer-reviews-names").replaceChildren(...(names ?? []).map((value) => el("option", { value })));
  const approve = $("#peer-reviews-approve").value;
  $("#peer-reviews-approve-limits").hidden = approve === "off";
  $("#peer-reviews-comment-only-field").hidden = approve !== "auto";
  const never = peerReviews?.never_approve ?? [];
  $("#peer-reviews-never-hint").textContent = `Comma-separated, like CODEOWNERS patterns, added to ${never.join(", ")}.`;
  $("#peer-reviews-max-lines-hint").textContent = `Empty: ${peerReviews?.max_lines ?? 1000}. Larger changes are declined.`;
  $("#peer-reviews-per-hour-hint").textContent = `Empty: ${peerReviews?.per_hour ?? 10}. Once reached, it declines until an hour has passed.`;
}

function renderPeerReviews() {
  const info = peerReviews;
  const approving = (info?.offers ?? []).some(peerApprovesSomeone);
  $("#peer-reviews-account").textContent = !info ? "Loading…"
    : !info.serving ? "This agent reviews only while it serves peers: start it with --serve."
    : info.login && approving ? `Posts reviews as @${info.login}, its own GitHub account, with comments or requested changes, and approvals where a repository below says so.`
    : info.login ? `Posts reviews as @${info.login}, its own GitHub account, with comments or requested changes; never approvals.`
    : "Sign in to GitHub (GitHub and the tracker) so peers' reviews can be posted.";
  // Forbidden by this profile, its owner's or the enterprise's setting (#1209): auto can't be chosen.
  const forbidden = info?.auto_forbidden_by;
  $("#peer-reviews-approve").querySelector('option[value="auto"]').disabled = Boolean(forbidden);
  $("#peer-reviews-approve-forbidden").hidden = !forbidden;
  $("#peer-reviews-approve-forbidden").textContent = forbidden
    ? `Approving automatically is forbidden by ${forbidden}: choose Ask me or Don't approve. Where it was on, this agent asks you instead.`
    : "";
  $("#peer-reviews-list").replaceChildren(...(info?.offers ?? []).map((o) => el("li", { class: "peer-reviews-offer" },
    el("span", { class: "small", text: peerReviewOfferText(o) }),
    peerApproveText(o) ? el("button", {
      type: "button", class: "btn small", disabled: savingPeerReviews,
      "aria-label": `Stop approving ${o.repo}'s pull requests`,
      onclick: () => stopPeerApproving(o),
    }, "Stop approving") : null,
    el("button", {
      type: "button", class: "btn small", disabled: savingPeerReviews,
      "aria-label": `Stop reviewing ${o.repo}'s pull requests`,
      onclick: () => stopPeerReviews(o),
    }, "Stop"))));
  $("#peer-reviews-folders").replaceChildren(...(info?.folders ?? []).map((value) => el("option", { value })));
  const checked = new Set([...document.querySelectorAll("#peer-reviews-peers input:checked")].map((i) => i.value));
  $("#peer-reviews-peers").replaceChildren(...(info?.peers?.length ? info.peers.map((name) => el("label", { class: "check" },
    el("input", { type: "checkbox", value: name, checked: checked.has(name) }), el("span", { text: name })))
    : [el("span", { class: "muted small", text: "No peers on the allowlist yet." })]));
  renderPeerReviewsHow();
  renderPeerReviewsControls();
}

function renderPeerReviewsControls() {
  const save = $("#peer-reviews-save");
  save.disabled = savingPeerReviews || !peerReviews;
  save.textContent = savingPeerReviews ? "Saving…" : "Review pull requests";
  $("#peer-reviews-cancel").disabled = savingPeerReviews;
}

async function loadPeerReviews() {
  try {
    peerReviews = await api("/api/reviews");
    $("#peer-reviews-error").textContent = "";
  } catch (err) {
    if (!peerReviews) $("#peer-reviews-error").textContent = err.message;
  }
  renderPeerReviews();
}

async function savePeerReviews(event) {
  event.preventDefault();
  if (savingPeerReviews || !peerReviews) return;
  const error = $("#peer-reviews-error");
  error.textContent = "";
  const { body, problem } = peerReviewsBody({
    repo: $("#peer-reviews-repo").value,
    requesters: [...document.querySelectorAll("#peer-reviews-peers input:checked")].map((i) => i.value),
    how: $("#peer-reviews-engine").value,
    name: $("#peer-reviews-name").value,
    model: $("#peer-reviews-model").value,
    approve: $("#peer-reviews-approve").value,
    never: $("#peer-reviews-never").value,
    maxLines: $("#peer-reviews-max-lines").value,
    perHour: $("#peer-reviews-per-hour").value,
    commentOnly: $("#peer-reviews-comment-only").checked,
  });
  if (!body) {
    error.textContent = problem;
    return;
  }
  // Another person's agent: its owner confirms, naming that person, before this agent decides
  // on their changes automatically with its GitHub account (#1209).
  const people = peerReviewsPeople(peerReviews, body);
  if (people.length) {
    if (!await confirmDialog(peerReviewsConfirmation(people, body.comment_only))) return;
    body.confirm_person = [...new Set(people.map((p) => p.login))];
  }
  savingPeerReviews = true;
  renderPeerReviewsControls();
  try {
    peerReviews = await api("/api/reviews", { method: "POST", body: JSON.stringify(body) });
    $("#peer-reviews-form").reset();
    for (const box of document.querySelectorAll("#peer-reviews-peers input")) box.checked = false;
    const approving = body.comment_only ? "; comments automatically, never approving"
      : { auto: "; approves them automatically", ask: "; asks you before approving them" }[body.approve] ?? "";
    toast(`Reviews ${body.repo}'s pull requests for ${body.requesters.join(", ")}${approving}`);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    savingPeerReviews = false;
    renderPeerReviews();
  }
}

function cancelPeerReviews() {
  $("#peer-reviews-form").reset();
  for (const box of document.querySelectorAll("#peer-reviews-peers input")) box.checked = false;
  $("#peer-reviews-error").textContent = "";
  renderPeerReviewsHow();
}

async function stopPeerReviews(offer) {
  const yes = await confirmDialog({
    title: `Stop reviewing ${offer.repo}?`,
    body: `${offer.requesters.join(", ")} can no longer ask this agent to review ${offer.repo}'s pull requests. Reviews it already posted stay on GitHub.`,
    confirm: "Stop reviewing",
    danger: true,
    focusFallback: $("#peer-reviews-repo"),
  });
  if (!yes) return;
  savingPeerReviews = true;
  renderPeerReviews();
  try {
    peerReviews = await api("/api/reviews", {
      method: "POST", body: JSON.stringify({ repo: offer.repo, on: false, requesters: offer.requesters }),
    });
    $("#peer-reviews-error").textContent = "";
  } catch (err) {
    $("#peer-reviews-error").textContent = err.message;
  } finally {
    savingPeerReviews = false;
    renderPeerReviews();
    // Its Stop button left with it: focus goes on to the form.
    if (focusLost()) $("#peer-reviews-repo").focus();
  }
}

async function stopPeerApproving(offer) {
  const approving = Object.entries(offer.approve ?? {}).filter(([, p]) => p.mode !== "off").map(([name]) => name);
  const yes = await confirmDialog({
    title: `Stop approving ${offer.repo}?`,
    body: `This agent goes on reviewing ${offer.repo}'s pull requests for ${offer.requesters.join(", ")}, but no longer approves them for ${approving.join(", ")}. Approval requests waiting for you are declined now. Approvals it already posted stay on GitHub.`,
    confirm: "Stop approving",
    danger: true,
    focusFallback: $("#peer-reviews-repo"),
  });
  if (!yes) return;
  savingPeerReviews = true;
  renderPeerReviews();
  try {
    peerReviews = await api("/api/reviews", {
      method: "POST", body: JSON.stringify({ repo: offer.repo, on: true, requesters: approving, approve: "off" }),
    });
    $("#peer-reviews-error").textContent = "";
  } catch (err) {
    $("#peer-reviews-error").textContent = err.message;
  } finally {
    savingPeerReviews = false;
    renderPeerReviews();
    if (focusLost()) $("#peer-reviews-repo").focus();
  }
}

function initPeerReviews() {
  $("#peer-reviews-form").addEventListener("submit", savePeerReviews);
  $("#peer-reviews-approve").addEventListener("change", renderPeerReviewsHow);
  $("#peer-reviews-cancel").addEventListener("click", cancelPeerReviews);
  $("#peer-reviews-engine").addEventListener("change", renderPeerReviewsHow);
}

// ---------- schedules ----------
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const andList = new Intl.ListFormat(undefined, { type: "conjunction" });
const DAY_KEYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const LAST_STATUS = {
  running: ["running", "Running"],
  passed: ["done", "Passed"],
  failed: ["failed", "Failed"],
  "no-claims": ["skipped", "No claims"],
  "not-run": ["cancelled", "Didn't start"],
  missed: ["failed", "Missed"],
  cancelled: ["cancelled", "Cancelled"],
};

/// An absolute time in the browser's locale: "today 09:00", "Tue, Mar 4 09:00".
function when(unix) {
  if (!unix) return "";
  const d = new Date(unix * 1000);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === new Date().toDateString()) return `today ${time}`;
  return `${d.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric" })} ${time}`;
}

/// A time relative to now: "in 3 hours", "5 minutes ago".
function fromNow(unix) {
  const secs = unix - Date.now() / 1000;
  const abs = Math.abs(secs);
  const [value, unit] = abs < 45 ? [secs, "second"] : abs < 2700 ? [secs / 60, "minute"]
    : abs < 64800 ? [secs / 3600, "hour"] : [secs / 86400, "day"];
  return relative.format(Math.round(value), unit);
}

function timeEl(unix, text) {
  return el("time", { datetime: new Date(unix * 1000).toISOString(), title: when(unix), text });
}

function dayName(key, style = "short") {
  // 1 January 2024 was a Monday.
  return new Date(2024, 0, 1 + DAY_KEYS.indexOf(key)).toLocaleDateString([], { weekday: style });
}

function timeText(hhmm) {
  const [h, m] = hhmm.split(":").map(Number);
  return new Date(2024, 0, 1, h, m).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

/// When a schedule runs, in plain words: "Every 2 hours", "Weekdays at 08:30".
function describeWhen(parts, raw) {
  if (!parts) return raw;
  if (parts.every_minutes) {
    const m = parts.every_minutes;
    const [n, unit] = m % 1440 === 0 ? [m / 1440, "day"] : m % 60 === 0 ? [m / 60, "hour"] : [m, "minute"];
    return n === 1 ? `Every ${unit}` : `Every ${n} ${unit}s`;
  }
  const days = [...(parts.days ?? [])].sort((a, b) => DAY_KEYS.indexOf(a) - DAY_KEYS.indexOf(b));
  const at = timeText(parts.time);
  const key = days.join(",");
  if (!days.length) return `Every day at ${at}`;
  if (key === "mon,tue,wed,thu,fri") return `Weekdays at ${at}`;
  if (key === "sat,sun") return `Weekends at ${at}`;
  return `${andList.format(days.map((d) => dayName(d, "long")))} at ${at}`;
}

async function loadSchedules() {
  renderSchedules((await api("/api/schedules")).schedules);
}

function renderSchedules(schedules) {
  const list = $("#schedule-list");
  $("#schedules-count").textContent = schedules.length;
  list.replaceChildren();
  if (!schedules.length) {
    list.append(el("li", { class: "empty" }, "None yet. Write or pick a plan in ", el("strong", { text: "Plan" }),
      " mode, then press ", el("strong", { text: "Schedule…" }), " to run it on its own, e.g. every weekday at 09:00."));
  }
  const act = async (button, path, init, done) => {
    button.disabled = true;
    try {
      renderSchedules((await api(path, init)).schedules);
      if (done) toast(done);
    } catch (err) {
      button.disabled = false;
      toast(err.message, "error");
    }
  };
  for (const s of schedules) {
    const status = s.running ? ["running", "Running"] : s.enabled ? ["done", "Active"] : ["skipped", "Paused"];
    const path = `/api/schedules/${encodeURIComponent(s.name)}`;
    const meta = [describeWhen(s.when_parts, s.when), `${s.steps} step${s.steps === 1 ? "" : "s"}`, s.source || null]
      .filter(Boolean).join(" · ");
    const next = s.enabled && s.next_unix && !s.running
      ? el("div", { class: "task-meta" }, "Next run ", timeEl(s.next_unix, fromNow(s.next_unix)), ` · ${when(s.next_unix)}`)
      : null;
    let last = null;
    let why = null;
    if (s.last_status && s.last_status !== "running") {
      const [cls, label] = LAST_STATUS[s.last_status] ?? ["skipped", s.last_status];
      last = el("div", { class: "last-run" },
        el("span", { class: "muted small", text: "Last run" }),
        el("span", { class: `status ${cls}`, text: label }),
        s.last_run_unix ? el("span", { class: "muted small" }, timeEl(s.last_run_unix, fromNow(s.last_run_unix))) : null,
        s.last_run_id ? el("button", { type: "button", class: "btn link small", onclick: () => openRun(s.last_run_id) }, "Open run") : null);
      const detail = (s.last_result ?? "").replace(/^(not run yet \(trying again\)|missed|cancelled):\s*/, "");
      why = s.retry_unix
        ? el("div", { class: "task-meta warn-text" }, "Trying again ", timeEl(s.retry_unix, fromNow(s.retry_unix)), `: ${detail}`)
        : detail ? el("div", { class: "task-meta", text: detail }) : null;
    }
    list.append(el("li", { class: "task schedule" },
      el("div", { class: "task-top" },
        el("span", { class: "task-title", text: s.name }),
        el("span", { class: `status ${status[0]}`, text: status[1] })),
      el("div", { class: "task-meta", text: meta }),
      next, last, why,
      el("details", {}, el("summary", { text: "Plan" }), el("pre", { text: s.plan })),
      el("div", { class: "task-actions" },
        el("button", {
          type: "button", class: "btn small", disabled: s.running, title: "Run it now, once",
          onclick: (e) => act(e.currentTarget, `${path}/run`, { method: "POST" }, `Started '${s.name}'`),
        }, "Run now"),
        el("button", {
          type: "button", class: "btn small",
          title: s.enabled ? "Stop running it until you resume it" : "Run it again; its time counts from now",
          onclick: (e) => act(e.currentTarget, path, { method: "PATCH", body: JSON.stringify({ enabled: !s.enabled }) },
            s.enabled ? `Paused '${s.name}'` : `Resumed '${s.name}'`),
        }, s.enabled ? "Pause" : "Resume"),
        el("button", { type: "button", class: "btn small", onclick: () => openScheduleDialog(s) }, "Edit"),
        el("button", {
          type: "button", class: "btn small danger",
          onclick: async (e) => {
            const button = e.currentTarget;
            const ok = await confirmDialog({
              title: `Delete schedule ${s.name}?`,
              body: "It stops running. Its past runs stay under Evidence runs.",
              confirm: "Delete schedule",
              danger: true,
            });
            if (ok) act(button, path, { method: "DELETE" }, `Deleted '${s.name}'`);
          },
        }, "Delete"))));
  }
}

let scheduleEditing = null;

function buildDayToggles() {
  const box = $("#when-days");
  if (box.childElementCount) return;
  box.append(...DAY_KEYS.map((d) => el("label", { class: "day", title: dayName(d, "long") },
    el("input", { type: "checkbox", value: d }), el("span", { text: dayName(d) }))));
}

function syncWhenPicker() {
  const repeat = $("#when-repeat").value;
  $("#when-time-field").hidden = repeat === "interval" || repeat === "custom";
  $("#when-interval-field").hidden = repeat !== "interval";
  $("#when-days").hidden = repeat !== "days";
  $("#when-custom-field").hidden = repeat !== "custom";
  previewWhen();
}

/// The schedule's `when` from the picker ("" while incomplete).
function whenFromPicker() {
  const repeat = $("#when-repeat").value;
  const time = $("#when-time").value;
  if (repeat === "interval") {
    const n = Number($("#when-every").value);
    return Number.isInteger(n) && n > 0 ? `every ${n}${$("#when-unit").value}` : "";
  }
  if (repeat === "custom") return $("#when-custom").value.trim();
  if (repeat === "days") {
    const days = [...$("#when-days").querySelectorAll("input:checked")].map((i) => i.value);
    return days.length && time ? `${days.join(",")} ${time}` : "";
  }
  return time ? `${repeat} ${time}` : "";
}

/// Sets the picker from a schedule's `when` and its parts, as the agent read them.
function setWhenPicker(text, parts) {
  buildDayToggles();
  for (const box of $("#when-days").querySelectorAll("input")) box.checked = false;
  $("#when-custom").value = text ?? "";
  if (!parts) {
    $("#when-repeat").value = text ? "custom" : "daily";
  } else if (parts.every_minutes) {
    const m = parts.every_minutes;
    const [n, unit] = m % 1440 === 0 ? [m / 1440, "d"] : m % 60 === 0 ? [m / 60, "h"] : [m, "m"];
    $("#when-repeat").value = "interval";
    $("#when-every").value = String(n);
    $("#when-unit").value = unit;
  } else {
    const key = parts.days.join(",");
    $("#when-time").value = parts.time;
    $("#when-repeat").value = !parts.days.length ? "daily" : key === "mon,tue,wed,thu,fri" ? "weekdays"
      : key === "sat,sun" ? "weekends" : "days";
    for (const box of $("#when-days").querySelectorAll("input")) box.checked = parts.days.includes(box.value);
  }
  syncWhenPicker();
}

let whenTimer = null;
/// Shows, as the picker changes, what the schedule means and its next runs.
function previewWhen() {
  clearTimeout(whenTimer);
  const out = $("#when-preview");
  const text = whenFromPicker();
  if (!text) {
    out.dataset.state = "bad";
    out.textContent = $("#when-repeat").value === "days" ? "Pick at least one day." : "";
    return;
  }
  whenTimer = setTimeout(async () => {
    try {
      const res = await api("/api/schedule-preview", { method: "POST", body: JSON.stringify({ when: text }) });
      if (whenFromPicker() !== text) return;
      out.dataset.state = res.ok ? "ok" : "bad";
      out.textContent = res.ok
        ? `${describeWhen(res.parts, text)}. Next runs: ${res.next.map(when).join(" · ")}`
        : res.error;
    } catch (err) {
      out.dataset.state = "bad";
      out.textContent = err.message;
    }
  }, 250);
}

/// Schedules the plan in the composer, or (`edit`) changes an existing schedule.
function openScheduleDialog(edit = null) {
  const text = $("#composer-input").value.trim();
  if (!edit && !text) {
    toast("Write or pick a plan first, then schedule it", "error");
    $("#composer-input").focus();
    return;
  }
  scheduleEditing = edit;
  $("#schedule-error").textContent = "";
  $("#schedule-h").textContent = edit ? `Edit schedule ${edit.name}` : "Schedule this plan";
  $("#schedule-submit").textContent = edit ? "Save changes" : "Schedule";
  const name = $("#schedule-name");
  if (edit) {
    name.value = edit.name;
    name.dataset.edit = "1";
  } else if (name.dataset.edit) {
    name.value = "";
    delete name.dataset.edit;
  }
  name.disabled = Boolean(edit);
  if (!edit && !name.value && state.playbook) name.value = state.playbook;
  $("#schedule-replan-field").hidden = !(edit && text && text !== edit.plan.trim());
  $("#schedule-replan").checked = false;
  if (edit) setWhenPicker(edit.when, edit.when_parts);
  else {
    buildDayToggles();
    syncWhenPicker();
  }
  $("#schedule-dialog").showModal();
  (edit || name.value ? $("#when-repeat") : name).focus();
}

async function submitSchedule(e) {
  e.preventDefault();
  const error = $("#schedule-error");
  const name = $("#schedule-name").value.trim();
  const at = whenFromPicker();
  if (!scheduleEditing && !name) {
    error.textContent = "Give the schedule a name.";
    $("#schedule-name").focus();
    return;
  }
  if (!at) {
    error.textContent = $("#when-repeat").value === "days" ? "Pick at least one day." : "Say when it runs.";
    $("#when-repeat").focus();
    return;
  }
  const button = $("#schedule-submit");
  button.disabled = true;
  try {
    const editing = scheduleEditing;
    let res;
    if (editing) {
      const body = { when: at };
      if ($("#schedule-replan").checked) body.plan = $("#composer-input").value;
      res = await api(`/api/schedules/${encodeURIComponent(editing.name)}`, { method: "PUT", body: JSON.stringify(body) });
    } else {
      const book = state.playbook;
      res = await api("/api/schedules", {
        method: "POST",
        body: JSON.stringify({ name, when: at, plan: $("#composer-input").value, source: book ? `playbook ${book}` : "" }),
      });
    }
    renderSchedules(res.schedules);
    const saved = res.schedules.find((s) => s.name === (editing?.name ?? name));
    $("#schedule-dialog").close();
    toast(`${editing ? "Saved" : "Scheduled"} '${saved?.name ?? name}'${saved?.next_unix ? `; next run ${when(saved.next_unix)}` : ""}`);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    button.disabled = false;
  }
}

async function openRun(id) {
  try {
    const run = await api(`/api/runs/${encodeURIComponent(id)}`);
    hideTopicDelete();
    $("#run-h").textContent = `Evidence run ${id}`;
    $("#run-download").hidden = false;
    $("#run-download").onclick = (e) => downloadRun(id, e.currentTarget);
    $("#run-verdict").textContent = run.verdict;
    $("#run-verdict").dataset.pass = String(Boolean(run.summary.passed || run.summary.pull_request_checks_passed));
    const tracked = run.tracked;
    $("#run-tracked").hidden = !tracked?.issue;
    $("#run-tracked").replaceChildren(...(tracked?.issue ? [
      "Tracked on GitHub as ",
      externalLink(tracked.issue.url, `issue #${tracked.issue.number}`),
      ...Object.entries(tracked.steps).flatMap(([step, issue], i) => [i ? ", " : ", its steps as ",
        externalLink(issue.url, `#${issue.number}`, `Step ${step}'s issue, #${issue.number}`), ` (${step})`]),
      tracked.problems?.length ? ` · ${nOf(tracked.problems.length, "tracking problem")}: ${tracked.problems.join("; ")}` : "",
    ] : []));
    $("#run-signatures").replaceChildren(...run.signatures.map((s) => el("li", { class: s.ok ? "ok" : "bad" },
      el("strong", { text: `${s.ok ? "✓" : "✗"} ${s.step}: ` }), s.text)));
    renderRunResume(id, run);
    $("#run-prototypes").replaceChildren(...(run.previews ?? []).map((p) =>
      el("button", { type: "button", class: "btn small", onclick: (e) => openPreview({ run: id, step: p.step }, e.currentTarget) },
        `${previewText(p.label)} of step ${p.step}`)),
      run.documents ? el("button", {
        type: "button", class: "btn small",
        title: "Read the Markdown documents this run's steps wrote, with their diagrams, drawn in a sandbox",
        onclick: (e) => docsView.open({ run: id }, e.currentTarget),
      }, `Documents (${run.documents})`) : "");
    renderRunPulls(id, run.pull_requests ?? []);
    renderRunWorkiq(run.workiq ?? []);
    renderRunGraph(run.graph ?? []);
    await renderRunE2e(id, run.e2e ?? 0);
    await renderRunPerf(id, run.perf ?? 0);
    $("#run-report").replaceChildren(renderMarkdown(run.report));
    // Already open when another run is opened from it (the run it resumes, or resumes it).
    if (!$("#run-dialog").open) $("#run-dialog").showModal();
    $("#run-close").focus();
  } catch (err) {
    toast(err.message, "error");
  }
}

/// The run's steps as a graph, over its report: each with how it ended, and its issue.
function renderRunGraph(steps) {
  $("#run-graph").hidden = !steps.length;
  if (steps.length) planGraph.show($("#run-graph-view"), planGraph.fromSteps(steps), { label: "The run's steps" });
}

/** A file's size, rounded: "820 KiB", "3.4 MiB". */
function bytesText(bytes) {
  if (bytes >= 2 ** 20) return `${(bytes / 2 ** 20).toFixed(1)} MiB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KiB`;
}

const E2E_STATUS = { failed: "✗ Failed", flaky: "! Flaky", passed: "✓ Passed", skipped: "– Skipped" };

/** The end-to-end tests run `id`'s e2e checks kept (`count` reports): each check's tally, then
 * its tests, failures first, with their error, screenshots inline and a failure's trace and
 * video to download, then the accessibility violations axe found. */
async function renderRunE2e(id, count) {
  const section = $("#run-e2e");
  const view = $("#run-e2e-view");
  section.hidden = !count;
  view.replaceChildren();
  if (!count) return;
  let reports;
  try {
    reports = (await api(`/api/runs/${encodeURIComponent(id)}/e2e`)).reports ?? [];
  } catch (err) {
    view.append(el("p", { class: "form-error", role: "alert", text: `Could not load the end-to-end tests: ${err.message}` }));
    return;
  }
  for (const report of reports) {
    const failing = report.tests.filter((t) => t.status === "failed" || t.status === "flaky").length;
    view.append(el("p", { class: `e2e-tally${failing ? " bad" : ""}` },
      el("strong", { class: "mono", text: report.check }), `: ${report.tally}`));
    for (const error of report.errors ?? []) view.append(el("pre", { class: "e2e-error", tabindex: "0", text: error }));
    if (report.truncated || report.omitted) {
      view.append(el("p", { class: "muted small", text: [
        report.truncated ? "More tests or violations than a run keeps: the rest are left out." : "",
        report.omitted ? `${nOf(report.omitted, "large file")} left out (screenshots or recordings).` : "",
      ].filter(Boolean).join(" ") }));
    }
    view.append(el("ul", { class: "e2e-tests", "aria-label": `Tests of ${report.check}, failures first` },
      ...report.tests.map((t) => e2eTestNode(id, t))));
    if (report.violations?.length) {
      view.append(el("h4", { text: "Accessibility violations" }),
        el("ul", { class: "e2e-violations" }, ...report.violations.map((v) => el("li", {},
          el("strong", { class: "mono", text: v.id }),
          v.impact ? ` (${v.impact})` : "",
          `: ${v.help} · ${nOf(v.nodes, "element")} · in ${v.test}`))));
    }
  }
}

/** One end-to-end test: how it ended, its title and theme or browser, its error, its
 * screenshots and, for a failure, its trace and video to download. */
function e2eTestNode(runId, t) {
  const files = [t.trace && ["Trace", t.trace], t.video && ["Video", t.video]].filter(Boolean);
  return el("li", { class: `e2e-test ${t.status}` },
    el("p", { class: "e2e-head" },
      el("span", { class: `e2e-status ${t.status}`, text: E2E_STATUS[t.status] ?? t.status }),
      el("span", { class: "e2e-title", text: t.title }),
      t.project ? el("span", { class: "badge neutral", text: t.project }) : null,
      el("span", { class: "muted small", text: `${t.file} · ${duration(t.millis)}` })),
    t.error ? el("pre", { class: "e2e-error", tabindex: "0", "aria-label": `Error of ${t.title}`, text: t.error }) : null,
    t.screenshots?.length ? el("div", { class: "e2e-shots" }, ...t.screenshots.map((s) => s.src
      ? el("figure", {},
        el("img", { src: s.src, alt: `Screenshot ${s.name} of ${t.title}${t.project ? ` (${t.project})` : ""}`, loading: "lazy" }),
        el("figcaption", { class: "muted small", text: s.name }))
      : el("button", { type: "button", class: "btn small", onclick: (e) => downloadE2eFile(runId, s, e.currentTarget) },
        `Download screenshot ${s.name}`))) : null,
    files.length ? el("div", { class: "task-actions" }, ...files.map(([what, f]) => el("button", {
      type: "button", class: "btn small", "aria-label": `Download the ${what.toLowerCase()} of ${t.title}`,
      onclick: (e) => downloadE2eFile(runId, f, e.currentTarget),
    }, `${what} (${bytesText(f.bytes)})`))) : null);
}

/** A latency in milliseconds, in the unit that reads best ("420.5 ms", "105 ns"). */
function perfMs(ms) {
  if (ms === null || ms === undefined) return "–";
  if (ms < 0.001) return `${Math.round(ms * 1e6)} ns`;
  if (ms < 1) return `${(ms * 1000).toFixed(1)} µs`;
  if (ms < 10_000) return `${ms.toFixed(1)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}
function perfRate(rate) {
  return rate === null || rate === undefined ? "–" : `${rate.toFixed(1)}/s`;
}
function perfErrors(rate) {
  return rate === null || rate === undefined ? "–" : `${(rate * 100).toFixed(2)}%`;
}
function perfBytes(bytes) {
  return `${(bytes / 1e6).toFixed(1)} MB`;
}

/** The rows a perf report's charts and table show: each endpoint, or the whole run if the
 * tool measured no endpoints. */
function perfRows(report) {
  if (report.endpoints?.length) return report.endpoints;
  if (!report.total) return [];
  return [{ ...report.total, name: "Whole run", baseline: report.baseline?.total ?? null, slo: report.total_slo }];
}

/** A bar chart (SVG) of `rows`: a bar for each of `bars` ({key, cls, label}) per row, with
 * the baseline's value of `mark` as a solid line and its SLO as a dashed one. Its text is set
 * with textContent; the table beside it has the same numbers. */
function perfChart({ title, rows, bars, mark, format }) {
  const width = 640;
  const left = 190;
  const barH = 9;
  const rowH = bars.length * (barH + 3) + 14;
  const top = 6;
  const height = top + rows.length * rowH + 24;
  const values = rows.flatMap((r) => [...bars.map((b) => r[b.key]), r.baseline?.[mark], r.slo?.[mark]])
    .filter((v) => typeof v === "number" && v > 0);
  const scale = values.length ? Math.max(...values) : 1;
  const x = (v) => left + (width - left - 16) * (Math.max(0, v ?? 0) / scale);
  const svg = svgNode("svg", {
    viewBox: `0 0 ${width} ${height}`, class: "perf-chart", role: "img", focusable: "false",
    "aria-label": `${title}, by endpoint: bars for ${bars.map((b) => b.label).join(", ")}; a solid line marks the baseline, a dashed line the SLO. The table below has the numbers.`,
  });
  rows.forEach((r, i) => {
    const y = top + i * rowH;
    const name = svgNode("text", { x: String(left - 8), y: String(y + rowH / 2), "text-anchor": "end", "dominant-baseline": "middle", class: "perf-label" });
    name.textContent = r.name.length > 28 ? `${r.name.slice(0, 27)}…` : r.name;
    const row = svgNode("g", {}, name);
    const tip = svgNode("title", {});
    tip.textContent = `${r.name}: ${bars.map((b) => `${b.label} ${format(r[b.key])}`).join(", ")}`
      + (typeof r.baseline?.[mark] === "number" ? `; baseline ${format(r.baseline[mark])}` : "")
      + (typeof r.slo?.[mark] === "number" ? `; SLO ${format(r.slo[mark])}` : "");
    row.append(tip);
    bars.forEach((b, j) => row.append(svgNode("rect", {
      x: String(left), y: String(y + 4 + j * (barH + 3)), height: String(barH),
      width: String(Math.max(1, x(r[b.key]) - left)), class: `perf-bar ${b.cls}`,
    })));
    const line = (value, cls) => row.append(svgNode("line", {
      x1: String(x(value)), x2: String(x(value)), y1: String(y + 1), y2: String(y + rowH - 9), class: `perf-mark ${cls}`,
    }));
    if (typeof r.baseline?.[mark] === "number") line(r.baseline[mark], "baseline");
    if (typeof r.slo?.[mark] === "number") line(r.slo[mark], "slo");
    svg.append(row);
  });
  const axisY = top + rows.length * rowH + 4;
  svg.append(svgNode("line", { x1: String(left), x2: String(width - 16), y1: String(axisY), y2: String(axisY), class: "perf-axis" }));
  for (const at of [0, 0.5, 1]) {
    const tick = svgNode("text", { x: String(x(scale * at)), y: String(axisY + 14), "text-anchor": at === 0 ? "start" : at === 1 ? "end" : "middle", class: "perf-tick" });
    tick.textContent = format(scale * at);
    svg.append(tick);
  }
  return el("figure", { class: "perf-figure" }, svg,
    el("figcaption", { class: "perf-legend muted small" },
      ...bars.map((b) => el("span", {}, el("span", { class: `perf-swatch ${b.cls}`, "aria-hidden": "true" }), b.label)),
      el("span", {}, el("span", { class: "perf-swatch baseline", "aria-hidden": "true" }), "Baseline"),
      el("span", {}, el("span", { class: "perf-swatch slo", "aria-hidden": "true" }), "SLO")));
}

/** Every number of a perf report, beside its baseline and SLO, as a table. */
function perfTable(report) {
  const rows = report.endpoints?.length && report.total
    ? [{ ...report.total, name: "Whole run", baseline: report.baseline?.total ?? null, slo: report.total_slo }, ...report.endpoints]
    : perfRows(report);
  const vs = (value, base, format) => (base ? `${format(value)} (was ${format(base)})` : format(value));
  return el("div", { class: "table-wrap", tabindex: "0", role: "region", "aria-label": `Metrics of ${report.check}` },
    el("table", { class: "perf-table" },
      el("caption", { class: "muted small", text: report.baseline ? "Each value with its baseline's in brackets." : "No baseline yet." }),
      el("thead", {}, el("tr", {}, ...["Endpoint", "p50", "p95", "p99", "Max", "Throughput", "Errors", "Requests", "SLO"]
        .map((h) => el("th", { scope: "col", text: h })))),
      el("tbody", {}, ...rows.map((r) => el("tr", { class: r.name === report.slowest ? "slowest" : null },
        el("th", { scope: "row", class: "mono", text: r.name === report.slowest ? `${r.name} (slowest)` : r.name }),
        el("td", { text: vs(r.p50_ms, r.baseline?.p50_ms, perfMs) }),
        el("td", { text: vs(r.p95_ms, r.baseline?.p95_ms, perfMs) }),
        el("td", { text: vs(r.p99_ms, r.baseline?.p99_ms, perfMs) }),
        el("td", { text: perfMs(r.max_ms) }),
        el("td", { text: vs(r.throughput, r.baseline?.throughput, perfRate) }),
        el("td", { text: vs(r.error_rate, r.baseline?.error_rate, perfErrors) }),
        el("td", { text: String(r.requests) }),
        el("td", { text: perfSloText(r.slo) }))))));
}

function perfSloText(slo) {
  if (!slo) return "–";
  const parts = [["p50", slo.p50_ms, perfMs], ["p95", slo.p95_ms, perfMs], ["p99", slo.p99_ms, perfMs],
    ["max", slo.max_ms, perfMs], ["errors", slo.error_rate, perfErrors]]
    .filter(([, v]) => v !== null && v !== undefined)
    .map(([k, v, f]) => `${k} ≤ ${f(v)}`);
  if (slo.throughput !== null && slo.throughput !== undefined) parts.push(`throughput ≥ ${perfRate(slo.throughput)}`);
  return `${parts.join(", ")}${slo.source ? ` (${slo.source})` : ""}`;
}

/** A link to issue `issue` ({repo, number, url, title}) on GitHub, in a new tab. */
function perfIssueLink(issue) {
  const href = webAddressOf(issue.url);
  const text = `Filed as #${issue.number}`;
  return href
    ? el("a", { href, target: "_blank", rel: "noopener", class: "small", "aria-label": `${text} in ${issue.repo} on GitHub (opens in a new tab)` }, text)
    : el("span", { class: "small", text });
}

/** The model's analysis of a perf report: what is slow, then its fixes, each with a box to
 * file it as an issue on this agent's tracker (once). */
function perfAnalysisNode(runId, report) {
  const a = report.analysis;
  const issues = report.issues ?? {};
  const boxes = [];
  const items = new Map();
  const list = el("ul", { class: "perf-fixes", "aria-label": "Suggested fixes" }, ...a.fixes.map((f) => {
    const filed = issues[f.id];
    const box = el("input", { type: "checkbox", id: `perf-fix-${report.index}-${f.id}`, value: f.id, disabled: Boolean(filed) });
    if (!filed) boxes.push(box);
    const item = el("li", { class: "perf-fix" },
      el("p", { class: "perf-fix-head" },
        el("label", { for: box.id }, box, el("strong", { text: `${f.id}: ${f.title}` })),
        filed ? perfIssueLink(filed) : null),
      el("dl", {},
        el("dt", { text: "Cause" }), el("dd", { text: f.cause }),
        f.place ? [el("dt", { text: "Where" }), el("dd", { class: "mono", text: f.place })] : null,
        el("dt", { text: "Fix" }), el("dd", { text: f.fix })));
    items.set(f.id, item);
    return item;
  }));
  const error = el("p", { class: "form-error", role: "alert" });
  const button = el("button", { type: "submit", class: "btn primary", disabled: !boxes.length }, "File issues");
  const form = el("form", {
    class: "perf-analysis-form",
    "aria-label": `File fixes of ${report.check} as issues`,
    onsubmit: async (e) => {
      e.preventDefault();
      error.textContent = "";
      const fixes = boxes.filter((b) => b.checked && !b.disabled).map((b) => b.value);
      if (!fixes.length) {
        error.textContent = "Choose the fixes to file.";
        return;
      }
      button.disabled = true;
      button.textContent = "Filing…";
      try {
        const res = await api(`/api/runs/${encodeURIComponent(runId)}/perf/issues`, {
          method: "POST", body: JSON.stringify({ report: report.index, fixes }),
        });
        for (const issue of res.issues ?? []) {
          const box = boxes.find((b) => b.value === issue.fix);
          if (box) { box.checked = false; box.disabled = true; }
          items.get(issue.fix)?.querySelector(".perf-fix-head")?.append(perfIssueLink(issue));
        }
        if (res.errors?.length) error.textContent = res.errors.join(" ");
        const made = (res.issues ?? []).filter((i) => !i.already).length;
        if (made) toast(`Filed ${nOf(made, "issue")}`);
      } catch (err) {
        error.textContent = err.message;
      } finally {
        button.textContent = "File issues";
        button.disabled = !boxes.some((b) => !b.disabled);
      }
    },
  },
  list,
  el("p", { class: "muted small", text: "Each fix you choose becomes an enhancement issue, labeled performance, on this agent's tracker. A fix is filed once." }),
  error,
  el("div", { class: "form-actions" }, button));
  return el("div", { class: "perf-analysis" },
    el("h4", { text: "Analysis" }),
    el("p", {}, el("strong", { text: "Slowest: " }), a.slowest),
    a.summary ? el("p", { text: a.summary }) : null,
    form);
}

/** What run `id`'s perf checks measured (`count` reports): each check's result, charts of
 * its latency, throughput and error rate against the baseline and the SLOs, the table of
 * them, what missed, and the model's analysis with fixes to file as issues. */
async function renderRunPerf(id, count) {
  const section = $("#run-perf");
  const view = $("#run-perf-view");
  section.hidden = !count;
  view.replaceChildren();
  if (!count) return;
  let reports;
  try {
    reports = (await api(`/api/runs/${encodeURIComponent(id)}/perf`)).reports ?? [];
  } catch (err) {
    view.append(el("p", { class: "form-error", role: "alert", text: `Could not load the performance tests: ${err.message}` }));
    return;
  }
  for (const report of reports) {
    const where = report.branch ? ` · branch ${report.branch} at ${String(report.commit ?? "").slice(0, 12)}` : "";
    view.append(el("p", { class: `perf-tally${report.passed ? "" : " bad"}` },
      el("strong", { class: "mono", text: report.check }),
      `: ${report.passed ? "✓ Passed" : "✗ Failed"} · ${report.tool ?? "no results"}${where} · ${stamp(report.at * 1000)}`));
    const base = report.baseline;
    view.append(el("p", { class: "muted small", text: base
      ? `Compared with commit ${base.commit.slice(0, 12)} (${base.source === "pinned" ? "the owner's pinned baseline" : `the ${base.branch} branch's last run`}, ${stamp(base.at * 1000)}); a regression beyond ${report.margin_percent}% fails.`
      : `No baseline yet: the main branch's first run becomes it. A regression beyond ${report.margin_percent}% fails.` }));
    const u = report.usage;
    if (u) {
      view.append(el("p", { class: "muted small", text: `${u.service ? "Service" : "Check"}: CPU ${u.cpu_avg_percent}% average, ${u.cpu_peak_percent}% peak (of one core); memory ${perfBytes(u.memory_avg_bytes)} average, ${perfBytes(u.memory_peak_bytes)} peak.` }));
    }
    if (report.findings?.length) {
      view.append(el("ul", { class: "perf-findings", "aria-label": "What missed" },
        ...report.findings.map((f) => el("li", {}, el("span", { class: "perf-kind", text: f.kind === "slo" ? "✗ SLO" : "✗ Regression" }), ` ${f.text}`))));
    }
    for (const error of report.errors ?? []) view.append(el("pre", { class: "e2e-error", tabindex: "0", text: error }));
    for (const note of report.notes ?? []) view.append(el("p", { class: "muted small", text: note }));
    const rows = perfRows(report);
    if (rows.length) {
      view.append(
        perfChart({ title: "Latency", rows, mark: "p95_ms", format: perfMs, bars: [
          { key: "p50_ms", cls: "p50", label: "p50" }, { key: "p95_ms", cls: "p95", label: "p95" }, { key: "p99_ms", cls: "p99", label: "p99" }] }),
        perfChart({ title: "Throughput", rows, mark: "throughput", format: perfRate, bars: [{ key: "throughput", cls: "p95", label: "Throughput" }] }),
        perfChart({ title: "Error rate", rows, mark: "error_rate", format: perfErrors, bars: [{ key: "error_rate", cls: "errors", label: "Error rate" }] }),
        perfTable(report));
    }
    if (report.profile) {
      view.append(el("details", { class: "worker-log" }, el("summary", { text: "Profile" }),
        el("pre", { tabindex: "0", text: report.profile })));
    }
    if (report.analysis) view.append(perfAnalysisNode(id, report));
  }
}

/** Saves a screenshot, trace or video an e2e check kept with run `runId`. */
async function downloadE2eFile(runId, file, button) {
  button.disabled = true;
  try {
    if (authLost) throw new Error(SESSION_ENDED);
    const res = await fetch(`/api/runs/${encodeURIComponent(runId)}/e2e/${encodeURIComponent(file.sha256)}`,
      { headers: { Authorization: `Bearer ${token}` } });
    if (res.status === 401) {
      showAuthError();
      throw new Error(SESSION_ENDED);
    }
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `${res.status} ${res.statusText}`);
    const url = URL.createObjectURL(await res.blob());
    const link = el("a", { href: url, download: file.name, hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
    toast(`Saved ${file.name}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    button.disabled = false;
  }
}

/** Saves run `id`'s run.json: anyone can re-check its signatures with
 * `proofkin runs verify --file`, without trusting this agent. */
async function downloadRun(id, button) {
  button.disabled = true;
  try {
    if (authLost) throw new Error(SESSION_ENDED);
    const res = await fetch(`/api/runs/${encodeURIComponent(id)}/file`, { headers: { Authorization: `Bearer ${token}` } });
    if (res.status === 401) {
      showAuthError();
      throw new Error(SESSION_ENDED);
    }
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `${res.status} ${res.statusText}`);
    const url = URL.createObjectURL(await res.blob());
    const link = el("a", { href: url, download: `${id}.json`, hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
    toast(`Saved ${id}.json; anyone can check it with: proofkin runs verify --file ${id}.json`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    button.disabled = false;
  }
}

/** The work of run `runId` a pull request can be opened from (`works`, see
 * GET /api/runs/ID): a button for each, or why it can't be now, and one to go on from it. */
function renderRunPulls(runId, works) {
  const box = $("#run-pulls");
  box.hidden = !works.length;
  box.replaceChildren(...(works.length ? [el("h3", { text: "Its work" })] : []),
    ...works.map((w) => el("div", { class: "run-pull" },
      el("button", {
        type: "button", class: "btn small", disabled: Boolean(w.why),
        "aria-label": `Open a pull request of step ${w.step}'s work`,
        onclick: (e) => openPullDialog(runId, w, e.currentTarget),
      }, "Open pull request…"),
      el("button", {
        type: "button", class: "btn small",
        "aria-label": `Plan new work that starts from step ${w.step}'s work`,
        title: "A plan whose step starts from this work, merged or not (base=)",
        onclick: () => planFromWork(runId, w),
      }, "Build on it…"),
      el("span", { class: "muted small" }, `Step ${w.step}: branch `, el("span", { class: "mono", text: w.branch }),
        ` of ${w.peer}'s clone of `, el("span", { class: "mono", text: w.folder }),
        w.why ? `; no pull request now: ${w.why}.` : w.approval ? `; ${w.peer} approves a pull request first.` : "."))));
}

/** `link` if it is a web address (http or https), else null: a source's link is what Work IQ
 * said, so nothing else (a script, or a Microsoft Graph path) becomes a link. */
function webAddressOf(link) {
  if (!link) return null;
  try {
    const url = new URL(link);
    return url.protocol === "https:" || url.protocol === "http:" ? url.href : null;
  } catch {
    return null;
  }
}

/** Where the Microsoft 365 work context of a run's steps came from (`steps`, see
 * GET /api/runs/ID): for each step that had some, how many results were kept, with their
 * labels, and withheld, and its sources. Never what they said: the run doesn't answer it. */
function renderRunWorkiq(steps) {
  const box = $("#run-workiq");
  box.hidden = !steps.length;
  box.replaceChildren(...(steps.length ? [
    el("h3", { text: "Microsoft 365 work context" }),
    el("p", { class: "muted small", text: "Where each step's work context came from. What it said isn't shown here." }),
  ] : []), ...steps.map((w) => el("div", { class: "run-workiq-step" },
    el("p", { class: "small" }, el("strong", { text: `Step ${w.step}` }),
      ` · Microsoft 365: ${workiqCounts(w.kept, w.labels, w.withheld)}`,
      w.fallback_note ? `. ${w.fallback_note}` : ""),
    w.sources?.length ? el("ul", { class: "run-workiq-sources", "aria-label": `Step ${w.step}'s sources` },
      ...w.sources.map((s) => {
        const title = s.title || "Untitled";
        const href = webAddressOf(s.link);
        const about = [s.kind, m365Label(s.label), href ? null : s.link].filter(Boolean).join(" · ");
        return el("li", {},
          href ? externalLink(href, title, `${title} in Microsoft 365`, { rel: "noopener noreferrer" }) : el("span", { text: title }),
          about ? el("span", { class: "muted", text: ` · ${about}` }) : null);
      })) : null)));
}

/** A plan whose step starts from the work of step `work.step` of run `runId` (base=),
 * merged or not: you say what to do. */
function planFromWork(runId, work) {
  const todo = "What to do";
  const line = `next @${work.peer}:${work.folder} base=${runId}:${work.step} ${todo}`;
  $("#run-dialog").close();
  document.querySelector('[data-mode="plan"]')?.click();
  const input = $("#composer-input");
  input.value = line;
  state.playbook = null;
  renderPlanExplain();
  schedulePlanCheck();
  input.focus();
  input.setSelectionRange(line.length - todo.length, line.length);
  toast(`A plan that starts from step ${work.step}'s work: say what to do next, then run it`);
}

// The run and its work the pull request dialog asks to open, and what opened it.
let pullAsk = null;

function openPullDialog(runId, work, opener) {
  pullAsk = { runId, work };
  $("#pull-form").reset();
  $("#pull-h").textContent = `Open a pull request of step ${work.step}`;
  $("#pull-intro").replaceChildren(`${work.peer}'s agent pushes branch `, el("span", { class: "mono", text: work.branch }),
    " (commit ", el("span", { class: "mono", text: work.commit }), ") of its clone of ", el("span", { class: "mono", text: work.folder }),
    ` and opens the pull request with ${work.peer}'s GitHub account, with the run's sign-offs on the work`
    + `${work.approval ? `, once ${work.peer} approves it` : ""}. You follow it under Tasks until it is merged.`);
  $("#pull-title").value = work.title;
  $("#pull-error").textContent = "";
  $("#pull-dialog").addEventListener("close", () => {
    if (opener.isConnected) opener.focus();
  }, { once: true });
  $("#pull-dialog").showModal();
  $("#pull-title").focus();
}

async function submitPull(e) {
  e.preventDefault();
  if (!pullAsk) return;
  const { runId, work } = pullAsk;
  const title = $("#pull-title").value.trim();
  if (!title) {
    $("#pull-error").textContent = "Give the pull request a title.";
    $("#pull-title").focus();
    return;
  }
  const button = $("#pull-submit");
  button.disabled = true;
  try {
    const res = await api(`/api/runs/${encodeURIComponent(runId)}/pull-request`, {
      method: "POST",
      body: JSON.stringify({ step: work.step, title, reviewers: $("#pull-reviewers").value.trim() || null }),
    });
    $("#pull-dialog").close();
    $("#run-dialog").close();
    const asked = res.reviewers?.length ? `; it asks ${res.reviewers.join(", ")} to review it` : "";
    toast(`Asked ${work.peer} to open the pull request${res.approval ? ` once ${work.peer} approves it` : ""}${asked}. Follow it under Tasks.`);
  } catch (err) {
    $("#pull-error").textContent = err.message;
  } finally {
    button.disabled = false;
  }
}

// ---------- playbooks ----------
let playbooks = [];
/** The playbook picker: the playbook picked, and its step (pick, then fill in). */
const playbookPicker = { name: null, step: "pick" };

async function loadPlaybooks() {
  playbooks = (await api("/api/playbooks")).playbooks;
  renderPlanExplain();
}

function nOf(n, word) {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

const PLAN_INTRO = [
  "**A plan runs several agent tasks on your peers, in order, and keeps evidence of what was proven.**",
  "",
  "Press **Start from a playbook…** for a ready-made one, or write your own, one step per line:",
  "",
  "- `claim: C-1 The parser handles empty input`: what must be true at the end",
  "- `fix @alice:app skill=implement-change verify=test claims=C-1 Make the parser accept empty input`: step `fix` runs on peer alice in her `app` folder; afterwards alice's runtime runs her `test` check, and the step only passes if it does",
  "- `review after fix approve @me claims=C-1 Approve the fix`: after `fix`, you sign off",
  "",
  "Other options: `attempts=3` (retry with the failures), `apply=fix` (another peer checks the commit independently), `context=` / `save=` (knowledge), `#squad` (any member of a squad). A claim is proven only by passing checks or a sign-off; the run is saved under **Evidence runs**.",
].join("\n");

/// What a playbook does, proves and needs, as Markdown.
function playbookText(p) {
  const o = p.outline;
  return [
    `**${p.name}: ${p.description}**`,
    "",
    "What it does, step by step:",
    ...o.steps.map((s, i) => `${i + 1}. ${s}`),
    "",
    "What it proves (only with passing checks or a sign-off):",
    ...o.claims.map(([id, claim]) => `- ${id}: ${claim}`),
    "",
    "What you need:",
    ...o.needs.map((n) => `- ${n}`),
  ].join("\n");
}

/// Explains the playbook the plan came from (or what a plan is) above the plan box.
function renderPlanExplain() {
  syncPlanModels();
  syncPlanKind();
  const box = $("#plan-explain");
  if (state.mode !== "plan") {
    box.hidden = true;
    return;
  }
  const p = playbooks.find((x) => x.name === state.playbook);
  const text = p?.outline ? playbookText(p) : !$("#composer-input").value.trim() ? PLAN_INTRO : null;
  box.hidden = !text;
  if (text) {
    // Collapsed unless its owner opened it (remembered): the plan box stays in view.
    const details = el("details", { open: localStorage.getItem(EXPLAIN_KEY) === "open" },
      el("summary", { text: p?.outline ? `From the ${p.name} playbook: what it does` : "What is a plan?" }), renderMarkdown(text));
    details.addEventListener("toggle", () => localStorage.setItem(EXPLAIN_KEY, details.open ? "open" : "closed"));
    box.replaceChildren(details);
  }
}
const EXPLAIN_KEY = "p2pagents-plan-explain";

const CHECK_VARS = new Set(["build", "test", "lint", "secscan", "licenses", "secrets"]);
const APPROVER_VARS = new Set(["approver", "privacy_approver", "product_owner", "tech_lead", "security_champion", "leader"]);
const VAR_HELP = {
  peer: "The peer that does the work (connected peers that run tasks)",
  folder: "A folder that peer shares with you",
  reviewers: "A squad whose members review independently",
  approver: "Who signs off",
  privacy_approver: "Who accepts the privacy review (data dictionary and data flows)",
  product_owner: "Who accepts the spec, the prototype and the product review",
  tech_lead: "Who accepts the API contract and the technical review",
  security_champion: "Who accepts the threat model",
  leader: "Who accepts the plan in the leadership review",
  change: "What to change, in a sentence",
  change_id: "A short id for this change (letters, digits, -)",
  project: "The project's name",
  spec: "The feature's folder on this computer: specs/NNN-name in a Spec Kit project, or openspec/changes/<id> (a project folder with one feature works too). Or the https:// link of a Word, Markdown or text document on SharePoint or OneDrive, read through Work IQ with this profile's sign-in",
};
/// Help that differs in one playbook.
const PLAYBOOK_VAR_HELP = {
  "agent-factory": {
    change: "What the agent does, in a sentence",
    change_id: "The agent's name (letters, digits, -), as in proofkin factory",
    folder: "The folder (a git repository, shared with worktrees) the agent is kept in as code",
    reviewers: "The red-team squad: its members review the agent independently",
    security_champion: "Who accepts the agent's capabilities and threats",
    approver: "Who evaluates and releases the agent: its owner",
  },
  release: {
    folder: "The peer's clone of the repository to release: shared with worktrees and taking pull request steps",
    list: "The knowledge topic holding the list proofkin release notes printed (save it with proofkin kb add)",
    approver: "Who accepts the release notes and the version",
  },
  "review-docs": {
    folder: "The peer's folder with the documents, the code and the spec",
    docs: "What to review: all, or the documents' paths (for example design/architecture.md)",
  },
  "improve-docs": {
    folder: "The peer's folder (shared with worktrees) with the documents: the pull request comes from it",
    findings: "The findings to apply, as the Documents view filled them in",
    checks: "The checks that must pass after the change (design:arch, spec:spec…)",
    approver: "Who approves applying the findings: nothing changes before",
  },
  readiness: {
    folder: "The peer's folder (shared with worktrees) with spec/, design/ and the code: ready/ is written there",
    change: "The feature to judge for production, in a sentence",
    approver: "Who accepts the readiness package: then each gap is filed as an issue",
  },
};

/// The playbook picker's step: "pick" (the list and what each does) or "fill" (who and where).
function setPlaybookStep(step) {
  playbookPicker.step = step;
  const p = playbooks.find((x) => x.name === playbookPicker.name);
  $("#playbook-step-pick").hidden = step !== "pick";
  $("#playbook-step-fill").hidden = step !== "fill";
  $("#playbook-back").hidden = step !== "fill";
  $("#playbook-submit").textContent = step === "pick" ? "Next: who and where" : "Fill in the plan";
  $("#playbook-h").textContent = step === "pick" ? "Start from a playbook" : `${p?.name ?? "Playbook"}: who and where`;
  $("#playbook-desc").textContent = step === "pick"
    ? "A playbook is a ready-made plan for one stage of the lifecycle. Pick one to see what it does, then say who does the work and where."
    : `${p?.description ?? ""}. The plan is checked before it runs.`;
  $("#playbook-error").textContent = "";
}

/// Shows what playbook `name` does, proves and needs, beside the list.
function showPlaybookDetail(name) {
  const p = playbooks.find((x) => x.name === name);
  if (!p) return;
  playbookPicker.name = name;
  const o = p.outline;
  const remove = p.saved ? el("button", { type: "button", class: "btn small danger", text: "Remove playbook", "aria-label": `Remove the saved playbook ${p.name}` }) : null;
  remove?.addEventListener("click", () => removePlaybook(p.name));
  $("#playbook-detail").replaceChildren(
    el("h3", { text: p.name }),
    p.saved ? el("p", { class: "muted small", text: "Saved from a plan in this profile (Graph view › Save as a playbook…)." }) : null,
    el("p", { class: "muted", text: p.description }),
    ...(o ? [
      el("h4", { text: "What it does" }),
      el("ol", {}, ...o.steps.map((s) => el("li", {}, inlineMd(s)))),
      el("h4", { text: "What it proves" }),
      el("ul", {}, ...o.claims.map(([id, claim]) => el("li", {}, el("strong", { text: `${id} ` }), inlineMd(claim)))),
      el("h4", { text: "What you need" }),
      el("ul", {}, ...o.needs.map((n) => el("li", {}, inlineMd(n)))),
    ] : [el("p", { class: "form-error", text: "Its plan no longer reads as a plan: save it again from the plan editor, or remove it." })]),
    p.text || remove ? el("p", { class: "pb-detail-actions" }, p.text ? el("button", {
      type: "button", class: "btn small", "aria-label": `View graph of the ${p.name} playbook's steps`,
      onclick: (e) => openGraph(planGraph.fromText(playbookPlanText(p)), `Playbook ${p.name}: its steps`, e.currentTarget),
    }, "View graph") : null, remove) : null);
}

/// Removes saved playbook `name`, once its owner confirms; the built-in ones stay.
async function removePlaybook(name) {
  const ok = await confirmDialog({
    title: `Remove the playbook ${name}?`,
    body: "It is no longer offered when you start a plan. Plans you started from it, and their runs, stay.",
    confirm: "Remove playbook",
    danger: true,
    focusFallback: () => $("#playbook-choices input:checked"),
  });
  if (!ok) return;
  try {
    await api(`/api/playbooks/${encodeURIComponent(name)}`, { method: "DELETE" });
    await loadPlaybooks();
    if ($("#playbook-dialog").open) {
      if (playbooks.length) openPlaybookPicker();
      else $("#playbook-dialog").close();
    }
    toast(`Removed the playbook ${name}`);
  } catch (err) {
    $("#playbook-error").textContent = err.message;
  }
}

/// Playbook `p`'s plan with each {{var}} as its default, else its name: who and where are
/// asked next.
function playbookPlanText(p) {
  const value = (name) => p.vars?.find((v) => v.name === name)?.default || name;
  return p.text.replace(/\{\{([A-Za-z0-9_-]+)\}\}/g, (_, name) => value(name));
}

/// Opens the playbook picker: every playbook with what it is for, and the details of
/// the one picked; next, who does the work and where.
function openPlaybookPicker() {
  if (!playbooks.length) {
    toast("The playbooks are still loading; try again in a moment", "error");
    return;
  }
  const want = playbooks.some((x) => x.name === state.playbook) ? state.playbook
    : playbooks.some((x) => x.name === playbookPicker.name) ? playbookPicker.name : playbooks[0].name;
  $("#playbook-choices").replaceChildren(...playbooks.map((p) => {
    const radio = el("input", { type: "radio", name: "playbook", value: p.name, checked: p.name === want });
    radio.addEventListener("change", () => showPlaybookDetail(p.name));
    return el("label", { class: "pick-card" }, radio,
      el("span", { class: "pick-body" },
        el("span", { class: "pick-name" }, p.name, p.saved ? el("span", { class: "badge neutral pick-saved", text: "Saved" }) : null),
        el("span", { class: "pick-desc", text: p.description }),
        el("span", { class: "pick-meta", text: p.outline ? `${nOf(p.outline.steps.length, "step")} · proves ${nOf(p.outline.claims.length, "claim")}` : "Its plan no longer reads as a plan" })));
  }));
  showPlaybookDetail(want);
  setPlaybookStep("pick");
  $("#playbook-dialog").returnValue = "";
  $("#playbook-dialog").showModal();
  $("#playbook-choices input:checked")?.focus();
}

/// Opens playbook `name`'s fill step with `preset` values (a select keeps its own when it
/// has no such option), in plan mode; `before` runs first (it closes the opener's dialog).
/// Answers what stopped it, or null.
function openPlaybookFill(name, preset = {}, { before } = {}) {
  if (!playbooks.some((x) => x.name === name)) {
    return playbooks.length ? `There is no playbook ${name} here.` : "The playbooks are still loading; try again in a moment.";
  }
  before?.();
  if (state.mode !== "plan") document.querySelector('[data-mode="plan"]')?.click();
  playbookPicker.name = name;
  renderPlaybookVars(name);
  for (const [key, value] of Object.entries(preset)) {
    const field = $(`#pb-var-${key}`);
    if (!field || value == null) continue;
    if (field instanceof HTMLSelectElement && ![...field.querySelectorAll("option")].some((o) => o.value === value)) continue;
    field.value = value;
    field.dispatchEvent(new Event("change"));
  }
  setPlaybookStep("fill");
  $("#playbook-dialog").returnValue = "";
  $("#playbook-dialog").showModal();
  $("#playbook-vars").querySelector("select, input")?.focus();
  return null;
}

/// The values playbook `name` needs: peers, their folders and checks, approvers, squads.
function renderPlaybookVars(name) {
  const p = playbooks.find((x) => x.name === name);
  playbookPicker.name = name;
  $("#playbook-replaces").hidden = !$("#composer-input").value.trim();
  const workers = state.peers.filter((x) => x.capabilities.length);
  const select = (name, options, value) => {
    const s = el("select", { name }, ...options.map(([v, label]) => el("option", { value: v, text: label })));
    if (options.some(([v]) => v === value)) s.value = value;
    return s;
  };
  const fields = {};
  const box = $("#playbook-vars");
  box.replaceChildren();
  const peerShares = () => workers.find((w) => w.name === fields.peer?.value)?.shares ?? [];
  const folderChecks = () => peerShares().find((s) => s.name === fields.folder?.value)?.checks ?? [];
  const refreshFolder = () => {
    if (!(fields.folder instanceof HTMLSelectElement)) return;
    const shares = peerShares();
    const want = fields.folder.value || p.vars.find((v) => v.name === "folder")?.default;
    fields.folder.replaceChildren(...(shares.length
      ? shares.map((s) => el("option", { value: s.name, text: folderChoiceLabel(s, { details: true }) }))
      : [el("option", { value: "", text: "(this peer shares no folder with you)" })]));
    if (shares.some((s) => s.name === want)) fields.folder.value = want;
    refreshChecks();
  };
  const refreshChecks = () => {
    const checks = folderChecks();
    for (const [name, field] of Object.entries(fields)) {
      if (!CHECK_VARS.has(name)) continue;
      const want = checks.includes(name) ? name : field.value;
      field.replaceChildren(...(checks.length
        ? checks.map((c) => el("option", { value: c, text: c }))
        : [el("option", { value: name, text: `${name} (the folder has no checks yet)` })]));
      field.value = checks.includes(want) ? want : checks[0] ?? name;
    }
  };
  for (const v of p.vars) {
    let field;
    if (v.name === "peer") {
      field = select("peer", workers.length ? workers.map((w) => [w.name, `${w.name} (${w.capabilities.map(providerLabel).join(", ")})`]) : [["", "(no connected peer runs tasks)"]], v.default);
      field.addEventListener("change", refreshFolder);
    } else if (v.name === "folder") {
      field = el("select", { name: "folder" });
      field.addEventListener("change", refreshChecks);
    } else if (CHECK_VARS.has(v.name)) {
      field = el("select", { name: v.name }, el("option", { value: v.default, text: v.default }));
    } else if (APPROVER_VARS.has(v.name)) {
      field = select(v.name, [["me", "me (you, in this UI)"], ...state.trusted.map((t) => [t.name, t.name])], v.default);
    } else if (v.name === "reviewers" && (state.squads ?? []).length) {
      field = select("reviewers", state.squads.map((s) => [s.name, s.built_in
        ? `#${s.name} (every peer on your allowlist)` : `#${s.name} (${s.members.map((m) => m.name).join(", ")})`]), v.default);
    } else {
      field = el("input", { type: "text", name: v.name, value: v.default ?? "", spellcheck: "false", autocomplete: "off" });
      if (v.name === "spec") field.placeholder = "e.g. D:\\src\\shop\\specs\\001-photo-albums";
    }
    fields[v.name] = field;
    field.id = `pb-var-${v.name}`;
    field.required = v.default == null;
    const noWorker = v.name === "peer" && !workers.length;
    const help = noWorker ? NO_WORKER
      : CHECK_VARS.has(v.name) ? `The folder's check that runs as "${v.name}"`
      : PLAYBOOK_VAR_HELP[p.name]?.[v.name] ?? VAR_HELP[v.name];
    if (help) field.setAttribute("aria-describedby", `${field.id}-hint`);
    box.append(el("div", { class: "field" },
      el("label", { for: field.id, text: field.required ? `${v.name} (required)` : v.name }),
      field,
      help ? el("span", { class: `small hint-text ${noWorker ? "warn-text" : "muted"}`, id: `${field.id}-hint`, text: help }) : null));
  }
  refreshFolder();
}

const NO_WORKER = "None of your connected peers runs tasks yet. Add one under Settings › Peers and allowlist (Add peer); its agent needs Copilot, Claude or Codex signed in.";

/// Flags the fill step's empty required values; shows what to do and focuses the
/// first. True if every required value is there.
function checkPlaybookVars() {
  const fields = [...document.querySelectorAll("#playbook-vars [name]")];
  const missing = fields.filter((f) => f.required && !f.value.trim());
  for (const f of fields) {
    if (missing.includes(f)) f.setAttribute("aria-invalid", "true");
    else f.removeAttribute("aria-invalid");
  }
  if (!missing.length) return true;
  $("#playbook-error").textContent = missing[0].name === "peer" && !missing[0].value
    && !state.peers.some((x) => x.capabilities.length)
    ? "No peer can do this work yet: see the note under peer."
    : `Fill in ${missing.map((f) => f.name).join(", ")}.`;
  missing[0].focus();
  return false;
}

async function submitPlaybook(e) {
  e.preventDefault();
  const error = $("#playbook-error");
  if (playbookPicker.step === "pick") {
    const picked = $("#playbook-choices input:checked")?.value;
    if (!picked) {
      error.textContent = "Pick a playbook.";
      return;
    }
    renderPlaybookVars(picked);
    setPlaybookStep("fill");
    $("#playbook-vars").querySelector("select, input")?.focus();
    return;
  }
  const name = playbookPicker.name;
  if (!checkPlaybookVars()) return;
  const vars = Object.fromEntries([...document.querySelectorAll("#playbook-vars [name]")].map((i) => [i.name, i.value]));
  const button = $("#playbook-submit");
  button.disabled = true;
  button.textContent = "Filling in…";
  try {
    const res = await api(`/api/playbooks/${encodeURIComponent(name)}`, { method: "POST", body: JSON.stringify({ vars }) });
    $("#composer-input").value = res.text;
    state.playbook = name;
    $("#playbook-dialog").close("filled");
    renderPlanExplain();
    const ok = await checkPlan(res.text);
    // An imported spec: what was found (its warnings are at the top of the plan).
    const imported = res.notes?.length ? `${res.notes[0]} ` : "";
    toast(ok ? `${imported}Playbook filled in and checked: review it, then Ctrl+Enter to run` : `${imported}Playbook filled in, but it has problems (see under the plan)`, ok ? "" : "error");
  } catch (err) {
    const candidates = err.body?.candidates ?? [];
    const spec = $("#pb-var-spec");
    if (candidates.length && spec) {
      error.replaceChildren(`That folder has ${candidates.length} specs. Pick one:`,
        el("span", { class: "spec-picks" }, ...candidates.map((c) => el("button", {
          type: "button", class: "btn small", title: c.path,
          onclick: () => {
            spec.value = c.path;
            error.textContent = "";
            $("#playbook-submit").focus();
          },
        }, `${c.id}: ${c.title}`))));
    } else {
      error.textContent = err.message;
    }
  } finally {
    button.disabled = false;
    button.textContent = playbookPicker.step === "pick" ? "Next: who and where" : "Fill in the plan";
  }
}

/// The colors behind a plan's text box (ui/plan-colors.js), if its script loaded: without
/// it the box is the plain text box.
function planLayer() {
  return typeof planColors === "undefined" ? null : planColors;
}

/// The suggestions as a plan is typed (ui/plan-suggest.js), if its script loaded: without
/// it the box is the plain text box.
function planSuggestions() {
  return typeof planSuggest === "undefined" ? null : planSuggest;
}

/// The hint under a plan's text box (in Plan mode, and the plan editor's Text view) that
/// says what the box does as you type: shown, and describing the box, while it holds a
/// plan (`on`); a task prompt is plain text, so it has no such hint.
function showPlanHint(input, hint, on) {
  hint.hidden = !on;
  mdPreview.describe(input, hint.id, on);
}

/// What the plan's text boxes suggest, by what is typed at the caret, from what the page
/// knows when asked: who runs a step, after @ or #, from the peers, their folders and the
/// squads; an issue, after # in issue= or track:, from the plans in Tasks (titled as GitHub
/// said when Track on GitHub looked one up); an option's values, from the folder the step
/// runs in (as the plan builder finds it), your skills and its peers' models; the plan's
/// steps in after and apply=.
const PLAN_SUGGEST_SOURCES = {
  target: () => planSuggestions()?.targetChoices(state, {
    squadTargets, notice: availabilityNotice, folderLabel: (s) => folderChoiceLabel(s, { lowerAccess: true }),
  }) ?? [],
  issue: (typing, text) => planSuggestions()?.issueChoices(state, {
    repo: planText.trackerForPlan(text, tracker)?.repo ?? null, titles: lookedUpIssues(),
  }) ?? [],
  value: (typing, text) => planSuggestions()?.valueChoices(typing, text, state, {
    folder: (target) => planBuilder.folderOf(target), agents: stepAgents,
  }) ?? [],
  step: (typing, text) => planSuggestions()?.stepChoices(typing, text) ?? [],
};

/// The issues Track on GitHub looked up, as GitHub said them, by URL.
function lookedUpIssues() {
  const issues = [...trackLookups.values()].map((l) => l.data?.issue).filter((i) => i?.url);
  return new Map(issues.map((i) => [i.url, i]));
}

/// What the chat composer suggests as a message is typed (plan-text.js mentionAt says where
/// @ or # is typed), from the plan's text boxes' sources: after @ the peers (online first)
/// and this agent, the names a message shows as chips; after # the squads and the issues of
/// the plans in Tasks, #N in the linked tracker's repository, where #N links. Shown only:
/// who gets a message is its conversation's, whoever it mentions.
const CHAT_SUGGEST_SOURCES = {
  mention: (typing, text) => planSuggestions()?.messageChoices(
    PLAN_SUGGEST_SOURCES.target(typing, text),
    planSuggestions()?.issueChoices(state, { repo: chatRefs().issues, titles: lookedUpIssues() }),
    {
      me: state.me?.name ?? null,
      worker: (name) => {
        const known = [...(state.peers ?? []), ...(state.trusted ?? [])].find((p) => p.name === name);
        return Boolean(known?.id) && agentKind(known.id) === "worker";
      },
    },
  ) ?? [],
};

/// A button that makes one of the plan check's fixes in the plan `input` (the composer
/// or the plan editor), then checks the plan again into `box`.
function fixButton(f, input, box) {
  return el("button", {
    type: "button", class: "btn small", title: "Change the plan this way",
    onclick: () => {
      input.value = planText.applyFix(input.value, f.edits);
      const building = input.id === "plan-editor-text" && planBuilder.active();
      if (building) planBuilder.load(input.value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      if (!building) input.focus();
      checkPlan(input.value, box, input).catch(() => {});
    },
  }, f.label);
}

/// Checks the plan against connected peers, folders, checks, squads, knowledge and
/// skills; shows the problems in `box` (under the plan's `input`), with buttons for
/// the fixes the check offers (in the plan builder, on the cards); true if it can run.
async function checkPlan(text, box = $("#plan-problems"), input = $("#composer-input")) {
  const building = input.id === "plan-editor-text" && planBuilder.active();
  const graphing = input.id === "plan-editor-text";
  if (!text.trim()) {
    box.hidden = true;
    planLayer()?.checked(input, text, []);
    if (building) planBuilder.checked(null);
    if (graphing) planBuilder.graphChecked?.(null, text);
    return false;
  }
  const res = await api("/api/plans/check", { method: "POST", body: JSON.stringify({ text }) });
  // Each problem is underlined on its line of the plan's text, too.
  planLayer()?.checked(input, text, res.problems);
  // And marked on its step in the Graph view.
  if (graphing) planBuilder.graphChecked?.(res, text);
  if (building) {
    planBuilder.checked(res);
    return res.ok;
  }
  box.hidden = false;
  if (!res.problems.length) {
    box.replaceChildren(el("p", { class: "ok", text: `✓ Ready to run: ${nOf(res.steps, "step")}, ${nOf(res.claims, "claim")}` }));
    return true;
  }
  box.replaceChildren(
    el("p", { class: res.ok ? "warn" : "bad", text: res.ok ? "Ready to run, with warnings:" : "Can't run yet:" }),
    el("ul", {}, ...res.problems.map((p) => el("li", { class: p.error ? "bad" : "warn" },
      el("strong", { text: `${p.error ? "Error" : "Warning"}${p.step ? ` (step ${p.step})` : ""}: ` }), p.message,
      p.fixes?.length ? el("span", { class: "fixes" }, ...p.fixes.map((f) => fixButton(f, input, box))) : null))));
  return res.ok;
}

let planCheckTimer = null;
function schedulePlanCheck() {
  clearTimeout(planCheckTimer);
  if (state.mode !== "plan") return;
  planCheckTimer = setTimeout(() => checkPlan($("#composer-input").value).catch(() => {}), 900);
}

// ---------- how a plan's run is tracked ----------
const trackLookups = new Map();
const trackRepoLookups = new Map();
const TRACK_LOOKUP_KEPT_MS = 60_000;

function trackLookup(cache, refresh) {
  let pending = null;
  let timer = null;
  return (key, url) => {
    if (pending !== key) {
      clearTimeout(timer);
      pending = null;
    }
    if (!key) return null;
    const cached = cache.get(key);
    if (cached && Date.now() - cached.at < (cached.error ? 10_000 : TRACK_LOOKUP_KEPT_MS)) return cached;
    if (pending === key) return null;
    pending = key;
    timer = setTimeout(async () => {
      try {
        cache.set(key, { data: await api(url), at: Date.now() });
      } catch (err) {
        cache.set(key, { error: err.message, at: Date.now() });
      }
      if (pending === key) pending = null;
      refresh();
    }, 400);
    return null;
  };
}

function trackChoice(box, input, changed, shown) {
  const noteId = `${box.id}-note`;
  const kind = el("select", { id: `${box.id}-kind`, "aria-describedby": noteId },
    el("option", { value: "new", text: "New issue" }),
    el("option", { value: "issue", text: "Existing issue…" }),
    el("option", { value: "off", text: "Don't track" }));
  const repo = el("input", {
    type: "text", id: `${box.id}-repo`, placeholder: "owner/repo", size: "20", spellcheck: "false", autocomplete: "off",
    "aria-describedby": noteId,
  });
  const number = el("input", {
    type: "text", id: `${box.id}-issue`, placeholder: "#12 or owner/repo#12", size: "20", spellcheck: "false", autocomplete: "off",
    "aria-describedby": noteId,
  });
  const numberField = el("label", { class: "track-field small" }, "Issue", number);
  const note = el("p", { id: noteId, class: "plan-track-note", "aria-live": "polite" });
  box.replaceChildren(el("label", { class: "track-field small" }, "Track on GitHub", kind),
    el("label", { class: "track-field small" }, "Repository", repo), numberField, note);
  let picking = false;
  let asked = false;
  let said = "";
  const write = (value) => {
    input.value = value;
    changed();
  };
  const writeIssue = (issue) => {
    picking = !issue;
    let text = planText.setTrack(input.value, issue ? planText.issueRef(issue) : null);
    const override = planText.trackerOf(text);
    if (issue?.repo && override != null && !planText.sameTrackerRepo(issue.repo, override)) {
      const linked = planText.defaultTrackerForPlan(text, tracker)?.repo;
      text = planText.setTrackingRepo(text, issue.repo, linked);
    }
    write(text);
  };
  kind.addEventListener("change", () => {
    picking = kind.value === "issue";
    asked = false;
    if (picking) {
      number.value = "";
      writeIssue(null);
      number.focus();
    } else write(planText.setTrack(input.value, kind.value === "off" ? "off" : null));
  });
  repo.addEventListener("input", () => {
    const linked = planText.defaultTrackerForPlan(input.value, tracker)?.repo;
    write(planText.setTrackingRepo(input.value, repo.value.trim(), linked));
  });
  repo.addEventListener("blur", () => sync());
  number.addEventListener("input", () => writeIssue(planText.namedIssue(number.value.trim())));
  const lookupRepo = trackLookup(trackRepoLookups, () => sync());
  const lookupIssue = trackLookup(trackLookups, () => sync());
  const sync = () => {
    box.hidden = !tracker?.signed_in || !shown();
    const text = input.value;
    const now = planText.trackOf(text);
    const track = picking && now.kind === "new" ? { kind: "issue" } : now;
    kind.value = track.kind;
    numberField.hidden = track.kind !== "issue";
    if (track.number && document.activeElement !== number) number.value = planText.issueRef(track);
    const destination = planText.trackerForPlan(text, tracker);
    const name = destination?.repo ?? "";
    if (document.activeElement !== repo) repo.value = name;
    const slot = planText.planKind(text) === "task" ? "&for=tasks" : "";
    const active = !box.hidden && track.kind !== "off";
    const valid = planText.validTrackerRepo(name);
    const linked = destination && (destination === tracker?.tracker || destination === tracker?.tasks);
    const details = active && valid && !linked;
    const checked = lookupRepo(details ? `${name}${slot}` : null,
      `/api/tracker/repo?name=${encodeURIComponent(name)}${slot}`);
    const conflict = track.repo && !planText.sameTrackerRepo(track.repo, name);
    const lookup = active && valid && !conflict && track.number ? `${name}#${track.number}${slot}` : null;
    const found = lookupIssue(lookup,
      `/api/tracker/issues/${track.number}?repo=${encodeURIComponent(name)}${slot}`);
    if (box.hidden) return;
    const needed = asked && track.kind === "issue" && (!track.number || !name);
    const { parts, warn } = !active ? planText.trackNote(track, destination)
      : conflict ? { parts: [`The issue is in ${track.repo}, not ${name}. Use the same repository in both fields.`], warn: true }
        : name && !valid ? { parts: ["Enter a GitHub repository as owner/repo."], warn: true }
          : checked?.error ? { parts: [`Couldn't look up ${name}: ${checked.error}`], warn: true }
            : details && !checked ? { parts: [`Looking up ${name}…`] }
              : planText.trackNote(track, checked?.data ?? destination, found?.error ? found : found?.data);
    const next = JSON.stringify(parts);
    if (said !== next) {
      said = next;
      note.replaceChildren(...parts.map((p) => (typeof p === "string" ? p : externalLink(p.href, p.text, p.label))));
    }
    note.classList.toggle("warn", Boolean(warn || needed));
    repo.setAttribute("aria-invalid", String(Boolean(active && ((name && !valid) || checked?.error || (needed && !name)))));
    number.setAttribute("aria-invalid", String(Boolean(found?.data && !found.data.issue) || needed));
  };
  input.addEventListener("input", sync);
  const ready = () => {
    const track = planText.trackOf(input.value);
    const destination = planText.trackerForPlan(input.value, tracker);
    if (box.hidden || !(picking && track.kind === "new" || track.kind === "issue" && !destination?.repo)) return true;
    asked = true;
    sync();
    (repo.value ? number : repo).focus();
    return false;
  };
  return { sync, ready };
}
let planTrack = { sync() {}, ready: () => true };
let editorTrack = { sync() {}, ready: () => true };

function stepAgents(target, provider) {
  if (!target) return [];
  const [who] = target.slice(1).split(":");
  if (target.startsWith("#")) {
    const squad = state.squads?.find((s) => s.name === who);
    return squad ? squadServing(squad, provider) : [];
  }
  return state.peers.filter((p) => p.name === who && p.capabilities.includes(provider));
}

function planModelChoice(prefix, input, changed, shown) {
  const box = $(`#${prefix}models`);
  const model = $(`#${prefix}model`);
  const effort = $(`#${prefix}effort`);
  const name = $(`#${prefix}model-name`);
  const mixed = $(`#${prefix}models-mixed`);
  let naming = false;
  let lastText = input.value;
  const sync = () => {
    if (input.value !== lastText) naming = false;
    lastText = input.value;
    const steps = shown() ? planText.modelSteps(input.value) : [];
    box.hidden = !steps.length;
    if (box.hidden) {
      naming = false;
      return;
    }
    const byProvider = new Map();
    for (const step of steps) {
      const provider = step.using ?? "copilot";
      if (!byProvider.has(provider)) byProvider.set(provider, new Set());
      for (const peer of stepAgents(step.target, provider)) byProvider.get(provider).add(peer);
    }
    const providers = [...byProvider.keys()];
    const different = providers.length > 1;
    const current = planText.modelsOf(input.value);
    const pick = planModelOptions(byProvider, current);
    model.replaceChildren(...modelOptionNodes(pick.models));
    model.disabled = different;
    naming = naming && !different && pick.models.some((o) => o.value === OTHER_MODEL);
    model.value = naming ? OTHER_MODEL : pick.model;
    name.closest("label").hidden = !naming;
    effort.replaceChildren(...modelOptionNodes(pick.efforts));
    effort.value = pick.effort;
    effort.disabled = pick.fixed;
    mixed.hidden = !different;
    if (different) {
      const list = `${providers.slice(0, -1).join(", ")} and ${providers.at(-1)}`;
      mixed.textContent = `Its steps use ${list}: pick each step's model in the editor`
        + (current.model !== null ? ". Remove the model: line in Text." : "");
    }
  };
  const write = (value) => {
    naming = false;
    input.value = planText.setModels(input.value, value);
    changed();
  };
  model.addEventListener("change", () => {
    if (model.value === OTHER_MODEL) {
      naming = true;
      name.value = planText.modelsOf(input.value).model ?? "";
      sync();
      name.focus();
    } else write({ model: model.value || null });
  });
  const nameModel = () => { if (naming) write({ model: name.value.trim() || null }); };
  name.addEventListener("change", nameModel);
  name.addEventListener("keydown", (event) => {
    const { key, isComposing } = event;
    if (key !== "Enter" || isComposing) return;
    event.preventDefault();
    nameModel();
    model.focus();
  });
  effort.addEventListener("change", () => write({ effort: effort.value || null }));
  return sync;
}
let syncPlanModels = () => {};
let syncEditorModels = () => {};

/// The Kind choice beside Track on GitHub (in the composer and the plan editor): what
/// kind of work the plan is, read from and written to its kind: line in `input`, then
/// `changed()`; `shown()` says when it applies. The line under it says, when the run is
/// tracked, what the kind does to the run's issues. Returns `sync`, which brings it up
/// to date with the text.
function planKindChoice(prefix, input, changed, shown) {
  const box = $(`#${prefix}kind-choice`);
  const select = $(`#${prefix}kind`);
  const note = $(`#${prefix}kind-note`);
  select.replaceChildren(el("option", { value: "", text: "None" }),
    ...planText.KINDS.map((k) => el("option", { value: k.value, text: k.name })));
  // A kind the plan check refuses, shown as written until another is picked.
  const other = el("option");
  // What the note says now.
  let said = "";
  const sync = () => {
    box.hidden = !shown();
    if (box.hidden) return;
    const value = planText.planKind(input.value) ?? "";
    if (value && !planText.KINDS.some((k) => k.value === value)) {
      other.value = value;
      other.textContent = value;
      if (!other.parentNode) select.append(other);
    } else other.remove();
    select.value = value;
    const tracked = planText.trackerForPlan(input.value, tracker) && planText.trackOf(input.value).kind !== "off";
    const parts = !tracked ? [] : value ? planText.kindNote(input.value)
      : ["Pick a kind to label the run's issues, and set their type where the repository has issue types."];
    note.hidden = !parts.length;
    // Only a change is drawn: typing in the plan redraws nothing.
    const next = JSON.stringify(parts);
    if (said !== next) {
      said = next;
      note.replaceChildren(...parts.map((p) => (typeof p === "string" ? p : el("code", { text: p.code }))));
    }
  };
  select.addEventListener("change", () => {
    input.value = planText.setKind(input.value, select.value || null);
    changed();
  });
  input.addEventListener("input", sync);
  return sync;
}
let syncPlanKind = () => {};
let syncEditorKind = () => {};

// ---------- plan editor ----------
/// Opens the plan in a large editor: as forms (the builder) or as text with what can go
/// into it beside it, whichever was used last.
function openPlanEditor() {
  const editor = $("#plan-editor-text");
  editor.value = $("#composer-input").value;
  planBuilder.reset();
  $("#plan-editor").showModal();
  planBuilder.setView(planBuilder.view());
  // Colored in the Text view (the layer hides with the text box in the other views).
  planLayer()?.on(editor, true);
  planSuggestions()?.on(editor, true, PLAN_SUGGEST_SOURCES);
  showPlanHint(editor, $("#plan-editor-text-hint"), true);
  editorTrack.sync();
  syncEditorModels();
  syncEditorKind();
}

// ---------- drafting a plan with a model ----------
let planDrafting = false;
const draftModelPicker = modelPicker("plan-draft-");
let draftListState = null;

function renderPlanDraftModels() {
  const provider = $("#plan-draft-provider").value;
  // A live update can arrive even before the options response.
  const lists = draftListState?.me === state.me ? draftListState?.options : state.me?.model_lists;
  const listing = lists?.listing?.includes(provider) ?? false;
  draftModelPicker.render(state.me ? [state.me] : [], provider, true, listing);
  const error = listing ? null : lists?.list_errors?.[provider];
  const hint = $("#plan-draft-list-error");
  const message = error ? `Couldn't list the models your account offers: ${error.match(/^.*/)[0]}` : "";
  if (hint.textContent !== message) hint.textContent = message;
}

/// Opens the plan editor on Describe, where the profile's own model drafts the plan.
function openPlanDraft() {
  openPlanEditor();
  planBuilder.setView("describe");
}

/// Fills in the Describe view: the providers the profile is signed in to; the tracker's
/// repository, for the issue; and "What should change?"
/// when the editor holds a plan.
async function showPlanDescribe({ focus = true } = {}) {
  const hasPlan = Boolean($("#plan-editor-text").value.trim());
  $("#plan-draft-note-field").hidden = !hasPlan;
  $("#plan-draft-error").textContent = "";
  if (focus) $(hasPlan ? "#plan-draft-note" : "#plan-draft-goal").focus();
  const submit = $("#plan-draft-submit");
  submit.disabled = true;
  const me = state.me;
  let options;
  try {
    options = await api("/api/plans/draft");
  } catch (err) {
    $("#plan-draft-error").textContent = err.message;
    return;
  }
  const select = $("#plan-draft-provider");
  const chosen = select.value;
  const providers = options.providers ?? [];
  draftListState = { me, options };
  select.replaceChildren(...providers.map(({ provider }) => el("option", {
    value: provider, text: providerLabel(provider),
  })));
  if (providers.some((p) => p.provider === chosen)) select.value = chosen;
  select.disabled = !providers.length;
  renderPlanDraftModels();
  submit.disabled = planDrafting || !providers.length;
  if (!providers.length) {
    $("#plan-draft-error").textContent = "Your profile isn't signed in to a provider whose model could write the plan: sign it in to Copilot, Claude or Codex first (proofkin auth login).";
  }
  const issue = $("#plan-draft-issue");
  issue.disabled = !options.github_signed_in;
  showPlanDraftIssueHint();
}

/** The hint under Describe's issue field: where #N is, and what the model gets of it. */
function showPlanDraftIssueHint() {
  const options = draftListState?.options;
  if (!options) return;
  const gets = draftTreeFor($("#plan-draft-issue").value.trim())
    ? "The model gets the issue's text, its sub-issues and what they need."
    : "The model gets the issue's text.";
  $("#plan-draft-issue-hint").textContent = options.tracker
    ? `Use #N in ${options.tracker}, or owner/repo#N for another repository. ${gets}`
    : options.github_signed_in ? `Use owner/repo#N. ${gets}` : "Sign in to GitHub to name an issue.";
}

/// What the model says it is doing while it drafts (see `POST /api/plans/draft`).
function onPlanDraftProgress(line) {
  if (planDrafting && line) $("#plan-draft-status").textContent = `${line}…`;
}

/// Has the profile's model draft the plan the Describe view asks for, and puts it in the
/// editor, checked. It never runs it: Run plan stays the owner's click.
async function submitPlanDraft(e) {
  e.preventDefault();
  const button = $("#plan-draft-submit");
  if (planDrafting || button.disabled) return;
  const error = $("#plan-draft-error");
  error.textContent = "";
  const editor = $("#plan-editor-text");
  const plan = editor.value.trim();
  const note = $("#plan-draft-note-field").hidden ? "" : $("#plan-draft-note").value.trim();
  const goal = $("#plan-draft-goal").value.trim();
  const issueInput = $("#plan-draft-issue");
  const issue = issueInput.disabled ? "" : issueInput.value.trim();
  const reference = planText.namedIssue(issue);
  if (issue && !reference) {
    issueInput.setAttribute("aria-invalid", "true");
    error.textContent = "Name the issue as #N or owner/repo#N.";
    issueInput.focus();
    return;
  }
  if (!goal && !issue && !note) {
    error.textContent = plan
      ? "Say what should change in the plan, or what a new plan should do."
      : "Say what the plan should do, or name an issue.";
    $(plan ? "#plan-draft-note" : "#plan-draft-goal").focus();
    return;
  }
  // A note has the plan in the editor changed; without one, the draft replaces it.
  if (plan && !note && !(await confirmDialog({
    title: "Replace the plan in the editor?",
    body: "The model writes a new plan from what you said, in place of the one in the editor. To keep it and have it changed, say what should change instead.",
    confirm: "Replace it",
  }))) return;
  const { model, effort } = draftModelPicker.selected();
  const body = {
    goal,
    provider: $("#plan-draft-provider").value,
    model: model ?? undefined,
    effort: effort ?? undefined,
  };
  if (reference) body.issue = planText.issueRef(reference);
  const tree = draftTreeFor(issue);
  if (tree) body.tree = tree;
  if (note) Object.assign(body, { plan, note });
  planDrafting = true;
  button.disabled = true;
  button.textContent = "Drafting…";
  $("#plan-draft-status").textContent = "Your profile's model is writing the plan…";
  try {
    const drafted = await api("/api/plans/draft", { method: "POST", body: JSON.stringify(body) });
    // The model wrote this plan: it no longer comes from a playbook.
    state.playbook = null;
    editor.value = drafted.plan;
    editor.dispatchEvent(new Event("input", { bubbles: true }));
    $("#plan-draft-note").value = "";
    const errors = drafted.problems.filter((p) => p.error).length;
    const tries = `${drafted.tries} ${drafted.tries === 1 ? "try" : "tries"}`;
    const result = errors
      ? `The plan still has ${nOf(errors, "error")} after ${tries}: fix them before you run it`
      : `Drafted in ${tries}: review the plan, then run it`;
    const tracking = drafted.untracked
      ? " The draft doesn't track the run on GitHub (track: off): no issues, and no results there. To track it, pick New issue under Track on GitHub."
      : "";
    toast(result + tracking, errors ? "error" : "");
    planBuilder.setView(planBuilder.view());
  } catch (err) {
    error.textContent = err.message;
  } finally {
    planDrafting = false;
    button.disabled = $("#plan-draft-provider").disabled;
    button.textContent = "Draft plan";
    $("#plan-draft-status").textContent = "";
  }
}

/// Makes a palette change in the plan editor (see ui/plan-text.js) and selects what
/// to type next.
function applyPlanEdit(change) {
  const editor = $("#plan-editor-text");
  editor.focus();
  if (change.error) {
    toast(change.error, "error");
    return;
  }
  editor.setRangeText(change.insert, change.from, change.to);
  editor.setSelectionRange(...change.select);
  editor.dispatchEvent(new Event("input", { bubbles: true }));
}

function renderPalette() {
  const editor = $("#plan-editor-text");
  const text = editor.value;
  const workers = state.peers.filter((p) => p.capabilities.length);
  const shares = workers.flatMap((p) => (p.shares ?? []).map((s) => ({ peer: p.name, ...s })));
  const firstShare = shares.find((s) => s.name !== "data");
  const defaults = {
    target: firstShare ? `@${firstShare.peer}:${firstShare.name}` : workers[0] ? `@${workers[0].name}` : "@peer:folder",
    check: firstShare?.checks?.[0],
  };
  // Changes are worked out on click, from the plan as it is then.
  const chip = (label, title, edit) => el("button", {
    type: "button", class: "insert", title, onclick: () => applyPlanEdit(edit(editor.value, editor.selectionStart)),
  }, label);
  const line = (label, what, title) => chip(label, title, (t, pos) => planText.addLine(t, pos, what, defaults));
  const part = (value, title, label = value) => chip(label, title, (t, pos) => planText.addPart(t, pos, value, defaults));
  const section = (title, hint, items) => items.length
    ? el("section", { class: "palette-section" }, el("h4", { text: title }),
      hint ? el("p", { class: "muted small", text: hint }) : null,
      el("div", { class: "chips" }, ...items))
    : null;
  const steps = planText.stepIds(text);
  const claims = planText.claimIds(text);
  const about = (name) => shares.find((s) => s.mcp_about?.[name])?.mcp_about?.[name];
  const sections = [
    section("Add a line", null, [
      line("Claim", "claim", "Something the run must prove (goes with the other claims)"),
      line("Step", "step", "A new step after the cursor's line: who does what, and how it is checked"),
      line("Sign-off", "signoff", "You sign off on the step at the cursor (or the last step); your answer is signed evidence"),
      tracker?.linked ? line("Track on an issue", "track", "The run works on this issue of your tracker, its steps as sub-issues (type its number)") : null,
    ].filter(Boolean)),
    section("Who runs it", "Peers, the folders they share with you, and squads", [
      ...workers.flatMap((p) => [
        part(`@${p.name}`, `${p.name}, in its data folder`),
        ...(p.shares ?? []).filter((s) => s.name !== "data").map((s) => {
          const target = `@${p.name}:${s.name}`;
          return part(target, `${p.name}'s folder ${folderChoiceLabel(s)}`, s.repo ? `${target} (${s.repo})` : target);
        }),
      ]),
      ...squadTargets(state.squads ?? [], workers).map(([value, label]) => part(value, label)),
      part("@workiq", "Your agent asks Microsoft 365 (Work IQ) itself: the answer is context, never proof"),
    ]),
    section("Checks and MCP servers", "What those folders' owners offer; workiq= searches your Microsoft 365 for the step's own words when it is sent", [
      ...[...new Set(shares.flatMap((s) => s.checks ?? []))].map((c) =>
        part(`verify=${c}`, `After the step, the peer's runtime runs its ${c} check`)),
      ...[...new Set(shares.flatMap((s) => s.mcp ?? []))].map((m) =>
        part(`mcp=${m}`, about(m) ? `${m}: ${about(m)}` : `Let the step use MCP server ${m}`)),
      ...planText.WORKIQ_SOURCES.map(([name, what]) => part(`workiq=${name}`, `Searches ${what}`)),
    ]),
    section("Agents", "A role the step takes, with its instructions, skills and MCP servers", (state.agents ?? []).map((a) =>
      part(`agent=${a.name}`, [a.description, a.skills.length ? `skills: ${a.skills.join(", ")}` : "", a.mcp.length ? `MCP servers: ${a.mcp.join(", ")}` : ""].filter(Boolean).join(" · ") || a.name))),
    section("Skills", "Instructions the step follows; pick several to combine them", (state.skills ?? []).map((s) =>
      part(`skill=${s.name}`, s.description || s.name))),
    section("Knowledge", "What agents learned, given to the step", (state.knowledge ?? []).map((k) =>
      part(`context=${k.name}`, `Give the step the topic ${k.name}`))),
    section("Order and options", null, [
      ...steps.map((id) => part(`after ${id}`, `Run once step ${id} is done`)),
      ...claims.map((id) => part(`claims=${id}`, `This step proves ${id}`)),
      part("attempts=3", "Retry a failing step with its failures, up to 3 times"),
      part("save=topic", "Save what the step learned under a knowledge topic (type its name)"),
    ]),
  ].filter(Boolean);
  $("#plan-palette").replaceChildren(...sections);
}

let editorTimer = null;
function onPlanEditorInput() {
  syncEditorModels();
  clearTimeout(editorTimer);
  editorTimer = setTimeout(() => {
    renderPalette();
    checkPlan($("#plan-editor-text").value, $("#plan-editor-check"), $("#plan-editor-text")).catch(() => {});
  }, 600);
}

// ---------- health and knowledge ----------
const INCIDENT_TEXT = { opened: "Incident opened", tsg: "TSG", assessed: "Debugging agent", learned: "Learned a TSG", escalated: "Needs a person", resolved: "Resolved" };

async function loadOps() {
  const ops = await api("/api/ops");
  state.ops = ops;
  $("#incident-count").textContent = ops.open_incidents;
  $("#incident-count").classList.toggle("alert", ops.open_incidents > 0);
  const health = $("#health");
  health.replaceChildren();
  if (!ops.monitors.length) {
    health.append(el("p", { class: "muted small" }, "No monitors yet. ", el("strong", { text: "Add monitor" }),
      " runs a check of one of this agent's folders again and again, measures its availability and heals incidents with troubleshooting guides."));
  }
  const list = el("ul", { class: "monitor-list" });
  for (const m of ops.monitors) {
    const look = m.problem ? "misconfigured" : m.open_incident ? "incident" : m.last_ok === false ? "failing" : m.last_ok ? "up" : "unknown";
    const [cls, label] = {
      up: ["done", "Up"], failing: ["failed", "Failing"], incident: ["failed", "Incident"],
      unknown: ["skipped", "Unknown"], misconfigured: ["cancelled", "Can't run"],
    }[look];
    const what = m.check ? `${m.share}:${m.check} ${everyText(m.every_secs)}` : null;
    const numbers = m.problem ? "not checked"
      : `${m.availability == null ? "no data yet" : `${m.availability.toFixed(2)}%`} · SLO ${m.slo}%${m.meets_slo === false ? " missed" : ""}${m.p95_ms != null ? ` · p95 ${m.p95_ms} ms` : ""}`;
    list.append(el("li", { class: `monitor ${look}` },
      el("span", { class: "dot", "aria-hidden": "true" }),
      el("span", { class: "name", text: m.name }),
      el("span", { class: "muted small", text: [what, numbers].filter(Boolean).join(" · ") }),
      el("span", { class: `status ${cls}`, text: label }),
      el("button", {
        type: "button", class: "icon-btn", title: `Remove monitor ${m.name}`, "aria-label": `Remove monitor ${m.name}`,
        onclick: () => removeMonitor(m.name),
      }, icon(ICONS.trash)),
      m.problem ? el("span", { class: "problem", text: `${m.problem[0].toUpperCase()}${m.problem.slice(1)}. Give the folder its check back, or remove the monitor.` }) : null));
  }
  health.append(list);
  const t = ops.tasks;
  const r = ops.runs;
  const tasks = t.total
    ? `${t.total} peer task${t.total === 1 ? "" : "s"} (${counts([[t.done, "done"], [t.failed, "failed"], [t.refused, "refused"]]) || "none finished"})${t.avg_secs != null ? `, ${duration(t.avg_secs * 1000)} on average` : ""}`
    : "no peer tasks";
  const runs = r.total
    ? `evidence runs: ${counts([[r.passed, "passed"], [r.failed, "failed"], [r.unclaimed, "without claims"]])}`
    : "no evidence runs";
  health.append(el("p", { class: "task-meta", text: `Last 24 h: ${tasks} · ${runs}` }));
  // Other people whose peers acted with your accounts, by person (#1210).
  if (ops.people?.length) {
    health.append(el("details", {},
      el("summary", { text: `Other people's peers that acted as you (${ops.people.length})` }),
      el("ul", { class: "task-meta" }, ...ops.people.map((p) => el("li", {},
        el("strong", { text: p.account }),
        ` through ${p.peers.join(", ")}: ${counts([[p.mcp_tasks, p.mcp_tasks === 1 ? "task with your MCP servers" : "tasks with your MCP servers"], [p.workiq_calls, p.workiq_calls === 1 ? "Work IQ call" : "Work IQ calls"]])}${p.servers.length ? ` (${p.servers.join(", ")})` : ""}`)))));
  }
  // Peers that delegate well above their usual, before their tasks-per-hour limit stops them (#1211).
  const unusual = ops.unusual_delegation ?? [];
  if (unusual.length) {
    health.append(el("div", { class: "unusual-delegation" },
      el("strong", { text: `Unusual delegation (${unusual.length})` }),
      el("ul", {}, ...unusual.map((w) => el("li", {},
        el("span", { class: "muted", text: `${stamp(w.ts_ms)} ` }), w.text)))));
  }
  if (ops.incidents.length) {
    health.append(el("details", {}, el("summary", { text: `Incident log (${ops.incidents.length})` }),
      el("ol", { class: "incident-log" }, ...ops.incidents.map((e) => el("li", { class: `incident ${e.kind}` },
        el("strong", { text: `${stamp(e.ts * 1000)} ${e.monitor} · ${INCIDENT_TEXT[e.kind] ?? e.kind}: ` }),
        e.text.split("\n")[0])))));
  }
  const kb = $("#kb-list");
  state.knowledge = ops.knowledge;
  $("#kb-count").textContent = ops.knowledge.length;
  kb.replaceChildren(...(ops.knowledge.length ? ops.knowledge.map((k) => {
    // Imported from Microsoft 365: its labels decide which peers it may go to.
    const origin = knowledgeOrigin(k.workiq);
    const cut = k.cut && !k.tsg;
    return el("li", {},
      el("button", {
        type: "button", class: "run-open", onclick: () => openTopic(k.name),
        "aria-label": `Open knowledge topic ${k.name}${origin ? ` (${origin.text})` : ""}${cut ? ", cut to fit the size kept" : ""}`,
      },
      el("span", { class: "task-title", text: k.name }),
      el("span", { class: "kb-facts" },
        origin ? el("span", { class: "muted small kb-origin", title: origin.title, text: origin.text }) : null,
        k.tsg ? el("span", { class: `badge ${k.tsg.status === "active" ? "ok" : "neutral"}`, text: `TSG · ${k.tsg.status}` })
          : el("span", { class: "muted small", text: `${k.chars} chars` }),
        cut ? el("span", { class: "badge cut", title: "Cut at import to stay within the size kept: the topic ends with a line saying where and about how much wasn't kept.", text: "cut" }) : null)));
  }) :
    [el("li", { class: "empty" }, "Nothing yet. Try the ", el("strong", { text: "discover" }), " playbook on an existing project.")]));
}

/** How often a monitor runs its check ("every minute", "every 5 min"). */
function everyText(secs) {
  if (secs % 3600 === 0) return secs === 3600 ? "every hour" : `every ${secs / 3600} h`;
  if (secs % 60 === 0) return secs === 60 ? "every minute" : `every ${secs / 60} min`;
  return `every ${secs} s`;
}

async function removeMonitor(name) {
  const ok = await confirmDialog({
    title: `Remove monitor ${name}?`,
    body: "This agent stops running its check, and closes its open incidents. Its history stays in the incident log and ops reports.",
    confirm: "Remove monitor",
    danger: true,
  });
  if (!ok) return;
  try {
    await api(`/api/monitors/${encodeURIComponent(name)}`, { method: "DELETE" });
    await loadOps();
    // Its row (and the button that removed it) is gone: focus stays in the panel.
    $("#add-monitor-btn").focus();
    toast(`Monitor ${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

/** The folder picked in the monitor dialog, with its checks (name → command). */
function monitorFolder() {
  return (state.ops?.checks ?? []).find((f) => f.folder === $("#monitor-share").value);
}

async function openMonitorDialog() {
  // Fresh: a check may have been added in a terminal since.
  await loadOps().catch(() => {});
  $("#monitor-form").reset();
  $("#monitor-error").textContent = "";
  $("#monitor-name").removeAttribute("aria-invalid");
  $("#monitor-slo").removeAttribute("aria-invalid");
  delete $("#monitor-name").dataset.typed;
  const folders = state.ops?.checks ?? [];
  // Monitors run a folder's check: without one there is nothing to pick yet.
  $("#monitor-none").hidden = folders.length > 0;
  $("#monitor-fields").hidden = !folders.length;
  $("#monitor-submit").hidden = !folders.length;
  $("#monitor-cancel").textContent = folders.length ? "Cancel" : "Close";
  $("#monitor-share").replaceChildren(...folders.map((f) => el("option", { value: f.folder, text: f.folder })));
  renderMonitorChecks();
  $("#monitor-dialog").showModal();
  (folders.length ? $("#monitor-name") : $("#monitor-cancel")).focus();
}

function renderMonitorChecks() {
  const names = Object.keys(monitorFolder()?.checks ?? {});
  $("#monitor-check").replaceChildren(...names.map((n) => el("option", { value: n, text: n })));
  // A health check is the usual thing to watch.
  const health = names.find((n) => /health|ping|smoke|status/i.test(n));
  if (health) $("#monitor-check").value = health;
  renderMonitorCommand();
}

function renderMonitorCommand() {
  const command = monitorFolder()?.checks?.[$("#monitor-check").value];
  $("#monitor-command").textContent = command ? `Runs: ${command}` : "";
  // Until a name is typed, it follows what is checked.
  const name = $("#monitor-name");
  if (!name.dataset.typed && command) name.value = `${$("#monitor-share").value}-${$("#monitor-check").value}`.slice(0, 64);
}

async function submitMonitor(e) {
  e.preventDefault();
  const nameInput = $("#monitor-name");
  const sloInput = $("#monitor-slo");
  nameInput.removeAttribute("aria-invalid");
  sloInput.removeAttribute("aria-invalid");
  const name = nameInput.value.trim();
  const slo = Number(sloInput.value);
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(name)) {
    nameInput.setAttribute("aria-invalid", "true");
    $("#monitor-error").textContent = "Name the monitor with letters, digits, '-', '_' and '.' (not starting with '.').";
    nameInput.focus();
    return;
  }
  if (sloInput.value === "" || !(slo >= 0 && slo <= 100)) {
    sloInput.setAttribute("aria-invalid", "true");
    $("#monitor-error").textContent = "The availability objective is a percentage from 0 to 100, e.g. 99.5.";
    sloInput.focus();
    return;
  }
  const submit = $("#monitor-submit");
  submit.disabled = true;
  try {
    await api("/api/monitors", {
      method: "POST",
      body: JSON.stringify({
        name, share: $("#monitor-share").value, check: $("#monitor-check").value,
        every_secs: Number($("#monitor-every").value), fail_after: Number($("#monitor-fail-after").value), slo,
      }),
    });
    $("#monitor-dialog").close();
    toast(`Monitor ${name} added: its first check runs within seconds`);
  } catch (err) {
    $("#monitor-error").textContent = err.message;
  } finally {
    submit.disabled = false;
  }
}

// Whether the last import from Microsoft 365 worked: the dialog then opens empty, else with
// what was typed.
let kbImported = false;
// The import dialog's fields that say they are invalid until the owner changes them.
const KB_IMPORT_FIELDS = ["#kb-import-topic", "#kb-import-query", "#kb-import-chars", "#kb-import-results"];

/** The import's sources, as a step's workiq= takes them: all of Microsoft 365 (the default),
 * or some of it. */
function renderKbImportSources() {
  $("#kb-import-sources").replaceChildren(...planText.WORKIQ_SOURCES.map(([name, what]) =>
    el("label", { class: "check" },
      el("input", { type: "checkbox", value: name, checked: name === "all" }),
      el("span", { text: `${what[0].toUpperCase()}${what.slice(1)}` }))));
}

/** Checking all clears the other sources, and checking another clears all (as in workiq=). */
function onKbImportSource(e) {
  const boxes = [...$("#kb-import-sources").querySelectorAll("input")];
  const have = boxes.filter((b) => b !== e.target && b.checked).map((b) => b.value);
  const now = planText.toggleSource(have, e.target.value, e.target.checked);
  for (const b of boxes) b.checked = now.includes(b.value);
}

function openKbImport() {
  if (kbImported) $("#kb-import-form").reset();
  kbImported = false;
  $("#kb-import-result").replaceChildren();
  $("#kb-import-error").textContent = "";
  $("#kb-import-cancel").textContent = "Cancel";
  for (const id of KB_IMPORT_FIELDS) $(id).removeAttribute("aria-invalid");
  $("#kb-import-dialog").showModal();
  $("#kb-import-topic").focus();
}

/** What the import says beyond its counts: the less relevant results left out as asked, and
 * where the text was cut to stay within the size kept. */
function kbImportNotes(res) {
  const notes = [];
  if (res.not_asked) {
    notes.push(`${res.not_asked} less relevant result${res.not_asked === 1 ? " was" : "s were"} left out, as you asked.`);
  }
  if (res.cut) notes.push(res.cut);
  return notes.join(" ");
}

/** Imports what Work IQ finds in Microsoft 365 as a knowledge topic, marked with where it came
 * from, and says how many results were kept, with their labels, and withheld, and where the
 * text was cut to stay within the size kept. */
async function submitKbImport(e) {
  e.preventDefault();
  const button = $("#kb-import-submit");
  if (button.disabled) return;
  const dialog = $("#kb-import-dialog");
  const error = $("#kb-import-error");
  const result = $("#kb-import-result");
  const topicInput = $("#kb-import-topic");
  const queryInput = $("#kb-import-query");
  const charsInput = $("#kb-import-chars");
  const resultsInput = $("#kb-import-results");
  kbImported = false;
  error.textContent = "";
  result.replaceChildren();
  for (const id of KB_IMPORT_FIELDS) $(id).removeAttribute("aria-invalid");
  const topic = topicInput.value.trim();
  const query = queryInput.value.trim();
  const from = [...$("#kb-import-sources").querySelectorAll("input:checked")].map((b) => b.value);
  const replace = $("#kb-import-replace").checked;
  const chars = charsInput.value.trim();
  const results = resultsInput.value.trim();
  const refuse = (input, text, invalid = true) => {
    error.textContent = text;
    if (invalid) input.setAttribute("aria-invalid", "true");
    input.focus();
  };
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(topic)) {
    refuse(topicInput, "Name the topic with letters, digits, '-', '_' and '.' (not starting with '.').");
    return;
  }
  if (!replace && (state.knowledge ?? []).some((k) => k.name === topic)) {
    refuse(topicInput, `There is a topic ${topic} already: check "Replace the topic if it exists" to overwrite it, or name another one.`);
    return;
  }
  if (!query) {
    refuse(queryInput, "Say what to look for in your Microsoft 365.");
    return;
  }
  if (!from.length) {
    refuse($("#kb-import-sources input"), "Check where to look: all of your Microsoft 365, or some of it.", false);
    return;
  }
  if (!/^\d+$/.test(chars) || Number(chars) < 1000 || Number(chars) > 64000) {
    refuse(charsInput, "Keep from 1,000 to 64,000 characters (16,000 by default).");
    return;
  }
  if (results && (!/^\d+$/.test(results) || Number(results) < 1)) {
    refuse(resultsInput, "Ask for at least 1 result, or leave it empty to keep all that fit.");
    return;
  }
  button.disabled = true;
  button.textContent = "Importing…";
  let imported = false;
  try {
    const res = await api("/api/kb/import/workiq", {
      method: "POST",
      body: JSON.stringify({
        topic, query, from: from.join(","), replace,
        max_chars: Number(chars), max_results: results ? Number(results) : null,
      }),
    });
    imported = true;
    kbImported = true;
    const counts = workiqCounts(res.kept, res.labels, res.withheld);
    const fallback = res.fallback_note ? ` ${res.fallback_note}` : "";
    const notes = kbImportNotes(res);
    if (dialog.open) {
      result.replaceChildren(el("strong", { text: `Imported ${res.topic}` }), `: ${counts}.${fallback} Plan steps use it with `,
        el("span", { class: "mono", text: `context=${res.topic}` }), ".", notes ? ` ${notes}` : "");
      $("#kb-import-cancel").textContent = "Close";
    } else {
      toast(`Imported ${res.topic} from Microsoft 365: ${counts}${fallback || notes ? `.${fallback}` : ""}${notes ? ` ${notes}` : ""}`);
    }
    await loadOps().catch((err) => toast(err.message, "error"));
  } catch (err) {
    // The route words its error to follow a colon; here it is a sentence of its own.
    const message = asSentence(err.message);
    // Closed while it ran: the error is the toast's.
    if (dialog.open) error.textContent = message;
    else toast(message, "error");
  } finally {
    button.disabled = false;
    button.textContent = "Import topic";
    if (dialog.open && focusLost()) (imported ? $("#kb-import-cancel") : button).focus();
  }
}

async function loadSkills() {
  const res = await api("/api/skills");
  state.skills = res.skills;
  state.agents = res.agents ?? [];
  $("#skills-summary").textContent = `Skills (${res.skills.length})`;
  $("#skill-list").replaceChildren(...res.skills.map((s) => el("li", {},
    el("button", { type: "button", class: "run-open", onclick: () => openSkill(s.name), "aria-label": `Open skill ${s.name}` },
      el("span", { class: "task-title", text: s.name }),
      el("span", { class: `badge ${s.source === "profile" ? "ok" : "neutral"}`, text: s.source })),
    el("div", { class: "muted small", text: s.description }))));
}

/** The run dialog showing other content (a skill or a topic): nothing of a run stays. */
function runDialogFor(title) {
  hideTopicDelete();
  $("#run-h").textContent = title;
  $("#run-verdict").textContent = "";
  $("#run-resume").hidden = true;
  $("#run-resume").replaceChildren();
  $("#run-signatures").replaceChildren();
  $("#run-prototypes").replaceChildren();
  $("#run-workiq").hidden = true;
  $("#run-workiq").replaceChildren();
  $("#run-graph").hidden = true;
  $("#run-e2e").hidden = true;
  $("#run-e2e-view").replaceChildren();
  $("#run-perf").hidden = true;
  $("#run-perf-view").replaceChildren();
  $("#run-download").hidden = true;
}

async function openSkill(name) {
  try {
    const res = await api(`/api/skills/${encodeURIComponent(name)}`);
    runDialogFor(`Skill: ${name}`);
    $("#run-report").replaceChildren(markdownShown.skill(res.text));
    $("#run-dialog").showModal();
    $("#run-close").focus();
  } catch (err) {
    toast(err.message, "error");
  }
}

/** The lessons of plan-lessons in the run dialog's `report`, newest first, as GET
 * /api/kb/plan-lessons answered them (`lessons`, kept up to date for Delete topic's count):
 * each with where it came from, how often later runs confirmed and contradicted it and
 * whether the drafter reads it, and Useful, Not useful, Pin (toggles) and Delete lesson.
 * Above them, Add lesson takes one in the owner's words. Changes redraw the lessons in
 * place, keeping the focus where it was. */
function showPlanLessons(report, lessons) {
  const reading = {
    reads: "The drafter reads it.",
    pinned: "Pinned: the drafter always reads it, before the others.",
    not_useful: "You marked it not useful: the drafter doesn't read it.",
    contradicted: "Contradicted more often than confirmed: the drafter doesn't read it until you mark it useful or pin it.",
    beyond_limit: "The drafter doesn't read it now: it reads 20, pinned ones first, then the most confirmed and the newest.",
  };
  const counts = (l) => (l.confirmed || l.contradicted
    ? `Confirmed by ${nOf(l.confirmed, "later run")}, contradicted by ${nOf(l.contradicted, "later run")}.`
    : "No later run has confirmed or contradicted it yet.");
  const empty = el("p", { class: "muted small", text: "No planning lessons kept." });
  const error = el("p", { class: "form-error lesson-error", role: "alert" });
  const list = el("ul", { class: "lesson-list", role: "list" });
  const shown = new Map();
  const toggle = (text, about) => el("button", {
    type: "button", class: "btn small", text, "aria-pressed": "false", "aria-label": `${text}: ${about}`,
  });

  /** The lessons as the agent answered them now: rows update in place, new ones go first. */
  const sync = (fresh) => {
    lessons.splice(0, lessons.length, ...fresh);
    const ids = new Set(fresh.map((l) => l.id));
    for (const [id, item] of shown) {
      if (ids.has(id)) continue;
      item.row.remove();
      shown.delete(id);
    }
    for (const lesson of [...fresh].reverse()) {
      const item = shown.get(lesson.id);
      if (item) item.update(lesson);
      else list.prepend(lessonRow(lesson).row);
    }
    empty.hidden = fresh.length > 0;
  };

  function lessonRow(lesson) {
    const about = lesson.text.length > 60 ? `${lesson.text.slice(0, 60)}…` : lesson.text;
    const source = el("p", { class: "muted small" });
    const said = el("p", { class: "muted small" });
    const useful = toggle("Useful", about);
    const notUseful = toggle("Not useful", about);
    const pin = toggle("Pin", about);
    const remove = el("button", {
      type: "button", class: "btn small", text: "Delete lesson", "aria-label": `Delete lesson: ${about}`,
    });
    const row = el("li", {}, el("p", { class: "lesson-text", text: lesson.text }), source, said,
      el("div", { class: "lesson-actions", role: "group", "aria-label": `Your say on: ${about}` },
        useful, notUseful, pin, remove));
    const item = { row, lesson };
    item.update = (fresh) => {
      item.lesson = fresh;
      const date = Date.parse(fresh.date.replace(" ", "T") + "Z");
      const when = Number.isFinite(date) ? ` · ${stamp(date)}` : "";
      source.textContent = `${fresh.by_owner ? "Added by you" : `Run ${fresh.run}`}${when}`;
      said.textContent = [counts(fresh), reading[fresh.drafter]].filter(Boolean).join(" ");
      useful.setAttribute("aria-pressed", String(fresh.feedback === "useful"));
      notUseful.setAttribute("aria-pressed", String(fresh.feedback === "not_useful"));
      pin.setAttribute("aria-pressed", String(Boolean(fresh.pinned)));
    };
    item.update(lesson);
    shown.set(lesson.id, item);

    const send = async (button, body) => {
      if (button.disabled) return;
      error.textContent = "";
      const text = button.textContent;
      button.disabled = true;
      button.textContent = "Saving…";
      try {
        const res = await api(`/api/kb/plan-lessons/${encodeURIComponent(item.lesson.id)}`, {
          method: "PUT", body: JSON.stringify(body),
        });
        sync(res.lessons);
      } catch (err) {
        error.textContent = err.message;
      } finally {
        button.disabled = false;
        button.textContent = text;
        if (report.contains(button) && focusLost()) button.focus();
      }
    };
    useful.addEventListener("click", () =>
      send(useful, { feedback: item.lesson.feedback === "useful" ? "none" : "useful" }));
    notUseful.addEventListener("click", () =>
      send(notUseful, { feedback: item.lesson.feedback === "not_useful" ? "none" : "not_useful" }));
    pin.addEventListener("click", () => send(pin, { pinned: !item.lesson.pinned }));
    remove.onclick = async () => {
      if (!(await confirmDialog({
        title: "Delete this lesson?",
        body: `The drafter will no longer read it.${item.lesson.by_owner ? "" : " The original run report stays as it was."}`,
        confirm: "Delete lesson", danger: true,
      }))) return;
      error.textContent = "";
      remove.disabled = true;
      remove.textContent = "Deleting…";
      try {
        await api(`/api/kb/plan-lessons/${encodeURIComponent(item.lesson.id)}`, { method: "DELETE" });
        // Delete topic says how many lessons are left.
        const at = lessons.findIndex((l) => l.id === item.lesson.id);
        if (at >= 0) lessons.splice(at, 1);
        shown.delete(item.lesson.id);
        if (report.contains(row)) {
          row.remove();
          empty.hidden = list.children.length > 0;
          $("#run-close").focus();
        }
      } catch (err) {
        error.textContent = err.message;
        if (report.contains(remove)) {
          remove.disabled = false;
          remove.textContent = "Delete lesson";
          remove.focus();
        }
      }
    };
    return item;
  }

  const input = el("input", {
    type: "text", id: "lesson-new", maxlength: "300", autocomplete: "off",
    "aria-describedby": "lesson-new-hint lesson-new-error",
  });
  const addError = el("p", { class: "form-error", id: "lesson-new-error", role: "alert" });
  const add = el("button", { type: "submit", class: "btn small primary", text: "Add lesson" });
  const submit = async (event) => {
    event.preventDefault();
    if (add.disabled) return;
    addError.textContent = "";
    input.removeAttribute("aria-invalid");
    if (!input.value.trim()) {
      addError.textContent = "Write the lesson first.";
      input.setAttribute("aria-invalid", "true");
      input.focus();
      return;
    }
    add.disabled = true;
    add.textContent = "Adding…";
    try {
      const res = await api("/api/kb/plan-lessons", { method: "POST", body: JSON.stringify({ text: input.value }) });
      sync(res.lessons);
      input.value = "";
      toast("Added the lesson: the drafter reads it with the others");
    } catch (err) {
      addError.textContent = err.message;
      input.setAttribute("aria-invalid", "true");
    } finally {
      add.disabled = false;
      add.textContent = "Add lesson";
      if (report.contains(input) && focusLost()) input.focus();
    }
  };
  const form = el("form", { class: "lesson-add", novalidate: true, onsubmit: submit },
    el("div", { class: "field" },
      el("label", { for: "lesson-new", text: "New lesson" }),
      input,
      el("p", {
        class: "muted small", id: "lesson-new-hint",
        text: "One line in your own words, up to 300 characters, for the drafter to read with the lessons runs taught. Pin it to have it read first.",
      }),
      addError),
    el("div", { class: "form-actions" }, add));

  for (const lesson of lessons) list.append(lessonRow(lesson).row);
  empty.hidden = lessons.length > 0;
  report.replaceChildren(form, error, empty, list);
}

async function openTopic(topic) {
  try {
    const res = await api(`/api/kb/${encodeURIComponent(topic)}`);
    runDialogFor(`Knowledge: ${topic}`);
    if (res.lessons) showPlanLessons($("#run-report"), res.lessons);
    else $("#run-report").replaceChildren(markdownShown.topic(res.text));
    shownTopic = topic;
    const remove = $("#run-delete-topic");
    remove.hidden = false;
    remove.onclick = () => deleteTopic(topic, res, remove);
    $("#run-dialog").showModal();
    $("#run-close").focus();
  } catch (err) {
    toast(err.message, "error");
  }
}

// The knowledge topic the run dialog shows, which its Delete topic deletes (null: none).
let shownTopic = null;

/** Hides Delete topic and its error: the run dialog shows no knowledge topic now. */
function hideTopicDelete() {
  shownTopic = null;
  const remove = $("#run-delete-topic");
  remove.hidden = true;
  remove.disabled = false;
  remove.textContent = "Delete topic";
  remove.onclick = null;
  $("#run-delete-error").textContent = "";
}

/** What deleting the knowledge topic `topic` loses, for its confirmation (`res`: what
 * GET /api/kb/{topic} answered): its size, and the stand-in topics that answer from it,
 * saying which of them then only take messages until they are changed. */
function topicDeleteText(topic, res) {
  const size = res.lessons ? nOf(res.lessons.length, "planning lesson") : nOf(res.chars, "character");
  const tsg = (state.knowledge ?? []).find((k) => k.name === topic)?.tsg;
  const said = [`It holds ${size}, deleted for good: plan steps and agents no longer get it as knowledge${tsg ? ", and monitors no longer fix incidents with it" : ""}. Run reports stay as they were.`];
  const names = (topics) => andList.format(topics.map((t) => t.name));
  const silenced = res.standin.filter((t) => t.takes_messages);
  const kept = res.standin.filter((t) => !t.takes_messages);
  if (silenced.length === 1) said.push(`The stand-in topic ${names(silenced)} answers from it and has nothing else to answer from: it then only takes messages until you change it.`);
  else if (silenced.length) said.push(`The stand-in topics ${names(silenced)} answer from it and have nothing else to answer from: they then only take messages until you change them.`);
  if (kept.length === 1) said.push(`The stand-in topic ${names(kept)} also answers from it, and keeps answering from the rest of what it has.`);
  else if (kept.length) said.push(`The stand-in topics ${names(kept)} also answer from it, and keep answering from the rest of what they have.`);
  if (res.standin_error) said.push(`Which stand-in topics answer from it isn't known: ${res.standin_error}.`);
  return said.join(" ");
}

/** Deletes the knowledge topic `topic` the run dialog shows (`res`: what it read), as
 * proofkin kb remove does, once confirmed. The dialog closes and the knowledge list redraws
 * without it, with focus on the panel's Import button; an error shows in the dialog, in the
 * server's words. */
async function deleteTopic(topic, res, button) {
  if (button.disabled) return;
  if (!(await confirmDialog({
    title: `Delete topic ${topic}?`, body: topicDeleteText(topic, res), confirm: "Delete topic", danger: true,
  }))) return;
  const error = $("#run-delete-error");
  const dialog = $("#run-dialog");
  error.textContent = "";
  button.disabled = true;
  button.textContent = "Deleting…";
  let done;
  try {
    done = await api(`/api/kb/${encodeURIComponent(topic)}`, { method: "DELETE" });
  } catch (err) {
    if (shownTopic !== topic) return toast(err.message, "error");
    button.disabled = false;
    button.textContent = "Delete topic";
    if (!dialog.open) return toast(err.message, "error");
    error.textContent = err.message;
    button.focus();
    return;
  }
  // Closed while it ran: focus stays where it went.
  const refocus = shownTopic === topic && dialog.open;
  if (shownTopic === topic) {
    if (dialog.open) dialog.close();
    hideTopicDelete();
  }
  const silenced = done.standin.filter((t) => t.takes_messages).map((t) => t.name);
  const one = silenced.length === 1;
  toast(silenced.length
    ? `Deleted topic ${topic}: the stand-in topic${one ? "" : "s"} ${andList.format(silenced)} only take${one ? "s" : ""} messages until you change ${one ? "it" : "them"}`
    : `Deleted topic ${topic}`);
  if (typeof loadStandin === "function") loadStandin().catch(() => {});
  await loadOps().catch((err) => toast(err.message, "error"));
  if (refocus) $("#kb-import-btn").focus();
}

// ---------- GitHub ----------
let github = null;
async function loadGithub() {
  github = await api("/api/github");
  const box = $("#github");
  box.replaceChildren();
  const signedIn = github.account && (github.account.user || github.account.owner);
  $("#link-repo-btn").hidden = !signedIn;
  $("#new-repo-btn").hidden = !signedIn;
  if (!signedIn) {
    box.append(el("p", { class: "muted small", text: "Sign in to clone your repositories, let agents work on them on their own branches, and open pull requests." }),
      el("button", { type: "button", class: "btn small primary", onclick: openGithubLogin }, "Sign in to GitHub"),
      githubCopilotReview());
    return;
  }
  box.append(el("p", { class: "small" }, github.account.user
    ? ["Signed in as ", el("strong", { text: `${github.account.user}@${github.account.host}` }), " ",
      el("button", { type: "button", class: "btn small", onclick: openGithubLogin }, "Change account")]
    : `Uses ${github.account.owner}'s GitHub account (digital worker)`));
  if (github.account.user) box.append(el("div", { id: "github-scopes" }));
  renderGithubScopes();
  box.append(githubCopilotReview());
  // A sign-in still waits for its code (e.g. the page was reloaded): show it again, unless
  // it is the one just closed here (it reads as waiting until gh is switched back).
  if (github.flow?.state === "waiting" && !$("#gh-flow-dialog").open && github.flow.code !== ghFlow?.code) {
    showGhFlow(github.flow);
  }
  if (!github.serving) box.append(el("p", { class: "muted small", text: "This agent doesn't run peers' tasks (start it with --serve) so linked repositories are for your own use." }));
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
      el("div", { class: "repo-actions" },
        el("button", { type: "button", class: "btn small", onclick: (e) => syncRepo(r, e.currentTarget) }, "Sync"),
        r.no_ci ? addCiButton(r.name) : null,
        el("button", {
          type: "button", class: "btn small", "aria-label": `Documents of ${r.slug}`,
          title: "Read its Markdown documents and diagrams at a branch or a pull request, through GitHub",
          onclick: (e) => docsView.open({ repo: r.name }, e.currentTarget),
        }, "Documents"),
        el("button", {
          type: "button", class: "btn small", "data-repo-skill": r.name,
          title: "Your model drafts a skill for this folder's tasks from the repository's docs and build files; nothing uses it until you save it",
          onclick: (e) => openRepoSkill(r, e.currentTarget),
        }, repoSkillLabel(r)),
        el("button", { type: "button", class: "btn small danger", onclick: () => unlinkRepo(r) }, "Unlink")),
      list ?? el("p", { class: "muted small", text: "No task branches yet: agents' editing tasks in this folder commit to p2p/… branches." })));
    if (list) loadBranchStates(r, list);
  }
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
    title: `Add CI to ${name}?`, body: res.summary, confirm: "Open pull request", focusFallback: () => button,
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
    res = await api(`/api/repos/${encodeURIComponent(r.name)}/branches`);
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
  button.disabled = true;
  $("#github-error").textContent = "";
  try {
    const res = await api("/api/github/login/new", {
      method: "POST", body: JSON.stringify({ host: $("#github-new-host").value.trim() || "github.com", scopes }),
    });
    $("#github-dialog").close();
    showGhFlow(res.flow);
  } catch (err) {
    $("#github-error").textContent = err.message;
  } finally {
    button.disabled = false;
  }
}

function showGhFlow(flow) {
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
  $("#repo-form").reset();
  $("#repo-error").textContent = "";
  const peers = state.trusted.filter((t) => t.can_delegate);
  $("#repo-grant").replaceChildren(...(peers.length
    ? peers.map((t) => el("label", { class: "check" }, el("input", { type: "checkbox", value: t.name }), el("span", { text: `${t.name} (${ACCESS_SHORT[t.access] ?? t.access})` })))
    : [el("span", { class: "muted small", text: "No peer may delegate tasks to this agent yet; grant the folder later." })]));
  $("#repo-dialog").showModal();
  $("#repo-slug").focus();
}

async function submitRepo(e) {
  e.preventDefault();
  const button = $("#repo-submit");
  button.disabled = true;
  $("#repo-error").textContent = "Cloning…";
  try {
    const res = await api("/api/repos", {
      method: "POST",
      body: JSON.stringify({
        repo: $("#repo-slug").value.trim(),
        name: $("#repo-name").value.trim() || null,
        access: $("#repo-access").value,
        checks: $("#repo-checks").value.split("\n"),
        grant: [...document.querySelectorAll("#repo-grant input:checked")].map((i) => i.value),
      }),
    });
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
    $("#repo-error").textContent = err.message;
  } finally {
    button.disabled = false;
  }
}

async function syncRepo(r, button) {
  button.disabled = true;
  try {
    const res = await api(`/api/repos/${encodeURIComponent(r.name)}/sync`, { method: "POST" });
    toast(`${r.name}: ${res.branch} at ${res.head}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    button.disabled = false;
  }
}

async function unlinkRepo(r) {
  const ok = await confirmDialog({
    title: `Stop sharing ${r.slug}?`,
    body: `Peers can no longer use the folder ${r.name}. The clone and its branches stay on this machine.`,
    confirm: "Stop sharing",
    danger: true,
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
  button.disabled = true;
  button.textContent = "Checking…";
  try {
    const { plan } = await api("/api/new-repo", { method: "POST", body: JSON.stringify({ ...body, confirm: false }) });
    const ok = await confirmDialog({
      title: `Create ${plan.visibility} ${plan.slug}?`,
      body: `${plan.summary} Its first commit: ${plan.files.join(", ")}.`,
      confirm: "Create repository",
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
  } catch (err) {
    // What was typed stays; the server says what is wrong.
    error.textContent = err.message;
  } finally {
    repoNew.busy = false;
    button.disabled = false;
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
  button.disabled = true;
  $("#pr-error").textContent = "Pushing…";
  try {
    const res = await api(`/api/repos/${encodeURIComponent(prTarget.repo.name)}/pr`, {
      method: "POST",
      body: JSON.stringify({
        branch: prTarget.branch, title: $("#pr-title").value, body: $("#pr-body").value, proof: $("#pr-proof").checked,
      }),
    });
    $("#pr-dialog").close();
    toast(`Pull request opened${res.proof ? " with its proof" : ""}: ${res.url}`);
    window.open(res.url, "_blank", "noopener");
  } catch (err) {
    $("#pr-error").textContent = err.message;
  } finally {
    button.disabled = false;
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
    el("button", { type: "button", class: "btn small", onclick: () => copy(command, "Command") }, "Copy command"));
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
  btn.hidden = !tracker.signed_in;
  // Plan › From an issue… lists the tracker's open issues to plan.
  $("#plan-from-issue").hidden = !tracker.linked;
  const linked = tracker.linked || Boolean(tracker.tasks);
  btn.textContent = linked ? "Change" : "Link";
  btn.setAttribute("aria-label", linked ? "Change the tracker" : "Link a tracker");
  if (!tracker.linked) {
    box.append(el("p", { class: "muted small", text: "Choose a repository in a plan, or link a tracker to use its repository by default. A tracked run gets an issue with a sub-issue per step." }));
    if (!tracker.signed_in) box.append(el("p", { class: "muted small", text: "Sign in to GitHub first (above)." }));
  } else {
    renderTracker(box, tracker.tracker, tracker);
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
    !tasks && t.board ? el("button", { type: "button", class: "btn small", onclick: (e) => addAllToBoard(t, e.currentTarget) }, "Add existing issues") : null,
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
    el("button", { type: "button", class: "btn small", onclick: (e) => syncTracker(e.currentTarget) }, "Check now"));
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
  const address = (t) => t?.board?.url ?? (t?.project ? `https://${t.host}/users/${t.project.owner}/projects/${t.project.number}` : "");
  $("#tracker-repo").value = main?.repo ?? (tasks ? "" : github?.repos?.[0]?.slug ?? "");
  $("#tracker-project").value = address(main);
  $("#tracker-tasks-repo").value = tasks?.repo ?? "";
  $("#tracker-tasks-project").value = address(tasks);
  $("#tracker-submit").textContent = main || tasks ? "Save" : "Link";
  $("#tracker-dialog").showModal();
  $("#tracker-repo").focus();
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
        repo: $("#tracker-repo").value.trim(),
        project: $("#tracker-project").value.trim() || null,
        tasks: {
          repo: $("#tracker-tasks-repo").value.trim(),
          project: $("#tracker-tasks-project").value.trim() || null,
        },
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
  const next = tasks && tracker.tracker
    ? `Task plans will use ${tracker.tracker.repo} unless tracking is off.`
    : !tasks && tracker.tasks ? "Task plans will still use the tasks tracker." : "New plan runs without a tracker won't get issues.";
  const confirm = tasks ? "Stop tracking tasks" : "Stop tracking";
  const ok = await confirmDialog({
    title: tasks ? "Unlink the tasks tracker?" : "Unlink the main tracker?",
    body: `${next} The issues made so far stay on GitHub.`,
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

// Board items as GET /api/tracker/items gave them last; the trees the owner opened or closed
// (by item), and whether the All sub-issues done group is open, until the dialog opens again.
let trackerBoard = null;
const trackerTreeOpen = new Map();
let trackerDoneOpen = false;
// Whether Board items shows closed sub-issues ("shown"), remembered by the page.
const TRACKER_CLOSED_KEY = "p2pagents-board-closed";
// The most open sub-issues a tree shows open at first.
const TRACKER_TREE_OPEN = 5;

async function openTrackerItems() {
  const list = $("#tracker-items");
  list.replaceChildren(el("li", { class: "muted small", text: "Loading…" }));
  $("#tracker-items-desc").textContent = "";
  $("#tracker-items-status").textContent = "";
  $("#tracker-items-filter").value = "";
  $("#tracker-items-closed").checked = localStorage.getItem(TRACKER_CLOSED_KEY) === "shown";
  trackerBoard = null;
  trackerTreeOpen.clear();
  trackerDoneOpen = false;
  $("#tracker-items-dialog").showModal();
  $("#tracker-items-close").focus();
  try {
    const res = await api("/api/tracker/items");
    const open = res.items.filter((i) => i.open);
    $("#tracker-items-h").textContent = res.board ? "Board items" : "Open issues";
    $("#tracker-items-desc").textContent = res.board
      ? `${nOf(open.length, "open item")} on ${res.board.title}.`
      : `${nOf(open.length, "open issue")} of ${res.repo} (no board).`;
    if (res.notes?.length) {
      const sentences = res.notes.map((n) => (/[.!?]$/.test(n) ? n : `${n}.`));
      $("#tracker-items-desc").textContent += ` ${sentences.join(" ")}`;
    }
    trackerBoard = res;
    renderTrackerItems();
  } catch (err) {
    list.replaceChildren(el("li", { class: "form-error", role: "alert", text: err.message }));
  }
}

/** Board items' filter and Show closed sub-issues switch redraw the list as they change;
 * the page remembers the switch. */
function wireTrackerItems() {
  $("#tracker-items-filter").addEventListener("input", renderTrackerItems);
  $("#tracker-items-closed").addEventListener("change", () => {
    localStorage.setItem(TRACKER_CLOSED_KEY, $("#tracker-items-closed").checked ? "shown" : "hidden");
    renderTrackerItems();
  });
}

/** Board items' list: the open items the filter keeps, by status (or all as Open without a
 * board), then those with every sub-issue done in a last group, closed at first. Each says
 * what plan has it and its sub-issues (planTree.claims of the plans in Tasks). */
function renderTrackerItems() {
  const res = trackerBoard;
  if (!res) return;
  const list = $("#tracker-items");
  const shows = { closed: $("#tracker-items-closed").checked, query: $("#tracker-items-filter").value };
  const claimed = planTree.claims(state.tasks ?? []);
  const groups = new Map();
  const done = [];
  for (const i of res.items.filter((item) => item.open)) {
    const row = trackerItemNode(i, res.items, res.repo, shows, claimed);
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
  const kept = [...groups.values()].reduce((n, rows) => n + rows.length, done.length);
  $("#tracker-items-status").textContent = shows.query.trim()
    ? `${nOf(kept, "item")} ${kept === 1 ? "matches" : "match"} the filter.` : "";
}

/** Board items' row for item `i` (of `all`, on the tracker `repo`, with what plan has each
 * issue, `claimed`: planTree.claims), on one line: a toggle for its sub-issue tree, its
 * number and title (cut, the whole in its tooltip), how many of its sub-issues are done, its
 * facts and open needs, and Plan it and Draft with a model… for an issue of the tracker's
 * repository that can be planned as one piece of work; then what plan has it or why it
 * can't be planned, and its tree, as `shows` says (its `closed` switch and filter `query`).
 * Null when the filter keeps neither it nor a sub-issue. */
function trackerItemNode(i, all, repo, shows = {}, claimed = null) {
  const name = `${i.number ? `#${i.number} ` : ""}${i.title}`;
  const tree = i.kind === "issue" && i.number ? planTree.shown(i, all, repo, claimed) : null;
  const seen = tree ? planTree.visible(tree, shows) : null;
  if (!(seen ? seen.matches : planTree.matches(name, shows.query))) return null;
  const facts = [
    i.kind === "pull_request" ? "pull request" : i.kind === "draft" ? "draft" : "",
    i.repo ?? "",
    i.agent ? `agent ${i.agent}` : "",
    i.assignees.length ? `assigned to ${i.assignees.join(", ")}` : "",
    i.parent ? `part of #${i.parent}` : "",
    i.pull_requests.length ? `closed by ${i.pull_requests.map((n) => `#${n}`).join(", ")} when merged` : "",
    tree ? planTree.needsWords(tree.needs) : "",
  ].filter(Boolean).join(" · ");
  const plannable = i.kind === "issue" && !i.repo && Boolean(tree?.plan?.can);
  const key = `${i.repo ?? ""}#${i.number}`;
  const id = `tracker-tree-${key.replace(/[^A-Za-z0-9_-]/g, "-")}`;
  const subs = seen
    ? trackerTreeNode(seen.tree, { all, repo, claimed, row: i.number }, `Sub-issues of ${tree.ref}`, seen.hidden)
    : null;
  const row = el("li", { class: "tracker-item" });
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
      },
    });
  }
  const sub = i.sub_issues;
  row.append(
    el("div", { class: "tracker-item-line" },
      toggle,
      i.url ? externalLink(i.url, name, name, { class: "task-title tracker-item-title", title: name })
        : el("span", { class: "task-title tracker-item-title", text: name, title: name }),
      sub ? el("span", { class: "tracker-item-done muted small" },
        el("progress", { max: sub[1], value: sub[0], "aria-hidden": "true" }),
        `${sub[0]} of ${sub[1]} done`) : null,
      facts ? el("span", { class: "tracker-item-facts muted small", text: facts, title: facts }) : null,
      plannable ? el("span", { class: "tracker-item-actions" },
        el("button", {
          type: "button", class: "btn small", "aria-label": `Plan #${i.number}`,
          title: "A plan that works on it: a step per open sub-issue at the bottom of its tree, after the steps for what each needs, for you to check and run",
          onclick: () => planFromItem(i, all, repo, row, { claimed }),
        }, "Plan it"),
        el("button", {
          type: "button", class: "btn small", "aria-label": `Draft a plan for #${i.number} with a model`,
          title: "Your profile's model reads the issue, its sub-issues and what they need, and writes a plan for it, for you to review and run",
          onclick: () => draftFromItem(i, all, repo, claimed),
        }, "Draft with a model…")) : null));
  const note = tree ? trackerPlanNote(tree, "p") : null;
  if (note) row.append(note);
  if (subs) row.append(subs);
  return row;
}

/** The sub-issues of `node` (planTree.visible's tree) as nested lists, so Tab walks them in
 * tree order and screen readers say each list's level: each a link to the issue on GitHub
 * (its title cut, the whole in its tooltip) with its status and open needs, then its own;
 * how many aren't shown, and at the top level how many closed ones are `hidden`. When they
 * are separate pieces of work, those that need one another show together as one (see
 * trackerUnitNode). `ctx` is the row's { all, repo, claimed, row: its item's number };
 * `label` names the list. Null for none. */
function trackerTreeNode(node, ctx, label = null, hidden = 0) {
  const byKey = new Map(node.children.map((c) => [c.key, c]));
  // While the filter leaves out some of a group, the sub-issues it keeps show on their own.
  const groups = node.plan && !node.plan.can
    ? node.plan.units.filter((u) => u.length > 1 && u.every((k) => byKey.has(k)))
    : [];
  const shownGroups = new Set();
  const kids = [];
  for (const c of node.children) {
    const group = groups.find((g) => g.includes(c.key));
    if (!group) kids.push(trackerSubNode(c, ctx));
    else if (!shownGroups.has(group)) {
      shownGroups.add(group);
      kids.push(trackerUnitNode(node, group.map((k) => byKey.get(k)), ctx));
    }
  }
  if (node.unread > 0) {
    kids.push(el("li", { class: "tracker-node muted small", text: node.below
      ? `${nOf(node.unread, "more sub-issue")} below the third level, not shown`
      : `${nOf(node.unread, "more sub-issue")} not read from GitHub` }));
  }
  if (hidden) kids.push(el("li", { class: "tracker-node tracker-hidden muted small", text: `${hidden} closed hidden` }));
  if (!kids.length) return null;
  return el("ul", { class: "tracker-tree", "aria-label": label }, ...kids);
}

/** Sub-issue `c`'s item in its tree: its link (its title cut, the whole in its tooltip),
 * status and needs, what plan has it or why it can't be planned, its Plan… menu when it can
 * be (trackerPlanMenu), then its sub-issues. A cycle in what its issues need is said in it. */
function trackerSubNode(c, ctx) {
  const name = `${c.ref} ${c.title}`;
  const facts = [c.open ? c.status ?? "open" : "closed", planTree.needsWords(c.needs)].filter(Boolean).join(" · ");
  const li = el("li", { class: c.open ? "tracker-node" : "tracker-node closed" });
  li.append(el("span", { class: "tracker-node-line" },
    c.url ? externalLink(c.url, name, name, { title: name }) : el("span", { text: name, title: name }),
    el("span", { class: "muted small", text: facts }),
    trackerPlanNote(c),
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
        type: "button", class: "btn small", "aria-label": `Plan ${names} together`,
        title: `A plan for these sub-issues of ${parent.ref}: a step per open issue at the bottom of their trees, after the steps for what each needs`,
        onclick: () => planFromItem(parent.plan.item, ctx.all, ctx.repo, li, { claimed: ctx.claimed, only: members.map((m) => m.key), name: names }),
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
        onclick: () => planFromItem(c.plan.item, ctx.all, ctx.repo, li, { claimed: ctx.claimed }),
      },
      {
        text: "Draft with a model…", hint: "Your profile's model reads it and writes a plan for it",
        onclick: () => draftFromItem(c.plan.item, ctx.all, ctx.repo, ctx.claimed),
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
      const from = { web_ui: " from the web UI", command_line: " from the command line", api: " from the API" }[e.from] ?? "";
      const by = `${e.by}${from}`;
      const text = {
        hold: `Merge held by ${by}`,
        release: `Merge hold released by ${by}`,
        freeze: `All merges held by ${by}`,
        thaw: `All merges released by ${by}; pull requests held one by one stay held`,
      }[e.merge_hold] ?? `Merge ${e.merge_hold} by ${by}`;
      const where = e.step ? ` · step ${e.step}${e.run ? ` of run ${e.run}` : ""}` : "";
      list.append(el("li", { class: "audit-item" },
        el("span", { class: "task-title", text }),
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
          e.url ? externalLink(e.url, posted, e.commented ? "The comment on GitHub" : "The approving review on GitHub") : null)));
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
  for (const p of serving) targets.push([p.id, `${p.name}${release(p)}`]);
  // Squads with an online member that serves the provider: the task goes to the least busy.
  const squads = (state.squads ?? []).filter((s) => squadServing(s, provider).length)
    .map((s) => [`#${s.name}`, `#${s.name} · ${squadOnline(s)}`]);
  const option = ([v, label]) => el("option", { value: v, text: label });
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
  // Its wrapper, with the Write / Preview switch, so the preview never shows outside chat.
  mdPreview.boxOf(chatInput).hidden = !chatting;
  chatInput.readOnly = composerBusy;
  chatInput.placeholder = asking ? "Write a question…"
    : chat.active === "all" ? "Message all connected peers…" : "Write a private message…";
  $("#chat-options").hidden = !chatting || authLost;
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
  // The Develop tab's pane, conversation and text box (ui/develop.js), and why it can't send.
  const developWhy = developComposer(developing);
  for (const button of document.querySelectorAll("[data-mode]")) button.disabled = composerBusy || authLost;
  const noProviders = task && !availableProviders().length;
  $("#task-opts").hidden = !task;
  $("#playbook-opts").hidden = !plan;
  // The layout follows the mode: in a plan the text box takes the full width.
  $("#composer").dataset.mode = state.mode;
  if (!plan) $("#plan-problems").hidden = true;
  renderPlanExplain();
  input.rows = plan ? 6 : 2;
  // A plan is colored as it is typed; a task prompt is plain text.
  planLayer()?.on(input, plan);
  // So are suggestions after @ and # (who runs a step).
  planSuggestions()?.on(input, plan, PLAN_SUGGEST_SOURCES);
  showPlanHint(input, $("#composer-plan-hint"), plan);
  input.placeholder = plan
    ? `Start from a playbook, or write a plan: claim lines, then one step per line, e.g.\nclaim: C-1 The parser handles empty input\n${PLAN_EXAMPLE}`
    : noProviders
      ? "No provider here yet: connect a peer that runs one, or create a digital worker (it runs on your own sign-ins)"
      : "Describe the task, e.g. “Add unit tests for the parser module”";
  $("#composer-label").textContent = plan ? "Plan" : "Task prompt";
  if (!asking) {
    $("#send-btn").querySelector("span").textContent = plan ? "Run plan" : task ? "Run"
      : composerBusy ? "Sending…" : "Send";
    $("#send-btn").disabled = authLost || composerBusy || noProviders || (task && !$("#target").value) || Boolean(developWhy);
  }
  if (chatting) {
    renderChatPicker();
    renderChatRecipients();
    updateChatAudience();
  }
  $("#composer-hint").textContent = plan
    ? "Ctrl+Enter to run · claims are proven only by checks peers run (verify=) or a sign-off (approve) · the run is saved under Evidence runs"
    : "Enter to send · Shift+Enter for a new line";
  // Only keys: phones leave it out to keep the composer short.
  $("#composer-hint").classList.toggle("keys-only", !plan);
  planTrack.sync();
}

async function submitComposer(e) {
  e?.preventDefault();
  const chatting = state.mode === "chat";
  const developing = state.mode === "develop";
  const input = $(chatting ? "#chat-input" : developing ? "#develop-input" : "#composer-input");
  const text = input.value.trim();
  if (!text || composerBusy || $("#send-btn").disabled) return;
  // An existing issue chosen without its number: the choice asks for it.
  if (state.mode === "plan" && !planTrack.ready()) return;
  const audience = chat.active;
  const asking = chatting && audience === "ask";
  const chosen = asking && chatAskTargets().get($("#chat-responder").value);
  if (asking && !chosen) return;
  const lookupContext = asking && !chosen.workiq && $("#chat-lookup").checked;
  const preview = chat.lookup;
  if (lookupContext && (!preview?.result || preview.target !== chosen.target || preview.prompt !== text)) return;
  const privateMessage = chatting && !asking && audience !== "all" ? privateChatAudience() : null;
  if (privateMessage && !privateMessage.canSend) return;
  if (chosen?.workiq) {
    // The question shows at once and the box clears; the ask runs as a task.
    askWorkiq(chosen, text, input);
    return;
  }
  composerBusy = true;
  updateComposer();
  try {
    if (chatting) {
      $("#chat-error").textContent = "";
      if (audience === "ask") {
        const { target, provider } = chosen;
        showChatContext();
        const body = {
          target, provider, prompt: text,
          model: $("#chat-model").value || null,
          effort: $("#chat-effort").value || null,
          lookup_context: lookupContext,
          ...(lookupContext ? { context_peers: preview.result.peers } : {}),
        };
        const { context, ...task } = await api("/api/chat/ask", {
          method: "POST", body: JSON.stringify(body),
        });
        if (!authLost && !state.tasks.some((existing) => existing.id === task.id)) upsertTask(task);
        if (!authLost && state.mode === "chat" && chat.active === "ask") showChatContext(context);
        toast(`Question sent to ${task.target}. See Tasks for the reply.`);
      } else if (audience === "all") {
        const res = await api("/api/chat", { method: "POST", body: JSON.stringify({ text }) });
        if (res.sent === 0) $("#chat-error").textContent = "No peers were connected, so nobody received the message.";
      } else {
        const res = await api(PRIVATE_CHAT, {
          method: "POST", body: JSON.stringify({ text, recipients: privateMessage.recipients }),
        });
        rememberPrivate([res.item]);
        if (audience === "new" && !authLost) {
          input.value = "";
          chat.selected.clear();
          chooseChat(chatKey(res.item.members));
          return;
        }
      }
    } else if (developing) {
      await developSend(text);
    } else if (state.mode === "plan") {
      if (!(await checkPlan(text))) {
        toast("Fix the plan's errors first (listed under the plan)", "error");
        return;
      }
      const res = await api("/api/plans", { method: "POST", body: JSON.stringify({ text }) });
      const n = Object.keys(res.steps).length;
      toast(`Plan started: ${n} step${n === 1 ? "" : "s"}`);
      $("#plan-problems").hidden = true;
      state.playbook = null;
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
        }),
      });
      upsertTask(task);
      toast(checks.length
        ? `Task #${task.id} started on ${task.target}; it is proven only if ${checks.join(", ")} pass${checks.length === 1 ? "es" : ""}`
        : `Task #${task.id} started on ${task.target}`);
    }
    input.value = "";
  } catch (err) {
    if (chatting) $("#chat-error").textContent = err.message;
    else if (developing) $("#develop-error").textContent = err.message;
    else toast(err.message, "error");
  } finally {
    composerBusy = false;
    updateComposer();
    if (!authLost) input.focus();
  }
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
  $("#add-h").textContent = peer ? `Change what ${peer.name} may do` : "Add a peer to the allowlist";
  $("#add-intro").hidden = !!peer;
  $("#grant-intro").hidden = !peer;
  $("#grant-intro").textContent = peer
    ? `${peer.name} stays ${peer.connected ? "connected" : "on the allowlist"}, and the change applies at once.`
    : "";
  $("#ticket-field").hidden = !!peer;
  $("#name-field").hidden = !!peer;
  $("#management-field").hidden = !peer;
  $("#add-submit").textContent = peer ? "Save" : "Add peer";
}

/** `endpoint`: a peer's endpoint id to start from (one that tried to connect). */
function openAddDialog(endpoint) {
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
  $("#add-form").reset();
  setAddMode(peer);
  grantOpener = opener;
  renderShareChecks(peer.shares?.length ? peer.shares : ["data"]);
  $("#add-delegate").checked = !!peer.can_delegate;
  $("#add-other").checked = !!peer.other_person;
  $("#add-readings").checked = !!peer.other_person && !!peer.machine_readings;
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
  $("#add-upgrade-label").textContent = `Let ${peer.name} upgrade this agent`;
  $("#add-control").checked = !!peer.can_control && peer.control_scope?.availability !== false;
  $("#add-control-label").textContent = `Let ${peer.name} set this agent's availability`;
  $("#add-control-limits").checked = !!peer.can_control && peer.control_scope?.limits !== false;
  $("#add-control-limits-label").textContent = `Let ${peer.name} change this agent's limits, within your ranges`;
  syncDelegateFields();
  syncM365Fields();
  $("#add-error").textContent = "";
  $("#add-dialog").showModal();
  $("#add-delegate").focus();
}

async function submitAdd(e) {
  e.preventDefault();
  const button = $("#add-submit");
  if (button.disabled) return;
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
  button.disabled = true;
  button.textContent = peer ? "Saving…" : "Adding…";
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
      const saved = await confirmAsYou((confirm) => api(`/api/trust/${encodeURIComponent(peer.id)}`, {
        method: "PUT",
        body: JSON.stringify({
          ...grant, m365, github, own, confirm,
          // Don't overwrite a CLI change to a permission that wasn't edited here.
          can_upgrade: upgrade !== !!peer.can_upgrade ? upgrade : undefined,
          can_control: control !== !!peer.can_control ? control : undefined,
          control_scope: control && scopeChanged ? { availability, limits } : undefined,
          machine_readings: readings !== hadReadings ? readings : undefined,
        }),
      }));
      if (!saved) return;
      if (dialog.open) dialog.close();
      toast(`Saved what ${peer.name} may do`);
    } else {
      const res = await confirmAsYou((confirm) => api("/api/trust", {
        method: "POST",
        body: JSON.stringify({ ticket, name: $("#add-name").value.trim() || null, github: github || null, own, m365, confirm, ...grant }),
      }));
      if (!res) return;
      if (dialog.open) dialog.close();
      toast(`${res.name} added to the allowlist`);
    }
  } catch (err) {
    // Closed while it ran: the error is the toast's.
    if (dialog.open) errorBox.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    button.disabled = false;
    button.textContent = grantPeer ? "Save" : "Add peer";
    if (dialog.open && focusLost()) button.focus();
  }
}

async function removePeer(t) {
  const ok = await confirmDialog({
    title: `Remove ${t.name} from the allowlist?`,
    body: "It is disconnected and can no longer connect or run tasks here. You can add it again with its ticket.",
    confirm: "Remove peer",
    danger: true,
  });
  if (!ok) return;
  try {
    await api(`/api/trust/${encodeURIComponent(t.id)}`, { method: "DELETE" });
    toast(`${t.name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- machine invites ----------
let listedInvites = null;
let inviteRequest = 0;

async function loadInvites() {
  const panel = $("#machine-invites");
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
  const ok = await confirmDialog({
    title: `Revoke the invite for ${name}?`,
    body: "The join command will stop working. If the machine has already joined, it stays on the allowlist.",
    confirm: "Revoke invite",
    danger: true,
  });
  if (!ok) {
    if (!button.isConnected && focusLost()) $("#invite-open").focus();
    return;
  }
  const error = $("#invite-list-error");
  error.textContent = "";
  button.disabled = true;
  button.textContent = "Revoking…";
  try {
    await api(`/api/invites/${encodeURIComponent(name)}`, { method: "DELETE" });
    await loadInvites();
    toast(`Revoked the invite for ${name}`);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    button.disabled = false;
    button.textContent = "Revoke";
    if (focusLost()) (button.isConnected ? button : $("#invite-open")).focus();
  }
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
    el("button", { type: "button", class: "btn small", "aria-label": `Remove ${kind} entry`, onclick: () => {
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
  if (button.disabled) return;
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
  button.disabled = true;
  button.textContent = "Creating…";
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
  } finally {
    button.disabled = false;
    button.textContent = "Create invite";
    if (dialog.open && !form.hidden && focusLost()) button.focus();
  }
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

// ---------- live updates ----------
function hasUnsavedText() {
  if ($("#chat-input").value || $("#composer-input").value || $("#develop-input")?.value) return true;
  // The text box, not the copy stored when switching away, owns the active draft.
  for (const [conversation, text] of chat.drafts) if (conversation !== chat.active && text) return true;
  return Array.from(document.querySelectorAll("dialog[open] :is(input, textarea)")).some(({ type, value }) =>
    value && !["button", "checkbox", "color", "hidden", "image", "radio", "range", "reset", "submit"].includes(type));
}

async function reloadUpdatedUi() {
  if (hasUnsavedText() && !(await confirmDialog({
    title: "Reload Proofkin?",
    body: "Reloading discards any unsaved text in this tab. Saved work on the agent stays as it is.",
    confirm: "Reload",
    danger: true,
  }))) return;
  location.reload();
}

// Returns true when the page is leaving, so it doesn't render state with the old script.
function checkUiUpdate(version) {
  const loaded = $('meta[name="proofkin-version"]')?.content;
  const banner = $("#update-banner");
  if (!loaded || !version || version === loaded) {
    banner.hidden = true;
    return false;
  }
  if (!hasUnsavedText()) {
    location.reload();
    return true;
  }
  // The rest of the page is inert behind a modal; keep the banner with the editor.
  const dialog = document.activeElement?.closest("dialog[open]:not(#confirm-dialog)");
  if (dialog && !dialog.contains(banner)) {
    dialog.prepend(banner);
    dialog.addEventListener("close", () => {
      if (dialog.contains(banner)) $(".topbar").before(banner);
    }, { once: true });
  }
  const message = $("#update-message");
  const text = `Proofkin was updated to v${version}. Reload to use it.`;
  if (banner.hidden || message.textContent !== text) {
    banner.hidden = false;
    message.textContent = text;
  }
  return false;
}

let stateRequest = 0;
async function loadState() {
  const request = ++stateRequest;
  heldEvents ??= [];
  const s = await api("/api/state", { cache: "no-store" }).catch((err) => {
    if (!authLost && request === stateRequest && state.me) releaseHeldEvents(snapshotSeq);
    throw err;
  });
  if (authLost || request !== stateRequest || checkUiUpdate(s.me?.version)) return;
  Object.assign(state, {
    me: s.me, peers: s.peers, trusted: s.trusted, squads: s.squads, feed: s.feed, tasks: s.tasks,
    ignored: s.ignored, projects: s.projects ?? [],
    approvals: s.approvals, builtinChecks: s.builtin_checks ?? [],
    runLinks: s.run_links ?? [], autoResumes: s.auto_resumes ?? [],
  });
  renderMe();
  if (delayedRefresh) showStreamDelayed();
  renderPlanDraftModels();
  renderPeers();
  if (typeof renderProjects === "function") renderProjects();
  renderFeed();
  renderTasks();
  syncWorkiqTurns();
  renderApprovals();
  releaseHeldEvents(s.seq);
  await Promise.all([loadAudit(), loadRuns(), loadOps(), loadSchedules(), loadAutoResume(), loadDelegateSetting(), loadMergeSetting(), loadMergeQueueSetting(), loadMergeFreezeSetting(), loadCancelCiSetting(), loadChecksSetting(), loadUpgradeSettings(), loadKeepAwake(), loadAgentLimits(), loadPeerReviews(), loadTools(), loadWorkers(), loadConnect(), loadFactory(), loadInvites(),
    typeof loadFactoryCatalog === "function" ? loadFactoryCatalog() : null,
    typeof loadStandin === "function" ? loadStandin() : null,
    typeof loadDevelop === "function" ? loadDevelop() : null,
    typeof loadDevelopAfter === "function" ? loadDevelopAfter() : null,
    typeof loadIdeas === "function" ? loadIdeas() : null,
    typeof loadTunnel === "function" ? loadTunnel() : null]);
}

let events = null;
let eventsRetry = null;
// State-backed events wait while a snapshot is loading. Apply those not already covered
// by it in stream order, including any that arrive through a Dev Tunnel before the state.
const STATE_EVENTS = new Set(["me", "peers", "task", "tasks", "approvals", "approval-review-changed"]);
let heldEvents = [];
let snapshotSeq;
function receiveEvent(msg) {
  if (STATE_EVENTS.has(msg.type)) {
    if (heldEvents) {
      heldEvents.push(msg);
      return;
    }
    // An older agent may not send sequence numbers.
    if (msg.seq <= snapshotSeq) return;
  }
  applyEvent(msg);
}
function releaseHeldEvents(seq) {
  const held = heldEvents;
  heldEvents = null;
  snapshotSeq = seq;
  for (const msg of held) receiveEvent(msg);
}
function connectEvents() {
  if (authLost) return;
  const source = new EventSource(`/api/events?token=${encodeURIComponent(token)}`);
  events = source;
  watchStream(source, delayedRefresh ? STREAM_SILENCE : STREAM_OPEN_WAIT);
  source.onopen = () => {
    watchStream(source, STREAM_SILENCE);
    endStreamDelay();
    // A reconnect can be to a restarted agent whose sequence starts over.
    heldEvents = [];
    snapshotSeq = undefined;
    if (chat.source?.readyState === EventSource.CLOSED) connectPrivateChat();
    loadState().catch((err) => toast(err.message, "error"));
  };
  source.onmessage = (e) => {
    watchStream(source, STREAM_SILENCE);
    receiveEvent(JSON.parse(e.data));
  };
  source.addEventListener("keepalive", () => watchStream(source, STREAM_SILENCE));
  // The agent ends each stream after a while (a relay may never say a tab went away): open
  // a new one at once; it reloads the state as it opens, so no change is missed.
  source.addEventListener("reopen", () => {
    if (events !== source) return;
    source.close();
    connectEvents();
  });
  source.onerror = () => {
    if (authLost || events !== source) return;
    watchStream(source, delayedRefresh ? STREAM_SILENCE : STREAM_RETRY_WAIT + STREAM_OPEN_WAIT);
    if (!delayedRefresh) {
      const pill = $("#net-status");
      pill.dataset.state = "offline";
      pill.querySelector(".label").textContent = "Reconnecting…";
    }
    // EventSource can't see status codes; probe once to tell "agent down" from "token rejected".
    fetch("/api/state", { cache: "no-store", headers: { Authorization: `Bearer ${token}` } })
      .then((res) => { if (res.status === 401) showAuthError(); })
      .catch(() => {});
    // Some browsers stop retrying if no server answers. Reopen until it comes back.
    if (source.readyState === EventSource.CLOSED) eventsRetry = setTimeout(connectEvents, STREAM_RETRY_WAIT);
  };
}

// A relay can hold a stream back without failing it, such as a wedged Dev Tunnel port (#1080).
// If the stream hasn't opened within 5 s, or sends nothing, not even its keepalive (every
// 15 s), for two keepalive periods, the page reads its state every 10 s while the tab is
// shown, and tries a new stream every 30 s until one opens.
const STREAM_RETRY_WAIT = 3000;
const STREAM_OPEN_WAIT = 5000;
const STREAM_SILENCE = 30000;
const DELAYED_REFRESH = 10000;
let streamWatch = null;
let delayedRefresh = null;
let watchingVisibility = false;

function watchStream(source, wait) {
  clearTimeout(streamWatch);
  streamWatch = setTimeout(() => {
    if (authLost || events !== source) return;
    startStreamDelay();
    source.close();
    clearTimeout(eventsRetry);
    if (chat.source && chat.source.readyState !== EventSource.OPEN) {
      chat.source.close();
      connectPrivateChat();
    }
    connectEvents();
  }, wait);
}

function startStreamDelay() {
  showStreamDelayed();
  if (delayedRefresh) return;
  delayedRefresh = setInterval(refreshWhileDelayed, DELAYED_REFRESH);
  if (!watchingVisibility) {
    watchingVisibility = true;
    document.addEventListener("visibilitychange", () => { if (delayedRefresh) refreshWhileDelayed(); });
  }
  refreshWhileDelayed();
}

function endStreamDelay() {
  if (!delayedRefresh) return;
  clearInterval(delayedRefresh);
  delayedRefresh = null;
  const pill = $("#net-status");
  pill.dataset.state = "online";
  pill.title = "";
  if (state.me) renderMe();
  else pill.querySelector(".label").textContent = "Online";
}

function showStreamDelayed() {
  const pill = $("#net-status");
  pill.dataset.state = "delayed";
  pill.querySelector(".label").textContent = "Live updates delayed: refreshing every 10 s";
  pill.title = "Live updates aren't getting through. The page reads the latest state every 10 seconds while it's shown, and keeps trying live updates.";
}

/** While the stream is held back: the state again, unless the tab is hidden. */
function refreshWhileDelayed() {
  if (authLost || document.visibilityState === "hidden") return;
  loadState().catch(() => {
    if (authLost || !delayedRefresh) return;
    const pill = $("#net-status");
    pill.dataset.state = "offline";
    pill.querySelector(".label").textContent = "Reconnecting…";
  });
  if (chat.source && chat.source.readyState !== EventSource.OPEN) {
    api(PRIVATE_CHAT).then(rememberPrivate).catch(() => {});
  }
}

function applyEvent(msg) {
  if (msg.type === "feed") appendFeed(msg.item);
  else if (msg.type === "task") upsertTask(msg.task);
  else if (msg.type === "tasks") {
    state.tasks = msg.tasks;
    renderTasks();
    syncWorkiqTurns();
  }
  else if (msg.type === "audit") loadAudit().catch((err) => toast(err.message, "error"));
  else if (msg.type === "runs") loadRuns().catch((err) => toast(err.message, "error"));
  else if (msg.type === "schedules") loadSchedules().catch((err) => toast(err.message, "error"));
  else if (msg.type === "keep-awake") showKeepAwake(msg.keep_awake);
  else if (msg.type === "limits") loadAgentLimits();
  else if (msg.type === "plan-settings") {
    loadAutoResume();
    // Pending automatic resumes follow the owner's setting.
    loadRuns().catch((err) => toast(err.message, "error"));
    loadDelegateSetting();
    loadMergeSetting();
    loadMergeQueueSetting();
    loadMergeFreezeSetting();
    loadCancelCiSetting();
    loadChecksSetting();
    loadUpgradeSettings();
  }
  else if (msg.type === "tools") {
    loadTools().catch((err) => toast(err.message, "error"));
    // A folder or the reviews this agent does for peers changed (#1127).
    loadPeerReviews();
    // Skills and agents changed: a plan naming them is checked again.
    loadSkills().then(schedulePlanCheck).catch(() => {});
  }
  else if (msg.type === "ops") loadOps().catch((err) => toast(err.message, "error"));
  else if (msg.type === "workers") loadWorkers().catch((err) => toast(err.message, "error"));
  else if (msg.type === "invites") loadInvites();
  else if (msg.type === "factory") onFactoryEvent(msg);
  else if (msg.type === "develop" && typeof onDevelopEvent === "function") onDevelopEvent(msg);
  else if (msg.type === "plan-draft") onPlanDraftProgress(msg.progress);
  else if (msg.type === "repo-skill") onRepoSkillProgress(msg);
  else if (msg.type === "catalog" && typeof onFactoryCatalogEvent === "function") onFactoryCatalogEvent();
  else if (msg.type === "tunnel" && typeof onTunnelEvent === "function") onTunnelEvent();
  else if (msg.type === "ideas" && typeof onIdeasEvent === "function") onIdeasEvent();
  else if (msg.type === "approvals") {
    const before = new Set((state.approvals ?? []).map((a) => a.id));
    state.approvals = msg.approvals;
    renderApprovals();
    if (typeof onFactoryApprovals === "function") onFactoryApprovals();
    if (typeof onIdeasEvent === "function") onIdeasEvent();
    const asked = msg.approvals.filter((a) => !before.has(a.id));
    // The factory asks you to sign off your own releases; a teammate asks for the rest.
    if (asked.some((a) => !/^(Release|Sign off) agent /.test(a.title ?? ""))) toast("A teammate asks for your approval");
    else if (asked.length) toast("A release of yours waits for your sign-off");
  }
  else if (msg.type === "approval-review-changed") {
    const approval = (state.approvals ?? []).find((a) => a.id === msg.id);
    if (approval) {
      approval.delegation_error = msg.reason;
      const warning = document.getElementById(`approval-review-error-${msg.id}`);
      if (warning) {
        warning.textContent = delegationErrorText(msg.reason);
        warning.hidden = !msg.reason;
      }
    }
  }
  else if (msg.type === "me") {
    state.me = msg.me;
    renderMe();
    renderTaskOptions();
    renderPlanDraftModels();
    redrawChats();
  }
  else if (msg.type === "peers") {
    state.peers = msg.peers;
    state.trusted = msg.trusted;
    state.ignored = msg.ignored;
    state.squads = msg.squads;
    state.projects = msg.projects ?? [];
    // The last hour of each machine, dated by the boss's clock at `now_ms`.
    state.machineHistory = msg.machine_history ?? {};
    state.machineHistoryNow = msg.now_ms ?? Date.now();
    renderPeers();
    renderSquads();
    if (typeof renderProjects === "function") renderProjects();
    if (typeof developRenderProjects === "function") developRenderProjects();
    renderWorkers();
    redrawChats();
  }
}

// ---------- wiring ----------
/// Write / Preview (ui/md-preview.js) for the page's text boxes whose text is shown as
/// Markdown; a sign-off's note gets it in renderApprovals, a skill in buildSkillsPanel.
function markdownBoxes() {
  mdPreview.attach($("#chat-input"), { name: "your message", shown: "chat", refs: chatRefs, mentions: true });
  mdPreview.attach($("#plan-draft-goal"), { name: "what the plan should do", shown: "task" });
  mdPreview.attach($("#plan-draft-note"), { name: "what should change", shown: "task" });
}

async function startSession() {
  const failed = await signIn;
  if (authLost) {
    if (failed) $("#session-error").textContent = failed.message;
    return;
  }
  const error = failed?.message;
  if (!token) {
    $("#feed").replaceChildren(el("div", { class: "feed-empty" },
      el("h2", { text: error ? "Could not sign in" : "Access token missing" }),
      el("p", { text: error || "Open the full link that Proofkin printed when it started (it ends with #t=…)." })));
    return;
  }
  if (error) toast(error, "error");
  // A load the sign-in's end stopped adds no toast: the banner says so, once.
  const loadFailed = (err) => { if (!authLost) toast(err.message, "error"); };
  for (const load of [loadPlaybooks, loadSkills, loadGithub, loadWorkiq, loadTracker]) load().catch(loadFailed);
  // The state loads now, not only once the stream opens: a relay may never pass it on (#1080).
  loadState().catch(loadFailed);
  connectEvents();
  connectPrivateChat();
}

function init() {
  applyTheme();
  initLayout();
  markdownBoxes();
  // @ and # suggest as a message is typed, in the box with its switch (ui/plan-suggest.js).
  planSuggestions()?.on($("#chat-input"), true, CHAT_SUGGEST_SOURCES, { prose: true });
  $("#update-reload").addEventListener("click", reloadUpdatedUi);
  $("#session-form").addEventListener("submit", openNewLink);
  $("#github-signin-start").addEventListener("click", startGithubSignIn);
  $("#github-signin-cancel").addEventListener("click", cancelGithubSignIn);
  $("#session-link").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  radioGroup($(".theme-switch"), (btn) => {
    localStorage.setItem(THEME_KEY, btn.dataset.themeChoice);
    applyTheme();
  });
  radioGroup($(".segmented"), (btn, viaKeyboard) => {
    state.mode = btn.dataset.mode;
    for (const b of document.querySelectorAll("[data-mode]")) {
      b.setAttribute("aria-checked", String(b === btn));
      b.tabIndex = b === btn ? 0 : -1;
    }
    renderTaskOptions();
    // Keyboard users stay in the switch (arrow keys); mouse users go straight to typing.
    if (!viaKeyboard) {
      $(state.mode === "chat" ? "#chat-input" : state.mode === "develop" ? "#develop-input" : "#composer-input").focus();
    }
    if (state.mode === "develop") developShown();
  });
  for (const b of document.querySelectorAll("[data-mode]")) b.tabIndex = b.dataset.mode === state.mode ? 0 : -1;
  radioGroup($("#feed-filter"), (btn) => setFeedShow(btn.dataset.feedShow));
  for (const b of document.querySelectorAll("[data-feed-show]")) {
    b.setAttribute("aria-checked", String(b.dataset.feedShow === feedShow));
    b.tabIndex = b.dataset.feedShow === feedShow ? 0 : -1;
  }

  $("#composer").addEventListener("submit", submitComposer);
  window.addEventListener("pagehide", () => {
    clearChatLookup();
    showChatContext();
    if (!$("#invite-result").hidden) {
      $("#invite-dialog").close();
      clearInviteCommand();
    }
  });
  window.addEventListener("pageshow", () => {
    if (!authLost && state.mode === "chat" && chat.active === "ask") renderChatAsk();
  });
  $("#chat-conversation").addEventListener("change", (change) => chooseChat(change.target.value));
  $("#chat-new-ask").addEventListener("click", newWorkiqConversation);
  for (const id of ["chat-responder", "chat-model", "chat-effort", "chat-lookup"]) {
    $("#" + id).addEventListener("change", () => {
      if (id === "chat-responder") {
        showChatContext();
        resetWorkiqConversation();
      }
      $("#chat-error").textContent = "";
      updateChatAudience();
    });
  }
  $("#chat-select-all").addEventListener("click", () => {
    // Capture these ids now. Reconnecting and new peers never expand this selection.
    chat.selected = chatAudience.selectAll(state.peers, state.trusted);
    renderChatRecipients();
    updateChatAudience();
  });
  $("#chat-input").addEventListener("input", () => {
    if (state.mode === "chat" && chat.active === "ask") updateChatQuestion(true);
  });
  $("#chat-input").addEventListener("keydown", (press) => {
    const { key: pressed, isComposing, shiftKey } = press;
    if (pressed === "Enter" && !isComposing && !shiftKey) submitComposer(press);
  });
  $("#composer-input").addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || e.isComposing) return;
    // In a plan Enter starts a new step; Ctrl/Cmd+Enter runs it.
    if (state.mode === "plan" ? e.ctrlKey || e.metaKey : !e.shiftKey) submitComposer(e);
  });
  $("#add-squad-btn").addEventListener("click", () => openSquadDialog());
  $("#playbook-pick").addEventListener("click", openPlaybookPicker);
  $("#playbook-cancel").addEventListener("click", () => $("#playbook-dialog").close());
  $("#playbook-back").addEventListener("click", () => {
    setPlaybookStep("pick");
    $("#playbook-choices input:checked")?.focus();
  });
  $("#playbook-form").addEventListener("submit", submitPlaybook);
  $("#playbook-vars").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  // Filled in: on to the plan, to review and run it; otherwise back to the opener.
  $("#playbook-dialog").addEventListener("close", (e) =>
    $(e.target.returnValue === "filled" ? "#composer-input" : "#playbook-pick").focus());
  $("#composer-input").addEventListener("input", () => {
    schedulePlanCheck();
    // An emptied plan no longer comes from a playbook.
    if (!$("#composer-input").value.trim()) state.playbook = null;
    if (!state.playbook) renderPlanExplain();
    else syncPlanModels();
  });
  const composer = $("#composer-input");
  const composerChanged = () => composer.dispatchEvent(new Event("input", { bubbles: true }));
  const inPlanMode = () => state.mode === "plan";
  const editor = $("#plan-editor-text");
  const editorChanged = () => {
    if (planBuilder.active()) planBuilder.load(editor.value);
    editor.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const editingPlan = () => $("#plan-editor").open;
  planTrack = trackChoice($("#plan-track"), composer, composerChanged, inPlanMode);
  editorTrack = trackChoice($("#plan-editor-track"), editor, editorChanged, editingPlan);
  syncPlanModels = planModelChoice("plan-", composer, composerChanged, inPlanMode);
  syncEditorModels = planModelChoice("plan-editor-", editor, editorChanged, editingPlan);
  syncPlanKind = planKindChoice("plan-", composer, composerChanged, inPlanMode);
  syncEditorKind = planKindChoice("plan-editor-", editor, editorChanged, editingPlan);
  $("#tracker-btn").addEventListener("click", openTrackerDialog);
  $("#tracker-form").addEventListener("submit", submitTracker);
  $("#tracker-cancel").addEventListener("click", () => $("#tracker-dialog").close());
  $("#tracker-dialog").addEventListener("close", () => $("#tracker-btn").focus());
  $("#tracker-items-close").addEventListener("click", () => $("#tracker-items-dialog").close());
  wireTrackerItems();
  $("#link-repo-btn").addEventListener("click", openRepoDialog);
  $("#new-repo-btn").addEventListener("click", openRepoNewDialog);
  $("#repo-new-form").addEventListener("submit", submitRepoNew);
  $("#repo-new-cancel").addEventListener("click", () => $("#repo-new-dialog").close());
  $("#repo-new-close").addEventListener("click", () => $("#repo-new-dialog").close());
  $("#repo-new-develop").addEventListener("click", repoNewDevelop);
  $("#repo-new-idea").addEventListener("click", repoNewIdea);
  $("#repo-new-starter").addEventListener("change", repoNewStarterHint);
  $("#repo-new-peer").addEventListener("change", repoNewPeerChanged);
  $("#repo-new-dialog").addEventListener("close", () => {
    const back = repoNew.opener;
    repoNew.opener = null;
    if (back?.isConnected && !back.hidden) back.focus();
  });
  $("#repo-form").addEventListener("submit", submitRepo);
  $("#repo-cancel").addEventListener("click", () => $("#repo-dialog").close());
  $("#github-form").addEventListener("submit", submitGithubLogin);
  $("#github-cancel").addEventListener("click", () => $("#github-dialog").close());
  $("#github-new-btn").addEventListener("click", signInAnother);
  $("#gh-flow-copy").addEventListener("click", () => ghFlow && copy(ghFlow.code, "Code"));
  $("#gh-flow-cancel").addEventListener("click", () => $("#gh-flow-dialog").close());
  $("#gh-flow-dialog").addEventListener("close", ghFlowClosed);
  $("#workiq-form").addEventListener("submit", submitWorkiqSignIn);
  $("#workiq-cancel").addEventListener("click", () => $("#workiq-dialog").close());
  $("#workiq-dialog").addEventListener("close", () => focusWorkiq("sign-in"));
  $("#workiq-hosted-copy").addEventListener("click", () => copy($("#workiq-hosted-command").textContent, "Command"));
  $("#workiq-budget-form").addEventListener("submit", submitWorkiqBudget);
  $("#workiq-budget-cancel").addEventListener("click", () => $("#workiq-budget-dialog").close());
  $("#workiq-budget-dialog").addEventListener("close", () => focusWorkiq("budget"));
  $("#peer-limits-form").addEventListener("submit", submitPeerLimits);
  $("#peer-limits-cancel").addEventListener("click", () => $("#peer-limits-dialog").close());
  $("#peer-limits-dialog").addEventListener("close", () => {
    const opener = peerLimitsPeer && document.getElementById(peerLimitsPeer.opener);
    if (opener && focusLost()) opener.focus();
  });
  $("#peer-caps-form").addEventListener("submit", submitPeerCaps);
  $("#peer-caps-cancel").addEventListener("click", () => $("#peer-caps-dialog").close());
  $("#peer-caps-dialog").addEventListener("close", () => {
    const opener = peerCapsPeer && document.getElementById(peerCapsPeer.opener);
    if (opener && focusLost()) opener.focus();
  });
  for (const [, id] of PEER_CAPS) {
    $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  }
  $("#checks-run-form").addEventListener("submit", submitChecksRun);
  $("#checks-run-cancel").addEventListener("click", () => $("#checks-run-dialog").close());
  $("#checks-run-share").addEventListener("change", renderChecksRunList);
  $("#checks-run-dialog").addEventListener("close", () => {
    const opener = checksRunPeer && document.getElementById(checksRunPeer.opener);
    if (opener && focusLost()) opener.focus();
  });
  for (const id of Object.values(peerLimitsInputs())) {
    $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  }
  for (const id of ["#workiq-account", "#workiq-per-day", "#workiq-per-run"]) {
    $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  }
  renderKbImportSources();
  $("#kb-import-btn").addEventListener("click", openKbImport);
  $("#kb-import-form").addEventListener("submit", submitKbImport);
  $("#kb-import-cancel").addEventListener("click", () => $("#kb-import-dialog").close());
  $("#kb-import-dialog").addEventListener("close", () => $("#kb-import-btn").focus());
  $("#kb-import-sources").addEventListener("change", onKbImportSource);
  for (const id of KB_IMPORT_FIELDS) {
    $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  }
  $("#pr-form").addEventListener("submit", submitPr);
  $("#pr-cancel").addEventListener("click", () => $("#pr-dialog").close());
  // Monitors run in the background: refresh the health panel now and then.
  opsRefresh = setInterval(() => {
    if (!token || document.hidden) return;
    loadOps().catch(() => {});
    loadInvites(); // Expiries and invites changed through the CLI.
    // The stand-in decides on questions from Teams and peers while you are away.
    if (typeof loadStandinLog === "function") loadStandinLog();
  }, 20000);
  $("#run-close").addEventListener("click", () => $("#run-dialog").close());
  $("#graph-close").addEventListener("click", () => $("#graph-dialog").close());
  $("#graph-dialog").addEventListener("close", closedGraphDialog);
  $("#pull-cancel").addEventListener("click", () => $("#pull-dialog").close());
  $("#pull-form").addEventListener("submit", submitPull);
  $("#squad-cancel").addEventListener("click", () => $("#squad-dialog").close());
  // Back to the button that opened it (a squad's own, if it is still there).
  $("#squad-dialog").addEventListener("close", () => {
    const back = squadOpener?.isConnected ? squadOpener
      : [...document.querySelectorAll("#squad-list button")].find((b) => b.getAttribute("aria-label") === squadOpener?.getAttribute("aria-label"));
    (back ?? $("#add-squad-btn")).focus();
  });
  $("#squad-form").addEventListener("submit", submitSquad);
  $("#add-project-btn").addEventListener("click", () => openProjectDialog());
  $("#project-cancel").addEventListener("click", () => $("#project-dialog").close());
  // Back to the button that opened it (a project's own, if it is still there).
  $("#project-dialog").addEventListener("close", () => {
    const back = projectOpener?.isConnected ? projectOpener
      : [...document.querySelectorAll("#project-list button")].find((b) => b.getAttribute("aria-label") === projectOpener?.getAttribute("aria-label"));
    (back ?? $("#add-project-btn")).focus();
  });
  $("#project-form").addEventListener("submit", submitProject);
  $("#share-tasks-cancel").addEventListener("click", () => $("#share-tasks-dialog").close());
  $("#share-tasks-dialog").addEventListener("close", () => focusShareTasks(taskLimitFolder));
  $("#share-tasks-form").addEventListener("submit", submitShareTasks);
  $("#checks-detect-cancel").addEventListener("click", () => $("#checks-detect-dialog").close());
  $("#checks-detect-try").addEventListener("click", tryChecksDetect);
  $("#checks-detect-form").addEventListener("submit", saveChecksDetect);
  // An answer that comes after it closed changes nothing.
  $("#checks-detect-dialog").addEventListener("close", () => {
    checksDetect.open++;
    focusChecksDetect(checksDetect.folder);
  });
  $("#team-cancel").addEventListener("click", () => $("#team-dialog").close());
  $("#team-form").addEventListener("submit", submitTeamPlan);
  $("#team-remove").addEventListener("click", removeTeamPlan);
  $("#team-who").addEventListener("change", showTeamBy);
  $("#clear-tasks-btn").addEventListener("click", clearTasks);
  initTaskClear();
  $("#plan-auto-resume").addEventListener("click", changeAutoResume);
  $("#plan-keep-awake-form").addEventListener("submit", changeKeepAwake);
  $("#plan-keep-awake").addEventListener("change", renderKeepAwakeControls);
  $("#plan-keep-awake-cancel").addEventListener("click", () => {
    $("#plan-keep-awake-error").textContent = "";
    showKeepAwake(keepAwake, true);
  });
  $("#agent-limits-form").addEventListener("submit", saveAgentLimits);
  $("#agent-limits-cancel").addEventListener("click", cancelAgentLimits);
  $("#agent-limits-reset-boss").addEventListener("click", resetBossLimits);
  initPeerReviews();
  $("#plan-delegate").addEventListener("click", changeDelegateSetting);
  $("#plan-merge").addEventListener("click", changeMergeSetting);
  $("#plan-merge-queue").addEventListener("click", changeMergeQueueSetting);
  $("#plan-merge-freeze").addEventListener("click", changeMergeFreezeSetting);
  $("#plan-cancel-ci").addEventListener("click", changeCancelCiSetting);
  $("#plan-upgrade-peers").addEventListener("click", upgradePeersSetting.change);
  $("#plan-install-releases").addEventListener("click", installReleasesSetting.change);
  $("#plan-work-off").addEventListener("click", workOffSetting.change);
  $("#plan-auto-limits").addEventListener("click", autoLimitsSetting.change);
  $("#add-monitor-btn").addEventListener("click", openMonitorDialog);
  $("#monitor-cancel").addEventListener("click", () => $("#monitor-dialog").close());
  $("#monitor-dialog").addEventListener("close", () => $("#add-monitor-btn").focus());
  $("#monitor-form").addEventListener("submit", submitMonitor);
  $("#monitor-share").addEventListener("change", renderMonitorChecks);
  $("#monitor-check").addEventListener("change", renderMonitorCommand);
  $("#monitor-name").addEventListener("input", (e) => {
    e.target.dataset.typed = "1";
    e.target.removeAttribute("aria-invalid");
  });
  $("#schedule-open").addEventListener("click", () => planTrack.ready() && openScheduleDialog());
  $("#schedule-cancel").addEventListener("click", () => $("#schedule-dialog").close());
  $("#schedule-form").addEventListener("submit", submitSchedule);
  $("#when-repeat").addEventListener("change", syncWhenPicker);
  for (const id of ["#when-time", "#when-every", "#when-unit", "#when-custom"]) $(id).addEventListener("input", previewWhen);
  $("#when-days").addEventListener("change", previewWhen);
  $("#confirm-cancel").addEventListener("click", () => $("#confirm-dialog").close(""));
  $("#tools-open").addEventListener("click", () => openTools());
  $("#plan-expand").addEventListener("click", openPlanEditor);
  $("#plan-draft-open").addEventListener("click", openPlanDraft);
  $("#plan-from-issue").addEventListener("click", openTrackerItems);
  $("#plan-describe").addEventListener("submit", submitPlanDraft);
  $("#plan-draft-cancel").addEventListener("click", () => planBuilder.setView(planBuilder.view()));
  $("#plan-draft-provider").addEventListener("change", renderPlanDraftModels);
  $("#plan-draft-issue").addEventListener("input", (e) => {
    e.target.removeAttribute("aria-invalid");
    showPlanDraftIssueHint();
  });
  $("#plan-editor-close").addEventListener("click", () => $("#plan-editor").close());
  $("#plan-editor-text").addEventListener("input", onPlanEditorInput);
  $("#plan-editor-text").addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      $("#plan-editor-run").click();
    }
  });
  const editorToComposer = () => { $("#composer-input").value = $("#plan-editor-text").value; };
  // However the editor closes, the plan goes back to the composer.
  $("#plan-editor").addEventListener("close", () => {
    editorToComposer();
    if (!$("#composer-input").value.trim()) state.playbook = null;
    renderPlanExplain();
    schedulePlanCheck();
  });
  $("#plan-editor-run").addEventListener("click", () => {
    if (!planBuilder.ready() || !editorTrack.ready()) return;
    // A lead's plan opened from its approval card: running it approves the request.
    if (developState.editing) {
      developRunEdited();
      return;
    }
    editorToComposer();
    $("#plan-editor").close();
    submitComposer();
  });
  $("#plan-editor-schedule").addEventListener("click", () => {
    if (!planBuilder.ready() || !editorTrack.ready()) return;
    editorToComposer();
    $("#plan-editor").close();
    openScheduleDialog();
  });
  for (const id of ["#add-dialog", "#invite-dialog", "#squad-dialog", "#project-dialog", "#schedule-dialog", "#run-dialog", "#playbook-dialog",
    "#github-dialog", "#repo-dialog", "#repo-new-dialog", "#repo-skill-dialog", "#pr-dialog", "#plan-editor", "#tools-dialog", "#confirm-dialog", "#worker-dialog",
    "#share-tasks-dialog", "#checks-detect-dialog",
    "#monitor-dialog", "#team-dialog", "#tracker-dialog", "#tracker-items-dialog", "#gh-flow-dialog", "#models-dialog",
    "#branch-dialog", "#pull-dialog", "#resume-dialog", "#workiq-dialog", "#workiq-budget-dialog", "#kb-import-dialog",
    "#peer-limits-dialog", "#peer-caps-dialog", "#checks-run-dialog",
    "#factory-new-dialog", "#factory-agent-dialog", "#factory-catalog-dialog", "#result-dialog", "#standin-dialog",
    "#standin-answer-dialog", "#graph-dialog", "#move-dialog", "#docs-dialog", "#idea-new-dialog", "#idea-dialog"]) guardDialog($(id));
  initDevelop();
  docsView.init();
  if (typeof initIdeas === "function") initIdeas();
  initRepoSkill();
  $("#result-close").addEventListener("click", () => $("#result-dialog").close());
  initModelsDialog();
  initBranchReview();
  initResumeDialog();
  initMoveDialog();
  $("#provider").addEventListener("change", renderTaskOptions);
  $("#target").addEventListener("change", () => { renderShareOptions(); renderModelOptions(); updateComposer(); });
  $("#share").addEventListener("change", () => { renderMcpOptions(); renderCheckOptions(); });
  $("#me-id").addEventListener("click", () => state.me && copy(state.me.id, "Endpoint id"));
  $("#copy-ticket").addEventListener("click", copyTicket);
  $("#add-peer-btn").addEventListener("click", () => openAddDialog());
  $("#add-cancel").addEventListener("click", () => $("#add-dialog").close());
  // Back to the button that opened it: a peer's Change… (rebuilt by then: found by its label), or Add peer.
  $("#add-dialog").addEventListener("close", () => {
    const label = grantOpener?.getAttribute("aria-label");
    const back = grantOpener?.isConnected ? grantOpener
      : label ? [...document.querySelectorAll("#trust-list button")].find((b) => b.getAttribute("aria-label") === label) : null;
    (back ?? $("#add-peer-btn")).focus();
  });
  $("#add-form").addEventListener("submit", submitAdd);
  $("#add-delegate").addEventListener("change", syncDelegateFields);
  $("#add-access").addEventListener("change", syncDelegateFields);
  $("#add-other").addEventListener("change", syncOtherPerson);
  $("#add-other").addEventListener("change", syncOwnOrOther);
  $("#add-own").addEventListener("change", syncOwnOrOther);
  $("#add-m365").addEventListener("change", syncM365Fields);
  $("#invite-effort").append(...EFFORTS.map((effort) => el("option", { value: effort, text: effort })));
  $("#invite-open").addEventListener("click", () => {
    clearInviteCommand();
    $("#invite-dialog").showModal();
    $("#invite-name").focus();
  });
  $("#invite-cancel").addEventListener("click", () => $("#invite-dialog").close());
  $("#invite-dialog").addEventListener("close", () => {
    clearInviteCommand();
    if (!authLost) $("#invite-open").focus();
  });
  $("#invite-add-folder").addEventListener("click", (e) => addInviteRow("folder", e.currentTarget));
  $("#invite-add-check").addEventListener("click", (e) => addInviteRow("check", e.currentTarget));
  $("#invite-form").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  $("#invite-form").addEventListener("submit", submitInvite);
  $("#invite-copy").addEventListener("click", copyInviteCommand);
  elapsedTicker = setInterval(() => {
    for (const span of document.querySelectorAll(".elapsed[data-start]")) {
      const so = duration(Date.now() - Number(span.dataset.start));
      span.textContent = span.hasAttribute("data-waiting") ? `${so} so far` : `running ${so}`;
    }
    for (const span of document.querySelectorAll(".ask-elapsed[data-start]")) {
      span.textContent = duration(Date.now() - Number(span.dataset.start));
    }
    for (const span of document.querySelectorAll(".progress-time[data-since]")) {
      span.replaceWith(progressTimeNode(progressTimeOf(span)));
    }
  }, 1000);

  startSession();
}

init();
