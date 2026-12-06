// The composer's Develop tab (#968, #969): lead sessions on this agent. The owner talks to a
// lead, a model that reads a repository's code and the board through the lead tools, answers,
// and files issues, runs, resumes and keeps plans, cancels tasks and automatic resumes, and
// reviews pull requests; while its session asks first, each change waits for the owner's
// approval on a card in the conversation (Approve, Reject with a note, or Edit a plan in the
// plan editor, whose Run approves it). Tasks shows the plans leads keep to run after an issue
// or a pull request, under Waiting to start, each with Cancel.
// Loaded before app.js; it uses app.js's helpers ($, el, api, stamp, toast…) once the page
// has started: initDevelop() is called from app.js's init().
"use strict";

const developState = {
  sessions: [],
  limits: null,
  // The peers a lead's turns may run on (they run lead turns): their name, providers and the
  // folders linked to a repository they share with this agent; and what the page knew of its
  // peers when they were listed.
  peers: [],
  peersKey: "",
  settings: null,
  // The open session as the agent sends it (with its messages and running turn), or null:
  // a new session, started by the first message.
  open: null,
  // The page chose the open session already (the latest one, at first).
  chosen: false,
  newMode: "ask_first",
  // Drops answers to requests a later one overtook.
  seq: 0,
  picker: null,
  leadKey: "",
  // The projects the new session's Project lists, as last drawn (#1158).
  projectKey: "",
  // The new session's lead as last drawn (developLead).
  lead: null,
  deciding: null,
  cancelling: false,
  // A plan request's check, by request id: its result, or its error.
  checks: new Map(),
  // An issue's state on GitHub, by "owner/repo#N": true (open), false (closed) or null (asking).
  issues: new Map(),
  // The feed's messages as drawn: their keys, and what each was drawn from.
  drawn: new Map(),
  drawnSession: null,
  // A pause or resume of the open session's follow-through is being saved: "pausing" or "resuming".
  following: null,
  // A plan request being edited in the plan editor: its id, its session, the composer's own
  // text (back when the editor closes) and the button that opened it.
  editing: null,
  // The plans leads kept with run_plan_after (Tasks › Waiting to start), the ids of those
  // being cancelled, and the latest load (drops answers a later one overtook).
  waiting: [],
  cancellingWaiting: new Set(),
  waitingErrors: new Map(),
  waitingSeq: 0,
};

const DEVELOP_TOOLS = {
  file_issue: "File an issue", run_plan: "Run a plan", cancel_task: "Cancel a task",
  run_plan_after: "Run a plan after an issue or pull request", resume_run: "Resume a run",
  cancel_retry: "Cancel an automatic resume", review_pull_request: "Review a pull request",
  release_notes: "Save the release's changes", release_bump: "Run the release plan",
  release_publish: "Publish a release", upgrade_peers: "Upgrade peers, then run the live checks",
};
const DEVELOP_RELEASE_TOOLS = new Set(["release_notes", "release_bump", "release_publish", "upgrade_peers"]);
const DEVELOP_ENDED = { failed: "Failed", cancelled: "Cancelled", timed_out: "Timed out" };
const DEVELOP_EVENTS = {
  pull_opened: "Pull request opened", ci_failed: "CI failed", ci_passed: "CI passed",
  round_finished: "Maintenance round finished", step_failed: "Step failed", step_timed_out: "Step timed out",
  step_cancelled: "Step cancelled", auto_resumed: "Resumed on its own", plan_done: "Plan ended", issue_closed: "Issue closed",
  plan_started: "Waiting plan started", plan_not_started: "Waiting plan not started",
  release_published: "Release published", release_not_published: "Release not published",
};
const DEVELOP_NO_CODEX = "a lead reads through the lead tools, which Codex tasks can't use here";
const DEVELOP_HINT_HERE = "A folder this agent shares that is linked to a repository. The lead reads a fresh checkout of its default branch: it can't edit files, run commands, merge or release.";
const developHintOn = (peer) => `A folder ${peer} shares with this agent that is linked to a repository. The lead runs on ${peer} and reads its clone of the folder, read-only, as a task there does; its tool calls run on this agent, which asks you first as the session says and keeps the session's budgets.`;

// ---------- what the page shows, worked out ----------

/** When a plan kept with run_plan_after starts, from the lead's arguments. */
function developAfterWords(args) {
  const repo = args.repo ? args.repo : "";
  if (args.pull_request != null) return `Starts once pull request ${repo}#${args.pull_request} merges.`;
  return `Starts once issue ${repo}#${args.issue ?? ""} closes as completed.`;
}

/** How resume_run resumes a step: Resume…'s own choices. */
function developResumeWords(go) {
  if (go?.how === "send_back") return "its result goes back to the model steps that made its work, then it runs again";
  return go?.on ? `run again on ${go.on}` : "run again where the plan put it";
}

/** The folders a lead may read: those this agent shares that are linked to a repository
 * (GitHub › linked repositories), the tracker's repository first choice, else the first. */
function developFolders(repos, trackerRepo) {
  const folders = (repos ?? []).filter((r) => r?.name && r.slug).map((r) => ({ name: r.name, slug: r.slug }));
  const wanted = trackerRepo?.toLowerCase();
  const preferred = folders.find((f) => wanted && f.slug.toLowerCase() === wanted) ?? folders[0];
  return { folders, preferred: preferred?.name ?? "" };
}

/** Providers as a lead may use them: Codex can't (its tasks get no MCP servers). */
function developProviders(providers) {
  return (providers ?? []).map((p) => ({ value: p, usable: p !== "codex", why: p === "codex" ? DEVELOP_NO_CODEX : "" }));
}

/** The lead's choices, as Run task lists them: the providers (this agent's, then those of the
 * peers in `peers`, as the agent lists those a lead may run on), the one chosen (`provider`
 * if it may lead, else the first that may); where it may run with it (`developTargets`),
 * the one chosen (`where` if listed, else the first); and the folders there, linked to a
 * repository, the tracker's first choice. `local`: this agent's providers; `known`: the
 * page's peers. */
function developLead({ provider, where, local, peers, known, repos, trackerRepo }) {
  const names = [...(local ?? [])];
  for (const p of peers ?? []) for (const name of p.providers ?? []) if (!names.includes(name)) names.push(name);
  const providers = developProviders(names);
  const chosen = providers.find((p) => p.usable && p.value === provider) ?? providers.find((p) => p.usable);
  const targets = developTargets(chosen?.value ?? "", local, peers, known);
  const target = targets.find((t) => t.value === where) ?? targets[0];
  const peer = target && target.value !== "local" ? (peers ?? []).find((p) => p.name === target.value) : null;
  const linked = peer ? (peer.folders ?? []).map((f) => ({ name: f.name, slug: f.repo })) : repos;
  return {
    providers, provider: chosen?.value ?? "", targets, where: target?.value ?? "", peer: peer?.name ?? null,
    ...developFolders(linked, trackerRepo),
  };
}

/** Where a lead with `provider` may run, as Run task's Run on lists it: This agent when it
 * runs the provider (`local`), then each peer of `peers` (those that run lead turns) that
 * serves it, isn't on standby (as `known`, the page's peers, says) and shares with this agent
 * a folder linked to a repository. */
function developTargets(provider, local, peers, known) {
  if (!provider) return [];
  const targets = (local ?? []).includes(provider) ? [{ value: "local", text: "This agent" }] : [];
  for (const p of peers ?? []) {
    const standby = (known ?? []).find((k) => k.name === p.name)?.availability?.standby;
    if ((p.providers ?? []).includes(provider) && !standby && (p.folders ?? []).some((f) => f.repo)) {
      targets.push({ value: p.name, text: p.name });
    }
  }
  return targets;
}

/** A tool call's result as JSON: the change's own result (a made change's, or one made on
 * the lead's own, `{done, result}`); its fields read one by one when the text was cut; null
 * for a sentence (a request for approval). */
function developResult(text) {
  if (typeof text !== "string" || !text.trim().startsWith("{")) return null;
  try {
    const value = JSON.parse(text);
    if (value && typeof value === "object") {
      return "done" in value && value.result && typeof value.result === "object" ? value.result : value;
    }
  } catch {
    // Cut at its size limit: what it says, by its fields.
  }
  const field = (name, pattern) => new RegExp(`"${name}":\\s*${pattern}`).exec(text)?.[1];
  const string = (name) => {
    const found = field(name, '"((?:[^"\\\\]|\\\\.)*)"');
    try {
      return found === undefined ? undefined : JSON.parse(`"${found}"`);
    } catch {
      return undefined;
    }
  };
  const number = (name) => {
    const found = field(name, "(\\d+)");
    return found === undefined ? undefined : Number(found);
  };
  return { repo: string("repo"), number: number("number"), url: string("url"), title: string("title"), plan: number("plan") };
}

/** What a session made: the issues it filed and the plans it ran, from its tool calls (its
 * own, acting on its own, and the changes the owner approved), each once. */
function developMade(messages) {
  const issues = new Map();
  const plans = new Map();
  for (const m of messages ?? []) {
    for (const call of m.tools ?? []) {
      if (call.error) continue;
      if (call.name !== "file_issue" && call.name !== "run_plan") continue;
      const result = developResult(call.result);
      if (!result) continue;
      if (call.name === "file_issue" && Number.isInteger(result.number)) {
        const key = `${result.repo ?? ""}#${result.number}`;
        if (!issues.has(key)) {
          issues.set(key, {
            repo: result.repo ?? null, number: result.number, url: result.url ?? null,
            title: result.title ?? call.arguments?.title ?? "",
          });
        }
      } else if (call.name === "run_plan" && Number.isInteger(result.plan) && !plans.has(result.plan)) {
        plans.set(result.plan, { plan: result.plan });
      }
    }
  }
  return { issues: [...issues.values()], plans: [...plans.values()] };
}

/** How plan `plan` stands, from its steps in Tasks: running, failed, cancelled or done; gone
 * when Tasks no longer has it (cleared). */
function developPlanStatus(plan, tasks) {
  const steps = (tasks ?? []).filter((t) => t.plan === plan);
  if (!steps.length) return "gone";
  const any = (...statuses) => steps.some((t) => statuses.includes(t.status));
  if (any("running", "waiting")) return "running";
  if (any("failed")) return "failed";
  if (any("cancelled")) return "cancelled";
  return "done";
}

/** Why the owner can't send to the lead now, in plain words; "" when they can. `where`: where
 * the lead may run with the provider chosen ("" nowhere), `peer` if on a peer. */
function developBlocked({ session, folders, providers, where = "local", peer = null }) {
  if (session?.turn) return "The lead is answering. Wait for its reply, or cancel the turn.";
  if (session?.waiting) return "The lead waits for your answer to its request: approve or reject it first.";
  if (session) return "";
  if (!providers.some((p) => p.usable)) {
    return "To start a session, sign this agent in to Copilot or Claude: a lead runs on one of them.";
  }
  if (!where) {
    return "No agent can take a lead with this provider now: the peers that run it are on standby. Choose another provider.";
  }
  if (peer && !folders.length) {
    return `To start a session on ${peer}, ask its owner to share a folder linked to a repository with this agent: the lead reads it there.`;
  }
  if (!folders.length) return DEVELOP_NO_REPO;
  return "";
}

/** Why a session can't start when this agent shares no folder linked to a repository; the pane
 * then links to Settings › GitHub and the tracker. */
const DEVELOP_NO_REPO = "To start a session, link a repository to a folder this agent shares (Settings › GitHub and the tracker › Link repo): a lead reads its code.";

/** A session in a line: who leads it and what it reads. */
function developSessionWords(session) {
  return [
    `${session.peer ? `On ${session.peer}` : "This agent"} · ${providerLabel(session.provider)}`,
    session.model ?? "its default model",
    session.effort ? `${session.effort} reasoning` : null,
    `reads ${session.folder}`,
    session.project ? `project ${session.project}` : null,
  ].filter(Boolean).join(" · ");
}

/** What the open session's follow-through does now, in plain words. */
function developFollowWords(session) {
  const follow = session?.follow;
  if (!follow) return "";
  if (follow.paused) return "Paused: what happens to what this session made doesn't wake the lead.";
  const count = (n, one) => `${n} ${one}${n === 1 ? "" : "s"}`;
  const followed = [follow.plans ? count(follow.plans, "plan") : null, follow.issues ? count(follow.issues, "issue") : null]
    .filter(Boolean);
  const words = [followed.length
    ? `Following ${followed.join(" and ")}.`
    : "Nothing to follow yet: the plans it runs and the issues it files are followed."];
  if (follow.pending) {
    const when = session.waiting ? "once you answer its request"
      : session.turn ? "after its current turn"
        : follow.wake_ms ? `at ${stamp(follow.wake_ms)}` : "soon";
    words.push(`${count(follow.pending, "event")} wait${follow.pending === 1 ? "s" : ""}: the lead wakes with them ${when}`
      + `${follow.held ? " (it woke 12 times in the last hour)" : ""}.`);
  }
  return words.join(" ");
}

/** A message's key in the feed: the same message keeps it as the session grows (or drops its
 * oldest messages). */
function developKeys(messages) {
  const seen = new Map();
  return messages.map((m) => {
    const base = `${m.role}:${m.at_ms}:${m.approval?.id ?? m.answers ?? ""}`;
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    return n === 1 ? base : `${base}:${n}`;
  });
}

// ---------- loading ----------

/** Loads the sessions, the budgets and the open session (at first, the latest one). */
async function loadDevelop() {
  const seq = ++developState.seq;
  developState.peersKey = developPeersKey();
  try {
    const [list, settings] = await Promise.all([api("/api/develop/sessions"), api("/api/develop/settings")]);
    const wanted = developState.chosen ? developState.open?.id : list.sessions[0]?.id;
    const listed = wanted && list.sessions.some((s) => s.id === wanted);
    const open = listed ? await api(`/api/develop/sessions/${encodeURIComponent(wanted)}`) : null;
    if (seq !== developState.seq) return;
    developState.sessions = list.sessions;
    developState.limits = list.limits;
    developState.peers = list.peers ?? [];
    developState.settings = settings;
    developState.chosen = true;
    developState.open = open;
    renderDevelop();
  } catch (err) {
    if (seq === developState.seq && !authLost) $("#develop-error").textContent = err.message;
  }
}

/** Opens session `id`, or a new one (null). */
async function developOpen(id) {
  const seq = ++developState.seq;
  developState.chosen = true;
  $("#develop-error").textContent = "";
  if (!id) {
    developState.open = null;
    renderDevelop();
    return;
  }
  try {
    const open = await api(`/api/develop/sessions/${encodeURIComponent(id)}`);
    if (seq !== developState.seq) return;
    developState.open = open;
    renderDevelop();
  } catch (err) {
    if (seq === developState.seq) $("#develop-error").textContent = err.message;
  }
}

/** Shows `session` (as the agent answered with it) as the open session. */
function developShow(session) {
  developState.seq++;
  developState.chosen = true;
  developState.open = session;
  const i = developState.sessions.findIndex((s) => s.id === session.id);
  const summary = { ...session, messages: session.messages.length, waiting: Boolean(session.waiting), running: Boolean(session.turn) };
  if (i < 0) developState.sessions.unshift(summary);
  else developState.sessions[i] = summary;
  renderDevelop();
}

/** A live update: a session changed (a message, a turn's start or end, an answer), a turn's
 * status moved on, a session was deleted, or the budgets changed. */
function onDevelopEvent(msg) {
  if (msg.waiting) {
    loadDevelopAfter();
    return;
  }
  if (msg.turn) {
    if (developState.open?.id === msg.session && !msg.deleted) {
      developState.open.turn = msg.turn;
      renderDevelopTurn();
    }
    return;
  }
  loadDevelop();
}

// ---------- drawing ----------

function renderDevelop() {
  renderDevelopSessions();
  renderDevelopLead();
  renderDevelopFollow();
  renderDevelopMade();
  renderDevelopTurn();
  renderDevelopUsage();
  renderDevelopFeed();
  if (typeof updateComposer === "function") updateComposer();
}

function developSetText(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

function renderDevelopSessions() {
  const select = $("#develop-session");
  const open = developState.open;
  const option = (s) => el("option", { value: s.id },
    `${s.title || "Untitled"} · ${stamp(s.updated_ms)}${s.waiting ? " · needs your approval" : s.running ? " · answering" : ""}`);
  const latest = [...developState.sessions].sort((a, b) => b.updated_ms - a.updated_ms);
  select.replaceChildren(el("option", { value: "" }, "New session"), ...latest.map(option));
  select.value = open?.id ?? "";
  $("#develop-delete").hidden = !open;
  $("#develop-waiting").hidden = !developState.sessions.some((s) => s.waiting);
}

/** The new session's lead (provider, model, reasoning, folder), or the open session's line. */
function renderDevelopLead() {
  const session = developState.open;
  $("#develop-lead").hidden = Boolean(session);
  const summary = $("#develop-summary");
  summary.hidden = !session;
  if (session) {
    developSetText(summary, developSessionWords(session));
  } else {
    const where = $("#develop-where");
    const lead = developLead({
      provider: $("#develop-provider").value, where: where.value, local: state.me?.providers,
      peers: developState.peers ?? [], known: state.peers, repos: github?.repos,
      trackerRepo: tracker?.linked ? tracker.tracker?.repo : null,
    });
    developState.lead = lead;
    developSetText($("#develop-lead-hint"), lead.peer ? developHintOn(lead.peer) : DEVELOP_HINT_HERE);
    const agent = developAgents(lead.where)[0];
    const key = JSON.stringify([lead, state.me?.model_lists?.listing ?? [], agent?.models?.[lead.provider] ?? null,
      agent?.offers?.[lead.provider] ?? null]);
    if (key !== developState.leadKey) {
      developState.leadKey = key;
      const sel = $("#develop-provider");
      sel.replaceChildren(...lead.providers.map((p) => el("option", { value: p.value, disabled: !p.usable, title: p.why || undefined },
        p.usable ? providerLabel(p.value) : `${providerLabel(p.value)} (${p.why})`)));
      sel.value = lead.provider;
      sel.disabled = !lead.provider;
      where.replaceChildren(...lead.targets.map((t) => el("option", { value: t.value }, t.text)));
      where.value = lead.where;
      where.disabled = !lead.targets.length;
      const folder = $("#develop-folder");
      const was = folder.value;
      folder.replaceChildren(...lead.folders.map((f) => el("option", { value: f.name }, `${f.name} (${f.slug})`)));
      folder.value = lead.folders.some((f) => f.name === was) ? was : lead.preferred;
      folder.disabled = !lead.folders.length;
      developRenderModels();
    }
    developRenderProjects();
  }
  const mode = session?.mode ?? developState.newMode;
  for (const radio of document.querySelectorAll('input[name="develop-mode"]')) radio.checked = radio.value === mode;
  developSetText($("#develop-mode-now"), session
    ? `This session ${mode === "on_its_own" ? "acts on its own" : "asks you first"}; a change applies from the lead's next turn.`
    : "");
}

/** The agent a lead runs on, as the page knows it, to list its models: this agent ("local")
 * or a peer, by name; none when it runs nowhere. */
function developAgents(where) {
  if (where === "local") return state.me ? [state.me] : [];
  return (state.peers ?? []).filter((p) => where && p.name === where);
}

/** The new session's Project (#1158): the profile's projects, shown once it has one. */
function developRenderProjects() {
  const select = $("#develop-project");
  if (!select) return;
  const projects = state.projects ?? [];
  const key = JSON.stringify(projects.map((p) => [p.name, p.repos.map((r) => r.repo)]));
  if (key === developState.projectKey) return;
  developState.projectKey = key;
  const was = select.value;
  select.replaceChildren(el("option", { value: "" }, "None"),
    ...projects.map((p) => el("option", { value: p.name }, `${p.name} (${p.repos.map((r) => r.repo).join(", ")})`)));
  select.value = projects.some((p) => p.name === was) ? was : "";
  $("#develop-project-field").hidden = !projects.length;
  $("#develop-project-hint").hidden = !projects.length;
}

/** A project chosen for the new session: the lead reads a folder linked to one of its
 * repositories, the first in the order their changes land, unless it reads one already. */
function developPickProject() {
  const project = (state.projects ?? []).find((p) => p.name === $("#develop-project").value);
  const folders = developState.lead?.folders ?? [];
  if (!project || !folders.length) return;
  const repos = project.repos.map((r) => r.repo.toLowerCase());
  const linked = (f) => repos.includes(f.slug.toLowerCase());
  const folder = $("#develop-folder");
  if (folders.some((f) => f.name === folder.value && linked(f))) return;
  const first = repos.map((repo) => folders.find((f) => f.slug.toLowerCase() === repo)).find(Boolean);
  if (first) folder.value = first.name;
}

/** Develop on project `name` (its card in Settings): leaves Settings for a new session on the
 * Develop tab with the project chosen, and a folder linked to it. */
function developOnProject(name) {
  if (typeof settingsRoute === "function" && settingsRoute(location.hash).open) {
    location.hash = "";
    if (typeof settingsApply === "function") settingsApply(location.hash, false);
  }
  document.querySelector('[data-mode="develop"]')?.click();
  developOpen(null);
  developRenderProjects();
  const select = $("#develop-project");
  if (!select || !(state.projects ?? []).some((p) => p.name === name)) return;
  select.value = name;
  developPickProject();
  select.focus();
}

function developRenderModels() {
  const provider = $("#develop-provider").value;
  const where = $("#develop-where").value;
  // As Run task lists them for where it runs: on this agent, also a model named outside its
  // offers, and the offers still being listed.
  const local = where === "local";
  developState.picker?.render(developAgents(where), provider, local,
    local && Boolean(state.me?.model_lists?.listing?.includes(provider)));
}

/** The open session's follow-through: what it follows and when the lead wakes, and Pause. */
function renderDevelopFollow() {
  const session = developState.open;
  $("#develop-follow").hidden = !session?.follow;
  if (!session?.follow) return;
  const toggle = $("#develop-follow-toggle");
  const busy = developState.following;
  developSetText(toggle, busy === "pausing" ? "Pausing…" : busy === "resuming" ? "Resuming…"
    : session.follow.paused ? "Resume follow-through" : "Pause follow-through");
  toggle.disabled = Boolean(busy);
  developSetText($("#develop-follow-now"), developFollowWords(session));
}

/** Chips for the issues the session filed (to GitHub, with their state) and the plans it ran
 * (to their card in Tasks, with their status). */
function renderDevelopMade() {
  const made = developMade(developState.open?.messages);
  const box = $("#develop-made");
  box.hidden = !made.issues.length && !made.plans.length;
  const issues = made.issues.map((issue) => {
    const key = `${issue.repo ?? ""}#${issue.number}`;
    if (!developState.issues.has(key) && issue.repo) developIssueState(issue.repo, issue.number);
    const open = developState.issues.get(key);
    const words = open === true ? "open" : open === false ? "closed" : "";
    const label = `Issue #${issue.number}${issue.title ? `, ${issue.title}` : ""}, on GitHub`;
    return el("li", { class: "develop-chip" },
      issue.url ? externalLink(issue.url, `#${issue.number}`, label) : el("span", { text: `#${issue.number}` }),
      issue.title ? el("span", { class: "develop-chip-title", text: issue.title }) : null,
      words ? el("span", { class: `badge ${open ? "ok" : "neutral"}`, text: words }) : null);
  });
  const plans = made.plans.map(({ plan }) => {
    const status = developPlanStatus(plan, state.tasks);
    const gone = status === "gone";
    return el("li", { class: "develop-chip" },
      gone ? el("span", { text: `Plan ${plan}` }) : el("button", {
        type: "button", class: "btn link", "aria-label": `Show plan ${plan} in Tasks`,
        onclick: () => developShowPlan(plan),
      }, `Plan ${plan}`),
      el("span", { class: `status ${gone ? "skipped" : status}`, text: gone ? "cleared from Tasks" : STATUS_TEXT[status] ?? status }));
  });
  $("#develop-made-list").replaceChildren(...issues, ...plans);
}

/** Asks GitHub (through the tracker) whether issue `number` is open, once a page. */
async function developIssueState(repo, number) {
  const key = `${repo}#${number}`;
  developState.issues.set(key, null);
  try {
    const res = await api(`/api/tracker/issues/${number}?repo=${encodeURIComponent(repo)}`);
    if (!res.issue) return;
    developState.issues.set(key, Boolean(res.issue.open));
    renderDevelopMade();
  } catch {
    // Its state stays unsaid.
  }
}

function developShowPlan(plan) {
  const card = document.getElementById(`plan-${plan}`);
  if (!card) {
    toast(`Plan ${plan} isn't in Tasks any more`, "error");
    return;
  }
  card.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  card.focus();
}

/** The running turn: what the lead does now (polite, said once per change), since when, its
 * activity and Cancel turn. */
function renderDevelopTurn() {
  const turn = developState.open?.turn;
  developSetText($("#develop-turn-status"), turn ? `Lead: ${turn.status}` : "");
  developSetText($("#develop-turn-since"), turn ? `since ${stamp(turn.started_ms)}` : "");
  $("#develop-turn-spinner").hidden = !turn;
  const cancel = $("#develop-cancel");
  cancel.hidden = !turn;
  cancel.disabled = developState.cancelling;
  developSetText(cancel, developState.cancelling ? "Cancelling…" : "Cancel turn");
  $("#develop-turn-activity").replaceChildren(...(turn?.activity ? taskActivityNode(turn.activity) : []));
}

/** What the session's turns used, and the lead's budgets. */
function renderDevelopUsage() {
  const used = usageText(developState.open?.usage);
  const s = developState.settings;
  const budget = s?.settings
    ? `Turns today: ${s.turns_today} of ${s.settings.turns_per_day} · each turn at most ${s.settings.tool_calls} tool calls and ${s.settings.turn_minutes} minutes`
    : "";
  developSetText($("#develop-usage"), [used ? `This session used ${used}` : "", budget].filter(Boolean).join(" · "));
}

/** The conversation, drawn again only where it changed: a new message is added (and said by
 * the screen reader, the feed being a log); a changed one is replaced in its place. */
function renderDevelopFeed() {
  const feed = $("#develop-feed");
  const session = developState.open;
  const messages = session?.messages ?? [];
  if (developState.drawnSession !== (session?.id ?? null)) {
    developState.drawnSession = session?.id ?? null;
    developState.drawn.clear();
    feed.replaceChildren();
  }
  if (!messages.length) {
    developState.drawn.clear();
    feed.replaceChildren(el("div", { class: "feed-empty" },
      el("h2", { text: session ? "No messages yet" : "A new lead session" }),
      el("p", { text: "Ask about the code, a pull request or the board, or say what to build: the lead reads the repository and your board, answers, and files issues and runs plans, asking you first unless you let it act on its own." })));
    return;
  }
  const nearEnd = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 80;
  const keys = developKeys(messages);
  const wanted = new Set(keys);
  for (const child of [...feed.children]) {
    const key = child.getAttribute("data-key");
    if (!key || !wanted.has(key)) {
      child.remove();
      developState.drawn.delete(key);
    }
  }
  const nodes = new Map([...feed.children].map((c) => [c.getAttribute("data-key"), c]));
  let added = false;
  messages.forEach((m, i) => {
    const waiting = session.waiting?.id && m.approval?.id === session.waiting.id;
    const drawnFrom = `${JSON.stringify(m)}|${waiting ? "waiting" : ""}`;
    const node = nodes.get(keys[i]);
    if (node && developState.drawn.get(keys[i]) === drawnFrom) return;
    const fresh = developMessageNode(m, session);
    fresh.setAttribute("data-key", keys[i]);
    developState.drawn.set(keys[i], drawnFrom);
    if (node) node.replaceWith(fresh);
    else {
      feed.append(fresh);
      added = true;
    }
  });
  if (added && nearEnd) feed.scrollTop = feed.scrollHeight;
}

function developMessageNode(m, session) {
  if (m.role === "event") return developEventNode(m);
  const mine = m.role === "owner";
  const meta = el("div", { class: "meta" }, mine ? "You" : "Lead", " · ", el("time", { text: stamp(m.at_ms) }),
    m.model ? ` · ${m.model}` : null, m.usage ? ` · ${usageText(m.usage)}` : null);
  return el("div", { class: `msg develop-msg${mine ? " self" : ""}` },
    el("div", { class: "msg-body" },
      meta,
      m.ended ? el("span", { class: "badge danger", text: DEVELOP_ENDED[m.ended] ?? m.ended }) : null,
      el("div", { class: "bubble" }, markdownShown.chat(m.text ?? "", chatRefs())),
      m.tools?.length ? developToolsNode(m) : null,
      m.approval ? developApprovalNode(m.approval, session) : null));
}

/** What happened to what the session made, which woke the lead: each event with its kind. */
function developEventNode(m) {
  const lines = (m.text ?? "").split("\n").filter(Boolean).map((line) => line.replace(/^- /, ""));
  const leftOut = lines.at(-1)?.match(/^\(\d+ earlier events? (?:was|were) left out\)$/) ? lines.at(-1) : null;
  const events = m.events?.length
    ? [...m.events.map((e) => el("li", {}, el("span", { class: "develop-event-kind", text: DEVELOP_EVENTS[e.kind] ?? e.kind }),
      ": ", e.text)), leftOut ? el("li", { class: "muted", text: leftOut }) : null]
    : lines.map((line) => el("li", { text: line }));
  return el("div", { class: "msg develop-msg develop-event" },
    el("div", { class: "msg-body" },
      el("div", { class: "meta" }, "What happened · ", el("time", { text: stamp(m.at_ms) })),
      el("ul", { class: "develop-events", "aria-label": "What happened to what this session made" }, ...events)));
}

/** The lead tools a turn called (or, on the owner's answer, the change made), folded. */
function developToolsNode(m) {
  const label = m.answers ? "What was done" : `${m.tools.length} tool call${m.tools.length === 1 ? "" : "s"}`;
  return el("details", { class: "develop-tools" },
    el("summary", { text: label }),
    el("ol", {}, ...m.tools.map((call) => el("li", {},
      el("span", { class: "mono", text: call.name }),
      call.error ? el("span", { class: "badge danger", text: "failed" }) : null,
      Object.keys(call.arguments ?? {}).length
        ? el("pre", { class: "develop-args mono", text: JSON.stringify(call.arguments, null, 2) }) : null,
      el("pre", { class: "develop-result mono", text: call.result ?? "" })))));
}

/** What a release tool's request holds: its facts, its notes or live checks, and that it
 * always asks, even in a session that acts on its own. */
function developReleaseNodes(tool, args, waiting, head, id) {
  const nodes = [];
  const repo = args.repo || "The tracker's repository";
  const facts = (...pairs) => el("dl", { class: "develop-facts" },
    ...pairs.filter(([, value]) => value).map(([term, value]) => [el("dt", { text: term }), el("dd", { text: value })]));
  if (tool === "release_notes") {
    nodes.push(facts(["Repository", repo], ["Since", args.since || "The latest published release"],
      ["Saved as knowledge", args.topic || "release-changes"]));
  } else if (tool === "release_bump") {
    nodes.push(facts(["On", `@${args.peer ?? ""}:${args.folder ?? ""}`], ["Signed off by", args.approver || "You"],
      ["Build check", args.build || "build"], ["Changes from knowledge", args.list || "release-changes"]));
    nodes.push(el("p", { class: "small", text: "The release playbook's plan: the peer writes the notes and chooses the version, you sign them off, then it opens the version bump's pull request, merged once its CI is green." }));
  } else if (tool === "release_publish") {
    nodes.push(facts(["Repository", repo], ["Version", args.version ?? ""],
      ["Tags", args.sha ? `Commit ${args.sha}` : "The default branch's head"]));
    nodes.push(el("p", { class: "small", text: "Nothing is tagged if the tag exists or main's CI isn't green. Then it waits for the release workflow, checks every asset against SHA256SUMS and publishes these notes as the latest release." }));
    nodes.push(el("div", { class: "develop-issue-body", role: "region", "aria-label": "The release notes" }, markdownShown.note(args.notes ?? "")));
  } else if (tool === "upgrade_peers") {
    const peers = Array.isArray(args.peers) ? args.peers.map(String) : [];
    nodes.push(facts(["Upgrade to", args.version ? `v${String(args.version).replace(/^v/, "")}` : ""],
      ["Peers", peers.join(", ")]));
    nodes.push(el("p", { class: "small", text: "Each peer runs proofkin --upgrade. The live checks below wait under Tasks › Waiting to start until every peer runs the release; their run's evidence is the release's proof." }));
    nodes.push(el("pre", { class: "develop-plan mono", "aria-label": "The live checks", tabindex: "0", text: args.checks ?? "" }));
    if (waiting) {
      const box = el("div", { class: "plan-problems", id: `${head}-check`, role: "status" });
      developCheckNode(id, args.checks ?? "", box);
      nodes.push(box);
    }
  }
  nodes.push(el("p", { class: "muted small", text: "A release tool always asks you first, even in a session that acts on its own." }));
  return nodes;
}

/** A change the lead asks for: what it is, then Approve, Reject (with a note) and, for a
 * plan, Edit; once answered, what was decided. */
function developApprovalNode(approval, session) {
  const id = approval.id;
  const head = `develop-approval-${id}`;
  const waiting = approval.state === "waiting" && session.waiting?.id === id;
  const args = approval.arguments ?? {};
  const what = [];
  if (approval.tool === "file_issue") {
    what.push(el("dl", { class: "develop-facts" },
      el("dt", { text: "Title" }), el("dd", { text: args.title ?? "" }),
      el("dt", { text: "Kind" }), el("dd", { text: args.kind ?? "" }),
      args.parent != null ? [el("dt", { text: "Parent" }), el("dd", { text: `#${args.parent}` })] : null,
      args.labels?.length ? [el("dt", { text: "Labels" }), el("dd", { text: args.labels.join(", ") })] : null));
    what.push(el("div", { class: "develop-issue-body" }, markdownShown.note(args.body ?? "")));
  } else if (approval.tool === "run_plan") {
    what.push(el("pre", { class: "develop-plan mono", "aria-label": "The plan", tabindex: "0", text: args.plan ?? "" }));
    if (waiting) {
      const box = el("div", { class: "plan-problems", id: `${head}-check`, role: "status" });
      developCheckNode(id, args.plan ?? "", box);
      what.push(box);
    }
  } else if (approval.tool === "cancel_task") {
    what.push(el("p", {}, `Cancel task ${args.task_id}`,
      document.querySelector(`[data-task="${args.task_id}"]`)
        ? [" · ", el("button", { type: "button", class: "btn link", onclick: () => showStep(args.task_id) }, "Show it in Tasks")] : null));
  } else if (approval.tool === "run_plan_after") {
    what.push(el("p", { text: developAfterWords(args) }));
    what.push(el("pre", { class: "develop-plan mono", "aria-label": "The plan", tabindex: "0", text: args.plan ?? "" }));
    if (waiting) {
      const box = el("div", { class: "plan-problems", id: `${head}-check`, role: "status" });
      developCheckNode(id, args.plan ?? "", box);
      what.push(box);
    }
  } else if (approval.tool === "resume_run") {
    const steps = Object.entries(args.steps ?? {});
    what.push(el("p", { text: `Resume run ${args.run ?? ""}, as Resume… does: a new plan of its unfinished steps.` }));
    if (steps.length) {
      what.push(el("ul", { class: "develop-resume-steps", "aria-label": "How each step goes on" }, ...steps.map(([step, go]) => el("li", {},
        el("strong", { class: "mono", text: step }), `: ${developResumeWords(go)}`))));
    }
    if (args.note) what.push(el("p", { class: "small" }, el("strong", { text: "Its note for the work sent back: " }), args.note));
  } else if (approval.tool === "cancel_retry") {
    what.push(el("p", { text: `Cancel the automatic resume of run ${args.run ?? ""}: it won't be resumed on its own.` }));
  } else if (approval.tool === "review_pull_request") {
    const where = `${args.repo ? args.repo : ""}#${args.number ?? ""}`;
    const comments = Array.isArray(args.comments) ? args.comments : [];
    what.push(el("dl", { class: "develop-facts" },
      el("dt", { text: "Pull request" }), el("dd", { text: where }),
      el("dt", { text: "Review" }), el("dd", { text: args.event === "request_changes" ? "Request changes" : "Comment" }),
      el("dt", { text: "On lines" }), el("dd", { text: `${comments.length} comment${comments.length === 1 ? "" : "s"}` })));
    if (args.body) what.push(el("div", { class: "develop-issue-body" }, markdownShown.note(args.body)));
    if (comments.length) {
      what.push(el("ol", { class: "develop-review-comments", "aria-label": "Comments on lines" }, ...comments.map((c) => el("li", {},
        el("span", { class: "mono", text: `${c?.path ?? ""}:${c?.start_line ? `${c.start_line}-` : ""}${c?.line ?? ""}` }),
        el("div", { class: "develop-issue-body" }, markdownShown.note(c?.body ?? ""))))));
    }
    what.push(el("p", { class: "muted small", text: "Posted through this profile's GitHub account. A lead never approves or merges a pull request." }));
  } else if (DEVELOP_RELEASE_TOOLS.has(approval.tool)) {
    what.push(...developReleaseNodes(approval.tool, args, waiting, head, id));
  }
  if (approval.why) what.push(el("p", { class: "muted small", text: approval.why }));
  const card = el("div", { class: `develop-approval ${approval.state}`, role: "group", "aria-labelledby": `${head}-h` },
    el("h3", { id: `${head}-h`, tabindex: "-1" },
      waiting ? "Waiting for your approval: " : approval.state === "approved" ? "Approved: " : "Rejected: ",
      DEVELOP_TOOLS[approval.tool] ?? approval.tool),
    ...what);
  if (!waiting) {
    if (approval.state === "waiting") {
      card.append(el("p", { class: "muted small", text: "No longer asked: the lead moved on." }));
      return card;
    }
    card.append(el("p", { class: "small" },
      approval.state === "approved" ? "You approved it" : "You rejected it",
      approval.decided_ms ? [" · ", el("time", { text: stamp(approval.decided_ms) })] : null));
    if (approval.note) card.append(el("p", { class: "small" }, el("strong", { text: "Your note: " }), approval.note));
    if (approval.outcome) card.append(el("p", { class: "muted small", text: approval.outcome }));
    return card;
  }
  const error = el("p", { class: "form-error", id: `${head}-error`, role: "alert" });
  const approve = el("button", { type: "button", class: "btn small primary", "aria-describedby": `${head}-h` }, "Approve");
  const reject = el("button", { type: "button", class: "btn small", "aria-expanded": "false", "aria-controls": `${head}-reject` }, "Reject…");
  const edit = approval.tool === "run_plan"
    ? el("button", { type: "button", class: "btn small", "aria-haspopup": "dialog" }, "Edit plan") : null;
  const note = el("textarea", { id: `${head}-note`, rows: "2", "aria-describedby": `${head}-note-hint` });
  const cancelReject = el("button", { type: "button", class: "btn small" }, "Cancel");
  const sendReject = el("button", { type: "button", class: "btn small primary" }, "Reject");
  const rejectForm = el("div", { class: "develop-reject", id: `${head}-reject`, hidden: true },
    el("label", { for: `${head}-note` }, "Note for the lead (optional)"),
    note,
    el("p", { class: "muted small", id: `${head}-note-hint`, text: "It goes to the lead as its next message: say what to change, or why not." }),
    el("div", { class: "develop-actions" }, cancelReject, sendReject));
  const buttons = [approve, reject, edit, cancelReject, sendReject].filter(Boolean);
  const parts = { error, approve, sendReject, buttons };
  approve.addEventListener("click", () => developDecide(approval, true, "", parts));
  reject.addEventListener("click", () => {
    rejectForm.hidden = false;
    reject.setAttribute("aria-expanded", "true");
    note.focus();
  });
  cancelReject.addEventListener("click", () => {
    rejectForm.hidden = true;
    reject.setAttribute("aria-expanded", "false");
    reject.focus();
  });
  sendReject.addEventListener("click", () => developDecide(approval, false, note.value.trim(), parts));
  edit?.addEventListener("click", () => developEdit(approval, edit));
  card.append(rejectForm, error, el("div", { class: "develop-actions" }, reject, edit, approve));
  return card;
}

/** Shows a plan request's check (Run plan's own) in `box`: asked once per request. */
async function developCheckNode(id, plan, box) {
  const draw = (checked) => {
    if (checked.error) {
      box.replaceChildren(el("p", { class: "bad", text: `Couldn't check the plan: ${checked.error}` }));
    } else if (!checked.problems?.length) {
      box.replaceChildren(el("p", { class: "ok", text: "✓ Its check found no problems." }));
    } else {
      box.replaceChildren(
        el("p", { class: checked.ok ? "warn" : "bad", text: checked.ok ? "Its check found warnings:" : "Its check found errors: it can't run as it is." }),
        el("ul", {}, ...checked.problems.map((p) => el("li", { class: p.error ? "bad" : "warn" },
          el("strong", { text: `${p.error ? "Error" : "Warning"}${p.step ? ` (step ${p.step})` : ""}: ` }), p.message))));
    }
  };
  const known = developState.checks.get(id);
  if (known) {
    draw(known);
    return;
  }
  box.replaceChildren(el("p", { class: "muted", text: "Checking the plan…" }));
  let checked;
  try {
    checked = await api("/api/plans/check", { method: "POST", body: JSON.stringify({ text: plan }) });
  } catch (err) {
    checked = { error: err.message };
  }
  developState.checks.set(id, checked);
  draw(checked);
}

// ---------- doing ----------

/** Sends the owner's message: to the open session, or to a new one with the lead chosen. */
async function developSend(text) {
  $("#develop-error").textContent = "";
  let session = developState.open;
  if (!session) {
    const where = $("#develop-where").value;
    const project = $("#develop-project")?.value;
    session = await api("/api/develop/sessions", {
      method: "POST",
      body: JSON.stringify({
        ...(where && where !== "local" ? { peer: where } : {}),
        folder: $("#develop-folder").value,
        provider: $("#develop-provider").value,
        ...developState.picker.selected(),
        mode: developState.newMode,
        ...(project ? { project } : {}),
      }),
    });
    developShow(session);
  }
  const view = await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/messages`, {
    method: "POST", body: JSON.stringify({ text }),
  });
  developShow(view);
}

/** Answers the lead's request: approves it (the change is made now) or rejects it, with the
 * owner's note. The answer is the lead's next turn. */
async function developDecide(approval, approve, note, { error, approve: approveButton, sendReject, buttons }) {
  if (developState.deciding) return;
  developState.deciding = approval.id;
  error.textContent = "";
  for (const b of buttons) b.disabled = true;
  const pressed = approve ? approveButton : sendReject;
  pressed.textContent = approve ? "Approving…" : "Rejecting…";
  try {
    const res = await api(`/api/develop/approvals/${encodeURIComponent(approval.id)}`, {
      method: "POST", body: JSON.stringify(approve ? { approve: true } : { approve: false, ...(note ? { note } : {}) }),
    });
    developState.deciding = null;
    toast(approve ? "Approved: the lead is told what came of it" : "Rejected: the lead is told, with your note");
    developShow(res.session);
    if (res.next_turn) $("#develop-error").textContent = `The lead couldn't answer: ${res.next_turn}`;
    $("#develop-input").focus();
  } catch (err) {
    developState.deciding = null;
    error.textContent = err.message;
    for (const b of buttons) b.disabled = false;
    pressed.textContent = approve ? "Approve" : "Reject";
    pressed.focus();
  }
}

/** Opens a plan the lead asks to run in the plan editor: running it from there approves the
 * request, with the owner's changes. */
function developEdit(approval, opener) {
  const composer = $("#composer-input");
  developState.editing = { id: approval.id, session: developState.open?.id, saved: composer.value, opener };
  composer.value = approval.arguments?.plan ?? "";
  openPlanEditor();
  $("#plan-editor-develop").hidden = false;
  $("#plan-editor-develop-error").textContent = "";
  $("#plan-editor-run").textContent = "Approve and run plan";
  $("#plan-editor-schedule").hidden = true;
}

/** The plan editor's Run while it edits a lead's plan: runs the edited plan, which approves
 * the request. An error shows in the editor, with the plan as it is. */
async function developRunEdited() {
  const editing = developState.editing;
  if (!editing || editing.running) return;
  const run = $("#plan-editor-run");
  const error = $("#plan-editor-develop-error");
  error.textContent = "";
  editing.running = true;
  run.disabled = true;
  run.textContent = "Running…";
  try {
    const res = await api("/api/plans", {
      method: "POST", body: JSON.stringify({ text: $("#plan-editor-text").value, develop_approval: editing.id }),
    });
    editing.done = true;
    $("#plan-editor").close();
    const n = Object.keys(res.steps ?? {}).length;
    toast(`Plan ${res.plan} started: ${n} step${n === 1 ? "" : "s"}. The lead's request is approved.`);
    if (res.develop) await developOpen(res.develop);
    // Its card is answered: on to the lead's next reply.
    $("#develop-input").focus();
  } catch (err) {
    error.textContent = err.message;
    run.textContent = "Approve and run plan";
  } finally {
    editing.running = false;
    run.disabled = false;
  }
}

/** The plan editor closed (run or not): the composer gets its own text back, and the editor
 * its own Run. */
function developEditorClosed() {
  const editing = developState.editing;
  if (!editing) return;
  developState.editing = null;
  $("#composer-input").value = editing.saved;
  $("#plan-editor-develop").hidden = true;
  $("#plan-editor-run").textContent = "Run plan";
  $("#plan-editor-schedule").hidden = false;
  if (typeof renderPlanExplain === "function") renderPlanExplain();
  const back = editing.opener?.isConnected ? editing.opener : $("#develop-input");
  back.focus();
}

async function developCancel() {
  const session = developState.open;
  if (!session?.turn || developState.cancelling) return;
  developState.cancelling = true;
  renderDevelopTurn();
  try {
    developShow(await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/cancel`, { method: "POST" }));
    $("#develop-input").focus();
  } catch (err) {
    $("#develop-error").textContent = err.message;
  } finally {
    developState.cancelling = false;
    renderDevelopTurn();
  }
}

async function developDelete() {
  const session = developState.open;
  if (!session) return;
  if (!(await confirmDialog({
    title: "Delete this session?",
    body: `“${session.title || "Untitled"}” and its conversation are deleted from this agent, and a turn it runs stops. The issues it filed and the plans it ran stay.`,
    confirm: "Delete session",
    danger: true,
  }))) return;
  try {
    await api(`/api/develop/sessions/${encodeURIComponent(session.id)}`, { method: "DELETE" });
    developState.sessions = developState.sessions.filter((s) => s.id !== session.id);
    await developOpen(null);
    toast("Session deleted");
    $("#develop-session").focus();
  } catch (err) {
    $("#develop-error").textContent = err.message;
  }
}

/** Ask me first or Act on its own: for the new session, or saved at once for the open one. */
async function developSetMode(mode) {
  const session = developState.open;
  $("#develop-error").textContent = "";
  if (!session) {
    developState.newMode = mode;
    return;
  }
  try {
    developShow(await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/mode`, {
      method: "POST", body: JSON.stringify({ mode }),
    }));
  } catch (err) {
    $("#develop-error").textContent = err.message;
    renderDevelopLead();
  }
}

/** Pause follow-through (nothing that happens wakes the lead, and what waits is dropped) or
 * Resume it, saved at once for the open session. */
async function developToggleFollow() {
  const session = developState.open;
  if (!session?.follow || developState.following) return;
  const paused = !session.follow.paused;
  developState.following = paused ? "pausing" : "resuming";
  $("#develop-error").textContent = "";
  renderDevelopFollow();
  try {
    developShow(await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/follow`, {
      method: "POST", body: JSON.stringify({ paused }),
    }));
    toast(paused ? "Follow-through paused" : "Follow-through resumed");
  } catch (err) {
    $("#develop-error").textContent = err.message;
  } finally {
    developState.following = null;
    renderDevelopFollow();
  }
}

// ---------- plans waiting to start (Tasks) ----------

/** Loads the plans leads kept with run_plan_after: Tasks shows them under Waiting to start. */
async function loadDevelopAfter() {
  const seq = ++developState.waitingSeq;
  try {
    const { waiting } = await api("/api/develop/waiting");
    if (seq !== developState.waitingSeq) return;
    developState.waiting = waiting ?? [];
    renderDevelopAfter();
  } catch (err) {
    if (seq === developState.waitingSeq && !authLost) toast(err.message, "error");
  }
}

function renderDevelopAfter() {
  const waiting = developState.waiting;
  $("#develop-after").hidden = !waiting.length;
  $("#develop-after-count").textContent = waiting.length || "";
  $("#develop-after-list").replaceChildren(...waiting.map(developWaitingNode));
}

/** A kept plan: what it waits for, the session that kept it, the plan, and Cancel. */
function developWaitingNode(w) {
  const head = `develop-after-${w.id}`;
  const cancelling = developState.cancellingWaiting.has(w.id);
  const cancel = el("button", {
    type: "button", class: "btn small danger", id: `${head}-cancel`, disabled: cancelling,
    "aria-describedby": `${head}-h`, onclick: () => developCancelWaiting(w.id),
  }, cancelling ? "Cancelling…" : "Cancel");
  return el("li", { class: "task develop-waiting", id: head },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", id: `${head}-h`, text: `${w.live_checks ? "Live checks: run" : "Runs"} once ${w.waits_for}` }),
      el("span", { class: "status waiting", text: "Waiting" })),
    el("p", { class: "task-meta" },
      `${w.summary} · kept by the lead session “${w.session_title || "Untitled"}” · `,
      el("time", { text: stamp(w.created_ms) })),
    w.problem ? el("p", { class: w.live_checks ? "muted small" : "warn-text small", text: w.live_checks ? `Still ${w.problem}` : `Its last check failed: ${w.problem}` }) : null,
    el("details", {}, el("summary", { text: "The plan" }),
      el("pre", { class: "develop-plan mono", tabindex: "0", "aria-label": "The plan", text: w.plan ?? "" })),
    el("p", { class: "form-error", id: `${head}-error`, role: "alert", text: developState.waitingErrors.get(w.id) ?? "" }),
    el("div", { class: "task-actions" }, cancel));
}

/** Cancels a kept plan: it won't start, and its lead hears so. */
async function developCancelWaiting(id) {
  if (developState.cancellingWaiting.has(id)) return;
  developState.cancellingWaiting.add(id);
  developState.waitingErrors.delete(id);
  renderDevelopAfter();
  try {
    await api(`/api/develop/waiting/${encodeURIComponent(id)}`, { method: "DELETE" });
    developState.waiting = developState.waiting.filter((w) => w.id !== id);
    toast("The waiting plan is cancelled: it won't start");
  } catch (err) {
    developState.waitingErrors.set(id, err.message);
  } finally {
    developState.cancellingWaiting.delete(id);
    renderDevelopAfter();
  }
  // Focus stays on Cancel; once the plan is gone, it goes to the next one's, or to Tasks.
  const again = $(`#develop-after-${id}-cancel`);
  (again ?? $("#develop-after-list .task-actions button") ?? $("#tasks-h")).focus();
}

// ---------- the composer ----------

/** Shows the Develop pane, its conversation and its text box while the tab is chosen; returns
 * why Send can't send now ("" when it can). Called by app.js's updateComposer. */
function developComposer(developing) {
  $("#develop-pane").hidden = !developing;
  $("#develop-feed").hidden = !developing;
  $("#develop-label").hidden = !developing;
  const input = $("#develop-input");
  mdPreview.boxOf(input).hidden = !developing;
  input.readOnly = composerBusy;
  if (!developing) return "";
  // GitHub's linked folders, this agent's providers and the peers load on their own: the lead's
  // choices follow, and a change in the peers lists again those a lead may run on.
  if (!developState.open) {
    const peers = developPeersKey();
    if (developState.chosen && peers !== developState.peersKey) {
      developState.peersKey = peers;
      loadDevelop();
    }
    renderDevelopLead();
  }
  const why = developBlocked({ session: developState.open, ...(developState.lead ?? { folders: [], providers: [] }) });
  developSetText($("#develop-why"), why);
  const setup = $("#develop-setup");
  if (setup) setup.hidden = why !== DEVELOP_NO_REPO;
  return why;
}

/** What the page knows of its peers that may change where a lead may run. */
function developPeersKey() {
  return JSON.stringify((state.peers ?? []).map((p) =>
    [p.name, p.capabilities ?? [], (p.shares ?? []).map((s) => [s.name, s.repo ?? null])]));
}

/** The tab was chosen: draws it with what the page knows now, and loads it if it never did. */
function developShown() {
  developState.leadKey = "";
  renderDevelop();
  if (!developState.chosen) loadDevelop();
}

function initDevelop() {
  developState.picker = modelPicker("develop-");
  const input = $("#develop-input");
  mdPreview.attach(input, { name: "your message to the lead", shown: "chat", refs: chatRefs, mentions: true });
  input.hidden = false;
  mdPreview.boxOf(input).hidden = true;
  planSuggestions()?.on(input, true, CHAT_SUGGEST_SOURCES, { prose: true });
  input.addEventListener("keydown", (press) => {
    if (press.key === "Enter" && !press.isComposing && !press.shiftKey) submitComposer(press);
  });
  input.addEventListener("input", () => { $("#develop-error").textContent = ""; });
  $("#develop-session").addEventListener("change", (e) => developOpen(e.target.value || null));
  $("#develop-new").addEventListener("click", async () => {
    await developOpen(null);
    $("#develop-input").focus();
  });
  $("#develop-delete").addEventListener("click", developDelete);
  $("#develop-cancel").addEventListener("click", developCancel);
  $("#develop-follow-toggle").addEventListener("click", developToggleFollow);
  for (const id of ["#develop-provider", "#develop-where"]) {
    $(id).addEventListener("change", () => {
      renderDevelopLead();
      if (typeof updateComposer === "function") updateComposer();
    });
  }
  $("#develop-project")?.addEventListener("change", developPickProject);
  for (const radio of document.querySelectorAll('input[name="develop-mode"]')) {
    radio.addEventListener("change", () => (radio.checked ? developSetMode(radio.value) : null));
  }
  $("#plan-editor").addEventListener("close", developEditorClosed);
}
