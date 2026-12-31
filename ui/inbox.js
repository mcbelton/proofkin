// Proofkin web UI: the Inbox (#2192), the owner's alone. The Tasks pane's Inbox panel lists
// what people asked the owner for (GET /api/inbox): each request, where it was asked, its triage
// and why, and its state, those waiting for the owner first and those ignored folded apart. Who
// sent a request's newest message shows apart from what they wrote, with what Proofkin checked
// of them (same tenant, the organization's mail domain, or nothing), and what they wrote shows
// folded, only through the Markdown renderer (ui/markdown.js), as text from outside: no control
// of the page is ever built from it, no image from elsewhere loads, each link shows its host and
// the fold says how many hidden characters it holds (#2624). The
// owner can ignore one, have it triaged again, open it where it was asked and grade its triage
// (right or wrong kind, right or wrong repository), and sees how often triage was right, per
// kind. Mark done folds a request under Done, newest completion first, with Undo (#3566).
// An ignored one offers Stop ignoring in the
// Ignored fold, and the row it brings back offers Undo in Ignore's place (#2669). One that came
// back on its own, when someone asked the owner directly again, says who, how and when. One done
// elsewhere (its pull request merged or closed, its review or assignment gone, #2892) says why
// and when under its Done elsewhere chip, which says what became of it, and counts nowhere.
// Each request is a compact row (#2893): what it is about, its state, why it is the owner's
// (GET /api/inbox's ask), how many hidden characters its text holds, and where, when and in how
// many messages it was asked. Selecting a row shows its reading pane, with all the rest, beside
// the list on a wide panel (a container query on the workspace) and under the row on a narrow
// one. Each list is one tab stop: Up, Down, Home and End move between rows, Enter opens a row's
// pane and Escape there goes back to it. Requests with the same reason, repository or place,
// state and triage outcome fold into one group row with their count (#2893), newest first in it,
// folded when it holds more than 3. A group offers the fix of its cause where there is one (no
// handler takes pull request reviews there: Add a pr-review handler for the repository…, which
// only opens the handler dialog, filled in), Snooze all N… and Ignore all, which asks first,
// sends the group's IDs to POST /api/inbox/bulk and leaves Undo where the group was.
// Snooze (#2621), from
// a request's pane, a group or the selection bar, asks until when in one dialog (new activity,
// an hour, tomorrow or Monday at 09:00, or a time picked), sends the IDs through the same bulk
// route and leaves an inline Undo where they were; snoozed requests fold apart under Snoozed,
// each offering Stop snoozing. Its loading, empty ("Nothing waits for you · checked 09:42 ·
// Teams, GitHub OK", only while on and every source answered), no-match (with Clear filters) and
// source-error (an alert naming the source, with Retry) states each look their own (#2621):
// an error never shows as an empty Inbox. The list shows 50
// rows or groups at a time, then Show 50 more, which keeps the focus (#2893), and never leaves
// out a row selected, checked or last used. A live update (loadInbox({ live: true }) from
// app.js) holds requests that came in behind "N new – show", and while the pointer or the focus
// is in the list, waits until both have left it, so no row moves or goes under them. Each
// connected repository's row (Settings › GitHub and the tracker) shows its Inbox settings, and Inbox
// settings changes them (PUT /api/inbox/repos); a connected repository with no linked folder
// here gets a row of its own there. A digital worker has no Inbox: the agent refuses it (403),
// and the page then shows none of it, saying nothing.
//
// Only the owner's handlers act on a request (#2188). Settings › Inbox › Inbox actions lists
// them (GET /api/inbox/actions) and adds, changes, turns off and removes them (POST, PUT and
// DELETE /api/inbox/actions): each with its kind and what it covers for triage, where it takes
// requests, whether it practices or is live, its instructions, skills and read-only MCP tools
// (picked as a stand-in topic's are, from GET /api/standin's offer), the actions it may take,
// each with its policy for the rest and for the repositories the owner names (approving at ask
// by default, on its own only in the repositories opted in while automatic approvals aren't
// forbidden, saying an organization may require a human reviewer), when auto acts, a built-in
// handler's own settings (#2189's pull request reviews: their size limit, reviews a day, squad
// and the reply's tone), its follow and its daily budget. Each handler's card lists what it
// follows now, with Stop and Extend… (#2189). After them, the built-in assigned-work handler's
// settings (#2193, GET /api/inbox/assigned-work): whether it takes work in work repositories
// only, the owner's names on each host and the members that may run each repository's plans,
// which Change… saves whole (PUT /api/inbox/assigned-work); and each plan it follows through
// until its pull request merges, with Extend… and Stop. In each request's reading pane, the panel shows
// what its handlers did: its follows (GET /api/inbox/follows) with where they stand, their next
// look and their deadline, Stop and Extend…; and its handlers' runs (GET /api/inbox/runs), each
// proposal with what became of it by its policy: a practice draft to grade as the stand-in's
// places practice grades its answers, a change waiting for the owner's sign-off as Chat's actions
// show theirs (Edit…, Decline and the button that signs off exactly the change shown, by its
// SHA-256), and Undo where its host allows. Uses app.js's $, el, api, wholeWords, stamp, toast,
// confirmDialog, showRequestError and externalLink. Plain JS; text only through textContent.
"use strict";

const inboxState = {
  /** GET /api/inbox's answer: { on, requests, counts, tallies }; null until it loads. */
  info: null,
  /** What the panel last drew from, as text, so a refresh that changes nothing draws nothing. */
  shown: "",
  /** Why the Inbox couldn't be read, in the agent's words. */
  error: "",
  /** False once the agent said this profile has no Inbox (a digital worker's). */
  available: true,
  /** What a request's button waits on, by its id: "ignore", "unignore" or "retriage". */
  busy: new Map(),
  /** The requests the owner stopped ignoring here, whose rows offer Undo in Ignore's place. */
  unignored: new Set(),
  /** A request's error, in the agent's words, by its id. */
  errors: new Map(),
  /** The open grade forms, by request id: { kind, repo } (true, false or null), the kind the
   * owner says was right with a wrong kind (rightKind, "" for none), busy, error and the part
   * the error asks for (missing). */
  grading: new Map(),
  /** Whether the ignored requests are shown. */
  ignoredOpen: false,
  /** Whether the requests marked done are shown (#3566). */
  doneOpen: false,
  /** Whether the archived requests are shown (#3523). */
  archivedOpen: false,
  /** How long the agent keeps a delete undoable (#3523): the `undo_ms` of its last bulk answer,
   * which every Undo of the Inbox lasts; null until one answers (GET /api/inbox's then). */
  undoMs: null,
  /** Gives each delete's Undo a key of its own (#3523). */
  deleteSeq: 0,
  /** Whether the snoozed requests are shown (#2621). */
  snoozedOpen: false,
  /** What the snooze dialog snoozes (#2621): { ids, what (in words), at (where in the list its
   * Undo shows), opener (the button that opened it) }; null while it is closed. */
  snoozing: null,
  /** Whether the dialog closed on a snooze, whose Undo takes the focus, not its opener. */
  snoozeSent: false,
  /** The snoozes whose Undo shows where their rows were (#2621), by their id: { id, ids (the
   * requests snoozed), at (where in the list), refused (what wasn't snoozed, in words) }. */
  snoozedUndos: new Map(),
  snoozeSeq: 0,
  /** Whether a load the owner waits on runs (#2621): the first, or Retry's. */
  loading: false,
  /** Whether the filters or the find hide every request of the list (#2621). */
  noMatch: false,
  /** The request whose reading pane shows (#2893), by its id; null for none. */
  selected: null,
  /** The row the keyboard was last on, by its data-row (a request's id, or a group's
   * `group:` id): its list's one tab stop. */
  cursor: null,
  /** Whether each group of like requests is open, by its key, once the owner opened or folded
   * it; until then one of more than INBOX_GROUP_FOLDED_OVER requests is folded. */
  groupsOpen: new Map(),
  /** What a group's buttons wait on ("ignore"), and why its last bulk call failed, by its key. */
  groupBusy: new Map(),
  groupErrors: new Map(),
  /** The groups just ignored whose Undo shows where they were, by key: { id, ids (the requests
   * still ignored), words, at (where in the list), refused (what wasn't ignored, in words) }. */
  ignoredGroups: new Map(),
  /** The requests checked for a bulk action (#2893), by id: only those shown in the list stay
   * checked (see inboxSyncSelection). */
  checked: new Set(),
  /** How many requests the toolbar's filters hid at the last draw. */
  filteredOut: 0,
  /** The bulk action that runs, or "". */
  bulkBusy: "",
  /** Why the last bulk call failed, in the agent's words. */
  bulkError: "",
  /** What the last bulk call did: { action, results: [{ id, ok, error, headline }] }, or null. */
  bulkDone: null,
  /** The rows and group rows drawn (#3184), by key (`list:`, `fold:` or `archived:` and a
   * request's id, or `group:` and a group's): { sig (what drew it), node, live (a group's
   * latest, which its buttons act on) }. A row whose request didn't change is drawn again as the
   * same element; the selected request's row, with its reading pane, too while its pane's state
   * didn't change (see inboxReadingFrom). */
  rows: new Map(),
  /** Where the agent's next page of requests starts (#3182): its `next` cursor, or null when
   * every request was read (or the agent answered them whole). */
  next: null,
  /** Each list continues from its own last page, until a full read replaces them all. */
  cursors: {},
  /** While the find or a chip is on and the panel reads the Inbox by pages (#3182), what the
   * agent found for them (see inboxSyncFound): { key, path, chips, keeps, answer (null until it
   * answers), pending (a live update of it held), next (where its next page starts), error,
   * reading, previous (what it found before, drawn meanwhile), timer, whole }; null with
   * neither on. */
  found: null,
  /** The requests read whole for their reading panes (#3182), by id: a page lists each as its
   * row's summary. */
  details: new Map(),
  /** The requests whose whole read runs now, and the revision of each whose read failed. */
  detailReads: new Set(),
  detailFailed: new Map(),
  /** The requests the list draws, by id (#2893): those of the first answer, then those the
   * owner showed with "N new – show". Null until the Inbox loads. */
  seen: null,
  /** A live update's GET /api/inbox answer, held while the pointer or the focus is in the list
   * so its rows don't move under them (#2893); null when none waits. */
  pending: null,
  /** Whether the pointer is over the list. */
  pointer: false,
  /** The address #inbox/<request> waits for the Inbox to be read to select that request, by its
   * id (#3523); null when none waits. */
  revealPending: null,
  /** The element focus was on when the Inbox's page opened, to go back to when it closes. */
  pageOpener: null,
  /** While the Inbox's page is closed (#3523): the requests an action's sign-off or practice
   * draft waits on, read whole for Needs you, by id; whether they were read; why they couldn't
   * be; and the key they were read for, so a refresh that changes none reads none again. */
  asked: new Map(),
  askedRead: false,
  askedError: "",
  askedKey: null,
  askedSeq: 0,
  /** The row's control focus goes back to once it is enabled again: { id, key, fallback }. */
  refocus: null,
  /** GET /api/inbox/repos's repositories, and why they couldn't be read. */
  repos: null,
  reposError: "",
  /** The repository the settings dialog edits, and the button that opened it. */
  editing: null,
  opener: null,
  /** The handlers' runs (GET /api/inbox/runs) and follows (GET /api/inbox/follows), newest
   * first, and why they couldn't be read. */
  runs: [],
  follows: [],
  handledError: "",
  /** Whether GET /api/inbox/runs has answered once: until then `runs` isn't what they did. */
  runsRead: false,
  /** What a proposal's or a follow's button waits on, by its key (a proposal's `run-n`, a
   * follow's `f-id`, or `hf-id` on its handler's card): "grade", "edit", "sign-off",
   * "decline", "undo", "extend" or "stop". */
  answering: new Map(),
  /** A proposal's or a follow's error, in the agent's words, by its key. */
  answerErrors: new Map(),
  /** The answer a proposal's Retry sends again after it failed, by its key: { answer, body,
   * key }, its idempotency key the same as the failed answer's. */
  retries: new Map(),
  /** The forms open under proposals and follows, by key: { kind: "grade", "edit" or
   * "extend", what was typed, busy, error }. */
  answerForms: new Map(),
  /** The folds open under the requests: a change's Exact change, a run's notes. */
  folds: new Set(),
  /** GET /api/inbox/actions's answer: { handlers, actions, policies, builtins,
   * auto_approvals_forbidden_by }; null until it loads. */
  handlers: null,
  /** Why the handlers couldn't be read or changed, in the agent's words. */
  handlersError: "",
  /** What the last change of a handler said: approving on its own (#1209). */
  handlerNotice: "",
  /** The handlers just removed whose Undo still shows (#2672), by kind: where each was in the
   * list (at) and its Undo (offer, see offerUndo). */
  removedHandlers: new Map(),
  /** The handler the dialog changes (null: it adds one), the button that opened it, and the
   * handler it saved, whose Change… gets focus once it closes. */
  handlerEditing: null,
  handlerOpener: null,
  handlerSaved: null,
  /** Whether the owner typed in the dialog's What it covers, which a built-in picked fills only
   * while they haven't (#2564). */
  handlerAboutTyped: false,
  /** The Rule of Two's legs of the handler the dialog describes, as the agent last weighed them
   * (#2668): { untrusted, private, outside, acts_as_ask, drop }; null until it has. The timer
   * that asks again once the owner pauses, and the count that drops older answers. */
  ruleOfTwo: null,
  ruleOfTwoTimer: null,
  ruleOfTwoSeq: 0,
  /** Gives each policy's Rule of Two note an id of its own. */
  ruleNotes: 0,
  /** GET /api/standin's offer of skills and MCP servers, for the dialog's pickers, and why it
   * couldn't be read. */
  offer: null,
  offerError: "",
  /** GET /api/inbox/assigned-work's answer: { settings, error, follows }, the assigned-work
   * handler's settings and the plans it follows through (#2193); null until it loads, and on a
   * digital worker's agent. Why it couldn't be read, in the agent's words. */
  assigned: null,
  assignedError: "",
  /** What a follow-through's button waits on ("stop" or "extend"), its error in the agent's
   * words, and its open Extend… form ({ hours, runs, busy, error }), each by the follow's id. */
  assignedBusy: new Map(),
  assignedErrors: new Map(),
  assignedForms: new Map(),
  /** The button that opened the assigned-work settings dialog. */
  assignedOpener: null,
  /** The proposals whose "Approve and always allow …" the owner ticked (#2623), by key: the
   * SHA-256 of the change it was ticked on, so a change that changed since shows it unticked. */
  always: new Map(),
  /** GET /api/inbox/standing-approvals's answer: { standing, days }; null until it loads. Why
   * it couldn't be read or a standing approval revoked, in the agent's words; the standing
   * approvals whose Revoke runs, by id. */
  standing: null,
  standingError: "",
  revoking: new Set(),
  /** Answers older than the last request are dropped. */
  seq: 0,
  reposSeq: 0,
  handlersSeq: 0,
  assignedSeq: 0,
  standingSeq: 0,
};

/** Where requests stand, in the order the panel lists them, each with its chip's status (the
 * closed set, ui/app/12-status.js) and, beside it, the inbox's own words. */
const INBOX_STATES = {
  waiting: { rank: 0, chip: "needs_you", text: "Waits for you" },
  new: { rank: 1, chip: "waiting", text: "Not triaged yet" },
  triaged: { rank: 2, chip: "done", text: "Triaged" },
  done: { rank: 3, chip: "done", text: "Done" },
  done_elsewhere: { rank: 4, chip: "done", text: "Done elsewhere" },
  ignored: { rank: 5, chip: "skipped", text: "Ignored" },
  archived: { rank: 6, chip: "skipped", text: "Archived" },
  snoozed: { rank: 7, chip: "paused", text: "Snoozed" },
};

const INBOX_FOLDS = ["snoozed", "done", "ignored", "archived"];

/** A status chip of the closed set (`key`) and, beside it after a space, `text`, what the inbox
 * says of the item in its own words, where they say more than the chip. */
function inboxStatusParts(key, text) {
  const shown = text && text !== statusEntry(key)?.word && !(key === "needs_you" && text === "Waits for you");
  return [statusNode(key), ...(shown ? [" ", el("span", { class: "status-detail", text })] : [])];
}

/** Why a request is done elsewhere (#2892), by its done_elsewhere.reason. */
const INBOX_DONE_REASONS = {
  merged: "merged",
  closed: "closed",
  review_not_requested: "review no longer requested of you",
  issue_closed: "issue closed",
  work_item_closed: "work item closed",
  unassigned: "no longer assigned to you",
};

/** A done-elsewhere request's outcome, short, for its row's chip (#2893). */
const INBOX_DONE_OUTCOMES = {
  merged: "merged",
  closed: "closed",
  review_not_requested: "review not requested",
  issue_closed: "issue closed",
  work_item_closed: "work item closed",
  unassigned: "unassigned",
};

/** Why a request is the owner's, by its `ask`, for its row's reason chip (#2893). */
const INBOX_ASKS = {
  review_request: "Review requested",
  mention: "Mentions you",
  assignment: "Assigned to you",
  direct_message: "Message to you",
};

/** What a group of like requests is (#2893), by their `ask`. */
const INBOX_GROUP_NOUNS = {
  review_request: "review requests",
  mention: "mentions",
  assignment: "assignments",
  direct_message: "messages to you",
};

/** A group of more than this many requests starts folded (#2893). */
const INBOX_GROUP_FOLDED_OVER = 3;

/** Where a group's Ignore all and its Undo, and the bulk actions on the checked requests, send
 * their IDs (#2893): {"action", "ids"}, the action "ignore", "unignore", "triage", "snooze",
 * "unsnooze", "done", "undone", "archive", "unarchive", "delete" or "undelete", answered {"results":
 * [{"id", "ok", "error"}], "undo_ms"}, a result for each ID. A snooze says until when too
 * (#2621): {"until"}, a time to come in milliseconds since the Unix epoch, or "activity" for
 * until there's new activity on the request. A delete takes {"state"} in place of the IDs to
 * delete every request of that state: "ignored", "done_elsewhere" or "archived". */
const INBOX_BULK_PATH = "/api/inbox/bulk";
// The most requests one bulk call takes by their IDs (src/ui/inbox.rs's MAX_BULK).
const INBOX_BULK_MAX = 1000;

/** How many rows or groups the list shows at first, and how many more each Show more adds
 * (#2893). */
const INBOX_PAGE = 50;

/** The Inbox's list as the panel reads it (#3182): its first page of INBOX_PAGE requests, each
 * as its row's summary, in the Inbox's order (those waiting first), with the Inbox's counts and
 * `next`, where the next page starts. Show more reads the next once it has drawn every request
 * read. */
const INBOX_LIST_PATH = `/api/inbox?limit=${INBOX_PAGE}`;

/** How long an Undo of the Inbox shows (#3523): as long as the agent keeps a delete undoable,
 * its `undo_ms`, from its last bulk answer, else from GET /api/inbox's; 0 when it said neither. */
function inboxUndoMs() {
  const ms = inboxState.undoMs ?? inboxState.info?.undo_ms;
  return Number.isFinite(ms) && ms > 0 ? ms : 0;
}

/** How long the first load may take before the panel shows it is reading (#2621): a quicker
 * answer, or a digital worker's refusal, shows no flash of it. */
const INBOX_LOADING_AFTER_MS = 1000;

/** Whether request `r` is snoozed (#2621): the agent says so with its `snoozed`, { until_ms,
 * at_ms }, while its snooze holds. Marking done, ignoring or archiving ends the snooze. */
function inboxSnoozed(r) {
  return Boolean(r.snoozed) && r.state !== "done" && r.state !== "ignored" && r.state !== "archived";
}

/** Until when request `r` is snoozed, in words: "until 09:00", or "until there's new activity"
 * when its until_ms is null; "" when it isn't snoozed. */
function inboxSnoozedUntil(r) {
  const s = r.snoozed;
  if (!s || typeof s !== "object") return "";
  return Number.isFinite(s.until_ms) ? `until ${stamp(s.until_ms)}` : "until there's new activity";
}

/** GET /api/inbox's `answer` with the requests it lists apart as snoozed (#2621) among its
 * requests, so the panel folds them under Snoozed and counts them nowhere. */
function inboxWithSnoozed(answer) {
  const snoozed = Array.isArray(answer?.snoozed) ? answer.snoozed : [];
  if (!snoozed.length) return answer;
  const listed = answer.requests ?? [];
  const ids = new Set(listed.map((r) => r.id));
  return { ...answer, requests: [...listed, ...snoozed.filter((r) => !ids.has(r.id))], snoozed: [] };
}

/** A full answer of the Inbox's list (#3182): its first page replaces what was read, so Show
 * more reads on from where it ends (its `next`); the snoozed requests are among the others
 * (inboxWithSnoozed). */
function inboxFirstPage(answer, source = inboxState) {
  source.next = typeof answer?.next === "string" ? answer.next : null;
  source.cursors = {};
  // A cursor names the last request. Only its own list can continue from it; the
  // others start with their first filtered page, merging any rows already read.
  const last = answer?.requests?.at(-1);
  if (source.next && last) {
    const together = source !== inboxState && inboxIgnoredTogether();
    source.cursors[inboxViewName(last, together)] = source.next;
  }
  return inboxWithSnoozed(answer);
}

/** Whether the panel holds only some pages of the Inbox's list (#3182): the agent counts its
 * requests (`total`) then, and the panel keeps its counts. */
function inboxPaged(info) {
  return Number.isFinite(info?.total);
}

/** How long the find's typing settles before the agent is asked what it finds (#3182). */
const INBOX_FIND_MS = 300;

/** The states the agent filters the Inbox's requests by (GET /api/inbox's `state`). */
const INBOX_FOUND_STATES = ["new", "waiting", "triaged", "done", "done_elsewhere", "ignored", "archived"];

/** The toolbar's chips the agent filters by, each as GET /api/inbox's filter of that name. */
const INBOX_FOUND_CHIPS = ["state", "source", "kind", "grade"];

/** What the agent is asked for the find and the toolbar's chips that are on (#3182), so they
 * find every request, not only those read: null with neither on, else { key, path, chips,
 * finding, keeps, none }. `path` reads the first page of the requests they keep: `q` the find's words
 * and numbers, each chip as its filter, and the find's is: as `state` too. `none`: no request
 * can match (an is: no state of the Inbox's, or none the State chips keep), so nothing is
 * asked. The agent can't filter by the find's other qualifiers (peer:, repo:, model:, plan:,
 * pr:, issue:, priority:) or by since:, so `keeps` tests each request it found for them here
 * (null when the find asks none of them); a lone peer:, repo: or model: goes in `q` too, so
 * the agent sends fewer. */
function inboxAsk() {
  const on = (typeof paneSectionState === "function" ? paneSectionState("inbox")?.on : null) ?? {};
  const query = typeof inboxFindQuery === "function" ? inboxFindQuery() : "";
  const parsed = typeof paneFindParse === "function" ? paneFindParse(query) : null;
  const finding = Boolean(parsed && paneFindActive(parsed));
  const chips = {};
  for (const param of INBOX_FOUND_CHIPS) {
    const values = [...new Set(on[param] ?? [])].sort();
    if (values.length) chips[param] = values;
  }
  if (!finding && !Object.keys(chips).length) return null;
  const chipsKey = JSON.stringify(chips);
  const quals = { ...(finding ? parsed.quals : {}) };
  let none = false;
  if (quals.is) {
    const states = [...new Set(quals.is.filter((s) => INBOX_FOUND_STATES.includes(s)))].sort();
    const both = chips.state ? chips.state.filter((s) => states.includes(s)) : states;
    if (both.length) chips.state = both;
    else none = true;
    delete quals.is;
  }
  const words = finding ? [...parsed.words, ...parsed.numbers.map(String)] : [];
  for (const kind of ["peer", "repo", "model"]) {
    if (quals[kind]?.length === 1) words.push(...quals[kind][0].split(/\s+/).filter(Boolean));
  }
  const params = new URLSearchParams({ limit: String(INBOX_PAGE) });
  // A local-only find still needs its own page and cursors. Reusing INBOX_LIST_PATH
  // would get a delta or 304 for the unfiltered list instead of a first page.
  if (words.length || !Object.keys(chips).length) params.set("q", words.join(" "));
  for (const param of INBOX_FOUND_CHIPS) if (chips[param]) params.set(param, chips[param].join(","));
  const since = finding ? parsed.since : null;
  const local = Object.keys(quals).length || since !== null
    ? { words: [], numbers: [], quals, since, errors: [], empty: false } : null;
  // A row's summary holds its newest place only, the newest time it was asked at.
  const keeps = local
    ? (r) => paneFindMatch(local, "", paneFindInboxRecord({ ...r, places: r.places ?? (r.place ? [r.place] : []) }))
    : null;
  const path = `/api/inbox?${params}`;
  return { key: JSON.stringify([path, chipsKey, finding ? query : "", none]), path, chips: chipsKey, finding, keeps, none };
}

/** Asks the agent again once the find or the toolbar's chips change (#3182), while the panel
 * reads the Inbox by pages: what it found for them before is forgotten, and drawn meanwhile.
 * A find typed is asked once the typing settles (INBOX_FIND_MS), a chip at once. */
function inboxSyncFound() {
  const ask = inboxPaged(inboxState.info) ? inboxAsk() : null;
  const found = inboxState.found;
  if (found && ask && found.key === ask.key) {
    found.keeps = ask.keeps;
    return;
  }
  if (!found && !ask) return;
  if (found?.timer) clearTimeout(found.timer);
  if (found?.path) keptForget(found.path);
  if (!ask) {
    inboxState.found = null;
    return;
  }
  const next = {
    key: ask.key, path: ask.none ? null : ask.path, chips: ask.chips, finding: ask.finding, keeps: ask.keeps,
    answer: ask.none ? { requests: [], total: 0 } : null, pending: null, next: null, error: "",
    reading: !ask.none, previous: found?.answer ?? found?.previous ?? null, timer: null, whole: null,
  };
  next.whole = (answer) => inboxFirstPage(answer, next);
  inboxState.found = next;
  if (ask.none) return;
  const typed = Boolean(found) && found.chips === ask.chips;
  if (typed && typeof setTimeout === "function") next.timer = setTimeout(() => inboxReadFound(next), INBOX_FIND_MS);
  else inboxReadFound(next);
}

/** Reads the first page of what the agent finds for `found` (see inboxSyncFound) and draws it,
 * unless the find or the chips changed meanwhile. Its copy is kept as the Inbox's is, read again
 * on its collection's events (inboxReread). */
async function inboxReadFound(found) {
  found.timer = null;
  try {
    const answer = await readKept(found.path, { list: "requests", whole: found.whole, reread: inboxReread });
    if (inboxState.found !== found) return;
    found.answer = inboxWithSnoozed(answer);
    found.error = "";
  } catch (err) {
    if (inboxState.found !== found) return;
    found.error = `The Inbox can't be searched: ${err.message}`;
  }
  found.reading = false;
  found.previous = null;
  inboxState.shown = inboxShown();
  renderInbox();
}

/** Whether the list draws what the agent found for the find and the chips (#3182): once it
 * answered (or, while it reads again, what it found before). */
function inboxFinding() {
  const found = inboxState.found;
  return Boolean(found && (found.answer ?? found.previous));
}

/** What the list draws of what the agent found (#3182): { requests, total }, `requests` those
 * the find's qualifiers the agent can't filter by keep too, `total` how many match in all
 * (null when those hide some not read yet); null when the list draws the requests read. */
function inboxFoundView() {
  const found = inboxState.found;
  const answer = found && (found.answer ?? found.previous);
  if (!answer) return null;
  const listed = answer.requests ?? [];
  const requests = found.keeps ? listed.filter(found.keeps) : listed;
  const said = Number.isFinite(answer.total) ? answer.total : null;
  const total = !found.keeps ? said ?? requests.length : found.next ? null : requests.length;
  return { requests, total };
}

function inboxViewName(r, together) {
  if (inboxSnoozed(r)) return "snoozed";
  if (r.state === "done" || r.state === "archived") return r.state;
  if (r.state === "ignored" && !together) return "ignored";
  return "main";
}

function inboxIgnoredTogether() {
  return typeof paneSectionState === "function" && Boolean(paneSectionState("inbox")?.on.state?.includes("ignored"));
}

/** Count unread requests before local qualifiers and grouping. The Ignored chip puts
 * those requests in the main list, but is:ignored in Find leaves them in their fold. */
function inboxPages(sorted, together) {
  const found = inboxState.found;
  const source = found ?? inboxState;
  const answer = found ? found.answer : inboxState.info;
  const folds = found ? answer?.fold_matches : answer?.views;
  const page = (name) => ({ name, found, requests: [], read: 0 });
  const pages = { main: page("main") };
  for (const name of INBOX_FOLDS) pages[name] = page(name);
  for (const r of sorted) pages[inboxViewName(r, together)].requests.push(r);
  // The toolbar sorts by when requests were asked, not when the owner finished them.
  pages.done.requests.sort((a, b) => Date.parse(b.done_at) - Date.parse(a.done_at));
  if (!answer || !source.next) return pages;
  for (const r of answer.requests) pages[inboxViewName(r, together)].read += 1;
  pages.main.total = answer.total;
  for (const name of INBOX_FOLDS) {
    if (name === "ignored" && together) continue;
    const only = inboxState.info.views?.[name] === inboxState.info.total;
    pages[name].total = folds?.[name] ?? (only ? answer.total : pages[name].read);
    pages.main.total -= pages[name].total;
  }
  for (const p of Object.values(pages)) {
    p.more = source.cursors[p.name] !== null && p.read < p.total;
    p.mixed = p.total < answer.total;
    if (found?.keeps) p.total = null;
  }
  return pages;
}

/** The requests the panel holds: those read of the Inbox, and those the agent found for the
 * find and the chips (#3182). */
function inboxHeldRequests() {
  const found = inboxState.found;
  const answer = found && (found.answer ?? found.previous);
  const held = inboxState.info?.requests ?? [];
  return answer ? keptMerge(held, { added: answer.requests ?? [] }) : held;
}

/** Narrow a mixed query to one list, keeping the find and all its chips. */
function inboxViewPath(path, name) {
  const params = new URLSearchParams(path.split("?")[1]);
  if (name === "main") {
    const states = params.get("state")?.split(",") ?? INBOX_FOUND_STATES;
    const together = inboxIgnoredTogether();
    params.set("state", states.filter((state) => inboxViewName({ state }, together) === "main").join(","));
    params.set("snoozed", "false");
  } else if (name === "snoozed") params.set("snoozed", "true");
  else params.set("state", name);
  return `/api/inbox?${params}`;
}

/** Keep later pages with the original query so its live deltas apply to all of them.
 * A single fold's total must never replace the whole find's total. */
async function inboxReadMore({ name, found, mixed }) {
  const source = found ?? inboxState;
  const path = found ? found.path : INBOX_LIST_PATH;
  const ask = mixed ? inboxViewPath(path, name) : path;
  const cursors = source.cursors;
  const cursor = cursors[name];
  const page = await keptPage(path, cursor ? `${ask}&cursor=${encodeURIComponent(cursor)}` : ask);
  if (inboxState.found !== found || source.cursors !== cursors) return false;
  const kept = keptReads().get(INBOX_LIST_PATH);
  if (page.views && page.version > kept?.version) inboxKeepCounts(page);
  if (!mixed) {
    if (found) inboxKeepFoundPage(found, page);
    source.next = page.next;
  }
  cursors[name] = page.next;
  inboxAddRequests(page.items, found);
  if (found && found.answer.requests.length >= found.answer.total) found.next = null;
  return true;
}

/** Only this list's rows count. Before all main-list requests are read, we don't
 * know how many groups they will make. */
function inboxDrawMore(list, page, shown, loaded) {
  const host = list.nextElementSibling;
  const button = host.querySelector("button");
  const left = loaded - shown;
  host.hidden = !page.more && left <= 0;
  const total = !page.more ? loaded : page.name === "main" ? null : page.total;
  host.querySelector(".muted").textContent = host.hidden || !shown ? ""
    : total ? `Showing ${shown} of ${total}` : `Showing ${shown}`;
  if (!buttonBusy(button)) button.textContent = left > 0 ? `Show ${Math.min(INBOX_PAGE, left)} more` : "Show more";
  if (list.inboxPage?.found !== page.found || host.hidden) inboxSetText(host.querySelector(".form-error"), "");
  list.inboxPage = { ...page, shown, left };
}

/** Request `r` as its reading pane draws it (#3182): a page lists it as its row's summary, with
 * no text, places, references or triage's why, so the pane reads it whole once
 * (GET /api/inbox/requests/{id}) and again only once its summary changes (inboxDetailKey);
 * meanwhile it draws the summary, its newest place as its places. Its state comes from the
 * list, newer than the read. */
function inboxDetailed(r) {
  if (Array.isArray(r.places)) return r;
  const key = inboxDetailKey(r);
  const read = inboxState.details.get(r.id);
  if (read && read.key === key) {
    const { state, snoozed, back, done_at, done_by, done_elsewhere } = r;
    return { ...read.request, state, snoozed, back, done_at, done_by, done_elsewhere };
  }
  if (inboxState.detailFailed.get(r.id) !== key) inboxReadDetail(r);
  return { ...r, places: r.place ? [r.place] : [] };
}

/** What says request `r`'s summary changed, so its whole read is old (#3182): its `stamp`,
 * which moves with whatever it lists, its triage and grade too, which its `revision` doesn't. */
function inboxDetailKey(r) {
  return r.stamp ?? r.revision;
}

/** Reads request `r` whole for its reading pane (#3182), once at a time, and draws the panel
 * again with it. The read is kept for the summary it was read for, so one newer than the
 * summary shown isn't read again until the summary changes. A failure says so on its row, in
 * the agent's words, and isn't read again until the row is opened again or the request changes. */
async function inboxReadDetail(r) {
  if (inboxState.detailReads.has(r.id)) return;
  inboxState.detailReads.add(r.id);
  const key = inboxDetailKey(r);
  try {
    const answer = await api(`/api/inbox/requests/${encodeURIComponent(r.id)}`);
    const request = { ...answer };
    // Its messages, runs and follows: the panel reads the handlers' apart.
    for (const field of ["items", "runs", "follows"]) delete request[field];
    inboxState.details.set(r.id, { key, request });
    inboxState.detailFailed.delete(r.id);
    if (inboxState.errors.get(r.id)?.startsWith(INBOX_DETAIL_FAILED)) inboxState.errors.delete(r.id);
  } catch (err) {
    inboxState.detailFailed.set(r.id, key);
    inboxState.errors.set(r.id, `${INBOX_DETAIL_FAILED}: ${err.message}`);
  } finally {
    inboxState.detailReads.delete(r.id);
  }
  renderInbox();
}

/** What a failed whole read of a request says before the agent's words. */
const INBOX_DETAIL_FAILED = "What it says can't be read";

/** Whether Inbox action run `run` waits on the owner: a proposal asks for a sign-off, or is a
 * practice draft not graded yet. */
function inboxRunWaits(run) {
  return (run.proposals ?? []).some((p) => p.acted?.status === "asking"
    || (p.acted?.status === "practice" && !p.acted.graded));
}

/** Reads each of requests `ids` whole (#3182), without what a request's reading pane reads on
 * its own (items, runs, follows): the requests read. One the agent no longer has (404) goes in
 * `gone`, so it isn't asked for again. Other failures go to `failed` when given. */
async function inboxReadRequests(ids, gone, failed = null) {
  const read = await Promise.allSettled(ids.map((id) => api(`/api/inbox/requests/${encodeURIComponent(id)}`)));
  const items = [];
  read.forEach((answer, i) => {
    if (answer.status === "rejected") {
      if (answer.reason?.status === 404) gone.add(ids[i]);
      else failed?.(answer.reason);
      return;
    }
    const request = { ...answer.value };
    for (const field of ["items", "runs", "follows"]) delete request[field];
    items.push(request);
  });
  return items;
}

/** Adds requests `items` to the pages read and their kept copy, for the Inbox or a search. */
function inboxAddRequests(items, found = null, moving = false) {
  keptAppend(found ? found.path : INBOX_LIST_PATH, "requests", items);
  const pending = found ? found.pending : inboxState.pending;
  const visible = found ? found.answer : inboxState.info;
  // Keep the old rows until inboxShowMoves can count the transition in both lists.
  for (const kept of [moving && pending ? null : visible, pending].filter(Boolean)) {
    kept.requests = keptMerge(kept.requests, { added: items });
  }
  if (!found) for (const r of items) inboxState.seen?.add(r.id);
}

/** Reads whole each request that an Inbox action's sign-off or practice draft waits on but that
 * the pages read don't hold (#3182), and adds it to them, so Needs you and the list show it as
 * they did when the Inbox came whole: whether it added one. A request the agent no longer has
 * isn't asked for again. */
async function inboxReadAsked() {
  const info = inboxState.pending ?? inboxState.info;
  if (!inboxPaged(info)) return false;
  const held = new Set((info.requests ?? []).map((r) => r.id));
  const gone = (inboxState.askedGone ??= new Set());
  const wanted = new Set();
  for (const run of inboxState.runs ?? []) {
    if (held.has(run.request) || gone.has(run.request)) continue;
    if (inboxRunWaits(run)) wanted.add(run.request);
  }
  if (!wanted.size) return false;
  const items = await inboxReadRequests([...wanted], gone);
  if (!items.length) return false;
  inboxAddRequests(items);
  return true;
}

/** Reads what Needs you shows of the Inbox while its page is closed (#3523): what the handlers
 * did (their runs), and whole each request an action's sign-off or practice draft waits on, into
 * inboxState.asked. The page's list isn't read: the Tasks pane's line counts from the agent's
 * state (state.inboxCounts). The requests are read again only when the ones waiting, or how many
 * wait for the owner, change. While the Tasks pane is hidden it reads nothing until it shows
 * (#3182), and while the page shows, the page's own reads keep Needs you. */
async function loadInboxAsked() {
  if (typeof readWhenShown === "function" && !readWhenShown("inbox-asked", $("#tasks-pane"), loadInboxAsked)) return;
  if (!inboxState.available || inboxPageShown()) return;
  const seq = ++inboxState.askedSeq;
  const redraw = () => {
    if (typeof requestRedraw === "function") requestRedraw("needs-you");
    else if (typeof renderNeedsYou === "function") renderNeedsYou();
  };
  let runs;
  try {
    runs = await readKept("/api/inbox/runs", { list: "runs" });
  } catch (err) {
    if (seq !== inboxState.askedSeq) return;
    if (err.status === 403) inboxState.available = false;
    else inboxState.askedError = `What your handlers did can't be read: ${err.message}`;
    redraw();
    return;
  }
  if (seq !== inboxState.askedSeq) return;
  inboxState.runs = runs.runs ?? [];
  inboxState.runsRead = true;
  inboxState.askedError = "";
  const gone = (inboxState.askedGone ??= new Set());
  // Each request a run waits on, those the agent no longer had too: one brought back elsewhere
  // moves the count of those waiting, and is read again then.
  const wanted = [...new Set(inboxState.runs.filter(inboxRunWaits).map((run) => run.request))].sort();
  for (const id of [...gone]) if (!wanted.includes(id)) gone.delete(id);
  const waiting = typeof state === "object" ? state?.inboxCounts?.needs_you ?? null : null;
  const key = JSON.stringify([wanted, waiting]);
  if (key !== inboxState.askedKey) {
    const items = wanted.length ? await inboxReadRequests(wanted, gone) : [];
    if (seq !== inboxState.askedSeq) return;
    for (const r of items) gone.delete(r.id);
    inboxState.asked = new Map(items.map((r) => [r.id, r]));
    // One whose read failed for another reason is read again at the next look.
    const settled = wanted.every((id) => gone.has(id) || inboxState.asked.has(id));
    inboxState.askedKey = settled ? key : null;
  }
  inboxState.askedRead = true;
  redraw();
}

/** When the snooze dialog's `choice` ends, by `now`'s clock (#2621), each in local time:
 * { until, ms } (until in milliseconds since the Unix epoch, as the bulk route takes it, or
 * "activity" with ms null), or { error } for a picked time (`picked`, a datetime-local value)
 * that is missing or isn't after now. */
function inboxSnoozeUntil(choice, now, picked = "") {
  if (choice === "activity") return { until: "activity", ms: null };
  const at = new Date(now);
  if (choice === "hour") {
    at.setTime(now + 3_600_000);
  } else if (choice === "tomorrow" || choice === "monday") {
    const days = choice === "tomorrow" ? 1 : ((8 - at.getDay()) % 7) || 7;
    at.setDate(at.getDate() + days);
    at.setHours(9, 0, 0, 0);
  } else {
    if (!picked) return { error: "Pick a date and a time." };
    // A datetime-local value names no zone: Date reads it as local time.
    const ms = new Date(picked).getTime();
    if (!Number.isFinite(ms)) return { error: "Pick a date and a time." };
    if (ms <= now) return { error: "Pick a time after now." };
    at.setTime(ms);
  }
  return { until: at.getTime(), ms: at.getTime() };
}

/** What each verdict says a request needs. */
const INBOX_VERDICTS = { act: "needs action", fyi: "for your information", none: "needs nothing" };

/** A tally's kind in words: triage named a kind, or else only its verdict. */
const INBOX_TALLY_KINDS = { act: "Needs action, no kind named", fyi: "For your information", none: "Needs nothing" };

/** What the panel draws from, as text: the requests, the runs, the follows and why they
 * couldn't be read. */
function inboxShown() {
  const found = inboxState.found;
  return JSON.stringify([inboxState.info, inboxState.runs, inboxState.follows, inboxState.handledError,
    found?.answer ?? null, found?.error ?? ""]);
}

/** Loads the Inbox into its panel: the requests, and what the handlers did with them (their
 * runs and follows). A digital worker's agent refuses it: the panel stays hidden, and nothing
 * says so. Another failure shows in the panel, in the agent's words. A `live` update (the page's
 * refresh, not the owner's action) changes no row while the pointer or the focus is in the list:
 * its requests wait until both leave it (see inboxCalmEnded). A move's refresh waits too, except
 * for the rows the owner moved (inboxReloadAfter). New requests, live or not, wait for
 * "N new – show" (#2893). The first load says the panel is reading once it takes a while
 * (INBOX_LOADING_AFTER_MS), and Retry's (`retry`) says so at once (#2621). While the Inbox's page
 * is closed (#3523), a live update reads nothing: it waits until the page opens (#3182). */
async function loadInbox({ live = false, retry = false, moving = false } = {}) {
  if (live && typeof readWhenShown === "function" && !readWhenShown("inbox", $("#inbox-page"), inboxReread)) return;
  const seq = ++inboxState.seq;
  let timer = null;
  if (retry) {
    inboxState.loading = true;
    inboxDrawStates();
  } else if (!inboxState.info && inboxState.available && !inboxState.error && typeof setTimeout === "function") {
    timer = setTimeout(() => {
      if (seq !== inboxState.seq) return;
      inboxState.loading = true;
      renderInbox();
    }, INBOX_LOADING_AFTER_MS);
  }
  // What the agent found for the find and the chips (#3182) is read again with the Inbox.
  const found = inboxState.found?.path && inboxState.found.answer ? inboxState.found : null;
  const [inbox, runs, follows, searched] = await Promise.allSettled([
    // The requests update on their collection events (#3181): each read asks for what changed
    // since the copy kept, and a 304 is nothing changed. The copy keeps the snoozed requests
    // among the others, as a delta lists them. The runs and follows name no collection: the
    // Inbox's events read them with it (what the handlers did moves its version), so nothing
    // reads them, or the Inbox with them, on a timer.
    readKept(INBOX_LIST_PATH, { list: "requests", whole: inboxFirstPage, reread: inboxReread }),
    readKept("/api/inbox/runs", { list: "runs" }),
    readKept("/api/inbox/follows", { list: "follows" }),
    found ? readKept(found.path, { list: "requests", whole: found.whole, reread: inboxReread }) : null,
  ]);
  if (timer !== null) clearTimeout(timer);
  if (seq !== inboxState.seq) return;
  const loading = inboxState.loading;
  inboxState.loading = false;
  if (inbox.status === "rejected") {
    if (inbox.reason.status === 403) {
      inboxState.available = false;
      inboxState.info = null;
      inboxState.pending = null;
    } else {
      inboxState.error = `The Inbox can't be read: ${inbox.reason.message}`;
    }
  } else {
    const failed = inboxState.error;
    inboxState.available = true;
    inboxState.error = "";
    // A move may have updated the collection while this read waited for runs or follows.
    const answer = inboxWithSnoozed(keptLatest(INBOX_LIST_PATH) ?? inbox.value);
    // A request the agent lists again was brought back, here or elsewhere (#3523).
    for (const r of answer?.requests ?? []) inboxState.askedGone?.delete(r.id);
    const held = (live || moving) && inboxState.info && inboxCalmHeld();
    if (held) {
      inboxState.pending = answer;
      // Only the rows wait for the pointer or focus to leave, not a change to "off".
      inboxDrawStates();
    } else inboxApply(answer);
    if (found && inboxState.found === found && searched.status === "fulfilled" && searched.value) {
      const again = inboxWithSnoozed(keptLatest(found.path) ?? searched.value);
      if (held) found.pending = again;
      else Object.assign(found, { answer: again, pending: null });
    }
    if (runs.status === "fulfilled") {
      inboxState.runs = runs.value.runs ?? [];
      inboxState.runsRead = true;
    }
    const followed = JSON.stringify(inboxState.follows);
    if (follows.status === "fulfilled") inboxState.follows = follows.value.follows ?? [];
    // The handlers' cards in Settings › Inbox list what each follows now.
    if (JSON.stringify(inboxState.follows) !== followed) renderInboxHandlers();
    const refused = [runs, follows].find((answer) => answer.status === "rejected");
    inboxState.handledError = refused ? `What your handlers did can't be read: ${refused.reason.message}` : "";
    // A request whose action waits on the owner shows in Needs you, read or not (#3182).
    if (await inboxReadAsked()) inboxState.shown = null;
    if (seq !== inboxState.seq) return;
    inboxAskedFresh();
    // The address #inbox/<request> selects its request once the Inbox is read (#3523).
    if (inboxState.revealPending && await inboxRevealRead(inboxState.revealPending)) inboxState.shown = null;
    if (seq !== inboxState.seq) return;
    inboxDrawFresh();
    const was = inboxState.shown;
    inboxState.shown = inboxShown();
    if (inboxState.shown === was && !failed && !loading) {
      inboxRevealDue();
      return;
    }
  }
  // A live update draws the panel with the others of its frame (#3184); one that reveals a
  // request draws it now, to focus its row.
  if (live && !inboxState.revealPending && typeof requestRedraw === "function") requestRedraw("inbox");
  else renderInbox();
  inboxRevealDue();
}

/** Reads the Inbox again on a collection event (#3181): a live update, which moves no row under
 * the pointer or the focus (#2893). */
function inboxReread() {
  return loadInbox({ live: true });
}

/** Draws from GET /api/inbox's `answer` from now on (#2893). The list keeps drawing the requests
 * it drew that are still there; one new waits for "N new – show", unless the list had none to
 * draw: then it draws them all. */
function inboxApply(answer) {
  inboxState.info = answer;
  inboxState.pending = null;
  // A new direct ask can bring the request back before its inline Undo expires.
  if ($("#inbox-done-undo")?.firstElementChild) {
    for (const r of answer.requests) {
      if (r.state !== "done") undoOffers.get(`inbox-done:${r.id}`)?.end();
    }
  }
  const ids = (answer?.requests ?? []).map((r) => r.id);
  const kept = inboxState.seen ? ids.filter((id) => inboxState.seen.has(id)) : [];
  inboxState.seen = new Set(kept.length ? kept : ids);
}

/** Whether the pointer or the focus is in the list (its rows and the Ignored fold), where a live
 * update waits so no row moves or goes under them (#2893). */
function inboxCalmHeld() {
  const rows = $("#inbox-rows");
  return Boolean(rows) && (inboxState.pointer || rows.contains(document.activeElement));
}

/** The pointer or the focus left the list: the live update held meanwhile, if any, is drawn now,
 * once neither is in it. */
function inboxCalmEnded() {
  const found = inboxState.found;
  if ((!inboxState.pending && !found?.pending) || inboxCalmHeld()) return;
  if (inboxState.pending) inboxApply(inboxState.pending);
  if (found?.pending) Object.assign(found, { answer: found.pending, pending: null });
  inboxState.shown = inboxShown();
  renderInbox();
}

/** The ids of the requests the agent listed last that the list doesn't draw yet (#2893). */
function inboxNewIds() {
  const latest = inboxState.pending ?? inboxState.info;
  const seen = inboxState.seen;
  return seen ? (latest?.requests ?? []).filter((r) => !seen.has(r.id)).map((r) => r.id) : [];
}

/** "N new – show" over the list while new requests wait (#2893), in a status region that says
 * so as their count changes. */
function inboxDrawFresh() {
  const button = $("#inbox-fresh-show");
  if (!button) return;
  const n = inboxNewIds().length;
  const text = n ? `${n} new – show` : "";
  button.hidden = !n;
  if (button.textContent !== text) button.textContent = text;
}

/** "N new – show": draws the new requests in their places, with any live update held, and
 * focuses the first of them the list shows (else its tab stop), as the button goes. */
function inboxShowNew() {
  const fresh = new Set(inboxNewIds());
  if (!fresh.size) return;
  if (inboxState.pending) inboxApply(inboxState.pending);
  for (const id of fresh) inboxState.seen.add(id);
  inboxState.shown = inboxShown();
  renderInbox();
  const first = inboxListIds().all.find((id) => fresh.has(id));
  const button = first ? inboxListButton(first) : null;
  const stop = button ?? inboxListButtons($("#inbox-list")).find((b) => b.getAttribute("tabindex") === "0");
  if (stop) inboxFocusRow(stop.dataset.row);
  else $("#inbox-h").focus();
}

/** Show another page of this list only. Sorting and grouping can put new rows
 * before old ones, so find the first new row by its key, not its position. */
async function inboxShowMore(list, button) {
  const page = list.inboxPage;
  if (buttonBusy(button) || !page || (!page.left && !page.more)) return;
  const before = new Set(inboxListButtons(list).map((b) => b.dataset.row));
  const active = document.activeElement;
  if (!page.left) {
    const error = button.parentNode.querySelector(".form-error");
    inboxSetText(error, "");
    try {
      if (!await busyButton(button, "Reading…", () => inboxReadMore(page))) return;
    } catch (err) {
      if (inboxState.found === page.found) inboxSetText(error, `The next requests can't be read: ${err.message}`);
      return;
    }
    if (inboxState.found !== page.found) return;
  }
  const focus = document.activeElement === active && list.closest("details")?.open !== false;
  list.windowShown = page.shown + INBOX_PAGE;
  renderInbox();
  if (!focus) return;
  const buttons = inboxListButtons(list);
  const first = buttons.find((b) => !before.has(b.dataset.row));
  if (first) inboxFocusRow(first.dataset.row);
  else if (button.parentNode.hidden) {
    const fold = list.closest("details");
    const summary = fold && !fold.hidden ? fold.querySelector("summary") : null;
    (buttons.at(-1) ?? summary ?? $("#inbox-find-input")).focus();
  }
}

/** The requests in state order, newest ask first. The Done fold sorts by completion instead. */
function inboxSorted(requests) {
  return [...requests].sort(inboxTriageOrder);
}

/** inboxSorted's order of two requests; the Inbox's toolbar sorts by it too (By triage). */
function inboxTriageOrder(a, b) {
  return (INBOX_STATES[a.state]?.rank ?? 9) - (INBOX_STATES[b.state]?.rank ?? 9) || b.asked_ms - a.asked_ms;
}

/** How many of the handlers' proposals wait for the owner: changes to sign off, and practice
 * drafts not graded yet. Those of a request done here or elsewhere, snoozed, archived or deleted
 * (#3523) don't count. */
function inboxWaitingAnswers() {
  let signOffs = 0;
  let drafts = 0;
  const done = new Set((inboxState.info?.requests ?? [])
    .filter((r) => r.state === "done" || r.state === "done_elsewhere" || r.state === "archived" || inboxSnoozed(r)).map((r) => r.id));
  for (const id of inboxState.askedGone ?? []) done.add(id);
  for (const run of inboxState.runs) {
    if (done.has(run.request)) continue;
    for (const p of run.proposals ?? []) {
      if (p.acted?.status === "asking") signOffs += 1;
      else if (p.acted?.status === "practice" && !p.acted.graded) drafts += 1;
    }
  }
  return { signOffs, drafts };
}

/** Draws the panel from what the page knows, the selected request's reading pane open under its
 * row (a request no longer listed is no longer selected, and the pane keeps its scroll). Focus
 * that was in a request's row goes back to
 * the same control of its row drawn again, else to the control the gone one names as its
 * fallback (what a proposal or a follow says it ended as), else to the row's first control, or
 * to the panel's heading once the row is gone; a field disabled while its request runs gets
 * it back once it is enabled again, with the caret where it was (a busy button keeps it: it is
 * only aria-disabled, #2670). With `still`, as a dialog closes, a control that gets the focus
 * back doesn't scroll the page (#4551). */
function renderInbox({ restored = [], still = false } = {}) {
  // The Needs you strip lists the requests that wait on you (ui/app/27-needs-you.js), whether or
  // not the Inbox's page is on this page.
  if (typeof renderNeedsYou === "function") renderNeedsYou();
  const panel = $("#inbox-panel");
  if (!panel) return;
  const info = inboxState.info;
  const all = info?.requests ?? [];
  // While the find or a chip is on, the list draws what the agent found for them (#3182),
  // which shows whole; else the requests read, new ones waiting for "N new – show" (#2893)
  // though the header counts them already.
  inboxSyncFound();
  const view = inboxFoundView();
  const requests = view ? view.requests : inboxState.seen ? all.filter((r) => inboxState.seen.has(r.id)) : all;
  // The page shows the panel once the Inbox is read, reading or failed (#3523), even off and
  // empty, as it says so; a digital worker's agent, which has none, says that instead.
  panel.hidden = !inboxState.available || (!info && !inboxState.error && !inboxState.loading);
  const unavailable = $("#inbox-unavailable");
  if (unavailable) unavailable.hidden = inboxState.available;
  const findBar = $("#inbox-find");
  if (findBar) findBar.hidden = !inboxState.available;
  const active = document.activeElement;
  const row = panel.contains(active) ? active.closest("[data-request], [data-group], [data-group-undo], [data-snooze-undo]") : null;
  const lost = active === document.body || !active?.isConnected;
  const caret = typeof active?.selectionStart === "number" ? [active.selectionStart, active.selectionEnd] : null;
  const attr = row ? ["data-request", "data-group", "data-group-undo", "data-snooze-undo"].find((a) => row.hasAttribute(a)) : null;
  const kept = row ? {
    attr, id: row.getAttribute(attr), key: active.dataset.inboxFocus, fallback: active.dataset.inboxFallback, caret,
  } : lost ? inboxState.refocus : null;
  inboxState.refocus = null;
  const triageError = info?.triage_error;
  const failedTriage = $("#inbox-triage-error");
  failedTriage.hidden = !triageError;
  failedTriage.textContent = triageError ? `Triage couldn't run at its last look, ${stamp(triageError.at_ms)}: ${triageError.error}` : "";
  // The toolbar (ui/pane-sections.js) filters and sorts them, or only sorts what the agent found
  // for its chips. Snoozed ones fold apart (#2621), and so do ignored ones, except while its
  // Ignored chip is on: then they are listed with the rest.
  const whole = inboxPaged(info) ? info.total : all.length;
  const options = view ? { server: true, total: view.total, offered: all, count: whole } : {};
  const sorted = typeof paneSectionShow === "function" ? paneSectionShow("inbox", requests, renderInbox, options) : inboxSorted(requests);
  // The toolbar is made by its first draw, with the chips saved on.
  if (!view && inboxState.found === null) inboxSyncFound();
  const searched = inboxState.found;
  const together = inboxIgnoredTogether();
  const pages = inboxPages(sorted, together);
  const open = pages.main.requests;
  // Read by pages (#3182), the panel counts those waiting from the agent's counts.
  const waiting = inboxPaged(info) ? info.counts?.waiting ?? 0
    : all.filter((r) => r.state === "waiting" && !inboxSnoozed(r)).length;
  const { signOffs, drafts } = inboxWaitingAnswers();
  $("#inbox-count").textContent = info ? [
    `${waiting} waiting`,
    signOffs ? `${signOffs} to sign off` : null,
    drafts ? `${drafts} ${drafts === 1 ? "draft" : "drafts"} to grade` : null,
  ].filter(Boolean).join(" · ") : "";
  const list = $("#inbox-list");
  // A request gone from the Inbox, or filtered out, is no longer selected.
  if (inboxState.selected && !sorted.some((r) => r.id === inboxState.selected)) inboxState.selected = null;
  const scroll = inboxState.selected ? $(`#inbox-${inboxState.selected}-reading`)?.scrollTop : 0;
  // Each row carries what the pane's find bar (ui/pane-find.js) reads of it; a done-elsewhere
  // one is excluded from local counts (#2892). Like requests fold into a group (#2893), whose
  // rows the find bar reads as the list's own (data-find-group).
  const found = (r) => {
    const row = typeof paneFindTag === "function" ? paneFindTag(inboxRow(r, true), paneFindInboxRecord(r)) : inboxRow(r, true);
    if (r.state === "done_elsewhere") row.setAttribute("data-find-uncounted", "");
    return row;
  };
  // With a whole list rather than a page, Find has no server total. Search Done
  // even when its fold is closed and has no rows in the DOM.
  const localFind = !searched && inboxFindTest();
  if (localFind) pages.done.requests = pages.done.requests.filter((r) => !localFind(found(r)));
  list.inboxDoneMatches = localFind ? pages.done.requests.length : 0;
  // A row or group whose request didn't change is drawn again as the same element (#3184), and
  // only those the list draws are made, unless the find must read them all.
  const used = new Set();
  const listRow = (r) => inboxCachedRow(`list:${r.id}`, r, () => found(r), used);
  // An open group draws these of its rows however far down they are.
  const held = new Set([inboxState.selected, inboxState.cursor, kept?.attr === "data-request" ? kept.id : null, ...restored].filter(Boolean));
  const items = inboxPage(inboxGroups(open).map((g) => (g.requests.length > 1
    ? inboxPageItem(`group:${g.id}`, g.requests, () => inboxCachedGroup(g, listRow, used, held))
    : inboxPageItem(g.requests[0].id, g.requests, () => listRow(g.requests[0])))), kept, restored, pages.main);
  // Don't announce the previous query's total while waiting for this one. With local
  // qualifiers, count matches on the pages read, but don't claim a miss with pages left.
  const matches = searched?.answer && !searched.error && view
    ? view.total ?? (view.requests.length || null) : null;
  if (searched || !info) {
    list.setAttribute("data-found", "server");
    if (matches === null) list.removeAttribute("data-total");
    else list.setAttribute("data-total", String(matches));
  } else {
    list.removeAttribute("data-found");
    list.removeAttribute("data-total");
  }
  // An ignored group's Undo shows where the group was, and a snooze's where its rows were.
  const undos = [
    ...[...inboxState.ignoredGroups].map(([key, gone]) => [gone.at, `undo-group:${key}`, () => inboxIgnoredGroupItem(key, gone)]),
    ...[...inboxState.snoozedUndos.values()].map((s) => [s.at, `undo-snooze:${s.id}`, () => inboxSnoozeUndoItem(s)]),
  ].sort((a, b) => a[0] - b[0]);
  for (const [at, key, item] of undos) items.splice(Math.min(at, items.length), 0, { key, node: item() });
  reconcileList(list, items, { key: (i) => i.key, create: (i) => i.node, update: (_, i) => i.node });
  // A fold's first match may be on a later page. Only the panel can count matches for
  // qualifiers the agent doesn't handle.
  const folds = searched?.finding && searched.answer && !searched.keeps ? searched.answer.fold_matches : null;
  const foldLists = inboxFolds();
  for (const [fold, , name] of foldLists) inboxDrawFold(fold, pages[name], used);
  for (const key of [...inboxState.rows.keys()]) if (!used.has(key)) inboxState.rows.delete(key);
  inboxDrawViewCounts({
    snoozed: pages.snoozed.requests.length,
    done: pages.done.requests.length,
    ignored: together ? open.filter((r) => r.state === "ignored").length : pages.ignored.requests.length,
    archived: pages.archived.requests.length,
    done_elsewhere: open.filter((r) => r.state === "done_elsewhere").length,
  }, together, folds);
  // A filter that hides a checked request unchecks it (#2893).
  inboxState.filteredOut = view ? Math.max(0, whole - (view.total ?? requests.length)) : requests.length - sorted.length;
  inboxSyncSelection();
  // The agent counts matches in the folds and on pages not read yet, unlike inboxListIds.
  const listed = requests.some((r) => inboxViewName(r, false) === "main");
  const filtering = sorted.length < requests.length || Boolean(localFind);
  inboxState.noMatch = searched ? !searched.error && searched.answer?.total === 0
    : listed && filtering && !inboxListIds().shown.length && !pages.done.requests.length;
  inboxDrawStates();
  inboxRove();
  inboxSyncReading(scroll);
  inboxDrawFresh();
  renderInboxTallies(info?.tallies ?? {});
  // The find reads the rows inside groups and folds, drawn again without a change to the list's
  // own children: it finds again, so they follow the query.
  if (typeof inboxFindRefresh === "function") inboxFindRefresh();
  if (!kept) return;
  const again = panel.querySelector(`[${kept.attr ?? "data-request"}="${kept.id}"]`);
  // A folded group draws none of its rows (#3184).
  const folded = again ? (inboxRowShows(again) ? null : again.closest("[data-group]"))
    : (kept.attr ?? "data-request") === "data-request" ? inboxListed(kept.id)?.group ?? null : null;
  const hidden = !again || foldLists.some(([f]) => f.contains(again) && !f.open) || Boolean(folded);
  const find = (key) => (key ? again.querySelector(`[data-inbox-focus="${key}"]`) : null);
  // A row folded into its group gives focus to the group's toggle.
  const target = folded ? folded.querySelector(".inbox-group-toggle")
    : hidden ? null : find(kept.key) || find(kept.fallback) || again.querySelector("button, a");
  if (target?.disabled) {
    inboxState.refocus = kept;
    return;
  }
  (target ?? $("#inbox-h")).focus({ preventScroll: still && Boolean(target) });
  if (target && kept.caret && target.dataset.inboxFocus === kept.key) target.setSelectionRange?.(...kept.caret);
}

/** GET /api/inbox's report of the sources that are on (#2621), each { name, checked (when it
 * last read it, ms, or null), stale (overdue), error (why its last read failed, or read only
 * part of it, in the agent's words, or "") }; none when the agent doesn't report them.
 * When the agent couldn't read them (`sources_error`), one that stands for them all, with why. */
function inboxSources(info) {
  if (info?.sources_error) return [{ name: "The Inbox's sources", checked: null, error: String(info.sources_error) }];
  const sources = Array.isArray(info?.sources) ? info.sources.filter((s) => s.on !== false) : [];
  return sources.map((s) => {
    const error = s.error && typeof s.error === "object" ? s.error.error : s.error;
    const partial = Boolean(s.error?.partial);
    return {
      name: String(s.name ?? s.source ?? "A source"),
      checked: Number.isFinite(s.checked_ms) ? s.checked_ms : null,
      stale: s.stale === true,
      error: error ? `${partial ? "read only in part, " : ""}${error}` : "",
    };
  });
}

/** `names` in a sentence: "Teams", "Teams and GitHub", "Teams, mail and GitHub". */
function inboxAnd(names) {
  return names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
}

/** What the Inbox says with nothing to wait for (#2621): "Nothing waits for you · checked 09:42
 * · Teams, GitHub OK", by `sources` (see inboxSources), the time the newest look, once every
 * one of them was read. Before then, which weren't read yet: "Nothing here yet: GitHub hasn't
 * been read yet · checked 09:42 · Teams OK". With no report of them, what fills it. */
function inboxEmptyWords(sources) {
  if (!sources.length) {
    return "Nothing waits for you. Requests from Teams, mail, GitHub and Azure Boards show here once the Inbox reads them.";
  }
  const stale = sources.filter((s) => s.checked !== null && s.stale);
  const read = sources.filter((s) => s.checked !== null && !s.stale);
  const unread = sources.filter((s) => s.checked === null);
  return [
    unread.length
      ? `Nothing here yet: ${inboxAnd(unread.map((s) => s.name))} ${unread.length === 1 ? "hasn't" : "haven't"} been read yet`
      : stale.length ? null : "Nothing waits for you",
    ...stale.map((s) => `${s.name} hasn't been read recently (last checked ${stamp(s.checked)})`),
    read.length ? `checked ${stamp(Math.max(...read.map((s) => s.checked)))}` : null,
    read.length ? `${read.map((s) => s.name).join(", ")} OK` : null,
  ].filter(Boolean).join(" · ");
}

/** The sources of `failed` (see inboxSources) that couldn't be read, named, each with why. */
function inboxSourcesErrorWords(failed) {
  const verb = failed.length === 1 ? "its" : "their";
  return `${inboxAnd(failed.map((s) => s.name))} couldn't be read at ${verb} last look, so the Inbox may miss what ${failed.length === 1 ? "it holds" : "they hold"}: `
    + `${failed.map((s) => `${s.name}: ${s.error}`).join("; ")}`;
}

/** Sets `node`'s text to `text`, only when it changes, so a region (role alert or status) isn't
 * read out again for nothing. */
function inboxSetText(node, text) {
  if (node && node.textContent !== text) node.textContent = text;
}

/** Draws which of the Inbox's states shows (#2621), each its own: loading (the first load, once
 * it takes a while, or Retry's); the read's error, or the sources whose last read failed, named
 * in an alert, with Retry; off, with the sources' last looks; empty ("Nothing waits for you ·
 * checked …"), only while on and every source answered; and no match, when
 * the filters or the find hide every request, with Clear filters. */
function inboxDrawStates() {
  const info = inboxState.info;
  const loading = inboxState.loading;
  const latest = inboxState.pending ?? info;
  const sources = inboxSources(latest);
  const failed = sources.filter((s) => s.error);
  const off = latest?.on === false;
  $("#inbox-off").hidden = !off;
  const checked = off ? sources.filter((s) => s.checked !== null) : [];
  inboxSetText($("#inbox-last-checked"), checked.length
    ? `Last checked: ${checked.map((s) => `${s.name} ${stamp(s.checked)}`).join("; ")}.` : "");
  inboxSetText($("#inbox-loading"), loading ? (info || inboxState.error ? "Reading the Inbox again…" : "Reading your Inbox…") : "");
  // Cleared while Retry's load runs, so the same error said again is read out again.
  inboxSetText($("#inbox-error"), loading ? "" : [inboxState.error, inboxState.found?.error, inboxState.handledError].filter(Boolean).join(" "));
  inboxSetText($("#inbox-sources-error"), loading || !failed.length ? "" : inboxSourcesErrorWords(failed));
  const retry = $("#inbox-retry-row");
  if (retry) retry.hidden = !inboxState.error && !failed.length;
  const requests = (info?.requests ?? []).filter((r) => !inboxState.seen || inboxState.seen.has(r.id));
  const listed = requests.some((r) => inboxViewName(r, false) === "main")
    || ["waiting", "new", "triaged", "done_elsewhere"].some((state) => info?.views?.[state] > 0);
  const empty = $("#inbox-empty");
  if (empty) {
    empty.hidden = !info || off || loading || Boolean(inboxState.error) || failed.length > 0 || listed || Boolean(inboxState.found);
    inboxSetText(empty, empty.hidden ? "" : inboxEmptyWords(sources));
  }
  const none = $("#inbox-no-match");
  if (none) none.hidden = loading || !inboxState.noMatch;
}

/** Retry: reads the Inbox again, its button saying "Retrying…" meanwhile. Once nothing failed,
 * the button goes and focus goes to the panel's heading. */
async function inboxRetry() {
  const button = $("#inbox-retry");
  await busyButton(button, "Retrying…", () => loadInbox({ retry: true }));
  if ($("#inbox-retry-row").hidden && (document.activeElement === button || !document.activeElement?.isConnected)) $("#inbox-h").focus();
}

/** Clear filters: turns the toolbar's filters off and clears the find, so every request shows
 * again; focus goes to the list's tab stop. */
function inboxClearFilters() {
  if (typeof paneSectionsBars !== "undefined") paneSectionsBars.get("inbox")?.clear();
  if (typeof inboxFindClear === "function") inboxFindClear();
  renderInbox();
  const stop = inboxListButtons($("#inbox-list")).find((b) => b.getAttribute("tabindex") === "0");
  if (stop) inboxFocusRow(stop.dataset.row);
  else $("#inbox-h").focus();
}

/** Whether the find's test `hides` (see inboxFindTest) hides list item `li`: a request's row it
 * doesn't match, or a group none of whose rows it matches, drawn or not (#3184). */
function inboxFindHides(li, hides) {
  if (!li.hasAttribute("data-find-group")) return hides(li);
  return inboxGroupRowsAll(li).every(hides);
}

/** One row or group of the list, for inboxPage: its data-row (`row`), the ids of its requests,
 * and `make`, which makes (or finds again) its element once, when it is needed. */
function inboxPageItem(row, requests, make) {
  let node = null;
  return { row, ids: requests.map((r) => r.id), make: () => (node ??= make()) };
}

/** The rows and groups of `items` (see inboxPageItem) the list draws (#2893), each { key, node }:
 * the first list.windowShown of those the find bar keeps, with those it hides among them, and
 * further as far as the last that holds the selected, focused (`kept`), checked, just restored
 * or keyboard's row, so paging never takes one of those away. Only those are made (#3184),
 * unless the find is on: it reads every one.
 * A group the find hides every row of is hidden too, as the find hides a row; its rows still
 * count in the find's counts. Draws Show more for the rest. */
function inboxPage(items, kept, restored, page) {
  const list = $("#inbox-list");
  list.windowShown ??= INBOX_PAGE;
  const hides = inboxFindTest();
  const held = new Set([inboxState.selected, inboxState.cursor, ...inboxState.checked, ...restored].filter(Boolean));
  if (kept?.attr === "data-request") held.add(kept.id);
  if (kept?.attr === "data-group") held.add(`group:${kept.id}`);
  let last = -1;
  items.forEach((item, i) => {
    if (held.has(item.row) || item.ids.some((id) => held.has(id))) last = i;
  });
  const drawn = [];
  let shown = 0;
  let total = 0;
  items.forEach((item, i) => {
    const li = hides ? item.make() : null;
    const counted = !li || !inboxFindHides(li, hides);
    if (li?.hasAttribute("data-find-group")) li.classList.toggle("pane-find-miss", !counted);
    if (counted) total += 1;
    if (shown >= list.windowShown && i > last) return;
    const node = li ?? item.make();
    if (!hides && node.hasAttribute("data-find-group")) node.classList.toggle("pane-find-miss", false);
    drawn.push({ key: item.row, node });
    if (counted) shown += 1;
  });
  list.windowShown = Math.max(list.windowShown, shown);
  inboxDrawMore(list, page, shown, total);
  return drawn;
}

/** How often triage was right, per kind, by the owner's grades. */
function renderInboxTallies(tallies) {
  const kinds = Object.keys(tallies).sort();
  $("#inbox-tallies").replaceChildren(...(kinds.length ? kinds.map((kind) => {
    const t = tallies[kind];
    const percent = t.graded ? Math.round((t.right * 100) / t.graded) : 0;
    return el("li", {},
      el("strong", {}, ...wholeWords(INBOX_TALLY_KINDS[kind] ?? kind)),
      `: right ${percent}% of the time, ${t.right} of ${t.graded} (kind ${t.kind_right} of ${t.graded}, repository ${t.repo_right} of ${t.graded})`);
  }) : [el("li", { class: "empty muted small", text: "No grades yet. Grade a request's triage to see how often it is right, per kind." })]));
}

/** What triage `t` said, in a line: what it needs, its kind and repository, how sure, by
 * what and when. */
function inboxTriageWords(t) {
  const what = [INBOX_VERDICTS[t.verdict] ?? t.verdict, t.kind].filter(Boolean).join(", ");
  const by = t.by === "model" ? `by ${t.model ?? "your model"}` : "by Proofkin's rules";
  return `Triage: ${what}${t.repo ? ` in ${t.repo}` : ""}. ${t.confidence}% sure, ${by}, ${stamp(t.at_ms)}.`;
}

/** The status chip's words for `r`: one triaged before that waits to be triaged again says so,
 * and one done elsewhere says what became of it ("Done elsewhere: merged"). */
function inboxStateText(r) {
  if (inboxSnoozed(r)) return ["Snoozed", inboxSnoozedUntil(r)].filter(Boolean).join(" ");
  if (r.state === "new" && r.triage) return "To triage again";
  const outcome = r.done_elsewhere?.reason;
  if (r.state === "done_elsewhere" && Object.hasOwn(INBOX_DONE_OUTCOMES, outcome ?? "")) {
    return `Done elsewhere: ${INBOX_DONE_OUTCOMES[outcome]}`;
  }
  return INBOX_STATES[r.state]?.text ?? r.state;
}

/** How someone asked the owner directly again, by a request's back.kind. */
const INBOX_BACK_KINDS = {
  mention: "in a new @mention",
  review_request: "with a new review request",
  direct_message: "in a new 1:1 message",
  assignment: "with a new assignment",
};

/** Why a request came back, in a line: who asked the owner again, how and when. */
function inboxBackWords(back) {
  const how = INBOX_BACK_KINDS[back.kind];
  const when = Number.isFinite(back.at_ms) ? `, ${stamp(back.at_ms)}` : "";
  return `Back: ${back.by || "Someone"} asked you again${how ? ` ${how}` : ""}${when}`;
}

/** done_at is RFC 3339, unlike asked_ms. */
function inboxDoneWords(r) {
  const at = Date.parse(r.done_at);
  return ["Marked done", r.done_by ? `by ${r.done_by}` : null, Number.isFinite(at) ? stamp(at) : null].filter(Boolean).join(" ");
}

/** Why a request is done elsewhere, in a line: what became of what it is about, and when
 * ("Done elsewhere: github.com/acme/app#8 merged 14:02"), from its done_elsewhere
 * { reason, ref, at }, `at` in RFC 3339. */
function inboxDoneElsewhereWords(done) {
  const reason = INBOX_DONE_REASONS[done.reason] ?? String(done.reason ?? "").replaceAll("_", " ");
  const at = typeof done.at === "string" ? Date.parse(done.at) : NaN;
  return `Done elsewhere: ${[done.ref, reason, Number.isFinite(at) ? stamp(at) : null].filter(Boolean).join(" ")}`;
}

/** The owner's grade `g` of a triage in a line, with the kind they said was right. */
function inboxGradeWords(g) {
  if (!g) return "Not graded yet.";
  const right = g.right_kind ? ` (the right kind: ${INBOX_TALLY_KINDS[g.right_kind] ?? g.right_kind})` : "";
  return `Your grade: kind ${g.kind_right ? "right" : "wrong"}${right}, repository ${g.repo_right ? "right" : "wrong"}.`;
}

/** `button`, drawn while a request it or its neighbours sent runs (`held`), as busyButton
 * makes one (#2670): aria-disabled, not disabled, so it keeps its focus when the panel is drawn
 * again and still says what it does; a click, Enter or Space on it does nothing. `busy` marks
 * the one whose request it is (data-busy). Returns `button`. */
function inboxHold(button, held, busy = false) {
  if (!held) return button;
  button.setAttribute("aria-disabled", "true");
  if (busy) button.setAttribute("data-busy", "");
  button.addEventListener("click", holdActivation, true);
  button.addEventListener("keydown", holdActivation, true);
  return button;
}

/** Request `r`'s row, compact (#2893): one button that selects it, saying what it is about, why
 * it is the owner's (its reason chip), how many hidden characters its text holds, where and when
 * it was asked and in how many messages, and its state or, done elsewhere, its outcome; then,
 * while it is selected, its reading pane (see inboxReading). A row of the list or the Archived
 * fold (`pickable`, #3523; not another fold's) has a checkbox before it, for the bulk actions
 * (see inboxSyncSelection). */
function inboxRow(r, pickable = false) {
  const id = `inbox-${r.id}`;
  const look = inboxSnoozed(r) ? INBOX_STATES.snoozed : INBOX_STATES[r.state] ?? INBOX_STATES.new;
  const place = inboxNewestPlace(r);
  const count = r.item_count ?? 1;
  const meta = [
    place ? `${place.source_name} in ${place.where}` : null,
    stamp(r.asked_ms),
    `${count} ${count === 1 ? "message" : "messages"}`,
    r.state === "done" ? inboxDoneWords(r) : null,
  ].filter(Boolean).join(" · ");
  const selected = inboxState.selected === r.id;
  const reason = Object.hasOwn(INBOX_ASKS, r.ask ?? "") ? INBOX_ASKS[r.ask] : null;
  // Rule 12 (e2e/ux/untrusted.mjs): the count shows on the row, without opening anything. A
  // page's summary counts them for it (#3182).
  const hidden = Number.isFinite(r.hidden) ? r.hidden : r.text ? mdHiddenCount(r.text) : 0;
  const open = el("button", {
    type: "button", class: "inbox-row-open", "data-inbox-focus": "row", "data-row": r.id,
    "aria-expanded": selected ? "true" : "false", "aria-controls": selected ? `${id}-reading` : null,
    onclick: () => inboxToggleRow(r.id),
  },
    el("span", { class: "inbox-row-top" },
      el("span", { class: "task-title", id: `${id}-title` }, ...wholeWords(r.headline || "No subject")),
      ...inboxStatusParts(look.chip, inboxStateText(r))),
    el("span", { class: "inbox-row-sub" },
      reason ? el("span", { class: "badge neutral inbox-reason", text: reason }) : null,
      hidden ? el("span", { class: "badge warn inbox-row-hidden", text: `${hidden} hidden character${hidden === 1 ? "" : "s"}` }) : null,
      el("span", { class: "inbox-row-meta" }, ...wholeWords(meta))));
  return el("li", { class: "task inbox-request", "data-request": r.id, "aria-labelledby": `${id}-title` },
    pickable ? el("div", { class: "inbox-row-line" }, inboxPickBox(r.id, `Select ${r.headline || "No subject"}`), open) : open,
    selected ? inboxReading(r) : null);
}

/** What a row or a group's head is drawn from (#3184), as text with today's date, since a
 * time's words (stamp) change with the day. */
function inboxDrawnFrom(parts) {
  return JSON.stringify([parts, new Date().toDateString()]);
}

/** What request `r`'s reading pane is drawn from (#3184), besides `r`: its whole read, what its
 * buttons wait on, its error and grade form, the Inbox's words it shows, and its handlers' runs
 * and follows with what their buttons and forms wait on. Not what the owner typed or picked in a
 * form, nor the folds they opened: those controls hold it already, and keep it. */
function inboxReadingFrom(r) {
  const id = r.id;
  const info = inboxState.info;
  const runs = inboxState.runs.filter((run) => run.request === id);
  const follows = inboxState.follows.filter((f) => f.request === id);
  const keys = [
    ...runs.flatMap((run) => (run.proposals ?? []).map((_, at) => `${run.id}-${at + 1}`)),
    ...follows.map((f) => `${INBOX_FOLLOW_VIEWS.panel.prefix}-${f.id}`),
  ];
  const grading = inboxState.grading.get(id);
  const form = (f) => (f ? [f.kind, f.busy, f.error] : null);
  return [
    inboxState.details.get(id) ?? null, inboxState.detailFailed.get(id) ?? null,
    inboxState.busy.get(id) ?? null, inboxState.errors.get(id) ?? "", inboxState.unignored.has(id),
    grading ? [grading.busy, grading.error, grading.missing] : null,
    info?.untriaged ?? null, info?.kinds ?? null, info?.kinds_error ?? null, inboxUndoMs(),
    runs,
    // A follow waits until its pause ends, by the clock (see inboxFollowWhen).
    follows.map((f) => [f, Boolean(f.paused && f.paused * 1000 > Date.now())]),
    keys.map((k) => [inboxState.answering.get(k) ?? null, inboxState.answerErrors.get(k) ?? "",
      form(inboxState.answerForms.get(k)), inboxState.retries.get(k) ?? null, inboxState.always.get(k) ?? null]),
  ];
}

/** Request `r`'s row by key `key` (see inboxState.rows), noted in `used`: the element drawn for
 * it before while `r` is as it was, else a new one, by `make`. The selected request's row, with
 * its reading pane, is drawn again only once `r` or its pane's state changes (inboxReadingFrom),
 * so another request's change leaves its folds, focus and scroll as they were. */
function inboxCachedRow(key, r, make, used = null) {
  used?.add(key);
  const sig = inboxDrawnFrom(inboxState.selected === r.id ? [r, inboxReadingFrom(r)] : r);
  const hit = inboxState.rows.get(key);
  if (hit?.sig === sig) return hit.node;
  const node = make();
  inboxState.rows.set(key, { sig, node });
  return node;
}

/** Group `g`'s row (see inboxGroupRow), its rows by `row`, those of `held` (ids) drawn however
 * far down they are, noted in `used`: the element drawn for it before while its head says the
 * same, with its rows drawn again in it (#3184); else a new one. */
function inboxCachedGroup(g, row, used, held = new Set()) {
  const key = `group:${g.id}`;
  used.add(key);
  const first = g.requests[0];
  const sig = inboxDrawnFrom([
    inboxGroupWhat(g), inboxGroupOutcome(first), inboxGroupFix(g), inboxState.groupBusy.get(g.key) ?? null,
    inboxState.groupErrors.get(g.key) ?? "", inboxGroupOpen(g), first.state, inboxStateText(first),
  ]);
  const hit = inboxState.rows.get(key);
  if (hit?.sig === sig) {
    Object.assign(hit.live, { g, row, held });
    inboxGroupRowsDraw(hit.node.querySelector(".inbox-group-rows"), hit.live);
    return hit.node;
  }
  const live = { g, row, held };
  const node = inboxGroupRow(live);
  inboxState.rows.set(key, { sig, node, live });
  return node;
}

/** Draws the rows of group `live.g` (see inboxGroupRow) into its list `ol`, each by `live.row`,
 * newest first, keeping each row drawn before (#3184): none while the group is folded, else a
 * page at a time, with those of `live.held` however far down they are. */
function inboxGroupRowsDraw(ol, { g, row, held }) {
  if (!inboxGroupOpen(g)) {
    ol.replaceChildren();
    ol.windowShown = 0;
    if (ol.windowMoreButton) ol.windowMoreButton.hidden = true;
    return;
  }
  const last = g.requests.reduce((at, r, i) => (held?.has(r.id) ? i : at), -1);
  if (last >= (ol.windowShown ?? 0)) ol.windowShown = last + 1;
  windowList(ol, g.requests, {
    key: (r) => r.id, create: row, update: (_, r) => row(r), page: INBOX_PAGE, noun: "requests",
    focusRow: (li) => inboxFocusRow(li.dataset.request),
    onShow: (rows) => {
      inboxRove();
      inboxSyncSelection();
      const first = rows[ol.windowShown - INBOX_PAGE];
      if (first && !ol.windowMoreButton.hidden) inboxFocusRow(first.dataset.request);
    },
  });
}

/** The rows of group `li` (the list's <li> of a group, see inboxGroupRow), newest first, drawn or
 * not (#3184): a folded group draws none, an open one a page at a time. */
function inboxGroupRowsAll(li) {
  const live = li.inboxGroup;
  return live ? live.g.requests.map(live.row) : [...li.querySelectorAll("li[data-request]")];
}

/** Draws `fold` a page at a time
 * (#3184), only while open: closed, it draws none, and opened again, its first
 * page. Its rows are keyed `kind` and each id (see inboxCachedRow), noted in `used`; an Archived
 * row has a checkbox. The selected, keyboard's and checked requests are drawn however far down
 * they are. The list keeps the ids of `requests` (inboxIds), drawn or not. */
function inboxDrawFold(fold, page, used) {
  const { requests } = page;
  const list = $(`#${fold.id}-list`);
  const kind = page.name === "archived" ? "archived" : "fold";
  fold.hidden = !requests.length && !page.more;
  fold.open = inboxState[`${page.name}Open`] && !fold.hidden;
  list.inboxIds = new Set(requests.map((r) => r.id));
  // Closed, it draws none, and opened again, its first page; emptied, it keeps how far it showed
  // for what comes back (an Undo of Delete all).
  if (!fold.open && requests.length) {
    list.windowShown = 0;
    if (list.inboxIds.has(inboxState.cursor)) inboxState.cursor = null;
  }
  const held = new Set([inboxState.selected, inboxState.cursor, ...inboxState.checked].filter(Boolean));
  if (fold.open) {
    const last = requests.findLastIndex((r) => held.has(r.id));
    list.windowShown = Math.max(list.windowShown ?? 0, INBOX_PAGE, last + 1);
  }
  const make = (r) => inboxCachedRow(`${kind}:${r.id}`, r, () => inboxRow(r, kind === "archived"), used);
  const rows = reconcileList(list, fold.open ? requests.slice(0, list.windowShown) : [], {
    key: (r) => r.id, create: make, update: (_, r) => make(r),
  });
  rows.forEach((row, i) => {
    row.setAttribute("aria-posinset", String(i + 1));
    row.setAttribute("aria-setsize", String(page.more ? page.total ?? -1 : requests.length));
  });
  inboxDrawMore(list, page, rows.length, requests.length);
}

/** The checkbox that checks row `row` (a request's id, or "group:" and a group's) for the bulk
 * actions (#2893), named `label`; inboxSyncSelection sets whether it is checked. */
function inboxPickBox(row, label) {
  return el("input", {
    type: "checkbox", class: "inbox-pick", "data-inbox-focus": "pick", "data-pick-row": row, "aria-label": label,
    onchange: (e) => inboxPickChanged(e.currentTarget),
  });
}

/** Where request `r` was asked last: its newest place (a page's summary names only that one,
 * #3182), or null. */
function inboxNewestPlace(r) {
  if (!Array.isArray(r.places)) return r.place ?? null;
  return r.places.reduce((last, p) => (!last || p.at_ms >= last.at_ms ? p : last), null);
}

/** Which group of like requests `r` is in (#2893): the same reason, repository (or, with none,
 * place), state and triage outcome (or, done elsewhere, what became of it). { key, repo, place }:
 * the repository it is for, if any, and where it was asked in words ("widgets"). */
function inboxGroupOf(r) {
  const repo = r.triage?.repo || r.account || null;
  const place = inboxNewestPlace(r);
  const outcome = r.state === "done_elsewhere" ? `done:${r.done_elsewhere?.reason ?? ""}`
    : r.triage ? `${r.triage.verdict}:${r.triage.kind ?? ""}` : "untriaged";
  const where = repo ?? (place ? `${place.source}:${place.where}` : "");
  return {
    key: JSON.stringify([r.ask ?? "", where, r.state, outcome]),
    repo,
    place: repo ? repo.split("/").filter(Boolean).pop() ?? repo : place?.where ?? "",
  };
}

/** A group key's id, for the page's ids and data attributes: "g" and its FNV-1a hash. */
function inboxGroupId(key) {
  let hash = 0x811c9dc5;
  for (const ch of key) hash = Math.imul(hash ^ ch.codePointAt(0), 0x01000193) >>> 0;
  return `g${hash.toString(16)}`;
}

/** `requests`, as listed, in groups of like requests (see inboxGroupOf): each { key, id, repo,
 * place, requests } where its first request is listed, its requests newest first. */
function inboxGroups(requests) {
  const groups = new Map();
  for (const r of requests) {
    const of = inboxGroupOf(r);
    if (!groups.has(of.key)) groups.set(of.key, { ...of, id: inboxGroupId(of.key), requests: [] });
    groups.get(of.key).requests.push(r);
  }
  const all = [...groups.values()];
  for (const g of all) g.requests.sort((a, b) => b.asked_ms - a.asked_ms);
  return all;
}

/** What triage said of the requests of a group like `r`'s, in words, for its row; none for one
 * done elsewhere or not triaged, whose chip says it. */
function inboxGroupOutcome(r) {
  const t = r.triage;
  if (r.state === "done_elsewhere" || !t) return null;
  if (t.verdict !== "act") return INBOX_VERDICTS[t.verdict] ?? null;
  if (t.kind) return `needs action: ${t.kind}`;
  return r.ask === "review_request" ? "no handler takes pull request reviews there" : "no handler takes them there";
}

/** Group `g`'s requests in words: "17 review requests in widgets". */
function inboxGroupWhat(g) {
  const noun = INBOX_GROUP_NOUNS[g.requests[0].ask] ?? "requests";
  return `${g.requests.length} ${noun}${g.place ? ` in ${g.place}` : ""}`;
}

/** The pull request review handler made already, if the handlers are known: the one made from
 * the built-in, or of its kind. */
function inboxPrReviewHandler() {
  return (inboxState.handlers?.handlers ?? []).find((h) => h.builtin === INBOX_PR_REVIEW || h.kind === INBOX_PR_REVIEW) ?? null;
}

/** The fix group `g`'s cause has, as its button says it, or null. Review requests no handler
 * takes in a repository: a pull request review handler for it (to add, or to change once one is
 * made), unless the agent offers no such built-in. */
function inboxGroupFix(g) {
  const r = g.requests[0];
  const t = r.triage;
  if (!g.repo || r.ask !== "review_request" || r.state === "done_elsewhere" || t?.verdict !== "act" || t.kind) return null;
  const made = inboxPrReviewHandler();
  if (made) return `Change the ${made.kind} handler for ${g.place}…`;
  if (inboxState.handlers && !inboxBuiltin(INBOX_PR_REVIEW)) return null;
  return `Add a ${INBOX_PR_REVIEW} handler for ${g.place}…`;
}

/** Whether group `g` shows its rows: as the owner left it, else while it holds at most
 * INBOX_GROUP_FOLDED_OVER requests or the selected one. */
function inboxGroupOpen(g) {
  const chosen = inboxState.groupsOpen.get(g.key);
  if (chosen !== undefined) return chosen;
  return g.requests.length <= INBOX_GROUP_FOLDED_OVER || g.requests.some((r) => r.id === inboxState.selected);
}

/** Group `g`'s row (#2893): its checkbox, which checks its requests the list shows; a button that
 * folds and opens it, saying how many requests of which
 * reason, where, and what triage said of them, with their state chip (a done-elsewhere group's
 * says what became of them, as its rows' do); the fix of its cause, if it has one, and Ignore
 * all; why its last bulk call failed; then its rows, `live.row` drawing each, newest first, only
 * while it is open (see inboxGroupRowsDraw). Group `live.g`, its rows by `live.row`, those of
 * `live.held` drawn however far down they are. The <li> keeps `live` (inboxGroup), and gives the
 * find the rows it doesn't draw (paneFindRest), so they count still (#3184). */
function inboxGroupRow(live) {
  const { g } = live;
  const id = `inbox-${g.id}`;
  const first = g.requests[0];
  const look = INBOX_STATES[first.state] ?? INBOX_STATES.new;
  const open = inboxGroupOpen(g);
  const busy = inboxState.groupBusy.get(g.key);
  const outcome = inboxGroupOutcome(first);
  const title = `${inboxGroupWhat(g)}${outcome ? ` · ${outcome}` : ""}`;
  const fix = inboxGroupFix(g);
  const button = (key, text, attrs) => inboxHold(el("button", {
    type: "button", class: "btn small", "data-inbox-focus": key, "aria-describedby": `${id}-title`, ...attrs,
  }, text), Boolean(busy), busy === key);
  const toggle = el("button", {
    type: "button", class: "inbox-group-toggle", "data-inbox-focus": "toggle", "data-row": `group:${g.id}`,
    "aria-expanded": open ? "true" : "false", "aria-controls": `${id}-rows`,
    onclick: () => inboxToggleGroup(live.g),
  },
    el("span", { class: "task-title", id: `${id}-title` }, ...wholeWords(title)),
    ...inboxStatusParts(look.chip, inboxStateText(first)));
  const rows = el("ol", { class: "task-list inbox-group-rows", id: `${id}-rows`, "aria-labelledby": `${id}-title`, hidden: !open });
  const node = el("li", { class: "task inbox-group", "data-group": g.id, "data-find-group": "", "aria-labelledby": `${id}-title` },
    el("div", { class: "inbox-group-head" },
      inboxPickBox(`group:${g.id}`, `Select the ${inboxGroupWhat(g)}`),
      toggle,
      el("div", { class: "task-actions" },
        fix ? button("fix", fix, {
          title: "Opens the handler dialog filled in for this repository: nothing is saved until you save it",
          onclick: (e) => inboxFixGroup(live.g, e.currentTarget),
        }) : null,
        first.state === "ignored" || first.state === "done_elsewhere" ? null : button("snooze", `Snooze all ${g.requests.length}…`, {
          title: "Put every request of this group away until a time you choose, or until there's new activity: Undo brings them back",
          onclick: (e) => inboxSnoozeGroup(live.g, e.currentTarget),
        }),
        button("ignore", busy === "ignore" ? "Ignoring…" : `Ignore all ${g.requests.length}`, {
          title: "Ignore every request of this group: each stays ignored until someone asks you directly again or you stop ignoring it",
          onclick: () => inboxIgnoreGroup(live.g),
        }))),
    el("p", { class: "form-error", id: `${id}-error`, role: "alert", text: inboxState.groupErrors.get(g.key) ?? "" }),
    rows);
  node.inboxGroup = live;
  node.paneFindRest = () => {
    const drawn = new Set([...rows.children].map((li) => li.dataset.request));
    return live.g.requests.filter((r) => !drawn.has(r.id)).map(live.row);
  };
  // Drawn once in the group, so its Show more goes after its rows.
  inboxGroupRowsDraw(rows, live);
  return node;
}

/** Folds group `g`, or opens it. Folded, it is no longer read from: its selected request isn't. */
function inboxToggleGroup(g) {
  const open = !inboxGroupOpen(g);
  inboxState.groupsOpen.set(g.key, open);
  if (!open && g.requests.some((r) => r.id === inboxState.selected)) inboxState.selected = null;
  inboxState.cursor = `group:${g.id}`;
  renderInbox();
}

/** Opens the handler dialog for group `g`'s fix (see inboxGroupFix), from `button`: Add a
 * handler with the pull request review built-in picked, or the one made already to change, with
 * the group's repository named in each of its actions' policies. It saves nothing: the owner
 * does, with the dialog's own button. The handlers are read first if the page hasn't yet. */
async function inboxFixGroup(g, button) {
  if (buttonBusy(button)) return;
  inboxState.groupErrors.delete(g.key);
  if (!inboxState.handlers) await busyButton(button, "Opening…", loadInboxHandlers);
  if (!inboxState.handlers) {
    inboxState.groupErrors.set(g.key, inboxState.handlersError || "Your Inbox actions can't be read.");
    renderInbox();
    return;
  }
  const made = inboxPrReviewHandler();
  await openInboxHandler(made?.kind ?? null, button, made ? null : INBOX_PR_REVIEW);
  if ($("#inbox-handler-dialog").open) inboxHandlerFillRepo(g.repo);
}

/** Sends `action` (see INBOX_BULK_PATH) for the requests `ids` in one call, with `more` in its
 * body (a snooze's until): a result for each, { id, ok, error }, in the order of `ids`; one the
 * agent didn't answer for is refused. How long its Undo lasts is kept (inboxUndoMs). */
async function inboxBulk(action, ids, more = {}) {
  const answer = await api(INBOX_BULK_PATH, { method: "POST", body: JSON.stringify({ action, ids, ...more }) });
  inboxKeepUndoMs(answer);
  const results = new Map((answer?.results ?? []).map((x) => [x.id, x]));
  return ids.map((id) => results.get(id) ?? { id, ok: false, error: "the agent didn't answer for it" });
}

/** Keeps how long a bulk `answer` says a delete can be undone (its undo_ms, #3523), for
 * inboxUndoMs. */
function inboxKeepUndoMs(answer) {
  if (Number.isFinite(answer?.undo_ms) && answer.undo_ms > 0) inboxState.undoMs = answer.undo_ms;
}

/** The requests of `refused` (bulk results) that weren't `done` ("ignored"), each with why, in
 * the agent's words: three at most, then how many more. */
function inboxRefusedWords(refused, done) {
  const requests = inboxState.info?.requests ?? [];
  const named = refused.slice(0, 3).map((x) => {
    const r = requests.find((q) => q.id === x.id);
    return `${r?.headline || x.id}: ${x.error || "refused"}`;
  });
  const more = refused.length > 3 ? `; and ${refused.length - 3} more` : "";
  return `${refused.length} couldn't be ${done}: ${named.join("; ")}${more}.`;
}

/** Ignores every request of group `g`, once the owner says so, naming how many: in one call
 * (INBOX_BULK_PATH), its button saying "Ignoring…" meanwhile. Where the group was, Undo then
 * shows for those ignored, with focus on it, and those the agent refused are named there with
 * why; when it refused them all, or the call failed, the group says why. */
async function inboxIgnoreGroup(g) {
  if (inboxState.groupBusy.has(g.key)) return;
  const what = inboxGroupWhat(g);
  const yes = await confirmDialog({
    title: `Ignore all ${what}?`,
    body: "Each stays ignored, under Ignored, until someone asks you directly again or you stop ignoring it. Undo brings them back.",
    confirm: `Ignore all ${g.requests.length}`,
    irreversible: true,
  });
  if (!yes) return;
  const ids = g.requests.map((r) => r.id);
  const at = [...$("#inbox-list").children].findIndex((li) => li.dataset.group === g.id);
  inboxState.groupBusy.set(g.key, "ignore");
  inboxState.groupErrors.delete(g.key);
  renderInbox();
  let results = null;
  try {
    results = await inboxBulk("ignore", ids);
  } catch (err) {
    inboxState.groupErrors.set(g.key, `Couldn't ignore them: ${err.message}`);
  }
  inboxState.groupBusy.delete(g.key);
  const ignored = (results ?? []).filter((x) => x.ok).map((x) => x.id);
  const refused = (results ?? []).filter((x) => !x.ok);
  const said = refused.length ? inboxRefusedWords(refused, "ignored") : "";
  for (const id of ignored) {
    inboxState.grading.delete(id);
    inboxState.unignored.delete(id);
    inboxState.errors.delete(id);
    if (inboxState.selected === id) inboxState.selected = null;
  }
  if (ignored.length) {
    const before = inboxState.ignoredGroups.get(g.key);
    inboxState.ignoredGroups.set(g.key, {
      id: g.id, ids: [...new Set([...(before?.ids ?? []), ...ignored])], at: Math.max(0, at), refused: said,
    });
  } else if (said) {
    inboxState.groupErrors.set(g.key, said);
  }
  if (results) await loadInbox();
  renderInbox();
  if (!ignored.length) return;
  const host = $(`#inbox-list [data-group-undo="${g.id}"]`);
  offerUndo({
    key: `inbox-group:${g.key}`, host, what: `Ignored ${what}`, ms: inboxUndoMs(),
    count: inboxState.ignoredGroups.get(g.key).ids.length,
    restore: () => inboxUnignoreGroup(g.key),
    undone: () => {
      inboxState.ignoredGroups.delete(g.key);
      renderInbox();
      const back = $(`#inbox-list [data-row="group:${g.id}"]`) ?? $(`#inbox-list [data-row="${ignored[0]}"]`);
      if (back) inboxFocusRow(back.dataset.row);
    },
    gone: () => {
      inboxState.ignoredGroups.delete(g.key);
      renderInbox();
    },
    focusAfter: () => $("#inbox-h"),
  });
  host?.querySelector("[data-undo]")?.focus();
}

/** An ignored group's Undo (see inboxIgnoreGroup): stops ignoring the requests it still holds
 * in one call, then reads the Inbox again. Those the agent refused stay in it, and its error
 * names them. */
async function inboxUnignoreGroup(key) {
  const ignored = inboxState.ignoredGroups.get(key);
  if (!ignored) return;
  const results = await inboxBulk("unignore", ignored.ids);
  const refused = results.filter((x) => !x.ok);
  ignored.ids = refused.map((x) => x.id);
  ignored.refused = "";
  await loadInbox();
  renderInbox();
  if (refused.length) throw new Error(inboxRefusedWords(refused, "brought back"));
}

/** Where ignored group `ignored` was: its Undo, while it shows, and what wasn't ignored. */
function inboxIgnoredGroupItem(key, ignored) {
  return el("li", { class: "inbox-group-undo empty", "data-group-undo": ignored.id },
    undoOffered(`inbox-group:${key}`),
    ignored.refused ? el("p", { class: "form-error", role: "alert", text: ignored.refused }) : null);
}

// ---------- Snooze (#2621) ----------
// The reading pane's Snooze…, a group's Snooze all N… and the bulk bar's Snooze N requests… open
// one dialog that asks until when; it sends the IDs in one bulk call, and an inline Undo shows
// where their rows were. Snoozed requests fold apart under Snoozed, whose rows offer Stop snoozing.

/** Where in the list the item `test` picks is (a row, or a group holding it): its index, else 0. */
function inboxListAt(test) {
  return Math.max(0, [...$("#inbox-list").children].findIndex(test));
}

/** Whether list item `li` is request `id`'s row, or a group holding it, drawn or not (#3184). */
function inboxHolds(li, id) {
  return li.dataset.request === id || Boolean(li.inboxGroup?.g.requests.some((r) => r.id === id))
    || Boolean(li.querySelector?.(`[data-request="${id}"]`));
}

/** The reading pane's Snooze…: the snooze dialog for request `r`, opened from `opener`. */
function inboxSnoozeOne(r, opener) {
  inboxOpenSnooze({ ids: [r.id], what: `“${r.headline || "No subject"}”`, at: inboxListAt((li) => inboxHolds(li, r.id)), opener });
}

/** A group's Snooze all N…: the snooze dialog for every request of group `g`. */
function inboxSnoozeGroup(g, opener) {
  inboxOpenSnooze({ ids: g.requests.map((r) => r.id), what: inboxGroupWhat(g), at: inboxListAt((li) => li.dataset.group === g.id), opener });
}

/** The bulk bar's Snooze N requests…: the snooze dialog for the checked requests the list shows,
 * and no other (#2893); its Undo shows where the first of them was. */
function inboxSnoozeChecked(opener) {
  if (inboxState.bulkBusy || buttonBusy(opener)) return;
  inboxSyncSelection();
  const ids = inboxPickableIds().shown.filter((id) => inboxState.checked.has(id) && inboxBulkFits("snooze", id));
  if (!ids.length) return;
  inboxOpenSnooze({
    ids, what: `${ids.length} ${ids.length === 1 ? "request" : "requests"}`, at: inboxListAt((li) => inboxHolds(li, ids[0])),
    opener, bulk: true,
  });
}

/** The snooze dialog's Until radios. */
function inboxSnoozeRadios() {
  return [...document.querySelectorAll('#inbox-snooze-dialog input[name="inbox-snooze-until"]')];
}

/** Shows the dialog's date and time field only while A time you pick is chosen. */
function inboxSnoozeSyncPick() {
  $("#inbox-snooze-at-field").hidden = !$("#inbox-snooze-pick").checked;
}

/** Clears the snooze dialog's errors. */
function inboxSnoozeClearErrors() {
  for (const node of document.querySelectorAll("#inbox-snooze-form .form-error")) node.textContent = "";
  $("#inbox-snooze-at").removeAttribute("aria-invalid");
}

/** Opens the snooze dialog for `target` (see inboxState.snoozing): Tomorrow at 09:00 chosen,
 * focus on it. */
function inboxOpenSnooze(target) {
  const dialog = $("#inbox-snooze-dialog");
  if (!dialog || dialog.open) return;
  prepareDialog("#inbox-snooze-dialog");
  inboxState.snoozing = target;
  inboxState.snoozeSent = false;
  const n = target.ids.length;
  $("#inbox-snooze-dialog-h").textContent = n === 1 ? "Snooze a request" : `Snooze ${n} requests`;
  $("#inbox-snooze-what").textContent = `Snoozes ${target.what}.`;
  inboxSnoozeClearErrors();
  for (const radio of inboxSnoozeRadios()) radio.checked = radio.value === "tomorrow";
  $("#inbox-snooze-at").value = "";
  inboxSnoozeSyncPick();
  dialog.showModal();
  $("#inbox-snooze-tomorrow").focus();
}

/** Snoozes what the dialog snoozes until the time chosen, in one bulk call (INBOX_BULK_PATH), its
 * button saying "Snoozing…" meanwhile. A picked time that is missing or past is said under its
 * field, sending nothing; a failed call, or one refusing them all, in the dialog, which keeps
 * what was chosen. Then the dialog closes and Undo shows where their rows were, with focus on it,
 * naming until when, and those the agent refused with why. */
async function submitInboxSnooze(e) {
  e.preventDefault();
  const save = $("#inbox-snooze-save");
  const target = inboxState.snoozing;
  if (!target || save.disabled || buttonBusy(save)) return;
  inboxSnoozeClearErrors();
  const choice = inboxSnoozeRadios().find((radio) => radio.checked)?.value ?? "tomorrow";
  const when = inboxSnoozeUntil(choice, Date.now(), $("#inbox-snooze-at").value);
  if (when.error) {
    const field = $("#inbox-snooze-at");
    $("#inbox-snooze-at-error").textContent = when.error;
    field.setAttribute("aria-invalid", "true");
    field.focus();
    return;
  }
  if (target.bulk) {
    // Only those still checked and shown: a live update may have hidden or unchecked some while
    // the dialog was open, as inboxBulkAct rechecks after its confirmation.
    inboxSyncSelection();
    const still = new Set(inboxPickableIds().shown.filter((id) => inboxState.checked.has(id)));
    const ids = target.ids.filter((id) => still.has(id));
    if (!ids.length) {
      $("#inbox-snooze-error").textContent = "None of these requests is selected and shown any more: nothing was snoozed.";
      return;
    }
    if (ids.length < target.ids.length) {
      target.ids = ids;
      target.what = `${ids.length} ${ids.length === 1 ? "request" : "requests"}`;
    }
  }
  let results;
  try {
    results = await busyButton(save, "Snoozing…", () => inboxBulk("snooze", target.ids, { until: when.until }));
  } catch (err) {
    showRequestError($("#inbox-snooze-error"), err);
    return;
  }
  const snoozed = results.filter((x) => x.ok).map((x) => x.id);
  const refused = results.filter((x) => !x.ok);
  if (!snoozed.length) {
    $("#inbox-snooze-error").textContent = inboxRefusedWords(refused, "snoozed");
    return;
  }
  for (const id of snoozed) {
    inboxState.checked.delete(id);
    inboxState.errors.delete(id);
    inboxState.grading.delete(id);
    // Folded away with the snoozed ones, it is no longer the one read.
    if (inboxState.selected === id) inboxState.selected = null;
  }
  if (target.bulk) {
    inboxState.bulkDone = null;
    inboxState.bulkError = "";
    inboxDrawBulkDone();
  }
  const id = `snooze-${++inboxState.snoozeSeq}`;
  const what = snoozed.length === target.ids.length ? target.what : `${snoozed.length} of ${target.ids.length} requests`;
  const until = when.ms === null ? "until there's new activity" : `until ${stamp(when.ms)}`;
  inboxState.snoozedUndos.set(id, { id, ids: snoozed, at: target.at, refused: refused.length ? inboxRefusedWords(refused, "snoozed") : "" });
  inboxState.snoozeSent = true;
  $("#inbox-snooze-dialog").close();
  await loadInbox();
  renderInbox();
  const host = $(`#inbox-list [data-snooze-undo="${id}"]`);
  if (!host) return;
  offerUndo({
    key: `inbox-snooze:${id}`, host, what: `Snoozed ${what} ${until}`, count: snoozed.length, ms: inboxUndoMs(),
    restore: () => inboxUnsnoozeUndo(id),
    undone: () => {
      inboxState.snoozedUndos.delete(id);
      renderInbox();
      const button = snoozed.map(inboxListButton).find(Boolean);
      if (button) inboxFocusRow(button.dataset.row);
      else $("#inbox-h").focus();
    },
    gone: () => {
      inboxState.snoozedUndos.delete(id);
      renderInbox();
    },
    focusAfter: () => $("#inbox-h"),
  });
  host.querySelector("[data-undo]")?.focus();
}

/** A snooze's Undo (see submitInboxSnooze): stops snoozing the requests it still holds in one
 * call, then reads the Inbox again. Those the agent refused stay in it, and its error names
 * them. */
async function inboxUnsnoozeUndo(id) {
  const snooze = inboxState.snoozedUndos.get(id);
  if (!snooze) return;
  const results = await inboxBulk("unsnooze", snooze.ids);
  const refused = results.filter((x) => !x.ok);
  snooze.ids = refused.map((x) => x.id);
  snooze.refused = "";
  await loadInbox();
  renderInbox();
  if (refused.length) throw new Error(inboxRefusedWords(refused, "brought back"));
}

/** Where snooze `snooze`'s rows were: its Undo, while it shows, and what wasn't snoozed. */
function inboxSnoozeUndoItem(snooze) {
  return el("li", { class: "inbox-snooze-undo empty", "data-snooze-undo": snooze.id },
    undoOffered(`inbox-snooze:${snooze.id}`),
    snooze.refused ? el("p", { class: "form-error", role: "alert", text: snooze.refused }) : null);
}

/** A snoozed request's Stop snoozing: brings request `r` back now, its button saying "Stopping…"
 * meanwhile; a refusal shows in its pane in the agent's words. Focus stays on its row's pane, on
 * Snooze… once it is back in the list. */
async function inboxUnsnoozeOne(r) {
  if (inboxState.busy.has(r.id)) return;
  inboxState.busy.set(r.id, "unsnooze");
  inboxState.errors.delete(r.id);
  renderInbox();
  let done = false;
  try {
    const [result] = await inboxBulk("unsnooze", [r.id]);
    done = result.ok;
    if (!done) inboxState.errors.set(r.id, result.error || "The agent didn't stop snoozing it.");
  } catch (err) {
    inboxState.errors.set(r.id, err.message);
  }
  inboxState.busy.delete(r.id);
  if (done) await loadInbox();
  renderInbox();
}

/** Wires the snooze dialog (guarded with the page's other dialogs). */
function initInboxSnooze() {
  $("#inbox-snooze-form").addEventListener("submit", submitInboxSnooze);
  // Enabled only once its form is wired, so it can't close the dialog as if it had snoozed.
  $("#inbox-snooze-save").disabled = false;
  $("#inbox-snooze-cancel").addEventListener("click", () => $("#inbox-snooze-dialog").close());
  for (const radio of inboxSnoozeRadios()) radio.addEventListener("change", inboxSnoozeSyncPick);
  $("#inbox-snooze-at").addEventListener("input", (e) => {
    e.target.removeAttribute("aria-invalid");
    $("#inbox-snooze-at-error").textContent = "";
  });
  // Back to the button that opened it, drawn again meanwhile, else to its row; not after a
  // snooze, whose Undo takes the focus.
  $("#inbox-snooze-dialog").addEventListener("close", () => {
    const target = inboxState.snoozing;
    inboxState.snoozing = null;
    if (!target || inboxState.snoozeSent) return;
    const opener = target.opener?.isConnected && !target.opener.hidden ? target.opener : null;
    (opener ?? $(`#inbox-panel [data-row="${target.ids[0]}"]`) ?? $("#inbox-h")).focus({ preventScroll: Boolean(opener) });
  });
}

/** What a bulk action (#2893) says: while it runs, of each request it did or refused, and of
 * them all. */
const INBOX_BULK_WORDS = {
  ignore: { busy: "Ignoring…", ok: "ignored", refused: "not ignored", failed: "Couldn't ignore them", did: (what) => `Ignored ${what}` },
  triage: {
    busy: "Asking…", ok: "triaged again at the agent's next look", refused: "not triaged again",
    failed: "Couldn't have them triaged again", did: (what) => `Asked to triage ${what} again`,
  },
  done: { busy: "Marking done…", ok: "marked done", refused: "not marked done", failed: "Couldn't mark them done", did: (what) => `Marked ${what} done` },
  archive: { busy: "Archiving…", ok: "archived", refused: "not archived", failed: "Couldn't archive them", did: (what) => `Archived ${what}` },
  unarchive: { busy: "Unarchiving…", ok: "unarchived", refused: "not unarchived", failed: "Couldn't unarchive them", did: (what) => `Unarchived ${what}` },
  delete: { busy: "Deleting…", ok: "deleted", refused: "not deleted", failed: "Couldn't delete them", did: (what) => `Deleted ${what}` },
};

/** The action that undoes each bulk action the bar's Undo undoes (#2893, #3523). A bulk delete's
 * Undo isn't the bar's: it stays above the list, as each delete's does (inboxOfferDeleteUndo). */
const INBOX_BULK_UNDO = { ignore: "unignore", done: "undone", archive: "unarchive", unarchive: "archive" };

/** What hides a row of the list as the Inbox's find bar (ui/pane-find.js, #3523) does, by its
 * text and its record: a test of a row's <li>, or null while the find finds nothing or the page
 * has none. */
function inboxFindTest() {
  // What the agent found for the find is searched already (#3182).
  if (inboxFinding()) return null;
  if (typeof inboxFindQuery !== "function" || typeof paneFindParse !== "function") return null;
  const parsed = paneFindParse(inboxFindQuery());
  if (!paneFindActive(parsed)) return null;
  return (li) => !paneFindMatch(parsed, li.textContent, li.paneFind ?? null);
}

/** The ids of the requests of the list's rows (#2893), in its order: all, and those it shows,
 * which the find bar doesn't hide (the toolbar's filters drew only those they keep). A folded
 * group's show, as its row stands for them; a group's count whether it draws their rows or not
 * (#3184). */
function inboxListIds() {
  const hides = inboxFindTest();
  const all = [];
  const shown = [];
  for (const li of $("#inbox-list")?.children ?? []) {
    const group = li.inboxGroup;
    if (!group && !li.dataset.request) continue;
    const ids = group ? group.g.requests.map((r) => r.id) : [li.dataset.request];
    all.push(...ids);
    if (!hides) shown.push(...ids);
    else if (!group) shown.push(...(hides(li) ? [] : ids));
    else shown.push(...group.g.requests.filter((r) => !hides(group.row(r))).map((r) => r.id));
  }
  return { all, shown };
}

/** Where the list holds request `id` (#3184): its row (`row`), drawn or not, and the <li> of the
 * group holding it (`group`), if one does; null when the list holds none. */
function inboxListed(id) {
  for (const li of $("#inbox-list")?.children ?? []) {
    if (li.dataset.request === id) return { row: li, group: null };
    const live = li.inboxGroup;
    const r = live?.g.requests.find((x) => x.id === id);
    if (r) return { row: live.row(r), group: li };
  }
  return null;
}

/** The button that stands for request `id` in the list: its row's while it shows, else its
 * group's toggle (a folded group draws none of its rows, an open one a page at a time); else
 * null. */
function inboxListButton(id) {
  const at = inboxListed(id);
  if (!at) return null;
  const drawn = at.group ? at.group.querySelector(`[data-request="${id}"]`) : at.row;
  if (drawn && inboxRowShows(drawn)) return drawn.querySelector(".inbox-row-open");
  return at.group?.querySelector(".inbox-group-toggle") ?? null;
}

/** The ids of the rows the bulk actions check (#2893, #3523), as { all, shown }: the list's (see
 * inboxListIds), then the Archived fold's while it is open. */
function inboxPickableIds() {
  const list = inboxListIds();
  const shelf = $("#inbox-archived");
  if (!shelf || shelf.hidden || !shelf.open) return list;
  const archived = inboxArchivedIds();
  return { all: [...list.all, ...archived], shown: [...list.shown, ...archived] };
}

/** The ids of the Archived fold's rows (#3523), as it draws them while open. */
function inboxArchivedIds() {
  return [...($("#inbox-archived-list")?.querySelectorAll("li[data-request]") ?? [])].map((li) => li.dataset.request);
}

/** The ids of the archived requests the Archived fold lists, drawn or not (#3184). */
function inboxArchivedSet() {
  return $("#inbox-archived-list")?.inboxIds ?? new Set();
}

/** Whether bulk `action` applies to request `id` (#3523): Unarchive to an archived one (of
 * `archived`, see inboxArchivedSet), Delete to any, the others to one not archived. */
function inboxBulkFits(action, id, archived = inboxArchivedSet()) {
  if (action === "delete") return true;
  return (action === "unarchive") === archived.has(id);
}

/** The requests of `shown` (a Set of ids) checkbox `box` checks: its row's, or its group's,
 * whether the group draws their rows or not (#3184). */
function inboxPickIds(box, shown) {
  const row = box.dataset.pickRow;
  const group = row.startsWith("group:") ? box.closest("[data-group]") : null;
  const ids = !group ? [row]
    : group.inboxGroup ? group.inboxGroup.g.requests.map((r) => r.id)
      : [...group.querySelectorAll("li[data-request]")].map((li) => li.dataset.request);
  return ids.filter((id) => shown.has(id));
}

/** Keeps only the requests the list or the open Archived fold shows checked (#2893, #3523): a
 * filter or the find that hides a checked one unchecks it, as does a request gone from the list
 * or a closed fold. Then sets each checkbox (a group's is checked when all of its shown requests
 * are, mixed when some are) and draws the bulk bar: "Ignore 4 requests", "Triage 4 again", and
 * "4 of 12 shown selected · 3 hidden by filters" (those the toolbar's filters and the find hide).
 * Each action names how many of the checked requests it applies to (see inboxBulkFits), and
 * shows only while it applies to some. The bar shows while a request is checked, a bulk action
 * runs, or what the last one did shows. */
function inboxSyncSelection() {
  const { all, shown } = inboxPickableIds();
  const showing = new Set(shown);
  for (const id of [...inboxState.checked]) if (!showing.has(id)) inboxState.checked.delete(id);
  const boxes = [$("#inbox-list"), $("#inbox-archived-list")].flatMap((list) => [...(list?.querySelectorAll(".inbox-pick") ?? [])]);
  for (const box of boxes) {
    const ids = inboxPickIds(box, showing);
    const checked = ids.filter((id) => inboxState.checked.has(id)).length;
    box.checked = checked > 0 && checked === ids.length;
    box.indeterminate = checked > 0 && checked < ids.length;
  }
  const bar = $("#inbox-bulk");
  if (!bar) return;
  const n = inboxState.checked.size;
  const busy = inboxState.bulkBusy;
  bar.hidden = !n && !busy && !inboxState.bulkDone && !inboxState.bulkError;
  const hidden = inboxState.filteredOut + all.length - shown.length;
  $("#inbox-bulk-count").textContent = n
    ? `${n} of ${shown.length} shown selected${hidden ? ` · ${hidden} hidden by filters` : ""}` : "";
  const shelved = inboxArchivedSet();
  const a = [...inboxState.checked].filter((id) => shelved.has(id)).length;
  const these = (m) => `${m} ${m === 1 ? "request" : "requests"}`;
  const buttons = {
    snooze: [$("#inbox-bulk-snooze"), n - a, `Snooze ${these(n - a)}…`],
    ignore: [$("#inbox-bulk-ignore"), n - a, `Ignore ${these(n - a)}`],
    triage: [$("#inbox-bulk-triage"), n - a, `Triage ${n - a} again`],
    done: [$("#inbox-bulk-mark-done"), n - a, `Mark ${these(n - a)} done`],
    archive: [$("#inbox-bulk-archive"), n - a, `Archive ${these(n - a)}`],
    unarchive: [$("#inbox-bulk-unarchive"), a, `Unarchive ${these(a)}`],
    delete: [$("#inbox-bulk-delete"), n, `Delete ${these(n)}`],
  };
  for (const [action, [button, count, text]] of Object.entries(buttons)) {
    button.textContent = busy === action ? INBOX_BULK_WORDS[action].busy : text;
    button.hidden = !count;
    if (busy === action) button.setAttribute("data-busy", "");
    else button.removeAttribute("data-busy");
  }
  const close = $("#inbox-bulk-clear");
  close.textContent = n ? "Clear selection" : "Close";
  for (const button of [...Object.values(buttons).map(([b]) => b), close]) {
    if (busy) button.setAttribute("aria-disabled", "true");
    else button.removeAttribute("aria-disabled");
  }
  $("#inbox-bulk-error").textContent = inboxState.bulkError;
}

/** Draws what the last bulk action did (#2893): how many of the requests it sent it did, and
 * under that, each request's result, in the agent's words for those it refused (open then). */
function inboxDrawBulkDone() {
  const box = $("#inbox-bulk-done");
  if (!box) return;
  const done = inboxState.bulkDone;
  box.hidden = !done;
  if (!done) {
    // What the bar no longer says it did has no Undo.
    undoOffers.get("inbox-bulk")?.end();
    $("#inbox-bulk-said").textContent = "";
    $("#inbox-bulk-list").replaceChildren();
    return;
  }
  const words = INBOX_BULK_WORDS[done.action];
  const total = done.results.length;
  const refused = done.results.filter((x) => !x.ok).length;
  const what = `${total - refused} of ${total} ${total === 1 ? "request" : "requests"}`;
  $("#inbox-bulk-said").textContent = `${words.did(what)}${refused ? `; ${refused} couldn't be` : ""}.`;
  $("#inbox-bulk-results").open = refused > 0;
  $("#inbox-bulk-list").replaceChildren(...done.results.map((x) => el("li", {
    class: x.ok ? null : "inbox-bulk-refused", "data-result": x.id,
  }, ...wholeWords(`${x.headline}: ${x.ok ? words.ok : `${words.refused}: ${x.error || "refused"}`}`))));
}

/** A checkbox changed (#2893): its row's request, or its group's shown ones, are checked or not,
 * and its row is its list's tab stop. */
function inboxPickChanged(box) {
  const ids = inboxPickIds(box, new Set(inboxPickableIds().shown));
  for (const id of ids) {
    if (box.checked) inboxState.checked.add(id);
    else inboxState.checked.delete(id);
  }
  inboxState.cursor = box.dataset.pickRow;
  inboxSyncSelection();
  inboxRove();
}

/** Does `action` ("ignore", "triage", "done", "archive", "unarchive" or "delete") to the checked
 * requests the list or the open Archived fold shows that it applies to (see inboxBulkFits), and
 * to no other (#2893, #3523): their IDs in one call (INBOX_BULK_PATH), its button saying so
 * meanwhile. Ignoring or deleting more than one asks first, naming how many, as it settles
 * requests the owner may not have opened. Those done are no longer checked; those refused stay
 * checked, and the bar says what became of each, in the agent's words, with an inline Undo for
 * those ignored, marked done, archived or unarchived; those deleted have theirs above the list, focused,
 * which lasts its whole window whatever the bar does next. A failed call says why in the bar.
 * Focus on a button gone, once nothing is checked, goes to what it did. */
async function inboxBulkAct(action) {
  if (inboxState.bulkBusy) return;
  inboxSyncSelection();
  const picked = () => inboxPickableIds().shown.filter((id) => inboxState.checked.has(id) && inboxBulkFits(action, id));
  let ids = picked();
  if (!ids.length) return;
  const ask = {
    ignore: {
      title: `Ignore ${ids.length} requests?`,
      body: "Each stays ignored, under Ignored, until someone asks you directly again or you stop ignoring it. Undo brings them back.",
      confirm: `Ignore ${ids.length} requests`,
      irreversible: true,
    },
    delete: {
      title: `Delete ${ids.length} requests?`,
      body: `They leave the Inbox, its lists and its counts, with what they said. Undo brings them back ${undoWindowWords(inboxUndoMs())}; then they are gone for good.`,
      confirm: `Delete ${ids.length} requests`,
      danger: true,
      irreversible: true,
    },
  }[action];
  if (ask && ids.length > 1) {
    const yes = await confirmDialog(ask);
    if (!yes || inboxState.bulkBusy) return;
    // Only those still checked and shown once the owner said so.
    inboxSyncSelection();
    const still = new Set(picked());
    ids = ids.filter((id) => still.has(id));
    if (!ids.length) return;
  }
  const headlines = new Map(inboxHeldRequests().map((r) => [r.id, r.headline || "No subject"]));
  inboxState.bulkBusy = action;
  inboxState.bulkError = "";
  inboxState.bulkDone = null;
  inboxDrawBulkDone();
  inboxSyncSelection();
  let results = null;
  try {
    results = await inboxBulk(action, ids);
  } catch (err) {
    inboxState.bulkError = `${INBOX_BULK_WORDS[action].failed}: ${err.message}`;
  }
  inboxState.bulkBusy = "";
  const together = inboxIgnoredTogether();
  const done = (results ?? []).filter((x) => x.ok).map((x) => x.id);
  for (const id of done) {
    inboxState.checked.delete(id);
    inboxState.errors.delete(id);
    if (action !== "ignore" && action !== "archive" && action !== "done") continue;
    inboxState.grading.delete(id);
    inboxState.unignored.delete(id);
    // Folded away, it is no longer the one read.
    if ((action !== "ignore" || !together) && inboxState.selected === id) inboxState.selected = null;
  }
  if (action === "delete") inboxDropRequests(done);
  if (results) {
    inboxState.bulkDone = { action, results: results.map((x) => ({ ...x, headline: headlines.get(x.id) ?? x.id })) };
    inboxDrawBulkDone();
    if (done.length && action === "delete") {
      // Its Undo lasts its whole window, whatever the bar does next.
      const said = inboxState.bulkDone;
      inboxOfferDeleteUndo(done, INBOX_BULK_WORDS.delete.did(`${done.length} ${done.length === 1 ? "request" : "requests"}`), () => {
        if (inboxState.bulkDone !== said) return;
        inboxState.bulkDone = null;
        inboxDrawBulkDone();
      });
    } else if (done.length && INBOX_BULK_UNDO[action]) inboxOfferBulkUndo(action, done);
    await inboxReloadAfter(action, done);
  }
  const pressed = document.activeElement;
  renderInbox({ restored: done });
  if (pressed?.hidden && $("#inbox-bulk").contains(pressed)) $("#inbox-bulk-said").focus();
}

/** Undo the successful IDs in one call, retrying only refusals. A single Mark done
 * leaves its Undo above the list, independent of the selection bar. */
function inboxOfferBulkUndo(action, ids, single = null) {
  const all = [...ids];
  let left = [...ids];
  const n = ids.length;
  offerUndo({
    key: single ? `inbox-done:${single.id}` : "inbox-bulk",
    host: single ? $("#inbox-done-undo") : $("#inbox-bulk-undo"), count: n,
    what: INBOX_BULK_WORDS[action].did(single ? `“${single.headline || "No subject"}”` : `${n} ${n === 1 ? "request" : "requests"}`),
    ms: inboxUndoMs(),
    restore: async () => {
      const undo = INBOX_BULK_UNDO[action];
      const results = await inboxBulk(undo, left);
      const refused = results.filter((x) => !x.ok);
      left = refused.map((x) => x.id);
      const restored = results.filter((x) => x.ok).map((x) => x.id);
      await inboxReloadAfter(undo, restored);
      renderInbox({ restored });
      if (refused.length) throw new Error(inboxRefusedWords(refused, "brought back"));
    },
    undone: () => {
      if (!single) {
        inboxState.bulkDone = null;
        inboxDrawBulkDone();
      }
      renderInbox();
      inboxFocusBack(all);
    },
    focusAfter: () => $("#inbox-h"),
  });
}

/** Focuses the first of requests `ids` back in the Inbox (#3523): its row, or its folded group's
 * toggle; in a fold, its row while the fold is open, else the fold's summary; else the panel's
 * heading. */
function inboxFocusBack(ids) {
  for (const id of ids) {
    // A fold draws its rows only while open (#3184).
    const fold = inboxFolds().find(([, list]) => list?.inboxIds?.has(id))?.[0];
    if (fold && !fold.open) return fold.querySelector("summary").focus();
    const button = fold ? fold.querySelector(`[data-request="${id}"] .inbox-row-open`) : inboxListButton(id);
    if (button) return inboxFocusRow(button.dataset.row);
  }
  $("#inbox-h").focus();
}

/** Clear selection, or Close once nothing is checked: unchecks every request and takes away what
 * the last bulk action did; the bar hides, and focus goes back to the list's row. */
function inboxBulkClose() {
  if (inboxState.bulkBusy) return;
  inboxState.checked.clear();
  inboxState.bulkDone = null;
  inboxState.bulkError = "";
  inboxDrawBulkDone();
  inboxSyncSelection();
  const stop = inboxListButtons($("#inbox-list")).find((b) => b.getAttribute("tabindex") === "0");
  if (stop) inboxFocusRow(stop.dataset.row);
  else $("#inbox-h").focus();
}

/** Request `r`'s reading pane (#2893), beside the list on a wide panel and under its row on a
 * narrow one: what it is about, whole; who sent its newest message and what Proofkin checked of
 * them, apart from what they wrote; why it came back, when it was marked done, or why it is done
 * elsewhere; what they wrote, folded; its triage and why, and the owner's grade; then Open,
 * Ignore (Stop ignoring once ignored, Undo once the owner stopped ignoring it), Triage again,
 * Mark done (Undo once done), Archive (Unarchive once archived), Delete
 * and Grade…, all it offers itself; then what its handlers did with it. Escape in it goes back to
 * its row. */
function inboxReading(summary) {
  const r = inboxDetailed(summary);
  const id = `inbox-${r.id}`;
  const busy = inboxState.busy.get(r.id);
  const archived = r.state === "archived";
  const done = r.state === "done";
  const t = r.triage;
  const grading = inboxState.grading.get(r.id);
  // Why a request not triaged yet waits, when the agent's next look can't triage it (#2564).
  const untriaged = done ? "Requests marked done aren't triaged." : inboxState.info?.untriaged;
  const lines = t ? [
    el("p", { class: "small" }, ...wholeWords(inboxTriageWords(t))),
    t.why ? el("p", { class: "muted small" }, ...wholeWords(`Why: ${t.why}`)) : null,
    t.missing?.length ? el("p", { class: "muted small" }, ...wholeWords(`Missing: ${t.missing.join("; ")}`)) : null,
    t.current ? null : el("p", { class: "muted small", text: untriaged
      ? `Of an earlier version of the request. ${untriaged}`
      : "Of an earlier version of the request: it is triaged again at the agent's next look." }),
    el("p", { class: "small" }, inboxGradeWords(r.graded)),
  ] : [el("p", { class: "muted small", text: untriaged ?? "Not triaged yet: the agent triages it at its next look." })];
  // Someone asked the owner directly again after they ignored or finished it.
  const back = r.back && !done && r.state !== "ignored" ? el("p", { class: "small inbox-back" }, ...wholeWords(inboxBackWords(r.back))) : null;
  // Why it no longer waits: its pull request, issue or work item was done elsewhere (#2892).
  const doneElsewhere = r.state === "done_elsewhere" && r.done_elsewhere
    ? el("p", { class: "small" }, ...wholeWords(inboxDoneElsewhereWords(r.done_elsewhere))) : null;
  const places = r.places.length > 1 ? el("details", { class: "inbox-places" },
    el("summary", { text: `Asked in ${r.places.length} places` }),
    el("ul", {}, ...r.places.map((p) => el("li", {},
      ...wholeWords(`${p.source_name} in ${p.where}, ${stamp(p.at_ms)}`),
      p.link ? [" ", externalLink(p.link, "Open", `Open it in ${p.source_name}`)] : null)))) : null;
  const button = (key, text, attrs) => inboxHold(el("button", {
    type: "button", class: "btn small", "data-inbox-focus": key, "aria-describedby": `${id}-title`, ...attrs,
  }, text), Boolean(busy), busy === key);
  const pane = el("div", {
    class: "inbox-reading", id: `${id}-reading`, role: "region", "aria-labelledby": `${id}-heading`, tabindex: "-1",
    "data-inbox-focus": "reading",
  },
    // Shown only on a phone, which shows the pane in the list's place (#3523).
    el("button", {
      type: "button", class: "btn small inbox-reading-back", "data-icon": "back", "aria-describedby": `${id}-title`,
      title: "Show the list of requests again", onclick: () => inboxBackToList(r.id),
    }, "Back to the list"),
    el("h3", { class: "inbox-reading-h", id: `${id}-heading` }, ...wholeWords(r.headline || "No subject")),
    inboxOrigin(r),
    back,
    done ? el("p", { class: "small" }, ...wholeWords(inboxDoneWords(r))) : null,
    doneElsewhere,
    inboxBody(r),
    ...lines,
    places,
    grading ? inboxGradeForm(r, grading) : null,
    el("p", { class: "form-error", id: `${id}-error`, role: "alert", text: inboxState.errors.get(r.id) ?? "" }),
    el("div", { class: "task-actions" },
      r.link ? externalLink(r.link, "Open", `Open it in ${r.places.find((p) => p.link === r.link)?.source_name ?? "its source"}`,
        { class: "btn small", "data-icon": "external", "data-inbox-focus": "open" }) : null,
      // Snooze before Ignore (#2621): most of what the owner puts off they mean to come back to.
      archived || done || r.state === "ignored" || r.state === "done_elsewhere" ? null : inboxSnoozed(r)
        ? button("unsnooze", busy === "unsnooze" ? "Stopping…" : "Stop snoozing", {
          "data-inbox-fallback": "snooze", title: "Bring it back from the snoozed ones now, with the other requests",
          onclick: () => inboxUnsnoozeOne(r),
        })
        : button("snooze", "Snooze…", {
          "data-inbox-fallback": "unsnooze",
          title: "Put it away until a time you choose, or until there's new activity: Undo brings it back",
          onclick: (e) => inboxSnoozeOne(r, e.currentTarget),
        }),
      archived || done ? null : r.state === "ignored"
        ? button("unignore", busy === "unignore" ? "Stopping…" : "Stop ignoring", {
          "data-inbox-fallback": "undo", title: "Bring it back from the ignored ones, with the other requests",
          onclick: () => inboxChange(r, "unignore"),
        })
        : inboxState.unignored.has(r.id)
          ? button("undo", busy === "ignore" ? "Undoing…" : "Undo", {
            title: "Ignore it again, as it was before you stopped ignoring it",
            onclick: () => inboxChange(r, "ignore"),
          })
          : button("ignore", busy === "ignore" ? "Ignoring…" : "Ignore", {
            title: "Leave it: it stays here, ignored, until someone asks you directly again or you stop ignoring it",
            onclick: () => inboxChange(r, "ignore"),
          }),
      archived || done ? null : button("retriage", busy === "retriage" ? "Asking…" : "Triage again", {
        "data-icon": "refresh", title: "Triage it again at the agent's next look",
        onclick: () => inboxChange(r, "retriage"),
      }),
      archived ? null : done
        ? button("undone", busy === "undone" ? "Undoing…" : "Undo", {
          "data-inbox-fallback": "done", title: "Undo Mark done and restore the state this request had",
          onclick: () => inboxMoveOne(r, "undone"),
        })
        : button("done", busy === "done" ? "Marking done…" : "Mark done", {
          title: "Keep this finished request under Done until someone asks you directly again",
          onclick: () => inboxMoveOne(r, "done"),
        }),
      // Archive keeps it, out of the way, until the owner unarchives it; Delete takes it out of
      // the Inbox, with an inline Undo while the agent keeps it (#3523).
      archived
        ? button("unarchive", busy === "unarchive" ? "Unarchiving…" : "Unarchive", {
          "data-inbox-fallback": "archive", title: "Bring it back from the archived ones, with the other requests",
          onclick: () => inboxMoveOne(r, "unarchive"),
        })
        : button("archive", busy === "archive" ? "Archiving…" : "Archive", {
          "data-inbox-fallback": "unarchive",
          title: "Put it away under Archived, out of every count, until you unarchive it or someone asks you directly again",
          onclick: () => inboxMoveOne(r, "archive"),
        }),
      button("delete", busy === "delete" ? "Deleting…" : "Delete", {
        title: `Take it out of the Inbox: Undo brings it back ${undoWindowWords(inboxUndoMs())}, then it is gone for good`,
        onclick: () => inboxDeleteOne(r),
      }),
      t ? button("grade", "Grade…", {
        "aria-expanded": grading ? "true" : "false", "aria-controls": `${id}-grade`,
        title: "Say whether its triage named the right kind and the right repository",
        onclick: () => inboxToggleGrade(r),
      }) : null),
    inboxHandled(r));
  pane.addEventListener("keydown", (e) => {
    // A form in the pane keeps its own Escape (closing it, or nothing while it saves).
    if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || e.target.closest?.("form")) return;
    e.preventDefault();
    e.stopPropagation();
    // A phone shows the pane in the list's place (#3523): Escape goes back to the list.
    if (inboxPhone()) inboxBackToList(r.id);
    else inboxFocusRow(r.id);
  });
  return pane;
}

/** The rows' buttons the arrow keys move between: the list's, then each open fold's. */
function inboxRowButtons() {
  return [
    ...inboxListButtons($("#inbox-list")),
    ...inboxFolds().flatMap(([fold, list]) => (fold.open && !fold.hidden ? inboxListButtons(list) : [])),
  ];
}

/** The folds under the list, each [its details, its list, its view name]. */
function inboxFolds() {
  return INBOX_FOLDS.map((name) => [$(`#inbox-${name}`), $(`#inbox-${name}-list`), name]);
}

/** The buttons of list `list`'s rows and groups that show (#2893): not those of a folded
 * group's rows, nor, in the list the find searches, those of the rows and groups it hides. */
function inboxListButtons(list) {
  const hides = list.id === "inbox-list" ? inboxFindTest() : null;
  const found = (b) => !hides || !inboxFindHides(b.closest(b.matches(".inbox-group-toggle") ? "li[data-group]" : "li[data-request]"), hides);
  return [...list.querySelectorAll(".inbox-row-open, .inbox-group-toggle")].filter((b) => inboxRowShows(b) && found(b));
}

/** Whether `node`, in a list, shows: it isn't in a folded group's rows. */
function inboxRowShows(node) {
  return !node.closest(".inbox-group-rows")?.hidden;
}

/** Makes one row of each list its tab stop (#2893): the row the keyboard was last on, else the
 * selected one, else its first; the other rows' buttons are reached with the arrow keys. A
 * group's toggle is a row as these are. The tab stop's checkbox is reached with Tab too; the
 * other rows' are not. */
function inboxRove() {
  for (const list of [$("#inbox-list"), ...inboxFolds().map(([, list]) => list)]) {
    const buttons = inboxListButtons(list);
    const at = (id) => buttons.find((b) => b.dataset.row === id);
    const stop = at(inboxState.cursor) ?? at(inboxState.selected) ?? buttons[0];
    for (const b of list.querySelectorAll(".inbox-row-open, .inbox-group-toggle")) b.setAttribute("tabindex", b === stop ? "0" : "-1");
    for (const box of list.querySelectorAll(".inbox-pick")) box.setAttribute("tabindex", box.dataset.pickRow === stop?.dataset.row ? "0" : "-1");
  }
}

/** Focuses the row `id` (a request's id, or "group:" and a group's), as its list's tab stop. */
function inboxFocusRow(id) {
  inboxState.cursor = id;
  inboxRove();
  $(`#inbox-panel [data-row="${id}"]`)?.focus();
}

/** Selects request `id`, showing its reading pane, or none (null), and draws the panel again. */
function inboxSelect(id) {
  inboxState.selected = id;
  if (id) inboxState.cursor = id;
  renderInbox();
}

/** Selects request `id` and shows its row, whatever hid it (#2619): one waiting for "N new –
 * show" is drawn, the toolbar's filters and the find are cleared when they hide it, its folded
 * group shows its rows, and the fold it is in opens. */
function inboxReveal(id) {
  inboxState.seen?.add(id);
  inboxSelect(id);
  const row = () => inboxListed(id)?.row;
  const hides = inboxFindTest();
  if (inboxState.selected !== id || (row() && hides?.(row()))) {
    if (typeof paneSectionsBars !== "undefined") paneSectionsBars.get("inbox")?.clear();
    if (typeof inboxFindClear === "function") inboxFindClear();
    inboxSelect(id);
  }
  const group = inboxListed(id)?.group;
  if (group?.querySelector(".inbox-group-rows")?.hidden) {
    group.querySelector(".inbox-group-toggle")?.click();
    inboxSelect(id);
  }
  // A fold draws its rows only while open (#3184).
  const name = inboxFolds().find(([f, list]) => !f.open && list?.inboxIds?.has(id))?.[2];
  if (name) {
    inboxState[`${name}Open`] = true;
    renderInbox();
  }
}

/** A click on a row: selects it, or unselects it when it was selected. A phone shows the
 * request it selects in place of the list (#3523), so focus goes into its reading pane. */
function inboxToggleRow(id) {
  // Opened again, a request whose whole read failed is read again (#3182).
  if (inboxState.selected !== id) inboxState.detailFailed.delete(id);
  inboxSelect(inboxState.selected === id ? null : id);
  if (inboxState.selected === id && inboxPhone()) $(`#inbox-${id}-reading`)?.focus();
}

/** Whether the Inbox's page shows one of the list and a request at a time: a phone's width. */
function inboxPhone() {
  return typeof phoneLayout === "function" && phoneLayout();
}

/** Back to the list from request `id`'s reading pane on a phone (#3523): unselects it, and
 * focuses its row. */
function inboxBackToList(id) {
  inboxSelect(null);
  inboxFocusRow(id);
}

/** The rows' keys, only while a row's button (or a group's toggle) has focus (#2893): Up and
 * Down move to the row before or after it, Home and End to the first and last, and Enter on a
 * request's row opens its reading pane and moves focus into it; on a group's toggle, Enter folds
 * or opens the group, as a click does. */
function inboxRowKeys(e) {
  const button = e.target;
  if (!button.matches?.(".inbox-row-open, .inbox-group-toggle") || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
  const id = button.dataset.row;
  if (e.key === "Enter") {
    if (!button.matches(".inbox-row-open")) return;
    e.preventDefault();
    inboxSelect(id);
    $(`#inbox-${id}-reading`)?.focus();
    return;
  }
  const buttons = inboxRowButtons();
  const at = buttons.indexOf(button);
  const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: buttons.length - 1 }[e.key];
  if (to === undefined || at < 0) return;
  e.preventDefault();
  const next = buttons[Math.max(0, Math.min(to, buttons.length - 1))];
  inboxFocusRow(next.dataset.row);
}

/** Marks the workspace as reading while the selected request's pane shows, so a wide panel
 * lays the list and the pane side by side, and a phone shows the pane alone (#3523); and keeps
 * the pane's scroll from before. */
function inboxSyncReading(scroll) {
  const workspace = $("#inbox-workspace");
  const pane = inboxState.selected ? $(`#inbox-${inboxState.selected}-reading`) : null;
  const shown = Boolean(pane) && !inboxFolds().some(([fold]) => fold.contains(pane) && !fold.open) && inboxRowShows(pane);
  for (const node of [workspace, $("#inbox-page")].filter(Boolean)) {
    if (shown) node.setAttribute("data-reading", "");
    else node.removeAttribute("data-reading");
  }
  if (pane && scroll) pane.scrollTop = scroll;
}

/** What Proofkin checked of who sent a request's newest message (GET /api/inbox's `standing`,
 * #2624), in words. A standing the page doesn't know says nothing was checked. */
const INBOX_STANDINGS = {
  tenant: "same tenant: Teams checked they are in your organization's Microsoft 365 tenant",
  organization: "your organization's mail domain",
  unchecked: "not checked: nothing confirmed write access to the repository or your tenant",
};

/** Who sent request `r`'s newest message and what Proofkin checked of them, an element of its
 * own, apart from the text they wrote. Their name is all of theirs it shows, as code (as a name
 * someone gives themselves shows, docs/ux-guidelines.md), so a name that reads like a standing
 * ("Ana · Standing: same tenant") can't pass for the one Proofkin shows after it. */
function inboxOrigin(r) {
  const standing = Object.hasOwn(INBOX_STANDINGS, r.standing ?? "") ? r.standing : "unchecked";
  return el("p", { class: "task-meta inbox-origin", "data-standing": standing },
    el("span", { class: "inbox-origin-from" },
      r.from ? ["From ", el("code", { class: "inbox-sender", text: r.from })] : "Sender not named"),
    " · ",
    el("span", { class: "inbox-standing" }, ...wholeWords(`Standing: ${INBOX_STANDINGS[standing]}`)));
}

/** Request `r`'s newest message as its sender wrote it, folded, drawn only by the Markdown
 * renderer (ui/markdown.js) as text from outside (#2624): it builds no control from it, loads no
 * image from elsewhere, shows each link's host and marks each hidden character. How many hidden
 * characters it holds shows on the fold, without opening it. None when it has no text. */
function inboxBody(r) {
  if (!r.text) return null;
  const fold = `body-${r.id}`;
  const hidden = mdHiddenCount(r.text);
  const details = el("details", { class: "inbox-body", open: inboxState.folds.has(fold) },
    el("summary", {}, "What they wrote",
      hidden ? [" ", el("span", { class: "badge warn", text: `${hidden} hidden character${hidden === 1 ? "" : "s"}` })] : null),
    renderMarkdown(r.text, { untrusted: true }));
  details.addEventListener("toggle", () => {
    if (details.open) inboxState.folds.add(fold);
    else inboxState.folds.delete(fold);
  });
  return details;
}

/** Keeps request `r` as the agent answered it, with how often triage is right: in what the panel
 * draws, and in a live update held meanwhile, so drawing that one later doesn't undo it. */
function inboxKeep(answer) {
  const info = inboxState.info;
  if (!info) return;
  const r = answer.request;
  const listed = { ...r };
  delete listed.items;
  // What the agent found for the find and the chips holds it too (#3182).
  const found = inboxState.found;
  for (const held of [found?.answer, found?.pending].filter(Boolean)) {
    held.requests = (held.requests ?? []).map((x) => (x.id === r.id ? listed : x));
  }
  for (const held of [info, inboxState.pending].filter(Boolean)) {
    held.requests = held.requests.map((x) => (x.id === r.id ? listed : x));
    held.tallies = answer.tallies;
    // Read by pages (#3182), the panel holds only some requests: the agent's counts stay until
    // its next answer.
    if (inboxPaged(held)) continue;
    const counts = {};
    for (const state of Object.keys(INBOX_STATES)) {
      // Snoozed is no state of the agent's: a snoozed request counts nowhere (#2621), as one
      // done elsewhere doesn't (#2892), nor one archived (#3523).
      if (state === "done" || state === "done_elsewhere" || state === "snoozed" || state === "archived") continue;
      counts[state] = held.requests.filter((x) => x.state === state && !inboxSnoozed(x)).length;
    }
    held.counts = counts;
  }
  inboxState.shown = inboxShown();
}

/** Ignores request `r`, stops ignoring it or has it triaged again (`what`): the button says so
 * while it waits, and a refusal shows on its row in the agent's words. Once ignored, a request
 * folded away gives focus to the next request's row, else to the Ignored fold's summary, and
 * is no longer the one read. Once the owner stops ignoring it, its row offers Undo, which ignores it again, in
 * Ignore's place, and focus goes there. */
async function inboxChange(r, what) {
  if (inboxState.busy.has(r.id)) return;
  inboxState.busy.set(r.id, what);
  inboxState.errors.delete(r.id);
  const listed = inboxListIds().all;
  const after = listed.slice(listed.indexOf(r.id) + 1);
  let ignored = false;
  renderInbox();
  try {
    const answer = await api(`/api/inbox/requests/${encodeURIComponent(r.id)}/${what}`, { method: "POST" });
    inboxKeep(answer);
    if (what === "ignore") {
      inboxState.grading.delete(r.id);
      inboxState.unignored.delete(r.id);
      ignored = true;
      // Folded away with the ignored ones, it is no longer the one read.
      const together = inboxIgnoredTogether();
      if (!together && inboxState.selected === r.id) inboxState.selected = null;
    } else if (what === "unignore") {
      inboxState.unignored.add(r.id);
    }
  } catch (err) {
    inboxState.errors.set(r.id, err.message);
  } finally {
    inboxState.busy.delete(r.id);
    renderInbox();
  }
  if (ignored && listed.includes(r.id)) inboxFocusAfterIgnore(r.id, after);
}

/** Moves focus on from request `id`, just ignored or archived, when it left the list: to the row
 * of the first of `after` (the requests listed after it) still listed, else to the summary of
 * the fold it went to (`summary`, the Ignored fold's by default). */
function inboxFocusAfterIgnore(id, after, summary = "#inbox-ignored-summary", foldList = null) {
  if (foldList ? foldList.inboxIds.has(id) : inboxListed(id)) return;
  const list = foldList ?? $("#inbox-list");
  const next = after.find((other) => {
    const row = list.querySelector(`[data-request="${other}"]`);
    return row && inboxRowShows(row);
  });
  inboxState.refocus = null;
  if (next) return inboxFocusRow(next);
  const target = $(summary);
  const from = foldList?.closest("details");
  if (target && !target.closest("[hidden]")) target.focus();
  else if (from && !from.hidden) from.querySelector("summary").focus();
  else $("#inbox-h").focus();
}

/** Move one request into Done or Archived, or restore it, through the bulk route.
 * When it folds away, focus the next row or the destination fold's summary. */
async function inboxMoveOne(r, what) {
  if (inboxState.busy.has(r.id)) return;
  inboxState.busy.set(r.id, what);
  inboxState.errors.delete(r.id);
  const foldList = inboxFolds().find(([, list]) => list.inboxIds?.has(r.id))?.[1];
  const listed = foldList ? [...foldList.inboxIds] : inboxListIds().all;
  const after = listed.slice(listed.indexOf(r.id) + 1);
  let destination = null;
  renderInbox();
  try {
    const [result] = await inboxBulk(what, [r.id]);
    if (!result.ok) throw new Error(result.error || "the agent refused it");
    if (what === "archive" || what === "done") {
      destination = what === "done" ? "done" : "archived";
      inboxState.grading.delete(r.id);
      inboxState.unignored.delete(r.id);
      inboxState.checked.delete(r.id);
      if (inboxState.selected === r.id) inboxState.selected = null;
      if (what === "done") inboxOfferBulkUndo(what, [r.id], r);
    }
    await inboxReloadAfter(what, [r.id]);
    if (what === "undone") undoOffers.get(`inbox-done:${r.id}`)?.end();
  } catch (err) {
    inboxState.errors.set(r.id, err.message);
  } finally {
    inboxState.busy.delete(r.id);
    // Redraw and move focus in the same turn. Otherwise focusout can release
    // a held update while focus is briefly on the heading instead of the next row.
    renderInbox({ restored: [r.id] });
  }
  if (destination && listed.includes(r.id)) inboxFocusAfterIgnore(r.id, after, `#inbox-${destination}-summary`, foldList);
}

/** Deletes request `r` (#3523), by the bulk route with its one ID, without asking first: Undo
 * brings it back. The button says so while it waits, and a refusal shows on its row in the
 * agent's words. Deleted, it leaves the list, Needs you and the counts at once, and the Undo
 * above the list says so, focused. */
async function inboxDeleteOne(r) {
  if (inboxState.busy.has(r.id)) return;
  inboxState.busy.set(r.id, "delete");
  inboxState.errors.delete(r.id);
  renderInbox();
  let deleted = false;
  try {
    const [result] = await inboxBulk("delete", [r.id]);
    if (!result.ok) throw new Error(result.error || "the agent refused it");
    deleted = true;
  } catch (err) {
    inboxState.errors.set(r.id, err.message);
  }
  inboxState.busy.delete(r.id);
  if (!deleted) return renderInbox();
  inboxDropRequests([r.id]);
  renderInbox();
  inboxOfferDeleteUndo([r.id], `Deleted “${r.headline || "No subject"}”`);
  await loadInbox();
  renderInbox();
}

/** Takes requests `ids`, just deleted (#3523), out of all the page holds of them at once, before
 * the agent's next answer: the requests read, what the find found, and what Needs you shows, so
 * neither the list, Needs you, nor the header's counts count them; and they are no longer
 * checked, selected, or asked for again whole. */
function inboxDropRequests(ids) {
  if (!ids.length) return;
  const drop = new Set(ids);
  const found = inboxState.found;
  // The agent's counts lose them too, until its next answer counts again.
  for (const held of [inboxState.info, inboxState.pending].filter(Boolean)) {
    // The visible and pending lists can share their counts with the kept answer.
    if (held.views) held.views = { ...held.views };
    if (held.counts) held.counts = { ...held.counts };
    for (const r of held.requests ?? []) {
      if (!drop.has(r.id)) continue;
      const snoozed = inboxSnoozed(r);
      const view = snoozed ? "snoozed" : r.state;
      if (Number.isFinite(held.views?.[view])) held.views[view] = Math.max(0, held.views[view] - 1);
      if (!snoozed && Number.isFinite(held.counts?.[r.state])) held.counts[r.state] = Math.max(0, held.counts[r.state] - 1);
      if (Number.isFinite(held.total)) held.total = Math.max(0, held.total - 1);
    }
  }
  for (const held of [inboxState.info, inboxState.pending, found?.answer, found?.pending, found?.previous]) {
    if (held?.requests) held.requests = held.requests.filter((r) => !drop.has(r.id));
  }
  const gone = (inboxState.askedGone ??= new Set());
  for (const id of ids) {
    undoOffers.get(`inbox-done:${id}`)?.end();
    for (const kept of [inboxState.checked, inboxState.errors, inboxState.grading, inboxState.unignored, inboxState.details]) {
      kept?.delete(id);
    }
    inboxState.asked?.delete(id);
    gone.add(id);
    if (inboxState.selected === id) inboxState.selected = null;
  }
  inboxState.shown = inboxShown();
}

/** Count only the owner's moves, not other changes in the same refresh (#3670).
 * The visible page may share its count objects with a held or cached page. */
function inboxCountMoves(page, before, moved, filtered = false) {
  if (filtered && Number.isFinite(page.total)) page.total += moved.length - before.length;
  for (const field of filtered ? ["fold_matches"] : ["views", "counts"]) {
    if (!page[field]) continue;
    const counts = { ...page[field] };
    const count = (r, by) => {
      const view = inboxSnoozed(r) ? "snoozed" : r.state;
      if (Number.isFinite(counts[view])) counts[view] += by;
    };
    for (const r of before) count(r, -1);
    for (const r of moved) count(r, 1);
    page[field] = counts;
  }
}

/** The bulk route answers only success or refusal per ID. A live read can overtake
 * the button's refresh, so take the successful rows from the newest kept answer,
 * even when loadInbox's sequence check discarded the button's read. */
function inboxShowMoves(ids, found) {
  const latest = keptLatest(INBOX_LIST_PATH);
  if (!latest || !inboxState.info) return;
  const moved = latest.requests.filter((r) => ids.has(r.id));
  const info = inboxState.info;
  // Find can hold a newer row than the one these counts include. Use its row only
  // when the Inbox's pages don't have the request.
  const returned = new Set(moved.map((r) => r.id));
  const before = keptMerge(inboxHeldRequests(), { changed: info.requests });
  inboxCountMoves(info, before.filter((r) => returned.has(r.id)), moved);
  info.requests = keptMerge(info.requests, { changed: moved });
  if (inboxState.pending) inboxState.pending = inboxWithSnoozed(latest);
  // A move can remove a match from Find without removing it from the Inbox.
  if (!found?.answer || found !== inboxState.found) return;
  const searched = keptLatest(found.path);
  if (!searched) return;
  const was = found.answer.requests.filter((r) => ids.has(r.id));
  const matches = searched.requests.filter((r) => ids.has(r.id));
  inboxCountMoves(found.answer, was, matches, true);
  found.answer.requests = keptMerge(found.answer.requests, { removed: [...ids], changed: matches });
  if (found.pending) found.pending = inboxWithSnoozed(searched);
}

/** Refreshes after a bulk action. A request the owner brought back belongs in the list now,
 * not behind "N new – show". A delta may leave it out, and a large Undo can replace the
 * pages read with just the first page (#3555). Read back what is missing from the agent. */
async function inboxReloadAfter(action, ids) {
  const moving = ["done", "archive", "undone", "unarchive"].includes(action);
  if (!ids.length || (!moving && action !== "undelete")) return loadInbox({ moving });
  const found = inboxState.found;
  // A move from Find can be past the unfiltered pages read.
  for (const id of ids) {
    inboxState.askedGone?.delete(id);
    inboxState.seen?.add(id);
  }
  inboxState.askedKey = null;
  await loadInbox({ moving });
  if (inboxPaged(inboxState.info)) {
    const failed = (err) => { inboxState.error = `The Inbox can't be read: ${err.message}`; };
    await inboxRestoreRows(action, ids, failed);
    for (const id of ids) inboxState.seen?.add(id);
  }
  if (moving) {
    inboxShowMoves(new Set(ids), found);
    if (action === "archive") for (const id of ids) undoOffers.get(`inbox-done:${id}`)?.end();
  }
  inboxState.shown = inboxShown();
}

async function inboxRestoreCounts(moving) {
  const kept = keptReads().get(INBOX_LIST_PATH);
  const version = kept?.version;
  const counts = await api("/api/inbox/counts");
  if (!inboxState.info || kept?.version !== version) return;
  inboxKeepCounts(counts, moving && Boolean(inboxState.pending));
  if (typeof state === "object") state.inboxCounts = counts;
}

/** Keep the counts with the list too: a 304 must not put back the counts from before Undo.
 * Each request belongs to one view, even when the page reporting them is filtered. */
function inboxKeepCounts({ views, counts }, held = false) {
  const total = Object.values(views).reduce((n, value) => n + value, 0);
  const kept = keptReads().get(INBOX_LIST_PATH)?.answer;
  for (const page of [held ? null : inboxState.info, inboxState.pending, kept].filter(Boolean)) {
    Object.assign(page, { views, total });
    if (counts) page.counts = counts;
  }
}

/** Keep the query totals together, including for a subsequent 304. An unarchived row
 * can have stopped matching the filter altogether. */
function inboxKeepFoundPage(found, page, remove = null, moving = false) {
  const visible = moving && found.pending ? null : found.answer;
  for (const held of [visible, found.pending, keptReads().get(found.path)?.answer].filter(Boolean)) {
    held.total = page.total;
    held.fold_matches = page.fold_matches;
    if (remove?.size) held.requests = held.requests.filter((r) => !remove.has(r.id));
  }
}

/** Read only missing rows, or ones still in the fold they just left. */
async function inboxRestoreRows(action, ids, failed) {
  const previous = { unarchive: "archived", undone: "done" }[action];
  const destination = { archive: "archived", done: "done" }[action];
  const missingFrom = (answer) => {
    const missing = new Set(ids);
    for (const r of answer.requests) {
      if (destination ? r.state === destination : r.state !== previous) missing.delete(r.id);
    }
    return missing;
  };
  const missing = missingFrom(keptLatest(INBOX_LIST_PATH) ?? inboxState.info);
  // A move already in the delta carries its counts. Only recover counts for a
  // missing move or a delete's Undo, which can change the collection's size.
  const moving = action !== "undelete";
  const counts = missing.size || !moving ? inboxRestoreCounts(moving).catch(failed) : null;
  const gone = (inboxState.askedGone ??= new Set());
  // The find and chips have their own pages. Only the agent knows which requests match.
  const found = inboxState.found;
  if (found?.path && found.answer) {
    const query = new URLSearchParams(found.path.split("?")[1] ?? "");
    const states = query.get("state");
    const unmatched = destination
      ? (states && !states.split(",").includes(destination)) || query.get("snoozed") === "true"
      : states === previous;
    const searched = keptLatest(found.path) ?? found.answer;
    const missingMatches = missingFrom(searched);
    // A delta may already have removed every row excluded by the destination filter.
    if (!unmatched || searched.requests.some((r) => missingMatches.has(r.id))) {
      await inboxRestorePages(missingMatches, found, unmatched, moving).catch(failed);
    }
  }
  // Use row summaries for a large Undo rather than opening every request's messages.
  if (ids.length > INBOX_PAGE) await inboxRestorePages(missing, null, false, moving).catch(failed);
  const wanted = [...missing];
  for (let at = 0; at < wanted.length; at += INBOX_PAGE) {
    let ask = wanted.slice(at, at + INBOX_PAGE);
    for (let tries = 0; ask.length && tries < 3; tries += 1) {
      if (!inboxState.info) return;
      const version = keptReads().get(INBOX_LIST_PATH)?.version;
      const before = new Map((keptLatest(INBOX_LIST_PATH)?.requests ?? []).map((r) => [r.id, r]));
      const items = await inboxReadRequests(ask, gone, failed);
      const latest = new Map((keptLatest(INBOX_LIST_PATH)?.requests ?? []).map((r) => [r.id, r]));
      const moved = keptReads().get(INBOX_LIST_PATH)?.version !== version;
      const add = [];
      ask = [];
      for (const r of items.filter((r) => !gone.has(r.id))) {
        const now = latest.get(r.id);
        // A live read may already have the restored row but be waiting for focus to leave the list.
        if (now !== before.get(r.id)) {
          if (now) add.push(now);
        } else if (!now && moved) {
          // A change read meanwhile may have removed it again: this read can be older, so read it again.
          ask.push(r.id);
        } else {
          add.push(r);
        }
      }
      inboxAddRequests(add, null, moving);
    }
  }
  await counts;
}

/** Recover restored rows without skipping unread rows for Show more. A search may have
 * missed a match on any page, even one already read, so check it from the start. When the
 * search can't match them (`unmatched`), only its first page is read, for its total. */
async function inboxRestorePages(missing, found = null, unmatched = false, moving = false) {
  const path = found ? found.path : INBOX_LIST_PATH;
  const list = found ?? inboxState;
  const read = new Set();
  let cursor = found ? null : list.next;
  if (!missing.size || (!found && !cursor)) return;
  do {
    read.add(cursor);
    const page = await keptPage(path, cursor ? `${path}&cursor=${encodeURIComponent(cursor)}` : path);
    if (found && inboxState.found !== found) return;
    const items = unmatched ? [] : page.items.filter((r) => missing.delete(r.id) && !inboxState.askedGone?.has(r.id));
    inboxAddRequests(items, found, moving);
    if (cursor && list.next === cursor && items.length === page.items.length) list.next = page.next;
    if (found) inboxKeepFoundPage(found, page, unmatched || !page.next ? missing : null, moving);
    if (unmatched) return;
    cursor = page.next;
  } while (missing.size && cursor && !read.has(cursor));
}

/** The inline Undo above the list of a delete (#3523), "<what>: Undo brings it back for N
 * minutes", for as long as the agent keeps them (its undo_ms): brings back requests `ids` in one
 * call (INBOX_BULK_PATH). Those the agent refused stay in it, and its error names them, in the
 * agent's words. Done, focus goes to the first of them back in the list, after `undone`, if
 * given. Returns its Undo button. */
function inboxOfferDeleteUndo(ids, what, undone = null) {
  const all = [...ids];
  let left = [...ids];
  const host = $("#inbox-deleted-undo");
  const offer = offerUndo({
    key: `inbox-delete:${++inboxState.deleteSeq}`, host, what, count: ids.length, ms: inboxUndoMs(),
    restore: async () => {
      // The agent takes INBOX_BULK_MAX at most a call: a Delete all can delete more.
      const results = [];
      for (let at = 0; at < left.length; at += INBOX_BULK_MAX) {
        try {
          results.push(...await inboxBulk("undelete", left.slice(at, at + INBOX_BULK_MAX)));
        } catch (err) {
          if (!results.length) throw err;
          results.push(...left.slice(at).map((id) => ({ id, ok: false, error: err.message })));
          break;
        }
      }
      const refused = results.filter((x) => !x.ok);
      left = refused.map((x) => x.id);
      const restored = results.filter((x) => x.ok).map((x) => x.id);
      await inboxReloadAfter("undelete", restored);
      renderInbox({ restored });
      if (refused.length) throw new Error(inboxRefusedWords(refused, "brought back"));
    },
    undone: () => {
      undone?.();
      renderInbox();
      inboxFocusBack(all);
    },
    focusAfter: () => inboxListButtons($("#inbox-list")).find((b) => b.getAttribute("tabindex") === "0") ?? $("#inbox-h"),
  });
  const undo = offer.node.querySelector("[data-undo]");
  undo.focus();
  return undo;
}

/** The folds and Delete all buttons share the agent's totals (#3555). Each list read includes
 * the same `views` as GET /api/inbox/counts, even on a delta. Fall back to the rows listed only
 * when the agent gives no count. With the Ignored chip on (`together`), Delete all ignored
 * shows under the list instead of in the fold. */
function inboxDrawViewCounts(listed, together, folds) {
  const views = inboxState.info?.views ?? {};
  const count = (state) => Number.isFinite(views[state]) ? views[state] : listed[state] ?? 0;
  const found = inboxState.found;
  for (const state of INBOX_FOLDS) {
    let text = `${INBOX_STATES[state].text} (${count(state)})`;
    if (found?.finding && found.answer) {
      const onlyView = !found.keeps && views[state] === inboxState.info.total;
      const matches = folds?.[state] ?? (onlyView ? found.answer.total : listed[state]);
      text += ` · ${matches} ${matches === 1 ? "match" : "matches"}`;
      if (found.next && !folds && !onlyView) text += " so far";
    }
    $(`#inbox-${state}-summary`).textContent = text;
  }
  const words = { ignored: "ignored", archived: "archived", done_elsewhere: "done elsewhere" };
  for (const button of document.querySelectorAll("#inbox-panel [data-delete-state]")) {
    const state = button.dataset.deleteState;
    const n = count(state);
    button.dataset.count = String(n);
    if (state === "done_elsewhere") $("#inbox-done-elsewhere").hidden = !n;
    if (button.id === "inbox-ignored-all-delete") $("#inbox-ignored-all").hidden = !together || !n;
    if (!buttonBusy(button)) button.textContent = `Delete all ${n} ${words[state]}`;
  }
}

/** Delete all of one view (`state`: "ignored", "archived" or "done_elsewhere", #3523), from its
 * `button`: asks first, naming how many, then deletes every request the agent holds in it, in
 * one call (INBOX_BULK_PATH), the button saying so meanwhile. Those deleted leave the panel at
 * once, with an inline Undo above the list, focused; those refused stay, and the line under the
 * Undo says why, in the agent's words, as it does when the call fails. */
async function inboxDeleteAll(state, button) {
  if (buttonBusy(button)) return;
  const said = $("#inbox-deleted-error");
  const words = { ignored: "ignored", archived: "archived", done_elsewhere: "done elsewhere" }[state];
  const n = Number(button.dataset.count ?? 0);
  const yes = await confirmDialog({
    title: `Delete all ${n} ${words} requests?`,
    body: `They leave the Inbox, its lists and its counts, with what they said. Undo brings them back ${undoWindowWords(inboxUndoMs())}; then they are gone for good.`,
    confirm: `Delete all ${n} ${words}`,
    danger: true,
    irreversible: true,
  });
  if (!yes) return;
  said.textContent = "";
  let answer;
  try {
    answer = await busyButton(button, "Deleting…", () => api(INBOX_BULK_PATH, {
      method: "POST", body: JSON.stringify({ action: "delete", state }),
    }));
  } catch (err) {
    said.textContent = `Couldn't delete them: ${err.message}`;
    return;
  }
  inboxKeepUndoMs(answer);
  const results = answer?.results ?? [];
  const ok = results.filter((x) => x.ok).map((x) => x.id);
  const refused = results.filter((x) => !x.ok);
  inboxDropRequests(ok);
  said.textContent = refused.length ? inboxRefusedWords(refused, "deleted")
    : results.length ? "" : `There were no ${words} requests to delete.`;
  renderInbox();
  if (ok.length) inboxOfferDeleteUndo(ok, `Deleted ${ok.length} ${words} ${ok.length === 1 ? "request" : "requests"}`);
  await loadInbox();
  renderInbox();
}

/** Opens request `r`'s grade form, with its grade if it has one, or closes it. */
function inboxToggleGrade(r) {
  if (inboxState.grading.has(r.id)) {
    if (!inboxState.grading.get(r.id).busy) inboxState.grading.delete(r.id);
  } else {
    inboxState.grading.set(r.id, {
      kind: r.graded ? r.graded.kind_right : null, repo: r.graded ? r.graded.repo_right : null,
      rightKind: r.graded?.right_kind ?? "", busy: false, error: "", missing: null,
    });
  }
  renderInbox();
  const form = $(`#inbox-${r.id}-grade`);
  if (form) form.querySelector("input:checked, input")?.focus();
}

/** The kinds a wrong kind's grade may name as right, from GET /api/inbox's `kinds`, each with
 * its words, but the one triage named. */
function inboxRightKinds(t) {
  const kinds = inboxState.info?.kinds ?? Object.keys(INBOX_TALLY_KINDS);
  const named = t.kind ?? t.verdict;
  return kinds.filter((kind) => kind !== named).map((kind) => [kind, INBOX_TALLY_KINDS[kind] ?? kind]);
}

/** Request `r`'s grade form: was its triage's kind right, and its repository? Each a pair of
 * radios; with a wrong kind, which kind was right (optional), for its next triage; then Cancel
 * and Save grade. Answering the part an error asked for clears that error. */
function inboxGradeForm(r, grading) {
  const id = `inbox-${r.id}`;
  const t = r.triage;
  const kindWords = t.kind ?? INBOX_VERDICTS[t.verdict] ?? t.verdict;
  const error = el("p", { class: "form-error", id: `${id}-grade-error`, role: "alert", text: grading.error });
  const select = el("select", { id: `${id}-right-kind`, "data-inbox-focus": "right-kind", "aria-describedby": `${id}-right-kind-hint`, disabled: grading.busy },
    el("option", { value: "", text: "Don't say" }),
    ...inboxRightKinds(t).map(([kind, words]) => el("option", { value: kind, text: words, selected: grading.rightKind === kind })));
  select.addEventListener("change", () => {
    grading.rightKind = select.value;
  });
  const kindsError = inboxState.info?.kinds_error;
  const rightKind = el("div", { class: "field", hidden: grading.kind !== false },
    el("label", { for: select.id, text: "The right kind" }),
    select,
    el("p", { class: "muted small", id: `${id}-right-kind-hint`, text: "Triage uses it when it triages this request again." }),
    kindsError ? el("p", { class: "small warn-text", "data-kinds-error": "" },
      ...wholeWords(inboxSentence(`Your handlers' kinds couldn't be read, so only the verdicts are offered: ${kindsError}`))) : null);
  const choice = (part, legend) => el("fieldset", { class: "field" },
    el("legend", {}, ...wholeWords(legend)),
    el("div", { class: "inbox-grade-choices" }, ...[[true, "Right"], [false, "Wrong"]].map(([right, text]) => {
      const input = el("input", {
        type: "radio", name: `${id}-${part}`, id: `${id}-${part}-${right ? "right" : "wrong"}`,
        "data-inbox-focus": `${part}-${right ? "right" : "wrong"}`, checked: grading[part] === right,
        disabled: grading.busy,
      });
      input.addEventListener("change", () => {
        if (!input.checked) return;
        grading[part] = right;
        if (part === "kind") rightKind.hidden = !(right === false);
        if (grading.missing === part) {
          grading.missing = null;
          grading.error = "";
          error.textContent = "";
        }
      });
      return el("label", { class: "check", for: input.id }, input, el("span", { text }));
    })));
  const save = inboxHold(el("button", { type: "submit", class: "btn small primary", "data-icon": "save", "data-inbox-focus": "grade-save" },
    grading.busy ? "Saving…" : "Save grade"), grading.busy, true);
  const form = el("form", { class: "inbox-grade", id: `${id}-grade`, novalidate: true, "aria-label": `Grade the triage of: ${r.headline || "No subject"}` },
    choice("kind", `Its kind: ${kindWords}`),
    rightKind,
    choice("repo", `Its repository: ${t.repo ?? "none named"}`),
    error,
    el("div", { class: "form-actions" },
      inboxHold(el("button", {
        type: "button", class: "btn small", "data-inbox-focus": "grade-cancel",
        onclick: () => {
          inboxState.grading.delete(r.id);
          renderInbox();
          $(`#inbox-panel [data-request="${r.id}"] [data-inbox-focus="grade"]`)?.focus();
        },
      }, "Cancel"), grading.busy),
      save));
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxGrade(r);
  });
  return form;
}

/** Saves request `r`'s grade from its form: both parts must be chosen. Its button says
 * "Saving…" meanwhile; a refusal shows in the form in the agent's words, keeping the choices. */
async function inboxGrade(r) {
  const grading = inboxState.grading.get(r.id);
  if (!grading || grading.busy) return;
  const missing = grading.kind === null ? "kind" : grading.repo === null ? "repo" : null;
  if (missing) {
    grading.missing = missing;
    grading.error = missing === "kind" ? "Say whether its kind was right." : "Say whether its repository was right.";
    renderInbox();
    $(`#inbox-${r.id}-${missing}-right`)?.focus();
    return;
  }
  grading.busy = true;
  grading.error = "";
  grading.missing = null;
  renderInbox();
  try {
    const body = { kind_right: grading.kind, repo_right: grading.repo };
    if (grading.kind === false && grading.rightKind) body.right_kind = grading.rightKind;
    const answer = await api(`/api/inbox/requests/${encodeURIComponent(r.id)}/grade`, {
      method: "POST", body: JSON.stringify(body),
    });
    inboxKeep(answer);
    inboxState.grading.delete(r.id);
    renderInbox();
    $(`#inbox-panel [data-request="${r.id}"] [data-inbox-focus="grade"]`)?.focus();
  } catch (err) {
    grading.busy = false;
    grading.error = err.message;
    renderInbox();
  }
}

// ---------- what the handlers did with each request (#2188) ----------

/** Each action a handler takes: its name on a card, the button that signs off its change and
 * what that says while the change is made, its icon, and what undoing it does, where its host
 * lets it be undone. */
const INBOX_ACTIONS = {
  reply: {
    name: "Reply in Teams", sign: "Post the reply", doing: "Posting…", icon: "send",
    undo: "It deletes the reply from the Teams thread.",
  },
  "reply-mail": { name: "Reply to the mail", sign: "Send the reply", doing: "Sending…", icon: "send", undo: "" },
  comment: { name: "Comment", sign: "Post the comment", doing: "Posting…", icon: "chat", undo: "It deletes the comment." },
  review: {
    name: "Review", sign: "Post the review", doing: "Posting…", icon: "pull-request",
    undo: "It deletes its comment from the pull request on Azure Repos.",
  },
  approve: {
    name: "Approve", sign: "Approve", doing: "Approving…", icon: "approve",
    undo: "It withdraws the approval: it dismisses the review on GitHub, or resets your vote and deletes its comment on Azure Repos.",
  },
  plan: { name: "Plan", sign: "Start the plan", doing: "Starting…", icon: "run", undo: "" },
  file: {
    name: "File an issue or work item", sign: "File it", doing: "Filing…", icon: "issue",
    undo: "It closes the issue as not planned on GitHub, or deletes the work item to its project's recycle bin.",
  },
};

/** Action `name`'s entry in INBOX_ACTIONS, or null for one it doesn't list (#2624): a name a
 * handler wrote, such as "constructor", never reaches anything but the table's own entries, so
 * the button that signs off a change is always one of them or the plain "Sign it off". */
function inboxAction(name) {
  return typeof name === "string" && Object.hasOwn(INBOX_ACTIONS, name) ? INBOX_ACTIONS[name] : null;
}

/** How a run ended, in words. */
const INBOX_OUTCOMES = {
  proposed: "it proposed what it would do",
  nothing: "it proposed nothing it may do",
  refused: "Proofkin's rules declined it, so no model was asked",
  failed: "its model's answer wasn't what Proofkin asked for",
};

/** Where a follow stands, with its chip's status (ui/app/12-status.js) and its own words:
 * between its looks it waits for others; one that ran out of time timed out, and one out of
 * runs is the owner's again. */
const INBOX_FOLLOW_STATES = {
  following: { text: "Following", chip: "waiting" },
  done: { text: "Done", chip: "done" },
  "timed-out": { text: "Handed to you: out of time", chip: "timed_out" },
  "runs-spent": { text: "Handed to you: out of runs", chip: "needs_you" },
  stopped: { text: "Stopped", chip: "cancelled" },
};

/** What became of a proposal by its policy, with its chip's status and its own words; a
 * practice draft, a change that waits for the owner and one whose outcome isn't known need
 * them. */
const INBOX_PROPOSAL_STATES = {
  off: { text: "Off", chip: "skipped" },
  practice: { text: "Waits for your grade", chip: "needs_you" },
  graded: { text: "Graded", chip: "done" },
  asking: { text: "Waits for your sign-off", chip: "needs_you" },
  declined: { text: "Declined", chip: "cancelled" },
  making: { text: "Being made", chip: "running" },
  done: { text: "Done", chip: "done" },
  failed: { text: "Failed", chip: "failed" },
  uncertain: { text: "Outcome unknown", chip: "needs_you" },
  undoing: { text: "Being undone", chip: "running" },
  undone: { text: "Undone", chip: "cancelled" },
  proposed: { text: "Not acted on", chip: "waiting" },
};

/** A grade of a practice draft, in words, with what its choice says in the grade form. */
const INBOX_DRAFT_GRADES = {
  good: ["good", "Good: right as it was"],
  "small-edits": ["small edits", "Small edits: right once I edit it"],
  wrong: ["wrong", "Wrong: it shouldn't have done this"],
};

/** The most hours a follow lasts from when it started: 14 days. */
const INBOX_FOLLOW_MAX_HOURS = 14 * 24;

/** Where a follow's card is drawn: under its request in the Inbox panel, or on its handler's
 * card in Settings › Inbox › Inbox actions; each with the prefix of its keys and ids, the
 * element its controls are found in, and what draws it again. */
const INBOX_FOLLOW_VIEWS = {
  panel: { prefix: "f", root: "#inbox-panel", render: () => renderInbox() },
  settings: { prefix: "hf", root: "#inbox-handlers", render: () => renderInboxHandlers() },
};

/** The route of the answer `answer` to proposal `n` (from 1) of the run `run`. */
function inboxProposalPath(run, n, answer) {
  return `/api/inbox/runs/${encodeURIComponent(run)}/proposals/${n}/${answer}`;
}

/** `text` as a sentence: its first letter a capital and a stop at its end. */
function inboxSentence(text) {
  const said = String(text ?? "").trim();
  if (!said) return "";
  const capital = said.charAt(0).toLocaleUpperCase() + said.slice(1);
  return /[.!?…]$/.test(capital) ? capital : `${capital}.`;
}

/** `text` as a whole number, at least 0: empty is 0; null when it isn't one. */
function inboxWhole(text) {
  const typed = String(text ?? "").trim();
  if (!typed) return 0;
  return /^\d+$/.test(typed) ? Number(typed) : null;
}

/** Moves focus to the control `key` (its data-inbox-focus) of the panel, or of the view `view`
 * (see INBOX_FOLLOW_VIEWS), if it is there. */
function inboxFocus(key, view = "panel") {
  document.querySelector(`${INBOX_FOLLOW_VIEWS[view].root} [data-inbox-focus="${key}"]`)?.focus();
}

/** Keeps `run` as the agent answered with it, in place of the one the page had. */
function inboxKeepRun(run) {
  if (!run) return;
  const at = inboxState.runs.findIndex((x) => x.id === run.id);
  if (at >= 0) inboxState.runs[at] = run;
  else inboxState.runs.unshift(run);
  inboxState.shown = inboxShown();
}

/** Keeps `follow` as the agent answered with it, in place of the one the page had. */
function inboxKeepFollow(follow) {
  if (!follow) return;
  const at = inboxState.follows.findIndex((x) => x.id === follow.id);
  if (at >= 0) inboxState.follows[at] = follow;
  else inboxState.follows.unshift(follow);
  inboxState.shown = inboxShown();
}

/** Reads the runs again after an answer the agent refused: its change may have changed, or been
 * answered in another tab. */
async function inboxReloadRuns() {
  try {
    const answer = await api("/api/inbox/runs");
    inboxState.runs = answer.runs ?? [];
    inboxState.runsRead = true;
    inboxState.handledError = "";
  } catch (err) {
    inboxState.handledError = `What your handlers did can't be read: ${err.message}`;
  }
  inboxState.shown = inboxShown();
}

/** What request `r`'s handlers did with it: its follows, then their runs, newest first; nothing
 * when they did nothing. */
function inboxHandled(r) {
  const follows = inboxState.follows.filter((f) => f.request === r.id);
  const runs = inboxState.runs.filter((run) => run.request === r.id);
  if (!follows.length && !runs.length) return null;
  return el("div", { class: "inbox-handled" },
    el("p", { class: "inbox-handled-h", text: "What your handlers did" }),
    follows.length ? el("ul", { class: "inbox-follows" }, ...follows.map((f) => inboxFollowNode(f))) : null,
    runs.length ? el("ol", { class: "inbox-runs" }, ...runs.map(inboxRunNode)) : null);
}

/** When follow `f`, which follows still, looks next, and when it last looked: it listens to
 * its pull request's events, waits for its budget or its run, or looks at a time. */
function inboxFollowWhen(f) {
  const parts = [];
  if (f.listening?.on) parts.push("listens to its events");
  else if (f.paused && f.paused * 1000 > Date.now()) parts.push(`waits until ${stamp(f.paused * 1000)}`);
  else if (f.woken || !f.next_ms) parts.push("looks at its next chance");
  else parts.push(`looks next ${stamp(f.next_ms)}`);
  if (f.looked_ms) parts.push(`last looked ${stamp(f.looked_ms)}`);
  return parts;
}

/** Follow `f`'s card, in the panel or on its handler's card (`view`, see INBOX_FOLLOW_VIEWS):
 * what its handler follows and until when, where it stands, its runs and looks, its next look
 * and its deadline (or when it ended), why it ended or waits and what showed it was done; then
 * Extend… and Stop while it follows. */
function inboxFollowNode(f, view = "panel") {
  const key = `${INBOX_FOLLOW_VIEWS[view].prefix}-${f.id}`;
  const id = `inbox-${key}`;
  const busy = inboxState.answering.get(key);
  const following = f.status === "following";
  const open = inboxState.answerForms.get(key);
  const form = following && open?.kind === "extend" ? open : null;
  const look = INBOX_FOLLOW_STATES[f.status] ?? { text: f.status, chip: "waiting" };
  const when = following ? [...inboxFollowWhen(f), `stops by ${stamp(f.deadline_ms)}`]
    : f.ended_ms ? [`ended ${stamp(f.ended_ms)}`] : [];
  const meta = [
    `${f.runs} of ${f.max_runs} ${f.max_runs === 1 ? "run" : "runs"}`,
    `${f.looks} ${f.looks === 1 ? "look" : "looks"}`,
    ...when,
  ].join(" · ");
  const failed = f.failures ? `${f.failures === 1 ? "Its last look" : `Its last ${f.failures} looks`} failed: ${f.missed ?? ""}` : "";
  const listens = following ? f.looks_instead ?? "" : "";
  // On its handler's card, the handler goes without saying.
  const what = view === "panel" ? `${f.handler} follows ${f.what} until ${f.until_shown}` : `${inboxCapital(f.what)}, until ${f.until_shown}`;
  const button = (name, text, attrs) => inboxHold(el("button", {
    type: "button", class: "btn small", "data-inbox-focus": `${key}-${name}`, "data-inbox-fallback": `${key}-what`,
    "aria-describedby": `${id}-what`, ...attrs,
  }, text), Boolean(busy), busy === "stop" && name === "stop");
  return el("li", { class: "inbox-follow", "data-follow": f.id, "data-state": f.status },
    el("div", { class: "inbox-follow-top" },
      el("span", { class: "inbox-follow-what", id: `${id}-what`, tabindex: "-1", "data-inbox-focus": `${key}-what` },
        ...wholeWords(what)),
      ...inboxStatusParts(look.chip, look.text)),
    el("p", { class: "task-meta" }, ...wholeWords(meta)),
    f.why ? el("p", { class: "muted small" }, ...wholeWords(inboxSentence(f.why))) : null,
    f.evidence ? el("p", { class: "muted small" }, ...wholeWords(inboxSentence(`What showed it: ${f.evidence}`))) : null,
    failed && following ? el("p", { class: "small warn-text" }, ...wholeWords(inboxSentence(failed))) : null,
    listens ? el("p", { class: "muted small" }, ...wholeWords(inboxSentence(listens))) : null,
    form ? inboxExtendForm(f, form, view) : null,
    el("p", { class: "form-error", id: `${id}-error`, role: "alert", text: inboxState.answerErrors.get(key) ?? "" }),
    following ? el("div", { class: "inbox-answer-buttons" },
      button("extend", "Extend…", {
        "aria-expanded": form ? "true" : "false", "aria-controls": `${id}-extend`, title: "Give it more time or more runs",
        onclick: () => inboxToggleExtend(f, view),
      }),
      button("stop", busy === "stop" ? "Stopping…" : "Stop", { "data-icon": "stop", onclick: () => inboxStopFollow(f, view) })) : null);
}

/** Opens follow `f`'s Extend… form in `view`, or closes it. */
function inboxToggleExtend(f, view = "panel") {
  const key = `${INBOX_FOLLOW_VIEWS[view].prefix}-${f.id}`;
  if (inboxState.answerForms.get(key)?.kind === "extend") {
    inboxCloseForm(key, `${key}-extend`, view);
    return;
  }
  inboxState.answerForms.set(key, { kind: "extend", hours: "", runs: "", busy: false, error: "" });
  inboxState.answerErrors.delete(key);
  INBOX_FOLLOW_VIEWS[view].render();
  inboxFocus(`${key}-hours`, view);
}

/** Closes the form open under the proposal or follow `key`, unless it saves, and moves focus to
 * the control `back` of the panel, or of the view `view`. */
function inboxCloseForm(key, back, view = "panel") {
  if (inboxState.answerForms.get(key)?.busy) return;
  inboxState.answerForms.delete(key);
  INBOX_FOLLOW_VIEWS[view].render();
  inboxFocus(back, view);
}

/** Escape in the form open under the proposal or follow `key` closes it, focus going to `back`
 * of the panel, or of the view `view`. */
function inboxFormKeys(e, key, back, view = "panel") {
  if (e.key !== "Escape" || inboxState.answerForms.get(key)?.busy) return;
  e.preventDefault();
  e.stopPropagation();
  inboxCloseForm(key, back, view);
}

/** The most runs a follow makes, as the agent bounds them. */
const INBOX_FOLLOW_MAX_RUNS = 100;

/** How much more follow `f` may be extended by: whole hours until 14 days after it started, and
 * runs until INBOX_FOLLOW_MAX_RUNS. */
function inboxFollowRoom(f) {
  const latest = f.started_ms + INBOX_FOLLOW_MAX_HOURS * 3600 * 1000;
  return {
    latest,
    hours: Math.max(0, Math.floor((latest - f.deadline_ms) / (3600 * 1000))),
    runs: Math.max(0, INBOX_FOLLOW_MAX_RUNS - f.max_runs),
  };
}

/** What is wrong with the hours and runs `form` gives to extend follow `f` by: the field and
 * why, or null. `typing`, it waits for a value before it asks for one. */
function inboxExtendWrong(f, form, typing = false) {
  const hours = inboxWhole(form.hours);
  const runs = inboxWhole(form.runs);
  const room = inboxFollowRoom(f);
  if (hours === null || runs === null) return { field: hours === null ? "hours" : "runs", error: "Give whole numbers of hours and runs." };
  if (hours > room.hours) return { field: "hours", error: `It can have ${room.hours} more hours at most.` };
  if (runs > room.runs) return { field: "runs", error: `It can have ${room.runs} more runs at most.` };
  if (!hours && !runs && !typing) return { field: "hours", error: "Give the hours or the runs to add." };
  return null;
}

/** Follow `f`'s Extend… form in `view`: more hours and more runs, each with its bound, then
 * Cancel and Extend. A number out of its bound is said as it is typed. */
function inboxExtendForm(f, form, view = "panel") {
  const key = `${INBOX_FOLLOW_VIEWS[view].prefix}-${f.id}`;
  const id = `inbox-${key}`;
  const room = inboxFollowRoom(f);
  const error = el("p", { class: "form-error", id: `${id}-extend-error`, role: "alert", text: form.error });
  const inputs = {};
  const number = (name, label, hint) => {
    const input = el("input", {
      type: "number", min: "0", max: String(room[name]), step: "1", inputmode: "numeric", id: `${id}-${name}`, value: form[name],
      "data-inbox-focus": `${key}-${name}`, disabled: form.busy, "aria-describedby": `${id}-${name}-hint ${id}-extend-error`,
    });
    inputs[name] = input;
    input.addEventListener("input", () => {
      form[name] = input.value;
      const wrong = inboxExtendWrong(f, form, true);
      form.error = wrong?.error ?? "";
      error.textContent = form.error;
      for (const [other, node] of Object.entries(inputs)) {
        if (wrong?.field === other) node.setAttribute("aria-invalid", "true");
        else node.removeAttribute("aria-invalid");
      }
    });
    return el("div", { class: "field" },
      el("label", { for: input.id, text: label }),
      input,
      el("span", { class: "muted small", id: `${id}-${name}-hint`, text: hint }));
  };
  const back = { "data-inbox-fallback": `${key}-extend` };
  const node = el("form", { class: "inbox-answer-form", id: `${id}-extend`, novalidate: true, "aria-label": `Extend the follow of ${f.what}` },
    el("div", { class: "form-grid" },
      number("hours", "More hours", `At most ${room.hours}: never past ${stamp(room.latest)}, 14 days after it started.`),
      number("runs", "More runs", `At most ${room.runs}: it has ${f.max_runs}, and a follow runs ${INBOX_FOLLOW_MAX_RUNS} times at most.`)),
    error,
    el("div", { class: "form-actions" },
      inboxHold(el("button", { type: "button", class: "btn small", "data-inbox-focus": `${key}-extend-cancel`, ...back, onclick: () => inboxCloseForm(key, `${key}-extend`, view) }, "Cancel"), form.busy),
      inboxHold(el("button", { type: "submit", class: "btn small primary", "data-inbox-focus": `${key}-extend-save`, ...back }, form.busy ? "Extending…" : "Extend"), form.busy, true)));
  node.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxExtend(f, view);
  });
  node.addEventListener("keydown", (e) => inboxFormKeys(e, key, `${key}-extend`, view));
  return node;
}

/** Draws the follows again where they show: under their requests in the panel, and on their
 * handlers' cards. */
function renderInboxFollows() {
  renderInbox();
  renderInboxHandlers();
}

/** Extends follow `f`, from `view`, by the hours and runs its form asks for: whole numbers, not
 * both none. Extend says "Extending…" meanwhile; a refusal shows in the form in the agent's
 * words, keeping what was typed. */
async function inboxExtend(f, view = "panel") {
  const key = `${INBOX_FOLLOW_VIEWS[view].prefix}-${f.id}`;
  const render = INBOX_FOLLOW_VIEWS[view].render;
  const form = inboxState.answerForms.get(key);
  if (!form || form.busy) return;
  const wrong = inboxExtendWrong(f, form);
  if (wrong) {
    form.error = wrong.error;
    render();
    inboxFocus(`${key}-${wrong.field}`, view);
    return;
  }
  const hours = inboxWhole(form.hours);
  const runs = inboxWhole(form.runs);
  const body = {};
  if (hours) body.hours = hours;
  if (runs) body.runs = runs;
  form.busy = true;
  form.error = "";
  render();
  try {
    const answer = await api(`/api/inbox/follows/${encodeURIComponent(f.id)}/extend`, { method: "POST", body: JSON.stringify(body) });
    inboxKeepFollow(answer.follow);
    inboxState.answerForms.delete(key);
    renderInboxFollows();
    inboxFocus(`${key}-extend`, view);
    toast(`Extended the follow of ${f.what}`);
  } catch (err) {
    form.busy = false;
    form.error = err.message;
    render();
    inboxFocus(`${key}-${err.body?.field === "runs" ? "runs" : "hours"}`, view);
  }
}

/** Stops follow `f`, from `view`, once the owner confirms: it looks no more. Stop says
 * "Stopping…" meanwhile; a refusal shows on its card, in the agent's words. Stopped, it shows
 * so under its request; its handler's card, which lists what it follows now, drops it, and
 * focus goes to what it still follows, or else to the handler. */
async function inboxStopFollow(f, view = "panel") {
  const key = `${INBOX_FOLLOW_VIEWS[view].prefix}-${f.id}`;
  const root = INBOX_FOLLOW_VIEWS[view].root;
  if (inboxState.answering.has(key)) return;
  const ok = await confirmDialog({
    title: `Stop following ${f.what}?`,
    body: "It looks no more, and the request stays as it is. Its handler still runs on the request's next triage, which may follow it again.",
    confirm: "Stop following request",
    danger: true,
    irreversible: true,
    focusFallback: () => document.querySelector(`${root} [data-inbox-focus="${key}-stop"]`) ?? $(view === "panel" ? "#inbox-h" : "#inbox-actions-h"),
  });
  if (!ok) return;
  inboxState.answering.set(key, "stop");
  inboxState.answerErrors.delete(key);
  INBOX_FOLLOW_VIEWS[view].render();
  let stopped = false;
  try {
    const answer = await api(`/api/inbox/follows/${encodeURIComponent(f.id)}/stop`, { method: "POST" });
    inboxKeepFollow(answer.follow);
    stopped = true;
  } catch (err) {
    inboxState.answerErrors.set(key, err.message);
  } finally {
    inboxState.answering.delete(key);
    renderInboxFollows();
  }
  if (view !== "settings") return;
  if (!stopped) {
    inboxFocus(`${key}-stop`, view);
    return;
  }
  toast(`Stopped following ${f.what}`);
  const card = document.querySelector(`#inbox-handlers [data-handler="${f.handler}"]`);
  (card?.querySelector(".inbox-handler-follows-h") ?? card?.querySelector(".inbox-handler-head h4"))?.focus();
}

/** Run `run`'s entry: its handler, when it ran (for its follow or on a triage) and how it
 * ended, its summary and why, what it dropped or left out, folded, then each proposal. */
function inboxRunNode(run) {
  const notes = [
    ...(run.dropped ?? []).map((note) => `Dropped: ${note}`),
    ...(run.left_out ?? []).map((note) => `Left out: ${note}`),
  ];
  const fold = `notes-${run.id}`;
  const calls = [
    run.model ? `by ${run.model}` : null,
    `${run.model_calls ?? 0} model ${run.model_calls === 1 ? "call" : "calls"}`,
    `${run.workiq_calls ?? 0} Work IQ ${run.workiq_calls === 1 ? "call" : "calls"}`,
  ].filter(Boolean).join(" · ");
  let notesNode = null;
  if (notes.length) {
    notesNode = el("details", { class: "inbox-run-notes", open: inboxState.folds.has(fold) },
      el("summary", { text: `What it dropped or left out (${notes.length})` }),
      el("ul", {}, ...notes.map((note) => el("li", {}, ...wholeWords(note)))));
    notesNode.addEventListener("toggle", () => {
      if (notesNode.open) inboxState.folds.add(fold);
      else inboxState.folds.delete(fold);
    });
  }
  return el("li", { class: "inbox-run", "data-run": run.id },
    el("p", { class: "small" },
      el("strong", {}, ...wholeWords(run.handler)),
      ...wholeWords(` ${run.follow ? "ran again for its follow" : "ran"} ${stamp(run.at_ms)}: ${INBOX_OUTCOMES[run.outcome] ?? run.outcome}.`)),
    run.summary ? el("p", { class: "small" }, ...wholeWords(inboxSentence(run.summary))) : null,
    run.why ? el("p", { class: "muted small" }, ...wholeWords(`Why: ${inboxSentence(run.why)}`)) : null,
    el("p", { class: "task-meta" }, ...wholeWords(calls)),
    notesNode,
    run.proposals?.length ? el("ul", { class: "inbox-proposals" }, ...run.proposals.map((p, at) => inboxProposalNode(run, p, at + 1))) : null);
}

/** Where proposal `p` stands, by what Proofkin did with it (`acted`). */
function inboxProposalState(acted) {
  if (!acted) return "proposed";
  return acted.status === "practice" && acted.graded ? "graded" : acted.status;
}

/** The policy proposal `p` went by, and why, in a line. */
function inboxPolicyWords(p, acted) {
  if (!acted) return `Policy ${p.policy}: Proofkin hasn't acted on it, as it can't take its action yet.`;
  const policy = acted.policy === p.policy ? `Policy ${acted.policy}` : `Policy ${acted.policy}, not its own ${p.policy}`;
  return acted.why ? `${policy}: ${acted.why}` : `${policy}.`;
}

/** What a proposal's card says of how it stands, focusable so focus has somewhere to go once its
 * buttons go: the grade of a practice draft, what a sign-off does, or how it ended, with a link
 * to what it made and, when it can't be undone, why; one that failed, the safe next step, as it
 * is never tried again (by whether `run`'s handler runs on the request again). */
function inboxProposalSaid(run, p, acted, key) {
  if (!acted) return null;
  const said = (...parts) => el("p", { class: "small inbox-proposal-said", tabindex: "-1", "data-inbox-focus": `${key}-said` }, ...parts);
  const ended = acted.ended;
  switch (acted.status) {
    case "practice": {
      const graded = acted.graded;
      if (!graded) return said("A practice draft: nothing was made. Your grade tells how this handler would do.");
      const notes = [`Your grade: ${INBOX_DRAFT_GRADES[graded.grade]?.[0] ?? graded.grade}, ${stamp(graded.at * 1000)}`];
      if (graded.text) notes.push(`as you edited it: ${graded.text}`);
      if (graded.note) notes.push(`your note: ${graded.note}`);
      return said(...wholeWords(inboxSentence(notes.join("; "))));
    }
    case "asking":
      if (acted.practice) return said("Its handler practices now, so nothing of it is sent: take the handler live to sign it off.");
      return said("Nothing is made until you sign it off: then exactly this change is made, once.");
    case "making":
      return said("Being made, once: nothing makes it again.");
    case "undoing":
      return said("Being undone.");
    case "undone":
      return said(...wholeWords(inboxSentence(acted.undone?.text || "Undone: it is never made again")));
    case "done": {
      const link = /^https:\/\//i.test(ended?.link ?? "") ? ended.link : null;
      const why = acted.undo && !acted.undo.can ? acted.undo.why : "";
      return [
        said(...wholeWords(inboxSentence(ended?.text || "Done")),
          link ? [" ", externalLink(link, "Open", "Open what it made")] : null),
        acted.undone ? el("p", { class: "small warn-text" }, ...wholeWords(inboxSentence(acted.undone.text))) : null,
        why ? el("p", { class: "muted small" }, ...wholeWords(inboxSentence(`It can't be undone: ${why}`))) : null,
      ];
    }
    case "off":
      return said(...wholeWords(inboxSentence(acted.why || "Its action was off, so nothing happened")));
    case "failed": {
      // Tried once, it is never tried again, so it offers no Retry: the safe next step instead.
      const next = run.again
        ? "Proofkin never tries it again: its handler runs on the request again, and anything it proposes then waits here for you"
        : "Proofkin never tries it again, so nothing retries it: if it is still wanted, check where it acts, then make it yourself there";
      return [
        said(...wholeWords(inboxSentence(ended?.text || "Not made"))),
        el("p", { class: "muted small", "data-inbox-next": "" }, ...wholeWords(inboxSentence(next))),
      ];
    }
    default:
      return said(...wholeWords(inboxSentence(ended?.text || acted.why || "")));
  }
}

/** The trust labels of proposal `acted`'s card (#2623), each words and an icon in an element of
 * its own: on a draft, whether its handler practices, so nothing of it is sent, or is live, so
 * its sign-off posts as the account named; that it is a draft, nothing sent yet, and who gets
 * it; and the AI label its post carries. On a change made, who posted it for the owner, when.
 * None for a proposal not acted on, or one that ended otherwise. */
function inboxProposalLabels(acted) {
  if (!acted) return null;
  const label = acted.change?.at?.label;
  if (acted.status === "done") {
    return label ? trustLabel("ai", [...wholeWords(`Posted by ${label} for you, `), stamp((acted.ended?.at ?? acted.at) * 1000)]) : null;
  }
  if (!["practice", "asking"].includes(acted.status)) return null;
  const bound = acted.bound;
  const audience = bound?.kind === "send" && bound.audience?.length ? `for ${bound.audience.join(", ")}` : `to ${acted.change?.target ?? ""}`;
  let mode;
  if (acted.status === "practice" || acted.practice) mode = trustLabel("practice", "PRACTICE – nothing is sent");
  else mode = trustLabel("live", wholeWords(acted.posts_as ? `LIVE – posts as ${acted.posts_as}` : "LIVE – posts for real once you sign it off"));
  return [
    mode,
    trustLabel("draft", wholeWords(`Draft – nothing sent · ${audience}`)),
    label ? trustLabel("ai", wholeWords(`AI draft: it posts with the label ${label}`)) : null,
  ];
}

/** Exactly the change a proposal's action drafted, folded: what it acts on, where exactly, its
 * title and text, and the SHA-256 a sign-off names. */
function inboxExactChange(key, change, digest) {
  const at = change.at && typeof change.at === "object"
    ? Object.entries(change.at).map(([name, value]) => `${name}: ${typeof value === "string" ? value : JSON.stringify(value)}`) : [];
  const text = [
    `${change.action} on ${change.target}${change.repo ? `, in ${change.repo}` : ""}`,
    ...at,
    change.title ? `title: ${change.title}` : null,
    "",
    change.text,
    "",
    `SHA-256 of the change: ${digest ?? ""}`,
  ].filter((line) => line !== null).join("\n");
  const fold = `exact-${key}`;
  const details = el("details", { class: "inbox-proposal-exact", open: inboxState.folds.has(fold) },
    el("summary", {}, "Exact change"),
    // Focusable, so that a long change scrolls from the keyboard too. A model drafted it from
    // what other people wrote: each hidden character shows as a marker (#2624).
    el("pre", { tabindex: "0" }, mdShow(text, { untrusted: true })));
  details.addEventListener("toggle", () => {
    if (details.open) inboxState.folds.add(fold);
    else inboxState.folds.delete(fold);
  });
  return details;
}

/** Proposal `p`'s card, number `n` of run `run`: its action and where it stands; what it acts
 * on and in which repository; the policy it went by and why; its title and text (the change its
 * action drafted, where it drafted one); what that came to; what a reply's draft read (#2826);
 * its exact change; the grade, edit or Context form open under it; its error; and its buttons. */
function inboxProposalNode(run, p, n) {
  const key = `${run.id}-${n}`;
  const id = `inbox-p-${key}`;
  const acted = p.acted ?? null;
  const state = inboxProposalState(acted);
  const look = INBOX_PROPOSAL_STATES[state] ?? { text: state, chip: "waiting" };
  const open = inboxState.answerForms.get(key);
  const form = (open?.kind === "grade" && acted?.status === "practice") || (open?.kind === "edit" && acted?.status === "asking")
    || (open?.kind === "context" && inboxContextChoosable(run, p)) ? open : null;
  const change = acted?.change ?? null;
  const title = change ? change.title : p.title;
  const text = change ? change.text : p.text;
  return el("li", { class: "inbox-proposal", "data-proposal": key, "data-state": state },
    el("div", { class: "inbox-proposal-top" },
      el("span", { class: "inbox-proposal-title", id: `${id}-h` }, ...wholeWords(inboxAction(p.action)?.name ?? p.action)),
      ...inboxStatusParts(look.chip, look.text)),
    el("p", { class: "inbox-proposal-target" }, ...wholeWords([inboxCapital(p.target), p.repo ? `in ${p.repo}` : null].filter(Boolean).join(" · "))),
    el("p", { class: "muted small" }, ...wholeWords(inboxPolicyWords(p, acted))),
    inboxProposalLabels(acted),
    form?.kind === "edit" ? null : el("div", { class: "inbox-proposal-change" },
      title ? el("p", { class: "inbox-proposal-change-title" }, el("span", { class: "muted", text: "Title: " }), ...wholeWords(title)) : null,
      // Focusable, so that a long text scrolls from the keyboard too. Drafted from what other
      // people wrote: each hidden character shows as a marker (#2624).
      el("pre", { class: "inbox-proposal-text", tabindex: "0" }, mdShow(text ?? "", { untrusted: true }))),
    inboxProposalSaid(run, p, acted, key),
    acted?.status === "asking" && !acted.practice ? approvalBound(acted.bound, { id: `${id}-bound` }) : null,
    inboxStandingOffer(run, p, n),
    p.context?.line ? el("p", { class: "muted small inbox-proposal-used", id: `${id}-used` }, ...wholeWords(p.context.line)) : null,
    change && !form ? inboxExactChange(key, change, acted.digest) : null,
    form?.kind === "grade" ? inboxDraftGradeForm(run, p, n, form) : null,
    form?.kind === "edit" ? inboxEditForm(run, p, n, form) : null,
    form?.kind === "context" ? inboxContextForm(run, p, n, form) : null,
    el("p", { class: "form-error", id: `${id}-error`, role: "alert", text: inboxState.answerErrors.get(key) ?? "" }),
    inboxRetryButton(run, p, n),
    inboxProposalButtons(run, p, n, form));
}

/** Proposal `p`'s buttons, by where it stands: Grade… on a practice draft; Edit…, Decline and
 * the button that signs off exactly the change shown on one that waits for the owner's sign-off,
 * named for what it does (Post the reply, Approve, …); Undo on a change made whose host lets it
 * be undone; and Context… on a reply's draft not yet made (#2826). */
function inboxProposalButtons(run, p, n, form) {
  const key = `${run.id}-${n}`;
  const id = `inbox-p-${key}`;
  const busy = inboxState.answering.get(key);
  const busyName = { "sign-off": "sign", decline: "decline", undo: "undo" }[busy] ?? null;
  const acted = p.acted ?? null;
  const button = (name, text, attrs) => inboxHold(el("button", {
    type: "button", class: "btn small", "data-inbox-focus": `${key}-${name}`, "data-inbox-fallback": `${key}-said`,
    "aria-describedby": `${id}-h`, ...attrs,
  }, text), Boolean(busy), busyName === name);
  const buttons = [];
  if (acted?.status === "practice") {
    buttons.push(button("grade", "Grade…", {
      "aria-expanded": form?.kind === "grade" ? "true" : "false", "aria-controls": `${id}-grade`,
      title: "Say whether its draft was good, right once edited, or wrong", onclick: () => inboxToggleDraftGrade(run, p, n),
    }));
  }
  if (acted?.status === "asking") {
    const verb = inboxAction(p.action) ?? { sign: "Sign it off", doing: "Making…", icon: "approve" };
    buttons.push(
      button("edit", "Edit…", {
        "data-icon": "edit", "aria-expanded": form?.kind === "edit" ? "true" : "false", "aria-controls": `${id}-edit`,
        onclick: () => inboxToggleEdit(run, p, n),
      }),
      button("decline", busy === "decline" ? "Declining…" : "Decline", { "data-icon": "reject", onclick: () => inboxDecline(run, p, n) }),
      button("sign", busy === "sign-off" ? verb.doing : verb.sign, {
        class: "btn small primary inbox-sign-off", "data-icon": verb.icon, disabled: Boolean(form) || !acted.digest || Boolean(acted.practice),
        "aria-describedby": acted.bound && !acted.practice ? `${id}-h ${id}-bound` : `${id}-h`,
        title: "Signs off exactly the change shown, and makes it, once", onclick: () => inboxSignOff(run, p, n),
      }));
  }
  if (acted?.status === "done" && acted.undo?.can) {
    buttons.push(button("undo", busy === "undo" ? "Undoing…" : "Undo", { onclick: () => inboxUndo(run, p, n) }));
  }
  if (inboxContextChoosable(run, p)) {
    buttons.push(button("context", "Context…", {
      "aria-expanded": form?.kind === "context" ? "true" : "false", "aria-controls": `${id}-context`,
      "aria-describedby": p.context?.line ? `${id}-h ${id}-used` : `${id}-h`,
      onclick: () => inboxToggleContext(run, p, n),
    }));
  }
  return buttons.length ? el("div", { class: "inbox-answer-buttons" }, ...buttons) : null;
}

/** Whether a Context choice may be made for proposal `p` of run `run` (#2826): a reply's draft
 * that read what is around it, not yet made, of a request still listed. */
function inboxContextChoosable(run, p) {
  const acted = p.acted ?? null;
  return Boolean(p.context?.sources?.length) && (!acted || ["practice", "asking"].includes(acted.status))
    && Boolean(run.request) && inboxHeldRequests().some((r) => r.id === run.request);
}

/** Opens the Context form of proposal `p`, ticked as its request chose (else as its draft read),
 * or closes it. */
function inboxToggleContext(run, p, n) {
  const key = `${run.id}-${n}`;
  if (inboxState.answerForms.get(key)?.kind === "context") {
    inboxCloseForm(key, `${key}-context`);
    return;
  }
  const request = inboxHeldRequests().find((r) => r.id === run.request);
  inboxState.answerForms.set(key, { kind: "context", pick: draftContextPick(request?.context ?? p.context.choice), busy: false, error: "" });
  inboxState.answerErrors.delete(key);
  renderInbox();
  inboxFocus(`${key}-context-source-0`);
}

/** The Context form of proposal `p`: what its request's reply drafts read, each source a box,
 * then Cancel and Draft again. */
function inboxContextForm(run, p, n, form) {
  const key = `${run.id}-${n}`;
  const id = `inbox-p-${key}`;
  const back = { "data-inbox-fallback": `${key}-context` };
  const sources = draftContextSources(`${id}-context`, p.context.sources, form.pick, {
    disabled: form.busy, legend: "What its reply drafts read", described: `${id}-context-error`,
    boxAttrs: (at) => ({ "data-inbox-focus": `${key}-context-source-${at}`, ...back }),
  });
  const node = el("form", {
    class: "inbox-answer-form", id: `${id}-context`, novalidate: true,
    "aria-label": `What its reply drafts read: ${inboxAction(p.action)?.name ?? p.action}, ${p.target}`,
  },
  el("p", { class: "muted small", text: "Once saved, the request is triaged again, and its handlers draft its replies again with what you tick. Nothing is sent." }),
  sources,
  form.pick.leftOut.size ? el("p", { class: "muted small", text: "The messages you left out stay left out." }) : null,
  el("p", { class: "form-error", id: `${id}-context-error`, role: "alert", text: form.error }),
  el("div", { class: "form-actions" },
    inboxHold(el("button", { type: "button", class: "btn small", "data-inbox-focus": `${key}-context-cancel`, ...back, onclick: () => inboxCloseForm(key, `${key}-context`) }, "Cancel"), form.busy),
    inboxHold(el("button", { type: "submit", class: "btn small primary", "data-inbox-focus": `${key}-context-save`, ...back }, form.busy ? "Saving…" : "Draft again"), form.busy, true)));
  node.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxSaveContext(run, p, n);
  });
  node.addEventListener("keydown", (e) => inboxFormKeys(e, key, `${key}-context`));
  return node;
}

/** Saves the Context choice of proposal `p`'s request: the agent keeps it with the request and
 * triages it again, so its handlers draft again with it. Draft again says "Saving…" meanwhile;
 * a refusal shows in the form in the agent's words, keeping what was ticked. */
async function inboxSaveContext(run, p, n) {
  const key = `${run.id}-${n}`;
  const form = inboxState.answerForms.get(key);
  if (!form || form.kind !== "context" || form.busy) return;
  form.busy = true;
  form.error = "";
  renderInbox();
  try {
    const answer = await api(`/api/inbox/requests/${encodeURIComponent(run.request)}/context`, {
      method: "POST", body: JSON.stringify(draftContextChoice(form.pick, true)),
    });
    inboxKeep(answer);
    inboxState.answerForms.delete(key);
    renderInbox();
    toast("Saved what its replies read: its handlers draft them again");
    inboxFocus(`${key}-context`);
  } catch (err) {
    form.busy = false;
    form.error = err.message;
    renderInbox();
    inboxFocus(`${key}-context-source-0`);
  }
}

/** Opens the grade form of proposal `p`'s practice draft, with its grade if it has one, or
 * closes it. */
function inboxToggleDraftGrade(run, p, n) {
  const key = `${run.id}-${n}`;
  if (inboxState.answerForms.get(key)?.kind === "grade") {
    inboxCloseForm(key, `${key}-grade`);
    return;
  }
  const graded = p.acted?.graded;
  inboxState.answerForms.set(key, {
    kind: "grade", grade: graded?.grade ?? null, text: graded?.text ?? p.acted?.change?.text ?? p.text,
    note: graded?.note ?? "", busy: false, error: "",
  });
  inboxState.answerErrors.delete(key);
  renderInbox();
  inboxFocus(`${key}-grade-${graded?.grade ?? "good"}`);
}

/** The grade form of proposal `p`'s practice draft, as the stand-in grades what it would have
 * answered where it practices: good, small edits (with its text to edit) or wrong (with a
 * note), then Cancel and Save grade. */
function inboxDraftGradeForm(run, p, n, form) {
  const key = `${run.id}-${n}`;
  const id = `inbox-p-${key}`;
  const back = { "data-inbox-fallback": `${key}-grade` };
  const text = el("textarea", {
    id: `${id}-grade-text`, rows: "5", maxlength: String(p.action === "plan" ? 64000 : 4000), "data-inbox-focus": `${key}-grade-text`,
    disabled: form.busy, "aria-describedby": `${id}-grade-text-hint ${id}-grade-error`,
  });
  text.value = form.text;
  text.addEventListener("input", () => {
    form.text = text.value;
  });
  const note = el("textarea", {
    id: `${id}-grade-note`, rows: "3", maxlength: "1000", "data-inbox-focus": `${key}-grade-note`,
    disabled: form.busy, "aria-describedby": `${id}-grade-note-hint ${id}-grade-error`,
  });
  note.value = form.note;
  note.addEventListener("input", () => {
    form.note = note.value;
  });
  const textField = el("div", { class: "field", hidden: form.grade !== "small-edits" },
    el("label", { for: text.id, text: "The text as you edit it" }),
    text,
    el("span", { class: "muted small", id: `${id}-grade-text-hint`, text: "The grade keeps it. Nothing is made of it." }));
  const noteField = el("div", { class: "field", hidden: form.grade !== "wrong" },
    el("label", { for: note.id }, "Note ", el("span", { class: "muted", text: "(optional)" })),
    note,
    el("span", { class: "muted small", id: `${id}-grade-note-hint`, text: "What was wrong with it, at most 1000 characters." }));
  const choices = Object.entries(INBOX_DRAFT_GRADES).map(([value, [, words]]) => {
    const input = el("input", {
      type: "radio", name: `${id}-grade`, value, id: `${id}-grade-${value}`, "data-inbox-focus": `${key}-grade-${value}`,
      checked: form.grade === value, disabled: form.busy,
    });
    input.addEventListener("change", () => {
      if (!input.checked) return;
      form.grade = value;
      textField.hidden = value !== "small-edits";
      noteField.hidden = value !== "wrong";
    });
    return el("label", { class: "check", for: input.id }, input, el("span", { text: words }));
  });
  const node = el("form", {
    class: "inbox-answer-form", id: `${id}-grade`, novalidate: true,
    "aria-label": `Grade the practice draft: ${inboxAction(p.action)?.name ?? p.action}, ${p.target}`,
  },
  el("fieldset", { class: "field" }, el("legend", { text: "Its draft was" }), el("div", { class: "inbox-grade-choices" }, ...choices)),
  textField,
  noteField,
  el("p", { class: "form-error", id: `${id}-grade-error`, role: "alert", text: form.error }),
  el("div", { class: "form-actions" },
    inboxHold(el("button", { type: "button", class: "btn small", "data-inbox-focus": `${key}-grade-cancel`, ...back, onclick: () => inboxCloseForm(key, `${key}-grade`) }, "Cancel"), form.busy),
    inboxHold(el("button", { type: "submit", class: "btn small primary", "data-icon": "save", "data-inbox-focus": `${key}-grade-save`, ...back }, form.busy ? "Saving…" : "Save grade"), form.busy, true)));
  node.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxSaveDraftGrade(run, p, n);
  });
  node.addEventListener("keydown", (e) => inboxFormKeys(e, key, `${key}-grade`));
  return node;
}

/** Saves the grade picked in proposal `p`'s grade form, with what it takes: the text as edited
 * (small edits) and the note (wrong). Save grade says "Saving…" meanwhile; a refusal shows in
 * the form in the agent's words, keeping what was picked and typed. */
async function inboxSaveDraftGrade(run, p, n) {
  const key = `${run.id}-${n}`;
  const form = inboxState.answerForms.get(key);
  if (!form || form.busy) return;
  if (!form.grade) {
    form.error = "Pick a grade: good, small edits or wrong.";
    renderInbox();
    inboxFocus(`${key}-grade-good`);
    return;
  }
  const body = { grade: form.grade };
  if (form.grade === "small-edits") body.text = form.text;
  if (form.grade === "wrong" && form.note.trim()) body.note = form.note;
  form.busy = true;
  form.error = "";
  renderInbox();
  try {
    const answer = await api(inboxProposalPath(run.id, n, "grade"), { method: "POST", body: JSON.stringify(body) });
    inboxKeepRun(answer.run);
    inboxState.answerForms.delete(key);
    renderInbox();
    inboxFocus(`${key}-grade`);
    toast(`Graded the draft: ${INBOX_DRAFT_GRADES[body.grade][0]}`);
  } catch (err) {
    form.busy = false;
    form.error = err.message;
    renderInbox();
    const field = { text: "grade-text", note: "grade-note" }[err.body?.field] ?? `grade-${form.grade}`;
    inboxFocus(`${key}-${field}`);
  }
}

/** Opens the edit form of the change proposal `p` waits for the owner's sign-off with, or
 * closes it. */
function inboxToggleEdit(run, p, n) {
  const key = `${run.id}-${n}`;
  if (inboxState.answerForms.get(key)?.kind === "edit") {
    inboxCloseForm(key, `${key}-edit`);
    return;
  }
  const change = p.acted?.change ?? {};
  inboxState.answerForms.set(key, { kind: "edit", title: change.title ?? "", text: change.text ?? "", busy: false, error: "" });
  inboxState.answerErrors.delete(key);
  renderInbox();
  inboxFocus(`${key}-edit-${change.title != null ? "title" : "text"}`);
}

/** The edit form of the change proposal `p` waits for the owner's sign-off with: its title, for
 * an issue or a work item to file, and its text, then Cancel and Save changes. */
function inboxEditForm(run, p, n, form) {
  const key = `${run.id}-${n}`;
  const id = `inbox-p-${key}`;
  const titled = p.acted?.change?.title != null;
  const plan = p.action === "plan";
  const back = { "data-inbox-fallback": `${key}-edit` };
  let title = null;
  if (titled) {
    title = el("input", {
      type: "text", id: `${id}-edit-title`, maxlength: "300", autocomplete: "off", value: form.title,
      "data-inbox-focus": `${key}-edit-title`, disabled: form.busy, "aria-describedby": `${id}-edit-error`,
    });
    title.addEventListener("input", () => {
      form.title = title.value;
    });
  }
  const text = el("textarea", {
    id: `${id}-edit-text`, rows: plan ? "12" : "6", maxlength: String(plan ? 64000 : 4000), class: plan ? "mono" : null,
    spellcheck: plan ? "false" : null, "data-inbox-focus": `${key}-edit-text`, disabled: form.busy,
    "aria-describedby": `${id}-edit-text-hint ${id}-edit-error`,
  });
  text.value = form.text;
  text.addEventListener("input", () => {
    form.text = text.value;
  });
  const hint = plan ? "Once saved, it is the plan you sign off: its SHA-256 changes with it."
    : "Once saved, it is the change you sign off: its SHA-256 changes with it. The AI label still goes before it.";
  const node = el("form", {
    class: "inbox-answer-form", id: `${id}-edit`, novalidate: true,
    "aria-label": `Edit the change: ${inboxAction(p.action)?.name ?? p.action}, ${p.target}`,
  },
  titled ? el("div", { class: "field" }, el("label", { for: title.id, text: "Title" }), title) : null,
  el("div", { class: "field" },
    el("label", { for: text.id, text: plan ? "Plan" : "Text" }),
    text,
    el("span", { class: "muted small", id: `${id}-edit-text-hint` }, ...wholeWords(hint))),
  el("p", { class: "form-error", id: `${id}-edit-error`, role: "alert", text: form.error }),
  el("div", { class: "form-actions" },
    inboxHold(el("button", { type: "button", class: "btn small", "data-inbox-focus": `${key}-edit-cancel`, ...back, onclick: () => inboxCloseForm(key, `${key}-edit`) }, "Cancel"), form.busy),
    inboxHold(el("button", { type: "submit", class: "btn small primary", "data-icon": "save", "data-inbox-focus": `${key}-edit-save`, ...back }, form.busy ? "Saving…" : "Save changes"), form.busy, true)));
  node.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxSaveEdit(run, p, n);
  });
  node.addEventListener("keydown", (e) => inboxFormKeys(e, key, `${key}-edit`));
  return node;
}

/** Saves what the owner changed of proposal `p`'s change: its new SHA-256 is the one a sign-off
 * names next. Nothing changed, nothing is sent. Save changes says "Saving…" meanwhile; a refusal
 * shows in the form in the agent's words, keeping what was typed. */
async function inboxSaveEdit(run, p, n) {
  const key = `${run.id}-${n}`;
  const form = inboxState.answerForms.get(key);
  if (!form || form.busy) return;
  const change = p.acted?.change ?? {};
  const body = {};
  if (change.title != null && form.title.trim() !== String(change.title).trim()) body.title = form.title;
  if (form.text.trimEnd() !== String(change.text ?? "").trimEnd()) body.text = form.text;
  if (!Object.keys(body).length) {
    inboxCloseForm(key, `${key}-edit`);
    return;
  }
  form.busy = true;
  form.error = "";
  renderInbox();
  try {
    const answer = await api(inboxProposalPath(run.id, n, "edit"), { method: "POST", body: JSON.stringify(body) });
    inboxKeepRun(answer.run);
    inboxState.answerForms.delete(key);
    renderInbox();
    inboxFocus(`${key}-edit`);
  } catch (err) {
    form.busy = false;
    form.error = err.message;
    renderInbox();
    inboxFocus(`${key}-edit-${err.body?.field === "title" && change.title != null ? "title" : "text"}`);
  }
}

/** Runs `answer` ("sign-off", "decline" or "undo") on proposal `p`, number `n` of run `run`,
 * with `body`: its button says so meanwhile, and the card then shows how it ended. A refusal
 * shows on the card in the agent's words, with the runs read again: its change may have changed,
 * or been answered in another tab. It carries an idempotency key (#2670): `retry`'s, so Retry
 * sends the same answer as the same request, else a new one. Returns the agent's answer, or
 * null when it refused or wasn't asked. */
async function inboxAnswer(run, p, n, answer, body = null, retry = null) {
  const key = `${run.id}-${n}`;
  if (inboxState.answering.has(key)) return null;
  inboxState.answering.set(key, answer);
  inboxState.answerErrors.delete(key);
  renderInbox();
  const idempotency = retry?.key ?? newIdempotencyKey();
  try {
    const options = {
      method: "POST", headers: { "Idempotency-Key": idempotency }, ...(body ? { body: JSON.stringify(body) } : {}),
    };
    const answered = await api(inboxProposalPath(run.id, n, answer), options);
    inboxState.retries.delete(key);
    inboxKeepRun(answered.run);
    if (answer === "sign-off" && body?.always) inboxStandingGranted(key, answered);
    return answered;
  } catch (err) {
    inboxState.answerErrors.set(key, approvalRefusal(err));
    // An approval refused as changed since its card showed it is never sent again as it was
    // (#2623): the owner looks at it again first.
    if (err?.body?.reason === "changed") inboxState.retries.delete(key);
    else inboxState.retries.set(key, { answer, body, key: idempotency });
    await inboxReloadRuns();
    return null;
  } finally {
    inboxState.answering.delete(key);
    renderInbox();
  }
}

/** Whether the answer a proposal's Retry would send again, `retry`, still applies to proposal
 * `p`: a sign-off of the same change (its SHA-256) or a decline while it waits for the owner,
 * an undo while it can be undone. */
function inboxRetryApplies(p, retry) {
  const acted = p.acted ?? null;
  if (retry.answer === "undo") return acted?.status === "done" && Boolean(acted.undo?.can);
  if (retry.answer === "sign-off" && retry.body?.digest !== (acted?.bound?.digest ?? acted?.digest)) return false;
  return acted?.status === "asking";
}

/** Proposal `p`'s Retry, after its answer failed: it sends the same answer again, a sign-off
 * with the same SHA-256, and says "Retrying…" meanwhile. None when the answer no longer
 * applies, such as a change that changed since. */
function inboxRetryButton(run, p, n) {
  const key = `${run.id}-${n}`;
  const retry = inboxState.retries.get(key);
  const busy = inboxState.answering.get(key);
  if (!retry || !(busy || inboxState.answerErrors.has(key)) || !inboxRetryApplies(p, retry)) return null;
  return el("div", { class: "inbox-retry" },
    inboxHold(el("button", {
      type: "button", class: "btn small", "data-icon": "refresh", "data-inbox-focus": `${key}-retry`,
      "data-inbox-fallback": `${key}-said`, "aria-describedby": `inbox-p-${key}-error`,
      onclick: () => inboxAnswer(run, p, n, retry.answer, retry.body, retry),
    }, busy ? "Retrying…" : "Retry"), Boolean(busy), true));
}

/** Whether proposal `p` may be signed off with a standing approval granted too (#2623): it
 * waits for the owner's sign-off, its handler is live, and the agent offers one for it. Only
 * the agent decides: never for a merge, a new audience or wider access. */
function inboxStandingOffered(p) {
  const acted = p.acted ?? null;
  return acted?.status === "asking" && !acted.practice && acted.standing?.offer === true && Boolean(acted.standing.label);
}

/** Whether the owner ticked proposal `p`'s "Approve and always allow …", on the change it shows
 * now: one ticked on a change that changed since counts as unticked. */
function inboxAlwaysTicked(key, p) {
  const ticked = inboxState.always.get(key);
  return ticked !== undefined && ticked === (p.acted?.bound?.digest ?? p.acted?.digest) && inboxStandingOffered(p);
}

/** Proposal `p`'s "Approve and always allow <action> in <repo> for 30 days" (#2623), in the
 * agent's words, never ticked until the owner ticks it, and what it does under it; none where
 * the agent doesn't offer it. */
function inboxStandingOffer(run, p, n) {
  if (!inboxStandingOffered(p)) return null;
  const key = `${run.id}-${n}`;
  const id = `inbox-p-${key}`;
  const busy = inboxState.answering.has(key);
  const box = el("input", {
    type: "checkbox", id: `${id}-always`, class: "inbox-always", "data-inbox-focus": `${key}-always`,
    "data-inbox-fallback": `${key}-said`, checked: inboxAlwaysTicked(key, p), "aria-describedby": `${id}-always-hint`,
    onchange: (e) => {
      if (e.currentTarget.checked) inboxState.always.set(key, p.acted.bound?.digest ?? p.acted.digest);
      else inboxState.always.delete(key);
    },
  });
  if (busy) inboxHold(box, true);
  const standing = p.acted.standing;
  return el("div", { class: "inbox-standing-offer" },
    el("label", { class: "check" }, box, el("span", {}, ...wholeWords(standing.label))),
    el("p", { class: "muted small", id: `${id}-always-hint` }, ...wholeWords(
      `Then this handler makes ${standing.action} changes in ${standing.repo} without asking you, for ${standing.days} days, `
      + "unless one goes to someone new or reads more. Revoke it any time in Settings › Inbox.")));
}

/** Signs off exactly the change proposal `p`'s card shows, by the digest its card showed (what
 * its sign-off is bound to, #2623), and the agent makes it, once. None while its handler
 * practices. With its "Approve and always allow …" ticked, the sign-off grants that standing
 * approval too: the toast says until when, and a grant the agent refused shows on the card. */
async function inboxSignOff(run, p, n) {
  const key = `${run.id}-${n}`;
  const digest = p.acted?.bound?.digest ?? p.acted?.digest;
  if (!digest || p.acted?.status !== "asking" || p.acted.practice || inboxState.answerForms.has(key)) return null;
  return inboxAnswer(run, p, n, "sign-off", inboxAlwaysTicked(key, p) ? { digest, always: true } : { digest });
}

/** What became of the standing approval proposal `key`'s sign-off asked for, by the agent's
 * answer `answered`: the toast says until when it allows what, and a grant the agent refused
 * shows on the card, in its words. */
function inboxStandingGranted(key, answered) {
  inboxState.always.delete(key);
  const granted = answered.standing ?? null;
  if (granted?.error) {
    inboxState.answerErrors.set(key, `Signed off, but no standing approval was granted: ${granted.error}`);
  } else if (granted) {
    toast(`Signed off, and ${granted.action} in ${granted.repo} is allowed until ${stamp(granted.expires_ms)}`);
    loadInboxStanding().catch(() => {});
  }
}

/** Declines the change proposal `p` waits for the owner's sign-off with: nothing of it is made. */
function inboxDecline(run, p, n) {
  if (p.acted?.status !== "asking") return null;
  return inboxAnswer(run, p, n, "decline");
}

/** Undoes the change proposal `p` made, once the owner confirms, where its host allows. */
async function inboxUndo(run, p, n) {
  const key = `${run.id}-${n}`;
  if (inboxState.answering.has(key)) return;
  const what = inboxAction(p.action);
  const ok = await confirmDialog({
    title: `Undo: ${what?.name ?? p.action}, ${p.target}?`,
    body: `${what?.undo || "It undoes the change."} It is undone once, and never made again.`,
    confirm: "Undo change",
    danger: true,
    irreversible: true,
    focusFallback: () => document.querySelector(`#inbox-panel [data-inbox-focus="${key}-undo"]`) ?? $("#inbox-h"),
  });
  if (!ok) return;
  await inboxAnswer(run, p, n, "undo");
}

// ---------- each connected repository's Inbox settings ----------

/** Where `w` (a repository's work items) is, in words. */
function inboxWorkItemsWords(w) {
  if (!w) return "";
  if (w.kind === "github") return `issues of ${w.repo}`;
  const paths = w.area_paths?.length ? `, area paths ${w.area_paths.join(", ")}` : "";
  return `Azure Boards ${w.organization}/${w.project}${paths}`;
}

/** A Teams channel in words: its team and its name, or its ID while its name isn't known. */
function inboxChannelWords(c) {
  const channel = c.channel || c.channel_id || "";
  return c.team ? `${c.team}/${channel}` : channel;
}

/** Repository `repo`'s Inbox settings in a line. */
function inboxRepoWords(repo) {
  const parts = [repo.on ? "on" : "off"];
  if (!repo.connected) parts.push("not connected any more, so it isn't the Inbox's");
  if (repo.work) parts.push("a work repository");
  if (repo.description) parts.push(`“${repo.description}”`);
  const uses = inboxWorkItemsWords(repo.uses);
  if (uses) parts.push(`work items: ${uses}${repo.work_items ? "" : " (its own)"}`);
  if (repo.channels?.length) parts.push(`Teams channels: ${repo.channels.map(inboxChannelWords).join(", ")}`);
  if (repo.keywords?.length) parts.push(`keywords: ${repo.keywords.join(", ")}`);
  return `Inbox: ${parts.join(" · ")}`;
}

/** What a repository's row shows of its Inbox settings: the line, and Inbox settings while it
 * is connected (only a connected repository's change). */
function inboxRepoPart(repo) {
  return [
    el("p", { class: "small" }, ...wholeWords(inboxRepoWords(repo))),
    repo.connected ? el("button", {
      type: "button", class: "btn small", "data-icon": "settings", "data-inbox-settings": repo.name,
      "aria-label": `Inbox settings of ${repo.name}`,
      title: "Whether the Inbox reads requests about it, and what triage knows of it",
      onclick: (e) => openInboxRepo(repo.name, e.currentTarget),
    }, "Inbox settings") : null,
  ];
}

/** Shows each connected repository's Inbox settings on its row of the GitHub card: a linked
 * repository's row has a slot for it (data-inbox-repo, host/slug); the others get a row of
 * their own under the linked ones. With no Inbox (a digital worker's), none shows. */
function renderInboxRepos() {
  const box = $("#github");
  if (!box) return;
  const repos = inboxState.available ? inboxState.repos ?? [] : [];
  const placed = new Set();
  for (const slot of box.querySelectorAll("[data-inbox-repo]")) {
    const name = slot.dataset.inboxRepo.toLowerCase();
    const repo = repos.find((x) => x.name.toLowerCase() === name);
    if (repo) placed.add(repo.name);
    slot.replaceChildren(...(repo ? inboxRepoPart(repo) : []));
    slot.hidden = !repo;
  }
  const others = repos.filter((x) => !placed.has(x.name));
  const error = inboxState.available ? inboxState.reposError : "";
  let section = $("#inbox-other-repos");
  if (!others.length && !error) {
    section?.remove();
    return;
  }
  if (!section) section = el("section", { id: "inbox-other-repos", class: "inbox-other-repos", "aria-labelledby": "inbox-other-repos-h" });
  if (section.parentNode !== box) box.append(section);
  section.replaceChildren(
    el("h4", { id: "inbox-other-repos-h", text: "Connected repositories without a folder here" }),
    el("p", { class: "muted small", text: "Repositories you connected to an account that this agent hasn't linked: their Inbox settings." }),
    el("p", { class: "form-error", role: "alert", text: error }),
    ...others.map((repo) => el("div", { class: "repo", "data-inbox-row": repo.name },
      el("div", { class: "task-top" },
        el("span", { class: "task-title" }, ...wholeWords(repo.name)),
        repo.connected ? null : el("span", { class: "badge neutral", text: "Not connected" })),
      el("div", { class: "repo-inbox" }, ...inboxRepoPart(repo)))));
}

/** Loads each connected repository's Inbox settings and shows them on the rows. A digital
 * worker's agent refuses them: none shows, and nothing says so. */
async function loadInboxRepos() {
  const seq = ++inboxState.reposSeq;
  try {
    const answer = await api("/api/inbox/repos");
    if (seq !== inboxState.reposSeq) return;
    inboxState.available = true;
    inboxState.repos = answer.repos;
    inboxState.reposError = "";
  } catch (err) {
    if (seq !== inboxState.reposSeq) return;
    if (err.status === 403) inboxState.available = false;
    else inboxState.reposError = `The repositories' Inbox settings can't be read: ${err.message}`;
  }
  renderInboxRepos();
}

/** The work items choice picked in the dialog. */
function inboxRepoItemsKind() {
  return document.querySelector('#inbox-repo-dialog input[name="inbox-repo-items"]:checked')?.value ?? "own";
}

/** Shows only the fields of the work items picked. */
function syncInboxRepoItems() {
  const kind = inboxRepoItemsKind();
  $("#inbox-repo-azure-fields").hidden = kind !== "azure-boards";
  $("#inbox-repo-github-fields").hidden = kind !== "github";
}

/** A Teams channel's row in the dialog: its team and its name, Remove, and Add to the stand-in,
 * with what that did under it. The IDs it had go with it while neither changes. */
function inboxChannelRow(channel = {}) {
  const team = el("input", { type: "text", value: channel.team ?? "", spellcheck: "false", autocomplete: "off", maxlength: "400", placeholder: "e.g. Platform…" });
  const name = el("input", { type: "text", value: channel.channel ?? "", spellcheck: "false", autocomplete: "off", maxlength: "400", placeholder: "e.g. General…" });
  const said = el("p", { class: "muted small inbox-channel-said", role: "status" });
  const error = el("p", { class: "form-error inbox-channel-said", role: "alert" });
  for (const input of [team, name]) input.addEventListener("input", () => input.removeAttribute("aria-invalid"));
  const add = el("button", {
    type: "button", class: "btn small", "data-icon": "add",
    onclick: () => addInboxChannelToStandIn(row, add),
  }, "Add to the stand-in");
  const row = el("div", { class: "inbox-channel-item" },
    el("div", { class: "pair-row inbox-channel" },
      el("label", { class: "field" }, el("span", { text: "Team" }), team),
      el("label", { class: "field" }, el("span", { text: "Channel" }), name),
      el("button", {
        type: "button", class: "btn small", "data-icon": "trash", "aria-label": "Remove this channel",
        onclick: () => {
          row.remove();
          $("#inbox-repo-add-channel").focus();
        },
      }, "Remove")),
    el("div", { class: "inbox-channel-standin" }, add, said),
    error);
  row.channel = channel;
  row.inputs = { team, name };
  row.said = { status: said, error };
  return row;
}

/** Adds `row`'s channel to the stand-in, as `proofkin standin channel add` does: looked up in
 * Teams through the agent, which saves it with its IDs. `button` says "Adding…" meanwhile; what
 * it did, or why it couldn't, shows under the row in the agent's words. Added, the row keeps
 * the names and IDs the stand-in saved. */
async function addInboxChannelToStandIn(row, button) {
  if (buttonBusy(button)) return;
  const { status, error } = row.said;
  status.textContent = "";
  error.textContent = "";
  const team = row.inputs.team.value.trim();
  const channel = row.inputs.name.value.trim();
  const missing = !team ? row.inputs.team : !channel ? row.inputs.name : null;
  if (missing) {
    error.textContent = "Name the team and the channel, as Teams shows them, to add it to the stand-in.";
    missing.setAttribute("aria-invalid", "true");
    missing.focus();
    return;
  }
  try {
    await busyButton(button, "Adding…", async () => {
      const answer = await api("/api/standin/channels", { method: "POST", body: JSON.stringify({ team, channel }) });
      const saved = answer.channel ?? {};
      row.channel = { ...row.channel, ...saved };
      row.inputs.team.value = saved.team ?? team;
      row.inputs.name.value = saved.channel ?? channel;
      const done = answer.replaced ? "still watches" : "now watches";
      status.replaceChildren(...wholeWords([`The stand-in ${done} it for @mentions of you: ${answer.shown}.`, answer.take_messages_only]
        .filter(Boolean).join(" ")));
    });
  } catch (err) {
    error.textContent = err.message;
  }
}

/** Opens Inbox settings for connected repository `name`, from `opener`. */
function openInboxRepo(name, opener) {
  const repo = inboxState.repos?.find((x) => x.name === name);
  if (!repo) return;
  prepareDialog("#inbox-repo-dialog");
  inboxState.editing = repo;
  inboxState.opener = opener;
  $("#inbox-repo-h").replaceChildren(...wholeWords(`Inbox settings of ${repo.name}`));
  $("#inbox-repo-on").checked = repo.on;
  $("#inbox-repo-work").checked = repo.work;
  $("#inbox-repo-description").value = repo.description ?? "";
  $("#inbox-repo-keywords").value = (repo.keywords ?? []).join(", ");
  const set = repo.work_items;
  const kind = set?.kind ?? "own";
  for (const radio of document.querySelectorAll('#inbox-repo-dialog input[name="inbox-repo-items"]')) radio.checked = radio.value === kind;
  const own = repo.work_items ? null : repo.uses;
  $("#inbox-repo-items-own-text").textContent = own
    ? `Its own: ${inboxWorkItemsWords(own)}`
    : "Its own: its project's Azure Boards on Azure Repos, its issues on GitHub";
  const azure = set?.kind === "azure-boards" ? set : own?.kind === "azure-boards" ? own : {};
  $("#inbox-repo-organization").value = azure.organization ?? "";
  $("#inbox-repo-project").value = azure.project ?? "";
  $("#inbox-repo-area-paths").value = (set?.kind === "azure-boards" ? set.area_paths ?? [] : []).join("\n");
  $("#inbox-repo-github").value = set?.kind === "github" ? set.repo : "";
  $("#inbox-repo-channels").replaceChildren(...(repo.channels ?? []).map((c) => inboxChannelRow(c)));
  $("#inbox-repo-error").textContent = "";
  for (const input of document.querySelectorAll("#inbox-repo-dialog [aria-invalid]")) input.removeAttribute("aria-invalid");
  syncInboxRepoItems();
  $("#inbox-repo-dialog").showModal();
  $("#inbox-repo-on").focus();
}

/** Says what is wrong with `input` in the dialog, and goes to it. */
function inboxRepoInvalid(message, input) {
  $("#inbox-repo-error").textContent = message;
  input.setAttribute("aria-invalid", "true");
  input.focus();
  return null;
}

/** The settings the dialog asks for, as PUT /api/inbox/repos takes them; null when one is
 * missing or isn't one, said in the dialog. */
function inboxRepoBody() {
  const repo = inboxState.editing;
  const kind = inboxRepoItemsKind();
  let workItems = null;
  if (kind === "azure-boards") {
    const organization = $("#inbox-repo-organization").value.trim();
    const project = $("#inbox-repo-project").value.trim();
    if (!organization) return inboxRepoInvalid("Name the Azure DevOps organization of its work items.", $("#inbox-repo-organization"));
    if (!project) return inboxRepoInvalid("Name the Azure Boards project of its work items.", $("#inbox-repo-project"));
    const areaPaths = $("#inbox-repo-area-paths").value.split("\n").map((p) => p.trim()).filter(Boolean);
    workItems = { kind, organization, project, area_paths: areaPaths };
  } else if (kind === "github") {
    const slug = $("#inbox-repo-github").value.trim();
    if (!/^[\w.-]+\/[\w.-]+$/.test(slug)) return inboxRepoInvalid("Name the GitHub repository of its issues as owner/repo.", $("#inbox-repo-github"));
    workItems = { kind, repo: slug };
  }
  const channels = [];
  for (const row of $("#inbox-repo-channels").children) {
    const team = row.inputs.team.value.trim();
    const channel = row.inputs.name.value.trim();
    if (!team && !channel) continue;
    const same = team === (row.channel.team ?? "") && channel === (row.channel.channel ?? "");
    if (!channel && !(same && row.channel.channel_id)) return inboxRepoInvalid("Name the channel, or remove its row.", row.inputs.name);
    const kept = { team, channel };
    if (same && row.channel.team_id) kept.team_id = row.channel.team_id;
    if (same && row.channel.channel_id) kept.channel_id = row.channel.channel_id;
    channels.push(kept);
  }
  return {
    repo: repo.name,
    on: $("#inbox-repo-on").checked,
    work: $("#inbox-repo-work").checked,
    description: $("#inbox-repo-description").value.trim(),
    work_items: workItems,
    channels,
    keywords: $("#inbox-repo-keywords").value.split(",").map((k) => k.trim()).filter(Boolean),
  };
}

/** Saves the dialog's settings: Save changes says "Saving…" meanwhile; a refusal shows in the
 * dialog in the agent's words, keeping what was typed. Saved, the rows and the panel show them. */
async function submitInboxRepo(e) {
  e.preventDefault();
  const save = $("#inbox-repo-save");
  if (!inboxState.editing || save.disabled || buttonBusy(save)) return;
  $("#inbox-repo-error").textContent = "";
  for (const input of document.querySelectorAll("#inbox-repo-dialog [aria-invalid]")) input.removeAttribute("aria-invalid");
  const body = inboxRepoBody();
  if (!body) return;
  try {
    const answer = await busyButton(save, "Saving…", () => api("/api/inbox/repos", { method: "PUT", body: JSON.stringify(body) }));
    inboxState.repos = answer.repos;
    renderInboxRepos();
    $("#inbox-repo-dialog").close();
    toast(`Saved the Inbox settings of ${body.repo}`);
    loadInbox();
  } catch (err) {
    const field = INBOX_REPO_FIELDS[err.body?.field];
    if (field && err.status === 400) {
      inboxRepoInvalid(err.message, $(field));
    } else {
      showRequestError($("#inbox-repo-error"), err);
    }
  }
}

/** The dialog's field each field a refusal of PUT /api/inbox/repos names, by the API's names. */
const INBOX_REPO_FIELDS = {
  description: "#inbox-repo-description",
  keywords: "#inbox-repo-keywords",
  "work_items.organization": "#inbox-repo-organization",
  "work_items.project": "#inbox-repo-project",
  "work_items.area_paths": "#inbox-repo-area-paths",
  "work_items.repo": "#inbox-repo-github",
};

// ---------- the handlers: Settings › Inbox › Inbox actions (#2188) ----------

/** What the owner is told when a handler approves pull requests on its own, as the agent says
 * it: an approval is in their name (#1209). */
const INBOX_HUMAN_REVIEWER = "Your organization may require a human reviewer, and an automatic approval isn't one: check its rules before you rely on it.";

/** Until when a follow follows, in words, by its built-in condition's name. */
const INBOX_UNTIL_WORDS = {
  "pull-request-approved": "its pull request is approved",
  "pull-request-merged": "its pull request is merged",
  "pull-request-closed": "its pull request is closed",
  "work-item-resolved": "its work item or issue is resolved",
  "mail-answered": "its mail is answered",
};

/** A new handler's daily budget and follow, as the agent gives them when it is told none. */
const INBOX_HANDLER_DEFAULTS = { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300, every_mins: 15, for_hours: 72, max_runs: 10 };

/** The handler dialog's fields a refusal can name, by the API's names. */
const INBOX_HANDLER_FIELDS = ["kind", "builtin", "about", "mode", "places", "instructions", "skills", "mcp", "actions", "auto", "follow", "budget", "settings"];

/** The handler dialog's inputs a refusal can name one by one, by the API's names (#2564): each
 * shows its error under it, by its id's end. */
const INBOX_HANDLER_INPUTS = {
  "follow.every_mins": "every",
  "follow.for_hours": "for",
  "follow.max_runs": "runs",
  "budget.model_calls_per_day": "model-calls",
  "budget.workiq_calls_per_day": "workiq-calls",
  "budget.looks_per_day": "looks",
  "settings.max_lines": "max-lines",
  "settings.max_files": "max-files",
  "settings.max_reviews_per_day": "reviews",
  "settings.squad": "squad",
  "settings.send_conversation": "send-conversation",
};

/** The built-in handler whose own settings the dialog's Pull request reviews section holds
 * (#2189). */
const INBOX_PR_REVIEW = "pr-review";

/** The one whose own settings its Repository questions section holds (#3053). */
const INBOX_REPO_QUESTION = "repo-question";

/** What the dialog says of each built-in handler (#2618): what it does, in Start from, and,
 * for one that acts in a single repository, which one its actions' policies apply in, and a
 * note under an action's policy. A built-in it doesn't list says the line it covers. */
const INBOX_BUILTIN_GUIDE = {
  "pr-review": { short: "Reviews the pull requests you are asked to review" },
  "assigned-work": { short: "Plans the issues and work items assigned to you" },
  "repo-question": {
    short: "Answers questions about one of your repositories",
    repo: "the repository the question is about",
  },
  "status-question": {
    short: "Answers where an issue, work item, pull request, plan or release stands",
    repo: "the repository the question is about",
  },
  "build-failure": {
    short: "Plans a fix when a check fails on a pull request you opened",
    repo: "the pull request's repository",
    notes: {
      plan: "Your pull request's branch: Proofkin never pushes to it. A plan that starts opens its own pull request with the fix. Practice drafts the plan for you to grade, Ask waits for your sign-off, and Auto starts it on its own only while you are away.",
    },
  },
};

/** Whether a handler practices or is live, in words. */
const INBOX_MODE_WORDS = {
  practice: "Practice: it drafts every change for you to grade",
  live: "Live: each change goes by its policy",
};

/** The Rule of Two's legs (#2668), in the order their chips show them, each with its chip's
 * words: an action acts alone (auto) only while at most two of them hold. */
const INBOX_LEGS = [
  ["untrusted", "reads untrusted text"],
  ["private", "reads private data"],
  ["outside", "posts or changes state"],
];

/** What a policy at auto says when the Rule of Two makes it ask (#2668). */
const INBOX_ACTS_AS_ASK = "acts as Ask: Rule of Two";

/** Where the dialog asks the agent for the legs of the handler it describes: the route that
 * adds a handler, plus /rule-of-two. */
const INBOX_RULE_OF_TWO_PATH = "/api/inbox/actions/rule-of-two";

/** How long the dialog waits after a change before it asks for the legs again, so that typing
 * sends one request, not one a key. */
const INBOX_RULE_OF_TWO_WAIT_MS = 300;

/** `text` with its first letter a capital. */
function inboxCapital(text) {
  const said = String(text ?? "");
  return said.charAt(0).toLocaleUpperCase() + said.slice(1);
}

/** Loads the owner's standing approvals (#2623) into Settings › Inbox › Standing approvals. A
 * digital worker's agent has none: its owner's agent has the Inbox. */
async function loadInboxStanding() {
  const seq = ++inboxState.standingSeq;
  try {
    const answer = await api("/api/inbox/standing-approvals");
    if (seq !== inboxState.standingSeq) return;
    inboxState.standing = answer;
    inboxState.standingError = "";
  } catch (err) {
    if (seq !== inboxState.standingSeq) return;
    if (err.status === 403) inboxState.available = false;
    else inboxState.standingError = `The standing approvals can't be read: ${err.message}`;
  }
  renderInboxStanding();
}

/** Draws Settings › Inbox › Standing approvals: each one that still stands, with what it
 * allows, where, when it ends and how often it was used, and its Revoke; and its error. Focus
 * that was on a Revoke goes back to it drawn again. */
function renderInboxStanding() {
  const list = $("#inbox-standing");
  if (!list) return;
  $("#inbox-standing-section").hidden = !inboxState.available;
  $("#inbox-standing-error").textContent = inboxState.standingError;
  const answer = inboxState.standing;
  if (!answer) {
    if (inboxState.standingError) list.replaceChildren();
    return;
  }
  const active = document.activeElement;
  const kept = list.contains(active) ? active.dataset.inboxFocus : null;
  const standing = answer.standing ?? [];
  list.replaceChildren(...standing.map(inboxStandingItem), ...(standing.length ? [] : [el("li", {
    class: "empty muted small",
    text: "None. Tick “Approve and always allow …” as you sign off a change to make the next ones like it without asking.",
  })]));
  if (kept) list.querySelector(`[data-inbox-focus="${kept}"]`)?.focus();
}

/** Standing approval `a`'s row: what it allows and where, which handler has it, when it was
 * granted and ends, how often it was used, and its Revoke. */
function inboxStandingItem(a) {
  const id = `inbox-standing-${a.id}`;
  const busy = inboxState.revoking.has(a.id);
  const action = inboxAction(a.action)?.name ?? inboxCapital(a.action);
  const used = a.used ? `used ${a.used} ${a.used === 1 ? "time" : "times"}, last ${stamp(a.last_used_ms)}` : "not used yet";
  return el("li", { class: "inbox-standing-item", "data-standing-approval": a.id },
    el("div", { class: "inbox-standing-text" },
      el("p", { class: "inbox-standing-what", id: `${id}-h` }, ...wholeWords(`${action} in ${a.repo}`)),
      el("p", { class: "muted small" }, ...wholeWords(
        `Handler ${a.handler} · granted ${stamp(a.granted_ms)} · ends ${stamp(a.expires_ms)} · ${used}`))),
    inboxHold(el("button", {
      type: "button", class: "btn small", "data-icon": "reject", "data-inbox-focus": `standing-${a.id}-revoke`,
      "aria-describedby": `${id}-h`, onclick: () => revokeInboxStanding(a),
    }, busy ? "Revoking…" : "Revoke"), inboxState.revoking.size > 0, busy));
}

/** Revokes standing approval `a` at once: from its next use on, the changes it allowed wait for
 * the owner's sign-off again. The list then shows those that still stand, focus on the next
 * one's Revoke (else the section's heading); a refusal shows under the heading, in the agent's
 * words, with the list read again. */
async function revokeInboxStanding(a) {
  if (inboxState.revoking.size) return;
  inboxState.revoking.add(a.id);
  inboxState.standingError = "";
  renderInboxStanding();
  const held = $("#inbox-standing")?.contains(document.activeElement) ? document.activeElement : null;
  const at = (inboxState.standing?.standing ?? []).findIndex((s) => s.id === a.id);
  let next = null;
  try {
    const answer = await api(`/api/inbox/standing-approvals/${encodeURIComponent(a.id)}`, { method: "DELETE" });
    inboxState.standingSeq += 1;
    inboxState.standing = answer;
    const left = answer.standing ?? [];
    next = left[Math.min(Math.max(at, 0), left.length - 1)] ?? null;
    toast(`Revoked: ${a.action} in ${a.repo} waits for your sign-off again`);
  } catch (err) {
    inboxState.standingError = `It wasn't revoked: ${err.message}`;
    if (err.status === 404) {
      const error = inboxState.standingError;
      await loadInboxStanding();
      inboxState.standingError = error;
    }
  } finally {
    inboxState.revoking.delete(a.id);
    renderInboxStanding();
  }
  // Focus moves only from the Revoke that was drawn away, not from where the owner went since.
  const now = document.activeElement;
  if (now && now !== document.body && now !== held) return;
  const target = next && !inboxState.standingError
    ? $(`#inbox-standing [data-inbox-focus="standing-${next.id}-revoke"]`) : null;
  (target ?? $("#inbox-standing-h"))?.focus();
}

/** Loads the handlers, and what a handler can be given, into Settings › Inbox. A digital
 * worker's agent refuses them: the card says it has no Inbox. */
async function loadInboxHandlers() {
  const seq = ++inboxState.handlersSeq;
  try {
    const answer = await api("/api/inbox/actions");
    if (seq !== inboxState.handlersSeq) return;
    inboxState.available = true;
    inboxState.handlers = answer;
    inboxState.handlersError = "";
  } catch (err) {
    if (seq !== inboxState.handlersSeq) return;
    if (err.status === 403) inboxState.available = false;
    else inboxState.handlersError = `The handlers can't be read: ${err.message}`;
  }
  renderInboxHandlers();
}

/** Draws Settings › Inbox › Inbox actions: each handler as a card, the notice of the last
 * change and its error; on a digital worker's agent, that it has no Inbox. Focus that was on a
 * card's control goes back to the same control drawn again, or else to the one it names as its
 * fallback, with the caret where it was in a field. */
function renderInboxHandlers() {
  if (deferUntilSettings(renderInboxHandlers)) return;
  const list = $("#inbox-handlers");
  if (!list) return;
  // Whether the assigned-work settings have a handler made from them shows by these.
  renderInboxAssigned();
  const answer = inboxState.handlers;
  $("#inbox-actions-error").textContent = inboxState.handlersError;
  $("#inbox-actions-notice").textContent = inboxState.handlerNotice;
  $("#inbox-handler-add").hidden = !inboxState.available || !answer;
  if (!inboxState.available) {
    list.replaceChildren(el("li", { class: "empty muted small", text: "A digital worker has no Inbox: its owner's agent has it, with its handlers." }));
    return;
  }
  if (!answer) {
    if (inboxState.handlersError) list.replaceChildren();
    return;
  }
  const active = document.activeElement;
  const card = list.contains(active) ? active.closest("[data-handler]") : null;
  const kept = card && active.dataset.inboxFocus ? {
    kind: card.dataset.handler, key: active.dataset.inboxFocus, fallback: active.dataset.inboxFallback,
    caret: typeof active.selectionStart === "number" ? [active.selectionStart, active.selectionEnd] : null,
  } : null;
  const handlers = answer.handlers ?? [];
  // Policies changed since they were drawn: their history is read again (#2622).
  if (typeof settingsHistoryWatch === "function") settingsHistoryWatch("handler.", handlers.map((h) => [h.kind, h.actions, h.auto]));
  // A handler listed again, such as restored in another tab, no longer offers its Undo.
  for (const [kind, removed] of [...inboxState.removedHandlers]) {
    if (!handlers.some((h) => h.kind === kind)) continue;
    inboxState.removedHandlers.delete(kind);
    removed.offer?.end();
  }
  const items = handlers.map(inboxHandlerItem);
  const removed = [...inboxState.removedHandlers].sort((a, b) => a[1].at - b[1].at);
  for (const [kind, { at }] of removed) items.splice(Math.min(at, items.length), 0, inboxRemovedHandlerItem(kind));
  const undoFocus = active?.closest?.(".undo-inline") ? active : null;
  list.replaceChildren(...items, ...(handlers.length ? [] : [el("li", {
    class: "empty muted small",
    text: "No handlers yet. Add one, and triage names its kind for the requests it handles; until then, every request that needs action waits for you.",
  })]));
  if (undoFocus?.isConnected && document.activeElement !== undoFocus) undoFocus.focus();
  if (!kept) return;
  const again = list.querySelector(`[data-handler="${kept.kind}"]`);
  const find = (key) => (key && again ? again.querySelector(`[data-inbox-focus="${key}"]`) : null);
  const target = find(kept.key) || find(kept.fallback);
  target?.focus();
  if (target && kept.caret && target.dataset.inboxFocus === kept.key) target.setSelectionRange?.(...kept.caret);
}

/** Until when a follow follows, in words: a built-in condition, or the owner's own, which its
 * model checks. */
function inboxUntilWords(until) {
  if (until && typeof until === "object") return `“${until.custom}”, as its model checks it`;
  return INBOX_UNTIL_WORDS[until] ?? String(until);
}

/** A handler's follow, in words. */
function inboxFollowSettingWords(follow) {
  return `Until ${inboxUntilWords(follow.until)}, looking every ${follow.every_mins} minutes, for ${follow.for_hours} hours and ${follow.max_runs} runs at most`;
}

/** A handler's actions with their policies, in the order the agent lists actions: "Review:
 * practice; Approve: ask (github.com/acme/app: auto)". A policy at auto says when the Rule of Two
 * (`rule`, the handler's rule_of_two) makes it ask (#2668). */
function inboxActionPolicyWords(actions, rule = null) {
  const order = (inboxState.handlers?.actions ?? []).map((a) => a.action);
  const names = Object.keys(actions ?? {}).sort((a, b) => order.indexOf(a) - order.indexOf(b));
  const said = (policy) => (policy === "auto" && rule?.acts_as_ask ? `auto, ${INBOX_ACTS_AS_ASK}` : policy);
  return names.map((name) => {
    const given = actions[name];
    const repos = Object.entries(given.repos ?? {}).map(([repo, policy]) => `${repo}: ${said(policy)}`);
    return `${inboxAction(name)?.name ?? name}: ${said(given.policy)}${repos.length ? ` (${repos.join(", ")})` : ""}`;
  }).join("; ");
}

/** The Rule of Two's chips of a handler's legs (`rule`, its rule_of_two; #2668), each saying in
 * its words whether its leg holds, never by its color alone. */
function inboxLegChips(rule) {
  return INBOX_LEGS.map(([leg, words]) => {
    const holds = Boolean(rule?.[leg]);
    return el("li", {
      class: holds ? "badge warn" : "badge neutral", "data-leg": leg, "data-holds": String(holds), text: `${words}: ${holds ? "yes" : "no"}`,
    });
  });
}

/** What the Rule of Two (`rule`) says to drop to let auto act alone, in the agent's words, as one
 * list: "untick Teams, remove Work IQ or Reply → Practice"; "" when it says nothing. */
function inboxDropWords(rule) {
  const drop = (rule?.drop ?? []).map((d) => String(d ?? "").trim()).filter(Boolean);
  return drop.length > 1 ? `${drop.slice(0, -1).join(", ")} or ${drop[drop.length - 1]}` : drop[0] ?? "";
}

/** Handler `h`'s legs on its card (`id`, the card's id), under "Rule of Two"; nothing when the
 * agent didn't weigh them. */
function inboxHandlerLegs(h, id) {
  if (!h.rule_of_two) return null;
  return el("div", { class: "inbox-handler-legs" },
    el("span", { class: "muted small", id: `${id}-legs-h`, text: "Rule of Two" }),
    el("ul", { class: "inbox-legs", role: "list", "aria-labelledby": `${id}-legs-h` }, ...inboxLegChips(h.rule_of_two)));
}

/** Where a handler takes requests, in words, by the places the agent lists: "Everywhere the
 * Inbox reads", or "Your 1:1 chats in Teams and your mail". */
function inboxPlacesWords(places) {
  if (!places?.length) return "Everywhere the Inbox reads";
  const about = new Map((inboxState.handlers?.places ?? []).map((p) => [p.place, p.about]));
  const said = places.map((place) => about.get(place) ?? place);
  return inboxCapital(said.length > 1 ? `${said.slice(0, -1).join(", ")} and ${said[said.length - 1]}` : said[0]);
}

/** What handler `h` does, as its card lists it, with a built-in handler's own settings, in the
 * agent's words, last. */
function inboxHandlerFacts(h) {
  const tools = Object.entries(h.mcp ?? {}).map(([server, names]) => `${server} (${names.join(", ")})`);
  const instructions = (h.instructions ?? "").trim();
  const line = instructions.split("\n")[0];
  const cut = line.length > 160 || line !== instructions ? `${line.slice(0, 160).trimEnd()}…` : line;
  const budget = h.budget ?? INBOX_HANDLER_DEFAULTS;
  const facts = [
    ["Mode", INBOX_MODE_WORDS[h.mode] ?? INBOX_MODE_WORDS.live],
    ["Places", inboxPlacesWords(h.places)],
    ["Actions", inboxActionPolicyWords(h.actions, h.rule_of_two)],
    ["Auto acts", h.auto === "always" ? "Always" : "Only while you are away"],
    ["Follows", h.follow ? inboxFollowSettingWords(h.follow) : "No"],
    ["Instructions", cut],
    ["Skills", (h.skills ?? []).join(", ")],
    ["Tools", tools.join("; ")],
    ["Budget", `${budget.model_calls_per_day} model calls, ${budget.workiq_calls_per_day} Work IQ calls and ${budget.looks_per_day} looks a day`],
    ...(h.settings_shown ?? []).map((setting) => [inboxCapital(setting.name), inboxCapital(setting.value)]),
  ];
  return el("dl", { class: "facts inbox-handler-facts" },
    ...facts.flatMap(([term, value]) => [el("dt", { text: term }), el("dd", {}, ...wholeWords(value || "None"))]));
}

/** What handler `h` follows now, on its card: each of its follows that follows still, with
 * where it stands, its next look and its deadline, Extend… and Stop; nothing when there are
 * none. */
function inboxHandlerFollows(h) {
  const kind = h.kind.toLowerCase();
  const follows = inboxState.follows.filter((f) => f.status === "following" && String(f.handler).toLowerCase() === kind);
  if (!follows.length) return null;
  const id = `inbox-handler-item-${h.kind}-follows-h`;
  return el("div", { class: "inbox-handler-follows" },
    el("h5", { class: "inbox-handler-follows-h", id, tabindex: "-1" }, ...wholeWords(`What it follows now (${follows.length})`)),
    el("ul", { class: "inbox-follows", role: "list", "aria-labelledby": id }, ...follows.map((f) => inboxFollowNode(f, "settings"))));
}

/** Whether handler `h` only practices or is live, as a trust label on its card (#2623): live,
 * where its real posts go and as whom, as the agent says it. */
function inboxHandlerModeLabel(h) {
  if (h.mode === "practice") return trustLabel("practice", "PRACTICE – nothing is sent");
  return h.destination ? trustLabel("live", wholeWords(`LIVE – posts to ${h.destination}`)) : null;
}

/** Handler `h`'s card: its kind, whether it is on and the built-in it is, what it covers, its
 * Rule of Two's legs, what it does, then Change…, Turn off (or on) and Remove, and what it
 * follows now. */
function inboxHandlerItem(h) {
  const id = `inbox-handler-item-${h.kind}`;
  const button = (attrs, text) => el("button", { type: "button", class: "btn small", "aria-describedby": `${id}-h`, ...attrs }, text);
  return el("li", { class: "form-section inbox-handler", "data-handler": h.kind },
    el("div", { class: "inbox-handler-head" },
      el("h4", { id: `${id}-h`, tabindex: "-1" }, ...wholeWords(h.kind)),
      el("span", { class: h.on ? "badge ok" : "badge neutral", text: h.on ? "On" : "Off" }),
      h.mode === "practice" ? el("span", { class: "badge neutral", text: "Practice" }) : null,
      h.builtin ? el("span", { class: "badge neutral" }, ...wholeWords(`Built in: ${h.builtin}`)) : null),
    inboxHandlerModeLabel(h),
    h.about_shown ? el("p", { class: "inbox-handler-about" }, ...wholeWords(h.about_shown)) : null,
    inboxHandlerLegs(h, id),
    inboxHandlerFacts(h),
    inboxHandlerOrigins(h, id),
    // Its policies' last change, with History… (#2622).
    typeof settingsHistoryHolder === "function"
      ? settingsHistoryHolder(`handler.${h.kind.trim().toLowerCase()}.policies`, `the handler ${h.kind}'s policies`)
      : null,
    el("div", { class: "inbox-handler-buttons" },
      button({ "data-icon": "edit", "data-handler-change": "", "data-inbox-focus": "change", onclick: (e) => openInboxHandler(h.kind, e.currentTarget) }, "Change…"),
      button({
        "data-icon": "power", "data-handler-switch": "", "data-inbox-focus": "switch",
        title: h.on ? "Off, it doesn't run and its follows stop" : "On, it runs on the requests of its kind",
        onclick: (e) => inboxHandlerSwitch(h, e.currentTarget),
      }, h.on ? "Turn off" : "Turn on"),
      button({ class: "btn small danger", "data-icon": "trash", "data-handler-remove": "", "data-inbox-focus": "remove", onclick: (e) => removeInboxHandler(h, e.currentTarget) }, "Remove")),
    inboxHandlerFollows(h));
}

/** Inbox policies from the least an action does to the most. */
function inboxPolicyRank(policy) {
  return ["off", "practice", "ask", "auto"].indexOf(policy);
}

/** Where each of handler `h`'s action policies comes from (#2622), under its facts (`id`, the
 * card's id): each action's policy for other repositories, its default or set for this handler,
 * and each repository's own, set for that repository over that policy; each set one with its own
 * Reset. Nothing from an agent that serves no origins. */
function inboxHandlerOrigins(h, id) {
  const origins = h.policy_origins ?? [];
  if (!origins.length) return null;
  const items = origins.flatMap((o) => {
    const action = inboxAction(o.action)?.name ?? o.action;
    const row = (key, words, origin, name, repo) => el("li", { "data-origin-key": key, tabindex: "-1" },
      el("span", { class: "inbox-origin-name", text: words }),
      originLine(origin, { name, reset: (button) => resetInboxPolicy(h, o.action, repo, button) }));
    return [
      row(o.action, `${action}: ${originValueWords(o.policy?.value)}`, o.policy, `${action}'s policy for ${h.kind}`, null),
      ...(o.repos ?? []).map((r) => row(`${o.action} ${r.repo}`, `${action} in ${r.repo}: ${originValueWords(r.origin?.value)}`,
        r.origin, `${action}'s policy in ${r.repo} for ${h.kind}`, r.repo)),
    ];
  });
  return el("div", { class: "inbox-handler-origins" },
    el("span", { class: "muted small", id: `${id}-origins-h`, text: "Where its policies come from" }),
    el("ul", { class: "setting-origins", role: "list", "aria-labelledby": `${id}-origins-h` }, ...items));
}

/** Reset (#2622): takes away `repo`'s own policy for handler `h`'s `action`, so that it takes the
 * policy for other repositories again; without a repo, gives that policy its default. One that
 * lowers what the action does applies at once; one that raises it asks first, naming what it then
 * does. Focus goes to the policy's line, or the action's when the repository's goes. */
async function resetInboxPolicy(h, action, repo, button) {
  if (buttonBusy(button)) return;
  const o = (h.policy_origins ?? []).find((x) => x.action === action);
  const origin = repo ? o?.repos?.find((r) => r.repo === repo)?.origin : o?.policy;
  if (!origin) return;
  const name = inboxAction(action)?.name ?? action;
  const where = repo ? ` in ${repo}` : "";
  if (inboxPolicyRank(origin.fallback) > inboxPolicyRank(origin.value)) {
    const ok = await confirmDialog({
      title: `Reset ${name}${where} to ${origin.fallback}?`,
      body: `The handler ${h.kind} then takes ${name}${where} at ${origin.fallback}, which does more than the ${origin.value} you set.`,
      confirm: `Reset to ${origin.fallback}`,
      irreversible: true,
    });
    if (!ok) return;
  }
  try {
    const answer = await busyButton(button, "Resetting…", () =>
      api(`/api/inbox/actions/${encodeURIComponent(h.kind)}/reset`, {
        method: "POST", body: JSON.stringify(repo ? { action, repo } : { action }),
      }));
    inboxState.handlers = answer.handlers;
    inboxState.handlersError = "";
    inboxState.handlerNotice = answer.notice ?? "";
    renderInboxHandlers();
    toast(`Reset ${name}${where} for ${h.kind} to ${origin.fallback}`);
  } catch (err) {
    inboxState.handlersError = err.message;
    renderInboxHandlers();
  }
  const card = document.querySelector(`#inbox-handlers [data-handler="${h.kind}"]`);
  const rows = [...(card?.querySelectorAll("[data-origin-key]") ?? [])];
  const key = repo ? `${action} ${repo}` : action;
  (rows.find((r) => r.dataset.originKey === key) ?? rows.find((r) => r.dataset.originKey === action) ?? card?.querySelector("h4"))?.focus();
}

/** Turns handler `h` off, or on: its button says so meanwhile, keeping its focus (busyButton),
 * and a refusal shows on the card in the agent's words. */
async function inboxHandlerSwitch(h, button) {
  if (buttonBusy(button)) return;
  try {
    const answer = await busyButton(button, h.on ? "Turning off…" : "Turning on…", () =>
      api(`/api/inbox/actions/${encodeURIComponent(h.kind)}`, { method: "PUT", body: JSON.stringify({ on: !h.on }) }));
    inboxState.handlers = answer.handlers;
    inboxState.handlersError = "";
    inboxState.handlerNotice = answer.notice ?? "";
    renderInboxHandlers();
    toast(`Turned the handler ${h.kind} ${h.on ? "off" : "on"}`);
  } catch (err) {
    inboxState.handlersError = err.message;
    renderInboxHandlers();
  }
  document.querySelector(`#inbox-handlers [data-handler="${h.kind}"] [data-handler-switch]`)?.focus();
}

/** Removes handler `h` at once, from its card's Remove, `button` (#2672): the agent can bring a
 * removed handler back for a while, so nothing asks first. Where its card was, the list then
 * offers Undo until the agent's restore window ends; Undo puts it back as it was, with focus on
 * its card. A refusal shows on the card in the agent's words. */
async function removeInboxHandler(h, button) {
  if (buttonBusy(button)) return;
  const kind = h.kind;
  let answer;
  try {
    answer = await busyButton(button, "Removing…", () => api(`/api/inbox/actions/${encodeURIComponent(kind)}`, { method: "DELETE" }));
  } catch (err) {
    inboxState.handlersError = err.message;
    renderInboxHandlers();
    return;
  }
  const at = (inboxState.handlers?.handlers ?? []).findIndex((x) => x.kind === kind);
  inboxState.handlers = answer.handlers;
  inboxState.handlersError = "";
  inboxState.handlerNotice = "";
  inboxState.removedHandlers.set(kind, { at: Math.max(0, at), offer: null });
  const forget = () => {
    inboxState.removedHandlers.delete(kind);
    renderInboxHandlers();
  };
  renderInboxHandlers();
  const host = document.querySelector(`#inbox-handlers [data-handler-removed="${kind}"]`);
  const offer = offerUndo({
    key: `handler:${kind}`,
    host,
    what: `Removed the handler ${kind}`,
    ms: answer.undo_ms,
    restore: () => api(`/api/inbox/actions/${encodeURIComponent(kind)}/restore`, { method: "POST" }),
    undone: (restored) => {
      inboxState.handlers = restored.handlers;
      inboxState.handlersError = "";
      forget();
      const card = document.querySelector(`#inbox-handlers [data-handler="${kind}"]`);
      (card?.querySelector("[data-handler-remove]") ?? $("#inbox-actions-h")).focus();
    },
    gone: forget,
    focusAfter: () => $("#inbox-actions-h"),
  });
  const removed = inboxState.removedHandlers.get(kind);
  if (removed) removed.offer = offer;
  $("#inbox-actions-h").focus();
}

/** The place in Settings › Inbox › Inbox actions of handler `kind`, just removed, where its
 * Undo shows while it lasts (see removeInboxHandler). */
function inboxRemovedHandlerItem(kind) {
  const host = el("li", { class: "inbox-handler-removed", "data-handler-removed": kind });
  const offered = undoOffered(`handler:${kind}`);
  if (offered) host.append(offered);
  return host;
}

/** Reads what a handler's model can pick from, as a stand-in topic's: the profile's skills, and
 * its MCP servers but Work IQ, each with the tools it lets tasks call. */
async function loadInboxOffer() {
  try {
    const standin = await api("/api/standin");
    inboxState.offer = { skills: standin.offer?.skills ?? [], mcp: standin.offer?.mcp ?? [] };
    inboxState.offerError = "";
  } catch (err) {
    inboxState.offerError = `Your skills and MCP tools can't be listed: ${err.message}`;
  }
}

/** Opens the handler dialog from `opener`: empty to add a handler, or filled with the handler
 * of the kind `kind` to change it, once it has what its pickers offer (the skills and MCP tools
 * now, and the connected repositories). Adding, `builtin` picks the built-in handler of that
 * name, as picking it in the dialog does. */
async function openInboxHandler(kind, opener, builtin = null) {
  const answer = inboxState.handlers;
  const handler = kind ? answer?.handlers?.find((h) => h.kind === kind) ?? null : null;
  if (!answer || (kind && !handler) || buttonBusy(opener)) return;
  const load = () => Promise.all([loadInboxOffer(), inboxState.repos ? null : loadInboxRepos()]);
  await (opener ? busyButton(opener, "Opening…", load) : load());
  prepareDialog("#inbox-handler-dialog");
  inboxState.handlerEditing = handler;
  inboxState.handlerOpener = opener;
  inboxState.handlerSaved = null;
  inboxHandlerFill(handler);
  const picked = !handler && builtin && inboxBuiltin(builtin);
  if (picked) {
    $("#inbox-handler-builtin").value = builtin;
    inboxHandlerPickBuiltin();
  }
  $("#inbox-handler-dialog").showModal();
  // The legs the agent gave the saved handler show at once; a new one's are asked for.
  if (!handler?.rule_of_two) inboxHandlerRuleLater(0);
  (handler ? $("#inbox-handler-about") : picked ? $("#inbox-handler-builtin") : $("#inbox-handler-kind")).focus();
}

/** A checkbox for one of the names a handler picks from, as a topic's. */
function inboxPick(cls, value, checked, ...text) {
  return el("label", { class: "check" },
    el("input", { type: "checkbox", class: cls, value, checked }),
    el("span", {}, ...text.flatMap((part) => (typeof part === "string" ? wholeWords(part) : [part]))));
}

/** Fills the dialog with `handler` (null: a new handler, on, live, taking requests everywhere,
 * with no action, auto only while the owner is away, no follow and the default budget). */
function inboxHandlerFill(handler) {
  const answer = inboxState.handlers;
  inboxHandlerClearErrors();
  $("#inbox-handler-h").replaceChildren(...wholeWords(handler ? `Change the handler ${handler.kind}` : "Add a handler"));
  $("#inbox-handler-save").textContent = handler ? "Save handler" : "Add handler";
  const builtins = answer.builtins ?? [];
  $("#inbox-handler-builtin-field").hidden = Boolean(handler) || !builtins.length;
  $("#inbox-handler-builtin").replaceChildren(el("option", { value: "", text: "A kind of your own" }),
    ...builtins.map((b) => el("option", { value: b.name, text: `${b.name}: ${INBOX_BUILTIN_GUIDE[b.name]?.short ?? b.about}` })));
  $("#inbox-handler-builtin").value = "";
  const kind = $("#inbox-handler-kind");
  kind.value = handler?.kind ?? "";
  if (handler) kind.setAttribute("readonly", "");
  else kind.removeAttribute("readonly");
  $("#inbox-handler-about").value = handler?.about || (handler?.builtin ? inboxBuiltin(handler.builtin)?.about ?? "" : "");
  inboxState.handlerAboutTyped = false;
  $("#inbox-handler-on").checked = handler ? handler.on : true;
  inboxHandlerFillMode(handler?.mode ?? "live");
  inboxHandlerFillPlaces(handler?.places ?? []);
  $("#inbox-handler-instructions").value = handler?.instructions ?? "";
  inboxHandlerFillSkills(handler?.skills ?? []);
  inboxHandlerFillMcp(handler?.mcp ?? {});
  inboxHandlerFillActions(handler?.actions ?? {}, handler?.builtin ? inboxBuiltin(handler.builtin) : null);
  const auto = handler?.auto ?? "away";
  for (const radio of document.querySelectorAll('#inbox-handler-form input[name="inbox-handler-auto"]')) radio.checked = radio.value === auto;
  inboxHandlerFillSettings(handler?.builtin ?? null, handler?.settings ?? {});
  inboxHandlerFillFollow(handler?.follow ?? null);
  const budget = { ...INBOX_HANDLER_DEFAULTS, ...(handler?.budget ?? {}) };
  for (const [id, name] of [["model-calls", "model_calls_per_day"], ["workiq-calls", "workiq_calls_per_day"], ["looks", "looks_per_day"]]) {
    $(`#inbox-handler-${id}`).value = String(budget[name]);
  }
  inboxHandlerShowRule(handler?.rule_of_two ?? null);
}

/** Picks whether the dialog's handler practices or is live. */
function inboxHandlerFillMode(mode) {
  for (const radio of document.querySelectorAll('#inbox-handler-form input[name="inbox-handler-mode"]')) radio.checked = radio.value === mode;
}

/** The dialog's places: a box for each place the agent lists, ticked where the handler takes
 * requests, all of them when it takes them everywhere (`places` empty). */
function inboxHandlerFillPlaces(places) {
  const offered = inboxState.handlers?.places ?? [];
  $("#inbox-handler-places-list").replaceChildren(...offered.map((p) =>
    inboxPick("inbox-handler-place", p.place, !places.length || places.includes(p.place), inboxCapital(p.about))));
}

/** The built-in handler called `name`, as the agent lists it, if it is one. */
function inboxBuiltin(name) {
  return (inboxState.handlers?.builtins ?? []).find((b) => b.name === name) ?? null;
}

/** Shows the section of the own settings of the built-in a handler is made from (`builtin`):
 * Pull request reviews or Repository questions, filled with its `settings` over their
 * defaults; hides both for any other. */
function inboxHandlerFillSettings(builtin, settings) {
  const shown = builtin === INBOX_PR_REVIEW;
  const asked = builtin === INBOX_REPO_QUESTION;
  $("#inbox-handler-pr-review").hidden = !shown;
  $("#inbox-handler-repo-question").hidden = !asked;
  const given = { ...(inboxBuiltin(builtin)?.settings ?? {}), ...settings };
  if (asked) $("#inbox-handler-send-conversation").checked = given.send_conversation === true;
  if (!shown) return;
  const number = (value) => (value === undefined || value === null ? "" : String(value));
  $("#inbox-handler-max-lines").value = number(given.max_lines);
  $("#inbox-handler-max-files").value = number(given.max_files);
  $("#inbox-handler-reviews").value = number(given.max_reviews_per_day);
  $("#inbox-handler-tone").value = given.tone ?? "";
  $("#inbox-handler-squad").value = given.squad ?? "";
}

/** Fills the dialog's follow with `follow` (null: none, its fields at their defaults once it is
 * ticked). */
function inboxHandlerFillFollow(follow) {
  const custom = follow && typeof follow.until === "object";
  $("#inbox-handler-follow").checked = Boolean(follow);
  $("#inbox-handler-until").value = custom ? "custom" : follow?.until ?? "pull-request-approved";
  $("#inbox-handler-condition").value = custom ? follow.until.custom : "";
  const numbers = { ...INBOX_HANDLER_DEFAULTS, ...(follow ?? {}) };
  for (const [id, name] of [["every", "every_mins"], ["for", "for_hours"], ["runs", "max_runs"]]) {
    $(`#inbox-handler-${id}`).value = String(numbers[name]);
  }
  inboxHandlerSyncFollow();
}

/** The dialog's skills: every skill the profile offers and those the handler has (`chosen`).
 * Only the chosen ones show until a search finds others or Show all skills shows them all. */
function inboxHandlerFillSkills(chosen) {
  const skills = new Map((inboxState.offer?.skills ?? []).map((s) => [s.name, s.description ?? ""]));
  for (const name of chosen) if (!skills.has(name)) skills.set(name, "");
  const rows = [...skills].map(([name, about]) => {
    const row = inboxPick("inbox-handler-skill", name, chosen.includes(name), name,
      about ? el("span", { class: "muted small" }, ...wholeWords(` ${about}`)) : null);
    row.dataset.find = `${name} ${about}`.toLowerCase();
    row.dataset.kept = String(chosen.includes(name));
    return row;
  });
  $("#inbox-handler-skills-list").replaceChildren(...(rows.length ? rows
    : [el("p", { class: "muted small", text: inboxState.offerError || "This profile has no skills." })]));
  $("#inbox-handler-skill-search").value = "";
  $("#inbox-handler-skill-find").hidden = !rows.length;
  $("#inbox-handler-skill-all").setAttribute("aria-expanded", "false");
  inboxHandlerShowSkills();
}

/** Shows the dialog's skills the search finds, else the handler's own (all of them after Show
 * all skills), and always those ticked. */
function inboxHandlerShowSkills() {
  const typed = $("#inbox-handler-skill-search").value.trim();
  const query = typed.toLowerCase();
  const button = $("#inbox-handler-skill-all");
  const all = button.getAttribute("aria-expanded") === "true";
  const rows = [...$("#inbox-handler-skills-list").querySelectorAll("label.check")];
  let found = 0;
  for (const row of rows) {
    const match = query ? row.dataset.find.includes(query) : all;
    if (query && match) found += 1;
    row.hidden = !(match || row.dataset.kept === "true" || row.querySelector("input").checked);
  }
  const more = rows.some((row) => row.dataset.kept !== "true");
  button.hidden = !more && !all;
  button.textContent = all ? "Show only the skills it has" : `Show all ${rows.length} skills`;
  const status = query
    ? found ? `${found} ${found === 1 ? "skill matches" : "skills match"} "${typed}".` : `No skill matches "${typed}".`
    : "";
  // That it has none is a hint, not news: it shows muted, and isn't announced (#2564).
  $("#inbox-handler-skill-none").hidden = Boolean(query) || !rows.length || !rows.every((row) => row.hidden);
  $("#inbox-handler-skill-status").textContent = [inboxState.offerError && rows.length ? inboxState.offerError : "", status].filter(Boolean).join(" ");
}

/** The dialog's MCP tools: each server the profile offers (Work IQ never) and those the handler
 * names, a server's tools to tick when it lists them, else typed, separated by commas. */
function inboxHandlerFillMcp(picked) {
  const servers = (inboxState.offer?.mcp ?? []).map((s) => ({ ...s, tools: [...(s.tools ?? [])] }));
  for (const [server, tools] of Object.entries(picked)) {
    const known = servers.find((s) => s.name === server);
    if (!known) servers.push({ name: server, tools: [...tools], paused: false });
    else if (known.tools.length) for (const tool of tools) if (!known.tools.includes(tool)) known.tools.push(tool);
  }
  $("#inbox-handler-mcp-list").replaceChildren(...(servers.length
    ? servers.map((server) => el("fieldset", { class: "standin-mcp-server" },
      el("legend", {}, ...wholeWords(server.paused ? `${server.name} (paused)` : server.name)),
      server.tools.length
        ? el("div", { class: "share-checks" }, ...server.tools.map((tool) => {
          const pick = inboxPick("inbox-handler-tool", tool, picked[server.name]?.includes(tool), tool);
          pick.querySelector("input").dataset.server = server.name;
          return pick;
        }))
        : el("label", { class: "field" },
          el("span", { text: "Tools to allow, separated by commas" }),
          el("input", {
            type: "text", class: "inbox-handler-tools", "data-server": server.name, spellcheck: "false", autocomplete: "off",
            value: (picked[server.name] ?? []).join(", "),
          }))))
    : [el("p", { class: "muted small", text: inboxState.offerError || "This profile has no MCP servers a handler can use." })]));
}

/** A select of the policies action `action` can have: approving acts on its own only in a
 * repository the owner names (`repo`), while automatic approvals aren't forbidden, unless it
 * did there already (`saved`). */
function inboxHandlerPolicySelect(action, policy, repo, saved) {
  const forbidden = inboxState.handlers?.auto_approvals_forbidden_by;
  const policies = (inboxState.handlers?.policies ?? ["off", "practice", "ask", "auto"]).filter((name) =>
    name !== "auto" || action !== "approve" || (repo && (!forbidden || saved === "auto")));
  return el("select", { class: "inbox-handler-policy" }, ...policies.map((name) => el("option", { value: name, text: inboxCapital(name), selected: name === policy })));
}

/** The note under policy `select` that says when the Rule of Two makes its auto ask (#2668):
 * empty unless it does; the select is described by it. */
function inboxHandlerRuleNote(select) {
  const id = `inbox-handler-rule-note-${++inboxState.ruleNotes}`;
  const note = el("span", { class: "small warn-text inbox-handler-rule-note", id });
  select.ruleNote = note;
  select.setAttribute("aria-describedby", [select.getAttribute("aria-describedby"), id].filter(Boolean).join(" "));
  inboxHandlerSyncRuleNote(select);
  return note;
}

/** Says under policy `select`, while it is at auto and the dialog's handler has all three legs,
 * that its auto acts as Ask; nothing otherwise. */
function inboxHandlerSyncRuleNote(select) {
  const said = inboxState.ruleOfTwo?.acts_as_ask && select.value === "auto" ? INBOX_ACTS_AS_ASK : "";
  if (select.ruleNote && select.ruleNote.textContent !== said) select.ruleNote.textContent = said;
}

/** The note under each of the dialog's policies, as the Rule of Two stands now. */
function inboxHandlerSyncRuleNotes() {
  for (const select of document.querySelectorAll("#inbox-handler-actions select.inbox-handler-policy")) inboxHandlerSyncRuleNote(select);
}

/** Shows the Rule of Two's legs of the dialog's handler (`rule`; null: not weighed, hidden):
 * its chips, which leg to drop to let auto act alone when all three hold, and the note under
 * each policy at auto. Text unchanged isn't set again, so its status isn't said again. */
function inboxHandlerShowRule(rule) {
  inboxState.ruleOfTwo = rule ?? null;
  $("#inbox-handler-legs").hidden = !rule;
  $("#inbox-handler-legs-list").replaceChildren(...(rule ? inboxLegChips(rule) : []));
  const drop = inboxDropWords(rule);
  const said = rule?.acts_as_ask
    ? `It has all three, so its Auto acts as Ask.${drop ? ` To let it act alone, drop one: ${drop}.` : ""}` : "";
  const line = $("#inbox-handler-legs-said");
  if (line.textContent !== said) line.textContent = said;
  inboxHandlerSyncRuleNotes();
}

/** Asks the agent again for the legs of the handler the dialog describes, once the owner has
 * paused for `wait` ms; a later change starts the wait again. */
function inboxHandlerRuleLater(wait = INBOX_RULE_OF_TWO_WAIT_MS) {
  clearTimeout(inboxState.ruleOfTwoTimer);
  const seq = ++inboxState.ruleOfTwoSeq;
  inboxState.ruleOfTwoTimer = setTimeout(() => inboxHandlerRuleNow(seq), wait);
}

/** Sends the dialog's draft to the agent, which answers its Rule of Two's legs, and shows them,
 * unless the dialog closed or changed meanwhile. A draft the agent can't weigh keeps the legs
 * shown: saving says what is wrong with it. */
async function inboxHandlerRuleNow(seq) {
  const current = () => seq === inboxState.ruleOfTwoSeq && $("#inbox-handler-dialog").open;
  if (!current()) return;
  let rule;
  try {
    rule = await api(INBOX_RULE_OF_TWO_PATH, { method: "POST", body: JSON.stringify(inboxHandlerDraft()) });
  } catch {
    return;
  }
  if (current()) inboxHandlerShowRule(rule);
}

/** The dialog's actions: one row for each action the agent lists, ticked with its policies where
 * the handler (`given`) takes it; an action not ticked shows its default policy once ticked,
 * approving at ask. A handler made from a built-in that allows only some actions (`builtin`, as
 * the agent lists it) shows only those, each saying which repository its policy applies in,
 * and says when its auto acts only while the owner is away (#2618). */
function inboxHandlerFillActions(given, builtin = null) {
  const forbidden = inboxState.handlers.auto_approvals_forbidden_by;
  const note = $("#inbox-handler-approve-forbidden");
  note.hidden = !forbidden;
  note.replaceChildren(...wholeWords(forbidden ? `Automatic approvals are forbidden by ${forbidden}: approving asks you, or is off, wherever it doesn't approve on its own already.` : ""));
  const allowed = builtin?.allowed_actions ?? null;
  const offered = (inboxState.handlers.actions ?? []).filter((info) => !allowed || allowed.includes(info.action));
  $("#inbox-handler-actions").replaceChildren(...offered.map((info) => inboxHandlerActionRow(info, given[info.action], builtin)));
  $("#inbox-handler-auto-away").hidden = !builtin?.auto_only_when_away;
}

/** The actions the dialog's rows take now, with their policies and the repositories picked for
 * their own, as a handler's actions are given. */
function inboxHandlerTicked() {
  const given = {};
  for (const row of $("#inbox-handler-actions").children) {
    if (!row.inputs?.take.checked) continue;
    const repos = {};
    for (const line of row.repos.children) if (line.inputs.repo.value) repos[line.inputs.repo.value] = line.inputs.policy.value;
    given[row.dataset.action] = { policy: row.inputs.policy.value, repos };
  }
  return given;
}

/** Action `info`'s row (`{action, about, policy}`): ticked when the handler takes it, then its
 * policy where no repository has one of its own, each repository's own, and Add a repository.
 * For a handler made from `builtin`, the hint says which repository its policy applies in, and
 * its note for the action follows it, as the policy's description. */
function inboxHandlerActionRow(info, given, builtin = null) {
  const name = info.action;
  const id = `inbox-handler-action-${name}`;
  const guide = builtin ? INBOX_BUILTIN_GUIDE[builtin.name] ?? null : null;
  const take = el("input", {
    type: "checkbox", class: "inbox-handler-take", id: `${id}-take`, checked: Boolean(given), "aria-describedby": "inbox-handler-actions-error",
  });
  const policy = inboxHandlerPolicySelect(name, given?.policy ?? info.policy, false, null);
  policy.id = `${id}-policy`;
  const noteText = guide?.notes?.[name] ?? "";
  policy.setAttribute("aria-describedby", [`${id}-policy-hint`, noteText ? `${id}-policy-note` : ""].filter(Boolean).join(" "));
  const ruleNote = inboxHandlerRuleNote(policy);
  const hint = guide?.repo
    ? `It applies in ${guide.repo}, unless that repository has a policy of its own below.`
    : "Where no repository below has a policy of its own, and where a request names none.";
  const repos = el("div", { class: "pair-rows inbox-handler-repos", id: `${id}-repos` });
  for (const [repo, set] of Object.entries(given?.repos ?? {})) repos.append(inboxHandlerRepoRow(name, repo, set, set));
  const connected = (inboxState.repos ?? []).some((r) => r.connected);
  const add = el("button", { type: "button", class: "btn small", "data-icon": "add", id: `${id}-add`, "aria-describedby": `${id}-label` }, "Add a repository");
  add.addEventListener("click", () => {
    const row = inboxHandlerRepoRow(name, "", policy.value, null);
    repos.append(row);
    row.inputs.repo.focus();
    inboxHandlerRuleLater();
  });
  const body = el("div", { class: "inbox-handler-action-body", id: `${id}-body`, hidden: !given },
    el("div", { class: "field" },
      el("label", { for: policy.id, text: "Its policy" }),
      policy,
      ruleNote,
      el("span", { class: "muted small", id: `${id}-policy-hint`, text: hint }),
      noteText ? el("span", { class: "muted small", id: `${id}-policy-note`, text: noteText }) : null),
    repos,
    connected ? add : el("p", { class: "muted small", text: "Connect a repository to give it a policy of its own here." }));
  take.addEventListener("change", () => {
    body.hidden = !take.checked;
    if (!take.checked) return;
    for (const box of document.querySelectorAll("#inbox-handler-actions input.inbox-handler-take")) box.removeAttribute("aria-invalid");
  });
  const row = el("li", { class: "inbox-handler-action", "data-action": name },
    el("label", { class: "check", for: take.id }, take, el("span", { id: `${id}-label` }, ...wholeWords(inboxCapital(info.about)))),
    body);
  row.inputs = { take, policy };
  row.repos = repos;
  return row;
}

/** A repository's own policy of action `action`: the repository, picked from those connected
 * (or the one it names, `repo`), its policy and Remove. Approving on its own there says, as it
 * is picked, that the owner's organization may require a human reviewer. */
function inboxHandlerRepoRow(action, repo, policy, saved) {
  const names = (inboxState.repos ?? []).filter((r) => r.connected).map((r) => r.name);
  if (repo && !names.some((name) => name.toLowerCase() === repo.toLowerCase())) names.push(repo);
  const select = el("select", {}, el("option", { value: "", text: "Pick a repository" }),
    ...names.map((name) => el("option", { value: name, text: name, selected: name === repo })));
  const pick = inboxHandlerPolicySelect(action, policy, true, saved);
  const ruleNote = inboxHandlerRuleNote(pick);
  const warn = el("p", { class: "small warn-text inbox-handler-warn", role: "status" });
  const row = el("div", { class: "inbox-handler-repo" },
    el("div", { class: "pair-row" },
      el("label", { class: "field" }, el("span", { text: "Repository" }), select),
      el("label", { class: "field" }, el("span", { text: "Policy" }), pick),
      el("button", {
        type: "button", class: "btn small", "data-icon": "trash", "aria-label": "Remove this repository's policy",
        onclick: () => {
          row.remove();
          $(`#inbox-handler-action-${action}-add`)?.focus();
          inboxHandlerRuleLater();
        },
      }, "Remove")),
    ruleNote,
    action === "approve" ? warn : null);
  const sync = () => {
    select.removeAttribute("aria-invalid");
    warn.replaceChildren(...wholeWords(pick.value === "auto"
      ? `It approves pull requests in ${select.value || "this repository"} on its own, in your name. ${INBOX_HUMAN_REVIEWER}` : ""));
  };
  select.addEventListener("change", sync);
  pick.addEventListener("change", sync);
  if (action === "approve") sync();
  row.inputs = { repo: select, policy: pick };
  return row;
}

/** Names repository `repo` in the policies of each action the dialog's handler takes, at the
 * action's policy (#2893), where it isn't named already; the owner sees them before saving. */
function inboxHandlerFillRepo(repo) {
  const same = (name) => name.toLowerCase() === repo.toLowerCase();
  for (const row of document.querySelectorAll("#inbox-handler-actions li.inbox-handler-action")) {
    if (!row.inputs?.take.checked) continue;
    const named = [...row.repos.querySelectorAll("select")].some((s) => same(s.value));
    if (!named) row.repos.append(inboxHandlerRepoRow(row.dataset.action, repo, row.inputs.policy.value, null));
  }
  inboxHandlerRuleLater();
}

/** Shows the follow's fields once it is ticked, and the condition's with a condition of the
 * owner's own. */
function inboxHandlerSyncFollow() {
  $("#inbox-handler-follow-fields").hidden = !$("#inbox-handler-follow").checked;
  $("#inbox-handler-condition-field").hidden = $("#inbox-handler-until").value !== "custom";
}

/** A built-in handler picked brings its kind, what it covers, and what a handler made from it
 * starts with: its mode, actions and follow, when it has one, such as the assigned-work
 * handler's follow-through (#2193), and its own settings at their defaults, which the owner can
 * change before adding it. What it covers is filled only while the owner hasn't typed in it
 * (#2564), and emptied again for a kind of the owner's own, which is typed. */
function inboxHandlerPickBuiltin() {
  const builtin = inboxBuiltin($("#inbox-handler-builtin").value);
  const kind = $("#inbox-handler-kind");
  if (!inboxState.handlerAboutTyped) {
    const about = $("#inbox-handler-about");
    about.value = builtin?.about ?? "";
    about.removeAttribute("aria-invalid");
    $("#inbox-handler-about-error").textContent = "";
  }
  if (builtin) {
    kind.value = builtin.kind;
    kind.setAttribute("readonly", "");
    inboxHandlerFillMode(builtin.mode ?? "live");
    inboxHandlerFillActions(builtin.actions ?? {}, builtin);
    inboxHandlerFillFollow(builtin.follow ?? null);
  } else {
    kind.removeAttribute("readonly");
    // A kind of the owner's own may take any action again, keeping those ticked.
    inboxHandlerFillActions(inboxHandlerTicked());
  }
  inboxHandlerFillSettings(builtin?.name ?? null, {});
}

/** Clears what the dialog said was wrong. */
function inboxHandlerClearErrors() {
  for (const node of document.querySelectorAll("#inbox-handler-form .form-error")) node.textContent = "";
  for (const node of document.querySelectorAll("#inbox-handler-form [aria-invalid]")) node.removeAttribute("aria-invalid");
}

/** The control focus goes to for the dialog's field `field`, as the API names it. */
function inboxHandlerFieldControl(field) {
  const first = (selector) => document.querySelector(selector);
  return {
    kind: () => $("#inbox-handler-kind"),
    builtin: () => $("#inbox-handler-builtin"),
    about: () => $("#inbox-handler-about"),
    mode: () => first('#inbox-handler-form input[name="inbox-handler-mode"]:checked'),
    places: () => first("#inbox-handler-places-list input"),
    instructions: () => $("#inbox-handler-instructions"),
    skills: () => first("#inbox-handler-skills-list label:not([hidden]) input") ?? $("#inbox-handler-skill-search"),
    mcp: () => first("#inbox-handler-mcp-list input"),
    actions: () => first("#inbox-handler-actions input"),
    auto: () => first('#inbox-handler-form input[name="inbox-handler-auto"]'),
    follow: () => $("#inbox-handler-follow"),
    budget: () => $("#inbox-handler-model-calls"),
    settings: () => $("#inbox-handler-max-lines"),
  }[field]?.() ?? null;
}

/** Says under the dialog's field `field` what is wrong with it, marks `control` and goes to it;
 * returns null. The actions have no field of their own: each of their boxes is marked. */
function inboxHandlerInvalid(field, message, control) {
  const error = $(`#inbox-handler-${field}-error`);
  error.textContent = message;
  const marked = field === "actions" ? [...document.querySelectorAll("#inbox-handler-actions input.inbox-handler-take")]
    : control && !["checkbox", "radio"].includes(control.getAttribute("type")) ? [control] : [];
  for (const node of marked) node.setAttribute("aria-invalid", "true");
  control?.focus();
  // Focus scrolls the control into the body's view, not always its error under it (on a phone).
  error.scrollIntoView?.({ block: "nearest" });
  return null;
}

/** Shows the agent's refusal of the dialog's handler under the field it names, as a sentence
 * in the dialog's words, else under the form, in its words: a follow's, a budget's or a
 * built-in's setting under its own input (#2564), the rest under their section. */
function inboxHandlerShowError(err) {
  const named = String(err.body?.field ?? "");
  const message = inboxHandlerSaid(err.message);
  let input = INBOX_HANDLER_INPUTS[named];
  if (named === "follow.until") input = $("#inbox-handler-until").value === "custom" ? "condition" : "until";
  if (input) {
    inboxHandlerInvalid(input, message, $(`#inbox-handler-${input}`));
    return;
  }
  const field = named.split(".")[0];
  if (!INBOX_HANDLER_FIELDS.includes(field)) {
    showRequestError($("#inbox-handler-error"), err);
    return;
  }
  inboxHandlerInvalid(field, message, inboxHandlerFieldControl(field));
}

/** The agent's refusal `message` as the dialog says it: a sentence, the names of actions it
 * lists in brackets given as their boxes say them. */
function inboxHandlerSaid(message) {
  const labels = new Map((inboxState.handlers?.actions ?? []).map((info) => [info.action, inboxCapital(info.about)]));
  const said = String(message ?? "").replace(/\(([a-z-]+(?:, [a-z-]+)+)\)/g, (list, names) => {
    const each = names.split(", ");
    return each.every((name) => labels.has(name)) ? `(${each.map((name) => `"${labels.get(name)}"`).join(", ")})` : list;
  });
  return inboxSentence(said);
}

/** The whole number `input` holds within its min and max, or null when it holds none, said
 * under it: `label` names it as its label does. */
function inboxHandlerCount(input, label) {
  const min = Number(input.getAttribute("min"));
  const max = Number(input.getAttribute("max"));
  const n = String(input.value).trim() ? inboxWhole(input.value) : null;
  if (n === null || n < min || n > max) {
    inboxHandlerInvalid(input.id.slice("inbox-handler-".length), `Give ${label} as a whole number from ${min} to ${max}.`, input);
    return null;
  }
  return n;
}

/** The pull request reviews' own settings the dialog gives, as the API takes them: each number
 * at its built-in's default sent as null, so that it stays the default, as do an empty tone
 * and squad; null when a number is missing or out of its bounds, said in the dialog. */
function inboxHandlerSettings() {
  const defaults = inboxBuiltin(INBOX_PR_REVIEW)?.settings ?? {};
  const settings = {};
  for (const [id, name, label] of [
    ["max-lines", "max_lines", "Most lines"],
    ["max-files", "max_files", "Most files"],
    ["reviews", "max_reviews_per_day", "Reviews a day"],
  ]) {
    const n = inboxHandlerCount($(`#inbox-handler-${id}`), label);
    if (n === null) return null;
    settings[name] = n === defaults[name] ? null : n;
  }
  settings.tone = $("#inbox-handler-tone").value || null;
  settings.squad = $("#inbox-handler-squad").value.trim() || null;
  return settings;
}

/** The handler the dialog describes, as POST /api/inbox/actions takes it (PUT
 * /api/inbox/actions/{kind} without its kind); null when something it needs is missing or out
 * of its bounds, said under its field, in the order the dialog shows them. A built-in handler
 * picked keeps its own actions until one is ticked, and what it covers while it is the
 * built-in's, sent empty. */
function inboxHandlerBody() {
  const editing = inboxState.handlerEditing;
  const kindInput = $("#inbox-handler-kind");
  const kind = kindInput.value.trim();
  if (!editing && !kind) return inboxHandlerInvalid("kind", "Name the kind of request it handles, like release-question.", kindInput);
  const builtin = editing ? "" : $("#inbox-handler-builtin").value;
  const madeFrom = inboxBuiltin(editing ? editing.builtin : builtin);
  const aboutInput = $("#inbox-handler-about");
  const about = aboutInput.value.trim();
  if (!about && !madeFrom) return inboxHandlerInvalid("about", "Say what this kind covers, in a line: triage reads it.", aboutInput);
  const boxes = [...document.querySelectorAll("#inbox-handler-form input.inbox-handler-place")];
  const ticked = boxes.filter((box) => box.checked).map((box) => box.value);
  if (boxes.length && !ticked.length) return inboxHandlerInvalid("places", "Tick at least one place it takes requests in.", boxes[0]);
  const actions = {};
  for (const row of $("#inbox-handler-actions").children) {
    if (!row.inputs.take.checked) continue;
    const repos = {};
    for (const line of row.repos.children) {
      const repo = line.inputs.repo.value;
      if (!repo) return inboxHandlerInvalid("actions", "Pick the repository of each policy of its own, or remove its row.", line.inputs.repo);
      if (Object.keys(repos).some((known) => known.toLowerCase() === repo.toLowerCase())) {
        return inboxHandlerInvalid("actions", `${repo} has two policies of its own for one action: remove one.`, line.inputs.repo);
      }
      repos[repo] = line.inputs.policy.value;
    }
    const policy = row.inputs.policy.value;
    actions[row.dataset.action] = Object.keys(repos).length ? { policy, repos } : policy;
  }
  const takes = document.querySelector("#inbox-handler-actions input.inbox-handler-take");
  if (takes && !Object.keys(actions).length && !builtin) {
    return inboxHandlerInvalid("actions", "Tick at least one action it may take.", takes);
  }
  const reviewing = !$("#inbox-handler-pr-review").hidden;
  let settings = reviewing ? inboxHandlerSettings() : null;
  if (reviewing && !settings) return null;
  // Off is the default, sent as null.
  if (!$("#inbox-handler-repo-question").hidden) {
    settings = { send_conversation: $("#inbox-handler-send-conversation").checked || null };
  }
  let follow = null;
  if ($("#inbox-handler-follow").checked) {
    const until = $("#inbox-handler-until").value;
    const condition = $("#inbox-handler-condition");
    if (until === "custom" && !condition.value.trim()) return inboxHandlerInvalid("condition", "Say when the follow is done, in a line.", condition);
    const every = inboxHandlerCount($("#inbox-handler-every"), "Every (minutes)");
    if (every === null) return null;
    const hours = inboxHandlerCount($("#inbox-handler-for"), "For (hours)");
    if (hours === null) return null;
    const runs = inboxHandlerCount($("#inbox-handler-runs"), "Most runs");
    if (runs === null) return null;
    follow = { until: until === "custom" ? { custom: condition.value.trim() } : until, every_mins: every, for_hours: hours, max_runs: runs };
  }
  const budget = {};
  for (const [id, name, label] of [
    ["model-calls", "model_calls_per_day", "Model calls a day"],
    ["workiq-calls", "workiq_calls_per_day", "Work IQ calls a day"],
    ["looks", "looks_per_day", "Follows' looks a day"],
  ]) {
    const n = inboxHandlerCount($(`#inbox-handler-${id}`), label);
    if (n === null) return null;
    budget[name] = n;
  }
  const values = (selector) => [...document.querySelectorAll(selector)].filter((c) => c.checked).map((c) => c.value);
  const mcp = inboxHandlerMcp();
  const body = editing ? {} : { kind, ...(builtin ? { builtin } : {}) };
  Object.assign(body, {
    about: madeFrom && about === madeFrom.about ? "" : about,
    on: $("#inbox-handler-on").checked,
    mode: document.querySelector('#inbox-handler-form input[name="inbox-handler-mode"]:checked')?.value ?? "live",
    places: ticked.length === boxes.length ? null : ticked,
    instructions: $("#inbox-handler-instructions").value,
    skills: values("#inbox-handler-form input.inbox-handler-skill"),
    mcp,
    actions,
    auto: document.querySelector('#inbox-handler-form input[name="inbox-handler-auto"]:checked')?.value ?? "away",
    follow,
    budget,
  });
  if (settings) body.settings = settings;
  if (builtin && !Object.keys(actions).length) delete body.actions;
  return body;
}

/** The MCP tools the dialog gives its handler, by server: those ticked, and those typed for a
 * server that doesn't list them. */
function inboxHandlerMcp() {
  const mcp = {};
  for (const tool of document.querySelectorAll("#inbox-handler-form input.inbox-handler-tool")) {
    if (tool.checked) (mcp[tool.dataset.server] ??= []).push(tool.value);
  }
  for (const input of document.querySelectorAll("#inbox-handler-form input.inbox-handler-tools")) {
    const tools = input.value.split(",").map((t) => t.trim()).filter(Boolean);
    if (tools.length) mcp[input.dataset.server] = tools;
  }
  return mcp;
}

/** The handler the dialog describes now, as POST /api/inbox/actions takes it, for the agent to
 * weigh its Rule of Two's legs (#2668) as the owner changes it: inboxHandlerBody's fields but
 * what it covers, its instructions and a built-in's own settings, which no leg depends on. It
 * checks nothing and says nothing: a repository not picked yet is left out, a number not whole
 * yet is at its default, and a changed handler is named by its kind. */
function inboxHandlerDraft() {
  const editing = inboxState.handlerEditing;
  const builtin = editing ? editing.builtin ?? "" : $("#inbox-handler-builtin").value;
  const boxes = [...document.querySelectorAll("#inbox-handler-form input.inbox-handler-place")];
  const ticked = boxes.filter((box) => box.checked).map((box) => box.value);
  const actions = {};
  for (const row of $("#inbox-handler-actions").children) {
    if (!row.inputs?.take.checked) continue;
    const repos = {};
    for (const line of row.repos.children) if (line.inputs.repo.value) repos[line.inputs.repo.value] = line.inputs.policy.value;
    const policy = row.inputs.policy.value;
    actions[row.dataset.action] = Object.keys(repos).length ? { policy, repos } : policy;
  }
  const number = (id, name) => {
    const typed = $(`#inbox-handler-${id}`).value;
    const n = String(typed).trim() ? inboxWhole(typed) : null;
    return n === null ? INBOX_HANDLER_DEFAULTS[name] : n;
  };
  let follow = null;
  if ($("#inbox-handler-follow").checked) {
    const until = $("#inbox-handler-until").value;
    follow = {
      until: until === "custom" ? { custom: $("#inbox-handler-condition").value.trim() } : until,
      every_mins: number("every", "every_mins"), for_hours: number("for", "for_hours"), max_runs: number("runs", "max_runs"),
    };
  }
  const draft = {
    kind: editing ? editing.kind : $("#inbox-handler-kind").value.trim(),
    ...(builtin ? { builtin } : {}),
    on: $("#inbox-handler-on").checked,
    mode: document.querySelector('#inbox-handler-form input[name="inbox-handler-mode"]:checked')?.value ?? "live",
    places: ticked.length === boxes.length ? null : ticked,
    skills: [...document.querySelectorAll("#inbox-handler-form input.inbox-handler-skill")].filter((c) => c.checked).map((c) => c.value),
    mcp: inboxHandlerMcp(),
    actions,
    auto: document.querySelector('#inbox-handler-form input[name="inbox-handler-auto"]:checked')?.value ?? "away",
    follow,
    budget: {
      model_calls_per_day: number("model-calls", "model_calls_per_day"),
      workiq_calls_per_day: number("workiq-calls", "workiq_calls_per_day"),
      looks_per_day: number("looks", "looks_per_day"),
    },
  };
  if (!editing && builtin && !Object.keys(actions).length) delete draft.actions;
  return draft;
}

/** Adds the dialog's handler, or saves the one it changes: its button says "Saving…"
 * meanwhile; a refusal shows under the field the agent names, in its words, keeping what was
 * typed. Saved, the card shows it, and what the agent said of approving on its own. Taking a
 * handler from practice to live asks first, naming where its real posts go, and sends that
 * `destination` (#2623): where the agent's differs by then, it asks again with the agent's. */
async function submitInboxHandler(e) {
  e.preventDefault();
  const save = $("#inbox-handler-save");
  if (save.disabled || buttonBusy(save) || !inboxState.handlers) return;
  inboxHandlerClearErrors();
  const body = inboxHandlerBody();
  if (!body) return;
  const editing = inboxState.handlerEditing;
  const goesLive = Boolean(editing) && editing.mode === "practice" && body.mode === "live";
  if (goesLive) {
    if (!await inboxConfirmLive(editing.kind, editing.destination, false)) return;
    body.destination = editing.destination ?? "";
  }
  for (;;) {
    try {
      const answer = await busyButton(save, "Saving…", () => (editing
        ? api(`/api/inbox/actions/${encodeURIComponent(editing.kind)}`, { method: "PUT", body: JSON.stringify(body) })
        : api("/api/inbox/actions", { method: "POST", body: JSON.stringify(body) })));
      inboxState.handlers = answer.handlers;
      inboxState.handlersError = "";
      inboxState.handlerNotice = answer.notice ?? "";
      inboxState.handlerSaved = answer.handler.kind;
      renderInboxHandlers();
      $("#inbox-handler-dialog").close();
      toast(editing ? `Saved the handler ${answer.handler.kind}` : `Added the handler ${answer.handler.kind}`);
    } catch (err) {
      const now = err.body?.field === "destination" ? err.body.destination : null;
      if (goesLive && typeof now === "string" && now !== body.destination) {
        if (!await inboxConfirmLive(editing.kind, now, Boolean(body.destination))) return;
        body.destination = now;
        continue;
      }
      inboxHandlerShowError(err);
    }
    return;
  }
}

/** Asks before handler `kind` goes live (#2623): its changes then post for real, as the
 * accounts `destination` names, and a post can't be taken back. `changed` says where they go
 * changed since its card showed it. Resolves true once confirmed. */
function inboxConfirmLive(kind, destination, changed) {
  const where = destination || "nowhere yet: none of its actions is at ask or auto";
  return confirmDialog({
    title: `Take the handler ${kind} live?`,
    body: `${changed ? "Where it posts changed since you looked. " : ""}Live, what it makes is posted for real, not drafted for practice: `
      + `${where}. A post can't be taken back. To try it first, keep it in practice.`,
    confirm: `Take ${kind} live`,
    irreversible: true,
    focusFallback: () => $("#inbox-handler-save"),
  });
}

// ---------- the assigned-work handler: Settings › Inbox › Inbox actions (#2193) ----------

/** Loads the assigned-work handler's settings and the plans it follows through into Settings ›
 * Inbox › Inbox actions. A digital worker's agent refuses them, and the part stays hidden
 * without a word; another failure shows there, in the agent's words. */
async function loadInboxAssigned() {
  const seq = ++inboxState.assignedSeq;
  try {
    const answer = await api("/api/inbox/assigned-work");
    if (seq !== inboxState.assignedSeq) return;
    inboxState.assigned = answer;
    inboxState.assignedError = "";
  } catch (err) {
    if (seq !== inboxState.assignedSeq) return;
    inboxState.assigned = null;
    inboxState.assignedError = err.status === 403 ? "" : `The assigned-work settings can't be read: ${err.message}`;
  }
  renderInboxAssigned();
}

/** `by`, names by host or members by repository, in words: "github.com: alice-gh; …", or
 * `none` when it has none. */
function inboxAssignedWords(by, none) {
  const each = Object.entries(by ?? {}).map(([key, names]) => `${key}: ${names.join(", ")}`);
  return each.length ? each.join("; ") : none;
}

/** Whether a handler is made from the assigned-work settings `answer` holds: as the handlers
 * the card lists say, once they are loaded, or else as the agent said with them. */
function inboxAssignedHandled(answer) {
  const handlers = inboxState.handlers?.handlers;
  if (!handlers) return answer.handler !== false;
  return handlers.some((h) => String(h.builtin ?? "").toLowerCase() === INBOX_ASSIGNED_BUILTIN);
}

/** The built-in handler the assigned-work settings are of. */
const INBOX_ASSIGNED_BUILTIN = "assigned-work";

/** Opens Add a handler from `button` with the assigned-work handler picked, its kind and what
 * it starts with filled in, for the owner to check and add. */
async function addInboxAssignedHandler(button) {
  if (!inboxState.handlers) await loadInboxHandlers();
  await openInboxHandler(null, button, INBOX_ASSIGNED_BUILTIN);
}

/** Draws the assigned-work part: its settings, or why they can't be read, then each plan it
 * follows through, newest first, with Extend… and Stop while it follows. Focus stays on the
 * control it was on. */
function renderInboxAssigned() {
  const part = $("#inbox-assigned");
  if (!part) return;
  const answer = inboxState.assigned;
  part.hidden = !inboxState.available || (!answer && !inboxState.assignedError);
  if (part.hidden) return;
  const active = document.activeElement;
  const kept = part.contains(active) ? active.dataset.assignedFocus : null;
  $("#inbox-assigned-change").hidden = !answer;
  const invalid = answer?.error ? `Its settings aren't valid, so it doesn't run until you fix them: ${answer.error}` : "";
  $("#inbox-assigned-error").textContent = inboxState.assignedError || invalid;
  const settings = answer?.settings;
  const facts = settings ? [
    ["Work repositories only", settings.work_repositories_only ? "Yes" : "No: every repository on for your Inbox"],
    ["Your names", inboxAssignedWords(settings.me, "None: work assigned to the accounts your repositories are connected with")],
    ["Members", inboxAssignedWords(settings.members, "None: no plan is drafted for any repository's work")],
  ] : [];
  $("#inbox-assigned-settings").replaceChildren(...facts.flatMap(([term, value]) => [el("dt", { text: term }), el("dd", {}, ...wholeWords(value))]));
  // Saved all the same, a member no peer or squad matches is warned of (#2564); a file it is
  // checked with that can't be read is said, the rest showing all the same.
  const unread = [
    answer?.handler_error ? `Your handlers couldn't be read, so whether one runs these settings isn't known: ${answer.handler_error}` : "",
    answer?.members_error ? `Your allowlist or squads couldn't be read, so the members weren't checked: ${answer.members_error}` : "",
  ].filter(Boolean);
  $("#inbox-assigned-warnings").replaceChildren(
    ...unread.map((text) => el("p", { class: "small warn-text", "data-unread": "" }, ...wholeWords(inboxSentence(text)))),
    ...(answer?.unknown_members ?? []).map((m) =>
      el("p", { class: "small warn-text", "data-member": m.member }, ...wholeWords(`Warning: ${m.warning}.`))));
  // Nothing runs the settings until a handler is made from them (#2564).
  const handlerless = Boolean(answer) && !inboxAssignedHandled(answer);
  $("#inbox-assigned-none").hidden = !handlerless;
  if (!handlerless && active === $("#inbox-assigned-add")) $("#inbox-assigned-change").focus();
  const follows = answer?.follows ?? [];
  const none = answer ? [el("li", { class: "empty muted small", text: "Nothing yet. Each plan it starts is followed here until its pull request merges." })] : [];
  $("#inbox-assigned-follows").replaceChildren(...(follows.length ? follows.map(inboxAssignedFollowNode) : none));
  if (kept) part.querySelector(`[data-assigned-focus="${kept}"]`)?.focus();
}

/** Follow-through `f`'s card: what it follows and until when, where it stands, its runs and
 * looks, its next look and its deadline (or when it ended), why and what showed it was done;
 * then its Extend… form when open, and Extend… and Stop while it follows. */
function inboxAssignedFollowNode(f) {
  const id = `inbox-assigned-f-${f.id}`;
  const busy = inboxState.assignedBusy.get(f.id);
  const following = f.status === "following";
  const form = following ? inboxState.assignedForms.get(f.id) : null;
  const look = INBOX_FOLLOW_STATES[f.status] ?? { text: f.status, chip: "waiting" };
  const when = following ? [...inboxFollowWhen(f), `stops by ${stamp(f.deadline_ms)}`]
    : f.ended_ms ? [`ended ${stamp(f.ended_ms)}`] : [];
  const meta = [
    `${f.runs} of ${f.max_runs} ${f.max_runs === 1 ? "run" : "runs"}`,
    `${f.looks} ${f.looks === 1 ? "look" : "looks"}`,
    ...when,
  ].join(" · ");
  const button = (name, text, attrs) => inboxHold(el("button", {
    type: "button", class: "btn small", "data-assigned-focus": `${f.id}-${name}`, "aria-describedby": `${id}-what`, ...attrs,
  }, text), Boolean(busy), busy === "stop" && name === "stop");
  return el("li", { class: "inbox-follow", "data-follow": f.id, "data-state": f.status },
    el("div", { class: "inbox-follow-top" },
      el("span", { class: "inbox-follow-what", id: `${id}-what`, tabindex: "-1", "data-assigned-focus": `${f.id}-what` },
        ...wholeWords(`${f.what} until ${f.until_shown}`)),
      ...inboxStatusParts(look.chip, look.text)),
    el("p", { class: "task-meta" }, ...wholeWords(meta)),
    f.why ? el("p", { class: "muted small" }, ...wholeWords(inboxSentence(f.why))) : null,
    f.evidence ? el("p", { class: "muted small" }, ...wholeWords(inboxSentence(`What showed it: ${f.evidence}`))) : null,
    form ? inboxAssignedExtendForm(f, form) : null,
    el("p", { class: "form-error", id: `${id}-error`, role: "alert", text: inboxState.assignedErrors.get(f.id) ?? "" }),
    following ? el("div", { class: "inbox-answer-buttons" },
      button("extend", "Extend…", {
        "aria-expanded": form ? "true" : "false", "aria-controls": `${id}-extend`, title: "Give it more time or more runs",
        onclick: () => inboxAssignedToggleExtend(f),
      }),
      button("stop", busy === "stop" ? "Stopping…" : "Stop", { "data-icon": "stop", onclick: () => inboxAssignedStop(f) })) : null);
}

/** Focus on the assigned-work part's control `key`. */
function inboxAssignedFocus(key) {
  document.querySelector(`#inbox-assigned [data-assigned-focus="${key}"]`)?.focus();
}

/** Keeps follow-through `follow` as the agent answered with it, here and under its request in
 * the Inbox panel. */
function inboxAssignedKeep(follow) {
  if (!follow) return;
  const follows = inboxState.assigned?.follows ?? [];
  const at = follows.findIndex((x) => x.id === follow.id);
  if (at >= 0) follows[at] = follow;
  inboxKeepFollow(follow);
  renderInbox();
}

/** Opens follow-through `f`'s Extend… form, or closes it. */
function inboxAssignedToggleExtend(f) {
  if (inboxState.assignedForms.has(f.id)) {
    inboxAssignedCloseExtend(f);
    return;
  }
  inboxState.assignedForms.set(f.id, { hours: "", runs: "", busy: false, error: "" });
  inboxState.assignedErrors.delete(f.id);
  renderInboxAssigned();
  inboxAssignedFocus(`${f.id}-hours`);
}

/** Closes follow-through `f`'s Extend… form, unless it saves, focus going back to Extend…. */
function inboxAssignedCloseExtend(f) {
  if (inboxState.assignedForms.get(f.id)?.busy) return;
  inboxState.assignedForms.delete(f.id);
  renderInboxAssigned();
  inboxAssignedFocus(`${f.id}-extend`);
}

/** Follow-through `f`'s Extend… form: more hours and more runs, each with its bound, then
 * Cancel and Extend; Escape closes it. */
function inboxAssignedExtendForm(f, form) {
  const id = `inbox-assigned-f-${f.id}`;
  const latest = f.started_ms + INBOX_FOLLOW_MAX_HOURS * 3600 * 1000;
  const number = (name, label, hint) => {
    const input = el("input", {
      type: "number", min: "0", step: "1", inputmode: "numeric", id: `${id}-${name}`, value: form[name],
      "data-assigned-focus": `${f.id}-${name}`, disabled: form.busy, "aria-describedby": `${id}-${name}-hint ${id}-extend-error`,
    });
    input.addEventListener("input", () => {
      form[name] = input.value;
    });
    return el("div", { class: "field" },
      el("label", { for: input.id, text: label }),
      input,
      el("span", { class: "muted small", id: `${id}-${name}-hint`, text: hint }));
  };
  const node = el("form", { class: "inbox-answer-form", id: `${id}-extend`, novalidate: true, "aria-label": `Extend the follow-through of ${f.what}` },
    el("div", { class: "form-grid" },
      number("hours", "More hours", `Never past ${stamp(latest)}, 14 days after it started.`),
      number("runs", "More runs", `It has ${f.max_runs}; never more than 100.`)),
    el("p", { class: "form-error", id: `${id}-extend-error`, role: "alert", text: form.error }),
    el("div", { class: "form-actions" },
      inboxHold(el("button", { type: "button", class: "btn small", "data-assigned-focus": `${f.id}-extend-cancel`, onclick: () => inboxAssignedCloseExtend(f) }, "Cancel"), form.busy),
      inboxHold(el("button", { type: "submit", class: "btn small primary", "data-assigned-focus": `${f.id}-extend-save` }, form.busy ? "Extending…" : "Extend"), form.busy, true)));
  node.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxAssignedExtend(f);
  });
  node.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || form.busy) return;
    e.preventDefault();
    e.stopPropagation();
    inboxAssignedCloseExtend(f);
  });
  return node;
}

/** Extends follow-through `f` by the hours and runs its form asks for: whole numbers, not both
 * none. Extend says "Extending…" meanwhile; a refusal shows in the form in the agent's words,
 * keeping what was typed. */
async function inboxAssignedExtend(f) {
  const form = inboxState.assignedForms.get(f.id);
  if (!form || form.busy) return;
  const hours = inboxWhole(form.hours);
  const runs = inboxWhole(form.runs);
  const wrong = hours === null ? "hours" : runs === null ? "runs" : !hours && !runs ? "hours" : null;
  if (wrong) {
    form.error = hours === null || runs === null ? "Give whole numbers of hours and runs." : "Give the hours or the runs to add.";
    renderInboxAssigned();
    inboxAssignedFocus(`${f.id}-${wrong}`);
    return;
  }
  const body = {};
  if (hours) body.hours = hours;
  if (runs) body.runs = runs;
  form.busy = true;
  form.error = "";
  inboxState.assignedBusy.set(f.id, "extend");
  renderInboxAssigned();
  try {
    const answer = await api(`/api/inbox/follows/${encodeURIComponent(f.id)}/extend`, { method: "POST", body: JSON.stringify(body) });
    inboxState.assignedForms.delete(f.id);
    inboxState.assignedBusy.delete(f.id);
    inboxAssignedKeep(answer.follow);
    renderInboxAssigned();
    inboxAssignedFocus(`${f.id}-extend`);
    toast(`Extended the follow-through of ${f.what}`);
  } catch (err) {
    inboxState.assignedBusy.delete(f.id);
    form.busy = false;
    form.error = err.message;
    renderInboxAssigned();
    inboxAssignedFocus(`${f.id}-${err.body?.field === "runs" ? "runs" : "hours"}`);
  }
}

/** Stops follow-through `f` once the owner confirms: it looks and reports no more. Stop says
 * "Stopping…" meanwhile; a refusal shows on its card, in the agent's words. */
async function inboxAssignedStop(f) {
  if (inboxState.assignedBusy.has(f.id)) return;
  const ok = await confirmDialog({
    title: `Stop following ${f.what} through?`,
    body: "It looks no more, and reports nothing more on the issue or work item. Its plan runs on.",
    confirm: "Stop follow-through",
    danger: true,
    irreversible: true,
    focusFallback: () => document.querySelector(`#inbox-assigned [data-assigned-focus="${f.id}-stop"]`) ?? $("#inbox-assigned-h"),
  });
  if (!ok) return;
  inboxState.assignedBusy.set(f.id, "stop");
  inboxState.assignedErrors.delete(f.id);
  renderInboxAssigned();
  let stopped = false;
  try {
    const answer = await api(`/api/inbox/follows/${encodeURIComponent(f.id)}/stop`, { method: "POST" });
    inboxAssignedKeep(answer.follow);
    stopped = true;
  } catch (err) {
    inboxState.assignedErrors.set(f.id, err.message);
  } finally {
    inboxState.assignedBusy.delete(f.id);
    renderInboxAssigned();
  }
  inboxAssignedFocus(`${f.id}-${stopped ? "what" : "stop"}`);
}

/** `by`, names by host or members by repository, one a line as the dialog takes them:
 * "github.com: alice-gh, alice". */
function inboxAssignedLines(by) {
  return Object.entries(by ?? {}).map(([key, names]) => `${key}: ${names.join(", ")}`).join("\n");
}

/** The dialog's lines `text` as names by host or members by repository: each line a key, a
 * colon (not one of a URL's "://") and its names, separated by commas; a key without names is
 * left out. `{ by }`, or `{ wrong }`, the first line that isn't one. */
function inboxAssignedParse(text) {
  const by = {};
  for (const raw of String(text ?? "").split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    const m = /^(.+?)\s*:(?!\/\/)\s*(.*)$/.exec(line);
    if (!m) return { wrong: line };
    const names = m[2].split(",").map((name) => name.trim()).filter(Boolean);
    if (names.length) by[m[1]] = [...(by[m[1]] ?? []), ...names];
  }
  return { by };
}

/** Opens the assigned-work settings dialog from `opener`, filled with the settings as the agent
 * last answered them (none when they aren't valid). */
function openInboxAssigned(opener) {
  const answer = inboxState.assigned;
  if (!answer) return;
  prepareDialog("#inbox-assigned-dialog");
  const settings = answer.settings ?? {};
  inboxAssignedClearErrors();
  $("#inbox-assigned-only").checked = Boolean(settings.work_repositories_only);
  $("#inbox-assigned-me").value = inboxAssignedLines(settings.me);
  $("#inbox-assigned-members").value = inboxAssignedLines(settings.members);
  inboxState.assignedOpener = opener;
  $("#inbox-assigned-dialog").showModal();
  $("#inbox-assigned-only").focus();
}

/** Clears the dialog's errors. */
function inboxAssignedClearErrors() {
  for (const node of document.querySelectorAll("#inbox-assigned-form .form-error")) node.textContent = "";
  for (const node of document.querySelectorAll("#inbox-assigned-form [aria-invalid]")) node.removeAttribute("aria-invalid");
}

/** Says `message` under the dialog's field `field` ("me" or "members"), marks it and focuses it. */
function inboxAssignedInvalid(field, message) {
  $(`#inbox-assigned-${field}-error`).textContent = message;
  const control = $(`#inbox-assigned-${field}`);
  control.setAttribute("aria-invalid", "true");
  control.focus();
}

/** Saves the dialog's settings whole with PUT /api/inbox/assigned-work: what it leaves out goes.
 * A line that isn't one is said under its field, sending nothing. Its button says "Saving…"
 * meanwhile; a refusal shows under the field the agent names, in its words, keeping what was
 * typed. */
async function submitInboxAssigned(e) {
  e.preventDefault();
  const save = $("#inbox-assigned-save");
  if (save.disabled || buttonBusy(save)) return;
  inboxAssignedClearErrors();
  const me = inboxAssignedParse($("#inbox-assigned-me").value);
  if (me.wrong !== undefined) {
    inboxAssignedInvalid("me", `Write a host, a colon, then your names there: “${me.wrong}” isn't one.`);
    return;
  }
  const members = inboxAssignedParse($("#inbox-assigned-members").value);
  if (members.wrong !== undefined) {
    inboxAssignedInvalid("members", `Write a repository, a colon, then its members: “${members.wrong}” isn't one.`);
    return;
  }
  const body = { work_repositories_only: $("#inbox-assigned-only").checked, me: me.by, members: members.by };
  try {
    inboxState.assigned = await busyButton(save, "Saving…", () => api("/api/inbox/assigned-work", { method: "PUT", body: JSON.stringify(body) }));
    inboxState.assignedError = "";
    renderInboxAssigned();
    $("#inbox-assigned-dialog").close();
    const answer = inboxState.assigned;
    const warned = (answer?.unknown_members?.length ?? 0) + (answer?.members_error ? 1 : 0) + (answer?.handler_error ? 1 : 0);
    toast(warned
      ? `Saved the assigned-work settings, with ${warned === 1 ? "a warning" : `${warned} warnings`} under Assigned work`
      : "Saved the assigned-work settings");
  } catch (err) {
    const field = String(err.body?.field ?? "").split(".")[0];
    if (field === "me" || field === "members") inboxAssignedInvalid(field, err.message);
    else showRequestError($("#inbox-assigned-dialog-error"), err);
  }
}

/** Wires the assigned-work part and its dialog (guarded with the page's others). */
function initInboxAssigned() {
  whenSettingsReady(() => {
    $("#inbox-assigned-change").addEventListener("click", (e) => openInboxAssigned(e.currentTarget));
    $("#inbox-assigned-add").addEventListener("click", (e) => addInboxAssignedHandler(e.currentTarget));
  });
  onDialogReady("#inbox-assigned-dialog", () => {
    $("#inbox-assigned-form").addEventListener("submit", submitInboxAssigned);
    // As the handler dialog's: enabled only once its form is wired (#2563).
    $("#inbox-assigned-save").disabled = false;
    $("#inbox-assigned-cancel").addEventListener("click", () => $("#inbox-assigned-dialog").close());
    for (const id of ["me", "members"]) {
      $(`#inbox-assigned-${id}`).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
    $("#inbox-assigned-dialog").addEventListener("close", () => {
      const opener = inboxState.assignedOpener;
      inboxState.assignedOpener = null;
      const back = opener?.isConnected && !opener.hidden ? opener : null;
      (back ?? $("#inbox-assigned-h"))?.focus({ preventScroll: Boolean(back) });
    });
  });
}

/** Wires Settings › Inbox › Inbox actions and its dialog (guarded with the page's others). */
function initInboxHandlers() {
  whenSettingsReady(() => $("#inbox-handler-add").addEventListener("click", (e) => openInboxHandler(null, e.currentTarget)));
  onDialogReady("#inbox-handler-dialog", () => {
    $("#inbox-handler-form").addEventListener("submit", submitInboxHandler);
    // Save stays disabled in the page until its form is wired, so it can't close the dialog as if
    // it had saved (#2563).
    $("#inbox-handler-save").disabled = false;
    $("#inbox-handler-cancel").addEventListener("click", () => $("#inbox-handler-dialog").close());
    $("#inbox-handler-skill-search").addEventListener("input", inboxHandlerShowSkills);
    $("#inbox-handler-skill-all").addEventListener("click", () => {
      const button = $("#inbox-handler-skill-all");
      button.setAttribute("aria-expanded", String(button.getAttribute("aria-expanded") !== "true"));
      inboxHandlerShowSkills();
    });
    $("#inbox-handler-follow").addEventListener("change", inboxHandlerSyncFollow);
    $("#inbox-handler-until").addEventListener("change", inboxHandlerSyncFollow);
    $("#inbox-handler-builtin").addEventListener("change", inboxHandlerPickBuiltin);
    for (const id of ["kind", "about", "instructions", "condition", "every", "for", "runs", "model-calls", "workiq-calls", "looks",
      "max-lines", "max-files", "reviews", "squad"]) {
      $(`#inbox-handler-${id}`).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
    $("#inbox-handler-until").addEventListener("change", (e) => e.target.removeAttribute("aria-invalid"));
    $("#inbox-handler-about").addEventListener("input", (e) => {
      inboxState.handlerAboutTyped = Boolean(e.target.value.trim());
    });
    // The Rule of Two's legs follow what the handler is given (#2668): a policy's note at once, the
    // agent's legs once the owner pauses. The skill search only finds skills.
    for (const type of ["input", "change"]) {
      $("#inbox-handler-form").addEventListener(type, (e) => {
        if (e.target?.id === "inbox-handler-skill-search") return;
        inboxHandlerSyncRuleNotes();
        inboxHandlerRuleLater();
      });
    }
    // Back to the button that opened it, or to the Change… of the handler it saved (or changed,
    // when the list was drawn again meanwhile).
    $("#inbox-handler-dialog").addEventListener("close", () => {
      clearTimeout(inboxState.ruleOfTwoTimer);
      inboxState.ruleOfTwoSeq += 1;
      const saved = inboxState.handlerSaved;
      const opener = inboxState.handlerOpener;
      const editing = inboxState.handlerEditing?.kind;
      inboxState.handlerEditing = null;
      inboxState.handlerOpener = null;
      inboxState.handlerSaved = null;
      const change = (kind) => (kind ? document.querySelector(`#inbox-handlers [data-handler="${kind}"] [data-handler-change]`) : null);
      // Opened from an Inbox group's fix (#2893): back to it, drawn again with what was saved.
      const group = opener?.closest?.("[data-group]")?.dataset.group;
      if (group) {
        renderInbox({ still: true });
        const fix = $(`#inbox-list [data-group="${group}"] [data-inbox-focus="fix"]`);
        (fix ?? $(`#inbox-list [data-row="group:${group}"]`) ?? $("#inbox-h"))?.focus({ preventScroll: Boolean(fix) });
        return;
      }
      const target = change(saved) || (opener?.isConnected ? opener : null) || change(editing) || $("#inbox-handler-add");
      // The page stays where it was behind the dialog, though the button is partly out of view
      // (#4551); only a handler just added is scrolled to, as its card may be anywhere.
      target?.focus({ preventScroll: Boolean(editing) || !saved });
    });
  });
}

/** Wires the panel's fold and the settings dialog (guarded with the page's other dialogs). */
function initInbox() {
  // A fold draws its rows only while open (#3184): opening or closing one draws the panel again.
  for (const [fold, list, name] of [[null, $("#inbox-list")], ...inboxFolds()]) {
    fold?.addEventListener("toggle", () => {
      const key = `${name}Open`;
      if (!fold.hidden && inboxState[key] !== fold.open) {
        inboxState[key] = fold.open;
        return renderInbox();
      }
      if (name === "archived") inboxSyncSelection();
      inboxSyncReading();
    });
    const more = list.nextElementSibling.querySelector("button");
    more.addEventListener("click", () => inboxShowMore(list, more));
    list.addEventListener("keydown", inboxRowKeys);
    // A row the owner tabbed or clicked to is its list's tab stop from then on.
    list.addEventListener("focusin", (e) => {
      if (e.target.matches?.(".inbox-pick")) inboxState.cursor = e.target.dataset.pickRow;
      else if (e.target.matches?.(".inbox-row-open, .inbox-group-toggle")) inboxState.cursor = e.target.dataset.row;
      else return;
      inboxRove();
    });
  }
  // The bulk actions on the checked requests (#2893), and Snooze (#2621).
  $("#inbox-bulk-snooze").addEventListener("click", (e) => inboxSnoozeChecked(e.currentTarget));
  $("#inbox-bulk-ignore").addEventListener("click", () => inboxBulkAct("ignore"));
  $("#inbox-bulk-triage").addEventListener("click", () => inboxBulkAct("triage"));
  $("#inbox-bulk-mark-done").addEventListener("click", () => inboxBulkAct("done"));
  // Archive and Delete (#3523), and Delete all under Ignored, Archived and done elsewhere.
  $("#inbox-bulk-archive").addEventListener("click", () => inboxBulkAct("archive"));
  $("#inbox-bulk-unarchive").addEventListener("click", () => inboxBulkAct("unarchive"));
  $("#inbox-bulk-delete").addEventListener("click", () => inboxBulkAct("delete"));
  for (const button of document.querySelectorAll("#inbox-panel [data-delete-state]")) {
    button.addEventListener("click", () => inboxDeleteAll(button.dataset.deleteState, button));
  }
  $("#inbox-bulk-clear").addEventListener("click", inboxBulkClose);
  // The Inbox's states (#2621): Retry, and Clear filters when they hide every request.
  $("#inbox-retry").addEventListener("click", inboxRetry);
  $("#inbox-clear-filters").addEventListener("click", inboxClearFilters);
  // Paging, and the live updates that wait while the pointer or the focus is in the list (#2893).
  $("#inbox-fresh-show").addEventListener("click", inboxShowNew);
  const rows = $("#inbox-rows");
  rows.addEventListener("pointerenter", () => {
    inboxState.pointer = true;
  });
  rows.addEventListener("pointerleave", () => {
    inboxState.pointer = false;
    inboxCalmEnded();
  });
  // Once the focus has moved: a row drawn again keeps it in the list.
  rows.addEventListener("focusout", () => Promise.resolve().then(inboxCalmEnded));
  onDialogReady("#inbox-repo-dialog", () => {
    $("#inbox-repo-form").addEventListener("submit", submitInboxRepo);
    // As the handler dialog's: enabled only once its form is wired (#2563).
    $("#inbox-repo-save").disabled = false;
    $("#inbox-repo-cancel").addEventListener("click", () => $("#inbox-repo-dialog").close());
    $("#inbox-repo-add-channel").addEventListener("click", () => {
      const row = inboxChannelRow();
      $("#inbox-repo-channels").append(row);
      row.inputs.team.focus();
    });
    for (const radio of document.querySelectorAll('#inbox-repo-dialog input[name="inbox-repo-items"]')) {
      radio.addEventListener("change", syncInboxRepoItems);
    }
    for (const id of Object.values(INBOX_REPO_FIELDS)) {
      $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
    // Back to the button that opened it: drawn again meanwhile, found by its repository.
    $("#inbox-repo-dialog").addEventListener("close", () => {
      const name = inboxState.editing?.name;
      inboxState.editing = null;
      const opener = inboxState.opener?.isConnected ? inboxState.opener
        : [...document.querySelectorAll("#github [data-inbox-settings]")].find((b) => b.dataset.inboxSettings === name);
      opener?.focus({ preventScroll: true });
    });
  });
  if ($("#inbox-handler-dialog")) initInboxHandlers();
  if ($("#inbox-assigned-dialog")) initInboxAssigned();
  if ($("#inbox-snooze-dialog")) onDialogReady("#inbox-snooze-dialog", initInboxSnooze);
  // The Inbox's page (#3523): its address opens it, and leaving it closes it.
  if (typeof window !== "undefined") window.addEventListener("hashchange", () => inboxPageApply());
  inboxPageApply();
}

/** The Inbox's page's address (#3523): #inbox, #inbox?… (its toolbar's and find's parameters)
 * or #inbox/<request id>, as { id } (null without a request); null for another address. */
function inboxPageRoute(hash) {
  const m = /^#inbox(?:\/([^?]*))?(?:\?.*)?$/.exec(hash ?? "");
  if (!m) return null;
  if (!m[1]) return { id: null };
  try {
    return { id: decodeURIComponent(m[1]) };
  } catch {
    return { id: m[1] };
  }
}

/** The address of the Inbox's page with request `id` selected, or of the page alone (null). */
function inboxPageHash(id = null) {
  return id ? `#inbox/${encodeURIComponent(id)}` : "#inbox";
}

/** Whether the Inbox's page shows (#3523). */
function inboxPageShown() {
  const page = $("#inbox-page");
  return Boolean(page) && !page.hidden;
}

/** The links that open the Inbox's page: the pane tabs', the Tasks pane head's, and its line's. */
function inboxPageOpeners() {
  return ["#inbox-tab-open", "#tasks-pane-inbox", "#inbox-line-open"].map((sel) => $(sel)).filter(Boolean);
}

/** Whether `hash` is another page's, which hides the panes itself: Settings, Get started or the
 * plan editor, or one of them shows. */
function inboxElsewhere(hash) {
  if (/^#settings(?:\/|$)/.test(hash) || hash === "#start") return true;
  if (typeof planEditorRoute === "function" && planEditorRoute(hash)) return true;
  return ["settings", "start", "plan-editor-page"].some((id) => document.getElementById(id)?.hidden === false);
}

/** Opens or closes the Inbox's page as the address says (#3523): #inbox opens it in place of
 * the panes, as Settings does, with its heading focused; #inbox/<request> also selects that
 * request once the Inbox is read, reading it whole when the pages read don't hold it. The page
 * reads the Inbox only while it shows (#3182): a read put off while it was closed runs as it
 * opens. Another address closes it, giving the focus back to what opened it, and Needs you
 * reads again what waits on the owner. */
function inboxPageApply() {
  const page = $("#inbox-page");
  if (!page || typeof location === "undefined") return;
  const route = inboxPageRoute(location.hash);
  const main = document.querySelector(".layout");
  const was = !page.hidden;
  if (!route) {
    if (!was) return;
    page.hidden = true;
    page.removeAttribute("data-reading");
    for (const link of inboxPageOpeners()) link.removeAttribute("aria-current");
    const elsewhere = inboxElsewhere(location.hash);
    if (main && !elsewhere) main.hidden = false;
    const opener = inboxState.pageOpener;
    inboxState.pageOpener = null;
    inboxState.revealPending = null;
    if (!elsewhere && (page.contains(document.activeElement) || document.activeElement === document.body || !document.activeElement)) {
      const usable = opener?.isConnected && opener !== document.body && !opener.closest?.("[hidden], dialog:not([open])");
      (usable ? opener : $("#composer-input"))?.focus();
    }
    // The panes show again: their lists read what waited, and Needs you what waits on you.
    if (typeof readsShown === "function") readsShown();
    loadInboxAsked();
    return;
  }
  page.hidden = false;
  if (main) main.hidden = true;
  for (const link of inboxPageOpeners()) link.setAttribute("aria-current", "page");
  if (!was) {
    const active = document.activeElement;
    inboxState.pageOpener = active && active !== document.body && !page.contains(active) ? active : null;
  }
  inboxState.revealPending = route.id;
  inboxSyncReading();
  if (!was) $("#inbox-h")?.focus();
  // A read put off while the page was closed (#3182) runs now; else the page draws what it read.
  const waiting = typeof listReads === "function" && listReads().has("inbox");
  if (waiting && typeof readsShown === "function") readsShown();
  else if (route.id && inboxState.info) inboxRevealNow();
}

/** Selects the request the address #inbox/<request> waits for, once the Inbox is read: from the
 * pages read, or read whole for it first. */
async function inboxRevealNow() {
  const id = inboxState.revealPending;
  if (!id) return;
  if (await inboxRevealRead(id)) renderInbox();
  inboxRevealDue();
}

/** Reads request `id` whole and adds it to the pages read, when they don't hold it (#3182):
 * whether it added it. */
async function inboxRevealRead(id) {
  const info = inboxState.pending ?? inboxState.info;
  if (!inboxPaged(info) || (info.requests ?? []).some((r) => r.id === id)) return false;
  const gone = (inboxState.askedGone ??= new Set());
  if (gone.has(id)) return false;
  const items = await inboxReadRequests([id], gone);
  if (!items.length) return false;
  inboxAddRequests(items);
  return true;
}

/** Selects the request the address waits for, if the Inbox's page shows and the list holds it,
 * and focuses its row, or on a phone, where it shows in place of the list, its reading pane; a
 * request the Inbox doesn't have leaves the list as it is. */
function inboxRevealDue() {
  const id = inboxState.revealPending;
  if (!id || !inboxPageShown() || !inboxState.info) return;
  inboxState.revealPending = null;
  const all = [...(inboxState.info.requests ?? []), ...(inboxFoundView()?.requests ?? [])];
  if (!all.some((r) => r.id === id)) return;
  inboxReveal(id);
  inboxFocusRow(id);
  if (inboxState.selected === id && inboxPhone()) $(`#inbox-${id}-reading`)?.focus();
}

/** Keeps what Needs you shows of the Inbox while its page was closed (inboxState.asked) as fresh
 * as the requests the page read: each one it holds takes their place. */
function inboxAskedFresh() {
  if (!inboxState.asked.size) return;
  for (const r of inboxState.info?.requests ?? []) {
    if (inboxState.asked.has(r.id)) inboxState.asked.set(r.id, r);
  }
}
