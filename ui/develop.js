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
// help text is under About. A session may keep watch over everything the boss runs (#1814):
// Wakes on, under Change, starts and stops it, with where its turns run and its turns a day;
// while it keeps watch, Keeping watch shows Pause watch and Stop keeping watch, its turns today
// and when they go on once spent, and its sweeps; What it did lists its changes, each with its
// link. The tools that keep what the boss runs going (move, pause and resume a step, re-run a
// check, close an issue) ask on cards as the other changes do.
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
  // The list read while the tab was hidden, possibly still in flight. Choosing Lead
  // needs the settings and newest messages, not another read of the same list.
  listRead: null,
  newMode: "ask_first",
  // Drops answers to requests a later one overtook.
  seq: 0,
  picker: null,
  leadKey: "",
  // The projects the new session's Project lists, as last drawn (#1158).
  projectKey: "",
  // The new session's lead as last drawn (developLead).
  lead: null,
  // Where the lead runs and its folder, as the owner chose them in this form: each while the
  // form still shows it, and null when the page chose it (developPickProject).
  chose: { where: null, folder: null },
  // The agent and folder ({ where, folder }) that Use it, beside Project, chooses, or null.
  offer: null,
  // The agent has listed the peers a lead may run on (developDrawList).
  listed: false,
  // The open session whose settings the owner opened with Change (null: they fold into its
  // summary line).
  unfolded: null,
  // The lead settings the last session started with (developLastLead), for New session: each
  // until it is drawn, or the owner changes it; the model and reasoning (`pick`, with the
  // provider they were for) while their provider is chosen and the owner keeps them.
  want: null,
  deciding: null,
  // Send's requests not yet answered (#2670), by what they do ("session", or "message:" and its
  // session's id): the body each went with and its idempotency key (developSendPost).
  unsent: new Map(),
  // How the owner last approved each request this page sent an approval of, by request id: the
  // decision in their words if they edited it, else null. Should its change fail, Try again
  // approves it so again (#2349).
  approvedAs: new Map(),
  cancelling: false,
  // A plan request's check, by request id: its result, or its error.
  checks: new Map(),
  // An issue's title, address and state on GitHub, by "owner/repo#N", or null while asking.
  issues: new Map(),
  // The feed's messages as drawn: their keys, and what each was drawn from.
  drawn: new Map(),
  drawnSession: null,
  messageDetails: new Map(),
  // A pause or resume of the open session's follow-through (its watch's, while it keeps watch)
  // is being saved: "pausing" or "resuming".
  following: null,
  // Keeping watch (#1814): a change of what a session wakes on being saved ({ id, doing:
  // "starting", "stopping" or "saving" }), the agent's refusal of one ({ id, text, watching:
  // the session keeping watch it named, field }), what was typed in its fields ({ id, runsOn,
  // turns }), and the list of what the watch did as last drawn.
  scoping: null,
  scopeError: null,
  watchForm: null,
  didKey: "",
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
  cancel_retry: "Cancel an automatic resume", hold_merge: "Hold a pull request's merge",
  review_pull_request: "Review a pull request",
  release_notes: "Save the release's changes", release_bump: "Run the release plan",
  release_publish: "Publish a release", upgrade_peers: "Upgrade peers, then run the live checks",
  remember: "Remember a decision of yours", update: "Change a decision of yours", forget: "Forget a decision of yours",
  move_step: "Move a step", pause_step: "Pause a step", resume_step: "Resume a step",
  rerun_check: "Re-run a check", close_issue: "Close an issue whose work merged",
};
const DEVELOP_RELEASE_TOOLS = new Set(["release_notes", "release_bump", "release_publish", "upgrade_peers"]);
// The tools that keep what the boss runs going (#1814).
const DEVELOP_UPKEEP_TOOLS = new Set(["move_step", "pause_step", "resume_step", "rerun_check", "close_issue"]);
// The tools that change the owner's decisions, from their own words: they always ask first.
const DEVELOP_DECISION_TOOLS = new Set(["remember", "update", "forget"]);
const DEVELOP_ENDED = { failed: "Failed", cancelled: "Cancelled", timed_out: "Timed out" };
const DEVELOP_EVENTS = {
  pull_opened: "Pull request opened", ci_failed: "CI failed", ci_passed: "CI passed",
  round_finished: "Maintenance round finished", step_failed: "Step failed", step_timed_out: "Step timed out",
  step_cancelled: "Step cancelled", auto_resumed: "Resumed on its own", plan_done: "Plan ended", issue_closed: "Issue closed",
  plan_started: "Waiting plan started", plan_not_started: "Waiting plan not started",
  release_published: "Release published", release_not_published: "Release not published",
  plan_drafted: "Plan drafted", plan_not_drafted: "Plan not drafted",
  // What wakes the session keeping watch besides (#1814).
  step_paused: "Step paused", person_needed: "Waits for a person", signoff_waits: "Sign-off waits",
  ci_cancelled: "CI cancelled", conflict: "Conflicts", rounds_ran_out: "Rounds ran out", resume_coming: "Resumes soon",
  main_failed: "Default branch failed", peer_away: "Peer away", upgrade_refused: "Upgrade refused",
  capacity: "Capacity", step_queued: "Step queued", step_overdue: "Step overdue", plan_waits_long: "Plan waits long",
  issue_left_open: "Issue left open", epic_done: "Sub-issues all closed", restarted: "Boss restarted",
};
// What the watch's looks read, as its view names them (`problems`).
const DEVELOP_WATCH_LOOKS = {
  main: "the default branches' workflows", issues: "the step issues left open",
  epics: "the issues whose sub-issues are all closed",
};
const DEVELOP_NO_CODEX = "a lead reads through the lead tools, which Codex tasks can't use here";
// How long a deletion can be undone when the agent doesn't say (it does: `undo_ms`).
const DEVELOP_UNDO_MS = 10 * 60 * 1000;
const DEVELOP_BUSY = {
  pin: "Pinning…", unpin: "Unpinning…", archive: "Archiving…", restore: "Restoring…", delete: "Deleting…",
};
// About's Where it runs (#1849), in bullets: the folder, where the lead runs and what it reads.
const DEVELOP_HINT_HERE = [
  "A folder this agent shares that is linked to a repository.",
  "The lead reads a fresh checkout of its default branch.",
  "It can't edit files, run commands, merge or release.",
];
const developHintOn = (peer) => [
  `A folder ${peer} shares with this agent that is linked to a repository.`,
  `The lead runs on ${peer} and reads its clone of the folder, read-only, as a task there does.`,
  "Its tool calls run on this agent, which asks you first as the session says and keeps the session's budgets.",
];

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
  const folders = (repos ?? []).filter((r) => r?.name && r.slug)
    .map((r) => ({ name: r.name, slug: r.slug, ...(r.host ? { host: r.host } : {}) }));
  const wanted = trackerRepo?.toLowerCase();
  const preferred = folders.find((f) => wanted && f.slug.toLowerCase() === wanted) ?? folders[0];
  return { folders, preferred: preferred?.name ?? "" };
}

/** The folders peer `p` (as the agent lists it for a lead) shares, as developFolders takes them. */
function developPeerFolders(p) {
  return (p?.folders ?? []).map((f) => ({ name: f.name, slug: f.slug ?? f.repo, host: f.host }));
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
  const linked = peer ? developPeerFolders(peer) : repos;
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

/** A new session's lead starts with the settings the last session started with, none of them
 * chosen in this form. */
function developStartNew() {
  const last = developLastLead();
  developState.chose = { where: null, folder: null };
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

/** For agents that don't send `made`: the issues filed and plans run in the loaded
 * messages' tool calls, each once. */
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

/** The end of a kept plan's start event, as in start_item in src/ui/develop/routes.rs. */
function developAfterItem(after) {
  if (!Number.isInteger(after?.number) || typeof after.repo !== "string" || !after.repo) return null;
  const item = `${after.repo.toLowerCase()}#${after.number}`;
  if (after.kind === "issue") return `issue ${item} closed as completed.`;
  return after.kind === "pull_request" ? `pull request ${item} merged.` : null;
}

/** Whether a failed run_plan_after call may have kept its plan all the same, by its result, as
 * outcome_unknown in src/ui/develop/tools.rs. */
function developOutcomeUnknown(result) {
  const text = result ?? "";
  if (!/^run_plan_after (timed out after|was cancelled after|hadn't answered when the turn ended,|broke after) /.test(text)
    || text.includes(" s after it was called: ")) return false;
  const late = text.split(", which the model didn't read:\n")[1];
  return late === undefined || late.startsWith("{");
}

/** Show in Tasks (#2332, #4024). Only the server sees all approvals, results and pending
 * starts on a paged read. Its null is authoritative too. */
function developKeptAt(approval, session) {
  if (approval?.tool !== "run_plan_after" || approval.state !== "approved") return null;
  const target = approval.tasks;
  if (target !== undefined) {
    if (Number.isInteger(target?.plan)) return { plan: target.plan };
    return typeof target?.waiting === "string" && developState.waiting.some((w) => w.id === target.waiting)
      ? { waiting: target.waiting } : null;
  }
  // Only an older agent's whole conversation can use the original answer/event lookup.
  const messages = session?.messages ?? [];
  if (session?.limit != null || session?.total != null || session?.next != null || session?.earlier_tasks
    || messages.some((m) => m.at != null || m.approval?.tasks !== undefined || developRowLeavesOut(m))) return null;
  const changes = messages.flatMap((m, at) => (m.tools ?? [])
    .filter((call) => call.name === "run_plan_after" && !call.error)
    .map((call) => ({ at, arguments: call.arguments, result: developResult(call.result) })));
  const answers = changes.filter(({ at }) => messages[at].role === "owner" && messages[at].answers === approval.id);
  if (answers.length !== 1) return null;
  const [{ at, result }] = answers;
  if (Number.isInteger(result?.plan)) return { plan: result.plan };
  if (typeof result?.waiting !== "string") return null;
  if (developState.waiting.some((w) => w.id === result.waiting)) return { waiting: result.waiting };
  const item = developAfterItem(result.after);
  if (!item) return null;
  const answered = new Set(messages.filter((m) => m.role === "owner").map((m) => m.answers));
  // An approval without its answer, a result cut before its trigger, or a call that may have kept
  // a plan after its model stopped waiting can be another wait for it.
  const unresolved = [
    ...messages.flatMap((m) => m.tools ?? [])
      .filter((call) => call.name === "run_plan_after" && call.error && developOutcomeUnknown(call.result)),
    ...messages.map((m) => m.approval)
      .filter((other) => other?.tool === "run_plan_after" && other.state === "approved" && !answered.has(other.id)),
    ...changes.filter((c) => c.result && !c.result.waiting && !Number.isInteger(c.result.plan)),
  ];
  for (const { arguments: args } of unresolved) {
    const number = String(args?.[result.after.kind] ?? "").trim().replace(/^#+/, "");
    const repo = args?.repo?.trim().toLowerCase();
    if (Number(number) === result.after.number && (!repo || repo === result.after.repo.toLowerCase())) return null;
  }
  const same = changes.filter((c) => c.result?.waiting && developAfterItem(c.result.after) === item);
  const plan = same.length === 1 ? developStartedAs(messages, at, item) : null;
  return plan === null ? null : { plan };
}

/** The plan a kept plan waiting for `item` (developAfterItem) started as, as `messages` told the
 * session: its Waiting plan started event says "The plan you kept with run_plan_after started
 * as plan 9 (run r9): issue acme/app#5 closed as completed."; null when none did. */
function developStartedAs(messages, answer, item) {
  const said = /^The plan you kept with run_plan_after started as plan (\d+) \(run [^)]+\): (.+)$/;
  let plan = null;
  for (const m of messages.slice(answer + 1)) {
    for (const e of m.events ?? []) {
      if (e.kind !== "plan_started" || e.at_ms < messages[answer].at_ms) continue;
      const found = said.exec(e.text ?? "");
      if (!found || found[2].toLowerCase() !== item) continue;
      if (plan !== null) return null;
      plan = Number(found[1]);
    }
  }
  return plan;
}

/** How plan `plan` stands, from its steps in Tasks: the worst of their statuses (the closed set,
 * ui/app/12-status.js); gone when Tasks no longer has it (cleared). */
function developPlanStatus(plan, tasks) {
  const steps = (tasks ?? []).filter((t) => t.plan === plan);
  if (!steps.length) return "gone";
  return statusRollUp(steps.map(statusOfTask)).worst;
}

/** Why the owner can't send to the lead now, in plain words; "" when they can. `where`: where
 * the lead may run with the provider chosen ("" nowhere), `peer` if on a peer; `here`: whether
 * a lead runs on this agent (`developHere`). */
function developBlocked({ session, folders, providers, where = "local", peer = null, here = null }) {
  if (session?.turn) return "The lead is answering. Wait for its reply, or cancel the turn.";
  // Approved (#2349): this agent makes the change, and what came of it is the lead's next turn.
  if (session?.waiting?.approving) return "This agent is making the change you approved: the lead answers once it's made.";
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
    session.watch?.keeping ? "Keeps watch" : null,
  ].filter(Boolean).join(" · ");
}

/** The events that wait for the open session's lead, and when it wakes with them; "" when none
 * wait. While its watch's turns are spent, it wakes when they go on. */
function developPendingWords(session) {
  const follow = session?.follow;
  if (!follow?.pending) return "";
  const count = (n, one) => `${n} ${one}${n === 1 ? "" : "s"}`;
  const budget = session.watch?.keeping ? session.watch.budget : null;
  const when = session.waiting ? "once you answer its request"
    : session.turn ? "after its current turn"
      : budget?.spent && budget.goes_on_ms ? `at ${stamp(budget.goes_on_ms)}, when its turns go on`
        : follow.wake_ms ? `at ${stamp(follow.wake_ms)}` : "soon";
  return `${count(follow.pending, "event")} wait${follow.pending === 1 ? "s" : ""}: the lead wakes with them ${when}`
    + `${follow.held ? " (it woke 12 times in the last hour)" : ""}.`;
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
  const pending = developPendingWords(session);
  if (pending) words.push(pending);
  return words.join(" ");
}

/** Where the turns of a session keeping watch run (its watch's `runs_on`), in words. */
function developWatchWhere(watch) {
  if (watch?.runs_on === "peer") return `on ${watch.peer}, where this session's lead runs`;
  if (watch?.runs_on === "executor") return "on this agent's executor";
  return "on this agent with the profile's own sign-in, taking no worker's slot";
}

/** What the session keeping watch does now: since when, where its turns run and what waits for
 * its lead; or that it is paused. "" when it doesn't keep watch. */
function developWatchWords(session) {
  const watch = session?.watch;
  if (!watch?.keeping) return "";
  if (watch.paused) return "Paused: nothing the boss runs wakes the lead, and what waited was dropped. Resume watch sweeps at once.";
  const words = [`Keeps watch over everything the boss runs since ${stamp(watch.since_ms)}: its turns run ${developWatchWhere(watch)}.`];
  const pending = developPendingWords(session);
  if (pending) words.push(pending);
  return words.join(" ");
}

/** The watch's turns a day (its view's `budget`) in words: what it used today of its share of
 * the lead's; once spent, whose turns are spent and when it goes on (`spent`). */
function developBudgetWords(budget) {
  if (!budget) return { text: "", spent: false };
  const lead = budget.lead_turns_per_day;
  if (budget.spent) {
    const most = budget.most_today;
    const whose = budget.lead_spent && budget.turns_today < most
      ? `The lead's ${lead} turns for today are spent`
      : `Its ${most} turn${most === 1 ? " for today is" : "s for today are"} spent`;
    const when = budget.goes_on_ms ? stamp(budget.goes_on_ms) : "the start of the next day (UTC)";
    return { text: `${whose}: what happens waits, and it goes on at ${when} with what happened meanwhile.`, spent: true };
  }
  const share = budget.turns_per_day > budget.most_today
    ? `its ${budget.turns_per_day} a day, held to the lead's ${lead}`
    : `a share of the lead's ${lead} a day`;
  return { text: `Turns today: ${budget.turns_today} of ${budget.most_today} (${share}).`, spent: false };
}

/** When the session keeping watch last swept for what makes no event, and when it sweeps next. */
function developSweepWords(watch) {
  if (!watch?.keeping || watch.paused) return "";
  const last = watch.swept_ms ? `last at ${stamp(watch.swept_ms)}` : "none yet";
  const next = watch.next_sweep_ms ? `, the next at ${stamp(watch.next_sweep_ms)}` : "";
  return `Every 30 minutes it sweeps for what makes no event: ${last}${next}.`;
}

/** What the watch's last looks couldn't read (its view's `problems`), a line each. */
function developWatchProblems(problems) {
  return Object.entries(problems ?? {}).map(([what, why]) => `Couldn't read ${DEVELOP_WATCH_LOOKS[what] ?? what}: ${why}`);
}

/** Session `id`'s title, to name the session keeping watch. */
function developWatchingTitle(id) {
  return developFindSession(id)?.title || (developState.open?.id === id ? developState.open.title : "") || "Untitled";
}

/** What the open session wakes on, in words: what it made, or everything the boss runs; and,
 * when another session keeps watch, that only one does. */
function developScopeWords(session) {
  const watch = session?.watch;
  if (!watch) return "";
  if (watch.keeping) {
    return `This session keeps watch over everything the boss runs${watch.paused ? "; its watch is paused" : ""}.`;
  }
  const words = ["This session wakes on what it made: the plans it ran, their pull requests and the issues it filed."];
  if (watch.watching) {
    words.push(`“${developWatchingTitle(watch.watching)}” keeps watch, and only one session does: stop it there to keep watch with this one.`);
  } else if (watch.stopped_ms) {
    words.push(`It stopped keeping watch at ${stamp(watch.stopped_ms)}.`);
  }
  return words.join(" ");
}

/** Where a thing the watch did can be seen, from its `link`: on GitHub, or on the page (a plan,
 * a task, a run, or a session). */
function developDidTarget(link) {
  const text = String(link ?? "");
  if (/^https:\/\//.test(text)) return { kind: "github", href: text };
  const page = /^#(plan|task|run|develop)-(.+)$/.exec(text);
  if (!page) return { kind: "none" };
  const [, kind, id] = page;
  if (kind === "plan" || kind === "task") return /^\d+$/.test(id) ? { kind, id: Number(id) } : { kind: "none" };
  return { kind: kind === "develop" ? "session" : "run", id };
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

/** What a session wakes on, as the list says it (`scope`), or as its view does (`watch`). */
function developKeepsWatch(s) {
  return s.watch ? Boolean(s.watch.keeping) : s.scope === "everything";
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
    messages: session.total ?? (Array.isArray(session.messages) ? session.messages.length : session.messages),
    waiting: Boolean(session.waiting),
    running: Boolean(session.turn),
    state: session.turn ? "answering" : session.waiting ? "waiting" : "idle",
    last_activity_ms: developLastActivity(session),
  };
}

// ---------- loading ----------

const DEVELOP_PAGE = 20;

/** Keep previously drawn summaries, but take their Tasks destinations from this read. */
function developRefreshTargets(rows, targets) {
  return rows.map((row) => {
    const approval = row.approval;
    if (!approval || !Object.hasOwn(targets, approval.id)) return row;
    return { ...row, approval: { ...approval, tasks: targets[approval.id] } };
  });
}

/** Keep the chronology used by approval results and the list's last activity. The feed
 * draws it in reverse. */
async function developPage(id, cursor = null) {
  const current = developState.open;
  const held = !cursor && current?.id === id && current.limit ? current.messages.length : 0;
  const session = `/api/develop/sessions/${encodeURIComponent(id)}`;
  const path = `${session}?limit=${Math.max(DEVELOP_PAGE, Math.min(100, held))}`;
  const page = await api(cursor ? `${path}&cursor=${encodeURIComponent(cursor)}` : path);
  if (page.limit != null || page.messages[0]?.at != null) page.messages = [...page.messages].reverse();
  // The server caps a refresh at 100. Keep earlier pages only where they still join
  // the refreshed one: dropping old messages from a session changes their indices.
  if (held && page.next && page.messages.length) {
    const opened = (m) => {
      const detail = developState.messageDetails.get(m.at);
      return m.approval && (detail?.open || detail?.loading);
    };
    // The refresh can start after every message held. With a request open there, read the
    // messages between, back to the last one held: only a message both have joins them.
    const last = current.messages.at(-1);
    while (page.next && page.messages[0].at > last.at && current.messages.some(opened)) {
      const missing = Math.min(100, page.messages[0].at - last.at);
      const between = await api(`${session}?limit=${missing}&cursor=${encodeURIComponent(page.next)}`);
      if (!between.messages.length) break;
      page.messages = [...[...between.messages].reverse(), ...page.messages];
      page.next = between.next;
    }
    const first = page.messages[0];
    const overlap = current.messages.findIndex((m) => m.at === first.at && m.at_ms === first.at_ms && m.role === first.role);
    if (overlap > 0) {
      const earlier = current.messages.slice(0, overlap);
      if (held > DEVELOP_PAGE || earlier.some(opened)) {
        page.messages = [...developRefreshTargets(earlier, page.earlier_tasks ?? {}), ...page.messages];
        page.next = current.next;
      }
    }
  }
  return page;
}

async function developEarlier(session, button) {
  if (session !== developState.open || session.loadingEarlier) return;
  session.loadingEarlier = true;
  const restore = markBusy(button, "Loading…");
  $("#develop-error").textContent = "";
  try {
    const page = await developPage(session.id, session.next);
    if (session !== developState.open) return;
    const focus = document.activeElement === button;
    const before = session.messages.length;
    const oldest = session.messages[0].at;
    session.messages = [...page.messages.filter((m) => m.at < oldest), ...session.messages];
    session.next = page.next;
    if (session.made === undefined) renderDevelopMade();
    renderDevelopFeed();
    if (focus) {
      const first = $("#develop-feed").querySelectorAll(".develop-msg")[before];
      first?.setAttribute("tabindex", "-1");
      first?.focus();
    }
  } catch (err) {
    if (session === developState.open) $("#develop-error").textContent = err.message;
  } finally {
    session.loadingEarlier = false;
    restore();
  }
}

/** Loads the sessions, how they are kept, the budgets and the open session (at first, the
 * latest one; an archived one stays open), and again the archived sessions and the search
 * while the list shows them. `listOnly`, as the page loads or a session changes while the Lead
 * tab isn't chosen (#3182), reads only the sessions' list: the settings and the open session,
 * with its newest messages, wait until the tab is (developShown). */
async function loadDevelop(listOnly = false, listRead = null) {
  const seq = ++developState.seq;
  developState.peersKey = developPeersKey();
  const sessions = listRead ?? api("/api/develop/sessions");
  developState.listRead = listOnly ? sessions : null;
  if (listOnly) {
    try {
      const list = await sessions;
      if (seq !== developState.seq) return;
      developDrawList(list);
      renderDevelop();
    } catch (err) {
      if (developState.listRead === sessions) developState.listRead = null;
      if (seq === developState.seq && !authLost) $("#develop-error").textContent = err.message;
    }
    return;
  }
  try {
    const [list, settings] = await Promise.all([sessions, api("/api/develop/settings")]);
    if (seq !== developState.seq) return;
    const wanted = developState.chosen ? developState.open?.id : list.sessions[0]?.id;
    const listed = wanted && (list.sessions.some((s) => s.id === wanted) || developState.open?.archived_ms);
    const open = listed
      ? await developPage(wanted).catch((err) => {
        if (err.status === 404) return null;
        throw err;
      })
      : null;
    if (seq !== developState.seq) return;
    developDrawList(list);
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

/** Keeps what GET /api/develop/sessions answered (`list`): the sessions, how they are kept, the
 * budgets and where a lead may run. */
function developDrawList(list) {
  developState.sessions = list.sessions;
  developState.kept = list.kept ?? null;
  developState.limits = list.limits;
  developState.peers = list.peers ?? [];
  developState.here = list.here ?? null;
  developState.listed = true;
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
    const open = await developPage(id);
    if (seq !== developState.seq) return;
    developState.open = open;
    renderDevelop();
  } catch (err) {
    if (seq === developState.seq) $("#develop-error").textContent = err.message;
  }
}

/** Shows `session` (as the agent answered with it) as the open session. A change's answer has
 * the whole conversation: over a page of it, the session's state shows at once with the
 * messages shown, and the page is read again (#3182), keeping Show earlier and the messages'
 * toggles. */
function developShow(session) {
  const seq = ++developState.seq;
  developState.chosen = true;
  const shown = developState.open;
  const paged = session.limit == null && shown?.id === session.id && shown.limit != null;
  if (paged) {
    const targets = Object.fromEntries(session.messages.filter((m) => m.approval?.tasks !== undefined)
      .map((m) => [m.approval.id, m.approval.tasks]));
    // The change's reply can end a waiting request without adding a message. Show
    // the reason now, even if the page refresh is slow or fails.
    const messages = developRefreshTargets(shown.messages, targets).map((row) => {
      if (row.approval?.state !== "waiting") return row;
      const saved = session.messages[row.at];
      if (saved?.approval?.id !== row.approval.id || saved.approval.state !== "ended") return row;
      return { ...row, text: saved.text, approval: saved.approval };
    });
    developState.open = { ...session, messages, total: shown.total, next: shown.next, limit: shown.limit };
  } else {
    developState.open = session;
  }
  developRemember(session);
  renderDevelop();
  if (!paged) return null;
  return developPage(session.id).then((page) => {
    if (seq !== developState.seq) return;
    developState.open = page;
    renderDevelop();
  }, (err) => {
    if (seq === developState.seq && !authLost) $("#develop-error").textContent = err.message;
  });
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
  loadDevelop(developHidden());
}

/** Whether the Lead tab isn't chosen, so a load reads only the sessions' list (#3182). */
function developHidden() {
  return $("#develop-view")?.hidden === true;
}

/** This agent's linked repositories (`github`) loaded: a new session's Folder lists them, and
 * its project may have waited for them (developPickProject). */
function developFoldersLoaded() {
  if (!developHidden() && typeof updateComposer === "function") updateComposer();
}

// ---------- drawing ----------

function renderDevelop() {
  if (developState.drawnSession !== (developState.open?.id ?? null)) developState.messageDetails.clear();
  renderDevelopSessions();
  renderDevelopLead();
  renderDevelopFollow();
  renderDevelopWatch();
  renderDevelopMade();
  renderDevelopTurn();
  renderDevelopUsage();
  renderDevelopFeed();
  if (typeof renderDevelopFactory === "function") renderDevelopFactory();
  if (typeof updateComposer === "function") updateComposer();
}

function developSetText(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

/** `list`'s bullets: an item for each of `lines`, each word with a hyphen whole on its line (a
 * peer's name, read-only); drawn again only when they change. */
function developSetBullets(list, lines) {
  if (JSON.stringify([...list.children].map((item) => item.textContent)) === JSON.stringify(lines)) return;
  list.replaceChildren(...lines.map((line) => el("li", {}, wholeWords(line))));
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
      type: "button", class: "btn small", "data-focus": "undo", ...drawnBusy(undo.undoing), onclick: developUndoDelete,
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
    developKeepsWatch(s) ? el("span", { class: "badge neutral", text: "Keeps watch" }) : null,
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
    "aria-describedby": `${head}-t`, ...drawnBusy(busy), disabled: !busy && Boolean(more.why), title: more.why || null,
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
        type: "button", class: "btn small", "data-focus": `${renaming.id}:cancel-title`, ...drawnBusy(renaming.saving),
        onclick: developCancelRename,
      }, "Cancel"),
      el("button", {
        type: "button", class: "btn small primary", "data-focus": `${renaming.id}:save-title`, ...drawnBusy(renaming.saving),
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
    developSetBullets($("#develop-lead-hint"), lead.peer ? developHintOn(lead.peer) : DEVELOP_HINT_HERE);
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
    developPickProject();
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

/** The agents ready for a lead with `provider`, as Runs on lists them, each with its folders
 * linked to a repository: { where, folders }. */
function developReadyAgents(provider) {
  const here = developHere(developState.here, state.me?.providers);
  return developTargets(provider, here, developState.peers, state.peers).filter((t) => !t.disabled).map((t) => {
    const linked = t.value === "local" ? github?.repos
      : developPeerFolders(developState.peers.find((p) => p.name === t.value));
    return { where: t.value, folders: developFolders(linked).folders };
  });
}

/** The first of `agents` with a folder linked to one of `project`'s repositories, which are
 * tried in the order their changes land: { where, folder }, or null. */
function developLinkedTo(project, agents) {
  for (const repo of project.repos) {
    for (const { where, folders } of agents) {
      const folder = folders.find((f) => projectRepoIs(repo, f.slug, f.host));
      if (folder) return { where, folder: folder.name };
    }
  }
  return null;
}

/** Puts the new session's lead in a folder linked to its project, when the project is chosen
 * and each time the lead is drawn: the folder it has, else one where it runs, else one of a
 * ready agent. What the owner chose in this form stays: when that isn't linked, or no ready
 * agent has such a folder, it says so beside Project. */
function developPickProject() {
  const { lead, chose } = developState;
  const folder = $("#develop-folder");
  if (chose.where !== lead?.where) chose.where = null;
  if (chose.folder !== folder.value) chose.folder = null;
  const project = (state.projects ?? []).find((p) => p.name === $("#develop-project")?.value);
  if (!project || !lead) return developSayProject("");
  // With none ready, the folders listed are this agent's, where the lead can't run.
  const folders = lead.where === "" ? [] : lead.folders;
  const linked = (list) => developLinkedTo(project, [{ where: lead.where, folders: list }]);
  if (linked(folders.filter((f) => f.name === folder.value))) return developSayProject("");
  const own = linked(folders);
  if (own && chose.folder === null) {
    folder.value = own.folder;
    developUnwant("folder");
    return developSayProject("");
  }
  // This agent's folders load on their own: until then, when it is ready, whether it has the
  // one to choose isn't known, wherever the lead is now.
  if (!own && !github && lead.targets.some((t) => t.value === "local" && !t.disabled)) return developSayProject("");
  const pick = own ?? developLinkedTo(project, developReadyAgents(lead.provider));
  if (pick && chose.where === null && chose.folder === null) return developRunLeadIn(pick);
  // Nor is whether any agent has one, until the peers are listed too.
  if (!pick && !(developState.listed && github)) return developSayProject("");
  return developSayProject(developProjectWords(project, lead, folder.value, pick), pick);
}

/** Chooses agent `where` in Runs on and its `folder` in Folder, for the page. */
function developRunLeadIn({ where, folder }) {
  developState.chose = { where: null, folder: null };
  developState.want = { ...developState.want, where, folder };
  developState.leadKey = "";
  renderDevelopLead();
}

/** Why the lead isn't in a folder linked to `project`: its agent (`lead`) or the `folder`
 * chosen there has none, and `pick` ({ where, folder }) is the one to use; or no ready agent
 * has one, and what to do. A ready agent that has one but runs only another provider isn't in
 * Runs on, so it is named with that provider. */
function developProjectWords(project, lead, folder, pick) {
  const linked = `linked to ${project.name}'s repositories`;
  const has = (p) => `${p.where === "local" ? "this agent" : p.where} has ${p.folder}`;
  if (pick?.where === lead.where) return `${folder} isn't ${linked}: ${has(pick)}.`;
  if (pick) return `${lead.where === "local" ? "This agent" : lead.where} has no folder ${linked}: ${has(pick)}.`;
  for (const { value, usable } of lead.providers) {
    const other = usable && value !== lead.provider ? developLinkedTo(project, developReadyAgents(value)) : null;
    if (other) {
      return `No ready agent that runs ${providerLabel(lead.provider)} has a folder ${linked}. With `
        + `${providerLabel(value)}, ${has(other)}: choose ${providerLabel(value)} in Provider to use it.`;
    }
  }
  return `No ready agent has a folder ${linked}: share one, or start a peer that has one.`;
}

/** Says `words` beside Project ("" for nothing), with Use it when there is an `offer` for it
 * to choose. Project takes the focus from a Use it that hides. */
function developSayProject(words, offer = null) {
  const use = $("#develop-project-use");
  if (!use) return;
  developState.offer = offer;
  developSetText($("#develop-project-note"), words);
  if (!offer && document.activeElement === use) $("#develop-project").focus();
  use.hidden = !offer;
}

/** Develop on project `name` (its card in Settings): leaves Settings for a new session on the
 * Develop tab with the project chosen, on an agent with a folder linked to it. */
function developOnProject(name) {
  if (typeof settingsRoute === "function" && settingsRoute(location.hash).open) {
    location.hash = "";
    if (typeof settingsApply === "function") settingsApply(location.hash, false);
  }
  document.querySelector('[data-mode="develop"]')?.click();
  const select = $("#develop-project");
  // The last form's project chooses nothing in this one.
  if (select) select.value = "";
  developOpen(null);
  // Opening it dropped what the tab was still loading, such as the peers a lead may run on.
  loadDevelop();
  if (!select || !(state.projects ?? []).some((p) => p.name === name)) return;
  select.value = name;
  developPickProject();
  if (typeof updateComposer === "function") updateComposer();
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

/** The open session's follow-through: what it follows and when the lead wakes, and Pause. While
 * it keeps watch, its watch says so instead (Pause watch is follow-through's pause). */
function renderDevelopFollow() {
  const session = developState.open;
  $("#develop-follow").hidden = !session?.follow || Boolean(session.watch?.keeping);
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

/** What keeping watch costs a day on Copilot (#2332), as the session's watch estimates it
 * (`estimate`: the model its turns run on, the premium requests a turn on it counts as, the
 * turns a day and their premium requests, and a lighter model's): at the turns a day in the
 * field (`turns`, as typed, when the lead's turns allow them), `cost`, or that it isn't known;
 * and for a model above one premium request a turn, `lighter`, the model it suggests, which a
 * new session takes. Both "" without an estimate (on Claude, which bills its own price). */
function developWatchCost(session, turns) {
  const estimate = session?.watch?.estimate;
  if (!estimate) return { cost: "", lighter: "" };
  const most = developState.settings?.settings?.turns_per_day ?? Infinity;
  const typed = /^\d+$/.test(turns.trim()) ? Number(turns.trim()) : 0;
  const days = typed >= 1 && typed <= most ? typed : estimate.turns_per_day;
  const n = (x) => Number(x.toFixed(2)).toLocaleString();
  const requests = (x) => `${n(x)} premium request${Number(x.toFixed(2)) === 1 ? "" : "s"}`;
  // The agent's count at the turns it estimated for; at others, the same product.
  const perDay = (x, counted) => (days === estimate.turns_per_day && counted != null ? counted : x * days);
  const model = estimate.model ?? "the default model";
  if (estimate.multiplier == null) {
    return {
      cost: `What keeping watch costs a day isn't known: Proofkin doesn't know how many premium requests a turn on ${model} counts as.`,
      lighter: "",
    };
  }
  const costs = session.watch.keeping ? "costs" : "would cost";
  const cost = `Keeping watch ${costs} up to ${requests(perDay(estimate.multiplier, estimate.premium_requests_per_day))} a day: `
    + `${days.toLocaleString()} turn${days === 1 ? "" : "s"} on ${model}, each counting as ${requests(estimate.multiplier)}.`;
  const light = estimate.lighter;
  const lighter = light
    ? `A lighter model, ${light.model}, would cost up to ${requests(perDay(light.multiplier, light.premium_requests_per_day))} a day, `
      + `each turn counting as ${requests(light.multiplier)}. A session keeps its model: to keep watch on ${light.model}, start a new session with it.`
    : "";
  return { cost, lighter };
}

/** The open session's watch (#1814): what it wakes on, in its settings; while it keeps watch,
 * Pause watch (or Resume watch) and Stop keeping watch, what it does now, its turns today and
 * its sweeps; and what it did. All hidden for an agent whose sessions have no watch. */
function renderDevelopWatch() {
  renderDevelopScope();
  const session = developState.open;
  const watch = session?.watch ?? null;
  const keeping = Boolean(watch?.keeping);
  $("#develop-watch").hidden = !keeping;
  if (keeping) {
    const busy = developState.following;
    const scoping = developState.scoping?.id === session.id ? developState.scoping.doing : null;
    const pause = $("#develop-watch-pause");
    developSetText(pause, busy === "pausing" ? "Pausing…" : busy === "resuming" ? "Resuming…"
      : watch.paused ? "Resume watch" : "Pause watch");
    pause.setAttribute("data-icon", watch.paused ? "run" : "pause");
    pause.disabled = Boolean(busy) || Boolean(scoping);
    const stop = $("#develop-watch-stop");
    developSetText(stop, scoping === "stopping" ? "Stopping…" : "Stop keeping watch");
    stop.disabled = Boolean(busy) || Boolean(scoping);
    developSetText($("#develop-watch-now"), developWatchWords(session));
    const budget = developBudgetWords(watch.budget);
    const line = $("#develop-watch-budget");
    developSetText(line, budget.text);
    line.className = budget.spent ? "small warn-text" : "small";
    developSetText($("#develop-watch-sweep"), developSweepWords(watch));
    const problems = developWatchProblems(watch.problems);
    const list = $("#develop-watch-problems");
    if (JSON.stringify(problems) !== JSON.stringify([...list.children].map((li) => li.textContent))) {
      list.replaceChildren(...problems.map((text) => el("li", { class: "warn-text", text })));
    }
  }
  renderDevelopDid(session);
}

/** What the open session wakes on, in its settings: What it made or Everything the boss runs
 * (saved at once, as Changes is), where its turns run and its turns a day, with what keeping
 * watch costs a day and a lighter model to keep watch with (developWatchCost), and Save watch
 * settings while it keeps watch and they changed; the agent's refusal in its words, and Open
 * for the session keeping watch it names. */
function renderDevelopScope() {
  const session = developState.open;
  const watch = session?.watch ?? null;
  $("#develop-scope").hidden = !watch;
  if (!watch) return;
  const id = session.id;
  const scoping = developState.scoping?.id === id ? developState.scoping.doing : null;
  const keeping = Boolean(watch.keeping);
  const chosen = scoping === "starting" ? "everything" : scoping === "stopping" ? "made" : keeping ? "everything" : "made";
  for (const radio of document.querySelectorAll('input[name="develop-scope"]')) {
    radio.checked = radio.value === chosen;
    radio.disabled = Boolean(scoping);
  }
  developSetText($("#develop-scope-now"), scoping === "starting" ? "Starting to keep watch…"
    : scoping === "stopping" ? "Stopping its watch…" : developScopeWords(session));
  const form = developWatchForm(session);
  $("#develop-watch-runs-on-field").hidden = Boolean(session.peer);
  const runsOn = $("#develop-watch-runs-on");
  runsOn.value = form.runsOn;
  runsOn.disabled = Boolean(scoping);
  const turns = $("#develop-watch-turns");
  if (turns.value !== form.turns) turns.value = form.turns;
  turns.disabled = Boolean(scoping);
  const lead = developState.settings?.settings?.turns_per_day;
  if (lead) turns.setAttribute("max", String(lead));
  developSetText($("#develop-watch-turns-hint"), lead
    ? `Its own, a share of the lead's ${lead} turns a day.` : "Its own, a share of the lead's turns a day.");
  const cost = developWatchCost(session, form.turns);
  for (const [id, text] of [["#develop-watch-cost", cost.cost], ["#develop-watch-lighter", cost.lighter]]) {
    $(id).hidden = !text;
    developSetText($(id), text);
  }
  const error = developState.scopeError?.id === id ? developState.scopeError : null;
  developSetText($("#develop-scope-error"), error?.text ?? "");
  if (error?.field === "turns") turns.setAttribute("aria-invalid", "true");
  else turns.removeAttribute("aria-invalid");
  const other = keeping ? null : error?.watching ?? watch.watching ?? null;
  const open = $("#develop-scope-watching");
  open.hidden = !other || other === id;
  developSetText(open, other ? `Open “${developWatchingTitle(other)}”` : "Open the session keeping watch");
  const changed = keeping && developWatchChanged(session, form);
  const cancel = $("#develop-watch-cancel");
  cancel.hidden = !changed;
  cancel.disabled = Boolean(scoping);
  const save = $("#develop-watch-save");
  save.hidden = !changed && scoping !== "saving";
  save.disabled = Boolean(scoping);
  developSetText(save, scoping === "saving" ? "Saving…" : "Save watch settings");
}

/** What the session did keeping watch, newest first, each with its link; drawn again only when
 * it changed. */
function renderDevelopDid(session) {
  const did = Array.isArray(session?.watch?.did) ? session.watch.did : [];
  $("#develop-did").hidden = !did.length;
  developSetText($("#develop-did-h"), `What it did keeping watch (${did.length})`);
  const key = JSON.stringify([session?.id ?? null, did]);
  if (key === developState.didKey) return;
  developState.didKey = key;
  $("#develop-did-list").replaceChildren(...did.map((d) => el("li", {},
    developDidNode(d, session), " · ", el("time", { text: stamp(d.at_ms) }))));
}

/** A thing the watch did, in its words, as a link to where it can be seen: GitHub (a new tab),
 * or the page's plan, task, run or session. */
function developDidNode(d, session) {
  const text = d.text ?? "";
  const target = developDidTarget(d.link);
  const button = (label, onclick) => el("button", { type: "button", class: "btn link", "aria-label": `${text}: ${label}`, onclick }, text);
  if (target.kind === "github") return externalLink(target.href, text, `${text}, on GitHub`);
  if (target.kind === "plan") return button(`show plan ${target.id} in Tasks`, () => developShowPlan(target.id));
  if (target.kind === "task") return button(`show task ${target.id} in Tasks`, () => showStep(target.id));
  if (target.kind === "run" && typeof openRun === "function") return button(`open run ${target.id}`, () => openRun(target.id));
  if (target.kind === "session" && target.id !== session?.id) return button("open its session", () => developOpen(target.id));
  return el("span", { text });
}

/** What was saved of the open session's watch, as its fields show it: where its turns run, and
 * its turns a day (by default, 100 within the lead's). */
function developWatchSaved(session) {
  const watch = session.watch ?? {};
  const lead = developState.settings?.settings?.turns_per_day ?? 100;
  return {
    runsOn: watch.runs_on === "executor" ? "executor" : "sign_in",
    turns: String(watch.budget?.turns_per_day ?? Math.min(100, lead)),
  };
}

/** The watch's fields as the owner typed them, else as saved. */
function developWatchForm(session) {
  const typed = developState.watchForm;
  return typed?.id === session.id ? typed : { id: session.id, ...developWatchSaved(session) };
}

/** Whether the watch's fields differ from what was saved. */
function developWatchChanged(session, form) {
  const saved = developWatchSaved(session);
  return (!session.peer && form.runsOn !== saved.runsOn) || form.turns.trim() !== saved.turns;
}

/** What keeping watch sends, from the fields (`form`): its turns a day, and where its turns run
 * for a session on this agent; or why it can't. */
function developWatchBody(session, form) {
  const turns = form.turns.trim();
  if (!/^\d+$/.test(turns) || Number(turns) < 1) {
    return { error: "Give its turns a day as a whole number, 1 or more." };
  }
  const body = { scope: "everything", turns_per_day: Number(turns) };
  if (!session.peer) body.runs_on = form.runsOn;
  return { body };
}

/** Chips for the issues the session filed (to GitHub, with their state) and the plans it ran
 * (to their card in Tasks, with their status). */
function renderDevelopMade() {
  const issueChip = (issue) => {
    const key = `${issue.repo ?? ""}#${issue.number}`;
    if (!developState.issues.has(key) && issue.repo) developIssueState(issue.repo, issue.number);
    const summary = developState.issues.get(key);
    const open = summary?.open;
    const title = issue.title || summary?.title;
    const words = open === true ? "open" : open === false ? "closed" : "";
    const label = `Issue #${issue.number}${title ? `, ${title}` : ""}, on GitHub`;
    // It may be on a GitHub Enterprise Server: no link until the tracker says its address.
    const url = issue.url ?? summary?.url;
    return el("li", { class: "develop-chip" },
      url ? externalLink(url, `#${issue.number}`, label) : el("span", { text: `#${issue.number}` }),
      title ? el("span", { class: "develop-chip-title", text: title }) : null,
      words ? el("span", { class: `badge ${open ? "ok" : "neutral"}`, text: words }) : null);
  };
  const planChip = ({ plan }) => {
    const status = developPlanStatus(plan, state.tasks);
    const gone = status === "gone";
    const steps = gone ? [] : state.tasks.filter((t) => t.plan === plan);
    return el("li", { class: "develop-chip" },
      gone ? el("span", { text: `Plan ${plan}` }) : el("button", {
        type: "button", class: "btn link", "aria-label": `Show plan ${plan} in Tasks`,
        onclick: () => developShowPlan(plan),
      }, `Plan ${plan}`),
      gone ? el("span", { class: "muted small", text: "cleared from Tasks" }) : statusNode(status),
      // Its steps rolled up in words, shown, not only on hover: "1 running · 1 done".
      gone ? null : el("span", { class: "muted small", text: statusRollUp(steps.map(statusOfTask))?.text ?? "" }));
  };
  const session = developState.open;
  const chips = [];
  if (session?.made !== undefined) {
    for (const item of session.made) {
      if (item.kind === "issue") chips.push(issueChip(item));
      if (item.kind === "plan") chips.push(planChip(item));
    }
  } else {
    const made = developMade(session?.messages?.map(developFullMessage));
    chips.push(...made.issues.map(issueChip), ...made.plans.map(planChip));
  }
  $("#develop-made").hidden = !chips.length;
  $("#develop-made-list").replaceChildren(...chips);
}

/** Asks GitHub (through the tracker) whether issue `number` is open, once a page. */
async function developIssueState(repo, number) {
  const key = `${repo}#${number}`;
  developState.issues.set(key, null);
  try {
    const res = await api(`/api/tracker/issues/${number}?repo=${encodeURIComponent(repo)}`);
    if (!res.issue) return;
    developState.issues.set(key, { open: res.issue.open, title: res.issue.title, url: res.issue.url });
    renderDevelopMade();
  } catch {
    // Its state stays unsaid.
  }
}

function developShowPlan(plan) {
  taskGroupsReveal(`plan:${plan}`);
}

/** The running turn: what the lead does now (polite, said once per change), since when, its
 * activity and Cancel turn; and the plans the lead is drafting, which hold no turn open. */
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
  developSetText($("#develop-drafting"), developDraftingWords(developState.open));
}

/** The plans `session`'s lead is drafting in the background (#2326), each "Drafting a plan for
 * #N (started HH:MM)"; "" when it drafts none. */
function developDraftingWords(session) {
  return (session?.drafting ?? [])
    .map((d) => `Drafting a plan${d.issue ? ` for ${d.issue}` : ""} (started ${stamp(d.started_ms)})`)
    .join(" · ");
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

/** The Tasks destination, pull request labels and current pricing are view data, not edits. */
function developDetailKey(row) {
  if (row.approval?.tool !== "run_plan_after") return JSON.stringify(row);
  return JSON.stringify({ ...row, pull_requests: undefined, cost: undefined, approval: { ...row.approval, tasks: undefined } });
}

function developFullMessage(row) {
  const detail = developState.messageDetails.get(row.at);
  if (!detail?.message || detail.summary !== developDetailKey(row)) return row;
  const message = detail.message;
  if (row.approval?.tool !== "run_plan_after") return message;
  return { ...message, pull_requests: row.pull_requests, cost: row.cost,
    approval: { ...message.approval, tasks: row.approval.tasks } };
}

async function developToggleMessage(at, button) {
  const session = developState.open;
  const row = session.messages.find((m) => m.at === at);
  const details = developState.messageDetails;
  const summary = developDetailKey(row);
  let detail = details.get(row.at);
  if (detail?.summary !== summary) {
    detail = { summary };
    details.set(row.at, detail);
  }
  if (detail.loading) return;
  if (!detail.message) {
    detail.loading = true;
    const restore = markBusy(button, "Loading…");
    $("#develop-error").textContent = "";
    try {
      const message = await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/messages/${row.at}`);
      if (message.at !== row.at || message.at_ms !== row.at_ms || message.role !== row.role
        || message.approval?.id !== row.approval?.id || message.approval?.tool !== row.approval?.tool
        || message.approval?.state !== row.approval?.state || message.answers !== row.answers
        || !message.text?.startsWith(row.text ?? "")) {
        throw new Error("The conversation changed. Open the session again.");
      }
      // A newer page replaces the row while this read is in flight. Never overwrite it.
      if (message.approval?.tasks !== undefined && developState.open?.messages.includes(row)) {
        row.approval.tasks = message.approval.tasks;
      }
      detail.message = message;
    } catch (err) {
      if (details.get(row.at) === detail) $("#develop-error").textContent = err.message;
      return;
    } finally {
      detail.loading = false;
      restore();
    }
  }
  if (details.get(row.at) !== detail) return;
  detail.open = !detail.open;
  const focus = document.activeElement === button;
  if (developState.open?.made === undefined) renderDevelopMade();
  renderDevelopFeed();
  if (focus) $(`#develop-message-${row.at}`)?.focus();
}

/** Whether message `row` of a page of the conversation, a summary, leaves out something its
 * whole message shows (src/ui/develop/pages.rs): the rest of its text, its tool calls, its
 * events, its images and attachments or its request's arguments. */
function developRowLeavesOut(row) {
  return Boolean(row.cut || row.tool_calls || row.event_count || row.image_count || row.attachment_count
    || row.approval?.arguments_left_out);
}

/** The conversation, a keyed list (reconcileList, #3184), newest first: a message not changed
 * since it was drawn keeps its node, a new one is added (and said by the screen reader, the feed
 * being a log), a changed one is replaced in its place; the focus stays where it was, and so
 * does what the owner is reading further down. */
function renderDevelopFeed() {
  const feed = $("#develop-feed");
  const session = developState.open;
  const messages = session?.messages ?? [];
  if (developState.drawnSession !== (session?.id ?? null)) {
    developState.drawnSession = session?.id ?? null;
    developState.drawn.clear();
    feed.replaceChildren();
    feed.scrollTop = 0;
  }
  if (!messages.length) {
    developState.drawn.clear();
    feed.replaceChildren(el("div", { class: "feed-empty" },
      el("h2", { text: session ? "No messages yet" : "A new lead session" }),
      el("p", { text: "Ask about the code, a pull request or the board, or say what to build: the lead reads the repository and your board, answers, and files issues and runs plans, asking you first unless you let it act on its own." })));
    return;
  }
  const nearTop = feed.scrollTop < 80;
  const anchor = nearTop ? null : developReadingPlace(feed);
  const top = feed.firstElementChild;
  const keys = developKeys(messages);
  // The Factory's suggestion for the session's work (ui/develop-factory.js, #3047), among them.
  const factory = typeof developFactoryPlace === "function" ? developFactoryPlace(session) : null;
  const full = { ...session, messages: messages.map(developFullMessage) };
  const items = [];
  const card = { key: factory?.key, draw: (old) => developFactoryNode(session, old) };
  for (let i = messages.length - 1; i >= 0; i--) {
    if (factory && i === factory.before - 1) items.push(card);
    items.push({ key: keys[i], draw: (old) => developMessageDrawn(session, full, i, keys[i], old) });
  }
  if (factory?.before === 0) items.push(card);
  if (session.next) {
    const earlier = (old) => old ?? developEarlierButton();
    items.push({ key: "earlier", draw: earlier });
  }
  const drawn = reconcileList(feed, items, {
    key: (item) => item.key,
    create: (item) => item.draw(null),
    update: (old, item) => item.draw(old),
  });
  const kept = new Set(items.map((item) => item.key));
  for (const key of [...developState.drawn.keys()]) if (!kept.has(key)) developState.drawn.delete(key);
  if (nearTop && drawn[0] !== top) feed.scrollTop = 0;
  else if (anchor?.node.isConnected) feed.scrollTop += anchor.node.getBoundingClientRect().top - anchor.top;
  return drawn;
}

/** Where the owner reads in the conversation `feed`: its first row in view and how far from the
 * top of the window it is, so drawing newer messages above it doesn't move it. Null where the
 * page can't tell. */
function developReadingPlace(feed) {
  if (typeof feed.getBoundingClientRect !== "function") return null;
  const top = feed.getBoundingClientRect().top;
  const node = [...feed.children].find((c) => c.getBoundingClientRect().bottom > top);
  return node ? { node, top: node.getBoundingClientRect().top } : null;
}

/** Show earlier, after the oldest message drawn: reads the session's earlier page. */
function developEarlierButton() {
  const earlier = el("button", { type: "button", class: "btn small", text: "Show earlier" });
  earlier.addEventListener("click", () => developEarlier(developState.open, earlier));
  return earlier;
}

/** Message `i` of `session` (`full`, each message as shown in full), keyed `key`: `old`, the
 * node drawn before, while what it is drawn from is the same; else a new one. */
function developMessageDrawn(session, full, i, key, old) {
  const row = session.messages[i];
  const detail = developState.messageDetails.get(row.at);
  const expanded = detail?.open && full.messages[i] !== row;
  const m = expanded ? full.messages[i] : row;
  const waiting = session.waiting?.id && m.approval?.id === session.waiting.id;
  // How the owner approved a request this page answered: its card's Try again sends it again.
  const approvedAs = developState.approvedAs.has(m.approval?.id) ? JSON.stringify(developState.approvedAs.get(m.approval.id)) : "";
  // Where an approved run_plan_after's plan is in Tasks, which its card's Show in Tasks goes to;
  // and the repository its #N are numbers of, which its pull requests are named by.
  const kept = JSON.stringify(developKeptAt(m.approval, full));
  const drawnFrom = `${JSON.stringify(m)}|${Boolean(expanded)}|${waiting ? "waiting" : ""}|${session.watch?.keeping ? "watch" : ""}|${approvedAs}|${kept}|${session.mentions_repo ?? ""}`;
  if (old && developState.drawn.get(key) === drawnFrom) return old;
  const fresh = developMessageNode(m, full);
  if (row.at != null && (expanded || developRowLeavesOut(row))) {
    const count = (row.attachment_count ?? 0) + (row.image_count ?? 0);
    const files = count ? ` (${count} attachment${count === 1 ? "" : "s"})` : "";
    const toggle = el("button", {
      type: "button", class: "btn small", id: `develop-message-${row.at}`, "aria-expanded": String(Boolean(expanded)),
      text: expanded ? "Show summary" : `Show message${files}`,
    });
    toggle.addEventListener("click", () => developToggleMessage(row.at, toggle));
    fresh.querySelector(".msg-body").append(toggle);
  }
  developState.drawn.set(key, drawnFrom);
  return fresh;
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

/** What message `m` of `session` links, as a chat message does (chatRefs): its #N to the
 * tracker's issues, each the agent says is a pull request named and linked as one (#2332). The
 * agent lists them in the message's `pull_requests`, numbers of the session's `mentions_repo`,
 * which must be the repository the page links #N to. In a project's session a #N is the
 * project's: when that isn't the tracker's it links to the project's repository, on the host
 * `mentions_repo` names, and when nothing says whose it is, no #N is linked (#4430). */
function developRefs(m, session) {
  const refs = chatRefs();
  const repo = session?.mentions_repo;
  const linked = typeof refs.issues === "string" && typeof repo === "string" && refs.issues.toLowerCase() === repo.toLowerCase();
  const pulls = m.pull_requests?.length ? { pulls: new Set(m.pull_requests) } : {};
  if (session?.project && repo !== undefined && !linked) {
    const [, host, name] = /^([^/]+)[/]([^/]+[/][^/]+)$/.exec(repo ?? "") ?? [];
    return { ...refs, issues: name ?? null, host, ...pulls };
  }
  return linked ? { ...refs, ...pulls } : refs;
}

function developMessageNode(m, session) {
  if (m.role === "event") return developEventNode(m, session);
  const mine = m.role === "owner";
  const meta = el("div", { class: "meta" }, mine ? "You" : "Lead", " · ", el("time", { text: stamp(m.at_ms) }),
    m.model ? ` · ${m.model}` : null, m.usage ? ` · ${developCostText(m)}` : null);
  return el("div", { class: `msg develop-msg${mine ? " self" : ""}` },
    el("div", { class: "msg-body" },
      meta,
      m.ended ? el("span", { class: "badge danger", text: DEVELOP_ENDED[m.ended] ?? m.ended }) : null,
      el("div", { class: "bubble" }, markdownShown.chat((m.text ?? "") + (m.cut ? "…" : ""), developRefs(m, session))),
      m.images?.length ? imageShownList(m.images, mine ? "Images you sent" : "Images") : null,
      m.attachments?.length ? attachmentShownList(m.attachments, mine ? "What you attached" : "Attached") : null,
      m.tools?.length ? developToolsNode(m) : null,
      m.approval && (!m.approval.arguments_left_out || m.approval.state === "ended")
        ? developApprovalNode(m.approval, session) : null));
}

/** What happened to what the session made (or, while it keeps watch, in what the boss runs),
 * which woke the lead: each event with its kind. */
function developEventNode(m, session = null) {
  const lines = (m.text ?? "").split("\n").filter(Boolean).map((line) => line.replace(/^- /, ""));
  const leftOut = lines.at(-1)?.match(/^\(\d+ earlier events? (?:was|were) left out\)$/) ? lines.at(-1) : null;
  const events = m.events?.length
    ? [...m.events.map((e) => el("li", {}, el("span", { class: "develop-event-kind", text: DEVELOP_EVENTS[e.kind] ?? e.kind }),
      ": ", e.text)), leftOut ? el("li", { class: "muted", text: leftOut }) : null]
    : lines.map((line) => el("li", { text: line }));
  return el("div", { class: "msg develop-msg develop-event" },
    el("div", { class: "msg-body" },
      el("div", { class: "meta" }, "What happened · ", el("time", { text: stamp(m.at_ms) })),
      el("ul", {
        class: "develop-events",
        "aria-label": session?.watch?.keeping ? "What happened in what the boss runs" : "What happened to what this session made",
      }, ...events)));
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

/** What a request of the tools that keep what the boss runs going holds (#1814): the step it
 * moves, pauses or resumes (with a way to it in Tasks), the check it re-runs, or the issue it
 * closes and the pull requests its work merged in; and what the change does. */
function developUpkeepNodes(tool, args) {
  const facts = (...pairs) => el("dl", { class: "develop-facts" },
    ...pairs.filter(([, value]) => value).map(([term, value]) => [el("dt", { text: term }), el("dd", {}, value)]));
  const said = (text) => el("p", { class: "small", text });
  if (tool === "move_step" || tool === "pause_step" || tool === "resume_step") {
    const step = String(args.step ?? "");
    const task = (state.tasks ?? []).find((t) => t.plan === args.plan && t.step === step);
    // Tasks has its card, drawn or not yet: showStep draws it (#3184).
    const shown = Boolean(task);
    const stepNodes = [el("span", { class: "mono", text: step }),
      ...(shown ? [" · ", el("button", { type: "button", class: "btn link", onclick: () => showStep(task.id) }, "Show it in Tasks")] : [])];
    const nodes = [facts(["Plan", `Plan ${args.plan ?? ""}`], ["Step", stepNodes],
      tool === "move_step" ? ["Move to", String(args.to ?? "")] : [], tool === "move_step" ? ["Why", args.why] : [])];
    nodes.push(said(tool === "move_step"
      ? "As Move to… does: it runs there, in its folder. A step that started stays where it runs."
      : tool === "pause_step"
        ? "As Pause step does: it doesn't start until it is resumed, and a pull request step runs no review, conflict or CI round and doesn't merge until then."
        : "As Resume step does: it goes on from where it was paused."));
    return nodes;
  }
  if (tool === "rerun_check") {
    return [facts(["Pull request", `${args.repo ?? ""}#${args.number ?? ""}`], ["Check", el("span", { class: "mono", text: String(args.check ?? "") })]),
      said("Its GitHub Actions job runs again on the pull request's head commit, with the jobs that need it. A lead re-runs a check once per head commit: if it fails again, it is yours.")];
  }
  if (tool === "close_issue") {
    const pulls = (Array.isArray(args.pull_requests) ? args.pull_requests : [])
      .map((p) => (typeof p === "number" ? `#${p}` : String(p)));
    const nodes = [facts(["Issue", `${args.repo ?? ""}#${args.number ?? ""}`], ["Its work merged in", pulls.join(", ")])];
    if (args.note) nodes.push(el("div", { class: "develop-issue-body", role: "region", "aria-label": "How its Done when is met" }, markdownShown.note(args.note)));
    nodes.push(said("Closed as completed, with a comment naming these pull requests."));
    return nodes;
  }
  return [];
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

/** An approved run_plan_after card's Show in Tasks (#2332), for where its plan is (`kept`, see
 * developKeptAt): its entry under Waiting to start, or its plan's card. None for null. */
function developKeptLink(kept, head) {
  if (!kept) return null;
  return [" · ", el("button", {
    type: "button", class: "btn link", "aria-describedby": `${head}-h`,
    onclick: () => (kept.waiting ? developShowWaiting(kept.waiting) : developShowPlan(kept.plan)),
  }, "Show in Tasks")];
}

/** A change the lead asks for: what it is, then Approve, Reject (with a note) and, for a
 * plan, Edit plan, or for a decision to remember or change, Edit decision; while this agent makes
 * the change you approved, Approving…; if that failed, its error and Try again (#2349); once
 * answered, what was decided, and for a plan kept with run_plan_after, Show in Tasks (#2332). */
function developApprovalNode(approval, session) {
  const id = approval.id;
  const head = `develop-approval-${id}`;
  const waiting = approval.state === "waiting" && session.waiting?.id === id;
  const ended = approval.state === "ended";
  const label = ended ? "Ended" : waiting ? "Waiting for your approval" : approval.state === "approved" ? "Approved" : "Rejected";
  const card = el("div", { class: `develop-approval ${approval.state}`, role: "group", "aria-labelledby": `${head}-h` },
    el("h3", { id: `${head}-h`, tabindex: "-1" }, `${label}: `, DEVELOP_TOOLS[approval.tool] ?? approval.tool));
  if (ended) {
    card.append(el("p", { text: approval.outcome }));
    if (approval.arguments_left_out) return card;
  }
  const args = approval.arguments ?? {};
  const what = [];
  if (approval.tool === "file_issue") {
    // Offered instead of a review whose pull request merged or closed meanwhile (#2339).
    const instead = args.instead_of;
    if (instead) {
      const pull = `${instead.repo ?? ""}#${instead.number ?? ""}`;
      const ended = instead.state === "merged" ? "merged" : "closed without merging";
      const at = Number.isFinite(instead.at_ms)
        ? [" at ", el("time", { text: stamp(instead.at_ms) }), ` (${fromNow(instead.at_ms / 1000)})`] : [];
      what.push(el("p", { class: "small" }, "Pull request ",
        instead.url ? externalLink(instead.url, pull, `Pull request ${pull}`) : pull, ` ${ended}`, ...at,
        ", before the lead's review of it was posted, so the review wasn't posted: this files its findings as an issue instead."));
    }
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
    // Tasks has its card, drawn or not yet: showStep draws it (#3184).
    const inTasks = (state.tasks ?? []).some((t) => String(t.id) === String(args.task_id))
      || document.querySelector(`[data-task="${args.task_id}"]`);
    what.push(el("p", {}, `Cancel task ${args.task_id}${args.why ? `: ${args.why}` : ""}`,
      inTasks
        ? [" · ", el("button", { type: "button", class: "btn link", onclick: () => showStep(args.task_id) }, "Show it in Tasks")] : null));
  } else if (approval.tool === "run_plan_after") {
    if (!ended) what.push(el("p", { text: developAfterWords(args) }));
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
  } else if (approval.tool === "hold_merge") {
    what.push(el("dl", { class: "develop-facts" },
      el("dt", { text: "Pull request" }), el("dd", { text: `${args.repo ? args.repo : ""}#${args.number ?? ""}` })));
    what.push(el("p", { class: "small", text: "As Hold merge on its step's card does: the step keeps the pull request ready, and the boss doesn't merge it while the lead reviews it. Its review posted with no threads and no request for changes releases it; with threads, the step's review round releases it once it has addressed them, and a request for changes with no thread stays held until you release it or a later review finds nothing. Rejecting the review, or deleting this session, releases it too. So does the lead's turn ending with the review neither posted nor asked for, or archiving this session before it: the hold never outlasts its review." }));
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
    if (!ended) what.push(el("p", { class: "muted small", text: "Posted through this profile's GitHub account. A lead never approves or merges a pull request." }));
  } else if (DEVELOP_RELEASE_TOOLS.has(approval.tool)) {
    what.push(...developReleaseNodes(approval.tool, args, waiting, head, id));
  } else if (DEVELOP_DECISION_TOOLS.has(approval.tool)) {
    what.push(...developDecisionNodes(approval.tool, args, session));
  } else if (DEVELOP_UPKEEP_TOOLS.has(approval.tool)) {
    what.push(...developUpkeepNodes(approval.tool, args));
  }
  if (approval.why) what.push(el("p", { class: "muted small", text: approval.why }));
  card.append(...what);
  if (ended) return card;
  if (!waiting) {
    if (approval.state === "waiting") {
      card.append(el("p", { class: "muted small", text: "No longer asked: the lead moved on." }));
      return card;
    }
    card.append(el("p", { class: "small" },
      approval.state === "approved" ? "You approved it" : "You rejected it",
      approval.decided_ms ? [" · ", el("time", { text: stamp(approval.decided_ms) })] : null,
      developKeptLink(developKeptAt(approval, session), head)));
    if (approval.note) card.append(el("p", { class: "small" }, el("strong", { text: "Your note: " }), approval.note));
    if (approval.outcome) card.append(el("p", { class: "muted small", text: approval.outcome }));
    return card;
  }
  const error = el("p", { class: "form-error", id: `${head}-error`, role: "alert" });
  const words = approval.tool === "remember" ? args.decision : approval.tool === "update" ? args.to : null;
  const reword = typeof words === "string" ? developRewordNodes(head, approval.tool, words) : null;
  // Its change failed after you approved it (#2349): the agent's error, and Try again, which
  // approves it again as you did, in your words if you edited the decision. A page that didn't
  // send that approval (opened since) doesn't know your words: a decision's card offers Approve
  // and Edit decision… again.
  const failed = Boolean(approval.error) && !approval.approving;
  const known = developState.approvedAs.has(id);
  const again = failed && (known || !reword) ? { decision: known ? developState.approvedAs.get(id) : null } : null;
  if (failed) error.textContent = `Approving it failed: ${approval.error}`;
  const edited = reword && again?.decision != null
    ? el("p", { class: "muted small", id: `${head}-again`, text: `Try again approves it as you edited it: “${again.decision.trim()}”` })
    : null;
  if (edited) reword.input.value = again.decision;
  const approve = el("button", {
    "data-icon": "approve", type: "button", class: "btn small primary",
    "aria-describedby": edited ? `${head}-h ${head}-again` : `${head}-h`,
  }, approval.approving ? "Approving…" : again ? "Try again" : "Approve");
  const reject = el("button", { type: "button", class: "btn small", "aria-expanded": "false", "aria-controls": `${head}-reject` }, "Reject…");
  const edit = approval.tool === "run_plan"
    ? el("button", { "data-icon": "edit", type: "button", class: "btn small" }, "Edit plan") : null;
  const note = el("textarea", { id: `${head}-note`, rows: "2", "aria-describedby": `${head}-note-hint` });
  const cancelReject = el("button", { type: "button", class: "btn small" }, "Cancel");
  const sendReject = el("button", { "data-icon": "reject", type: "button", class: "btn small primary" }, "Reject");
  const rejectForm = el("div", { class: "develop-reject", id: `${head}-reject`, hidden: true },
    el("label", { for: `${head}-note` }, "Note for the lead (optional)"),
    note,
    el("p", { class: "muted small", id: `${head}-note-hint`, text: "It goes to the lead as its next message: say what to change, or why not." }),
    el("div", { class: "develop-actions" }, cancelReject, sendReject));
  const buttons = [approve, reject, edit, cancelReject, sendReject, reword?.open, reword?.cancel, reword?.send].filter(Boolean);
  // The agent is making the change you approved: nothing to answer until it says what came of it.
  // aria-disabled (#2670), so the focus stays where it was, and the status above says why.
  if (approval.approving) holdButtons(buttons);
  // One form opens at a time: Reject…'s note, or Edit decision…'s field.
  const forms = [[reject, rejectForm], ...(reword ? [[reword.open, reword.form]] : [])];
  const unfold = (opener) => {
    for (const [button, form] of forms) {
      form.hidden = button !== opener;
      button.setAttribute("aria-expanded", String(button === opener));
    }
  };
  approve.addEventListener("click", () =>
    developDecide(approval, { approve: true, decision: again?.decision ?? null }, { error, pressed: approve, buttons }));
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
  if (approval.problem) {
    card.append(el("p", { class: "warn-text small", text: `Couldn't check its pull request: ${approval.problem}. This agent checks again later.` }));
  }
  card.append(rejectForm, ...(reword ? [reword.form] : []), error, ...(edited ? [edited] : []),
    ...(approval.approving ? [el("p", { class: "muted small", role: "status", text: "Approving: this agent is making the change. The lead is told what came of it." })] : []),
    el("div", { class: "develop-actions" }, reject, edit, reword?.open, approve));
  return card;
}

/** Shows a plan request's check (Run plan's own) in `box`: asked once per request. */
async function developCheckNode(id, plan, box) {
  const draw = (checked) => {
    // What its model steps run on and cost (#2269), after what the check found.
    const estimate = checked.error ? [] : planCheckEstimate(checked.estimate);
    if (checked.error) {
      box.replaceChildren(el("p", { class: "bad", text: `Couldn't check the plan: ${checked.error}` }));
    } else if (!checked.problems?.length) {
      box.replaceChildren(el("p", { class: "ok", text: "✓ Its check found no problems." }), ...estimate);
    } else {
      // Info notes ask nothing of the plan (#2034): info lines after the problems.
      const notes = checked.problems.filter((p) => p.info);
      const problems = checked.problems.filter((p) => !p.info);
      box.replaceChildren(
        problems.length
          ? el("p", { class: checked.ok ? "warn" : "bad", text: checked.ok ? "Its check found warnings:" : "Its check found errors: it can't run as it is." })
          : el("p", { class: "ok", text: "✓ Its check found no problems." }),
        el("ul", {}, ...problems.map((p) => el("li", { class: p.error ? "bad" : "warn" },
          el("strong", { text: `${p.error ? "Error" : "Warning"}${p.step ? ` (step ${p.step})` : ""}: ` }), p.message,
          // Its plan is edited elsewhere: only the way to Settings for a tracker error.
          planCheckFixes(p, () => null), planCheckDetails(p))),
        ...notes.map(planCheckInfo)),
        ...estimate);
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

/** POSTs `body` to `path` for Send (#2670), its request `what`, with an idempotency key: the
 * one it went with before when the same body is sent again, as after a send whose reply was
 * lost, so that it acts once; a new one once the body changes. The key goes once it succeeds. */
async function developSendPost(what, path, body) {
  const json = JSON.stringify(body);
  if (developState.unsent.get(what)?.json !== json) {
    developState.unsent.set(what, { json, key: newIdempotencyKey() });
  }
  const { key } = developState.unsent.get(what);
  const answer = await api(path, { method: "POST", headers: { "Idempotency-Key": key }, body: json });
  if (developState.unsent.get(what)?.key === key) developState.unsent.delete(what);
  return answer;
}

/** Sends the owner's message, with its images (`images`, each { name, data }) and what else is
 * attached (`attachments`, as the request takes them, or null): to the open session, or to a
 * new one with the lead chosen. Each request goes with an idempotency key (developSendPost):
 * sent again unchanged, after a failure that may have reached the agent, neither starts a
 * second session nor a second turn. */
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
    session = await developSendPost("session", "/api/develop/sessions", { ...lead, ...(project ? { project } : {}) });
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
  const view = await developSendPost(`message:${session.id}`,
    `/api/develop/sessions/${encodeURIComponent(session.id)}/messages`,
    { text, ...(images.length ? { images } : {}), ...(attachments ? { attachments } : {}) });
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

/** Answers the lead's request: approves it (the agent makes the change on its own, and its card
 * shows what came of it, see developApprovalNode), with the decision it proposes as the owner
 * reworded it (`decision`) if they did, or rejects it, with the owner's note. The answer is the
 * lead's next turn. While it runs, `pressed` says so and `buttons` are held aria-disabled, so
 * the focus stays (#2670); a refusal shows in `error`. Approve carries an idempotency key, the
 * same for each try until one succeeds, so a retry can't approve twice. */
async function developDecide(approval, { approve, note = "", decision = null }, { error, pressed, buttons }) {
  if (developState.deciding) return;
  developState.deciding = approval.id;
  error.textContent = "";
  const release = holdButtons(buttons);
  const label = pressed.textContent;
  pressed.textContent = approve ? "Approving…" : "Rejecting…";
  const answer = !approve ? { approve: false, ...(note ? { note } : {}) }
    : decision === null ? { approve: true } : { approve: true, decision };
  const seq = developState.seq;
  const idempotency = `develop-approve:${approval.id}`;
  try {
    const res = await api(`/api/develop/approvals/${encodeURIComponent(approval.id)}`, {
      method: "POST", body: JSON.stringify(answer),
      ...(approve ? { headers: { "Idempotency-Key": requestKey(idempotency) } } : {}),
    });
    if (approve) requestKey(idempotency, true);
    developState.deciding = null;
    if (res.approving) {
      // The agent makes the change on its own (#2349): its card shows what came of it once the
      // event stream says the session changed. Should the change fail, Try again approves it so.
      developState.approvedAs.set(approval.id, decision);
      toast("Approving: the change is being made, and the lead is told what came of it");
      // The change may be made already: what the page read while this answer was on its way (on
      // the event stream's word, say), which showing the answer drops, is newer than it, so the
      // sessions are read again.
      const read = developState.seq !== seq;
      developShow(res.session);
      if (read) loadDevelop();
      $("#develop-input").focus();
      return;
    }
    if (res.ended) {
      toast(res.outcome);
      if (developState.open?.waiting?.id !== approval.id) return;
    } else toast(!approve ? "Rejected: the lead is told, with your note"
      : res.offered ? "Approved, but its pull request merged or closed meanwhile, so nothing was posted: answer the offer to file its findings as an issue"
        : decision === null ? "Approved: the lead is told what came of it"
          : "Approved as you edited it: the lead is told what came of it");
    developShow(res.session);
    if (res.next_turn && res.restarting) {
      // The agent restarts in a moment (#1800): a notice to go on once it's back, not a failure.
      $("#develop-error").replaceChildren(el("span", { class: "restarting-notice", text: `The lead couldn't answer yet: ${res.next_turn}` }));
    } else if (res.next_turn) $("#develop-error").textContent = `The lead couldn't answer: ${res.next_turn}`;
    $("#develop-input").focus();
  } catch (err) {
    developState.deciding = null;
    error.textContent = err.message;
    release();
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
  openPlanEditor(undefined, { kind: "lead", opener });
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
  // Busy, aria-disabled (#2670): it keeps its focus.
  const restore = markBusy(run, "Running…");
  try {
    const res = await api("/api/plans", {
      method: "POST", body: JSON.stringify({ text: $("#plan-editor-text").value, develop_approval: editing.id }),
    });
    editing.done = true;
    if (typeof planDraftDone === "function") planDraftDone($("#plan-editor-text").value);
    planEditorLeave(false);
    const n = Object.keys(res.steps ?? {}).length;
    toast(`Plan ${res.plan} started: ${n} step${n === 1 ? "" : "s"}. The lead's request is approved.`);
    if (res.develop) await developOpen(res.develop);
    // Its card is answered: on to the lead's next reply.
    $("#develop-input").focus();
  } catch (err) {
    error.textContent = err.message;
  } finally {
    editing.running = false;
    restore();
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
 * Resume it, saved at once for the open session; while it keeps watch, this is Pause watch (and
 * Resume watch, which sweeps at once). */
async function developToggleFollow() {
  const session = developState.open;
  if (!session?.follow || developState.following) return;
  const paused = !session.follow.paused;
  const watching = Boolean(session.watch?.keeping);
  developState.following = paused ? "pausing" : "resuming";
  $("#develop-error").textContent = "";
  renderDevelopFollow();
  renderDevelopWatch();
  try {
    developShow(await api(`/api/develop/sessions/${encodeURIComponent(session.id)}/follow`, {
      method: "POST", body: JSON.stringify({ paused }),
    }));
    if (watching) toast(paused ? "Watch paused: nothing the boss runs wakes the lead" : "Watch resumed: it sweeps now");
    else toast(paused ? "Follow-through paused" : "Follow-through resumed");
  } catch (err) {
    $("#develop-error").textContent = err.message;
  } finally {
    developState.following = null;
    renderDevelopFollow();
    renderDevelopWatch();
  }
}

/** What the open session wakes on, saved at once: `everything` keeps watch over everything the
 * boss runs, with its fields' turns a day and where its turns run (or saves them while it keeps
 * watch); `made` stops it. A refusal shows in the agent's words, with Open for the session
 * keeping watch it names, and keeps what was typed. */
async function developSetScope(scope) {
  const session = developState.open;
  if (!session?.watch || developState.scoping) return;
  const id = session.id;
  const keeping = Boolean(session.watch.keeping);
  let body = { scope: "made" };
  if (scope === "everything") {
    const made = developWatchBody(session, developWatchForm(session));
    if (made.error) {
      developState.scopeError = { id, text: made.error, field: "turns" };
      renderDevelopScope();
      $("#develop-watch-turns").focus();
      return;
    }
    body = made.body;
  } else if (!keeping) {
    return;
  }
  const doing = scope === "made" ? "stopping" : keeping ? "saving" : "starting";
  // Stop keeping watch hides its own button: the focus goes on to Follow-through's.
  const fromPanel = $("#develop-watch").contains(document.activeElement);
  developState.scoping = { id, doing };
  developState.scopeError = null;
  renderDevelopWatch();
  try {
    const answer = await api(`/api/develop/sessions/${encodeURIComponent(id)}/scope`, {
      method: "POST", body: JSON.stringify(body),
    });
    developState.watchForm = null;
    developState.scoping = null;
    if (developState.open?.id === id) developShow(answer);
    else developChanged(answer);
    toast(doing === "starting" ? "This session keeps watch over everything the boss runs"
      : doing === "stopping" ? "This session stopped keeping watch: it follows what it made again" : "Watch settings saved");
    if (doing === "stopping" && fromPanel) $("#develop-follow-toggle").focus();
  } catch (err) {
    developState.scopeError = { id, text: err.message, watching: err.status === 409 ? err.body?.watching ?? null : null };
  } finally {
    developState.scoping = null;
    renderDevelopWatch();
  }
}

/** Keeps what was typed in the watch's fields, for the open session. */
function developWatchTyped() {
  const session = developState.open;
  if (!session) return;
  developState.watchForm = {
    id: session.id, runsOn: $("#develop-watch-runs-on").value, turns: $("#develop-watch-turns").value,
  };
  if (developState.scopeError?.id === session.id && developState.scopeError.field === "turns") developState.scopeError = null;
  renderDevelopScope();
}

/** Cancel: the watch's fields as saved again. */
function developCancelWatch() {
  developState.watchForm = null;
  developState.scopeError = null;
  renderDevelopScope();
  $("#develop-watch-turns").focus();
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
  // Its toolbar (ui/pane-sections.js) sorts them; each card carries what the find bar reads.
  const shown = typeof paneSectionShow === "function" ? paneSectionShow("develop-after", waiting, renderDevelopAfter) : waiting;
  const found = (w) => (typeof paneFindTag === "function" ? paneFindTag(developWaitingNode(w), paneFindWaitingRecord(w)) : developWaitingNode(w));
  $("#develop-after-list").replaceChildren(...shown.map(found));
  // An approved run_plan_after card's Show in Tasks follows its plan (developKeptAt).
  if (developState.open) renderDevelopFeed();
}

/** Shows kept plan `id` in Tasks, under Waiting to start, with the focus; a toast says so when it
 * no longer waits there. */
function developShowWaiting(id) {
  const entry = $(`#develop-after-${id}`);
  if (!entry) {
    toast("That plan no longer waits to start", "error");
    return;
  }
  entry.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  entry.focus({ preventScroll: true });
}

/** A kept plan: what it waits for, the session that kept it, the plan, and Cancel. */
function developWaitingNode(w) {
  const head = `develop-after-${w.id}`;
  const cancelling = developState.cancellingWaiting.has(w.id);
  const cancel = el("button", {
    type: "button", class: "btn small danger", id: `${head}-cancel`, ...drawnBusy(cancelling),
    "aria-describedby": `${head}-h`, onclick: () => developCancelWaiting(w.id),
  }, cancelling ? "Cancelling…" : "Cancel");
  return el("li", { class: "task develop-waiting", id: head, tabindex: "-1" },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", id: `${head}-h`, text: `${w.live_checks ? "Live checks: run" : "Runs"} once ${w.waits_for}` }),
      statusNode("waiting")),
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

/** The tab was chosen: draws it with what the page knows now, and loads it if it never did, or
 * read only the sessions' list while it wasn't chosen. */
function developShown() {
  developState.leadKey = "";
  renderDevelop();
  if (!developState.chosen || developState.listRead) {
    loadDevelop(false, developState.peersKey === developPeersKey() ? developState.listRead : null);
  }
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
  $("#develop-watch-pause").addEventListener("click", developToggleFollow);
  $("#develop-watch-stop").addEventListener("click", () => developSetScope("made"));
  for (const radio of document.querySelectorAll('input[name="develop-scope"]')) {
    radio.addEventListener("change", () => (radio.checked ? developSetScope(radio.value) : null));
  }
  $("#develop-watch-runs-on").addEventListener("change", developWatchTyped);
  const turns = $("#develop-watch-turns");
  turns.addEventListener("input", developWatchTyped);
  // In the composer's form: Enter saves the watch's settings (never sends a message), Escape
  // puts them back as saved.
  turns.addEventListener("keydown", (press) => {
    const session = developState.open;
    const changed = Boolean(session?.watch?.keeping) && developWatchChanged(session, developWatchForm(session));
    if (press.key === "Enter" && !press.isComposing) {
      press.preventDefault();
      return changed ? developSetScope("everything") : undefined;
    }
    if (press.key === "Escape" && changed) {
      press.preventDefault();
      press.stopPropagation();
      developCancelWatch();
    }
    return undefined;
  });
  $("#develop-watch-save").addEventListener("click", () => developSetScope("everything"));
  $("#develop-watch-cancel").addEventListener("click", developCancelWatch);
  $("#develop-scope-watching").addEventListener("click", async () => {
    const session = developState.open;
    const error = developState.scopeError?.id === session?.id ? developState.scopeError : null;
    const other = error?.watching ?? session?.watch?.watching;
    if (!other) return;
    await developOpen(other);
    // Its own button hides: the focus goes to that session's Stop keeping watch.
    ($("#develop-watch").hidden ? $("#develop-change") : $("#develop-watch-stop")).focus();
  });
  for (const id of ["#develop-provider", "#develop-where"]) {
    $(id).addEventListener("change", () => {
      developUnwant(id === "#develop-provider" ? "provider" : "where", "pick");
      if (id === "#develop-where") developState.chose.where = $(id).value;
      renderDevelopLead();
      if (typeof updateComposer === "function") updateComposer();
    });
  }
  $("#develop-folder").addEventListener("change", () => {
    // It is a folder of the agent shown: the last session's, listed later, doesn't replace it.
    developUnwant("where", "folder");
    developState.chose.folder = $("#develop-folder").value;
    developPickProject();
  });
  for (const id of ["#develop-model", "#develop-effort"]) $(id).addEventListener("change", () => developUnwant("pick"));
  $("#develop-model-name").addEventListener("input", () => developUnwant("pick"));
  $("#develop-project")?.addEventListener("change", () => {
    developPickProject();
    if (typeof updateComposer === "function") updateComposer();
  });
  $("#develop-project-use")?.addEventListener("click", () => {
    const { offer } = developState;
    if (offer) {
      developRunLeadIn(offer);
      // Taking the offer is the owner's choice: another project doesn't replace it.
      developState.chose = { where: offer.where, folder: offer.folder };
    }
    if (typeof updateComposer === "function") updateComposer();
  });
  for (const radio of document.querySelectorAll('input[name="develop-mode"]')) {
    radio.addEventListener("change", () => (radio.checked ? developSetMode(radio.value) : null));
  }
  $("#plan-editor-page").addEventListener("close", developEditorClosed);
  if (typeof initDevelopFactory === "function") initDevelopFactory();
}
