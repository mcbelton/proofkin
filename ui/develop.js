// The composer's Develop tab (#968, #969): lead sessions on this agent. The owner talks to a
// lead, a model that reads a repository's code and the board through the lead tools, answers,
// and files issues, runs, resumes and keeps plans, cancels tasks and automatic resumes, and
// reviews pull requests; while its session asks first, each change waits for the owner's
// approval on a card in the conversation (Approve, Reject with a note, Edit a plan in the
// plan editor, whose Run approves it, or Edit a decision to remember or change, approved as
// the owner words it). A change to the owner's decisions (#1763) always asks, in their own
// words. Tasks shows the plans leads keep to run after an issue or a pull request, under
// Waiting to start, each with Cancel. The sessions are listed beside
// the conversation (above it when it is narrow): New session, each session's title (renamed
// in place), folder, last activity and whether its lead answers or waits for approval, with
// Pin, Archive or Restore, and Delete with an Undo; a search over titles and messages; and
// how the agent keeps sessions, archiving the least recently active. The conversation comes
// first: once a session has started, its lead settings fold into a line with Change, and the
// help text is under About.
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
  // Whether a lead runs on this agent, as the agent said (`here`; developHere), or null.
  here: null,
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
  // The open session whose settings the owner opened with Change (null: they fold into its
  // summary line).
  unfolded: null,
  // The lead settings the last session started with (developLastLead), for New session: each
  // until it is drawn, or the owner changes it; the model and reasoning (`pick`, with the
  // provider they were for) while their provider is chosen and the owner keeps them.
  want: null,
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
  // The session list: how the agent keeps sessions (`kept`), the archived sessions while
  // shown (null when not), a search's answer (null when none) and the latest search or
  // archive load (drops answers a later one overtook), a rename being edited, what runs for
  // each session (pin, unpin, archive, restore, delete), each session's error, and the
  // latest deletion, which can be undone.
  kept: null,
  shelf: null,
  shelfLoading: false,
  shelfSeq: 0,
  found: null,
  searching: false,
  searchSeq: 0,
  searchTimer: null,
  listError: "",
  renaming: null,
  busy: new Map(),
  errors: new Map(),
  undo: null,
  undoKey: "",
};

const DEVELOP_TOOLS = {
  file_issue: "File an issue", run_plan: "Run a plan", cancel_task: "Cancel a task",
  run_plan_after: "Run a plan after an issue or pull request", resume_run: "Resume a run",
  cancel_retry: "Cancel an automatic resume", review_pull_request: "Review a pull request",
  release_notes: "Save the release's changes", release_bump: "Run the release plan",
  release_publish: "Publish a release", upgrade_peers: "Upgrade peers, then run the live checks",
  remember: "Remember a decision of yours", update: "Change a decision of yours", forget: "Forget a decision of yours",
};
const DEVELOP_RELEASE_TOOLS = new Set(["release_notes", "release_bump", "release_publish", "upgrade_peers"]);
// The tools that change the owner's decisions, from their own words: they always ask first.
const DEVELOP_DECISION_TOOLS = new Set(["remember", "update", "forget"]);
const DEVELOP_ENDED = { failed: "Failed", cancelled: "Cancelled", timed_out: "Timed out" };
const DEVELOP_EVENTS = {
  pull_opened: "Pull request opened", ci_failed: "CI failed", ci_passed: "CI passed",
  round_finished: "Maintenance round finished", step_failed: "Step failed", step_timed_out: "Step timed out",
  step_cancelled: "Step cancelled", auto_resumed: "Resumed on its own", plan_done: "Plan ended", issue_closed: "Issue closed",
  plan_started: "Waiting plan started", plan_not_started: "Waiting plan not started",
  release_published: "Release published", release_not_published: "Release not published",
};
const DEVELOP_NO_CODEX = "a lead reads through the lead tools, which Codex tasks can't use here";
// How long a deletion can be undone when the agent doesn't say (it does: `undo_ms`).
const DEVELOP_UNDO_MS = 10 * 60 * 1000;
const DEVELOP_BUSY = {
  pin: "Pinning…", unpin: "Unpinning…", archive: "Archiving…", restore: "Restoring…", delete: "Deleting…",
};
const DEVELOP_HINT_HERE = "A folder this agent shares that is linked to a repository. The lead reads a fresh checkout of its default branch: it can't edit files, run commands, merge or release.";
const developHintOn = (peer) => `A folder ${peer} shares with this agent that is linked to a repository. The lead runs on ${peer} and reads its clone of the folder, read-only, as a task there does; its tool calls run on this agent, which asks you first as the session says and keeps the session's budgets.`;

// ---------- what the page shows, worked out ----------

/** When a plan kept with run_plan_after starts, from the lead's arguments. */
function developAfterWords(args) {
  const repo = args.repo ? args.repo : "";
  if (args.pull_request != null) return `Starts once pull request ${repo}#${args.pull_request} merges.`;
  return `Starts once issue ${repo}#${args.issue ?? ""} closes as completed.`;
}

/** How resume_run resumes a step: Resume…'s own choices, with the new timeout it may give a
 * step (#1629). */
function developResumeWords(go) {
  if (go?.how === "send_back") return "its result goes back to the model steps that made its work, then it runs again";
  const again = go?.on ? `run again on ${go.on}` : "run again where the plan put it";
  return go?.timeout ? `${again}, with timeout=${go.timeout}` : again;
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

/** Whether a lead runs on this agent (#1813), as the agent says in `here` of
 * GET /api/develop/sessions: `available`, with the `providers` it runs one with (Copilot and
 * Claude, those the profile is signed in to or this agent serves, whether or not it serves
 * tasks), else `why` and the command that signs the profile in (`sign_in`). Until the agent
 * says, as this agent's providers (`local`) say, with no why. */
function developHere(here, local) {
  if (here) return { ...here, providers: here.available ? here.providers ?? [] : [] };
  const providers = (local ?? []).filter((p) => p === "copilot" || p === "claude");
  return { available: providers.length > 0, providers };
}

/** Why a lead can't run on this agent, and the command that signs the profile in. */
function developSignInWords(here) {
  const why = here.why.charAt(0).toUpperCase() + here.why.slice(1);
  return here.sign_in ? `${why}. To sign it in to Copilot, run: ${here.sign_in}` : `${why}.`;
}

/** The lead's choices, as Run task lists them: the providers (those a lead runs with on this
 * agent, then the rest of this agent's, then those of the peers in `peers`, as the agent lists
 * those a lead may run on), the one chosen (`provider` if it may lead, else the first that
 * may); where it may run with it (`developTargets`), the one chosen (`where` if listed and
 * ready, else the first that is: never a peer paused or offline, nor this agent when the
 * profile isn't signed in); and the folders there, linked to a repository, the tracker's
 * first choice. `here`: whether a lead runs on this agent, as the agent said
 * (`developHere`); `local`: this agent's providers; `known`: the page's peers. */
function developLead({ provider, where, here, local, peers, known, repos, trackerRepo }) {
  const mine = developHere(here, local);
  const names = [...mine.providers];
  for (const name of local ?? []) if (!names.includes(name)) names.push(name);
  for (const p of peers ?? []) for (const name of p.providers ?? []) if (!names.includes(name)) names.push(name);
  const providers = developProviders(names);
  const chosen = providers.find((p) => p.usable && p.value === provider) ?? providers.find((p) => p.usable);
  const targets = developTargets(chosen?.value ?? "", mine, peers, known);
  const ready = targets.filter((t) => !t.disabled);
  const target = ready.find((t) => t.value === where) ?? ready[0];
  const peer = target && target.value !== "local" ? (peers ?? []).find((p) => p.name === target.value) : null;
  const linked = peer ? (peer.folders ?? []).map((f) => ({ name: f.name, slug: f.repo })) : repos;
  return {
    here: mine, providers, provider: chosen?.value ?? "", targets, where: target?.value ?? "", peer: peer?.name ?? null,
    ...developFolders(linked, trackerRepo),
  };
}

/** Where a lead with `provider` may run, as Run task's Run on lists it: first This agent, when
 * a lead runs on it with the provider (`here`, as `developHere` says it), or marked "not
 * signed in", with why and the sign-in command, and not to be chosen, when the agent said
 * the profile is signed in to neither Copilot nor Claude; then each peer of `peers` (those
 * that run lead turns, and those sessions ran on) that serves it and shares with this agent a
 * folder linked to a repository; a peer paused or offline (as `known`, the page's peers, says
 * now, else as the agent said) is marked so, and can't be chosen: it takes no lead turn. */
function developTargets(provider, here, peers, known) {
  const targets = [];
  if (here.available && here.providers.includes(provider)) {
    targets.push({ value: "local", text: "This agent" });
  } else if (!here.available && here.why) {
    targets.push({ value: "local", text: "This agent (not signed in)", disabled: true, why: developSignInWords(here) });
  }
  if (!provider) return targets;
  for (const p of peers ?? []) {
    if (!(p.providers ?? []).includes(provider)) continue;
    const now = developPeerState(p, known);
    if (now !== "ready") {
      targets.push({ value: p.name, text: `${p.name} (${now})`, disabled: true, why: DEVELOP_PEER_WHY[now] });
    } else if ((p.folders ?? []).some((f) => f.repo)) {
      targets.push({ value: p.name, text: p.name });
    }
  }
  return targets;
}

/** Whether peer `p` (as the agent lists it for a lead) takes a lead turn now: "ready",
 * "paused" (by you or its owner) or "offline" (on standby, or not connected). The page's
 * peers (`known`) say it as it is now; one they don't list is as the agent said. */
function developPeerState(p, known) {
  const now = (known ?? []).find((k) => k.name === p.name);
  if (!now) return ["paused", "offline"].includes(p.state) ? p.state : "ready";
  if (now.availability?.standby) return "offline";
  return now.paused || peerReportsPause(now) ? "paused" : "ready";
}

const DEVELOP_PEER_WHY = {
  paused: "Paused: it takes no new work, so a lead can't run there until it resumes.",
  offline: "Offline: a lead can run there once it is back online.",
};

/** Where this browser keeps the lead settings the last session started with. */
const DEVELOP_LEAD_KEY = "proofkin-develop-lead";

/** The lead settings the last session started with, as this browser kept them: its provider,
 * where it ran ("local" or a peer's name), its folder, model and reasoning (null: the
 * default) and its mode; null when it kept none. */
function developLastLead() {
  let saved;
  try {
    saved = JSON.parse(localStorage.getItem(DEVELOP_LEAD_KEY) ?? "null");
  } catch {
    // Storage is blocked, or what it kept isn't JSON: New session starts with the defaults.
    return null;
  }
  if (!saved || typeof saved !== "object") return null;
  const text = (value) => (typeof value === "string" && value ? value : null);
  return {
    provider: text(saved.provider), where: text(saved.where), folder: text(saved.folder),
    model: text(saved.model), effort: text(saved.effort),
    mode: ["ask_first", "on_its_own"].includes(saved.mode) ? saved.mode : null,
  };
}

/** Keeps the settings a session started with (`lead`, as developLastLead gives them) for the
 * next New session. */
function developRememberLead(lead) {
  try {
    localStorage.setItem(DEVELOP_LEAD_KEY, JSON.stringify(lead));
  } catch {
    // Storage is blocked or full: the next New session starts with the defaults.
  }
}

/** A new session's lead starts with the settings the last session started with. */
function developStartNew() {
  const last = developLastLead();
  developState.want = last && {
    provider: last.provider, where: last.where, folder: last.folder,
    pick: { provider: last.provider, model: last.model, effort: last.effort },
  };
  if (last?.mode) developState.newMode = last.mode;
  developState.leadKey = "";
}

/** The owner chose these lead settings (`keys` of developState.want) for the new session. */
function developUnwant(...keys) {
  for (const key of keys) delete developState.want?.[key];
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
 * the lead may run with the provider chosen ("" nowhere), `peer` if on a peer; `here`: whether
 * a lead runs on this agent (`developHere`). */
function developBlocked({ session, folders, providers, where = "local", peer = null, here = null }) {
  if (session?.turn) return "The lead is answering. Wait for its reply, or cancel the turn.";
  if (session?.waiting) return "The lead waits for your answer to its request: approve or reject it first.";
  if (session?.archived_ms) return "This session is archived: restore it in the list to talk to its lead again.";
  if (session) return "";
  if (!providers.some((p) => p.usable)) {
    if (here?.why) return developSignInWords(here);
    return "To start a session, sign this agent in to Copilot or Claude: a lead runs on one of them.";
  }
  if (!where) {
    return "No agent can take a lead with this provider now: the peers that run it are paused or offline. Choose another provider.";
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

/** A started session's lead settings in one line, as the new session's form asks them:
 * provider, where it runs, model, reasoning, folder (and project), and how it makes changes. */
function developSummaryWords(session) {
  return [
    providerLabel(session.provider),
    session.peer ?? "This agent",
    session.model ?? "default model",
    session.effort ?? "default reasoning",
    session.folder,
    session.project ? `project ${session.project}` : null,
    session.mode === "on_its_own" ? "Act on its own" : "Ask me first",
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

/** What a session's lead does now, as the list says it: `answering`, `waiting` (for the
 * owner's approval) or `idle`; from the list's `state`, else from a session as opened. */
function developSessionState(s) {
  if (s.state) return s.state;
  if (s.running || s.turn) return "answering";
  return s.waiting ? "waiting" : "idle";
}

/** When a session was last active: its last message, else when it started. */
function developLastActivity(s) {
  if (s.last_activity_ms != null) return s.last_activity_ms;
  const last = Array.isArray(s.messages) ? s.messages.at(-1)?.at_ms : null;
  return last ?? s.created_ms ?? s.updated_ms ?? 0;
}

/** The sessions as the list shows them: pinned first, then the latest active. */
function developOrdered(sessions) {
  return [...sessions].sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned))
    || developLastActivity(b) - developLastActivity(a) || String(a.id).localeCompare(String(b.id)));
}

/** How the agent keeps sessions (the list's `kept`), in plain words. */
function developKeptWords(kept) {
  if (!kept) return "";
  if (kept.how !== "archive") return `${kept.at_hand} of at most ${kept.most_at_hand} sessions kept.`;
  const archived = kept.archived
    ? `${kept.archived} session${kept.archived === 1 ? "" : "s"} archived so far` : "none archived yet";
  return `Keeps ${kept.most_at_hand} sessions here (${kept.at_hand} now). Past that, the least recently active one that isn't pinned is archived, not deleted: ${archived}.`;
}

/** What a search found, in a line: how many sessions have the words; "" with no search. */
function developFoundWords(found, searching) {
  if (searching) return "Searching…";
  if (!found) return "";
  const n = found.found?.length ?? 0;
  if (!n) return `No session has “${found.query}”.`;
  return `${n} session${n === 1 ? " has" : "s have"} “${found.query}”${found.more ? `: the ${n} latest active` : ""}.`;
}

/** Where a session a search found has the words: its title, its messages (the latest's
 * words around them). */
function developFoundLine(f) {
  const parts = [];
  if (f.in_title) parts.push("In its title");
  if (f.messages) {
    parts.push(`${f.messages} message${f.messages === 1 ? "" : "s"}${f.latest?.snippet ? `: ${f.latest.snippet}` : ""}`);
  }
  return parts.join(" · ");
}

/** A session as the agent answers with it (with its messages), as the list shows it. */
function developSummary(session) {
  return {
    ...session,
    messages: Array.isArray(session.messages) ? session.messages.length : session.messages,
    waiting: Boolean(session.waiting),
    running: Boolean(session.turn),
    state: session.turn ? "answering" : session.waiting ? "waiting" : "idle",
    last_activity_ms: developLastActivity(session),
  };
}

// ---------- loading ----------

/** Loads the sessions, how they are kept, the budgets and the open session (at first, the
 * latest one; an archived one stays open), and again the archived sessions and the search
 * while the list shows them. */
async function loadDevelop() {
  const seq = ++developState.seq;
  developState.peersKey = developPeersKey();
  try {
    const [list, settings] = await Promise.all([api("/api/develop/sessions"), api("/api/develop/settings")]);
    const wanted = developState.chosen ? developState.open?.id : list.sessions[0]?.id;
    const listed = wanted && (list.sessions.some((s) => s.id === wanted) || developState.open?.archived_ms);
    const open = listed
      ? await api(`/api/develop/sessions/${encodeURIComponent(wanted)}`).catch((err) => {
        if (err.status === 404) return null;
        throw err;
      })
      : null;
    if (seq !== developState.seq) return;
    developState.sessions = list.sessions;
    developState.kept = list.kept ?? null;
    developState.limits = list.limits;
    developState.peers = list.peers ?? [];
    developState.here = list.here ?? null;
    developState.settings = settings;
    developState.chosen = true;
    developState.open = open;
    renderDevelop();
  } catch (err) {
    if (seq === developState.seq && !authLost) $("#develop-error").textContent = err.message;
    return;
  }
  await Promise.all([
    developState.shelf ? developLoadShelf(true) : null,
    developState.found ? developSearch(developState.found.query, true) : null,
  ]);
}

/** Opens session `id`, or a new one (null). */
async function developOpen(id) {
  const seq = ++developState.seq;
  developState.chosen = true;
  developState.unfolded = null;
  $("#develop-error").textContent = "";
  if (!id) {
    developState.open = null;
    developStartNew();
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
  developRemember(session);
  renderDevelop();
}

/** Puts `session` (as the agent answered with it) in the lists that show it: at hand (where a
 * new one is added), archived while shown, or found by the search. */
function developRemember(session) {
  const summary = developSummary(session);
  const archived = Boolean(summary.archived_ms);
  const put = (list) => {
    const i = list.findIndex((s) => s.id === summary.id);
    if (i >= 0) list[i] = summary;
    return i >= 0;
  };
  developState.sessions = developState.sessions.filter((s) => s.id !== summary.id || !archived);
  if (!archived && !put(developState.sessions)) developState.sessions.unshift(summary);
  if (developState.shelf) {
    developState.shelf = developState.shelf.filter((s) => s.id !== summary.id || archived);
    if (archived && !put(developState.shelf)) developState.shelf.unshift(summary);
  }
  for (const f of developState.found?.found ?? []) if (f.session.id === summary.id) f.session = summary;
}

/** Session `id` as the list shows it, wherever it is: at hand, archived or found. */
function developFindSession(id) {
  return developState.sessions.find((s) => s.id === id)
    ?? developState.shelf?.find((s) => s.id === id)
    ?? developState.found?.found?.find((f) => f.session.id === id)?.session
    ?? null;
}

/** Drops session `id` from the lists. */
function developForget(id) {
  developState.sessions = developState.sessions.filter((s) => s.id !== id);
  if (developState.shelf) developState.shelf = developState.shelf.filter((s) => s.id !== id);
  if (developState.found) developState.found.found = developState.found.found.filter((f) => f.session.id !== id);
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

/** The session list: New session, how sessions are kept, the latest deletion's Undo, the
 * sessions at hand (pinned first, then the latest active) or those a search found, and the
 * archived ones while shown. Drawn again whole: the focus stays on the control it was on. */
function renderDevelopSessions() {
  const list = $("#develop-list");
  const active = document.activeElement;
  const focused = active && list.contains(active) ? active.getAttribute?.("data-focus") : null;
  $("#develop-waiting").hidden = !developState.sessions.some((s) => developSessionState(s) === "waiting");
  const newButton = $("#develop-new");
  if (developState.open) newButton.removeAttribute("aria-current");
  else newButton.setAttribute("aria-current", "true");
  developSetText($("#develop-kept"), developKeptWords(developState.kept));
  developSetText($("#develop-list-error"), developState.listError);
  renderDevelopUndo();
  const found = developState.found;
  developSetText($("#develop-found"), developFoundWords(found, developState.searching));
  const rows = found
    ? found.found.map((f) => developSessionNode(f.session, f))
    : developOrdered(developState.sessions).map((s) => developSessionNode(s));
  if (!found && !rows.length) rows.push(el("li", { class: "muted small", text: "No sessions yet: New session starts one." }));
  $("#develop-sessions").replaceChildren(...rows);
  const shelf = developState.shelf;
  const archived = developState.kept?.archived ?? shelf?.length ?? 0;
  const toggle = $("#develop-archived");
  toggle.hidden = Boolean(found) || (!archived && !shelf);
  toggle.disabled = developState.shelfLoading;
  toggle.setAttribute("aria-expanded", String(Boolean(shelf)));
  developSetText(toggle, developState.shelfLoading ? "Loading the archived sessions…"
    : shelf ? "Hide archived sessions" : `Show archived sessions (${archived})`);
  $("#develop-shelf").hidden = Boolean(found) || !shelf;
  $("#develop-shelf-list").replaceChildren(...(!shelf || found ? []
    : shelf.length ? developOrdered(shelf).map((s) => developSessionNode(s))
      : [el("li", { class: "muted small", text: "No archived sessions." })]));
  if (focused) developFocus(focused);
}

/** Focuses the list's control `key` (its data-focus), else `fallback`. */
function developFocus(key, fallback = null) {
  const node = [...$("#develop-list").querySelectorAll("[data-focus]")].find((n) => n.getAttribute("data-focus") === key);
  const target = node ?? fallback;
  if (target && document.activeElement !== target) target.focus();
}

/** The latest deletion and its Undo, said once (a polite status) each time it changes. */
function renderDevelopUndo() {
  const undo = developState.undo;
  const key = undo ? JSON.stringify([undo.id, undo.title, undo.undoing, undo.error]) : "";
  if (key === developState.undoKey) return;
  developState.undoKey = key;
  const box = $("#develop-undo");
  if (!undo) {
    box.replaceChildren();
    return;
  }
  const minutes = Math.max(1, Math.round(undo.ms / 60_000));
  box.replaceChildren(...[
    el("span", { text: `“${undo.title}” deleted: you can bring it back for ${minutes} minute${minutes === 1 ? "" : "s"}.` }),
    el("button", {
      type: "button", class: "btn small", "data-focus": "undo", disabled: undo.undoing, onclick: developUndoDelete,
    }, undo.undoing ? "Undoing…" : "Undo"),
    undo.error ? el("span", { class: "form-error", text: undo.error }) : null,
  ].filter(Boolean));
}

/** A session in the list: its title (a button that opens it, or the title being edited in
 * place), its folder, its last activity, whether it is pinned, archived, answering or waiting
 * for approval, where a search found it, and Pin, Rename, Archive (or Restore) and Delete. */
function developSessionNode(s, found = null) {
  const id = s.id;
  const head = `develop-s-${id}`;
  const open = developState.open?.id === id;
  const archived = Boolean(s.archived_ms);
  const busy = developState.busy.get(id);
  const state = developSessionState(s);
  const renaming = developState.renaming?.id === id ? developState.renaming : null;
  const error = developState.errors.get(id) ?? "";
  const item = el("li", { class: "develop-item", "data-session": id, "data-open": open });
  if (renaming) {
    item.append(developRenameNode(renaming, head));
    return item;
  }
  const badges = el("span", { class: "develop-item-badges" },
    s.pinned ? el("span", { class: "badge neutral", text: "Pinned" }) : null,
    archived ? el("span", { class: "badge neutral", text: "Archived" }) : null,
    state === "answering" ? el("span", { class: "badge", text: "Answering" }) : null,
    state === "waiting" ? el("span", { class: "badge warn", text: "Needs your approval" }) : null);
  item.append(el("button", {
    type: "button", class: "develop-item-open", "data-focus": `${id}:open`, "aria-current": open ? "true" : null,
    onclick: () => developPick(id),
  },
    el("span", { class: "develop-item-title", id: `${head}-t`, text: s.title || "Untitled" }),
    el("span", { class: "develop-item-meta" }, s.peer ? `${s.folder} on ${s.peer}` : s.folder ?? "",
      " · active ", el("time", { text: stamp(developLastActivity(s)) })),
    badges));
  if (found) item.append(el("p", { class: "develop-item-found", text: developFoundLine(found) }));
  const action = (name, text, onclick, more = {}) => el("button", {
    type: "button", class: `btn link${more.danger ? " danger" : ""}`, "data-focus": `${id}:${name}`,
    "aria-describedby": `${head}-t`, disabled: Boolean(busy) || Boolean(more.why), title: more.why || null,
    onclick, ...(more.attrs ?? {}),
  }, busy && busy === (more.busy ?? name) ? DEVELOP_BUSY[busy] : text);
  const idle = state === "idle";
  item.append(el("div", { class: "develop-item-actions" },
    archived ? null : action("pin", s.pinned ? "Unpin" : "Pin", () => developPin(id, !s.pinned), {
      busy: s.pinned ? "unpin" : "pin", attrs: { "aria-pressed": String(Boolean(s.pinned)) },
    }),
    action("rename", "Rename", () => developStartRename(id)),
    archived ? action("restore", "Restore", () => developSetArchived(id, false))
      : action("archive", "Archive", () => developSetArchived(id, true), {
        why: idle ? "" : "A session can't be archived while its lead answers or waits for your approval.",
      }),
    action("delete", "Delete", () => developDelete(id), { danger: true })));
  item.append(el("p", { class: "form-error", id: `${head}-error`, role: "alert", text: error }));
  return item;
}

/** A session's title edited in place: Title, Cancel and Save title; Enter saves, Escape
 * cancels. A refusal shows under it in the agent's words, keeping what was typed. */
function developRenameNode(renaming, head) {
  const input = el("input", {
    type: "text", id: `${head}-title`, maxlength: "80", spellcheck: "false", autocomplete: "off",
    "data-focus": `${renaming.id}:title`, "aria-describedby": `${head}-title-error`,
  });
  input.value = renaming.value;
  input.addEventListener("input", () => { renaming.value = input.value; });
  input.addEventListener("keydown", (press) => {
    if (press.key === "Enter" && !press.isComposing) {
      press.preventDefault();
      return developSaveTitle();
    }
    if (press.key === "Escape") {
      press.preventDefault();
      press.stopPropagation();
      developCancelRename();
    }
    return undefined;
  });
  return el("div", { class: "develop-rename" },
    el("label", { for: `${head}-title` }, "Title"),
    input,
    el("p", { class: "form-error", id: `${head}-title-error`, role: "alert", text: renaming.error }),
    el("div", { class: "develop-actions" },
      el("button", {
        type: "button", class: "btn small", "data-focus": `${renaming.id}:cancel-title`, disabled: renaming.saving,
        onclick: developCancelRename,
      }, "Cancel"),
      el("button", {
        type: "button", class: "btn small primary", "data-focus": `${renaming.id}:save-title`, disabled: renaming.saving,
        onclick: developSaveTitle,
      }, renaming.saving ? "Saving…" : "Save title")));
}

/** The new session's lead (provider, model, reasoning, folder) and Changes; once a session has
 * started, its settings folded into a line, with Change to open them (its lead, which it
 * keeps, and Changes). */
function renderDevelopLead() {
  const session = developState.open;
  const open = !session || developState.unfolded === session.id;
  $("#develop-lead").hidden = Boolean(session);
  $("#develop-summary").hidden = !session;
  $("#develop-settings").hidden = !open;
  const change = $("#develop-change");
  change.setAttribute("aria-expanded", String(open));
  developSetText(change, open ? "Done" : "Change");
  const fixed = $("#develop-lead-fixed");
  fixed.hidden = !session;
  if (session) {
    const words = developSummaryWords(session);
    const text = $("#develop-summary-text");
    developSetText(text, words);
    text.setAttribute("title", words);
    developSetText(fixed, `${developSessionWords(session)}. A session keeps its lead: New session starts one with another.`);
  } else {
    const where = $("#develop-where");
    const want = developState.want ?? {};
    const lead = developLead({
      provider: want.provider ?? $("#develop-provider").value, where: want.where ?? where.value, here: developState.here,
      local: state.me?.providers, peers: developState.peers ?? [], known: state.peers, repos: github?.repos,
      trackerRepo: tracker?.linked ? tracker.tracker?.repo : null,
    });
    developState.lead = lead;
    developSetText($("#develop-lead-hint"), lead.peer ? developHintOn(lead.peer) : DEVELOP_HINT_HERE);
    // This agent, listed but not to be chosen: why, and the command that signs it in.
    const unsigned = lead.targets.find((t) => t.value === "local" && t.disabled);
    const whereWhy = $("#develop-where-why");
    whereWhy.hidden = !unsigned;
    developSetText(whereWhy, unsigned?.why ?? "");
    const agent = developAgents(lead.where)[0];
    const key = JSON.stringify([lead, developListing(), agent?.models?.[lead.provider] ?? null,
      agent?.offers?.[lead.provider] ?? null]);
    if (key !== developState.leadKey) {
      developState.leadKey = key;
      // The last session's settings, once listed, are drawn: the owner's choices from then on.
      // Its folder is the one where it ran: the default one here when that isn't chosen.
      let was = want.folder ?? $("#develop-folder").value;
      if (lead.providers.some((p) => p.usable && p.value === want.provider)) developUnwant("provider");
      if (lead.targets.some((t) => t.value === want.where)) {
        if (lead.where !== want.where) {
          was = "";
          developUnwant("folder");
        }
        developUnwant("where");
      }
      const sel = $("#develop-provider");
      sel.replaceChildren(...lead.providers.map((p) => el("option", { value: p.value, disabled: !p.usable, title: p.why || undefined },
        p.usable ? providerLabel(p.value) : `${providerLabel(p.value)} (${p.why})`)));
      sel.value = lead.provider;
      sel.disabled = !lead.provider;
      // A peer paused or offline is listed, marked and not chosen; when no target is ready,
      // none is chosen.
      const none = lead.where || !lead.targets.length ? [] : [el("option", { value: "" }, "None ready")];
      where.replaceChildren(...none, ...lead.targets.map((t) => el("option", { value: t.value, disabled: t.disabled, title: t.why }, t.text)));
      where.value = lead.where;
      where.disabled = !lead.targets.length;
      const folder = $("#develop-folder");
      if (lead.folders.some((f) => f.name === want.folder)) developUnwant("folder");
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
  if (where === "local") return state.me ? [developLocalAgent(state.me, developState.here)] : [];
  return (state.peers ?? []).filter((p) => where && p.name === where);
}

/** This agent as its lead's Model and Reasoning list it: the models set for its providers and
 * those its accounts offer, as the page knows them now (`me`), else as the agent said for a
 * lead (`here`), whose providers it may not serve tasks with. */
function developLocalAgent(me, here) {
  if (!here) return me;
  const offers = { ...(here.offers ?? {}) };
  for (const [p, list] of Object.entries(me.offers ?? {})) if (list?.length) offers[p] = list;
  return { ...me, models: { ...(here.models ?? {}), ...(me.models ?? {}) }, offers };
}

/** The providers whose models this agent's accounts are still listing. */
function developListing() {
  return [...new Set([...(state.me?.model_lists?.listing ?? []), ...(developState.here?.model_lists?.listing ?? [])])];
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
  if (first) {
    folder.value = first.name;
    developUnwant("folder");
  }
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
    local && developListing().includes(provider));
  // The model and reasoning the last session started with, with the provider they were for.
  const pick = developState.want?.pick;
  if (pick && pick.provider === provider) developState.picker?.choose(pick);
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
  // Its icon says what it does, as its words do (#1874).
  toggle.setAttribute("data-icon", session.follow.paused ? "run" : "pause");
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

/** A turn's cost line: what it used; on Copilot, what a premium request is for its model (see
 * premiumText); and what the session used up to and including it. */
function developCostText(m) {
  const parts = [usageText(m.usage)];
  if (m.cost?.premium) parts.push(premiumText(m.cost.premium));
  const total = developTotalText(m.cost?.session);
  if (total) parts.push(`session total so far: ${total}`);
  return parts.filter(Boolean).join(" · ");
}

/** What a session used, short: its premium requests and cost where reported, else its tokens. */
function developTotalText(u) {
  if (!u) return "";
  const billed = u.premium_requests != null || u.cost_usd != null;
  return usageText(billed ? { premium_requests: u.premium_requests, cost_usd: u.cost_usd }
    : { input_tokens: u.input_tokens, output_tokens: u.output_tokens });
}

function developMessageNode(m, session) {
  if (m.role === "event") return developEventNode(m);
  const mine = m.role === "owner";
  const meta = el("div", { class: "meta" }, mine ? "You" : "Lead", " · ", el("time", { text: stamp(m.at_ms) }),
    m.model ? ` · ${m.model}` : null, m.usage ? ` · ${developCostText(m)}` : null);
  return el("div", { class: `msg develop-msg${mine ? " self" : ""}` },
    el("div", { class: "msg-body" },
      meta,
      m.ended ? el("span", { class: "badge danger", text: DEVELOP_ENDED[m.ended] ?? m.ended }) : null,
      el("div", { class: "bubble" }, markdownShown.chat(m.text ?? "", chatRefs())),
      m.images?.length ? imageShownList(m.images, mine ? "Images you sent" : "Images") : null,
      m.attachments?.length ? attachmentShownList(m.attachments, mine ? "What you attached" : "Attached") : null,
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

/** One of the owner's decisions as a request names it, by its line in owner-decisions ("- {text}
 * ({date} UTC, {said})"): its words, when it was said (ms) and where. A line that isn't one is
 * all words, with no date. */
function developDecisionLine(line) {
  const text = String(line ?? "");
  const found = /^- (.+) \((\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}) UTC, (.+)\)$/.exec(text.trimEnd());
  const at = found ? Date.parse(`${found[2].replace(" ", "T")}Z`) : NaN;
  return Number.isFinite(at) ? { text: found[1], at, said: found[3] } : { text, at: null, said: "" };
}

/** What a request to remember, change or forget a decision of the owner's holds: the decision
 * in the owner's words with the message of theirs they came from (and a way to it), the decision
 * it changes or forgets and any earlier one it goes against, each with when and where it was
 * said; and that it always asks. Every word is set as text. */
function developDecisionNodes(tool, args, session) {
  const facts = [];
  const fact = (term, nodes) => facts.push(el("dt", { text: term }), el("dd", {}, ...nodes));
  const decided = (line) => {
    const decision = developDecisionLine(line);
    return [el("div", { class: "develop-decision", text: decision.text }),
      decision.at === null ? null : el("div", { class: "muted small" },
        "Said ", el("time", { text: stamp(decision.at) }), `, ${decision.said}`)];
  };
  const at = args.said_ms;
  const shown = Number.isFinite(at) && (session.messages ?? []).some((m) => m.role === "owner" && m.at_ms === at);
  const owners = (words) => [el("div", { class: "develop-decision", text: words ?? "" }),
    Number.isFinite(at) ? el("div", { class: "muted small" }, "In your message of ", el("time", { text: stamp(at) }),
      shown ? [" · ", el("button", { type: "button", class: "btn link", onclick: () => developShowSaid(at) }, "Show your message")] : null)
      : null];
  fact("Decision", tool === "remember" ? owners(args.decision) : decided(args.decision));
  if (tool === "update") fact("Change it to", owners(args.to));
  if (tool === "forget") fact("You said", owners(args.because));
  if (args.contradicts) fact("Goes against", decided(args.contradicts));
  return [el("dl", { class: "develop-facts" }, ...facts),
    el("p", { class: "muted small", text: "Your decisions change only as you approve, even in a session that acts on its own. Edit or delete them any time in Knowledge › owner-decisions." })];
}

/** Shows the open session's message of the owner's written at `at` (ms), and focuses it: where
 * a request's words came from. */
function developShowSaid(at) {
  const messages = developState.open?.messages ?? [];
  const keys = developKeys(messages);
  const i = messages.map((m) => m.role === "owner" && m.at_ms === at).lastIndexOf(true);
  const node = i < 0 ? null : [...$("#develop-feed").children].find((c) => c.getAttribute("data-key") === keys[i]);
  if (!node) return;
  node.setAttribute("tabindex", "-1");
  node.scrollIntoView?.({ block: "center" });
  node.focus();
}

/** For a request to remember or change a decision (`words`: the decision as the lead proposed
 * it), Edit decision… and the form it opens: the decision in a field, to approve as the owner
 * words it. */
function developRewordNodes(head, tool, words) {
  const open = el("button", {
    type: "button", class: "btn small", "aria-expanded": "false", "aria-controls": `${head}-reword`,
  }, "Edit decision…");
  const input = el("input", {
    type: "text", id: `${head}-decision`, maxlength: "300", autocomplete: "off",
    "aria-describedby": `${head}-decision-hint ${head}-error`,
  });
  input.value = words;
  const cancel = el("button", { type: "button", class: "btn small" }, "Cancel");
  const send = el("button", { "data-icon": "approve", type: "submit", class: "btn small primary" }, "Approve as edited");
  const form = el("form", { class: "develop-reword", id: `${head}-reword`, novalidate: true, hidden: true },
    el("label", { for: `${head}-decision` }, tool === "update" ? "Change it to" : "Decision"),
    input,
    el("p", { class: "muted small", id: `${head}-decision-hint`, text: "One line in your own words, up to 300 characters. Approving keeps the decision as you write it here." }),
    el("div", { class: "develop-actions" }, cancel, send));
  return { open, input, cancel, send, form };
}

/** A change the lead asks for: what it is, then Approve, Reject (with a note) and, for a
 * plan, Edit plan, or for a decision to remember or change, Edit decision; once answered, what
 * was decided. */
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
  } else if (DEVELOP_DECISION_TOOLS.has(approval.tool)) {
    what.push(...developDecisionNodes(approval.tool, args, session));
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
  const approve = el("button", { "data-icon": "approve", type: "button", class: "btn small primary", "aria-describedby": `${head}-h` }, "Approve");
  const reject = el("button", { type: "button", class: "btn small", "aria-expanded": "false", "aria-controls": `${head}-reject` }, "Reject…");
  const edit = approval.tool === "run_plan"
    ? el("button", { "data-icon": "edit", type: "button", class: "btn small", "aria-haspopup": "dialog" }, "Edit plan") : null;
  const words = approval.tool === "remember" ? args.decision : approval.tool === "update" ? args.to : null;
  const reword = typeof words === "string" ? developRewordNodes(head, approval.tool, words) : null;
  const note = el("textarea", { id: `${head}-note`, rows: "2", "aria-describedby": `${head}-note-hint` });
  const cancelReject = el("button", { type: "button", class: "btn small" }, "Cancel");
  const sendReject = el("button", { "data-icon": "reject", type: "button", class: "btn small primary" }, "Reject");
  const rejectForm = el("div", { class: "develop-reject", id: `${head}-reject`, hidden: true },
    el("label", { for: `${head}-note` }, "Note for the lead (optional)"),
    note,
    el("p", { class: "muted small", id: `${head}-note-hint`, text: "It goes to the lead as its next message: say what to change, or why not." }),
    el("div", { class: "develop-actions" }, cancelReject, sendReject));
  const buttons = [approve, reject, edit, cancelReject, sendReject, reword?.open, reword?.cancel, reword?.send].filter(Boolean);
  // One form opens at a time: Reject…'s note, or Edit decision…'s field.
  const forms = [[reject, rejectForm], ...(reword ? [[reword.open, reword.form]] : [])];
  const unfold = (opener) => {
    for (const [button, form] of forms) {
      form.hidden = button !== opener;
      button.setAttribute("aria-expanded", String(button === opener));
    }
  };
  approve.addEventListener("click", () => developDecide(approval, { approve: true }, { error, pressed: approve, buttons }));
  reject.addEventListener("click", () => {
    unfold(reject);
    note.focus();
  });
  cancelReject.addEventListener("click", () => {
    unfold(null);
    reject.focus();
  });
  sendReject.addEventListener("click", () =>
    developDecide(approval, { approve: false, note: note.value.trim() }, { error, pressed: sendReject, buttons }));
  edit?.addEventListener("click", () => developEdit(approval, edit));
  reword?.open.addEventListener("click", () => {
    unfold(reword.open);
    reword.input.focus();
  });
  reword?.cancel.addEventListener("click", () => {
    // The page's own refusal of an empty decision goes with its field.
    if (reword.input.hasAttribute("aria-invalid")) error.textContent = "";
    reword.input.removeAttribute("aria-invalid");
    unfold(null);
    reword.open.focus();
  });
  reword?.form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const text = reword.input.value.trim();
    if (!text) {
      error.textContent = "Write the decision in a few words first.";
      reword.input.setAttribute("aria-invalid", "true");
      reword.input.focus();
      return;
    }
    reword.input.removeAttribute("aria-invalid");
    // Approved as the lead proposed it when the owner changed nothing.
    const decision = text === words.trim() ? null : reword.input.value;
    await developDecide(approval, { approve: true, decision }, { error, pressed: reword.send, buttons });
  });
  card.append(rejectForm, ...(reword ? [reword.form] : []), error,
    el("div", { class: "develop-actions" }, reject, edit, reword?.open, approve));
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

/** Sends the owner's message, with its images (`images`, each { name, data }) and what else is
 * attached (`attachments`, as the request takes them, or null): to the open session, or to a
 * new one with the lead chosen. */
async function developSend(text, images = [], attachments = null) {
  $("#develop-error").textContent = "";
  let session = developState.open;
  if (!session) {
    const where = $("#develop-where").value;
    const project = $("#develop-project")?.value;
    const lead = {
      ...(where && where !== "local" ? { peer: where } : {}),
      folder: $("#develop-folder").value,
      provider: $("#develop-provider").value,
      ...developState.picker.selected(),
      mode: developState.newMode,
    };
    session = await api("/api/develop/sessions", {
      method: "POST",
      body: JSON.stringify({ ...lead, ...(project ? { project } : {}) }),
    });
    developRememberLead({
      provider: lead.provider, where: lead.peer ?? "local", folder: lead.folder,
      model: lead.model ?? null, effort: lead.effort ?? null, mode: lead.mode,
    });
    developState.want = null;
    if (session.archived) {
      toast(`Session started${developRoomWords(session.archived)}`);
      developForget(session.archived);
    }
    developShow(session);
  }
  const view = await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/messages`, {
    method: "POST", body: JSON.stringify({ text, ...(images.length ? { images } : {}), ...(attachments ? { attachments } : {}) }),
  });
  developShow(view);
}

/** What GET /api/images/takes is asked for Develop's next message (`query` makes it from its
 * parameters): its open session's lead, or the lead a new session would have. */
function developImagesQuery(query) {
  if (developState.open) return query({ session: developState.open.id });
  const where = $("#develop-where").value;
  const target = !where || where === "local" ? "local" : (state.peers ?? []).find((p) => p.name === where)?.id;
  const provider = $("#develop-provider").value;
  return target && provider ? query({ target, provider, model: developState.picker?.selected().model }) : null;
}

/** Answers the lead's request: approves it (the change is made now), with the decision it
 * proposes as the owner reworded it (`decision`) if they did, or rejects it, with the owner's
 * note. The answer is the lead's next turn. While it runs, `pressed` says so and `buttons`
 * are disabled; a refusal shows in `error`. */
async function developDecide(approval, { approve, note = "", decision = null }, { error, pressed, buttons }) {
  if (developState.deciding) return;
  developState.deciding = approval.id;
  error.textContent = "";
  for (const b of buttons) b.disabled = true;
  const label = pressed.textContent;
  pressed.textContent = approve ? "Approving…" : "Rejecting…";
  const answer = !approve ? { approve: false, ...(note ? { note } : {}) }
    : decision === null ? { approve: true } : { approve: true, decision };
  try {
    const res = await api(`/api/develop/approvals/${encodeURIComponent(approval.id)}`, {
      method: "POST", body: JSON.stringify(answer),
    });
    developState.deciding = null;
    toast(!approve ? "Rejected: the lead is told, with your note"
      : decision === null ? "Approved: the lead is told what came of it"
        : "Approved as you edited it: the lead is told what came of it");
    developShow(res.session);
    if (res.next_turn) $("#develop-error").textContent = `The lead couldn't answer: ${res.next_turn}`;
    $("#develop-input").focus();
  } catch (err) {
    developState.deciding = null;
    error.textContent = err.message;
    for (const b of buttons) b.disabled = false;
    pressed.textContent = label;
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

/** Opens session `id` from the list. */
async function developPick(id) {
  if (developState.open?.id !== id) await developOpen(id);
}

/** Sends a change to session `id` (`path` under it, `body`, a DELETE without one) while the
 * list says what runs (`doing`); its answer, or null when refused, the error said under the
 * session in the agent's words. */
async function developAct(id, doing, path, body) {
  developState.busy.set(id, doing);
  developState.errors.delete(id);
  renderDevelopSessions();
  try {
    return await api(`/api/develop/sessions/${encodeURIComponent(id)}${path}`, body
      ? { method: "POST", body: JSON.stringify(body) } : { method: "DELETE" });
  } catch (err) {
    developState.errors.set(id, err.message);
    return null;
  } finally {
    developState.busy.delete(id);
  }
}

/** A session the agent changed (renamed, pinned, archived or restored): where the list shows
 * it, and as the open session if it is. */
function developChanged(session) {
  if (developState.open?.id === session.id) developShow(session);
  else {
    developRemember(session);
    renderDevelopSessions();
  }
}

/** The title of a session archived to make room (`archived`, its id), to say so. */
function developRoomWords(archived) {
  if (!archived) return "";
  const title = developFindSession(archived)?.title || "Untitled";
  return `; “${title}” was archived to make room`;
}

function developStartRename(id) {
  developState.renaming = { id, value: developFindSession(id)?.title ?? "", error: "", saving: false };
  developState.errors.delete(id);
  renderDevelopSessions();
  const input = $(`#develop-s-${id}-title`);
  input?.focus();
  input?.select?.();
}

function developCancelRename() {
  const id = developState.renaming?.id;
  developState.renaming = null;
  renderDevelopSessions();
  developFocus(`${id}:rename`);
}

/** Saves the title edited in place; the lead no longer names the session. */
async function developSaveTitle() {
  const renaming = developState.renaming;
  if (!renaming || renaming.saving) return;
  const { id } = renaming;
  const title = renaming.value.trim();
  if (title && title === developFindSession(id)?.title) {
    developCancelRename();
    return;
  }
  renaming.saving = true;
  renaming.error = "";
  renderDevelopSessions();
  try {
    const session = await api(`/api/develop/sessions/${encodeURIComponent(id)}/title`, {
      method: "POST", body: JSON.stringify({ title }),
    });
    developState.renaming = null;
    developChanged(session);
    developFocus(`${id}:rename`);
  } catch (err) {
    renaming.saving = false;
    renaming.error = err.message;
    renderDevelopSessions();
    $(`#develop-s-${id}-title`)?.focus();
  }
}

/** Pins a session (first in the list, never archived to make room), or unpins it. */
async function developPin(id, pinned) {
  if (developState.busy.has(id)) return;
  const session = await developAct(id, pinned ? "pin" : "unpin", "/pin", { pinned });
  if (session) developChanged(session);
  else renderDevelopSessions();
  developFocus(`${id}:pin`);
}

/** Archives a session (its lead takes no turn until restored) or restores it, which may
 * archive another to make room. */
async function developSetArchived(id, archived) {
  if (developState.busy.has(id)) return;
  const session = await developAct(id, archived ? "archive" : "restore", "/archive", { archived });
  if (!session) {
    renderDevelopSessions();
    developFocus(`${id}:${archived ? "archive" : "restore"}`);
    return;
  }
  const room = developRoomWords(session.archived);
  developChanged(session);
  toast(archived ? "Session archived: restore it to talk to its lead again" : `Session restored${room}`);
  await loadDevelop();
  developFocus(`${id}:${archived ? "restore" : "archive"}`, $("#develop-archived").hidden ? $("#develop-new") : $("#develop-archived"));
}

/** Deletes a session at once; Undo brings it back for as long as the agent keeps it. The
 * issues it filed and the plans it ran stay. */
async function developDelete(id) {
  if (developState.busy.has(id)) return;
  const title = developFindSession(id)?.title || "Untitled";
  const deleted = await developAct(id, "delete", "", null);
  if (!deleted) {
    renderDevelopSessions();
    developFocus(`${id}:delete`);
    return;
  }
  clearTimeout(developState.undo?.timer);
  const ms = deleted.undo_ms ?? DEVELOP_UNDO_MS;
  const wasOpen = developState.open?.id === id;
  developState.undo = { id, title, ms, wasOpen, undoing: false, error: "", timer: setTimeout(() => developUndoGone(id), ms) };
  if (developState.renaming?.id === id) developState.renaming = null;
  developForget(id);
  if (wasOpen) await developOpen(null);
  else renderDevelopSessions();
  await loadDevelop();
  developFocus("undo");
}

/** The deletion of session `id` can't be undone any more: its Undo goes. */
function developUndoGone(id) {
  if (developState.undo?.id !== id) return;
  const had = $("#develop-undo").contains(document.activeElement);
  developState.undo = null;
  renderDevelopSessions();
  if (had) $("#develop-new").focus();
}

/** Brings the latest deleted session back where it was (open again if it was open). */
async function developUndoDelete() {
  const undo = developState.undo;
  if (!undo || undo.undoing) return;
  undo.undoing = true;
  undo.error = "";
  renderDevelopSessions();
  try {
    const session = await api(`/api/develop/sessions/${encodeURIComponent(undo.id)}/undelete`, { method: "POST" });
    clearTimeout(undo.timer);
    developState.undo = null;
    const room = developRoomWords(session.archived);
    if (undo.wasOpen) developShow(session);
    else developChanged(session);
    toast(`Session brought back${room}`);
    await loadDevelop();
    developFocus(`${undo.id}:open`, $("#develop-new"));
  } catch (err) {
    undo.undoing = false;
    undo.error = err.message;
    renderDevelopSessions();
    developFocus("undo");
  }
}

/** The search box changed: searches once typing pauses; an empty box shows the list again. */
function developSearchInput() {
  clearTimeout(developState.searchTimer);
  const query = $("#develop-search").value.trim();
  if (!query) {
    developSearch("");
    return;
  }
  developState.searchTimer = setTimeout(() => developSearch(query), 300);
}

/** Searches the sessions' titles and messages, at hand and archived, for `query` ("" ends
 * the search). `quiet`: again for a change, without saying it searches, unless the owner
 * searches for something else meanwhile. */
async function developSearch(query, quiet = false) {
  if (quiet && (developState.searching || query !== $("#develop-search").value.trim())) return;
  if (!quiet) clearTimeout(developState.searchTimer);
  const seq = ++developState.searchSeq;
  developState.listError = "";
  if (!query) {
    developState.found = null;
    developState.searching = false;
    renderDevelopSessions();
    return;
  }
  if (!quiet) {
    developState.searching = true;
    renderDevelopSessions();
  }
  try {
    const found = await api(`/api/develop/search?q=${encodeURIComponent(query)}`);
    if (seq !== developState.searchSeq) return;
    developState.found = found;
  } catch (err) {
    if (seq !== developState.searchSeq) return;
    developState.listError = err.message;
  }
  developState.searching = false;
  renderDevelopSessions();
}

/** Shows the archived sessions, or hides them. */
async function developToggleShelf() {
  if (developState.shelf) {
    developState.shelfSeq++;
    developState.shelf = null;
    renderDevelopSessions();
    return;
  }
  await developLoadShelf();
}

/** Loads the archived sessions; `quiet`: again for a change, without saying it loads. */
async function developLoadShelf(quiet = false) {
  const seq = ++developState.shelfSeq;
  developState.listError = "";
  if (!quiet) {
    developState.shelfLoading = true;
    renderDevelopSessions();
  }
  try {
    const answer = await api("/api/develop/archive");
    if (seq !== developState.shelfSeq) return;
    developState.shelf = answer.sessions ?? [];
    if (answer.kept) developState.kept = answer.kept;
  } catch (err) {
    if (seq !== developState.shelfSeq) return;
    developState.listError = err.message;
  }
  developState.shelfLoading = false;
  renderDevelopSessions();
}

/** Change opens the open session's settings below its line; Done folds them again. */
function developToggleSettings() {
  const session = developState.open;
  if (!session) return;
  developState.unfolded = developState.unfolded === session.id ? null : session.id;
  renderDevelopLead();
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
  $("#develop-view").hidden = !developing;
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
  developStartNew();
  const input = $("#develop-input");
  mdPreview.attach(input, { name: "your message to the lead", shown: "chat", refs: chatRefs, mentions: true });
  input.hidden = false;
  mdPreview.boxOf(input).hidden = true;
  planSuggestions()?.on(input, true, CHAT_SUGGEST_SOURCES, { prose: true });
  input.addEventListener("keydown", (press) => {
    if (press.key === "Enter" && !press.isComposing && !press.shiftKey) submitComposer(press);
  });
  input.addEventListener("input", () => { $("#develop-error").textContent = ""; });
  $("#develop-new").addEventListener("click", async () => {
    await developOpen(null);
    $("#develop-input").focus();
  });
  $("#develop-search").addEventListener("input", developSearchInput);
  $("#develop-search-form").addEventListener("submit", (submit) => {
    submit.preventDefault();
    return developSearch($("#develop-search").value.trim());
  });
  $("#develop-archived").addEventListener("click", developToggleShelf);
  $("#develop-cancel").addEventListener("click", developCancel);
  $("#develop-change").addEventListener("click", developToggleSettings);
  $("#develop-follow-toggle").addEventListener("click", developToggleFollow);
  for (const id of ["#develop-provider", "#develop-where"]) {
    $(id).addEventListener("change", () => {
      developUnwant(id === "#develop-provider" ? "provider" : "where", "pick");
      renderDevelopLead();
      if (typeof updateComposer === "function") updateComposer();
    });
  }
  $("#develop-folder").addEventListener("change", () => developUnwant("folder"));
  for (const id of ["#develop-model", "#develop-effort"]) $(id).addEventListener("change", () => developUnwant("pick"));
  $("#develop-model-name").addEventListener("input", () => developUnwant("pick"));
  $("#develop-project")?.addEventListener("change", developPickProject);
  for (const radio of document.querySelectorAll('input[name="develop-mode"]')) {
    radio.addEventListener("change", () => (radio.checked ? developSetMode(radio.value) : null));
  }
  $("#plan-editor").addEventListener("close", developEditorClosed);
}
