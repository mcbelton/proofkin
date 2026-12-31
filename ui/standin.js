// Proofkin web UI: the Stand-in card (docs/stand-in.md). It shows whether the stand-in is on,
// when you count as away and whether you are now, and the label its replies carry; and, in
// Messages (#2749), the questions it took a message for, which wait for you until you answer
// them (sending your answer to the asker, saving it to a topic as an FAQ entry, or both) or mark
// them done, with their count by the card's title, and its log, newest first, each question once,
// in two views with a search, a filter by decision, and a reading pane beside the list, where
// Answer… and Edit… open a reply under the stand-in's response, kept per message in memory
// only, hidden and resumed as the owner reads other messages, never sent by picking a row.
// Its dialog
// changes every setting `proofkin standin` changes, through /api/standin, with each error
// next to the field the server names (picking the model and the stand-in agent from what
// /api/standin/choices lists), your name and your away message among them; sets where it
// listens (picking chats, teams and
// channels found through /api/standin/chats and /api/standin/teams) through
// /api/standin/listening; and tries a question as `proofkin standin ask` does,
// keeping nothing, saying what is missing for an answer and opening where to add it. The log,
// the digest and Try it show each answer's confidence score with how each signal counted and
// the thresholds that applied; Topics and Where it listens set those thresholds, and General
// whether askers see the confidence label. Right and Wrong mark each answer in the digest and
// the log (/api/standin/log/{id}/mark), which the topic's next scores count. An answer held as
// a draft waits under Waiting for you, where Send, Edit… and Discard act on it
// (/api/standin/queue/{id}/send|edit|discard). Each tab is in sections (#1849,
// docs/ux-guidelines.md), its short lists (never-answer subjects, mention names) as chips, and
// each form's footer says when it has unsaved changes. A topic being changed lists its sources
// (#1843: files, links and Microsoft 365 searches, /api/standin/topics/{name}/sources), adds
// one, reads one again, turns its weekly refresh on or off and removes it. Topics and each
// place set the tone the model writes replies in, with a style note, and each place what the
// stand-in does with the reaction it picks for a question that mentions you (#2038); Try it
// and the log show the written reply as it posts, and Waiting for you the suggested reactions,
// each dismissed through /api/standin/log/{id}/reaction/dismiss. Each place practices before
// it goes live (#1845): Where it listens sets its status (practice, live or paused), shows its
// score against the bar Who and limits sets, offers Go live once it meets it with Teams replies
// on, and says why a run sent it back to practice; Waiting for you lists what it would have
// answered there, graded through /api/standin/queue/{id}/grade; and Try it shows the runs of
// each place's eval cases (/api/standin/evals). Where it listens also learns from a place
// (#1844, /api/standin/learn): it starts a run on a chat, team or channel listed, shows its
// progress with Stop and why it ended, and approves, edits or rejects the FAQ entries it
// drafted, the approved ones joining the topic picked. Each place's row also opens Set up
// answering here (#1847, ui/standin-setup.js), the guided flow through its settings, and says
// where that flow was left. The digest (#1848) has a section per
// place with its status and what the stand-in decided there, and its knowledge gaps grouped by
// subject, each with Add a source… (Set up… › Topics, on the topic's sources) and Answer and
// save as FAQ… (/api/standin/digest/gaps/answer). It also sets your
// name in Settings › This agent › Your name, through /api/profile/name. Uses app.js helpers:
// $, el, api, toast, stamp, confirmDialog, externalLink, providerLabel, wholeWords,
// attachLimits, imageBase64 and openKbImport.
"use strict";

const standinState = {
  info: null, infoReading: null, tab: "general", editing: null, opener: "standin-open",
  // The queue and the log as /api/standin/queue and /api/standin/log last answered, and how
  // many rows of Messages (of the view, decision and search picked) show; the digest as
  // /api/standin/digest last answered; and which confidence scores are unfolded, by where they
  // show and the question's ID, so showing the lists again keeps them so.
  queue: null, log: null, logShown: 20, digest: null, scoresOpen: new Set(),
  queuePath: null, queueTotal: null, queueAll: null, queuePages: new Map(), queueMore: null,
  // How many of all the messages that wait have questions for you (#3801), as the queue's last
  // read counted them.
  queueAsking: 0,
  digestOpen: false, digestDetail: null, digestRead: null,
  // The log is read by pages (#3182), the server filtering and searching it: the path of the
  // first page `log` answers (the decision picked and the words searched for), the next page's
  // cursor and when the oldest row read was asked, by that path, and how many messages the log
  // keeps of every decision, as the last read without a search or a filter answered.
  logPath: null, logPages: new Map(), logAll: null, logMore: null,
  // The messages read in full as the reading pane opened them (#3182), by ID: { entry, summary }
  // (the row's summary it was read for, so a change to the row reads it again) or { error }; and
  // the reads that run.
  details: new Map(), detailReads: new Map(),
  // Messages (#2749): the view ("waiting" or "all"; null until the queue is read, which picks
  // Waiting for you when something waits), the ID of the message the reading pane shows, its
  // folds the owner unfolded (by kind and ID: reasons, sources, diagnostics), and where the list
  // was scrolled when a narrow card swapped it for the reading pane.
  view: null, selected: null, foldsOpen: new Set(), listScroll: 0,
  // The page's address names the message shown (#3801): the ID it last named, and the message
  // opened from it that no row read lists, read on its own ({ id, entry, error, reading }).
  addressed: null, linked: null,
  // The reactions the stand-in suggested for questions that mention you, which wait under
  // Waiting for you until you dismiss them, as /api/standin/queue last answered.
  reactions: null, reactionPage: null,
  // Where it listens: the listed chats, teams and channels as the tab edits them until they
  // are saved, and what the last search found ({ what, items, channels: team ID → channels });
  // and why questions get only take-a-message replies in each channel listed since the dialog
  // opened, by its team's and its own IDs (see standinReadersKey).
  listening: null, found: null, readers: {},
  // Whether Polls' table of the chats and channels read (Show reads…) is open.
  readsOpen: false,
  // Where it listens' mention names, as its chips show them until they are saved.
  mentions: [],
  // The topic form as it was filled (see standinTopicNow), to tell when it has changed.
  topicFilled: null,
  sourceQueryFilled: "",
  // What a topic's sources keep to (src/standin/sources.rs), as the sources routes last said.
  sourceLimits: { sources: 20, chars: 64000 },
  // What General's Model and Stand-in agent pickers offer, as /api/standin/choices answered
  // (null while it lists them), that request, and why it failed.
  choices: null, choosing: null, choicesError: null,
  // Your name as /api/profile/name (or /api/standin's `name`) last answered it, null until
  // read, and whether Settings › This agent › Your name is saving it.
  name: null, nameSaving: false,
  // The runs of the places' eval cases, newest first, as /api/standin/evals last answered
  // (null until read, or when reading them failed), and that request.
  evals: null, evalsLoading: null,
  // Learn from this place (#1844): what GET /api/standin/learn last answered (null until
  // read), that request, the timer that reads it again while a run goes, the draft being
  // edited ({ id, question, answer } as typed), and the topic picked for approved entries.
  learn: null, learnLoading: null, learnTimer: null, learnEditing: null, learnTopic: null,
};

// The control (or group) each field the server names in an error belongs to.
const STANDIN_FIELDS = {
  enabled: "standin-enabled",
  away: "standin-away",
  label: "standin-label",
  away_message: "standin-away-message",
  model: "standin-model",
  agent: "standin-agent",
  retention: "standin-retention",
  digest_daily: "standin-digest-daily",
  confidence_label: "standin-confidence-label",
  audience: "standin-audience",
  "audience.everyone": "standin-audience",
  "audience.allow": "standin-allow",
  "audience.deny": "standin-deny",
  labels: "standin-labels",
  escalation: "standin-esc-name",
  "escalation.name": "standin-esc-name",
  "escalation.teams_user": "standin-esc-user",
  limits: "standin-per-day",
  "limits.per_asker_per_day": "standin-per-day",
  "limits.chat_cooldown": "standin-cooldown",
  go_live: "standin-least-graded",
  "go_live.least_graded": "standin-least-graded",
  "go_live.share_passed": "standin-share-passed",
  "draft_sources.memory": "standin-drafts-own",
  "draft_sources.knowledge": "standin-drafts-own",
  "draft_sources.mcp": "standin-drafts-mcp",
  "draft_sources.skills": "standin-drafts-skills",
  name: "standin-topic-name",
  about: "standin-topic-about",
  knowledge: "standin-topic-knowledge",
  skills: "standin-topic-skills",
  mcp: "standin-topic-mcp",
  mode: "standin-topic-mode",
  expert: "standin-topic-expert",
  post_at: "standin-topic-post-at",
  draft_at: "standin-topic-draft-at",
  fresh_days: "standin-topic-fresh-days",
  tone: "standin-topic-tone",
  style: "standin-topic-style",
  subject: "standin-never-subject",
  asker: "standin-try-asker",
  question: "standin-try-question",
  place: "standin-try-place",
};

// The General tab's controls by the fields the server names: its `name` is your name, not a
// topic's.
const STANDIN_GENERAL_FIELDS = { ...STANDIN_FIELDS, name: "standin-owner-name" };

const STANDIN_AWAY = {
  auto: "Follows your Outlook automatic replies",
  on: "Always away",
  off: "Never away",
};

const STANDIN_DECISIONS = {
  answer: ["Answers", "badge ok"],
  clarify: ["Asks a clarifying question", "badge neutral"],
  "take-message": ["Takes a message", "badge"],
  skip: ["No reply", "badge neutral"],
  "answer-candidate": ["Left to the model", "badge neutral"],
};

const STANDIN_MODEL_HINT = "The model that picks the topic and answers: the profile's default, or one its provider offers.";
const STANDIN_AGENT_HINT = "A factory agent made from the stand-in template and released: it answers by its active release's instructions, on that release's model. None: the built-in instructions, on the model above.";

// The skills that suit answering questions, by what each is for (skills/*.md): the Topics
// tab offers these first, and the rest through its search or Show all skills. Skills that
// write documents, plans or code, or that release, are left out.
const STANDIN_ANSWER_SKILLS = new Set([
  // Knowledge: what a codebase or a system is, how it runs and why it fails.
  "reverse-engineer", "build-run-discovery", "diagnose", "incident-debugging", "ops-insights",
  // Review: judging a change or a feature as a reviewer would.
  "code-review", "security-review", "privacy-review", "risk-review", "compliance-check",
  "production-readiness", "stakeholder-simulation",
]);

// The confidence score's signals by name, as the score lists them.
const STANDIN_SIGNALS = {
  routing: "Routing",
  coverage: "Coverage",
  grounding: "Grounding",
  sources: "Sources",
  history: "History",
};

// Where a threshold that applied comes from, in words.
const STANDIN_SET_BY = {
  topic: "the topic's",
  place: "the place's",
  default: "the default",
};

/// A confidence score in words: "84 of 100 (high)".
function standinScore(confidence) {
  return `${confidence.score} of 100 (${confidence.level})`;
}

/// How each signal of `confidence` counted, one to an item: its name, its points of its
/// weight, and why, in the server's words ("Routing 8 of 15: the model gave no confidence…").
function standinSignals(confidence) {
  return el("ul", { class: "plain-list standin-signals", role: "list" }, ...confidence.signals.map((signal) =>
    el("li", {},
      el("span", { class: "standin-signal", text: `${STANDIN_SIGNALS[signal.signal] ?? signal.signal} ${signal.points} of ${signal.weight}: ` }),
      ...wholeWords(signal.why))));
}

/// The thresholds that applied to an answer (`applied`), each with where it comes from: "Post
/// at 85 (the topic's), draft at 50 (the default)".
function standinApplied(applied) {
  const from = (by) => STANDIN_SET_BY[by] ?? by;
  return `Post at ${applied.post_at} (${from(applied.post_at_from)}), draft at ${applied.draft_at} (${from(applied.draft_at_from)})`;
}

/// An answer's confidence score, folded under its score: how each signal counted, then the
/// thresholds that applied (`applied`), if known. `key` (where it shows and the question's
/// ID) keeps it unfolded when the list shows again.
function standinScoreDetails(key, confidence, applied) {
  const details = el("details", { class: "standin-confidence small", open: standinState.scoresOpen.has(key) },
    el("summary", { text: `Confidence ${standinScore(confidence)}` }),
    standinSignals(confidence),
    applied ? el("p", { class: "muted", text: `${standinApplied(applied)}.` }) : null);
  details.addEventListener("toggle", () => {
    if (details.open) standinState.scoresOpen.add(key);
    else standinState.scoresOpen.delete(key);
  });
  return details;
}

/// A threshold or a number of days as typed: null when empty (the default), a number when it
/// is one, else the text, which the server refuses in its words.
function standinNumber(text) {
  const typed = String(text ?? "").trim();
  if (!typed) return null;
  return /^\d+$/.test(typed) ? Number(typed) : typed;
}

async function loadStandin() {
  const log = loadStandinLog();
  await loadStandinInfo();
  await log;
}

/// Reads the stand-in's settings and state (/api/standin) and shows them: whether it could.
/// Settings › Data and retention reads them this way when nothing read them yet (#3182), and
/// `infoReading` is the read that runs. A `live` read (the page's refresh) draws the card with
/// the others of its frame (#3184).
function loadStandinInfo({ live = false } = {}) {
  const read = (async () => {
    try {
      standinState.info = await api("/api/standin");
    } catch (err) {
      if (!settingsTemplate()) $("#standin")?.replaceChildren();
      settingReadMessage("#standin-card-error", `Couldn't read the stand-in: ${err.message}`);
      return false;
    } finally {
      if (standinState.infoReading === read) standinState.infoReading = null;
    }
    settingReadMessage("#standin-card-error", "");
    if (live && typeof requestRedraw === "function") requestRedraw("standin");
    else renderStandin();
    return true;
  })();
  standinState.infoReading = read;
  return read;
}

/// "a", "a and b", "a, b and c".
function standinJoin(items) {
  return items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/// Sets `node`'s text to `text`, each word with a hyphen or a slash in it (a name, stand-in,
/// take-a-message) whole on its line (wholeWords, #1395), as the dialog's sections wrap their
/// hints in narrower columns (#1849).
function standinWords(node, text) {
  node.replaceChildren(...wholeWords(text));
}

/// Whether you count as away now, in words, and where that comes from.
function standinAwayNow(away) {
  if (away.setting === "on") return "Yes: you set it to always";
  if (away.setting === "off") return "No: you set it to never";
  if (away.away) {
    const until = away.until_ms ? `until ${stamp(away.until_ms)}` : "with no end date";
    return `Yes: your automatic replies are on, ${until}`;
  }
  const replies = away.read?.replies;
  if (!replies) return "No: your automatic replies haven't been read yet";
  if (replies.status === "scheduled" && replies.start_ms > Date.now()) {
    return `No: your automatic replies start ${stamp(replies.start_ms)}`;
  }
  return "No: your automatic replies are off";
}

/// When the agent last polled your Teams chats, and by what kind of agent.
function standinLastPoll(polls) {
  if (!polls.last_ms) return "None yet: the agent polls your Teams chats only while it runs";
  const by = polls.service ? "by the agent's sign-in service" : "by an agent you started yourself";
  return `${stamp(polls.last_ms)}, ${by}`;
}

/// Notes on the polls: the chats and channels they read last, one overdue, the times the agent
/// wasn't running when polls were due, newest first, and the warning when it should poll but
/// doesn't run as a sign-in service.
function standinPollNotes(polls) {
  const notes = [];
  const read = polls.read ?? [];
  if (read.length) {
    const shown = read.slice(0, 3).map((place) => `${place.name}, ${stamp(place.at_ms)}`);
    const more = read.length > 3 ? `; and ${read.length - 3} more` : "";
    notes.push(el("p", { class: "muted small", text: `It read, last first: ${shown.join("; ")}${more}.` }));
  }
  if (polls.problem) notes.push(el("p", { class: "small warn-text", text: polls.problem }));
  if (polls.overdue_ms) {
    notes.push(el("p", { class: "small warn-text", text: `No poll since one was due ${stamp(polls.overdue_ms)}: the agent isn't running, or its machine is asleep or off.` }));
  }
  if (polls.hosting) notes.push(el("p", { class: "small warn-text", text: `${polls.hosting}.` }));
  if (polls.gaps.length) {
    const shown = polls.gaps.slice(0, 3).map((gap) => `${stamp(gap.from_ms)} to ${stamp(gap.to_ms)}`);
    const more = polls.gaps.length > 3 ? ` and ${polls.gaps.length - 3} earlier` : "";
    notes.push(el("p", { class: "muted small", text: `Not running when polls were due: ${shown.join("; ")}${more}.` }));
  }
  return notes;
}

function renderStandin() {
  const info = standinState.info;
  if (!info || deferUntilSettings(renderStandin)) return;
  // Its settings changed since they were drawn: their history is read again (#2622). What it
  // read and polled last isn't a setting.
  if (typeof settingsHistoryWatch === "function") {
    const { polls: _polls, away: { read: _read, ...away } = {}, ...settings } = info;
    settingsHistoryWatch("standin.", { ...settings, away });
  }
  standinShowName(info.name);
  const toggle = $("#standin-toggle");
  toggle.hidden = false;
  toggle.textContent = info.enabled ? "Turn off" : "Turn on";
  const status = info.active ? "Answering now"
    : `Not answering now: ${standinJoin(info.inactive.map((why) => why.reason))}`;
  const away = info.away;
  const facts = el("dl", { class: "facts" },
    el("dt", { text: "Status" }),
    el("dd", {}, el("span", { class: info.enabled ? "badge ok" : "badge neutral", text: info.enabled ? "On" : "Off" }), ` ${status}`),
    el("dt", { text: "Away mode" }),
    el("dd", { text: STANDIN_AWAY[away.setting] ?? away.setting_shown }),
    el("dt", { text: "Away now" }),
    el("dd", { text: standinAwayNow(away) }),
    el("dt", { text: "Last poll" }),
    el("dd", { text: standinLastPoll(info.polls) }),
    el("dt", { text: "Label" }),
    el("dd", { text: info.label.text }),
    el("dt", { text: "Topics" }),
    el("dd", { text: info.topics.length ? info.topics.map((t) => t.name).join(", ") : "None yet" }));
  const notes = [];
  if (away.failing) {
    notes.push(el("p", { class: "small warn-text", text: `Reading your automatic replies fails since ${stamp(away.failing.since_ms)}: ${away.failing.why}` }));
  }
  if (away.read) notes.push(el("p", { class: "muted small", text: `Automatic replies last read ${stamp(away.read.at_ms)}.` }));
  notes.push(...standinPollNotes(info.polls));
  $("#standin").replaceChildren(facts, ...notes);
  renderStandinDigest();
  if ($("#standin-dialog").open) {
    renderStandinTopics();
    renderStandinNever();
    renderStandinRead();
  }
}

// ---------- the dialog ----------

function selectStandinTab(name, focus = false) {
  standinState.tab = name;
  for (const tab of document.querySelectorAll("#standin-tabs [role=tab]")) {
    const on = tab.dataset.tab === name;
    tab.setAttribute("aria-selected", String(on));
    tab.tabIndex = on ? 0 : -1;
    $(`#${tab.getAttribute("aria-controls")}`).hidden = !on;
    if (on && focus) tab.focus();
  }
}

async function openStandin(tab, opener) {
  try {
    standinState.info = await api("/api/standin");
  } catch (err) {
    $("#standin-card-error").textContent = `Couldn't read the stand-in: ${err.message}`;
    return;
  }
  prepareDialog("#standin-dialog");
  $("#standin-card-error").textContent = "";
  standinState.opener = opener;
  renderStandin();
  for (const form of document.querySelectorAll("#standin-dialog form")) standinClearErrors(form);
  standinLoadChoices();
  standinState.evalsLoading = standinLoadEvals();
  standinFillGeneral();
  standinFillRules();
  standinFillDrafts();
  standinFillTopic(null);
  $("#standin-never-subject").value = "";
  standinFillListening();
  $("#standin-find-text").value = "";
  $("#standin-find-status").textContent = "";
  standinState.found = null;
  standinState.readers = {};
  standinState.readsOpen = false;
  renderStandinFound();
  renderStandinTopics();
  renderStandinNever();
  renderStandinRead();
  // Adding a place is a section of its own, open while no place is listed.
  $("#standin-find-section").open = !STANDIN_LISTED_KINDS.some((kind) => standinState.listening[kind].length);
  standinClearErrors($("#standin-learn-section"));
  $("#standin-learn-experts").value = "";
  standinCheck("standin-learn-days", "30");
  standinState.learn = null;
  standinState.learnEditing = null;
  standinFillLearnTopics();
  renderStandinLearn();
  standinShowUnsaved();
  selectStandinTab(tab);
  $("#standin-dialog").showModal();
  standinState.learnLoading = standinLoadLearn();
  // Whether the model that answers for the stand-in takes images, as it is set now.
  standinTryImages()?.ask("standin=true", true);
  if (tab === "try") $("#standin-try-asker").focus();
  else $(`#standin-tab-${tab}`).focus();
}

/// The control the server's `field` names, if the form shows one.
function standinFieldId(field) {
  if (!field) return null;
  return STANDIN_FIELDS[field] ?? (field.startsWith("mcp.") ? "standin-topic-mcp" : null);
}

function standinClearErrors(form) {
  for (const p of form.querySelectorAll(".field-error")) p.textContent = "";
  for (const n of form.querySelectorAll('[aria-invalid="true"]')) n.removeAttribute("aria-invalid");
}

/// Shows `err` next to the field it names, in the server's words, and moves focus there;
/// an error that names no field of `form` shows in `formError`. `fields` maps the server's
/// field names to the form's controls, when they aren't the settings' (STANDIN_FIELDS).
function standinShowError(form, err, formError, fields = null) {
  const id = fields ? fields[err.body?.field] ?? null : standinFieldId(err.body?.field);
  const target = id ? document.getElementById(id) : null;
  if (!target || !form.contains(target)) {
    $(formError).textContent = err.message;
    return;
  }
  standinMarkError(target, err.message).focus();
}

/// Marks a field and returns the control to focus once all its form's errors are shown.
function standinMarkError(target, message) {
  $(`#${target.id}-error`).textContent = message;
  const group = target.localName === "fieldset";
  // A group's search box (the skills') isn't what is wrong.
  const controls = group ? target.querySelectorAll('input:not([type="search"]), textarea') : [target];
  for (const c of controls) c.setAttribute("aria-invalid", "true");
  return group ? target.querySelector("input:checked") ?? controls[0] ?? target : target;
}

/// Runs `work` with `button` busy and saying `busy` ("Saving…"), as busyButton does (#2670): it
/// keeps its focus, and another activation while it runs does nothing (its promise never
/// settles, so the caller doesn't act on it). `work` gets the button's idempotency key.
async function standinBusy(button, busy, work) {
  if (buttonBusy(button)) return new Promise(() => {});
  return busyButton(button, busy, work);
}

/// Holds `buttons` while a request beside them runs (#2670): aria-disabled, so they keep their
/// focus and say why, and a click, Enter or Space on them does nothing. Buttons already
/// aria-disabled (an option that doesn't apply) stay as they are. Returns what lets them go.
function standinHoldButtons(buttons) {
  const held = buttons.filter((b) => b && b.getAttribute("aria-disabled") !== "true");
  for (const b of held) {
    b.setAttribute("aria-disabled", "true");
    b.addEventListener("click", holdActivation, true);
    b.addEventListener("keydown", holdActivation, true);
  }
  return () => {
    for (const b of held) {
      b.removeEventListener("click", holdActivation, true);
      b.removeEventListener("keydown", holdActivation, true);
      b.removeAttribute("aria-disabled");
    }
  };
}

function standinChecked(name) {
  return document.querySelector(`input[name="${name}"]:checked`)?.value ?? null;
}

function standinCheck(name, value) {
  for (const radio of document.querySelectorAll(`input[name="${name}"]`)) radio.checked = radio.value === value;
}

/// A list typed with commas, its entries trimmed.
function standinSplit(text) {
  return text.split(",").map((s) => s.trim()).filter(Boolean);
}

function standinSame(a, b) {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

async function standinPut(body) {
  return api("/api/standin", { method: "PUT", body: JSON.stringify(body) });
}

// ---------- Your name ----------

/// Where the name the stand-in calls you without one of your own comes from, in words.
function ownerNameFrom(view) {
  return view.default_from === "workiq" ? "your Work IQ display name" : "this profile's name";
}

/// What an empty Your name field means, under the field: the name the stand-in falls back to,
/// shown in the field while it is empty.
function ownerNameHint(view) {
  return `Empty: the stand-in calls you ${view.default}, ${ownerNameFrom(view)}. Clearing it goes back to that name. It doesn't rename the profile ${view.profile}.`;
}

/// Fills `input` with your name as `view` has it (empty for none, the name it falls back to
/// shown in its place) and `hint` with what that means. What is typed stays unless `reset`
/// or it is what `before` had.
function ownerNameFill(input, hint, view, before, reset) {
  if (reset || !before || input.value.trim() === (before.set ?? "")) input.value = view.set ?? "";
  input.setAttribute("placeholder", view.default);
  hint.textContent = ownerNameHint(view);
}

/// Shows your name as /api/profile/name (or /api/standin's `name`) answers it, `view`, in
/// Settings › This agent › Your name. `reset` puts it back in the field, over what is typed.
function standinShowName(view, reset = false) {
  if (!view) return;
  const before = standinState.name;
  standinState.name = view;
  const input = $("#owner-name");
  if (!input) return;
  if (!before) $("#owner-name-error").textContent = "";
  ownerNameFill(input, $("#owner-name-hint"), view, before, reset);
  ownerNameControls();
}

/// Settings › This agent › Your name's controls: the field while it isn't saving, and Cancel
/// and Save name only once what is typed differs from your name.
function ownerNameControls() {
  const view = standinState.name;
  const saving = standinState.nameSaving;
  const input = $("#owner-name");
  input.disabled = !view || saving;
  const unchanged = !view || input.value.trim() === (view.set ?? "");
  $("#owner-name-cancel").disabled = saving || unchanged;
  const save = $("#owner-name-save");
  save.disabled = saving || unchanged;
  save.textContent = saving ? "Saving…" : "Save name";
}

/// Reads your name for Settings › This agent › Your name.
async function loadOwnerName() {
  if (!$("#owner-name")) return;
  try {
    standinShowName(await api("/api/profile/name"));
  } catch (err) {
    if (!standinState.name) {
      $("#owner-name-hint").textContent = "";
      $("#owner-name-error").textContent = `Couldn't read your name: ${err.message}`;
    }
  }
}

/// Saves what Settings › This agent › Your name says, as `proofkin profile set name` does: an
/// empty field clears it. A refusal shows under the field in the server's words, keeping what
/// was typed. The stand-in's card then shows its label with the name.
async function saveOwnerName() {
  const view = standinState.name;
  const input = $("#owner-name");
  const error = $("#owner-name-error");
  if (!view || standinState.nameSaving || input.value.trim() === (view.set ?? "")) return;
  error.textContent = "";
  input.removeAttribute("aria-invalid");
  standinState.nameSaving = true;
  ownerNameControls();
  let saved;
  try {
    saved = await api("/api/profile/name", { method: "PUT", body: JSON.stringify({ name: input.value }) });
  } catch (err) {
    error.textContent = err.message;
    input.setAttribute("aria-invalid", "true");
    return;
  } finally {
    standinState.nameSaving = false;
    ownerNameControls();
    if (!saved) input.focus();
  }
  standinShowName(saved, true);
  toast(saved.set ? `Your name is saved: ${saved.name}` : `Your name is cleared: the stand-in calls you ${saved.name}`);
  if (standinState.info) await loadStandin();
}

/// Puts your name back in Settings › This agent › Your name, over what is typed.
function cancelOwnerName() {
  $("#owner-name-error").textContent = "";
  $("#owner-name").removeAttribute("aria-invalid");
  standinShowName(standinState.name, true);
  $("#owner-name").focus();
}

// ---------- General ----------

const STANDIN_AWAY_MESSAGE_HINT = "One line in place of the default one: each conversation hears it once while you are away, in its first take-a-message reply. Empty: the default line.";

/// The note under the away message: what {name} and {until} become, and the default line the
/// message replaces, as `away` (/api/standin's `away_message`) says them now.
function standinAwayMessageNote(away) {
  const until = away.until ? `now ${away.until}` : "as your automatic replies give it";
  return `{name} becomes your name, ${away.owner}, and {until} the day your absence ends (${until}), or "${away.until_unknown}" when it has no end. It replaces the default line: "${away.default_line}"`;
}

/// The count under the away message: how many characters of the most it has, and how many
/// too many, counted as the server counts them (after trimming).
function standinAwayMessageCount() {
  const max = standinState.info.away_message.max_chars;
  const length = [...$("#standin-away-message").value.trim()].length;
  const over = length - max;
  const count = $("#standin-away-message-count");
  count.className = over > 0 ? "small warn-text" : "muted small";
  count.textContent = `${length.toLocaleString("en-US")} of ${max.toLocaleString("en-US")} characters${over > 0 ? `: ${over.toLocaleString("en-US")} too many` : ""}`;
}

function standinFillGeneral() {
  const info = standinState.info;
  $("#standin-enabled").checked = info.enabled;
  standinCheck("standin-away", info.away.setting);
  const name = $("#standin-owner-name");
  ownerNameFill(name, $("#standin-owner-name-hint"), info.name, null, true);
  standinWords($("#standin-owner-name-hint"), `What its replies, its label and its digest call you. ${ownerNameHint(info.name)}`);
  const label = $("#standin-label");
  label.value = info.label.set ?? "";
  label.setAttribute("placeholder", info.label.default_text);
  standinLabelPreview();
  const away = info.away_message;
  const message = $("#standin-away-message");
  message.value = away.set ?? "";
  message.setAttribute("placeholder", away.default_line);
  standinWords($("#standin-away-message-hint"), STANDIN_AWAY_MESSAGE_HINT);
  standinAwayMessageCount();
  standinWords($("#standin-away-message-note"), standinAwayMessageNote(away));
  standinFillPickers(info.model.set ?? "", info.agent.set ?? "");
  const problem = $("#standin-model-problem");
  standinWords(problem, info.model.problem ?? "");
  problem.hidden = !info.model.problem;
  standinWords($("#standin-agent-now"), `Now: ${info.agent.shown}`);
  $("#standin-retention").value = `${info.retention.days}d`;
  $("#standin-digest-daily").checked = info.digest.daily;
  $("#standin-confidence-label").checked = info.confidence.label;
}

/// Lists what the Model and Stand-in agent pickers offer: the models of the stand-in's
/// provider and the factory's stand-in agents. The dialog doesn't wait for them; the pickers
/// keep what is picked meanwhile.
function standinLoadChoices() {
  standinState.choices = null;
  standinState.choicesError = null;
  const choosing = api("/api/standin/choices").then((choices) => {
    if (standinState.choosing === choosing) standinState.choices = choices;
  }, (err) => {
    if (standinState.choosing === choosing) standinState.choicesError = err.message;
  }).then(() => {
    if (standinState.choosing === choosing) standinFillPickers($("#standin-model").value, $("#standin-agent").value);
  });
  standinState.choosing = choosing;
  return choosing;
}

/// Fills the Model and Stand-in agent pickers, picking `model` and `agent`.
function standinFillPickers(model, agent) {
  standinFillModel(model);
  standinFillAgent(agent);
}

/// Fills `select` with `first` (the default, or none), then `offered` ({ value, text }), then
/// `kept`, the setting now, when the list doesn't offer it: it stays shown, so saving keeps it.
/// Picks `value`.
function standinPicker(select, first, offered, kept, value) {
  const options = [first, ...offered];
  if (kept && !options.some((o) => o.value === kept)) options.push({ value: kept, text: `${kept} (not offered)` });
  select.replaceChildren(...options.map((o) => el("option", { value: o.value, text: o.text })));
  select.value = options.some((o) => o.value === value) ? value : "";
}

/// The Model picker: the profile's default, named once listed, the models the stand-in's
/// provider offers that the profile allows, and the model set now if they don't.
function standinFillModel(value) {
  const info = standinState.info;
  const set = info.model.set ?? "";
  const listing = standinState.choices?.model;
  const provider = listing?.provider ? providerLabel(listing.provider) : null;
  const named = listing?.default ?? (provider ? `${provider}'s own` : null);
  // Names compare without case, as the server's do: the setting keeps its own.
  const offered = (listing?.models ?? []).map((m) => ({
    value: m.id.toLowerCase() === set.toLowerCase() ? set : m.id, text: m.id,
  }));
  standinPicker($("#standin-model"), { value: "", text: named ? `Profile's default (${named})` : "Profile's default" },
    offered, set, value);
  let hint = STANDIN_MODEL_HINT;
  if (standinState.choicesError) hint += ` Couldn't list the models: ${standinState.choicesError}.`;
  else if (!standinState.choices) hint += " Listing the models it offers…";
  else if (listing.error) hint += ` Couldn't list the models ${provider} offers: ${listing.error}.`;
  else if (provider && !listing.models.length) hint += ` ${provider} doesn't list its models.`;
  const uses = info.model.uses;
  if (uses) hint += ` It uses ${uses.model ?? `${providerLabel(uses.provider)}'s own default`} (${uses.provider}) now.`;
  standinWords($("#standin-model-hint"), hint);
}

/// The Stand-in agent picker: none, the factory's agents the stand-in can answer by, and the
/// agent set now if it isn't one of them.
function standinFillAgent(value) {
  const set = standinState.info.agent.set ?? "";
  const agents = standinState.choices?.agents ?? [];
  standinPicker($("#standin-agent"), { value: "", text: "None: the built-in instructions" },
    agents.map((a) => ({ value: a.name, text: a.release })), set, value);
  let hint = STANDIN_AGENT_HINT;
  if (standinState.choicesError) hint += ` Couldn't list the factory's stand-in agents: ${standinState.choicesError}.`;
  else if (!standinState.choices) hint += " Listing the factory's stand-in agents…";
  else if (!agents.length) hint += " Your factory has no released stand-in agent yet: draft one from the stand-in template, evaluate it and release it.";
  standinWords($("#standin-agent-hint"), hint);
}

/// The label as replies will carry it, as the server makes it from what is typed.
function standinLabelPreview() {
  const typed = $("#standin-label").value.trim();
  const preview = $("#standin-label-preview");
  if (!typed) {
    standinWords(preview, `Replies start with: ${standinState.info.label.default_text}. This is the default.`);
  } else if (typed.endsWith("(AI)")) {
    standinWords(preview, `Replies start with: ${typed}.`);
  } else {
    standinWords(preview, `Replies start with: ${typed} (AI). "(AI)" is added so askers know it is an AI.`);
  }
}

/// The settings of the General tab that differ from the saved ones, as PUT /api/standin takes
/// them.
function standinGeneralChanges() {
  const info = standinState.info;
  const body = {};
  const enabled = $("#standin-enabled").checked;
  if (enabled !== info.enabled) body.enabled = enabled;
  const away = standinChecked("standin-away");
  if (away && away !== info.away.setting) body.away = away;
  const name = $("#standin-owner-name").value;
  if (name.trim() !== (info.name.set ?? "")) body.name = name;
  const label = $("#standin-label").value;
  if (label.trim() !== (info.label.set ?? "")) body.label = label;
  const message = $("#standin-away-message").value;
  if (message.trim() !== (info.away_message.set ?? "")) body.away_message = message;
  const model = $("#standin-model").value;
  if (model.trim() !== (info.model.set ?? "")) body.model = model;
  const agent = $("#standin-agent").value;
  if (agent.trim() !== (info.agent.set ?? "")) body.agent = agent;
  const retention = $("#standin-retention").value;
  if (retention.trim() !== `${info.retention.days}d`) body.retention = retention;
  const daily = $("#standin-digest-daily").checked;
  if (daily !== info.digest.daily) body.digest_daily = daily;
  const shown = $("#standin-confidence-label").checked;
  if (shown !== info.confidence.label) body.confidence_label = shown;
  return body;
}

async function standinSaveGeneral() {
  const form = $("#standin-general-form");
  standinClearErrors(form);
  const body = standinGeneralChanges();
  if (!Object.keys(body).length) {
    toast("Nothing to save: no setting changed");
    return;
  }
  try {
    standinState.info = await standinBusy($("#standin-general-submit"), "Saving…", () => standinPut(body));
  } catch (err) {
    standinShowError(form, err, "#standin-general-error", STANDIN_GENERAL_FIELDS);
    return;
  }
  renderStandin();
  standinFillGeneral();
  standinShowUnsaved();
  toast("Stand-in settings saved");
}

// ---------- Who and limits ----------

function standinAudienceMode(audience) {
  if (!audience.everyone) return "allow";
  return audience.deny.length ? "deny" : "everyone";
}

function standinShowAudience() {
  const mode = standinChecked("standin-audience");
  $("#standin-allow-field").hidden = mode !== "allow";
  $("#standin-deny-field").hidden = mode !== "deny";
}

function standinFillRules() {
  const info = standinState.info;
  standinCheck("standin-audience", standinAudienceMode(info.audience));
  $("#standin-allow").value = info.audience.allow.join(", ");
  $("#standin-deny").value = info.audience.deny.join(", ");
  standinShowAudience();
  standinFillTryAskers(info.audience);
  $("#standin-labels").value = info.labels.labels.join(", ");
  $("#standin-esc-name").value = info.escalation?.name ?? "";
  $("#standin-esc-user").value = info.escalation?.teams_user ?? "";
  $("#standin-per-day").value = String(info.limits.per_asker_per_day);
  $("#standin-cooldown").value = info.limits.chat_cooldown;
  $("#standin-least-graded").value = String(info.go_live.least_graded);
  $("#standin-share-passed").value = String(info.go_live.share_passed);
}

/// The settings of the rules form that differ from the saved ones, as the endpoint takes them.
function standinRulesChanges() {
  const info = standinState.info;
  const body = {};
  const mode = standinChecked("standin-audience");
  const saved = standinAudienceMode(info.audience);
  if (mode === "everyone" && saved !== "everyone") body.audience = { everyone: true };
  for (const list of ["allow", "deny"]) {
    const typed = $(`#standin-${list}`).value;
    if (mode === list && (saved !== list || !standinSame(standinSplit(typed), info.audience[list]))) {
      body.audience = { [list]: typed };
    }
  }
  const labels = $("#standin-labels").value;
  if (!standinSame(standinSplit(labels), info.labels.labels)) body.labels = labels;
  const name = $("#standin-esc-name").value;
  const user = $("#standin-esc-user").value.trim();
  const contact = info.escalation;
  if (!name.trim() && !user) {
    if (contact) body.escalation = null;
  } else if (name.trim() !== contact?.name || user !== (contact?.teams_user ?? "")) {
    body.escalation = { name, teams_user: user || null };
  }
  const limits = {};
  const perDay = $("#standin-per-day").value.trim();
  if (perDay !== String(info.limits.per_asker_per_day)) {
    limits.per_asker_per_day = /^\d+$/.test(perDay) ? Number(perDay) : perDay;
  }
  const cooldown = $("#standin-cooldown").value.trim();
  if (cooldown !== info.limits.chat_cooldown) limits.chat_cooldown = cooldown;
  if (Object.keys(limits).length) body.limits = limits;
  // The bar a place's practice meets to go live: a whole number as typed, else the text, which
  // the server refuses in its words.
  const bar = {};
  for (const [key, id] of [["least_graded", "#standin-least-graded"], ["share_passed", "#standin-share-passed"]]) {
    const typed = $(id).value.trim();
    if (typed !== String(info.go_live[key])) bar[key] = /^\d+$/.test(typed) ? Number(typed) : typed;
  }
  if (Object.keys(bar).length) body.go_live = bar;
  return body;
}

async function standinSaveRules() {
  const form = $("#standin-rules-form");
  standinClearErrors(form);
  const body = standinRulesChanges();
  if (!Object.keys(body).length) {
    toast("Nothing to save: no setting changed");
    return;
  }
  try {
    standinState.info = await standinBusy($("#standin-rules-submit"), "Saving…", () => standinPut(body));
  } catch (err) {
    standinShowError(form, err, "#standin-rules-error");
    return;
  }
  renderStandin();
  standinFillRules();
  // A new bar changes which places Go live is offered for; edits to them stay as they are.
  if (body.go_live && standinState.listening) renderStandinListened();
  standinShowUnsaved();
  toast("Stand-in settings saved");
}

// ---------- Drafts: what drafts may use (#3799) ----------

/// What drafts may use, as /api/standin last said it: it names the skills that are on, and its
/// offer every skill the profile has. An agent that says nothing of it lets them use the memory
/// and the knowledge base, as one with nothing set does.
function standinDraftSources() {
  const from = standinState.info?.draft_sources ?? {};
  const on = new Map((from.skills ?? []).map((skill) => [skill.name, skill]));
  const has = (standinState.info?.offer?.skills ?? []).map((skill) => {
    const picked = on.get(skill.name);
    on.delete(skill.name);
    return { ...skill, on: Boolean(picked), why: picked?.why ?? null };
  });
  return {
    memory: from.memory !== false, knowledge: from.knowledge !== false,
    mcp: from.mcp ?? [], skills: [...has, ...on.values()], problem: from.problem ?? null,
  };
}

/// A source with its switch: its `name`, what it is (`about`), and why drafts can't use it now
/// (`why`), if they can't. `attrs` are the switch's own.
function standinDraftSwitch(id, name, on, about, why, attrs) {
  const notes = [about ? "about" : null, why ? "why" : null].filter(Boolean).map((note) => `${id}-${note}`);
  const input = el("input", { type: "checkbox", role: "switch", id, "aria-describedby": notes.join(" ") || null, ...attrs });
  input.checked = Boolean(on);
  return el("div", { class: "standin-switch" },
    el("label", { for: id }, input, el("span", {}, ...wholeWords(name))),
    about ? el("span", { class: "muted small", id: `${id}-about` }, ...wholeWords(about)) : null,
    why ? el("span", { class: "small warn-text", id: `${id}-why` }, ...wholeWords(`Drafts can't use it now: ${standinSentence(why)}`)) : null);
}

/// An MCP server's tools, each with its switch. One that lets tasks call every tool doesn't
/// name them: those that are on have switches, and a field takes the names of others.
function standinDraftServer(server, at) {
  const id = `standin-drafts-mcp-${at}`;
  const about = server.description?.trim();
  return el("fieldset", { class: "standin-mcp-server" },
    el("legend", {}, ...wholeWords(server.paused ? `${server.server} (paused)` : server.server)),
    about ? el("p", { class: "muted small" }, ...wholeWords(about)) : null,
    server.tools.length
      ? el("div", { class: "standin-switches" }, ...server.tools.map((tool, i) =>
        standinDraftSwitch(`${id}-tool-${i}`, tool.name, tool.on, null, tool.why,
          { class: "standin-drafts-tool", "data-server": server.server, value: tool.name })))
      : server.all_tools ? null : el("p", { class: "muted small", text: "It lets no tool be called." }),
    server.all_tools
      ? el("div", { class: "field" },
        el("label", { class: "field" },
          el("span", { text: server.tools.length ? "Other tools to turn on" : "Tools to turn on" }),
          el("input", {
            type: "text", class: "standin-drafts-tools", "data-server": server.server,
            spellcheck: "false", autocomplete: "off", "aria-describedby": `${id}-more-hint standin-drafts-mcp-error`,
          })),
        el("span", { class: "muted small", id: `${id}-more-hint`, text: "This server doesn't list its tools: name each one, separated by commas." }))
      : null);
}

function standinFillDrafts() {
  const sources = standinDraftSources();
  $("#standin-drafts-problem").textContent = sources.problem ? standinSentence(sources.problem) : "";
  $("#standin-drafts-own-list").replaceChildren(
    standinDraftSwitch("standin-drafts-memory", "Your memory", sources.memory,
      "What your Ask chats remember, and the answers you kept with Remember for later. Private chats, and content with sensitivity labels askers may not get, stay out.", null, {}),
    standinDraftSwitch("standin-drafts-knowledge", "Your knowledge base", sources.knowledge,
      "Its topics. Content with sensitivity labels askers may not get stays out.", null, {}));
  $("#standin-drafts-mcp-list").replaceChildren(...(sources.mcp.length
    ? sources.mcp.map(standinDraftServer)
    : [el("p", { class: "muted small", text: "This profile has no MCP servers drafts can use." })]));
  $("#standin-drafts-skills-list").replaceChildren(...(sources.skills.length
    ? sources.skills.map((skill, at) => {
      const row = standinDraftSwitch(`standin-drafts-skill-${at}`, skill.name, skill.on, skill.description?.trim(), skill.why,
        { class: "standin-drafts-skill", value: skill.name });
      row.dataset.find = `${skill.name} ${skill.description ?? ""}`.toLowerCase();
      return row;
    })
    : [el("p", { class: "muted small", text: "This profile has no skills." })]));
  $("#standin-drafts-skill-search").value = "";
  $("#standin-drafts-skill-find").hidden = !sources.skills.length;
  standinShowDraftSkills();
}

/// Shows the skills the Drafts tab's search finds, and always those that are on.
function standinShowDraftSkills() {
  const typed = $("#standin-drafts-skill-search").value.trim();
  const query = typed.toLowerCase();
  let found = 0;
  for (const row of $("#standin-drafts-skills-list").querySelectorAll(".standin-switch")) {
    const match = row.dataset.find.includes(query);
    if (match) found += 1;
    row.hidden = !match && !row.querySelector("input").checked;
  }
  $("#standin-drafts-skill-status").textContent = !query ? ""
    : found ? `${found} ${found === 1 ? "skill matches" : "skills match"} "${typed}".` : `No skill matches "${typed}".`;
}

/// The tools that are on, by server, as the endpoint takes them: `[[server, [tools]]]`, sorted.
function standinDraftTools(tools) {
  const on = new Map();
  for (const [server, tool] of tools) on.set(server, (on.get(server) ?? new Set()).add(tool));
  return [...on].map(([server, names]) => [server, [...names].sort()]).sort(([a], [b]) => (a < b ? -1 : 1));
}

/// The settings of the Drafts tab that differ from the saved ones, as the endpoint takes them:
/// its tools and its skills each go whole, since what isn't named there turns off.
function standinDraftsChanges() {
  const saved = standinDraftSources();
  const changed = {};
  for (const name of ["memory", "knowledge"]) {
    const input = $(`#standin-drafts-${name}`);
    if (input && input.checked !== saved[name]) changed[name] = input.checked;
  }
  const tools = [...document.querySelectorAll("#standin-drafts-mcp-list .standin-drafts-tool")]
    .filter((input) => input.checked).map((input) => [input.dataset.server, input.value]);
  for (const more of document.querySelectorAll("#standin-drafts-mcp-list .standin-drafts-tools")) {
    for (const tool of standinSplit(more.value)) tools.push([more.dataset.server, tool]);
  }
  const mcp = standinDraftTools(tools);
  const was = standinDraftTools(saved.mcp.flatMap((s) => s.tools.filter((t) => t.on).map((t) => [s.server, t.name])));
  if (JSON.stringify(mcp) !== JSON.stringify(was)) changed.mcp = Object.fromEntries(mcp);
  const skills = [...document.querySelectorAll("#standin-drafts-skills-list .standin-drafts-skill")]
    .filter((input) => input.checked).map((input) => input.value);
  if (!standinSame(skills, saved.skills.filter((s) => s.on).map((s) => s.name))) changed.skills = skills;
  return Object.keys(changed).length ? { draft_sources: changed } : {};
}

async function standinSaveDrafts() {
  const form = $("#standin-drafts-form");
  standinClearErrors(form);
  const body = standinDraftsChanges();
  if (!body.draft_sources) {
    toast("Nothing to save: no setting changed");
    return;
  }
  try {
    standinState.info = await standinBusy($("#standin-drafts-submit"), "Saving…", () => standinPut(body));
  } catch (err) {
    standinShowError(form, err, "#standin-drafts-error");
    return;
  }
  renderStandin();
  standinFillDrafts();
  standinShowUnsaved();
  toast("Stand-in settings saved");
}

// ---------- chips and unsaved changes (#1849) ----------

/// A chip of the list of short values it belongs to: `text`, then the button that removes it,
/// named `remove` (like "Remove travel plans"), which calls `onRemove`.
function standinChip(text, remove, onRemove) {
  return el("li", { class: "form-chip" },
    el("span", { class: "form-chip-text" }, ...wholeWords(text)),
    el("button", {
      "data-icon": "trash",
      type: "button", class: "btn form-chip-remove", "aria-label": remove, title: remove,
      onclick: onRemove,
    }));
}

/// What the topic form says, to tell whether it changed since it was filled.
function standinTopicNow() {
  return JSON.stringify({ name: $("#standin-topic-name").value, ...standinTopicBody() });
}

// The footers and guardDialog use the same comparison, including edits made without typing.
const standinUnsaved = {
  general: () => Object.keys(standinGeneralChanges()).length > 0,
  rules: () => Object.keys(standinRulesChanges()).length > 0,
  drafts: () => Object.keys(standinDraftsChanges()).length > 0,
  listening: () => standinState.listening
    && JSON.stringify(standinListeningBody()) !== JSON.stringify(standinListeningSaved()),
  topic: () => standinState.topicFilled !== null && standinTopicNow() !== standinState.topicFilled,
};

function standinShowUnsaved() {
  if (!standinState.info) return;
  for (const [name, changed] of Object.entries(standinUnsaved)) {
    const words = name === "topic" ? "Unsaved changes to this topic" : "Unsaved changes on this tab";
    $(`#standin-${name}-unsaved`).textContent = changed() ? words : "";
  }
}

// ---------- never-answer subjects ----------

function renderStandinNever() {
  const never = standinState.info.never;
  const list = $("#standin-never-list");
  if (!never.subjects.length) {
    list.replaceChildren(el("li", { class: "empty", text: "None: it may answer any question on its topics." }));
    return;
  }
  list.replaceChildren(...never.subjects.map((subject) =>
    standinChip(subject, `Remove ${subject}`, () => standinRemoveNever(subject))));
}

async function standinAddNever() {
  const form = $("#standin-never-form");
  standinClearErrors(form);
  $("#standin-never-list-error").textContent = "";
  const subject = $("#standin-never-subject").value;
  try {
    standinState.info = await standinBusy($("#standin-never-submit"), "Adding…", () =>
      api("/api/standin/never", { method: "POST", body: JSON.stringify({ subject }) }));
  } catch (err) {
    standinShowError(form, err, "#standin-never-subject-error");
    return;
  }
  $("#standin-never-subject").value = "";
  renderStandin();
  renderStandinNever();
  $("#standin-never-subject").focus();
  toast(`It never answers ${subject.trim()} now`);
}

async function standinRemoveNever(subject) {
  const ok = await confirmDialog({
    title: `Stop never answering ${subject}?`,
    body: "Questions on it may then get an answer from a topic. You can add it again.",
    confirm: "Remove subject",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  $("#standin-never-list-error").textContent = "";
  try {
    standinState.info = await api(`/api/standin/never/${encodeURIComponent(subject)}`, { method: "DELETE" });
  } catch (err) {
    $("#standin-never-list-error").textContent = err.message;
    return;
  }
  renderStandin();
  renderStandinNever();
  $("#standin-never-subject").focus();
  toast(`${subject} removed`);
}

// ---------- topics ----------

/// A topic's knowledge, skills, tools and who knows it, as its card lists them, and its own
/// thresholds and freshness, where it has them.
function standinTopicFacts(topic) {
  const tools = Object.entries(topic.mcp ?? {}).map(([server, names]) => `${server} (${names.join(", ")})`);
  const facts = [
    ["Knowledge", topic.knowledge.join(", ")],
    ["Skills", topic.skills.join(", ")],
    ["Tools", tools.join("; ")],
  ];
  if (topic.expert) facts.push(["Who knows it", topic.expert]);
  if (topic.post_at != null || topic.draft_at != null) facts.push(["Thresholds", topic.confidence_shown]);
  if (topic.fresh_days != null) facts.push(["Fresh for", `${topic.fresh_days} days`]);
  if (topic.tone_shown) facts.push(["Tone", topic.tone_shown]);
  if (topic.sources?.length) facts.push(["Sources", topic.sources.map(standinSourceName).join("; ")]);
  return el("dl", { class: "facts standin-topic-facts" },
    ...facts.flatMap(([term, value]) => [el("dt", { text: term }), el("dd", {}, ...wholeWords(value || "None"))]));
}

/// Each topic as a card: its name and mode, what it covers, what it answers from, then
/// Change and Remove.
function renderStandinTopics() {
  const topics = standinState.info.topics;
  const list = $("#standin-topic-list");
  // Approved entries join one of them (Learn from this place).
  standinFillLearnTopics();
  if (standinState.learn) renderStandinLearnDrafts();
  if (!topics.length) {
    list.replaceChildren(el("li", { class: "empty", text: "No topics yet: add one below, and it answers questions on it." }));
    return;
  }
  list.replaceChildren(...topics.map((topic, i) => el("li", { class: "form-section standin-topic" },
    el("div", { class: "standin-topic-head" },
      el("h4", {}, ...wholeWords(topic.name)),
      el("span", { class: topic.mode === "answer" ? "badge ok" : "badge neutral", text: topic.mode === "answer" ? "Answers" : "Takes messages" })),
    topic.description ? el("p", { class: "standin-topic-about" }, ...wholeWords(topic.description)) : null,
    standinTopicFacts(topic),
    ...standinTopicRule(topic, i),
    topic.warning ? el("p", { class: "small warn-text" }, ...wholeWords(topic.warning)) : null,
    topic.only_takes_messages
      ? el("p", { class: "muted small standin-topic-waiting" }, ...wholeWords(`${standinCap(topic.only_takes_messages)}.`)) : null,
    el("div", { class: "standin-topic-actions" },
      el("button", { type: "button", class: "btn small", "aria-label": `Change ${topic.name}`, onclick: () => standinEditTopic(topic.name) }, "Change"),
      el("button", { "data-icon": "trash", type: "button", class: "btn small danger", "aria-label": `Remove ${topic.name}`, onclick: () => standinRemoveTopic(topic.name) }, "Remove")))));
}

// ---------- the Rule of Two (#2709) ----------
// A live reply runs alone only with at most two of these legs: it reads text someone untrusted
// wrote (always: each question is someone else's), it reaches private systems (its topic offers
// MCP tools, which read them live) and it speaks outside (the place is live, as everywhere the
// owner didn't list is). With all three, the agent holds the answer as a draft for the owner. The
// legs show with the Inbox's handler chips (inboxHandlerLegs in ui/inbox.js, #2668), on a page
// that has them.

/// Where the owner didn't list, in the stand-in's words: always live, answering from every topic.
const STANDIN_UNLISTED = "anywhere you didn't list (1:1 chats, other chats, peers and agents)";

/// Whether `topic` answers and offers MCP tools, which read systems live while it answers. A topic
/// that only takes messages answers nothing, so the Rule of Two holds nothing of it.
function standinAnswersWithTools(topic) {
  return topic?.mode === "answer" && Object.values(topic.mcp ?? {}).some((names) => names?.length);
}

/// The names of the stand-in's topics the place `place` of `kind` answers from, where a channel
/// without topics of its own takes its team's from `teams`.
function standinAnswersFrom(kind, place, teams) {
  const all = standinState.info.topics.map((t) => t.name);
  let topics = place.topics;
  if (kind === "channels" && topics === null) {
    const id = (place.team_id ?? "").toLowerCase();
    topics = (id && teams.find((team) => (team.id ?? "").toLowerCase() === id)?.topics) ?? null;
  }
  return Array.isArray(topics) ? all.filter((name) => topics.includes(name)) : all;
}

/// The topics whose answers the Rule of Two holds in the place `place` of `kind`: those it
/// answers from that answer and offer MCP tools; none unless it is live and listens there.
function standinHeldTopics(kind, place, teams) {
  if (place.status !== "live" || place.mode === "off") return [];
  const from = standinAnswersFrom(kind, place, teams);
  return standinState.info.topics.filter((t) => from.includes(t.name) && standinAnswersWithTools(t)).map((t) => t.name);
}

/// The Rule of Two's chips (inboxHandlerLegs, #2668) of legs `legs`, labeled by `id`; none on a
/// page without the Inbox's script.
function standinLegs(legs, id) {
  return typeof inboxHandlerLegs === "function" ? inboxHandlerLegs({ rule_of_two: legs }, id) : null;
}

/// The Rule of Two on the card of `topic` (the `index`th), when it answers and offers MCP tools:
/// all three legs, as it answers live anywhere the owner didn't list, and where its answers wait
/// for them as drafts: there, and in each live place they listed, as saved, that answers from it.
function standinTopicRule(topic, index) {
  if (!standinAnswersWithTools(topic)) return [];
  const listening = standinState.info.listening;
  const live = listening ? STANDIN_LISTED_KINDS.flatMap((kind) => (listening[kind] ?? [])
    .filter((place) => standinHeldTopics(kind, place, listening.teams ?? []).includes(topic.name))
    .map((place) => standinPlaceName(kind, place))) : [];
  const where = live.length ? `in ${standinJoin(live)}, and ${STANDIN_UNLISTED}` : STANDIN_UNLISTED;
  const practice = live.length ? `; in ${live.length === 1 ? "that place" : "those places"}, Practice drops one too` : "";
  return [
    standinLegs({ untrusted: true, private: true, outside: true }, `standin-topic-${index}`),
    el("p", { class: "small warn-text standin-rule-note" }, ...wholeWords(
      `Holds its answers ${where}: Rule of Two. They wait for you as drafts, and the asker gets the take-a-message reply. To drop a leg, remove its MCP tools${practice}.`)),
  ];
}

/// What the Rule of Two does to the answers from the topics `held` where a place is live, and
/// how to drop a leg.
function standinRuleNote(held) {
  const topics = `${held.length === 1 ? "topic" : "topics"} ${standinJoin(held)}`;
  const tools = held.length === 1 ? `topic ${held[0]}'s MCP tools` : `the MCP tools of ${topics}`;
  return `Live holds answers from ${topics}: Rule of Two. They wait for you as drafts, and the asker gets the take-a-message reply. To drop a leg, remove ${tools}, or keep the place in Practice.`;
}

/// Shows the Rule of Two under the Status of the listed `place` of `kind` (the `index`th), as the
/// list edits it, in `box`: where it is live and answers from a topic with MCP tools, its legs and
/// the note that its Live holds those answers; else nothing.
function standinShowPlaceRule(kind, place, index, box = document.getElementById(`${standinPlaceId(kind, index)}-rule`)) {
  if (!box) return;
  const id = standinPlaceId(kind, index);
  const held = standinHeldTopics(kind, place, standinState.listening.teams);
  box.replaceChildren(...(held.length ? [
    standinLegs({ untrusted: true, private: true, outside: true }, id),
    el("p", { class: "small warn-text standin-rule-note", id: `${id}-rule-note` }, ...wholeWords(standinRuleNote(held))),
  ] : []));
}

/// A checkbox for one of the names a topic picks from.
function standinPick(cls, value, checked, ...text) {
  return el("label", { class: "check" },
    el("input", { type: "checkbox", class: cls, value, checked }),
    el("span", {}, ...text.flatMap((part) => (typeof part === "string" ? wholeWords(part) : [part]))));
}

/// The topic form's skills: every skill the profile `offered` and those the topic has
/// (`chosen`), the skills for answering questions (STANDIN_ANSWER_SKILLS) first. Only those
/// and the chosen ones show until a search finds others or Show all skills shows them all.
function standinFillSkills(offered, chosen) {
  const skills = new Map(offered.map((s) => [s.name, s.description ?? ""]));
  for (const s of chosen) if (!skills.has(s)) skills.set(s, "");
  const answers = (name) => STANDIN_ANSWER_SKILLS.has(name);
  const rows = [...skills]
    .sort(([a], [b]) => Number(!answers(a)) - Number(!answers(b)))
    .map(([name, about]) => {
      const row = standinPick("standin-skill", name, chosen.includes(name), name,
        about ? el("span", { class: "muted small" }, ...wholeWords(` ${about}`)) : null);
      row.dataset.find = `${name} ${about}`.toLowerCase();
      row.dataset.answers = String(answers(name));
      row.dataset.kept = String(chosen.includes(name));
      return row;
    });
  $("#standin-topic-skills-list").replaceChildren(...(rows.length
    ? rows : [el("p", { class: "muted small", text: "This profile has no skills." })]));
  $("#standin-skill-search").value = "";
  $("#standin-skill-find").hidden = !rows.length;
  $("#standin-skill-all").setAttribute("aria-expanded", "false");
  standinShowSkills();
}

/// Shows the topic form's skills the search finds, else those for answering questions (all of
/// them after Show all skills), and always those the topic has or that are ticked.
function standinShowSkills() {
  const typed = $("#standin-skill-search").value.trim();
  const query = typed.toLowerCase();
  const button = $("#standin-skill-all");
  const all = button.getAttribute("aria-expanded") === "true";
  const rows = [...$("#standin-topic-skills-list").querySelectorAll("label.check")];
  let found = 0;
  for (const row of rows) {
    const match = query ? row.dataset.find.includes(query) : all || row.dataset.answers === "true";
    if (query && match) found += 1;
    row.hidden = !(match || row.dataset.kept === "true" || row.querySelector("input").checked);
  }
  const more = rows.some((row) => row.dataset.answers !== "true" && row.dataset.kept !== "true");
  button.hidden = !more && !all;
  button.textContent = all ? "Show only skills for answering" : `Show all ${rows.length} skills`;
  $("#standin-skill-status").textContent = query
    ? found ? `${found} ${found === 1 ? "skill matches" : "skills match"} "${typed}".` : `No skill matches "${typed}".`
    : rows.length && rows.every((row) => row.hidden)
      ? "None of this profile's skills is for answering questions: search for one, or show all skills."
      : "";
}

/// The topic form, empty to add a topic or filled with `topic` to change it, offering what
/// the profile has and what the topic picks already.
function standinFillTopic(topic) {
  const info = standinState.info;
  const form = $("#standin-topic-form");
  standinClearErrors(form);
  standinState.editing = topic?.name ?? null;
  standinWords($("#standin-topic-h"), topic ? `Change ${topic.name}` : "Add a topic");
  $("#standin-topic-submit").textContent = topic ? "Save topic" : "Add topic";
  const name = $("#standin-topic-name");
  name.value = topic?.name ?? "";
  if (topic) name.setAttribute("readonly", "");
  else name.removeAttribute("readonly");
  $("#standin-topic-about").value = topic?.description ?? "";
  $("#standin-topic-expert").value = topic?.expert ?? "";
  standinCheck("standin-topic-mode", topic?.mode ?? "answer");
  standinFillThresholds(topic);
  standinToneOptions($("#standin-topic-tone"), "Default", topic?.tone);
  $("#standin-topic-style").value = topic?.style ?? "";

  standinFillKnowledge(topic, topic?.knowledge ?? []);

  standinFillSkills(info.offer.skills, topic?.skills ?? []);

  const picked = topic?.mcp ?? {};
  const servers = info.offer.mcp.map((s) => ({ ...s, tools: [...(s.tools ?? [])] }));
  for (const [server, tools] of Object.entries(picked)) {
    const known = servers.find((s) => s.name === server);
    if (!known) servers.push({ name: server, tools: [...tools], paused: false });
    else if (known.tools?.length) for (const t of tools) if (!known.tools.includes(t)) known.tools.push(t);
  }
  $("#standin-topic-mcp-list").replaceChildren(...(servers.length
    ? servers.map((server) => el("fieldset", { class: "standin-mcp-server" },
      el("legend", {}, ...wholeWords(server.paused ? `${server.name} (paused)` : server.name)),
      server.tools?.length
        ? el("div", { class: "share-checks" }, ...server.tools.map((tool) => {
          const pick = standinPick("standin-mcp-tool", tool, picked[server.name]?.includes(tool), tool);
          pick.querySelector("input").dataset.server = server.name;
          return pick;
        }))
        : el("label", { class: "field" },
          el("span", { text: "Tools to allow, separated by commas" }),
          el("input", { type: "text", class: "standin-mcp-tools", "data-server": server.name, spellcheck: "false", autocomplete: "off", value: (picked[server.name] ?? []).join(", ") }))))
    : [el("p", { class: "muted small", text: "This profile has no MCP servers a topic can use." })]));
  standinResetSourceForm();
  renderStandinSources();
  standinState.topicFilled = standinTopicNow();
  standinShowUnsaved();
}

/// The topic form's knowledge: the knowledge base topics the profile offers and those `topic`
/// answers from, `ticked` ticked. The knowledge its own sources keep shows under Its sources:
/// the topic answers from it while the source is there, ticked or not.
function standinFillKnowledge(topic, ticked) {
  const own = new Set((topic?.sources ?? []).map((s) => s.knowledge));
  const knowledge = new Map(standinState.info.offer.knowledge.filter((k) => !own.has(k.name)).map((k) => [k.name, k.m365_labels]));
  for (const k of topic?.knowledge ?? []) if (!knowledge.has(k) && !own.has(k)) knowledge.set(k, null);
  $("#standin-topic-knowledge-list").replaceChildren(...(knowledge.size
    ? [...knowledge].map(([k, labels]) => standinPick("standin-knowledge", k, ticked.includes(k), k,
      labels ? el("span", { class: "muted small" }, ...wholeWords(` (from Microsoft 365${labels.length ? `, labeled ${labels.join(", ")}` : ""})`)) : null))
    : [el("p", { class: "muted small", text: "Your knowledge base has no topics yet." })]));
  standinShowKnowledgeNone();
}

/// The knowledge base topics ticked in the topic form.
function standinKnowledgeTicked() {
  return [...document.querySelectorAll("#standin-topic-form input.standin-knowledge")].filter((b) => b.checked).map((b) => b.value);
}

/// When no knowledge base topic fits the topic in the form (none is offered, or none ticked),
/// the ways to give it some: Import from Microsoft 365 under its name, or its sources, which a
/// topic gets once it is added. A topic being changed that has sources answers from them: it
/// isn't offered these.
function standinShowKnowledgeNone() {
  const topic = standinEditedTopic();
  const none = !standinKnowledgeTicked().length && !topic?.sources?.length;
  $("#standin-knowledge-none").hidden = !none;
  if (!none) return;
  standinWords($("#standin-knowledge-none-text"), topic
    ? "No knowledge base topic fits? Import one from Microsoft 365 under this topic's name, or give it files, links and Microsoft 365 searches under Its sources below."
    : "No knowledge base topic fits? Import one from Microsoft 365 under this topic's name, or add the topic with none ticked, then press Change on it and give it files, links and Microsoft 365 searches under Its sources.");
}

/// Knowledge › Import from Microsoft 365 for the topic in the form, as Try it's opens it: its
/// name filled in, and what it covers as what to look for where nothing is typed there yet.
/// Once it imported a topic, the form offers it, ticked.
function standinImportKnowledge() {
  if (typeof openKbImport !== "function" || !$("#kb-import-dialog")) return;
  const button = $("#standin-knowledge-import");
  openKbImport();
  const name = $("#standin-topic-name").value.trim();
  if (name) $("#kb-import-topic").value = name;
  const query = $("#kb-import-query");
  if (!query.value) query.value = $("#standin-topic-about").value.trim();
  $("#kb-import-dialog").addEventListener("close", () => standinImported(button), { once: true });
}

/// After Knowledge › Import from Microsoft 365 closes: once it imported a topic, reads the
/// stand-in again and offers it in the form, ticked, with what was ticked, and gives it focus;
/// else focus goes back to `button`.
async function standinImported(button) {
  if (!$("#standin-dialog").open) return;
  if (!kbImported) {
    if (!$("#standin-knowledge-none").hidden) button.focus({ preventScroll: true });
    return;
  }
  const imported = $("#kb-import-topic").value.trim();
  const ticked = [...standinKnowledgeTicked(), imported];
  try {
    standinState.info = await api("/api/standin");
  } catch (err) {
    $("#standin-topic-error").textContent = `Couldn't read the stand-in again: ${err.message}`;
  }
  renderStandin();
  standinFillKnowledge(standinEditedTopic(), ticked);
  standinShowUnsaved();
  const box = [...document.querySelectorAll("#standin-topic-form input.standin-knowledge")].find((b) => b.value === imported);
  (box ?? button).focus();
}

/// The topic the form describes, as PUT /api/standin/topics/{name} takes it.
function standinTopicBody() {
  const values = (cls) => [...document.querySelectorAll(`#standin-topic-form input.${cls}`)].filter((c) => c.checked).map((c) => c.value);
  const mcp = {};
  for (const c of document.querySelectorAll("#standin-topic-form input.standin-mcp-tool")) {
    if (c.checked) (mcp[c.dataset.server] ??= []).push(c.value);
  }
  for (const input of document.querySelectorAll("#standin-topic-form input.standin-mcp-tools")) {
    const tools = standinSplit(input.value);
    if (tools.length) mcp[input.dataset.server] = tools;
  }
  return {
    about: $("#standin-topic-about").value,
    knowledge: values("standin-knowledge"),
    skills: values("standin-skill"),
    mcp,
    mode: standinChecked("standin-topic-mode") ?? "answer",
    expert: $("#standin-topic-expert").value,
    post_at: standinNumber($("#standin-topic-post-at").value),
    draft_at: standinNumber($("#standin-topic-draft-at").value),
    fresh_days: standinNumber($("#standin-topic-fresh-days").value),
    tone: $("#standin-topic-tone").value || null,
    style: $("#standin-topic-style").value,
  };
}

/// A word or a phrase with its first letter in capitals: "Friendly: warm…".
function standinCap(text) {
  return text ? `${text.charAt(0).toUpperCase()}${text.slice(1)}` : text;
}

/// Fills `select` with the tones a reply may be written in, as the server lists them, after
/// `none`, the option for none of its own (""), and picks `value` (null: that one).
function standinToneOptions(select, none, value) {
  const tones = standinState.info.writing?.tones ?? [];
  select.replaceChildren(el("option", { value: "", text: none }),
    ...tones.map((tone) => el("option", { value: tone.id, text: standinCap(tone.shown) })));
  select.value = value ?? "";
}

/// The topic form's thresholds and freshness: `topic`'s own, empty where it has none, each
/// showing the default in its place and its hint.
function standinFillThresholds(topic) {
  const defaults = standinState.info.confidence;
  const fields = [
    ["post-at", topic?.post_at, defaults.post_at,
      `From 0 to 100: an answer that scores this or more is posted. Empty: ${defaults.post_at}, the default.`],
    ["draft-at", topic?.draft_at, defaults.draft_at,
      `From 0 to 100: an answer that scores this or more, but less than post at, waits for you as a draft under Waiting for you; below it, it takes a message. Empty: ${defaults.draft_at}, the default.`],
    ["fresh-days", topic?.fresh_days, defaults.fresh_days,
      `Knowledge last changed longer ago than this counts against an answer's sources. Empty: ${defaults.fresh_days} days, the default.`],
  ];
  for (const [name, value, fallback, hint] of fields) {
    const input = $(`#standin-topic-${name}`);
    input.value = value ?? "";
    input.setAttribute("placeholder", String(fallback));
    $(`#standin-topic-${name}-hint`).textContent = hint;
  }
}

function standinEditTopic(name) {
  const topic = standinState.info.topics.find((t) => t.name === name);
  if (!topic) return;
  standinFillTopic(topic);
  $("#standin-topic-about").focus();
}

async function standinSaveTopic() {
  const form = $("#standin-topic-form");
  standinClearErrors(form);
  const name = $("#standin-topic-name").value.trim();
  if (!name) {
    standinShowError(form, { message: "Give the topic a name, like payments-release.", body: { field: "name" } }, "#standin-topic-error");
    return;
  }
  const editing = standinState.editing;
  if (!editing && standinState.info.topics.some((t) => t.name === name)) {
    const ok = await confirmDialog({
      title: `Replace the topic ${name}?`,
      body: "It already has a topic of that name: saving replaces what that topic covers and picks.",
      confirm: "Replace topic",
      danger: true,
      irreversible: true,
    });
    if (!ok) return;
  }
  const body = standinTopicBody();
  try {
    standinState.info = await standinBusy($("#standin-topic-submit"), "Saving…", () =>
      api(`/api/standin/topics/${encodeURIComponent(name)}`, { method: "PUT", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(form, err, "#standin-topic-error");
    return;
  }
  renderStandin();
  renderStandinTopics();
  standinFillTopic(null);
  $("#standin-topic-name").focus();
  toast(editing ? `Topic ${name} saved` : `Topic ${name} added`);
}

async function standinRemoveTopic(name) {
  const ok = await confirmDialog({
    title: `Remove the topic ${name}?`,
    body: "It no longer answers questions on it. Its knowledge, skills and tools stay in your profile.",
    confirm: "Remove topic",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  $("#standin-topic-list-error").textContent = "";
  try {
    standinState.info = await api(`/api/standin/topics/${encodeURIComponent(name)}`, { method: "DELETE" });
  } catch (err) {
    $("#standin-topic-list-error").textContent = err.message;
    return;
  }
  if (standinState.editing === name) standinFillTopic(null);
  renderStandin();
  renderStandinTopics();
  $("#standin-panel-topics").focus();
  toast(`Topic ${name} removed`);
}

// ---------- a topic's sources ----------

// A source's kind, in words.
const STANDIN_SOURCE_KINDS = { file: "File", link: "Link", search: "Microsoft 365 search", learned: "FAQ learned from a place" };

// The add-source controls each field the server names in a refusal belongs to; the others
// (the file, the topic, the limit) show under them.
const STANDIN_SOURCE_FIELDS = {
  link: "standin-source-link",
  search: "standin-source-query",
  "search.query": "standin-source-query",
  "search.from": "standin-source-from",
  weekly: "standin-source-weekly",
};

/// A number of characters in words: "64,000 characters".
function standinChars(n) {
  return `${Number(n).toLocaleString("en-US")} ${n === 1 ? "character" : "characters"}`;
}

/// Where `source` comes from, in a few words: its file's name, its link, its search's query
/// and where it looks, or the place its FAQ was learned from.
function standinSourceName(source) {
  const origin = source.origin;
  if (origin.kind === "file") return origin.name;
  if (origin.kind === "link") return origin.url;
  if (origin.kind === "learned") return origin.place;
  return origin.from ? `"${origin.query}" in ${origin.from}` : `"${origin.query}"`;
}

/// When `source` is read again, in words.
function standinSourceRefresh(source) {
  if (source.next_refresh_ms != null) return `Each week, next after ${stamp(source.next_refresh_ms)}`;
  if (source.origin.kind === "learned") return "Never: it grows as you approve the entries Learn from this place drafts there";
  return source.reads_again ? "When you refresh it" : "When you give the file again";
}

/// The topic the form changes, as the stand-in has it; null while it adds one.
function standinEditedTopic() {
  const name = standinState.editing;
  return name === null ? null : standinState.info.topics.find((t) => t.name === name) ?? null;
}

/// The path of the topic `topic`'s sources, or of its source `id` and what follows (`rest`).
function standinSourcesPath(topic, id = null, rest = "") {
  const base = `/api/standin/topics/${encodeURIComponent(topic)}/sources`;
  return id === null ? base : `${base}/${id}${rest}`;
}

/// File `file`, picked for a source, as the sources routes take it: { name, data }, its content
/// in base64. Refused past the 10 MB a document has; the agent refuses, in its words, one it
/// can't read.
async function standinSourceFile(file) {
  const limits = attachLimits();
  const tooBig = `${file.name || "The file"} is larger than 10 MB: a source file is PDF, Word (.docx), Markdown (.md) or text (.txt), up to 10 MB.`;
  if (file.size > limits.bytes) throw new Error(tooBig);
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes.length > limits.bytes) throw new Error(tooBig);
  return { name: file.name ?? "", data: imageBase64(bytes) };
}

/// One of the topic `topic`'s sources as Its sources lists it: its kind and where it comes
/// from; its size, labels, when it was read, when it is read again, what was cut and the
/// knowledge that keeps it; why its last refresh failed, keeping the last copy; then the
/// weekly refresh switch (a link's or a search's), Refresh and Remove.
function standinSourceItem(topic, source) {
  const id = `standin-source-${source.id}`;
  const name = standinSourceName(source);
  const search = source.origin.kind === "search";
  // An FAQ learned from a place grows as you approve entries: it is never read again.
  const learned = source.origin.kind === "learned";
  const facts = [
    ["Size", standinChars(source.chars)],
    ["Labels", source.labels?.length ? source.labels.join(", ") : search ? "None" : "None: not from Microsoft 365"],
    ["Read", stamp(source.read_ms)],
    ["Refresh", standinSourceRefresh(source)],
  ];
  if (source.cut) facts.push(["Cut", source.cut]);
  facts.push(["Kept as", source.knowledge]);
  const failed = source.failed ? [
    el("p", { class: "small warn-text", id: `${id}-failed` }, ...wholeWords(`Its last refresh failed ${stamp(source.failed.at_ms)}: ${source.failed.why}`)),
    el("p", { class: "muted small" }, ...wholeWords(`It keeps the copy read ${stamp(source.read_ms)}, of ${standinChars(source.chars)}.`)),
  ] : [];
  const file = source.reads_again || learned ? null : el("input", {
    type: "file", id: `${id}-file`, accept: attachLimits().accept, hidden: true, tabindex: "-1",
    onchange: async (e) => {
      const [picked] = [...(e.target.files ?? [])];
      e.target.value = "";
      if (picked) await standinRefreshSource(topic.name, source, picked);
    },
  });
  const refresh = learned ? null : el("button", {
    type: "button", class: "btn small", id: `${id}-refresh`, "aria-label": `Refresh ${name}`,
    "aria-describedby": source.failed ? `${id}-failed` : null,
    onclick: () => (file ? file.click() : standinRefreshSource(topic.name, source, null)),
  }, file ? "Refresh from a file…" : "Refresh");
  return el("li", { class: "standin-source", "data-id": String(source.id) },
    el("div", { class: "standin-source-head" },
      el("span", { class: "badge neutral", text: STANDIN_SOURCE_KINDS[source.origin.kind] ?? source.origin.kind }),
      el("span", { class: "standin-grow" }, ...wholeWords(name))),
    el("dl", { class: "facts" },
      ...facts.flatMap(([term, value]) => [el("dt", { text: term }), el("dd", term === "Refresh" ? { id: `${id}-when` } : {}, ...wholeWords(value))])),
    ...failed,
    el("div", { class: "standin-source-actions" },
      source.reads_again ? el("label", { class: "check" },
        el("input", {
          type: "checkbox", id: `${id}-weekly`, class: "standin-source-weekly", checked: source.weekly,
          "aria-describedby": `${id}-when`,
          onchange: (e) => standinSourceWeekly(topic.name, source, e.target),
        }),
        el("span", { text: "Refresh each week" })) : null,
      refresh,
      el("button", {
        "data-icon": "trash", type: "button", class: "btn small danger", id: `${id}-remove`, "aria-label": `Remove ${name}`,
        onclick: () => standinRemoveSource(topic.name, source),
      }, "Remove"),
      file));
}

/// Its sources, in the topic form: the topic's sources with how to add one while it changes a
/// topic (none while it adds one: a source goes to a topic the stand-in has). At the most
/// sources a topic has, Add is off, saying why.
function renderStandinSources() {
  const topic = standinEditedTopic();
  $("#standin-sources-new").hidden = Boolean(topic);
  $("#standin-sources-body").hidden = !topic;
  if (!topic) return;
  const sources = topic.sources ?? [];
  $("#standin-source-list").replaceChildren(...(sources.length
    ? sources.map((source) => standinSourceItem(topic, source))
    : [el("li", { class: "empty", text: "No sources yet: add a file, a link or a Microsoft 365 search below." })]));
  const most = standinState.sourceLimits.sources;
  const full = sources.length >= most;
  $("#standin-source-full").textContent = full ? `It has ${most} sources, the most a topic has: remove one to add another.` : "";
  $("#standin-source-add").disabled = full;
  const labels = standinState.info.labels?.labels ?? [];
  standinWords($("#standin-source-labels-hint"), labels.length
    ? `What it finds keeps its sensitivity labels. Its askers may get ${labels.join(", ")} (Who and limits, What it may share): a search that finds other labels, or content without label information, is refused.`
    : "Its askers may get no Microsoft 365 content now, so a search is refused: allow labels under Who and limits, What it may share.");
  standinShowSourceKind();
}

/// Shows the add-source fields of the kind picked, and names Add for it.
function standinShowSourceKind() {
  const kind = standinChecked("standin-source-kind") ?? "file";
  $("#standin-source-file-hint").hidden = kind !== "file";
  $("#standin-source-link-field").hidden = kind !== "link";
  for (const id of ["#standin-source-query-field", "#standin-source-from-field", "#standin-source-labels-hint"]) {
    $(id).hidden = kind !== "search";
  }
  $("#standin-source-weekly-field").hidden = kind === "file";
  $("#standin-source-add").textContent = { file: "Choose a file…", link: "Add link", search: "Add search" }[kind];
}

/// The add-source fields as a topic form opens: a file, nothing typed, not weekly.
function standinResetSourceForm() {
  standinClearErrors($("#standin-topic-sources"));
  $("#standin-source-list-error").textContent = "";
  standinCheck("standin-source-kind", "file");
  $("#standin-source-link").value = "";
  standinState.sourceQueryFilled = "";
  $("#standin-source-query").value = "";
  $("#standin-source-from").value = "all";
  $("#standin-source-weekly").checked = false;
}

/// Shows a topic's sources as a sources route answered them (`answer`), then reads the
/// stand-in again, for the knowledge its topics answer from and their cards. `focus` names
/// what has the focus then.
async function standinSourcesChanged(answer, focus) {
  if (answer.max_sources) standinState.sourceLimits = { sources: answer.max_sources, chars: answer.max_chars };
  const topic = standinState.info.topics.find((t) => t.name === answer.topic);
  if (topic) topic.sources = answer.sources;
  let reread = "";
  try {
    standinState.info = await api("/api/standin");
  } catch (err) {
    reread = `Couldn't read the stand-in again: ${err.message}`;
  }
  renderStandin();
  renderStandinSources();
  standinShowKnowledgeNone();
  $("#standin-source-list-error").textContent = reread;
  (document.querySelector(focus) ?? $("#standin-source-add")).focus();
}

/// Adds a source to the topic the form changes, as the kind picked says: `file` once it is
/// picked ({ name, data }), else opens the file picker; a link; or a Microsoft 365 search, and
/// whether each is read again each week. A refusal shows by the field it names, in the
/// server's words, keeping what was typed.
async function standinAddSource(file = null) {
  const topic = standinEditedTopic();
  if (!topic) return;
  const part = $("#standin-topic-sources");
  standinClearErrors(part);
  const kind = standinChecked("standin-source-kind") ?? "file";
  if (kind === "file" && !file) {
    $("#standin-source-file").click();
    return;
  }
  const weekly = $("#standin-source-weekly").checked;
  const from = $("#standin-source-from").value;
  const body = kind === "file" ? { file }
    : kind === "link" ? { link: $("#standin-source-link").value, weekly }
      : { search: { query: $("#standin-source-query").value, from: from === "all" ? null : from }, weekly };
  let answer;
  try {
    answer = await standinBusy($("#standin-source-add"), "Adding…", () =>
      api(standinSourcesPath(topic.name), { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(part, err, "#standin-source-error", STANDIN_SOURCE_FIELDS);
    if (!STANDIN_SOURCE_FIELDS[err.body?.field]) $("#standin-source-add").focus();
    return;
  }
  standinResetSourceForm();
  standinCheck("standin-source-kind", kind);
  await standinSourcesChanged(answer, "#standin-source-add");
  toast(`Source ${standinSourceName(answer.added)} added to ${topic.name}`);
}

/// Reads `source` of the topic `topic` again: a file from `file`, picked again, a link or a
/// search as it was added. A failed refresh keeps the last copy: the list shows why, and its
/// size and when it was read stay.
async function standinRefreshSource(topic, source, file) {
  const name = standinSourceName(source);
  const button = $(`#standin-source-${source.id}-refresh`);
  const after = `#standin-source-${source.id}-refresh`;
  $("#standin-source-list-error").textContent = "";
  let body = {};
  try {
    if (file) body = { file: await standinSourceFile(file) };
  } catch (err) {
    $("#standin-source-list-error").textContent = err.message;
    button.focus();
    return;
  }
  let answer;
  try {
    answer = await standinBusy(button, "Refreshing…", () =>
      api(standinSourcesPath(topic, source.id, "/refresh"), { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    if (err.body?.field === "refresh" && Array.isArray(err.body.sources)) {
      await standinSourcesChanged(err.body, after);
      $("#standin-source-list-error").textContent = `Couldn't refresh ${name}: ${err.message}`;
      return;
    }
    $("#standin-source-list-error").textContent = err.message;
    button.focus();
    return;
  }
  await standinSourcesChanged(answer, after);
  toast(`Refreshed ${standinSourceName(answer.refreshed)}`);
}

/// Turns the weekly refresh of `source` of the topic `topic` on or off, as `box` is ticked;
/// a refusal puts it back, saying why.
async function standinSourceWeekly(topic, source, box) {
  const on = box.checked;
  const name = standinSourceName(source);
  $("#standin-source-list-error").textContent = "";
  box.disabled = true;
  let answer;
  try {
    answer = await api(standinSourcesPath(topic, source.id), { method: "PUT", body: JSON.stringify({ weekly: on }) });
  } catch (err) {
    box.checked = !on;
    box.disabled = false;
    box.focus();
    $("#standin-source-list-error").textContent = err.message;
    return;
  }
  await standinSourcesChanged(answer, `#standin-source-${source.id}-weekly`);
  toast(on ? `${name} is refreshed each week` : `${name} is refreshed only when you ask`);
}

/// Removes `source` of the topic `topic`, once confirmed, with the knowledge that keeps it.
async function standinRemoveSource(topic, source) {
  const name = standinSourceName(source);
  const ok = await confirmDialog({
    title: `Remove the source ${name}?`,
    body: `The topic ${topic} no longer answers from it, and its knowledge ${source.knowledge} is removed unless another topic answers from it.`,
    confirm: "Remove source",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  $("#standin-source-list-error").textContent = "";
  let answer;
  try {
    answer = await api(standinSourcesPath(topic, source.id), { method: "DELETE" });
  } catch (err) {
    $("#standin-source-list-error").textContent = err.message;
    $(`#standin-source-${source.id}-remove`)?.focus();
    return;
  }
  await standinSourcesChanged(answer, "#standin-source-add");
  toast(`Source ${name} removed`);
}

// ---------- Where it listens ----------

// How each mode and when reads in a listed chat's choices: short, as a select's options are.
const STANDIN_LISTEN_MODES = {
  off: "Off",
  mentioned: "When I'm mentioned",
  "any-question": "Any question to the group (labeled AI)",
};

const STANDIN_LISTEN_WHEN = {
  away: "While I'm away",
  always: "Always (labeled AI)",
};

// What a listed place does with a question none of its topics covers, as its select offers it.
const STANDIN_OFF_SUBJECT = {
  "stay-quiet": "Stay quiet",
  "take-message": "Take a message",
};

// The control each field the server names in an error of the listening form belongs to: these,
// and each listed chat's, team's and channel's own (see standinListeningFields); any other
// error in a listed chat, team or channel shows under the form.
const STANDIN_LISTENING_FIELDS = {
  unlisted_chats: "standin-unlisted",
  mention_names: "standin-mention-names",
};

const STANDIN_LISTED_KINDS = ["chats", "teams", "channels"];

/// A place's topics as saving sends them: null (none of its own), "all", or a list, copied.
function standinTopicsOf(topics) {
  return Array.isArray(topics) ? [...topics] : topics ?? null;
}

/// The listed chats, teams and channels of `listening` (as /api/standin/listening answers it),
/// each with only the fields saving sends, in the order it sends them: its thresholds, tone,
/// style note, reactions and status too, so saving keeps those `proofkin standin` set.
function standinListenedOf(listening) {
  const answers = ({ topics, off_subject, brief, post_at, draft_at, tone, style, reactions, status }) => ({
    topics: standinTopicsOf(topics), off_subject: off_subject ?? null, brief: brief ?? "",
    post_at: post_at ?? null, draft_at: draft_at ?? null,
    tone: tone ?? null, style: style ?? "", reactions: reactions ?? null, status: status ?? null,
  });
  return {
    chats: listening.chats.map((c) => ({ id: c.id, name: c.name, kind: c.kind, mode: c.mode, when: c.when, ...answers(c) })),
    teams: listening.teams.map((t) => ({ id: t.id, name: t.name, mode: t.mode, when: t.when, ...answers(t) })),
    channels: listening.channels.map((c) => ({
      team: c.team, team_id: c.team_id, channel: c.channel, channel_id: c.channel_id, mode: c.mode, when: c.when,
      ...answers(c),
    })),
  };
}

/// The IDs of the controls of the listed place at `index` of `kind` start with this.
function standinPlaceId(kind, index) {
  return `standin-${kind}-${index}`;
}

/// The controls of each listed chat, team and channel, by the fields the server names in an
/// error (like `chats[0].brief`), with the form's own (STANDIN_LISTENING_FIELDS).
function standinListeningFields() {
  const fields = { ...STANDIN_LISTENING_FIELDS };
  for (const kind of STANDIN_LISTED_KINDS) {
    standinState.listening[kind].forEach((_, i) => {
      const id = standinPlaceId(kind, i);
      fields[`${kind}[${i}].topics`] = `${id}-topics`;
      fields[`${kind}[${i}].off_subject`] = `${id}-off-subject`;
      fields[`${kind}[${i}].brief`] = `${id}-brief`;
      fields[`${kind}[${i}].post_at`] = `${id}-post-at`;
      fields[`${kind}[${i}].draft_at`] = `${id}-draft-at`;
      fields[`${kind}[${i}].tone`] = `${id}-tone`;
      fields[`${kind}[${i}].style`] = `${id}-style`;
      fields[`${kind}[${i}].reactions`] = `${id}-reactions`;
      fields[`${kind}[${i}].status`] = `${id}-status`;
    });
  }
  return fields;
}

/// What a place does off its topics unless the owner says otherwise, by its mode: where it
/// answers any question, it stays quiet; elsewhere, it takes a message.
function standinOffSubjectDefault(mode) {
  return mode === "any-question" ? "stay-quiet" : "take-message";
}

/// Topics as a place answers from them, in words: "all topics", "a, b" or "no topic".
function standinTopicsWords(topics) {
  if (!Array.isArray(topics)) return "all topics";
  return topics.length ? topics.join(", ") : "no topic";
}

/// A brief's length as the API counts it: in characters, not bytes nor UTF-16 units, with a
/// line break counted once however it is typed, after trimming.
function standinBriefLength(text) {
  return [...text.replace(/\r\n?/g, "\n").trim()].length;
}

/// The listed team the channel `place` belongs to, if it is listed.
function standinTeamOf(place) {
  const id = (place.team_id ?? "").toLowerCase();
  return id ? standinState.listening.teams.find((team) => (team.id ?? "").toLowerCase() === id) ?? null : null;
}

/// What the Answers from choice of the place `place` of `kind` means, below it: where its
/// topics come from, and the topics removed from the stand-in that left its pick.
function standinTopicsHint(kind, place) {
  let hint;
  if (Array.isArray(place.topics)) {
    hint = place.topics.length
      ? `It answers only from ${place.topics.join(", ")} there.`
      : "No topic picked: it only takes messages there.";
  } else if (kind === "channels" && place.topics === null) {
    const team = standinTeamOf(place);
    hint = team
      ? `As its team ${team.name || team.id} does: ${standinTopicsWords(team.topics)}.`
      : "Its team isn't listed, so it answers from all topics.";
  } else {
    hint = "Every topic the stand-in has, and those you add later.";
  }
  const removed = standinState.removed?.get(place) ?? [];
  if (removed.length) hint += ` ${standinJoin(removed)} left it when ${removed.length === 1 ? "it was" : "they were"} removed from the stand-in.`;
  return hint;
}

/// Shows again what each listed channel without topics of its own takes from its team.
function standinRefreshChannelTopics() {
  standinState.listening.channels.forEach((place, i) => {
    const hint = document.getElementById(`${standinPlaceId("channels", i)}-topics-hint`);
    if (hint) standinWords(hint, standinTopicsHint("channels", place));
    standinShowPlaceRule("channels", place, i);
  });
}

/// The count under a brief: how many characters of the most it has, and how many too many.
function standinBriefCount(count, text) {
  const max = standinState.info.listening.options.max_brief_chars;
  const length = standinBriefLength(text);
  const over = length - max;
  count.className = over > 0 ? "small warn-text" : "muted small";
  count.textContent = `${length.toLocaleString("en-US")} of ${max.toLocaleString("en-US")} characters${over > 0 ? `: ${over.toLocaleString("en-US")} too many` : ""}`;
}

/// Where the stand-in listens as saved, as PUT /api/standin/listening would send it.
function standinListeningSaved() {
  const listening = standinState.info.listening;
  return {
    unlisted_chats: listening.unlisted_chats,
    mention_names: listening.mention_names,
    ...standinListenedOf(listening),
  };
}

/// What the listening form says, as PUT /api/standin/listening takes it: each setting whole.
/// Its mention names are its chips, then the names typed in its field and not added yet.
function standinListeningBody() {
  const listed = standinState.listening;
  return {
    unlisted_chats: standinChecked("standin-unlisted"),
    mention_names: [...standinState.mentions, ...standinSplit($("#standin-mention-names").value)],
    chats: listed.chats,
    teams: listed.teams,
    channels: listed.channels,
  };
}

function standinFillListening() {
  const listening = standinState.info.listening;
  standinClearErrors($("#standin-listening-form"));
  standinCheck("standin-unlisted", listening.unlisted_chats);
  standinState.mentions = [...listening.mention_names];
  $("#standin-mention-names").value = "";
  $("#standin-mention-status").textContent = "";
  renderStandinMentions();
  const yours = listening.display_name ? `your display name, ${listening.display_name}` : "your display name";
  standinWords($("#standin-mention-names-hint"), `Names besides ${yours}, separated by commas. Once you add one, in a chat set to When I'm mentioned, a message that names it or your display name as whole words counts as mentioning you; without any, only Teams @mentions count.`);
  $("#standin-listened-status").textContent = "";
  standinState.listening = standinListenedOf(listening);
  // The topics removed from the stand-in that left each saved place's pick, by its entry.
  standinState.removed = new WeakMap(STANDIN_LISTED_KINDS.flatMap((kind) =>
    standinState.listening[kind].map((place, i) => [place, listening[kind][i].removed_topics ?? []])));
  renderStandinListened();
  standinFillTryPlaces();
  standinFillLearnPlaces();
}

/// Mention names as chips (#1849): each name the tab has, saved or added since, with the
/// button that takes it off; the field under them adds more.
function renderStandinMentions() {
  const names = standinState.mentions;
  $("#standin-mention-list").replaceChildren(...(names.length
    ? names.map((name) => standinChip(name, `Remove mention name ${name}`, () => standinRemoveMention(name)))
    : [el("li", { class: "empty", text: "None yet: only Teams @mentions count." })]));
}

/// Adds the names typed in Mention names, separated by commas, to its chips, each once whatever
/// its case, as the server keeps them; nothing is saved until Save changes.
function standinAddMentions() {
  const input = $("#standin-mention-names");
  const typed = standinSplit(input.value);
  if (!typed.length) {
    input.focus();
    return;
  }
  const names = standinState.mentions;
  const added = [];
  for (const name of typed) {
    if (names.some((n) => n.toLowerCase() === name.toLowerCase())) continue;
    names.push(name);
    added.push(name);
  }
  input.value = "";
  renderStandinMentions();
  standinWords($("#standin-mention-status"), added.length
    ? `${standinJoin(added)} added: save changes to keep ${added.length === 1 ? "it" : "them"}.`
    : `${standinJoin(typed)} ${typed.length === 1 ? "is" : "are"} already there.`);
  input.focus();
  standinShowUnsaved();
}

/// Takes the mention name `name` off the chips until the tab is saved; focus goes to the next
/// chip's button, or to the field once none is left.
function standinRemoveMention(name) {
  const names = standinState.mentions;
  const at = names.indexOf(name);
  if (at < 0) return;
  names.splice(at, 1);
  renderStandinMentions();
  standinWords($("#standin-mention-status"), `${name} removed: save changes to stop counting it.`);
  const left = [...document.querySelectorAll("#standin-mention-list button")];
  (left[Math.min(at, left.length - 1)] ?? $("#standin-mention-names")).focus();
  standinShowUnsaved();
}

/// A listed chat's, team's or channel's name (`kind` is `chats`, `teams` or `channels`).
function standinPlaceName(kind, place) {
  if (kind === "channels") return `${place.team} / ${place.channel}`;
  return place.name || place.id;
}

/// What a listed chat, team or channel is, in words.
function standinPlaceKind(kind, place) {
  if (kind === "chats") return place.kind === "meeting" ? "Meeting chat" : "Group chat";
  if (kind === "teams") return "Team: its channels you don't list on their own";
  if (place.team_id && place.channel_id) return `Channel of the team ${place.team}`;
  return `Channel of the team ${place.team}, not looked up yet: it listens there once proofkin standin channel add looks it up`;
}

/// The key of a looked-up channel `place` in standinState.readers: its team's and its own IDs.
function standinReadersKey(place) {
  return `${place.team_id ?? ""} ${place.channel_id ?? ""}`.toLowerCase();
}

/// Why questions get only take-a-message replies in the channel `place`, as the server said
/// when it listed the channel, in a note; none when it didn't say so.
function standinReadersNote(place) {
  const why = standinState.readers[standinReadersKey(place)];
  return why ? el("p", { class: "small warn-text standin-readers" }, ...wholeWords(why)) : null;
}

/// Whether `a` and `b`, places of `kind`, are the same: the same ID (a channel's and its
/// team's), or channels not looked up by their names, whatever their case.
function standinSamePlace(kind, a, b) {
  const same = (x, y) => (x ?? "").toLowerCase() === (y ?? "").toLowerCase();
  if (kind !== "channels") return same(a.id, b.id);
  if (a.channel_id && b.channel_id) return same(a.channel_id, b.channel_id) && same(a.team_id, b.team_id);
  return same(a.team, b.team) && same(a.channel, b.channel);
}

/// Whether a place of `kind` like `place` is in the list.
function standinListed(kind, place) {
  return standinState.listening[kind].some((listed) => standinSamePlace(kind, listed, place));
}

/// The place of `kind` that `place`, as the tab edits it, is as saved, with its status, its
/// score and why a run sent it back to practice (see /api/standin/listening); none for one
/// added since the tab was filled.
function standinSavedPlace(kind, place) {
  return standinState.info.listening[kind].find((saved) => standinSamePlace(kind, saved, place)) ?? null;
}

// A place's status, as its Status offers it; Go live in place of Live while it isn't live.
const STANDIN_PLACE_STATUS = {
  practice: "Practice",
  live: "Live",
  paused: "Paused",
};

/// Whether the saved place `saved` may be set live: it is, or it meets the bar to go live and
/// Teams replies are on.
function standinGoLiveOffered(saved) {
  if (!saved) return false;
  if (saved.status === "live") return true;
  return Boolean(saved.score?.meets_bar) && Boolean(standinState.info.listening.teams_replies?.on);
}

/// What the Status of the place saved as `saved` says under it: a new place starts in
/// practice; else its score, then that it is live, that Go live is offered, or what it needs
/// to go live, in the server's words, Teams replies on among them.
function standinStatusHint(saved) {
  if (!saved) {
    return "New: once you save changes, it practices here, posting nothing, and what it would have answered waits for you to grade under Waiting for you.";
  }
  if (!saved.score) return "Its score shows once proofkin standin channel add looks the channel up.";
  const teams = standinState.info.listening.teams_replies;
  const parts = [`Score: ${saved.score.shown}.`];
  if (saved.status === "live") {
    parts.push("Live: it posts its replies here.");
  } else {
    if (saved.status === "paused") parts.push("Paused: it reads nothing here.");
    if (standinGoLiveOffered(saved)) {
      parts.push("It meets the bar: pick Go live, then save changes.");
    } else {
      const missing = [...saved.score.missing];
      if (!teams?.on) missing.push("Teams replies on");
      parts.push(`To go live, it needs ${missing.join("; and ")}.`);
    }
  }
  if (teams && !teams.on) parts.push(`Teams replies are ${teams.shown}.`);
  return parts.join(" ");
}

/// The topics a run of eval cases names, in words: "the topic a", "the topics a and b".
function standinTopicsChanged(topics) {
  return topics.length === 1 ? `the topic ${topics[0]}` : `the topics ${standinJoin(topics)}`;
}

// What an eval case expects the stand-in to decide, and what a run decided, in words.
const STANDIN_EVAL_EXPECTED = { answer: "answer it", "take-message": "take a message" };
const STANDIN_EVAL_GOT = {
  answer: "answered",
  clarify: "asked a clarifying question",
  "take-message": "took a message",
  skip: "skipped it",
  "answer-candidate": "left it to the model",
};

/// An eval case as a run ran it, in words: the question, what it should decide, and what it
/// decided.
function standinEvalCase(c) {
  const expected = STANDIN_EVAL_EXPECTED[c.expected] ?? c.expected;
  return `"${c.question}": it should ${expected}, and it ${STANDIN_EVAL_GOT[c.got] ?? c.got}.`;
}

/// Why a run of its eval cases sent the place `name` back to practice (`sent`, as
/// /api/standin/listening gives it): when, after a change to which topics, its share passed
/// against the bar, and each case that failed.
function standinSentBack(sent, name) {
  const share = sent.total ? Math.floor((sent.passed * 100) / sent.total) : 0;
  return el("div", { class: "standin-sent-back small" },
    el("p", { class: "warn-text" }, ...wholeWords(`Back in practice since ${stamp(sent.at_ms)}: after a change to ${standinTopicsChanged(sent.topics)}, run ${sent.run} of its eval cases passed ${sent.passed} of ${sent.total} (${share}%), under the ${sent.bar}% it needs to stay live.`)),
    sent.failed.length ? el("ul", { class: "plain-list", "aria-label": `Eval cases that failed in ${name}` },
      ...sent.failed.map((failed) => el("li", {}, ...wholeWords(`Failed: ${standinEvalCase(failed)}`)))) : null);
}

/// A listed place's Status (practice, live or paused), changed in the list until it is saved:
/// Go live is offered only once the place meets the bar and Teams replies are on; under it,
/// the score, what is missing to go live, and why a run sent it back to practice, if one did.
/// Its `control` goes in the place's row, its `notes` under it.
function standinPlaceStatus(kind, place, index, name) {
  const id = standinPlaceId(kind, index);
  const saved = standinSavedPlace(kind, place);
  const offered = standinGoLiveOffered(saved);
  const status = el("select", {
    id: `${id}-status`, class: "standin-place-status", "aria-label": `Status in ${name}`,
    "aria-describedby": `${id}-status-hint ${id}-rule ${id}-status-error`,
  }, ...standinState.info.listening.options.status.map((o) => el("option", {
    value: o.id, disabled: o.id === "live" && !offered,
    text: o.id === "live" && saved?.status !== "live" ? "Go live" : STANDIN_PLACE_STATUS[o.id] ?? standinCap(o.shown),
  })));
  status.value = place.status ?? "practice";
  const rule = el("div", { class: "standin-place-rule", id: `${id}-rule` });
  standinShowPlaceRule(kind, place, index, rule);
  status.addEventListener("change", () => {
    place.status = status.value;
    standinShowPlaceRule(kind, place, index);
  });
  return {
    control: el("label", { class: "field" }, el("span", { text: "Status" }), status),
    notes: el("div", { class: "standin-place-practice" },
      el("p", { class: "muted small", id: `${id}-status-hint` }, ...wholeWords(standinStatusHint(saved))),
      rule,
      el("p", { class: "form-error field-error", id: `${id}-status-error`, role: "alert" }),
      saved?.sent_back ? standinSentBack(saved.sent_back, name) : null),
  };
}

/// The list's item for the listed `place` of `kind`, once it shows.
function standinListedItem(kind, place) {
  let at = 0;
  for (const k of STANDIN_LISTED_KINDS) {
    if (k === kind) {
      at += standinState.listening[k].indexOf(place);
      break;
    }
    at += standinState.listening[k].length;
  }
  return document.querySelectorAll("#standin-listened-list li.standin-entry")[at] ?? null;
}

function renderStandinListened() {
  const listed = standinState.listening;
  const items = STANDIN_LISTED_KINDS.flatMap((kind) => listed[kind].map((place, i) => standinListenedEntry(kind, place, i)));
  $("#standin-listened-list").replaceChildren(...(items.length ? items : [el("li", {
    class: "empty muted small",
    text: "None yet: add a group chat, meeting chat, team or channel below, then set how it listens there.",
  })]));
}

/// A field of a listed place: `label` above `control` (whose ID it is for), then `hints`, then
/// where the server's error about it shows.
function standinPlaceField(control, label, ...hints) {
  return el("div", { class: "field" },
    el("label", { for: control.id }, label),
    control,
    ...hints,
    el("p", { class: "form-error field-error", id: `${control.id}-error`, role: "alert" }));
}

/// What the listed `place` of `kind` (the `index`th) answers from there, each changed in the
/// list until it is saved: Answers from (all topics, a pick of the stand-in's, or for a
/// channel, its team's), Off-subject questions (the default for its mode until picked; see
/// `syncDefault`, which the mode calls) and its brief, with a count of its characters.
function standinPlaceAnswers(kind, place, index, name) {
  const id = standinPlaceId(kind, index);
  const options = standinState.info.listening.options;
  const offered = [...options.topics];
  if (Array.isArray(place.topics)) for (const t of place.topics) if (!offered.includes(t)) offered.push(t);

  const ways = [["all", "All topics"], ["pick", "Topics I pick"]];
  if (kind === "channels") ways.unshift(["team", "Its team's topics"]);
  const topics = el("select", { id: `${id}-topics`, class: "standin-place-topics", "aria-describedby": `${id}-topics-hint ${id}-topics-error` },
    ...ways.map(([value, text]) => el("option", { value, text })));
  const way = () => (Array.isArray(place.topics) ? "pick" : kind === "channels" && place.topics === null ? "team" : "all");
  topics.value = way();
  const topicsHint = el("span", { class: "muted small", id: `${id}-topics-hint` });
  const showHint = () => {
    standinWords(topicsHint, standinTopicsHint(kind, place));
    standinShowPlaceRule(kind, place, index);
    if (kind === "teams") standinRefreshChannelTopics();
  };
  showHint();
  const boxes = offered.map((topic) => standinPick("standin-place-topic", topic,
    Array.isArray(place.topics) && place.topics.includes(topic), topic));
  const pickList = el("fieldset", { class: "field form-grid-full standin-topic-pick", hidden: way() !== "pick" },
    el("legend", {}, ...wholeWords(`Topics it answers from in ${name}`)),
    ...(boxes.length ? boxes : [el("p", { class: "muted small", text: "The stand-in has no topics yet: add one in Topics." })]));
  const picked = () => [...pickList.querySelectorAll("input.standin-place-topic")].filter((c) => c.checked).map((c) => c.value);
  pickList.addEventListener("change", () => {
    place.topics = picked();
    showHint();
  });
  topics.addEventListener("change", () => {
    // All topics is a chat's or a team's default; a channel says so, or it takes its team's.
    place.topics = topics.value === "pick" ? picked() : topics.value === "all" && kind === "channels" ? "all" : null;
    pickList.hidden = topics.value !== "pick";
    showHint();
  });

  const offSubject = el("select", { id: `${id}-off-subject`, class: "standin-place-off-subject", "aria-describedby": `${id}-off-subject-hint ${id}-off-subject-error` },
    ...options.off_subject.map((o) => el("option", { value: o.id })));
  const syncDefault = () => {
    const fallback = standinOffSubjectDefault(place.mode);
    for (const o of offSubject.querySelectorAll("option")) {
      const words = STANDIN_OFF_SUBJECT[o.value] ?? o.value;
      o.textContent = o.value === fallback ? `${words} (default for its mode)` : words;
    }
    offSubject.value = place.off_subject ?? fallback;
  };
  syncDefault();
  offSubject.addEventListener("change", () => {
    place.off_subject = offSubject.value;
  });

  const brief = el("textarea", {
    id: `${id}-brief`, class: "standin-place-brief", rows: "2", spellcheck: "true",
    "aria-describedby": `${id}-brief-hint ${id}-brief-count ${id}-brief-error`,
  });
  brief.value = place.brief;
  const count = el("span", { id: `${id}-brief-count` });
  standinBriefCount(count, place.brief);
  brief.addEventListener("input", () => {
    place.brief = brief.value;
    standinBriefCount(count, brief.value);
  });
  const briefHint = kind === "channels"
    ? "Who asks here and about what, for the model to answer by. It never overrides the rules. Empty: its team's brief."
    : "Who asks here and about what, for the model to answer by. It never overrides the rules.";
  const briefField = standinPlaceField(brief, ["Brief ", el("span", { class: "muted", text: "(optional)" })],
    el("span", { class: "muted small", id: `${id}-brief-hint`, text: briefHint }), count);
  briefField.className = "field form-grid-full";

  // Post at and draft at here: none of its own (null) until typed; where its topic sets one
  // too, the higher applies.
  const defaults = standinState.info.confidence;
  const threshold = (key, label, fallback, hint) => {
    const input = el("input", {
      id: `${id}-${key}`, type: "text", inputmode: "numeric", autocomplete: "off", spellcheck: "false",
      class: `standin-place-${key}`, placeholder: String(fallback),
      "aria-describedby": `${id}-${key}-hint ${id}-${key}-error`,
    });
    const field = key === "post-at" ? "post_at" : "draft_at";
    input.value = place[field] ?? "";
    input.addEventListener("input", () => {
      place[field] = standinNumber(input.value);
    });
    return standinPlaceField(input, [label, " ", el("span", { class: "muted", text: "(optional)" })],
      el("span", { class: "muted small", id: `${id}-${key}-hint`, text: hint }));
  };

  // How it writes its replies there, and what it does with the reaction it picks for a
  // question that mentions you: none of its own (null) until picked; a channel's is its
  // team's then.
  const channel = kind === "channels";
  const tone = el("select", {
    id: `${id}-tone`, class: "standin-place-tone", "aria-describedby": `${id}-tone-hint ${id}-tone-error`,
  });
  standinToneOptions(tone, channel ? "Its team's" : "Default", place.tone);
  tone.addEventListener("change", () => {
    place.tone = tone.value || null;
  });
  const style = el("input", {
    id: `${id}-style`, type: "text", maxlength: String(options.max_style_chars), autocomplete: "off",
    class: "standin-place-style", "aria-describedby": `${id}-style-hint ${id}-style-error`,
  });
  style.value = place.style ?? "";
  style.addEventListener("input", () => {
    place.style = style.value;
  });
  const reactions = el("select", {
    id: `${id}-reactions`, class: "standin-place-reactions",
    "aria-describedby": `${id}-reactions-hint ${id}-reactions-error`,
  },
  channel ? el("option", { value: "", text: "Its team's" }) : null,
  ...options.reactions.map((o) => el("option", {
    value: o.id, text: o.id === "off" && !channel ? "Off (default)" : standinCap(o.shown),
  })));
  reactions.value = place.reactions ?? (channel ? "" : "off");
  reactions.addEventListener("change", () => {
    place.reactions = reactions.value || null;
  });
  const refused = standinState.info.listening.reactions_refused_ms;
  const reactionsHint = `For a question that mentions you: suggested to you in Waiting for you and the log, or added to the message through Work IQ. Only 👀 👍 ✅ 🙏 🎉, never a negative one.${refused
    ? ` Work IQ refused a reaction ${stamp(refused)}, so it only suggests them until you set a place to react automatically again.`
    : ""}`;

  return {
    syncDefault,
    nodes: [
      standinPlaceField(topics, "Answers from", topicsHint),
      standinPlaceField(offSubject, "Off-subject questions", el("span", {
        class: "muted small", id: `${id}-off-subject-hint`,
        text: "When none of its topics here covers a question. Stay quiet: no reply, and it isn't queued. A question that mentions you always gets a message taken.",
      })),
      pickList,
      briefField,
      threshold("post-at", "Post at", defaults.post_at,
        `From 0 to 100: an answer here that scores this or more is posted. Empty: its topic's, or ${defaults.post_at}, the default. Where both set one, the higher applies.`),
      threshold("draft-at", "Draft at", defaults.draft_at,
        `From 0 to 100: one that scores this or more, but less than post at, waits for you as a draft; below it, it takes a message. Empty: its topic's, or ${defaults.draft_at}, the default.`),
      standinPlaceField(tone, "Tone of replies", el("span", {
        class: "muted small", id: `${id}-tone-hint`,
        text: `It wins over the topic's.${channel ? " Its team's: as its team says, else the topic's or professional." : " Default: the topic's, or professional."} With a style note here, professional.`,
      })),
      standinPlaceField(style, ["Style note ", el("span", { class: "muted", text: "(optional)" })], el("span", {
        class: "muted small", id: `${id}-style-hint`,
        text: "One line on how to write here, like Use first names. It never changes what a reply says.",
      })),
      standinPlaceField(reactions, "Reactions", el("span", { class: "muted small", id: `${id}-reactions-hint`, text: reactionsHint })),
    ],
  };
}

/// A listed chat, team or channel (the `index`th of `kind`), as a compact row: its name and
/// what it is beside its mode, when it answers there and Remove; then what it answers from
/// there (see standinPlaceAnswers), each changed in the list until it is saved.
function standinListenedEntry(kind, place, index) {
  const options = standinState.info.listening.options;
  const name = standinPlaceName(kind, place);
  const choices = (list, words) => list.map((o) => el("option", { value: o.id, text: words[o.id] ?? o.shown }));
  const mode = el("select", { class: "standin-listen-mode", "aria-label": `Mode in ${name}` },
    ...choices(options.mode, STANDIN_LISTEN_MODES));
  mode.value = place.mode;
  const when = el("select", { class: "standin-listen-when", "aria-label": `When it answers in ${name}` },
    ...choices(options.when, STANDIN_LISTEN_WHEN));
  when.value = place.when;
  when.disabled = place.mode === "off";
  const answers = standinPlaceAnswers(kind, place, index, name);
  const status = standinPlaceStatus(kind, place, index, name);
  // Set up answering here (ui/standin-setup.js), on a page that has it.
  const setup = typeof standinSetupRow === "function" ? standinSetupRow(kind, place, name) : null;
  mode.addEventListener("change", () => {
    place.mode = mode.value;
    when.disabled = place.mode === "off";
    answers.syncDefault();
    standinShowPlaceRule(kind, place, index);
  });
  when.addEventListener("change", () => {
    place.when = when.value;
  });
  const remove = el("button", { "data-icon": "trash", type: "button", class: "btn small danger", "aria-label": `Remove ${name}`, text: "Remove" });
  remove.addEventListener("click", () => standinUnlist(kind, place));
  return el("li", { class: "standin-entry standin-place", "data-kind": kind },
    el("div", { class: "standin-place-row" },
      el("div", { class: "standin-place-what" },
        el("div", { class: "standin-entry-head" }, ...wholeWords(name)),
        el("p", { class: "muted small" }, ...wholeWords(standinPlaceKind(kind, place)))),
      el("label", { class: "field" }, el("span", { text: "Mode" }), mode),
      el("label", { class: "field" }, el("span", { text: "When it answers" }), when),
      status.control,
      setup?.control ?? null,
      standinLearnButton(kind, place, name),
      remove),
    setup?.note ?? null,
    status.notes,
    kind === "channels" ? standinReadersNote(place) : null,
    el("div", { class: "form-grid standin-place-answers" }, ...answers.nodes));
}

/// Adds `place` to the list of `kind`, until it is saved; focus goes to its mode.
function standinList(kind, place) {
  if (standinListed(kind, place)) return;
  standinState.listening[kind].push(place);
  renderStandinListened();
  renderStandinFound();
  standinWords($("#standin-listened-status"), `${standinPlaceName(kind, place)} added: set how it listens there, then save changes.`);
  standinListedItem(kind, place)?.querySelector("select.standin-listen-mode").focus();
  standinShowUnsaved();
}

/// Takes `place` out of the list of `kind`, until it is saved; focus goes to the next one's
/// mode, or to the list once it is empty.
function standinUnlist(kind, place) {
  const items = [...document.querySelectorAll("#standin-listened-list li.standin-entry")];
  const at = items.indexOf(standinListedItem(kind, place));
  const list = standinState.listening[kind];
  if (!list.includes(place)) return;
  list.splice(list.indexOf(place), 1);
  renderStandinListened();
  renderStandinFound();
  standinWords($("#standin-listened-status"), `${standinPlaceName(kind, place)} removed: save changes to stop listening there.`);
  const left = [...document.querySelectorAll("#standin-listened-list select.standin-listen-mode")];
  (left[Math.min(at, left.length - 1)] ?? $("#standin-listened-list")).focus();
  standinShowUnsaved();
}

async function standinSaveListening() {
  const form = $("#standin-listening-form");
  standinClearErrors(form);
  const body = standinListeningBody();
  if (JSON.stringify(body) === JSON.stringify(standinListeningSaved())) {
    toast("Nothing to save: no setting changed");
    return;
  }
  let saved;
  try {
    saved = await standinBusy($("#standin-listening-submit"), "Saving…", () =>
      api("/api/standin/listening", { method: "PUT", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(form, err, "#standin-listening-error", standinListeningFields());
    return;
  }
  standinState.info = { ...standinState.info, listening: saved };
  standinFillListening();
  standinShowUnsaved();
  renderStandinFound();
  toast("Where it listens saved");
  // Polls names the chats it read as the saved settings know them.
  await loadStandin();
}

/// The button that adds `place` (of `kind`) to the list as `name`, or says it is listed.
function standinAddButton(kind, place, name, text = "Add") {
  const listed = standinListed(kind, place);
  return el("button", {
    type: "button", class: "btn small", disabled: listed,
    "aria-label": listed ? `${name} is listed` : `Add ${name}`,
    text: listed ? "Listed" : text,
    onclick: () => standinList(kind, place),
  });
}

/// What a place added from a search answers from until it is set: none of its own topics (all
/// of them, or for a channel, its team's), the default for its mode off them, no brief, and no
/// thresholds, tone, style note or reactions of its own; and it practices there first.
const STANDIN_NEW_ANSWERS = Object.freeze({
  topics: null, off_subject: null, brief: "", post_at: null, draft_at: null, tone: null, style: "", reactions: null,
  status: "practice",
});

/// A chat the search found, with Add.
function standinFoundChat(chat) {
  const place = { id: chat.id, name: chat.name, kind: chat.kind, mode: "mentioned", when: "away", ...STANDIN_NEW_ANSWERS };
  const name = standinPlaceName("chats", place);
  return el("li", { class: "standin-entry standin-found", "data-id": chat.id },
    el("div", { class: "standin-entry-head" }, ...wholeWords(name)),
    el("p", { class: "muted small" }, ...wholeWords(standinPlaceKind("chats", place))),
    el("div", { class: "standin-entry-actions" }, standinAddButton("chats", place, name)));
}

/// A team the search found, with Add team, and its channels (each with Add) once shown.
function standinFoundTeam(team) {
  const place = { id: team.id, name: team.name, mode: "mentioned", when: "away", ...STANDIN_NEW_ANSWERS };
  const name = standinPlaceName("teams", place);
  const channels = standinState.found.channels[team.id];
  const show = el("button", {
    type: "button", class: "btn small standin-team-channels", "aria-label": `Channels of ${name}`,
    "aria-expanded": String(Boolean(channels)), text: channels ? "Hide channels" : "Show channels",
  });
  show.addEventListener("click", () => standinTeamChannels(team, show));
  const listed = (channels ?? []).map((channel) => {
    const found = {
      team: channel.team, team_id: channel.team_id, channel: channel.channel, channel_id: channel.channel_id,
      mode: "mentioned", when: "away", ...STANDIN_NEW_ANSWERS,
    };
    return el("li", { class: "standin-found-channel" },
      el("span", { class: "standin-grow" }, ...wholeWords(channel.channel)),
      standinAddButton("channels", found, standinPlaceName("channels", found)),
      standinReadersNote(found));
  });
  return el("li", { class: "standin-entry standin-found", "data-id": team.id },
    el("div", { class: "standin-entry-head" }, ...wholeWords(name)),
    el("p", { class: "muted small", text: "Team" }),
    el("div", { class: "standin-entry-actions" }, standinAddButton("teams", place, `the team ${name}`, "Add team"), show),
    channels && listed.length ? el("ul", { class: "plain-list standin-found-channels", role: "list", "aria-label": `Channels of the team ${name}` }, ...listed) : null,
    channels && !listed.length ? el("p", { class: "muted small", text: "It has no channels you can see." }) : null);
}

function renderStandinFound() {
  const found = standinState.found;
  $("#standin-find-list").replaceChildren(...(found
    ? found.items.map((item) => (found.what === "chats" ? standinFoundChat(item) : standinFoundTeam(item)))
    : []));
}

/// Searches the owner's group and meeting chats, or teams, as picked, through Work IQ.
async function standinFind() {
  const form = $("#standin-find-form");
  standinClearErrors(form);
  const what = standinChecked("standin-find-what") ?? "chats";
  const search = $("#standin-find-text").value.trim();
  const query = search ? `?search=${encodeURIComponent(search)}` : "";
  let found;
  try {
    found = await standinBusy($("#standin-find-submit"), "Searching…", () => api(`/api/standin/${what}${query}`));
  } catch (err) {
    standinShowError(form, err, "#standin-find-error", { search: "standin-find-text" });
    return;
  }
  const items = found[what] ?? [];
  standinState.found = { what, items, channels: {} };
  renderStandinFound();
  const [one, many, none] = what === "chats"
    ? ["chat", "chats", "No group or meeting chat found"] : ["team", "teams", "No team found"];
  const count = items.length ? `${items.length} ${items.length === 1 ? one : many} found` : none;
  const more = found.more ? ": Proofkin reads only the first pages of them, so search to narrow them down" : "";
  standinWords($("#standin-find-status"), `${count}${more}.`);
}

/// Shows the channels of the team `team` under it, read through Work IQ, or hides them.
async function standinTeamChannels(team, button) {
  const found = standinState.found;
  const refocus = () => document.querySelector(`#standin-find-list li[data-id="${CSS.escape(team.id)}"] .standin-team-channels`)?.focus();
  $("#standin-find-error").textContent = "";
  if (found.channels[team.id]) {
    delete found.channels[team.id];
    renderStandinFound();
    refocus();
    return;
  }
  let answer;
  try {
    answer = await standinBusy(button, "Showing channels…", () =>
      api(`/api/standin/teams/${encodeURIComponent(team.id)}/channels`));
  } catch (err) {
    $("#standin-find-error").textContent = err.message;
    return;
  }
  if (standinState.found !== found) return;
  found.channels[team.id] = answer.channels;
  for (const channel of answer.channels) {
    standinState.readers[standinReadersKey(channel)] = channel.take_messages_only ?? null;
  }
  renderStandinFound();
  refocus();
  const n = answer.channels.length;
  standinWords($("#standin-find-status"), `${team.name || team.id} has ${n} ${n === 1 ? "channel" : "channels"} you can see.`);
}

// How far back Polls looks, in milliseconds, and the most rows Show reads lists.
const STANDIN_READ_SPAN_MS = 24 * 60 * 60 * 1000;
const STANDIN_READ_ROWS = 30;

/// Each kind of chat or channel a poll reads (Place in src/standin/polls.rs): its name where
/// the stand-in keeps none, as the server gives it, then in words, alone and counted.
const STANDIN_READ_KINDS = {
  group: { unnamed: "a group chat", label: "Group chat", one: "group chat", many: "group chats", short: "group" },
  meeting: { unnamed: "a meeting chat", label: "Meeting chat", one: "meeting chat", many: "meeting chats", short: "meeting" },
  "one-on-one": { unnamed: "a 1:1 chat", label: "1:1 chat", one: "1:1 chat", many: "1:1 chats", short: "1:1" },
  channel: { unnamed: "a channel", label: "Channel", one: "channel", many: "channels", short: "channel" },
};

/// How many chats and channels `reads` holds, as "3 chats read", "1 chat and 2 channels read"
/// or "nothing read"; with `kinds`, the chats by kind too: "28 chats (17 group, 8 meeting, 3
/// 1:1) read".
function standinReadTally(reads, kinds = false) {
  const channels = reads.filter((place) => place.kind === "channel").length;
  const chats = reads.length - channels;
  const byKind = Object.entries(STANDIN_READ_KINDS).filter(([kind]) => kind !== "channel")
    .map(([kind, words]) => [reads.filter((place) => place.kind === kind).length, words.short])
    .filter(([n]) => n).map(([n, short]) => `${n} ${short}`);
  const parts = [];
  if (chats) parts.push(`${chats} ${chats === 1 ? "chat" : "chats"}${kinds && byKind.length ? ` (${byKind.join(", ")})` : ""}`);
  if (channels) parts.push(`${channels} ${channels === 1 ? "channel" : "channels"}`);
  return parts.length ? `${parts.join(" and ")} read` : "nothing read";
}

/// The lines of Polls for `reads` (those read last first): the chats and channels without a
/// name of their own one line per kind, with how many and when one was last read; a named one
/// (a listed chat, a watched channel) a line of its own. Lines read last first.
function standinReadLines(reads) {
  const lines = new Map();
  for (const place of reads) {
    const kind = STANDIN_READ_KINDS[place.kind];
    const unnamed = Boolean(kind) && place.name === kind.unnamed;
    const key = unnamed ? place.kind : `${place.kind}\n${place.team ?? ""}\n${place.id}`;
    const line = lines.get(key);
    if (line) line.count += 1;
    else lines.set(key, { place, kind, unnamed, count: 1 });
  }
  return [...lines.values()].map(({ place, kind, unnamed, count }) => el("li", { class: "standin-read-line" },
    el("span", { class: "standin-grow" }, ...wholeWords(unnamed ? `${count} ${count === 1 ? kind.one : kind.many}` : place.name)),
    el("span", {
      class: "muted small",
      text: unnamed ? `last read ${stamp(place.at_ms)}` : `${kind ? `${kind.label}, ` : ""}read ${stamp(place.at_ms)}`,
    })));
}

// What became of a question in the stand-in's log, as Show reads… counts it in a place: a reply
// that wasn't posted (a dry run, or its posting failed) counts as that, whatever it decided.
const STANDIN_READ_FOUND = [
  ["answer", "answered"], ["practice", "would have answered"], ["dry-run", "not posted (dry run)"],
  ["failed", "not posted (posting failed)"], ["clarify", "asked to clarify"],
  ["take-message", "message taken"], ["answer-candidate", "left to the model"], ["skip", "skipped"],
];

/// What the polls found in the chat or channel `place` since `since`: the questions asked there
/// that the stand-in's log holds, counted by what became of them, as "2 questions: 1 answered,
/// 1 skipped", or "No question"; not known while the log isn't read. The polls keep no more
/// than which places they read, so this comes from the log (#2784): its rows read so far, whose
/// summaries leave out a channel's team (#3182).
function standinReadFound(place, since) {
  const log = standinState.log?.log;
  if (!Array.isArray(log)) return "Not known: the log isn't read";
  const same = (a, b) => String(a ?? "").toLowerCase() === String(b ?? "").toLowerCase();
  const asked = log.filter((entry) => entry.at_ms >= since && same(entry.where, place.id)
    && (place.kind !== "channel" || entry.team_id === undefined || same(entry.team_id, place.team)));
  if (!asked.length) return "No question";
  const counts = new Map();
  for (const entry of asked) {
    const posted = entry.posting?.result;
    const decision = entry.practice || posted === "practice" ? "practice"
      : posted === "dry-run" || posted === "failed" ? posted : entry.decision;
    counts.set(decision, (counts.get(decision) ?? 0) + 1);
  }
  const parts = STANDIN_READ_FOUND.filter(([decision]) => counts.has(decision))
    .map(([decision, words]) => `${counts.get(decision)} ${words}`);
  return `${asked.length} ${asked.length === 1 ? "question" : "questions"}: ${parts.join(", ")}`;
}

/// Show reads…'s table: each chat and channel of `reads` a row, with its kind, when it was last
/// read and what the polls found there since `since`, at most STANDIN_READ_ROWS of them.
function standinReadTable(reads, since) {
  const rows = reads.slice(0, STANDIN_READ_ROWS).map((place) => el("tr", {},
    el("td", {}, ...wholeWords(place.name)),
    el("td", { text: STANDIN_READ_KINDS[place.kind]?.label ?? place.kind }),
    el("td", { text: stamp(place.at_ms) }),
    el("td", { text: standinReadFound(place, since) })));
  const more = reads.length - rows.length;
  const table = el("div", { class: "standin-read-table", role: "region", "aria-label": "Chats and channels read in the last 24 h", tabindex: "0" },
    el("table", {},
      el("caption", { class: "muted small", text: "Read in the last 24 h, last first" }),
      el("thead", {}, el("tr", {},
        el("th", { scope: "col", text: "Place" }),
        el("th", { scope: "col", text: "Kind" }),
        el("th", { scope: "col", text: "Last read" }),
        el("th", { scope: "col", text: "Found" }))),
      el("tbody", {}, ...rows)));
  return more > 0
    ? [table, el("p", { class: "muted small", text: `And ${more} more read earlier in the last 24 h.` })]
    : [table];
}

/// Polls, in the tab (#2784): when the agent last polled and what that poll read; what the polls
/// read in the last 24 h, the chats by kind, and when the agent wasn't running when polls were
/// due, an outage still going on included; a line per kind of unnamed chat and per named place
/// read; and, folded under Show reads…, a table of them.
function renderStandinRead() {
  const polls = standinState.info.polls;
  const read = polls.read ?? [];
  const last = polls.last_ms
    ? `Last poll ${stamp(polls.last_ms)}, ${polls.service ? "by the agent's sign-in service" : "by an agent you started yourself"}: ${standinReadTally(read.filter((place) => place.at_ms === polls.last_ms))}`
    : "No poll yet: the agent polls your Teams chats only while it runs";
  standinWords($("#standin-read-when"), `${last}.`);
  const since = Date.now() - STANDIN_READ_SPAN_MS;
  const recent = read.filter((place) => place.at_ms >= since);
  const earlier = read.length - recent.length;
  const summary = $("#standin-read-summary");
  if (polls.last_ms || read.length) {
    const gaps = (polls.gaps ?? []).filter((gap) => gap.to_ms >= since);
    const shown = gaps.slice(0, 3).map((gap) => `${stamp(gap.from_ms)} to ${stamp(gap.to_ms)}`).join("; ");
    const more = gaps.length > 3 ? ` and ${gaps.length - 3} earlier` : "";
    const gapsText = gaps.length ? `not running when polls were due ${shown}${more}` : "";
    // An outage still going on is in overdue_ms only: it joins gaps once polls resume or stop.
    const overdue = polls.overdue_ms ? `no poll since one was due ${stamp(polls.overdue_ms)}` : "";
    const missed = [overdue, gapsText].filter(Boolean).join("; ") || "no gaps";
    const older = earlier ? ` ${earlier} more read before then.` : "";
    standinWords(summary, `Last 24 h: ${standinReadTally(recent, true)}, ${missed}.${older}`);
  } else {
    summary.replaceChildren();
  }
  summary.hidden = !summary.textContent;
  const empty = read.length ? "No chat read in the last 24 h." : "No chat read yet: each chat and channel the polls read shows here, with when.";
  $("#standin-read-list").replaceChildren(...(recent.length
    ? standinReadLines(recent)
    : [el("li", { class: "empty muted small", text: empty })]));
  const toggle = $("#standin-read-toggle");
  const history = $("#standin-read-history");
  const open = standinState.readsOpen && recent.length > 0;
  toggle.hidden = !recent.length;
  toggle.setAttribute("aria-expanded", String(open));
  toggle.textContent = open ? "Hide reads" : "Show reads…";
  // A redraw (a live update, the log read again) keeps the focus in the table it replaces.
  const focused = history.contains(document.activeElement);
  history.hidden = !open;
  history.replaceChildren(...(open ? standinReadTable(recent, since) : []));
  if (focused) (open ? history.querySelector(".standin-read-table") : toggle.hidden ? null : toggle)?.focus();
}

/// Opens or folds Polls' table of the chats and channels read.
function standinToggleReads() {
  standinState.readsOpen = !standinState.readsOpen;
  renderStandinRead();
}

// ---------- Learn from this place (#1844) ----------

// How often the section asks where a run is while it goes, in milliseconds.
const STANDIN_LEARN_POLL_MS = 3000;

// The control each field the server names in a refusal to start belongs to; others (the
// model) show under the form.
const STANDIN_LEARN_FIELDS = {
  place: "standin-learn-place",
  "place.chat": "standin-learn-place",
  "place.team": "standin-learn-place",
  "place.channel": "standin-learn-place",
  days: "standin-learn-days",
  experts: "standin-learn-experts",
};

// Who or what stopped a run, as its badge says.
const STANDIN_LEARN_STOPPED = {
  owner: ["Stopped by you", "badge neutral"],
  budget: ["Out of budget", "badge warn"],
  "work-iq": ["Stopped by Work IQ", "badge warn"],
};

/// The listed `place` of `kind` as POST /api/standin/learn takes it, by its IDs; none for a
/// channel not looked up yet.
function standinLearnPlace(kind, place) {
  if (kind === "chats") return { chat: place.id };
  if (kind === "teams") return { team: place.id };
  return place.team_id && place.channel_id ? { team: place.team_id, channel: place.channel_id } : null;
}

/// The Place picker: each chat, team and channel listed as saved (a channel not looked up yet
/// can't be picked), after "Choose a place…". What was picked stays picked while it is offered.
function standinFillLearnPlaces() {
  const select = $("#standin-learn-place");
  const kept = select.value;
  const listening = standinState.info.listening;
  const kinds = { chats: (chat) => (chat.kind === "meeting" ? "meeting chat" : "group chat"), teams: () => "team", channels: () => "channel" };
  const options = [el("option", { value: "", text: "Choose a place…" })];
  for (const kind of STANDIN_LISTED_KINDS) {
    for (const place of listening[kind]) {
      const asked = standinLearnPlace(kind, place);
      const what = asked ? kinds[kind](place) : "channel, not looked up yet";
      options.push(el("option", { value: asked ? JSON.stringify(asked) : "", disabled: !asked, text: `${standinPlaceName(kind, place)} (${what})` }));
    }
  }
  select.replaceChildren(...options);
  select.value = options.some((o) => o.value === kept && !o.disabled) ? kept : "";
}

/// Picks the saved place `saved` of `kind` to learn from, from its row in Places: its window
/// is next.
function standinLearnFrom(kind, saved) {
  standinClearErrors($("#standin-learn-form"));
  $("#standin-learn-place").value = JSON.stringify(standinLearnPlace(kind, saved));
  $("#standin-learn-section").scrollIntoView?.({ block: "nearest" });
  document.querySelector('input[name="standin-learn-days"]:checked')?.focus();
}

/// The button in a saved place's row that picks it to learn from; none for a place not saved
/// yet, or a channel not looked up.
function standinLearnButton(kind, place, name) {
  const saved = standinSavedPlace(kind, place);
  if (!saved || !standinLearnPlace(kind, saved)) return null;
  return el("button", {
    "data-icon": "book", type: "button", class: "btn small standin-learn-open", "aria-label": `Learn FAQ entries from ${name}`,
    onclick: () => standinLearnFrom(kind, saved),
  }, "Learn FAQ entries");
}

/// Topic approved entries join: the stand-in's topics, keeping the one picked; none while it
/// has no topic, which keeps Approve off.
function standinFillLearnTopics() {
  const select = $("#standin-learn-topic");
  if (!select) return;
  const topics = standinState.info.topics.map((t) => t.name);
  const kept = standinState.learnTopic ?? select.value;
  select.replaceChildren(...(topics.length
    ? topics.map((name) => el("option", { value: name, text: name }))
    : [el("option", { value: "", text: "No topic yet" })]));
  select.disabled = !topics.length;
  select.value = topics.includes(kept) ? kept : topics[0] ?? "";
  standinWords($("#standin-learn-topic-hint"), topics.length
    ? "Each entry you approve joins it as an FAQ of the place it was learned from, a source of the topic labeled with the place's sensitivity label (see Topics › Its sources)."
    : "No topic yet: add one in Topics, then approve the drafts into it.");
}

/// The run as the section says it: its badge (where it is, or why it ended: done, stopped by
/// you, out of budget, stopped by Work IQ or failed) and the server's words.
function standinLearnRunShown(run) {
  if (!run) return [null, "It hasn't learned from a place yet: pick a place above and start."];
  const text = `${standinCap(run.shown)}.`;
  if (run.going) {
    if (run.stop) return [["Stopping", "badge warn"], `${text} You stopped it: it stops before its next read or draft.`];
    return [[run.state === "drafting" ? "Drafting" : "Reading", "badge"], text];
  }
  if (run.state === "reading" || run.state === "drafting") {
    return [["Ended", "badge neutral"], `${text} It stopped saying where it is: its process ended.`];
  }
  if (run.state === "done") return [["Done", "badge ok"], text];
  if (run.state === "failed") return [["Failed", "badge danger"], text];
  return [STANDIN_LEARN_STOPPED[run.stopped_by] ?? ["Stopped", "badge neutral"], text];
}

/// The run's progress, or why it ended, with Stop while it goes; Start is off then.
function renderStandinLearnRun() {
  const run = standinState.learn?.run ?? null;
  const [badge, text] = standinLearnRunShown(run);
  const status = $("#standin-learn-status");
  const now = el("span", {}, badge ? el("span", { class: badge[1], text: badge[0] }) : null, badge ? " " : null, ...wholeWords(text));
  // A live region: it changes only when what it says does.
  if (status.textContent !== now.textContent) status.replaceChildren(...now.childNodes);
  const when = [];
  if (run) {
    when.push(run.going ? `Started ${stamp(run.started_ms)}; last update ${stamp(run.updated_ms)}.` : `Started ${stamp(run.started_ms)}; ended ${stamp(run.updated_ms)}.`);
    if (run.experts?.length) when.push(`Answers that count: yours and ${standinJoin(run.experts)}'s.`);
  }
  standinWords($("#standin-learn-when"), when.join(" "));
  const going = Boolean(run?.going);
  $("#standin-learn-stop").hidden = !going || Boolean(run.stop);
  $("#standin-learn-submit").disabled = going;
}

/// How many of the stand-in's Work IQ calls a run may use today, in the server's words, under
/// the form: it keeps half the stand-in's daily budget for answering.
function renderStandinLearnCalls() {
  const calls = standinState.learn?.calls;
  standinWords($("#standin-learn-calls"), calls ? `A run ${calls.shown}.` : "");
}

/// A draft's ID prefix for its controls.
function standinLearnDraftId(draft) {
  return `standin-learn-draft-${draft.id}`;
}

/// A draft waiting for review: its question, its answer, who answered and when, the place and
/// its sensitivity label, a link to the message; then Approve, Edit and Reject; or, while it is
/// edited, its question and answer as fields, with Cancel and Save changes.
function standinLearnDraftItem(draft) {
  const id = standinLearnDraftId(draft);
  const editing = standinState.learnEditing?.id === draft.id ? standinState.learnEditing : null;
  const error = el("p", { class: "form-error field-error", id: `${id}-error`, role: "alert" });
  if (editing) {
    const question = el("input", {
      id: `${id}-question`, type: "text", autocomplete: "off", class: "standin-learn-question",
      "aria-describedby": `${id}-question-error`,
      oninput: (e) => { editing.question = e.target.value; },
    });
    question.value = editing.question;
    const answer = el("textarea", {
      id: `${id}-answer`, rows: "4", spellcheck: "true", class: "standin-learn-answer-field",
      "aria-describedby": `${id}-answer-error`,
      oninput: (e) => { editing.answer = e.target.value; },
    });
    answer.value = editing.answer;
    return el("li", { class: "standin-entry standin-learn-draft", "data-id": String(draft.id) },
      standinPlaceField(question, "Question"),
      standinPlaceField(answer, "Answer"),
      error,
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", class: "btn small", id: `${id}-cancel`, onclick: () => standinLearnCancelEdit(draft) }, "Cancel"),
        el("button", { "data-icon": "save", type: "button", class: "btn small primary", id: `${id}-save`, onclick: (e) => standinLearnSaveEdit(draft, e.currentTarget) }, "Save changes")));
  }
  const label = draft.label === "unlabeled" ? "None (unlabeled)" : draft.label;
  const facts = [
    ["Answered by", `${draft.by}, ${stamp(draft.answered_ms)}`],
    ["From", draft.name],
    ["Label", label],
  ];
  const link = /^https:[/][/]/i.test(draft.link ?? "")
    ? externalLink(draft.link, "Open the message in Teams", `Open the message in Teams, answering "${draft.question}"`,
      { rel: "noopener noreferrer", referrerpolicy: "no-referrer" })
    : null;
  const noTopic = !standinState.info.topics.length;
  return el("li", { class: "standin-entry standin-learn-draft", "data-id": String(draft.id) },
    el("div", { class: "standin-entry-head" }, ...wholeWords(draft.question)),
    el("p", { class: "standin-learn-answer" }, ...wholeWords(draft.answer)),
    draft.edited ? el("p", { class: "muted small", text: "You edited it." }) : null,
    el("dl", { class: "facts" },
      ...facts.flatMap(([term, value]) => [el("dt", { text: term }), el("dd", {}, ...wholeWords(value))])),
    link ? el("p", { class: "small" }, link) : el("p", { class: "muted small", text: "Work IQ gave no link to the message." }),
    error,
    el("div", { class: "standin-entry-actions" },
      el("button", {
        "data-icon": "approve", type: "button", class: "btn small", id: `${id}-approve`, disabled: noTopic,
        "aria-label": `Approve "${draft.question}"`, "aria-describedby": "standin-learn-topic-hint",
        onclick: (e) => standinLearnApprove(draft, e.currentTarget),
      }, "Approve"),
      el("button", {
        "data-icon": "edit", type: "button", class: "btn small", id: `${id}-edit`, "aria-label": `Edit "${draft.question}"`,
        onclick: () => standinLearnEdit(draft),
      }, "Edit"),
      el("button", {
        "data-icon": "reject", type: "button", class: "btn small danger", id: `${id}-reject`, "aria-label": `Reject "${draft.question}"`,
        onclick: (e) => standinLearnReject(draft, e.currentTarget),
      }, "Reject")));
}

/// The drafts waiting for review, oldest first; focus stays on the control it was on.
function renderStandinLearnDrafts() {
  const list = $("#standin-learn-drafts");
  const active = document.activeElement;
  const refocus = active && list.contains(active) && active.id ? active.id : null;
  const learn = standinState.learn;
  const drafts = learn?.drafts ?? [];
  const none = !learn ? "Reading the drafts…" : learn.run?.going
    ? "None yet: each draft shows here as it is made."
    : "No drafts wait for review.";
  list.replaceChildren(...(drafts.length ? drafts.map(standinLearnDraftItem) : [el("li", { class: "empty muted small", text: none })]));
  if (refocus) document.getElementById(refocus)?.focus();
}

function renderStandinLearn(drafts = true) {
  renderStandinLearnRun();
  renderStandinLearnCalls();
  if (drafts) renderStandinLearnDrafts();
}

/// Reads what Learn from this place keeps, shows it, and reads it again a moment later while a
/// run goes and the dialog is open.
async function standinLoadLearn() {
  clearTimeout(standinState.learnTimer);
  standinState.learnTimer = null;
  let learn;
  try {
    learn = await api("/api/standin/learn");
  } catch (err) {
    $("#standin-learn-run-error").textContent = `Couldn't read Learn from this place: ${err.message}`;
    return;
  }
  $("#standin-learn-run-error").textContent = "";
  // The drafts show again when they changed, or when the run stopped going (the empty list
  // says so); otherwise they stay as they are, with what is typed and focused in them.
  const before = standinState.learn;
  const changed = !before || JSON.stringify(learn.drafts) !== JSON.stringify(before.drafts)
    || Boolean(learn.run?.going) !== Boolean(before.run?.going);
  standinState.learn = learn;
  renderStandinLearn(changed);
  standinLearnPoll();
}

/// Reads again in a moment while a run goes and the dialog is open.
function standinLearnPoll() {
  clearTimeout(standinState.learnTimer);
  standinState.learnTimer = null;
  if (!standinState.learn?.run?.going || !$("#standin-dialog").open) return;
  standinState.learnTimer = setTimeout(() => {
    standinState.learnTimer = null;
    if ($("#standin-dialog").open) standinState.learnLoading = standinLoadLearn();
  }, STANDIN_LEARN_POLL_MS);
}

/// Takes `answer` (what Learn from this place keeps, as a route answered) as the section's.
function standinLearnShow(answer) {
  standinState.learn = answer;
  renderStandinLearn();
  standinLearnPoll();
}

/// Starts learning from the place picked, over the window picked, counting the answers of the
/// people named; a refusal shows next to its field in the server's words, and nothing starts.
async function standinLearnStart() {
  const form = $("#standin-learn-form");
  standinClearErrors(form);
  const place = $("#standin-learn-place").value;
  const body = {
    place: place ? JSON.parse(place) : null,
    days: Number(standinChecked("standin-learn-days") ?? 30),
    experts: standinSplit($("#standin-learn-experts").value),
  };
  let answer;
  try {
    answer = await standinBusy($("#standin-learn-submit"), "Starting…", () =>
      api("/api/standin/learn", { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(form, err, "#standin-learn-error", STANDIN_LEARN_FIELDS);
    return;
  }
  standinLearnShow(answer);
  toast(`Learning from ${answer.run?.name ?? "the place"}`);
}

/// Stops the run going: it stops before its next read or draft, keeping the drafts it made.
async function standinLearnStop() {
  $("#standin-learn-run-error").textContent = "";
  let answer;
  try {
    answer = await standinBusy($("#standin-learn-stop"), "Stopping…", () =>
      api("/api/standin/learn/stop", { method: "POST" }));
  } catch (err) {
    $("#standin-learn-run-error").textContent = err.message;
    return;
  }
  standinLearnShow(answer);
  $("#standin-learn-run").focus();
  toast("Stopping: it stops before its next read or draft");
}

/// Shows `err`, about the draft `draft`, next to the field it names (the topic, or the edited
/// question or answer), else under the draft.
function standinLearnError(draft, err) {
  const id = standinLearnDraftId(draft);
  standinShowError($("#standin-learn-section"), err, `#${id}-error`,
    { topic: "standin-learn-topic", question: `${id}-question`, answer: `${id}-answer` });
}

/// After a draft left the list, focus goes to the next one's Approve, or to the list.
function standinLearnFocusAfter(at) {
  const left = [...document.querySelectorAll("#standin-learn-drafts .standin-learn-draft")];
  const next = left[Math.min(at, left.length - 1)];
  (next?.querySelector("button") ?? $("#standin-learn-drafts")).focus();
}

/// Approves `draft` into the topic picked: its entry joins the topic's FAQ of the place.
async function standinLearnApprove(draft, button) {
  standinClearErrors($("#standin-learn-section"));
  const topic = $("#standin-learn-topic").value;
  const at = (standinState.learn?.drafts ?? []).findIndex((d) => d.id === draft.id);
  let answer;
  try {
    answer = await standinBusy(button, "Approving…", (key) =>
      api(`/api/standin/learn/drafts/${draft.id}/approve`, {
        method: "POST", headers: { "Idempotency-Key": key }, body: JSON.stringify({ topic: topic || null }),
      }));
  } catch (err) {
    standinLearnError(draft, err);
    return;
  }
  // The topic's sources as Topics shows them: the place's FAQ, added or grown.
  const named = standinState.info.topics.find((t) => t.name === topic);
  if (named && answer.source) {
    const sources = (named.sources ?? []).filter((s) => s.id !== answer.source.id);
    named.sources = [...sources, answer.source].sort((a, b) => a.id - b.id);
  }
  standinLearnShow(answer);
  standinLearnFocusAfter(at);
  toast(`Approved: the entry joins ${topic}`);
}

function standinLearnEdit(draft) {
  standinState.learnEditing = { id: draft.id, question: draft.question, answer: draft.answer };
  renderStandinLearnDrafts();
  $(`#${standinLearnDraftId(draft)}-question`).focus();
}

function standinLearnCancelEdit(draft) {
  standinState.learnEditing = null;
  renderStandinLearnDrafts();
  $(`#${standinLearnDraftId(draft)}-edit`)?.focus();
}

/// Saves the edited question and answer of `draft`; a refusal shows next to its field, keeping
/// what was typed.
async function standinLearnSaveEdit(draft, button) {
  standinClearErrors($("#standin-learn-section"));
  const editing = standinState.learnEditing;
  let answer;
  try {
    answer = await standinBusy(button, "Saving…", () =>
      api(`/api/standin/learn/drafts/${draft.id}`, {
        method: "PUT", body: JSON.stringify({ question: editing.question, answer: editing.answer }),
      }));
  } catch (err) {
    standinLearnError(draft, err);
    return;
  }
  standinState.learnEditing = null;
  standinLearnShow(answer);
  $(`#${standinLearnDraftId(draft)}-edit`)?.focus();
  toast("Draft saved");
}

/// Rejects `draft`, after asking: it is deleted, and nothing of it is kept.
async function standinLearnReject(draft, button) {
  const ok = await confirmDialog({
    title: "Reject this draft?",
    body: `"${draft.question}" is deleted and nothing of it is kept, so a later run may draft it again.`,
    confirm: "Reject draft",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  standinClearErrors($("#standin-learn-section"));
  const at = (standinState.learn?.drafts ?? []).findIndex((d) => d.id === draft.id);
  let answer;
  try {
    answer = await standinBusy(button, "Rejecting…", () =>
      api(`/api/standin/learn/drafts/${draft.id}`, { method: "DELETE" }));
  } catch (err) {
    standinLearnError(draft, err);
    return;
  }
  if (standinState.learnEditing?.id === draft.id) standinState.learnEditing = null;
  standinLearnShow(answer);
  standinLearnFocusAfter(at);
  toast("Draft rejected");
}

// ---------- Try it ----------

function standinTryWho({ name, email }) {
  return email && email !== name ? `${name} <${email}>` : name;
}

/// Teams IDs without an address count toward the saved list but can't be tried.
function standinFillTryAskers(audience) {
  const count = audience.everyone ? 0 : audience.allow_count;
  const people = count ? audience.allow_people.filter((p) => p.email) : [];
  const ids = count > people.length ? "Try it needs an email address, not a Teams ID. " : "";
  standinWords($("#standin-try-allow-hint"), count
    ? `Your stand-in answers only the ${count} ${count === 1 ? "person" : "people"} on your allow list. ${ids}` : "");
  const input = $("#standin-try-asker");
  const select = $("#standin-try-askers");
  const choices = people.map(standinTryWho);
  $("#standin-try-askers-field").hidden = !choices.length;
  select.replaceChildren(el("option", { value: "", text: "Choose a person", disabled: true }),
    ...choices.map((value) => el("option", { value, text: value })));
  select.value = choices.includes(input.value) ? input.value : "";
}

/// Try it's Where it's asked: anywhere not listed, as before, or each chat, team and channel
/// listed as saved, by what POST /api/standin/try takes as its `place` (as JSON). A channel not
/// looked up yet can't be picked. What was picked stays picked while it is offered.
function standinFillTryPlaces() {
  const select = $("#standin-try-place");
  if (!select) return;
  const kept = select.value;
  const listening = standinState.info.listening;
  const option = (place, text) => el("option", { value: place ? JSON.stringify(place) : "", disabled: place === null, text });
  const options = [
    option(undefined, "Anywhere you didn't list, like a 1:1 chat"),
    ...listening.chats.map((chat) => option({ chat: chat.id },
      `${standinPlaceName("chats", chat)} (${chat.kind === "meeting" ? "meeting chat" : "group chat"})`)),
    ...listening.teams.map((team) => option({ team: team.id }, `${standinPlaceName("teams", team)} (team)`)),
    ...listening.channels.map((channel) => channel.team_id && channel.channel_id
      ? option({ team: channel.team_id, channel: channel.channel_id }, `${standinPlaceName("channels", channel)} (channel)`)
      : option(null, `${standinPlaceName("channels", channel)} (channel, not looked up yet)`)),
  ];
  select.replaceChildren(...options);
  select.value = options.some((o) => o.value === kept && !o.disabled) ? kept : "";
  renderStandinEvals();
}

/// Where a trial was asked as if, in words: the place, what it answers from there and what it
/// does off those topics.
function standinTryWhere(place) {
  const topics = Array.isArray(place.topics) && !place.topics.length
    ? "no topic, so it only takes messages" : standinTopicsWords(place.topics);
  const off = (STANDIN_OFF_SUBJECT[place.off_subject] ?? place.off_subject).toLowerCase();
  const name = place.name.charAt(0).toUpperCase() + place.name.slice(1);
  const mentioned = place.mentioned && place.off_subject === "stay-quiet"
    ? " The question mentions you, so off them it takes a message." : "";
  return `${name}: it answers from ${topics} there; off-subject questions: ${off}.${mentioned}`;
}

/// What a trial in a place decided about its subject: the place's topic it routed to, or that
/// the question is off the place's subject and what the place does then.
function standinTrySubject(trial) {
  if (trial.off_subject) {
    const does = trial.off_subject === "stay-quiet"
      ? "it stays quiet there, so the asker gets no reply and the question isn't queued"
      : "it takes a message there";
    return el("p", { class: "small standin-try-subject" },
      el("span", { class: "badge neutral", text: "Off its subject" }), ` None of the place's topics covers it: ${does}.`);
  }
  if (trial.topic) {
    return el("p", { class: "small standin-try-subject" },
      el("span", { class: "muted", text: "Routed to: " }), ...wholeWords(trial.topic),
      el("span", { class: "muted", text: ", one of the topics it answers from there" }));
  }
  return null;
}

/// What is missing for the stand-in to answer a question it took a message for, under Try
/// it's Why (`missing`, as POST /api/standin/try answers it): the server's words, a button to
/// each view they name, and Add a topic… when a topic is what they say to add, which opens one
/// prefilled from the question's subject.
function standinMissing(missing) {
  const actions = missing.links.map((link) => el("button", {
    type: "button", class: "btn small", "data-view": link.view,
    onclick: (e) => standinGoTo(link.view, missing, e.currentTarget),
  }, `Go to ${link.label}`));
  if (missing.add_topic) {
    actions.unshift(el("button", {
      type: "button", class: "btn small standin-add-suggested", "data-icon": "add",
      onclick: () => standinAddSuggested(missing.add_topic),
    }, "Add a topic…"));
  }
  return el("div", { class: "standin-missing" },
    el("p", { class: "small" }, ...wholeWords(missing.shown)),
    missing.subject ? el("p", { class: "small standin-missing-subject" },
      el("span", { class: "muted", text: "Its subject: " }), ...wholeWords(missing.subject)) : null,
    actions.length ? el("div", { class: "standin-missing-actions" }, ...actions) : null);
}

/// Opens the view `view` that Try it's Why names: the dialog's Topics or Where it listens tab,
/// or Knowledge › Import from Microsoft 365, prefilled with the topic and the subject `missing`
/// suggests where nothing is typed there yet. Closing the import gives focus back to `button`.
function standinGoTo(view, missing, button) {
  if (view === "standin-topics") selectStandinTab("topics", true);
  else if (view === "standin-listening") selectStandinTab("listening", true);
  else if (view === "knowledge-import" && typeof openKbImport === "function" && $("#kb-import-dialog")) {
    openKbImport();
    const topic = $("#kb-import-topic");
    if (!topic.value) topic.value = missing.add_topic?.name ?? "";
    const query = $("#kb-import-query");
    if (!query.value) query.value = missing.subject;
    $("#kb-import-dialog").addEventListener("close", () => {
      if (button.isConnected && $("#standin-dialog").open) button.focus({ preventScroll: true });
    }, { once: true });
  }
}

/// The Topics tab's form, as Try it's Add a topic… opens it: a new topic named and described
/// from the question's subject, answering from the knowledge `topic` names. Nothing is saved
/// until Add topic.
function standinAddSuggested(topic) {
  standinFillTopic(null);
  $("#standin-topic-name").value = topic.name ?? "";
  $("#standin-topic-about").value = topic.about;
  for (const box of document.querySelectorAll("#standin-topic-form input.standin-knowledge")) {
    box.checked = topic.knowledge.includes(box.value);
  }
  standinShowKnowledgeNone();
  standinShowUnsaved();
  selectStandinTab("topics");
  $("#standin-topic-name").focus();
}

function renderStandinTry(trial) {
  const [word, cls] = STANDIN_DECISIONS[trial.decision] ?? [trial.decision, "badge neutral"];
  const asker = standinTryWho(trial.asker);
  const sources = trial.sources ?? [];
  const place = trial.place;
  $("#standin-try-result").replaceChildren(...[
    el("h4", { text: "Decision" }),
    el("p", {}, el("span", { class: cls, text: word }), el("span", { class: "muted small", text: ` by rule ${trial.rule}` })),
    place ? el("h4", { text: "Where" }) : null,
    place ? el("p", { class: "small" }, ...wholeWords(standinTryWhere(place))) : null,
    place?.brief ? el("p", { class: "small" }, el("span", { class: "muted", text: "Its brief: " }), ...wholeWords(place.brief)) : null,
    el("h4", { text: "Why" }),
    trial.reasons.length > 1
      ? el("ol", { class: "plain-list" }, ...trial.reasons.map((reason) => el("li", {}, ...wholeWords(reason))))
      : el("p", {}, ...wholeWords(trial.reason)),
    place ? standinTrySubject(trial)
      : trial.topic ? el("p", { class: "small" }, el("span", { class: "muted", text: "Topic: " }), ...wholeWords(trial.topic)) : null,
    trial.missing ? standinMissing(trial.missing) : null,
    sources.length ? el("h4", { text: "Sources" }) : null,
    sources.length ? el("ul", { class: "plain-list" }, ...sources.map((s) =>
      el("li", {}, ...wholeWords([s.title, s.section, s.link].filter(Boolean).join(" · "))))) : null,
    ...standinTryConfidence(trial),
    el("h4", { text: "What the asker sees" }),
    el("p", { class: "muted small" }, ...wholeWords(`${asker} asked: ${trial.question}`)),
    trial.images?.length ? el("p", {
      class: "muted small",
      text: `With ${trial.images.length === 1 ? "1 image" : `${trial.images.length} images`}, which only the model saw and nothing keeps: ${trial.images.map((i) => `${imageName(i)} (${imageSize(i.size)})`).join(", ")}.`,
    }) : null,
    trial.reply
      ? standinReplyShown(trial)
      : el("p", { class: "muted", text: "Nothing: the asker gets no reply." }),
    trial.reply ? standinWriting(trial.writing) : null,
    el("p", { class: "muted small" }, ...wholeWords(`${trial.note.charAt(0).toUpperCase()}${trial.note.slice(1)}.`)),
  ].filter(Boolean));
}

/// How sure the stand-in was of a trial's answer, under Try it's Confidence: its score, how
/// each signal counted, and the thresholds that applied, each with where it comes from; and
/// for an answer it would hold as a draft, the draft. Nothing for a trial with no score.
function standinTryConfidence(trial) {
  const parts = [];
  if (trial.confidence) {
    parts.push(el("h4", { text: "Confidence" }),
      el("p", { class: "small", text: `Score: ${standinScore(trial.confidence)}` }),
      el("div", { class: "small" }, standinSignals(trial.confidence)));
    if (trial.thresholds) parts.push(el("p", { class: "small", text: `${standinApplied(trial.thresholds)}.` }));
  }
  if (trial.draft) {
    parts.push(el("h4", { text: "Draft for you" }),
      el("p", { class: "muted small", text: "It would hold this answer under Waiting for you, for you to send, edit or discard, and take a message meanwhile:" }),
      el("p", { class: "standin-reply" }, ...wholeWords(trial.draft.answer)));
  }
  return parts;
}

/** Try it's images and attachments (#1401, #3561): made the first time, in place of
 * #standin-try-images; null on a page without it. Nothing keeps them. */
function standinTryImages() {
  if (standinTryImages.box) return standinTryImages.box;
  const slot = $("#standin-try-images");
  if (!slot) return null;
  const box = imageAttacher("standin-try-images", { attach: true, standin: true });
  slot.replaceWith(box.node);
  box.watch($("#standin-try-question"));
  box.dropOn($("#standin-try-form"));
  box.onSend(() => standinTry(), "Try without images");
  box.note("Only the model that answers for you sees them; nothing keeps them.");
  $("#standin-dialog").addEventListener("close", () => box.sent());
  standinTryImages.box = box;
  return box;
}

function standinTryErrors(errors) {
  let first;
  for (const field of ["asker", "question"]) {
    if (!errors?.[field]) continue;
    const control = standinMarkError($(`#${STANDIN_FIELDS[field]}`), errors[field]);
    first ??= control;
  }
  first?.focus();
  return Boolean(first);
}

async function standinTry() {
  const form = $("#standin-try-form");
  standinClearErrors(form);
  const asker = $("#standin-try-asker").value;
  const question = $("#standin-try-question").value;
  const errors = {};
  if (!asker.trim()) errors.asker = "Enter who asks, as Name <email>";
  if (!question.trim()) errors.question = "Enter a question";
  if (standinTryErrors(errors)) {
    $("#standin-try-result").replaceChildren();
    return;
  }
  const images = standinTryImages();
  if (images?.blocked()) {
    images.point();
    return;
  }
  const sent = images?.payload() ?? [];
  const attachments = images?.attachments() ?? null;
  const place = $("#standin-try-place")?.value ?? "";
  const body = {
    asker, question,
    ...(place ? { place: JSON.parse(place) } : {}),
    ...(sent.length ? { images: sent } : {}),
    ...(attachments ? { attachments } : {}),
  };
  let trial;
  try {
    images?.disable(true);
    trial = await standinBusy($("#standin-try-submit"), "Trying…", () =>
      api("/api/standin/try", { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    $("#standin-try-result").replaceChildren();
    // Images the agent refused: the box says so in its words, with Try without images.
    if (images?.failed(err)) images.point();
    else if (!standinTryErrors(err.body?.errors)) standinShowError(form, err, "#standin-try-error");
    return;
  } finally {
    images?.disable(false);
  }
  images?.kept();
  renderStandinTry(trial);
}

// ---------- Try it's eval runs ----------

/// The key of a listed place by its IDs, whatever their case, as an eval run names it
/// (`{chat}`, `{team}` or `{channel: {team, channel}}`) or Where it's asked does (`{chat}`,
/// `{team}` or `{team, channel}`).
function standinPlaceKey(place) {
  const low = (id) => String(id ?? "").toLowerCase();
  if (place.chat) return `chat ${low(place.chat)}`;
  if (place.channel) {
    const { team, channel } = typeof place.channel === "object" ? place.channel : place;
    return `channel ${low(team)} ${low(channel)}`;
  }
  return `team ${low(place.team)}`;
}

/// Reads the runs of the places' eval cases, then shows them; a failure shows in the section.
async function standinLoadEvals() {
  let answer;
  try {
    answer = await api("/api/standin/evals");
  } catch (err) {
    standinState.evals = null;
    $("#standin-evals-error").textContent = `Couldn't read the eval runs: ${err.message}`;
    renderStandinEvals();
    return;
  }
  $("#standin-evals-error").textContent = "";
  standinState.evals = answer.runs;
  renderStandinEvals();
}

// A place's status when a run ran, in words.
const STANDIN_RAN_WHILE = { practice: "in practice", live: "live", paused: "paused" };

/// A run of a place's eval cases: the place, when it ran, after a change to which topics and
/// while it was in practice or live; its share passed against the bar to stay live, whether
/// it sent the place back to practice, and each case, folded, with whether it passed: the
/// latest of its cases, when it had more than a run takes.
function standinEvalRun(run) {
  const share = run.total ? Math.floor((run.passed * 100) / run.total) : 0;
  const cases = run.results.map((c) => el("li", {},
    el("span", { class: c.passed ? "badge ok" : "badge", text: c.passed ? "Passed" : "Failed" }), " ",
    ...wholeWords(standinEvalCase(c)),
    c.reason ? el("span", { class: "muted" }, " Why: ", ...wholeWords(c.reason)) : null));
  const total = run.cases > run.total
    ? `the latest ${run.total} of its ${run.cases} cases`
    : `its ${run.total} ${run.total === 1 ? "case" : "cases"}`;
  return el("li", { class: "standin-entry", "data-id": run.id },
    el("div", { class: "standin-entry-head" }, ...wholeWords(run.name)),
    el("p", { class: "muted small" }, ...wholeWords(`Run ${run.id}, ${stamp(run.at_ms)}, after a change to ${standinTopicsChanged(run.topics)}, while it was ${STANDIN_RAN_WHILE[run.status] ?? run.status}.`)),
    el("p", { text: `${run.passed} of ${run.total} passed (${share}%): it needs ${run.bar}% to stay live.` }),
    run.sent_back ? el("p", { class: "small warn-text", text: "It was live and fell under that, so it went back to practice." }) : null,
    el("details", { class: "small standin-eval-cases" },
      el("summary", { text: `Each of ${total}` }),
      el("ul", { class: "plain-list" }, ...cases)));
}

/// Try it's Eval runs: those of the place picked in Where it's asked, or of every place,
/// newest first, each with its cases; or that none ran yet.
function renderStandinEvals() {
  const list = $("#standin-evals");
  const runs = standinState.evals;
  if (!list) return;
  if (!runs) {
    list.replaceChildren();
    $("#standin-evals-for").textContent = "";
    return;
  }
  const select = $("#standin-try-place");
  const picked = select?.value ?? "";
  const place = picked ? JSON.parse(picked) : null;
  const shown = place ? runs.filter((run) => standinPlaceKey(run.place) === standinPlaceKey(place)) : runs;
  const name = place ? [...select.querySelectorAll("option")].find((o) => o.value === picked)?.textContent ?? "" : "";
  let about;
  if (shown.length) {
    about = place ? `The runs of ${name}, newest first.` : "The runs of every place, newest first. Pick where it's asked to see only that place's.";
  } else {
    about = place
      ? `No run of ${name} yet: its graded questions run again once a topic it answers from changes.`
      : "No run yet: a place's graded questions run again once a topic it answers from changes.";
  }
  standinWords($("#standin-evals-for"), about);
  list.replaceChildren(...shown.map(standinEvalRun));
}

// ---------- the queue and the log ----------

// How the log names each decision, and its badge.
const STANDIN_LOGGED = {
  answer: ["Answered", "badge ok"],
  clarify: ["Asked a clarifying question", "badge neutral"],
  "take-message": ["Took a message", "badge"],
  skip: ["Skipped", "badge neutral"],
  "answer-candidate": ["Left to the model", "badge neutral"],
};

// What the log says when it has no decision of the kind picked.
const STANDIN_LOG_NONE = {
  "": "No questions yet: what the stand-in decides for each question from Teams and peers shows here.",
  answer: "The stand-in answered none of the questions in the log.",
  "take-message": "The stand-in took a message for none of the questions in the log.",
  skip: "The stand-in skipped none of the questions in the log.",
};

const STANDIN_LOG_PAGE = 20;

// The buttons of a question in the queue, which keep focus when the queue shows again.
const STANDIN_QUEUE_BUTTONS = [".standin-answer", ".standin-done", ".standin-draft-send", ".standin-draft-edit", ".standin-draft-discard", ".standin-grade"];

/// Reads the queue, the digest and the log, or only the `parts` of them named ("queue",
/// "digest", "log"), and shows them where they changed. Messages keeps the message picked, and a
/// button in it or a row of its list that had focus keeps it. Each updates on its collection
/// event (#3181), which reads only that one: a read asks for what changed since the copy kept,
/// and a 304 is nothing changed, so nothing is drawn again. The log and queue are read by pages:
/// the first page of the decision picked and the words searched for, and Show
/// more the next. While the stand-in's card doesn't show (Settings closed, another section of
/// it, the card scrolled out of view), nothing is read: each part waits until it shows.
async function loadStandinLog(parts = ["queue", "digest", "log"]) {
  if (typeof readWhenShown === "function") {
    parts = parts.filter((part) => readWhenShown(`standin-${part}`, standinCard(), standinReread(part), true));
  }
  if (!parts.length) return;
  const logPath = standinLogPath();
  const queuePath = standinQueuePath();
  const paths = { queue: queuePath, digest: "/api/standin/digest?summary=1", log: logPath };
  const newest = (a, b) => (b.at_ms ?? 0) - (a.at_ms ?? 0);
  const read = async (part, error, what, kept) => {
    if (!parts.includes(part)) return null;
    try {
      await readKept(paths[part], { ...kept, reread: standinReread(part) });
      $(error).textContent = "";
      // A read of this part alone, on its event, may have kept a newer answer while this one
      // waited for the others: what shows is the newest.
      return { part };
    } catch (err) {
      $(error).textContent = `Couldn't read the stand-in's ${what}: ${err.message}`;
      return null;
    }
  };
  const [queue, digest, log] = (await Promise.all([
    // Waiting for you lists the oldest first; the log the newest first.
    read("queue", "#standin-messages-error", "queue", {
      list: "queue", order: standinOldestFirst, lists: ["reactions"],
      whole: (answer) => {
        standinState.queuePages.set(queuePath, standinQueuePage(answer.queue, answer.next));
        return answer;
      },
    }),
    // The digest is no list: a read of it asks only whether it changed (If-None-Match).
    read("digest", "#standin-digest-error", "digest", {}),
    // A first page read whole (not the changes since the copy's version) starts the pages
    // again from it.
    read("log", "#standin-log-error", "log", {
      list: "log", order: newest, whole: (answer) => {
        standinState.logPages.set(logPath, standinLogPage(answer.log, answer.next));
        return answer;
      },
    }),
  ])).map((done) => (done ? keptLatest(paths[done.part]) : null));
  // A queue read again replaces what an action on it refused.
  const queueNow = queue && queuePath === standinQueuePath() ? standinQueueRows(queue.queue, queuePath) : null;
  if (queueNow) $("#standin-queue-error").textContent = "";
  const asking = queueNow ? queue.with_questions ?? standinAsking(queueNow) : 0;
  const queueChanged = queueNow && (queuePath !== standinState.queuePath || asking !== standinState.queueAsking
    || queue.total !== standinState.queueTotal || JSON.stringify(queueNow) !== JSON.stringify(standinState.queue));
  // A page of a search or a filter changed since shows nothing: the read of the new one does.
  const logNow = log && logPath === standinLogPath() ? log : null;
  const logChanged = logNow && (logPath !== standinState.logPath || JSON.stringify(logNow) !== JSON.stringify(standinState.log));
  if (queueChanged) {
    standinForgetPages("queue", queuePath);
    standinState.queuePath = queuePath;
    standinState.queueTotal = queue.total;
    if (queuePath === STANDIN_QUEUE) standinState.queueAll = queue.total ?? queue.queue.length;
    standinState.queueAsking = asking;
    standinState.queue = queueNow;
  }
  if (logChanged) {
    standinState.log = logNow;
    standinState.logPath = logPath;
    if (logPath === standinLogPath("", [])) standinState.logAll = logNow.total ?? logNow.log.length;
    standinForgetPages("log", logPath);
  }
  const selected = queueChanged || logChanged ? standinDetailsCheck() : null;
  const linked = standinState.linked;
  if (linked && (queueChanged || logChanged || linked.error) && !standinListedRow(linked.id)) standinLinkedRead();
  if (queueChanged) renderStandinQueue();
  else if (logChanged) renderStandinMessages();
  // Show reads… counts what the log holds of each place read.
  if (logChanged && standinState.info && $("#standin-dialog")?.open) renderStandinRead();
  if (queue?.reactions && JSON.stringify(queue.reactions) !== JSON.stringify(standinState.reactions)) {
    const focused = document.activeElement?.closest?.("#standin-reactions li")?.dataset.id;
    standinState.reactions = queue.reactions ?? [];
    renderStandinReactions();
    if (focused) document.querySelector(`#standin-reactions li[data-id="${CSS.escape(focused)}"] .standin-reaction-dismiss`)?.focus();
  }
  if (digest && JSON.stringify(digest) !== JSON.stringify(standinState.digest)) {
    standinState.digest = digest;
    standinState.digestDetail = null;
    renderStandinDigest();
    if (standinState.digestOpen && digest.summary && digest.digest) await standinReadDigest();
  }
  await selected;
}

/// The stand-in's card, which shows its Messages, its reactions and its digest: what must show
/// for them to be read (#3182).
function standinCard() {
  const workspace = $("#standin-workspace");
  return workspace?.closest?.(".card") ?? workspace;
}

/// The path of the log's first page (#3182): STANDIN_LOG_PAGE rows of decision `kind` and with
/// each of `words`, those picked and searched for unless given, the server filtering and
/// searching the whole log.
function standinLogPath(kind = standinMessagesFilter().kind, words = standinMessagesFilter().words) {
  return standinFilteredPath(`/api/standin/log?limit=${STANDIN_LOG_PAGE}`, kind, words);
}

function standinFilteredPath(path, kind, words, questions = false) {
  if (kind) path += `&decision=${encodeURIComponent(kind)}`;
  if (questions) path += "&questions=open";
  if (words.length) path += `&q=${encodeURIComponent(words.join(" "))}`;
  return path;
}

const STANDIN_QUEUE = `/api/standin/queue?limit=${STANDIN_LOG_PAGE}`;

function standinQueuePath() {
  if (standinState.view !== "waiting") return STANDIN_QUEUE;
  const { kind, words, questions } = standinMessagesFilter();
  return standinFilteredPath(STANDIN_QUEUE, kind, words, questions);
}

function standinOldestFirst(a, b) {
  return (a.at_ms ?? 0) - (b.at_ms ?? 0);
}

// Like the log's floor, but the queue starts with the oldest. A delta can include rows
// beyond the page we have reached.
function standinQueuePage(items, next, before = null) {
  const ceiling = items.reduce((max, row) => Math.max(max, row.at_ms ?? 0), before?.ceiling ?? 0);
  return { next, ceiling };
}

function standinQueueRows(rows, path) {
  const page = standinState.queuePages.get(path);
  return page?.next ? rows.filter((row) => (row.at_ms ?? 0) <= page.ceiling) : rows;
}

function standinQueueCount() {
  return standinState.queueAll ?? standinState.queue?.length;
}

// A queue action still returns all the waiting entries, not a page.
function standinQueueAfter(queue) {
  standinState.queue = queue;
  standinState.queueAll = queue.length;
  standinState.queueTotal = null;
  standinState.queueAsking = standinAsking(queue);
}

/// How many questions for you are open on the message `entry` that waits (#3801): those it
/// lists, or as its row counts them.
function standinOpenCount(entry) {
  return Array.isArray(entry.questions) ? entry.questions.length : entry.open_questions ?? 0;
}

/// How many of the messages `queue` have questions for you.
function standinAsking(queue) {
  return queue.filter((entry) => standinOpenCount(entry) > 0).length;
}

/// What the page `items`, the cursor `next` and the pages before (`before`) say of the pages
/// read (#3182): the next page's cursor (null once the last is read), and when the oldest row
/// read was asked, so a row older than it that changed since shows only once its page is read.
function standinLogPage(items, next, before = null) {
  const oldest = (items ?? []).reduce((min, entry) => Math.min(min, entry.at_ms ?? 0), Infinity);
  return { next: next ?? null, floor: Math.min(before?.floor ?? Infinity, oldest) };
}

/// Drops the pages kept of searches and filters but `path`'s (#3182): no event reads
/// them again, and the next search reads its own.
function standinForgetPages(part, path) {
  for (const kept of [...keptReads().keys()]) {
    if (kept.startsWith(`/api/standin/${part}?`) && kept !== path && !kept.includes("&list=reactions")) keptForget(kept);
  }
  const pages = standinState[`${part}Pages`];
  for (const kept of [...pages.keys()]) if (kept !== path) pages.delete(kept);
}

/// Whether more rows of the search and the filter shown are left to read.
function standinPageLeft(view) {
  if (view === "waiting") {
    return standinState.queueTotal > (standinState.queue?.length ?? 0)
      && Boolean(standinState.queuePages.get(standinState.queuePath)?.next);
  }
  return Boolean(standinState.logPages.get(standinState.logPath)?.next);
}

/// Reads the next page and adds it to the copy kept, so changes keep applying to it.
/// One read at a time.
function standinMore(view) {
  const waiting = view === "waiting";
  const part = waiting ? "queue" : "log";
  const path = standinState[`${part}Path`];
  const pages = standinState[`${part}Pages`];
  const page = pages.get(path);
  if (!standinPageLeft(view)) return Promise.resolve(false);
  const reading = `${part}More`;
  if (standinState[reading]) return standinState[reading];
  const error = $(waiting ? "#standin-messages-error" : "#standin-log-error");
  standinState[reading] = (async () => {
    try {
      const answer = await keptPage(path, `${path}&cursor=${encodeURIComponent(page.next)}`);
      // Another search, or a first page read whole again, started the pages over.
      if (standinState[`${part}Path`] !== path || pages.get(path) !== page || !standinPageLeft(view)) return false;
      const items = answer.items ?? answer[part];
      const kept = keptAppend(path, part, items, waiting ? standinOldestFirst : (a, b) => standinOldestFirst(b, a));
      if (!kept) return false;
      if (waiting) {
        pages.set(path, standinQueuePage(items, answer.next, page));
        standinState.queue = standinQueueRows(kept.queue, path);
      } else {
        pages.set(path, standinLogPage(items, answer.next, page));
        standinState.log = kept;
      }
      error.textContent = "";
      return true;
    } catch (err) {
      error.textContent = `Couldn't read more of the stand-in's ${part}: ${err.message}`;
      return false;
    } finally {
      standinState[reading] = null;
    }
  })();
  return standinState[reading];
}

/// The log's rows read so far (#3182): while pages are left to read, none older than the oldest
/// row its pages read, as a row that changed since may come before its page is read.
function standinLogRows() {
  const log = standinState.log?.log ?? [];
  const page = standinState.logPages.get(standinState.logPath);
  return page?.next ? log.filter((entry) => (entry.at_ms ?? 0) >= page.floor) : log;
}

// ---------- a message read in full as it is opened (#3182) ----------

/// Whether `entry` is a row's summary of a message (#3182): its preview, but not its question.
function standinSummary(entry) {
  return typeof entry?.preview === "string" && entry.question === undefined && entry.question_shown === undefined;
}

/// The log's row of the message `id`, as its pages read it.
function standinLogged(id) {
  return (standinState.log?.log ?? []).find((entry) => entry.id === id) ?? null;
}

function standinWaitingRow(id) {
  const waiting = standinState.queue?.find((row) => row.id === id);
  if (waiting) return waiting;
  // All messages can show a waiting question before its queue page is read.
  const logged = standinLogged(id);
  if (logged) return logged.waits && standinSummary(logged) ? logged : null;
  const linked = standinLinkedEntry(id);
  return linked?.waits ? linked : null;
}

/// The row of the queue or of the log that lists the message `id`, of those read.
function standinListedRow(id) {
  return standinState.queue?.find((row) => row.id === id) ?? standinLogged(id);
}

function standinDetailRow(id) {
  return standinWaitingRow(id) ?? standinLogged(id) ?? standinState.reactions?.find((r) => r.id === id) ?? standinLinkedEntry(id);
}

/// The message `id` in full as it was read when the address opened it (#3801), or null.
function standinLinkedEntry(id) {
  return standinState.linked?.id === id ? standinState.linked.entry : null;
}

/// Reads the message the address opened on its own (#3801), as no row read may list it: from
/// the log, and from the queue when it waits there. The reading pane then shows it, or says it
/// isn't there any more.
function standinLinkedRead() {
  const linked = standinState.linked;
  if (!linked) return null;
  const read = async (part) => {
    try {
      return await api(`/api/standin/${part}/${encodeURIComponent(linked.id)}`);
    } catch (err) {
      if (err.status === 404) return null;
      throw err;
    }
  };
  linked.reading ??= (async () => {
    try {
      const logged = await read("log");
      linked.entry = !logged || logged.waits ? await read("queue") ?? logged : logged;
      linked.error = linked.entry ? null : "This message isn't in the stand-in's log or queue any more.";
    } catch (err) {
      linked.error = `Couldn't read this message: ${err.message}`;
    } finally {
      linked.reading = null;
    }
    if (standinState.linked === linked && standinState.selected === linked.id) renderStandinReader();
  })();
  return linked.reading;
}

/// Reads the message `id` in full when its row is a summary not yet read
/// in full, or once its row changed, and shows it once read if the reading pane still shows it:
/// the read, or null when nothing is read. Each message is read once, and again only once its
/// row changes or leaves the rows read (a search, say): then a 404 says it left the log.
function standinReadDetail(id) {
  const logged = standinDetailRow(id);
  const kept = standinState.details.get(id);
  if (logged ? !standinSummary(logged) : !kept?.entry) return null;
  const summary = JSON.stringify(logged);
  if (kept && kept.summary === summary && !kept.retry) return null;
  if (standinState.detailReads.has(id)) return standinState.detailReads.get(id);
  const read = (async () => {
    try {
      const part = standinWaits(id) || logged?.reaction?.waits ? "queue" : "log";
      const entry = await api(`/api/standin/${part}/${encodeURIComponent(id)}`);
      if (JSON.stringify(standinDetailRow(id)) === summary) standinState.details.set(id, { entry, summary });
    } catch (err) {
      if (JSON.stringify(standinDetailRow(id)) === summary) {
        standinState.details.set(id, err.status === 404
          ? { error: "This message is no longer in the list.", summary, gone: true }
          : { error: `Couldn't read this message: ${err.message}`, summary, retry: true, entry: kept?.entry });
      }
    } finally {
      standinState.detailReads.delete(id);
    }
    if (standinState.selected === id) {
      if (JSON.stringify(standinDetailRow(id)) !== summary) standinReadDetail(id);
      renderStandinReader();
    }
  })();
  standinState.detailReads.set(id, read);
  return read;
}

/// The message `id` as the log keeps it in full: as it was read when opened (#3182), or as its
/// row has it when the row is not a summary; null while it isn't read. While a change to its row
/// reads it again, it shows as it was read before.
function standinDetail(id) {
  const logged = standinDetailRow(id);
  if (!logged) return null;
  if (!standinSummary(logged)) return logged;
  return standinState.details.get(id)?.entry ?? standinLinkedEntry(id);
}

/// What the reading pane says of the message `id` it couldn't read in full (#3182), if so.
function standinDetailError(id) {
  const kept = standinState.details.get(id);
  return kept?.error && !standinState.detailReads.has(id) ? kept.error : null;
}

/// After the log changed (#3182): drops each message read in full whose row changed or left
/// the rows read, but the one the reading pane shows, which is read again.
function standinDetailsCheck() {
  for (const [id, kept] of [...standinState.details]) {
    const logged = standinDetailRow(id);
    if (logged && JSON.stringify(logged) === kept.summary) continue;
    if (id !== standinState.selected) standinState.details.delete(id);
  }
  return standinState.selected ? standinReadDetail(standinState.selected) : null;
}

/// What reads the stand-in's `part` ("queue", "digest" or "log") again on its collection event
/// (#3181): the same function each time, so events that come during a read make one more read.
function standinReread(part) {
  standinReread.each ??= new Map();
  if (!standinReread.each.has(part)) standinReread.each.set(part, () => loadStandinLog([part]));
  return standinReread.each.get(part);
}

/// Who asked `entry`: their name, and their ID when it says more.
function standinAsker(entry) {
  const { id, name } = entry.asker;
  return id && id !== name ? `${name} (${id})` : name || id;
}

/// Where `entry` was asked, as the owner reads it: its chat or channel's name, never its raw
/// Teams ID (`chat_name`, #2488).
function standinPlace(entry) {
  return entry.chat_name || entry.where;
}

/// The question of `entry` as it reads, with one blank line at most between its paragraphs
/// (`question_shown`, #2488).
function standinQuestion(entry) {
  return entry.question_shown ?? entry.question ?? entry.preview;
}

// ---------- a question as it was asked, in the queue, the log and the reactions (#2742) ----------

// A question over this many lines, or characters, shows clamped, with a button that shows it
// whole.
const STANDIN_QUESTION_LINES = 8;
const STANDIN_QUESTION_CHARS = 600;
// The questions shown whole, by where they show and their entry's ID, so a redraw keeps them so.
const standinQuestionsOpen = new Set();
// A blank line: only whitespace or invisible formatting characters.
const STANDIN_BLANK = /^[\s\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]*$/u;

/// What a saved line of a question is: a bulleted item ("- ", "* ", "• "...), a numbered item
/// ("1. ", "2) "), a table row (cells apart by tabs, or between `|`s), or text. Only the start
/// of a saved line makes an item: a number further on in it is text.
function standinQuestionLine(line) {
  const bullet = /^\s*([-*\u2022\u25e6\u25aa\u2023])\s+(\S.*)$/u.exec(line);
  if (bullet) return { kind: "ul", marker: bullet[1], text: bullet[2] };
  const numbered = /^\s*(\d{1,3}[.)])\s+(\S.*)$/u.exec(line);
  if (numbered) return { kind: "ol", marker: numbered[1], text: numbered[2] };
  const trimmed = line.trim();
  if (trimmed.includes("\t")) return { kind: "table", cells: trimmed.split("\t").map((cell) => cell.trim()) };
  const piped = /^\|(.*\|.*)\|$/u.exec(trimmed);
  if (piped) {
    const cells = piped[1].split("|").map((cell) => cell.trim());
    return { kind: "table", cells, rule: cells.every((cell) => /^:?-+:?$/u.test(cell)) };
  }
  return { kind: "p", text: line };
}

/// `text`, a question as saved, as its blocks, in order: paragraphs with their lines, lists
/// with their items (one a line, their markers as written; a blank line between two items of
/// the same kind of list keeps one list), and tables with their rows of cells (a row of only
/// dashes between `|`s makes the rows above it the header). Each run of blank lines is one
/// break, blank lines at either end go, and no break is added where none was saved.
function standinQuestionBlocks(text) {
  const blocks = [];
  let gap = false;
  for (const raw of String(text ?? "").replace(/\r\n?/g, "\n").split("\n")) {
    if (STANDIN_BLANK.test(raw)) {
      gap = blocks.length > 0;
      continue;
    }
    const line = standinQuestionLine(raw.trimEnd());
    const last = blocks.at(-1);
    const list = line.kind === "ul" || line.kind === "ol";
    if (last?.kind === line.kind && (!gap || list)) {
      if (list) last.items.push(line);
      else if (line.kind === "table") last.rows.push(line);
      else last.lines.push(line.text);
    } else if (list) {
      blocks.push({ kind: line.kind, items: [line] });
    } else if (line.kind === "table") {
      blocks.push({ kind: "table", rows: [line] });
    } else {
      blocks.push({ kind: "p", lines: [line.text] });
    }
    gap = false;
  }
  for (const block of blocks.filter((b) => b.kind === "table")) {
    const rule = block.rows.findIndex((row) => row.rule);
    block.head = rule > 0 ? block.rows.slice(0, rule).map((row) => row.cells) : [];
    block.rows = block.rows.slice(rule > 0 ? rule + 1 : 0).filter((row) => !row.rule).map((row) => row.cells);
  }
  return blocks;
}

/// How many lines `blocks` take, at least: each paragraph's lines, list item and table row, and
/// a line between blocks.
function standinQuestionLines(blocks) {
  return blocks.reduce((n, block) => n + (block.lines ?? block.items ?? [...block.head, ...block.rows]).length, 0)
    + Math.max(blocks.length - 1, 0);
}

/// `blocks` as the page's own elements, their text only in text nodes, so HTML, Markdown and
/// links in a question stay as text: a paragraph keeps its saved line breaks, a list its markers
/// as written (a bullet hidden from screen readers, which say it is a list), and a table its
/// rows and cells, its header's cells headers of their columns.
function standinQuestionNodes(blocks) {
  return blocks.map((block) => {
    if (block.kind === "p") return el("p", { text: block.lines.join("\n") });
    if (block.kind === "table") {
      const row = (cells, tag) => el("tr", {}, ...cells.map((cell) => el(tag, tag === "th" ? { scope: "col", text: cell } : { text: cell })));
      return el("div", { class: "standin-question-table", role: "region", "aria-label": "A table in the question", tabindex: "0" }, el("table", {},
        block.head.length ? el("thead", {}, ...block.head.map((cells) => row(cells, "th"))) : null,
        el("tbody", {}, ...block.rows.map((cells) => row(cells, "td")))));
    }
    return el(block.kind, { class: "standin-question-list", role: "list" }, ...block.items.map((item) => el("li", {},
      el("span", { class: "standin-question-marker", "aria-hidden": block.kind === "ul" ? "true" : null, text: item.marker }),
      el("span", { class: "standin-question-item", text: item.text }))));
  });
}

// ---------- a question's and a draft's Teams formatting, drawn inert (#2825) ----------

// The tags of the sanitized Teams HTML the API gives (src/standin/teams_html.rs TAGS) but
// links, and the element the page draws each as.
const STANDIN_HTML_TAGS = { p: "p", br: "br", ul: "ul", ol: "ol", li: "li", b: "strong", i: "em", code: "code", pre: "pre" };
// The entities such HTML is written with, and those a browser reads as often.
const STANDIN_HTML_ENTITIES = { amp: "&", lt: "<", gt: ">", quot: "\"", apos: "'", nbsp: "\u00a0" };

/// `text`, HTML text or an attribute's value, with its entities read; one it doesn't know stays
/// as written.
function standinHtmlEntities(text) {
  return text.replace(/&(#x[\da-f]+|#\d+|[a-z]+);/gi, (whole, name) => {
    if (name[0] !== "#") return STANDIN_HTML_ENTITIES[name.toLowerCase()] ?? whole;
    const code = /^#x/i.test(name) ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
    return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
  });
}

/// `html`, a question's `question_html` or a draft's `html` as the API gives them, as a tree of
/// `{ text }` and `{ tag, href, children }`. It is read here, never by the browser's HTML
/// parser, so nothing in it becomes an element of the page by itself: a tag of
/// STANDIN_HTML_TAGS or a link becomes a node, any other tag and a comment go (the text inside
/// stays text), an end tag closes the nearest open one of its name, and entities are read.
function standinHtmlTree(html) {
  const source = String(html ?? "");
  const root = { tag: "", children: [] };
  const open = [root];
  const text = (part) => {
    if (part) open.at(-1).children.push({ text: standinHtmlEntities(part) });
  };
  let last = 0;
  for (const m of source.matchAll(/<!--[\s\S]*?(?:-->|$)|<(\/?)([a-z][\w-]*)((?:[^>"']|"[^"]*"|'[^']*')*)>/gi)) {
    text(source.slice(last, m.index));
    last = m.index + m[0].length;
    const tag = m[2]?.toLowerCase();
    if (!tag || (tag !== "a" && !Object.hasOwn(STANDIN_HTML_TAGS, tag))) continue;
    if (m[1]) {
      const at = open.findLastIndex((node) => node.tag === tag);
      if (at > 0) open.length = at;
      continue;
    }
    const href = tag === "a" ? /(?:^|\s)href\s*=\s*(?:"([^"]*)"|'([^']*)')/i.exec(m[3]) : null;
    const node = { tag, href: href ? standinHtmlEntities(href[1] ?? href[2]).trim() : "", children: [] };
    open.at(-1).children.push(node);
    if (tag !== "br") open.push(node);
  }
  text(source.slice(last));
  return root.children;
}

/// The text a tree's `nodes` read (standinHtmlTree).
function standinHtmlText(nodes) {
  return nodes.map((node) => (node.text !== undefined ? node.text : standinHtmlText(node.children))).join("");
}

/// A tree's `nodes` (standinHtmlTree) as the page's own elements, drawn inert as text from
/// outside is (ui/markdown.js, #2624): text only in text nodes, each hidden character shown as a
/// marker; the formatting the tags keep; and a link only to a web address whose host shows, that
/// host after its text, opening in a new tab with no referrer. Any other link shows its text
/// only. Nothing it draws loads anything.
function standinHtmlNodes(nodes) {
  const refs = { untrusted: true };
  return nodes.flatMap((node) => {
    if (node.text !== undefined) return mdShow(node.text, refs);
    if (node.tag === "a") {
      const label = standinHtmlText(node.children).trim() || node.href;
      const linkable = /^https?:[/][/]./i.test(node.href) && !mdHiddenCount(node.href) && mdHost(node.href) !== "";
      return linkable ? [mdLink(label, node.href, refs)] : standinHtmlNodes(node.children);
    }
    const tag = STANDIN_HTML_TAGS[node.tag];
    return [tag === "br" ? el("br") : el(tag, {}, ...standinHtmlNodes(node.children))];
  });
}

/// `html`, sanitized Teams HTML from the API, drawn inert (standinHtmlNodes) in a `tag` element
/// with `attrs`: first a note of how many hidden characters it holds, if any.
function standinFormatted(tag, attrs, html) {
  const tree = standinHtmlTree(html);
  return el(tag, { ...attrs, class: `${attrs.class ?? ""} standin-formatted md`.trim() },
    mdHiddenNote(standinHtmlText(tree)), ...standinHtmlNodes(tree));
}

/// The question of `entry` as the queue, the log and the reactions show it (`where`): under
/// "Question:", in a block of its own apart from what was asked when and the reply, laid out as
/// it was asked (see [`standinQuestionBlocks`]), or, for a Teams question with its formatting
/// (`question_html`, #2825), with that formatting, drawn inert (see [`standinFormatted`]). A
/// long one shows clamped, with a button that shows it whole and folds it again, which a redraw
/// keeps; where it fits, the button goes.
function standinQuestionShown(entry, where) {
  const text = standinQuestion(entry) ?? "";
  const blocks = standinQuestionBlocks(text);
  const id = `standin-question-${where}-${String(entry.id).replace(/[^\w-]/g, "_")}`;
  const quote = { class: "standin-quote standin-question-text", id };
  const body = entry.question_html
    ? standinFormatted("blockquote", quote, entry.question_html)
    : el("blockquote", quote, ...standinQuestionNodes(blocks));
  const box = el("div", { class: "standin-question" }, el("p", { class: "muted small", id: `${id}-label`, text: "Question:" }), body);
  if (standinQuestionLines(blocks) <= STANDIN_QUESTION_LINES && text.length <= STANDIN_QUESTION_CHARS) return box;
  const key = `${where} ${entry.id}`;
  const more = el("button", {
    type: "button", class: "btn small link standin-question-more", "aria-controls": id, "data-question": key,
  });
  // Clamped, the question scrolls in its box, which the keyboard reaches, named by its label.
  const clamp = (on) => {
    body.classList.toggle("clamped", on);
    if (on) {
      body.setAttribute("tabindex", "0");
      body.setAttribute("aria-labelledby", `${id}-label`);
    } else {
      body.removeAttribute("tabindex");
      body.removeAttribute("aria-labelledby");
    }
  };
  const show = (open) => {
    clamp(!open);
    more.setAttribute("aria-expanded", String(open));
    more.textContent = open ? "Show less" : "Show the whole question";
    if (open) standinQuestionsOpen.add(key);
    else standinQuestionsOpen.delete(key);
  };
  show(standinQuestionsOpen.has(key));
  more.addEventListener("click", () => show(more.getAttribute("aria-expanded") !== "true"));
  // Keyboard focus never stays on something clipped out of sight, such as a table.
  body.addEventListener("focusin", (event) => {
    if (event.target !== body) show(true);
  });
  // Once laid out, a question that fits after all shows whole, with no button.
  if (!standinQuestionsOpen.has(key) && typeof requestAnimationFrame === "function") {
    requestAnimationFrame(() => {
      if (!body.isConnected || !body.clientHeight || body.scrollHeight > body.clientHeight + 1) return;
      clamp(false);
      if (document.activeElement !== more) more.remove();
    });
  }
  box.append(more);
  return box;
}

/// Runs `draw`, which redraws `list`, then gives focus back to the button that shows or folds
/// a question there if it had it, so a redraw doesn't lose the owner's place.
function standinKeepQuestionFocus(list, draw) {
  const focused = list.contains(document.activeElement) ? document.activeElement?.dataset?.question : undefined;
  draw();
  if (focused === undefined) return;
  [...list.querySelectorAll(".standin-question-more")].find((button) => button.dataset.question === focused)?.focus();
}

/// The queue's count, by the card's title: none when nothing waits.
function renderStandinCount() {
  const n = standinQueueCount() ?? 0;
  const words = `${n} ${n === 1 ? "question waits" : "questions wait"} for you`;
  const count = $("#standin-queue-count");
  count.replaceChildren(...(n ? [
    el("span", { "aria-hidden": "true", text: String(n) }),
    el("span", { class: "visually-hidden", text: words }),
  ] : []));
  if (n) count.setAttribute("title", words);
  else count.removeAttribute("title");
}

/// Shows the count by the card's title, and Messages as the queue is now.
function renderStandinQueue() {
  renderStandinMessages();
  renderStandinCount();
}

// ---------- the reading pane: one message, its response and its actions (#2749) ----------

/// `id` as a part of an element's ID.
function standinDomId(id) {
  return String(id).replace(/[^\w-]/g, "_");
}

/// What the stand-in decided for `entry`, in words, and its badge.
function standinDecided(entry) {
  if (entry.practice) return ["Would have answered", "badge neutral"];
  return STANDIN_LOGGED[entry.decision] ?? [entry.decision, "badge neutral"];
}

/// What became of the stand-in's response to `entry`, for its card's badge: its word (held,
/// practice, dry run, posted, failed...), the badge's class, and a short explanation.
function standinPosting(entry) {
  const draft = entry.draft;
  const posting = entry.posting;
  const at = (secs) => stamp(secs * 1000);
  if (draft?.sent?.result === "failed") return ["Failed", "badge danger", `Sending its draft failed ${at(draft.sent.at)}: ${draft.sent.error}`];
  if (standinHeld(entry)) return ["Held", "badge warn", "Held for you as a draft: nothing of it is posted until you send it."];
  if (draft?.sent?.result === "posted") return ["Posted", "badge ok", `You sent its draft ${at(draft.sent.at)}.`];
  if (draft?.discarded) return ["Discarded", "badge neutral", "You discarded its draft: the message stays taken."];
  if (entry.practice || posting?.result === "practice") {
    return ["Practice", "badge neutral", "Nothing was posted where it practices."];
  }
  if (posting?.result === "dry-run") return ["Dry run", "badge neutral", "It would reply, but this is a dry run: nothing was posted."];
  if (posting?.result === "posted") return ["Posted", "badge ok", `Reply posted ${at(posting.at)}.`];
  if (posting?.result === "failed") {
    return ["Failed", "badge danger", `Posting the reply failed ${at(posting.at)}: ${posting.error}. It isn't retried.`];
  }
  if (entry.reply) return ["Replied", "badge ok", "Its reply went to the asker."];
  return ["No reply", "badge neutral", "The asker saw nothing from the stand-in."];
}

/// A part of the reading pane folded under `summary` (`kind`: reasons, sources...), which a
/// redraw keeps unfolded while the owner has it so.
function standinFold(kind, id, summary, ...children) {
  const key = `${kind} ${id}`;
  const details = el("details", { class: `standin-fold standin-${kind}`, open: standinState.foldsOpen.has(key) },
    el("summary", { text: summary }), ...children);
  details.addEventListener("toggle", () => {
    if (details.open) standinState.foldsOpen.add(key);
    else standinState.foldsOpen.delete(key);
  });
  return details;
}

/// The Stand-in (AI) response to `entry`, as a card of its own under the question: its badge
/// (what became of it) and a short explanation; what it would have answered where it
/// practices, the draft it holds, or the reply the asker got; why, its sources and its checks
/// (the confidence score), each folded; and Right and Wrong for an answer it gave.
function standinResponse(entry) {
  const [word, badge, why] = standinPosting(entry);
  const id = `standin-response-${standinDomId(entry.id)}`;
  const reasons = (entry.reasons?.length > 1 ? entry.reasons : [entry.reason]).filter(Boolean);
  const sources = entry.sources ?? [];
  const reply = entry.reply && !entry.practice;
  const label = entry.draft ? "Meanwhile the asker got:" : "Reply:";
  return el("section", { class: "standin-response", id, "aria-labelledby": `${id}-h`, tabindex: "-1" },
    el("div", { class: "standin-response-head" },
      el("h5", { id: `${id}-h`, text: "Stand-in (AI) response" }),
      el("span", { class: badge, text: word })),
    el("p", { class: "muted small standin-response-note" }, ...wholeWords(why)),
    entry.practice ? standinPractice(entry) : null,
    standinDraft(entry),
    reply && entry.writing?.parts?.length
      ? el("div", {}, el("p", { class: "muted small", text: label }), standinReplyShown(entry))
      : reply ? el("p", { class: "standin-reply" }, el("span", { class: "muted", text: `${label} ` }), entry.reply) : null,
    reasons.length ? standinFold("reasons", entry.id, reasons.length > 1 ? `Why (${reasons.length} reasons)` : "Why",
      el("ol", { class: "plain-list small" }, ...reasons.map((reason) => el("li", { text: reason })))) : null,
    sources.length ? standinFold("sources", entry.id, `Sources (${sources.length})`,
      el("ul", { class: "plain-list small" }, ...sources.map(standinSource))) : null,
    entry.confidence ? standinScoreDetails(`reader ${entry.id}`, entry.confidence, entry.thresholds) : null,
    standinMarkable(entry) ? standinMarkActions("log", entry, entry.mark) : null);
}

/// Where `entry` stands, apart from the reply: what waits for you, or when it was marked done,
/// graded, or left the queue. Nothing for a question that never waited.
function standinMessageStatus(entry, waiting, data) {
  let status = null;
  const left = data?.queue_days ? `Left the queue after ${data.queue_days} days` : "Left the queue";
  if (waiting) {
    if (standinToGrade(entry)) status = "Waits for you to grade it";
    else if (standinHeld(entry)) status = "Waits for you to send, edit or discard its draft";
    else if (entry.posting?.result === "failed") status = "Waits for you: its reply wasn't posted, and isn't retried";
    else status = "Waits for you";
  } else if (entry.practice?.graded) {
    status = standinGradedWords(entry.practice.graded);
  } else if (entry.done_ms) {
    status = `Marked done ${stamp(entry.done_ms)}`;
  } else if (entry.practice) {
    status = `${left}, not graded`;
  } else if (entry.decision === "take-message" || entry.posting?.result === "failed") {
    status = left;
  }
  if (!status) return null;
  return el("p", { class: "small standin-message-status" }, el("span", { class: "muted", text: "Status: " }), status);
}

/// What the owner may check of how the stand-in got there, folded: the asker's ID where the
/// card shows their name, the rule that decided, the topic, how the reply was written, and the
/// reply's posting in the server's words.
function standinDiagnostics(entry) {
  const { id: askerId, name } = entry.asker ?? {};
  const posting = entry.posting;
  const posted = !posting ? null : {
    "dry-run": "dry run, nothing was posted",
    practice: "practice, nothing was posted where it practices",
    posted: `posted ${stamp((posting.at ?? 0) * 1000)}`,
    failed: `failed ${stamp((posting.at ?? 0) * 1000)}: ${posting.error}`,
  }[posting.result];
  const facts = [
    name && askerId && askerId !== name ? `Asker's ID: ${askerId}` : null,
    entry.rule ? `Rule: ${entry.rule}` : null,
    entry.topic ? `Topic: ${entry.topic}` : null,
    posted ? `The reply's posting: ${posted}` : null,
  ].filter(Boolean);
  const written = entry.reply ? standinWriting(entry.writing) : null;
  if (!facts.length && !written) return null;
  return standinFold("diagnostics", entry.id, "Diagnostics",
    facts.length ? el("ul", { class: "plain-list small" }, ...facts.map((fact) => el("li", { text: fact }))) : null,
    written);
}

/// The message `entry` in the reading pane (`waiting`: it waits for you, `logged`: the log has
/// it): who asked, what it decided, when and where, and where your answer would go; the
/// question, once; the stand-in's response right under it; its questions for you, unless your
/// reply shows them; the reply you are writing to it, if any; the status apart from it; what you
/// answered its questions, with Remember for later, once it no longer waits; your answers and
/// the reaction; the diagnostics, folded;
/// then a bar that stays in view with who asked and where, View reply and the buttons the
/// message offers.
function standinMessageCard(entry, waiting, logged, data) {
  const asked = stamp(entry.at_ms);
  const who = entry.asker?.name || entry.asker?.id || "Someone";
  const practice = waiting && standinToGrade(entry);
  const held = waiting && standinHeld(entry);
  const actions = !waiting ? []
    : practice ? standinPracticeActions(entry, who, asked)
      : held ? standinDraftActions(entry, who, asked) : standinQueueActions(entry, who, asked);
  const goes = !waiting || practice ? null : held ? standinDraftSendTo(entry) : standinSendTo(entry);
  const [word, cls] = standinDecided(entry);
  const response = standinResponse(entry);
  const view = el("button", {
    type: "button", class: "btn small link standin-view-reply", "aria-controls": response.id, text: "View reply",
  });
  view.addEventListener("click", () => {
    response.scrollIntoView?.({ block: "start" });
    response.focus();
  });
  // Who asked and where; for one you can answer, where your answer goes.
  const to = waiting && !practice && standinSendable(entry)
    ? `Your answer goes to ${who}, in ${entry.send_to.shown}` : `${who}, in ${standinPlace(entry)}`;
  const classes = ["standin-entry", "standin-message", waiting ? "standin-waiting" : "", logged ? "standin-logged" : ""];
  // Who asked by name, never beside their raw ID, which Diagnostics gives.
  return el("article", { class: classes.filter(Boolean).join(" "), "data-id": entry.id },
    el("header", { class: "standin-message-head" },
      el("div", { class: "standin-entry-head" }, el("span", { class: cls, text: word }), who),
      el("p", { class: "muted small", text: `Asked ${asked} in ${standinPlace(entry)}` }),
      goes ? el("p", { class: "muted small standin-send-to", text: goes }) : null),
    standinQuestionShown(entry, "reader"),
    response,
    standinOpenQuestions(entry, waiting),
    standinComposePart(entry, waiting),
    standinMessageStatus(entry, waiting, data),
    standinAnswered(entry, waiting),
    standinAnswers(entry),
    entry.reaction ? el("p", { class: "muted small standin-reaction", text: `Reaction: ${standinReactionWords(entry.reaction)}` }) : null,
    standinDiagnostics(entry),
    el("div", { class: "standin-message-bar" },
      el("p", { class: "muted small standin-message-to", text: to }),
      view,
      actions.length ? el("div", { class: "standin-entry-actions" }, ...actions) : null));
}

/// The questions for you still open on the message `entry` (#3801), while it waits: each with
/// where it comes from and why the draft asked, and Answer the questions, which opens your
/// reply at the first. None while the reply shows, as it has their boxes, and no button for a
/// message the model drafts no answer to.
function standinOpenQuestions(entry, waiting) {
  const asked = waiting ? (entry.questions ?? []).filter((q) => q?.question) : [];
  const reply = standinComposers.get(entry.id);
  if (!asked.length || (reply && reply.mode === "answer" && !reply.hidden)) return null;
  const id = `standin-questions-${standinDomId(entry.id)}`;
  const answer = entry.no_draft ? null
    : el("button", { type: "button", class: "btn small standin-questions-answer", text: "Answer the questions" });
  answer?.addEventListener("click", () => standinCompose(entry, "answer"));
  const line = (text) => el("p", { class: "muted small" }, ...wholeWords(text));
  return el("section", { class: "standin-open-questions", "aria-labelledby": `${id}-h` },
    el("h5", { id: `${id}-h`, text: `Questions for you (${asked.length})` }),
    el("ul", { class: "standin-open-questions-list", role: "list" }, ...asked.map((q) => el("li", {},
      el("p", {}, ...wholeWords(q.question)),
      q.from?.trim() ? line(`From: ${q.from.trim()}`) : null,
      q.why?.trim() ? line(`Why: ${standinSentence(q.why)}`) : null))),
    answer ? el("div", { class: "standin-entry-actions" }, answer) : null);
}

// ---------- Remember for later (#3799) ----------

// What the reading pane shows of Remember for later, by message: kept while its panels are
// open, so a redraw keeps what was picked.
const standinRememberHosts = new Map();

/// Where Remember for later shows for the message `id`: in your reply, or in the reading pane
/// once the message no longer waits. `on.topic` is the message's topic, `on.answer(question)`
/// the answer there now, and `on.ready(question)` has the agent keep it and gives it back, or
/// throws. Each question has one slot, kept across redraws (`slots`); `remembered` says where
/// each answer went, with its text as it was then.
function standinRememberHost(id, prefix, on) {
  return { id, prefix, ...on, slots: new Map(), remembered: new Map() };
}

/// Takes where the answers `kept` went, as the agent has them now. The agent may redact an
/// answer, so one remembered from here keeps the text it had here.
function standinRememberFill(host, kept) {
  const now = new Map();
  for (const a of Array.isArray(kept) ? kept : []) {
    if (!a?.remembered) continue;
    const had = host.remembered.get(a.question);
    const text = had?.at_ms === a.remembered.at_ms ? had.text : (a.answer ?? "").trim();
    now.set(a.question, { ...a.remembered, text });
  }
  host.remembered = now;
  for (const slot of host.slots.values()) standinRememberShow(host, slot);
}

/// The slot of `question`: Remember for later, or where its answer was saved, and its panel.
function standinRememberSlot(host, question) {
  const had = host.slots.get(question);
  if (had) return had;
  const id = `${host.prefix}-remember-${host.slots.size}`;
  const slot = {
    id, question, open: false, saving: false,
    said: el("p", { class: "muted small standin-remember-said", id: `${id}-said`, role: "status", tabindex: "-1" }),
    toggle: el("button", {
      type: "button", class: "btn small standin-remember-toggle", id: `${id}-toggle`, "aria-expanded": "false",
      "aria-controls": id, "aria-label": `Remember for later: ${question}`, text: "Remember for later",
    }),
    panel: el("div", { class: "standin-remember-panel", id, role: "group", "aria-label": `Remember for later: ${question}`, hidden: true }),
  };
  slot.node = el("div", { class: "standin-remember" }, slot.said, slot.toggle, slot.panel);
  slot.toggle.addEventListener("click", () => {
    if (slot.saving) return;
    slot.open = !slot.open;
    if (slot.open && !slot.panel.childElementCount) standinRememberFields(host, slot);
    standinRememberShow(host, slot);
  });
  // Escape closes the panel and not the reply around it, and Enter in a field here never sends
  // that reply.
  slot.node.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && e.target.localName === "input") e.preventDefault();
    if (e.key !== "Escape" || e.isComposing || slot.panel.hidden) return;
    e.preventDefault();
    if (!slot.saving) standinRememberCancel(host, slot);
  });
  host.slots.set(question, slot);
  return slot;
}

/// Shows `slot` for the answer there now: nothing without one, where it was saved, or
/// Remember for later, with its panel while that is open.
function standinRememberShow(host, slot) {
  const text = host.answer(slot.question);
  const kept = host.remembered.get(slot.question);
  const saved = Boolean(text) && kept?.text === text;
  if (saved && !slot.saving) slot.open = false;
  const said = saved ? standinRememberedWords(kept) : "";
  if (slot.said.textContent !== said) slot.said.textContent = said;
  slot.node.hidden = !text;
  slot.toggle.hidden = !text || saved;
  slot.toggle.setAttribute("aria-expanded", String(slot.open));
  slot.panel.hidden = !text || saved || !slot.open;
}

function standinRememberedWords(kept) {
  const labels = kept.labels ?? [];
  const labeled = labels.length ? `, with the ${labels.length === 1 ? "label" : "labels"} ${labels.join(", ")}` : "";
  return kept.saved ? `Saved ${stamp(kept.at_ms)} to the topic ${kept.saved.topic} as an FAQ entry${labeled}.`
    : `Remembered ${stamp(kept.at_ms)} as a memory item${labeled}.`;
}

/// The labels the owner may pick from: those askers may get and those of the knowledge base,
/// each once.
function standinRememberLabels() {
  const info = standinState.info ?? {};
  const labels = new Map();
  for (const label of [...(info.labels?.labels ?? []), ...(info.offer?.knowledge ?? []).flatMap((k) => k.m365_labels ?? [])]) {
    const key = label.toLowerCase();
    if (key !== "unlabeled" && !labels.has(key)) labels.set(key, label);
  }
  return [...labels.values()];
}

/// Fills `slot`'s panel: what to keep the answer as, the topic for an FAQ entry, its labels,
/// none ticked, then Cancel and Save.
function standinRememberFields(host, slot) {
  const { id } = slot;
  const topics = (standinState.info?.topics ?? []).map((t) => t.name);
  const labels = standinRememberLabels();
  const error = (name) => el("p", { class: "form-error field-error", id: `${id}-${name}-error`, role: "alert" });
  const radio = (value, attrs) => el("input", { type: "radio", name: `${id}-to`, value, ...attrs });
  const memory = radio("memory", { checked: true });
  const faq = radio("topic", { disabled: !topics.length });
  const topic = el("select", { id: `${id}-topic`, "aria-describedby": `${id}-topic-error` },
    ...topics.map((name) => el("option", { value: name, text: name })));
  topic.value = topics.includes(host.topic) ? host.topic : topics[0] ?? "";
  const topicField = el("div", { class: "field", hidden: true },
    el("label", { for: topic.id, text: "Topic" }), topic, error("topic"));
  for (const input of [memory, faq]) {
    input.addEventListener("change", () => { topicField.hidden = !faq.checked; });
  }
  const more = el("input", {
    type: "text", id: `${id}-labels`, autocomplete: "off", spellcheck: "false",
    "aria-describedby": `${id}-labels-hint ${id}-labels-error`,
  });
  const cancel = el("button", { type: "button", class: "btn small standin-remember-cancel", text: "Cancel" });
  const save = el("button", { type: "button", class: "btn small standin-remember-save", "data-icon": "save", text: "Save" });
  slot.parts = { memory, faq, topic, more, cancel, save, error: error("save") };
  slot.panel.replaceChildren(
    el("fieldset", { class: "field", "aria-describedby": `${id}-to-hint ${id}-to-error` },
      el("legend", { text: "Save this answer as" }),
      el("label", { class: "check" }, memory, el("span", { text: "A memory item" })),
      el("label", { class: "check" }, faq, el("span", { text: "An FAQ entry of a topic" })),
      el("span", {
        class: "muted small", id: `${id}-to-hint`,
        text: topics.length
          ? "Only drafts of your answers use a memory item, where your memory is on for them. An FAQ entry goes in the topic's knowledge, which the stand-in answers from by itself too."
          : "Only drafts of your answers use a memory item, where your memory is on for them. For an FAQ entry, add a topic first, in Set up…, under Topics.",
      }),
      error("to")),
    topicField,
    ...(labels.length ? [el("fieldset", { class: "field standin-remember-known" },
      el("legend", {}, "Sensitivity labels ", el("span", { class: "muted", text: "(optional)" })),
      el("div", { class: "standin-remember-labels" }, ...labels.map((label) => standinPick("standin-remember-label", label, false, label))))] : []),
    el("div", { class: "field" },
      el("label", { for: more.id }, labels.length ? "Other labels " : "Sensitivity labels ", el("span", { class: "muted", text: "(optional)" })),
      more,
      el("span", {
        class: "muted small", id: `${id}-labels-hint`,
        text: "Names separated by commas. A draft goes without the answer when askers may not get one of its labels. In a topic, its knowledge takes the labels too.",
      }),
      error("labels")),
    slot.parts.error,
    el("div", { class: "standin-remember-actions" }, cancel, save));
  cancel.addEventListener("click", () => standinRememberCancel(host, slot));
  save.addEventListener("click", () => standinRememberSave(host, slot));
  more.addEventListener("keydown", (e) => (e.key === "Enter" && !e.isComposing ? standinRememberSave(host, slot) : undefined));
}

/// Closes `slot`'s panel, saving nothing and dropping what was picked.
function standinRememberCancel(host, slot) {
  slot.open = false;
  slot.panel.replaceChildren();
  standinRememberShow(host, slot);
  slot.toggle.focus();
}

/// Save in `slot`'s panel: has the agent keep the answer as it is typed, then saves it where
/// the owner picked, with the labels picked. A refusal shows by its field and keeps the picks.
async function standinRememberSave(host, slot) {
  if (slot.saving) return;
  const { parts, question } = slot;
  standinClearErrors(slot.panel);
  const labels = new Map();
  for (const label of [...[...slot.panel.querySelectorAll(".standin-remember-label")].filter((box) => box.checked).map((box) => box.value),
    ...standinSplit(parts.more.value)]) {
    if (!labels.has(label.toLowerCase())) labels.set(label.toLowerCase(), label);
  }
  const body = { question, labels: [...labels.values()], ...(parts.faq.checked ? { to: "topic", topic: parts.topic.value } : { to: "memory" }) };
  const letGo = standinHoldButtons([parts.cancel]);
  slot.saving = true;
  let text;
  let entry;
  let failed = null;
  try {
    entry = await standinBusy(parts.save, "Saving…", async () => {
      text = await host.ready(question);
      const answer = await api(`/api/standin/queue/${encodeURIComponent(host.id)}/remember`, {
        method: "POST", body: JSON.stringify(body),
      });
      return answer.remembered;
    });
  } catch (err) {
    failed = err;
  }
  slot.saving = false;
  letGo();
  if (failed) {
    const control = { labels: parts.more, topic: parts.topic, to: parts.memory }[failed.body?.field];
    const error = control ? slot.panel.querySelector(`#${slot.id}-${failed.body.field}-error`) : parts.error;
    error.textContent = failed.message;
    control?.setAttribute("aria-invalid", "true");
    if (control && slot.node.isConnected && !slot.panel.hidden) control.focus();
    return;
  }
  const focused = slot.node.contains(document.activeElement);
  slot.open = false;
  slot.panel.replaceChildren();
  const kept = entry.kept_answers ?? [];
  const now = kept.find((a) => a.question === question)?.remembered;
  if (now) host.remembered.set(question, { ...now, text });
  standinRememberShow(host, slot);
  const reply = standinComposers.get(host.id);
  if (standinWaits(host.id)) {
    standinEntryNow({ ...(standinDetail(host.id) ?? reply?.entry ?? entry), kept_answers: kept });
  } else {
    if (reply) reply.entry = { ...reply.entry, kept_answers: kept };
    standinLogReplace(entry);
    renderStandinMessages();
  }
  if (focused && slot.node.isConnected) (slot.toggle.hidden ? slot.said : slot.toggle).focus();
  toast(body.topic ? `Saved to the topic ${body.topic} as an FAQ entry` : "Remembered as a memory item");
}

/// What the owner answered the questions of `entry`, once it no longer waits, each with
/// Remember for later. None while a reply to it shows, as it has them.
function standinAnswered(entry, waiting) {
  for (const [id, host] of standinRememberHosts) {
    if (id !== entry.id && ![...host.slots.values()].some((slot) => slot.open)) standinRememberHosts.delete(id);
  }
  const answers = standinKeptAnswers(entry.kept_answers);
  const reply = standinComposers.get(entry.id);
  if (waiting || !answers.size || (reply && reply.mode === "answer" && !reply.hidden)) return null;
  const prefix = `standin-answered-${standinDomId(entry.id)}`;
  let host = standinRememberHosts.get(entry.id);
  if (!host) {
    host = standinRememberHost(entry.id, prefix, { topic: entry.topic });
    standinRememberHosts.set(entry.id, host);
  }
  host.answer = (question) => (answers.get(question) ?? "").trim();
  host.ready = async (question) => host.answer(question);
  const rows = [...answers].map(([question, answer]) => el("div", { class: "standin-answered-one" },
    el("p", {}, ...wholeWords(question)),
    el("p", { class: "muted small" }, ...wholeWords(`Your answer: ${answer}`)),
    standinRememberSlot(host, question).node));
  standinRememberFill(host, entry.kept_answers);
  return el("section", { class: "standin-answered", "aria-labelledby": `${prefix}-h` },
    el("h5", { id: `${prefix}-h`, text: "Your answers to its questions" }), ...rows);
}

// ---------- Messages: the queue and the log in one workspace (#2749) ----------

// What each view lists, by its button.
const STANDIN_VIEWS = { waiting: "Waiting for you", all: "All messages" };

// What Waiting for you says when nothing waits.
const STANDIN_NOTHING_WAITS = "Nothing waits for you. When the stand-in takes a message, holds an answer as a draft, a reply fails to post, or it would have answered where it practices, the question shows here until you deal with it.";

// A row's preview of its question: this many characters at most.
const STANDIN_PREVIEW_CHARS = 200;

/// The messages `view` lists, before the filter and the search: Waiting for you, the queue in
/// its order; All messages, every message the log keeps, newest first, with a waiting question
/// the log doesn't hold among them, and a message that left both with a reply to it still
/// being written, so the reply can be read and discarded; each once.
function standinViewEntries(view) {
  const queue = standinState.queue ?? [];
  if (view === "waiting") return queue;
  const log = standinLogRows();
  const extra = standinLogExtras();
  return extra.length ? [...log, ...extra].sort((a, b) => (b.at_ms ?? 0) - (a.at_ms ?? 0)) : log;
}

/// The messages All messages lists that the log doesn't hold: a waiting question that left the
/// log, and one that left both with a reply to it still being written. While the log's pages
/// are left to read (#3182), only those no older than its rows read: the others may be among
/// the rows left.
function standinLogExtras() {
  const queue = standinState.queue ?? [];
  const logged = new Set((standinState.log?.log ?? []).map((entry) => entry.id));
  const extra = queue.filter((entry) => !logged.has(entry.id));
  for (const entry of queue) logged.add(entry.id);
  for (const [id, state] of standinComposers) if (!logged.has(id)) extra.push(state.entry);
  const page = standinState.logPages.get(standinState.logPath);
  return page?.next ? extra.filter((entry) => (entry.at_ms ?? 0) >= page.floor) : extra;
}

/// Whether the log's rows read are of the decision picked and the words searched for (#3182):
/// the server filtered and searched them. Until the read of a new search answers, the rows of
/// the one before are filtered here.
function standinLogServed() {
  return Boolean(standinState.log) && standinState.logPath === standinLogPath();
}

/// The decision picked, the words searched for, lower-cased, and whether Waiting for you lists
/// only the messages with questions for you.
function standinMessagesFilter() {
  const words = $("#standin-messages-search").value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const questions = standinState.view === "waiting" && $("#standin-questions-only").checked;
  return { kind: $("#standin-log-kind").value, words, questions };
}

/// Whether `entry` has each of `words` in who asked (name or ID), where (the place's name or
/// ID) or its question.
function standinMatches(entry, words) {
  if (!words.length) return true;
  const text = [entry.asker?.name, entry.asker?.id, entry.chat_name, entry.where, standinQuestion(entry)]
    .filter(Boolean).join("\n").toLowerCase();
  return words.every((word) => text.includes(word));
}

/// The messages `view` lists with the decision picked and the search, in order: of All
/// messages, those read so far (#3182), the log's rows as the server filtered and searched them.
function standinMessagesMatched(view = standinState.view) {
  const { kind, words, questions } = standinMessagesFilter();
  const keeps = (entry) => (!kind || entry.decision === kind) && (!questions || standinOpenCount(entry) > 0)
    && standinMatches(entry, words);
  if (view === "waiting") {
    if (standinState.queueTotal != null && standinState.queuePath === standinQueuePath()) return standinViewEntries(view);
    return standinViewEntries(view).filter(keeps);
  }
  if (!standinLogServed()) return standinViewEntries(view).filter(keeps);
  const logged = new Set(standinState.log.log.map((entry) => entry.id));
  return standinViewEntries(view).filter((entry) => logged.has(entry.id) || keeps(entry));
}

/// How many messages `view` lists with the decision picked and the search (#3182): of All
/// messages, the log's total the server counted and the others it lists (`matched`, those read
/// so far), once the server filtered and searched the log for them.
function standinMatchedTotal(view, matched) {
  if (view === "waiting") return standinState.queuePath === standinQueuePath() ? standinState.queueTotal ?? matched.length : matched.length;
  if (!standinLogServed()) return matched.length;
  const logged = new Set(standinState.log.log.map((entry) => entry.id));
  const others = matched.filter((entry) => !logged.has(entry.id)).length;
  return Math.max(matched.length, (standinState.log.total ?? standinState.log.log.length) + others);
}

/// How many messages All messages lists of every decision (#3182): the log's, as its last read
/// without a search or a filter counted them, and the others it lists. While the log read is of
/// a search or a filter, a waiting question it doesn't hold may be one it left out, so only those
/// it would keep count as others.
function standinAllTotal() {
  const read = standinState.log?.log?.length ?? 0;
  let extra = standinLogExtras();
  if (standinState.logPath && standinState.logPath !== standinLogPath("", [])) {
    const { kind, words } = standinMessagesFilter();
    extra = extra.filter((entry) => (!kind || entry.decision === kind) && standinMatches(entry, words));
  }
  return Math.max(standinViewEntries("all").length, (standinState.logAll ?? read) + extra.length);
}

/// Whether the question `id` waits for you.
function standinWaits(id) {
  return Boolean(standinWaitingRow(id));
}

/// A row's status: what waits for you, or what the stand-in decided; and its badge.
function standinRowStatus(entry, waiting) {
  if (waiting) {
    if (standinToGrade(entry)) return ["To grade", "badge warn"];
    if (standinHeld(entry)) return ["Draft to send", "badge warn"];
    if (entry.posting?.result === "failed") return ["Reply not posted", "badge danger"];
    return ["Waits for you", "badge warn"];
  }
  return standinDecided(entry);
}

/// The start of `entry`'s question, on one line, for its row.
function standinPreview(entry) {
  const text = String(standinQuestion(entry) ?? "").replace(/\s+/g, " ").trim();
  return text.length > STANDIN_PREVIEW_CHARS ? `${text.slice(0, STANDIN_PREVIEW_CHARS - 1).trimEnd()}…` : text;
}

/// `entry`'s row: who asked (by name, not with their ID), its status, how many questions for you
/// it has, whether a reply to it is being written, where and when, and the start of the
/// question. Pressing it shows the message in the reading pane.
function standinRow(entry) {
  const waiting = standinWaits(entry.id);
  const [word, badge] = standinRowStatus(entry, waiting);
  const asked = waiting ? standinOpenCount(entry) : 0;
  const open = el("button", {
    type: "button", class: "standin-row-open", "data-id": entry.id, "aria-controls": "standin-reader", tabindex: "-1",
  },
  el("span", { class: "standin-row-top" },
    el("span", { class: "standin-row-name", text: entry.asker?.name || entry.asker?.id || "Someone" }),
    el("span", { class: badge, text: word }),
    asked ? el("span", { class: "badge standin-row-questions", text: `Questions for you (${asked})` }) : null,
    standinComposers.has(entry.id) ? el("span", { class: "badge neutral standin-row-unsent", text: "Unsent reply" }) : null),
  el("span", { class: "standin-row-meta", text: `${standinPlace(entry)} · ${stamp(entry.at_ms)}` }),
  el("span", { class: "standin-row-preview", text: standinPreview(entry) }));
  open.addEventListener("click", () => standinSelect(entry.id, true));
  return el("li", { class: "standin-row", "data-id": entry.id }, open);
}

/// What `entry`'s row shows, as a string (#3184): its row is drawn again only once this changes.
function standinRowSays(entry) {
  const waiting = standinWaits(entry.id);
  return JSON.stringify([
    entry.id, standinRowStatus(entry, waiting), waiting ? standinOpenCount(entry) : 0, standinComposers.has(entry.id),
    entry.asker?.name || entry.asker?.id || "Someone", `${standinPlace(entry)} · ${stamp(entry.at_ms)}`,
    standinPreview(entry),
  ]);
}

/// Draws `entries` into Messages' list `list`, each row kept by its message's ID and drawn again
/// only once what it shows changed, so a change to one message draws no other row (#3184); with
/// none, the line `none` says instead.
function standinDrawRows(list, entries, none) {
  const rows = keyedRows(standinRow, standinRowSays);
  const items = entries.length ? entries.map((entry) => ({ key: `message:${entry.id}`, entry }))
    : [{ key: `none:${none}`, none }];
  reconcileList(list, items, {
    key: (item) => item.key,
    create: (item) => (item.entry ? rows.create(item.entry) : el("li", { class: "empty muted small", text: item.none })),
    update: (old, item) => (item.entry ? rows.update(old, item.entry) : old),
  });
}

/// The rows' buttons, as the list shows now.
function standinRowButtons() {
  return [...document.querySelectorAll("#standin-messages .standin-row-open")];
}

/// Marks the row of the message picked, and makes one row (that one, else the first) the
/// list's Tab stop: the arrow keys move between the others.
function standinMarkRows() {
  const buttons = standinRowButtons();
  const stop = buttons.find((b) => b.dataset.id === standinState.selected) ?? buttons[0];
  for (const b of buttons) {
    if (b.dataset.id === standinState.selected) b.setAttribute("aria-current", "true");
    else b.removeAttribute("aria-current");
    b.setAttribute("tabindex", b === stop ? "0" : "-1");
  }
}

/// What Messages says it lists: how many, of how many, and how many of those show; and in
/// Waiting for you, how many of all that wait have questions for you (`asking`), if any.
function standinMessagesStatus(view, total, matched, shown, filtered, asking = 0) {
  const noun = (n) => `${n} ${n === 1 ? "message" : "messages"}`;
  const asks = view === "waiting" && asking ? ` ${asking} ${asking === 1 ? "has" : "have"} questions for you.` : "";
  if (filtered) {
    if (!matched) return `None of ${noun(total)} matches.${asks}`;
    const part = `${matched} of ${noun(total)} ${matched === 1 ? "matches" : "match"}`;
    return `${shown < matched ? `${part}; showing the first ${shown}.` : `${part}.`}${asks}`;
  }
  if (!total) return "";
  const listed = view === "waiting" ? `${total} ${total === 1 ? "message waits" : "messages wait"} for you` : noun(total);
  return `${shown < total ? `${listed}; showing the ${view === "waiting" ? "first" : "newest"} ${shown}.` : `${listed}.`}${asks}`;
}

/// Shows Messages as the queue, the log, the view, the decision and the search are: the views'
/// buttons with their counts, the rows (at most `logShown`, with Show N more), what the list
/// holds, and the message picked in the reading pane. A row that had focus keeps it; unless
/// the list starts again from its first rows (`keep` false), the rows of the message picked and
/// of the one focused stay in it when newer messages come first. The reading pane stays as it is
/// with `reader` false.
function renderStandinMessages(keep = true, reader = true) {
  const { queue } = standinState;
  const data = standinState.log;
  if (!standinState.view && queue) standinState.view = queue.length ? "waiting" : "all";
  const view = standinState.view ?? "all";
  const counts = { waiting: standinQueueCount(), all: queue || data ? standinAllTotal() : undefined };
  for (const [name, label] of Object.entries(STANDIN_VIEWS)) {
    const button = $(`#standin-view-${name}`);
    button.setAttribute("aria-pressed", String(view === name));
    button.textContent = counts[name] === undefined ? label : `${label} (${counts[name]})`;
  }
  const list = $("#standin-messages");
  const focused = list.contains(document.activeElement) ? document.activeElement?.dataset?.id : undefined;
  $("#standin-questions-only-field").hidden = view !== "waiting";
  const { kind, words, questions } = standinMessagesFilter();
  const filtered = Boolean(kind || words.length || questions);
  $("#standin-messages-reset").hidden = !filtered;
  const more = $("#standin-messages-more");
  if (view === "waiting" ? !queue : !data) {
    standinDrawRows(list, [], "Loading…");
    $("#standin-messages-status").textContent = "";
    more.hidden = true;
    renderStandinReader();
    return;
  }
  const total = view === "waiting" ? standinQueueCount() : standinAllTotal();
  const matched = standinMessagesMatched(view);
  const matchedTotal = standinMatchedTotal(view, matched);
  if (keep) {
    const had = new Set(standinRowButtons().map((b) => b.dataset.id));
    for (const id of [standinState.selected, focused]) {
      const index = id && had.has(id) ? matched.findIndex((entry) => entry.id === id) : -1;
      if (index >= standinState.logShown) standinState.logShown = (Math.floor(index / STANDIN_LOG_PAGE) + 1) * STANDIN_LOG_PAGE;
    }
  }
  const shown = matched.slice(0, standinState.logShown);
  let none = view === "waiting" ? STANDIN_NOTHING_WAITS : STANDIN_LOG_NONE[""];
  if (words.length) none = `No message ${view === "waiting" ? "that waits for you " : ""}matches “${words.join(" ")}”${kind ? " with the decision picked" : ""}${questions ? `${kind ? " and" : " with"} questions for you` : ""}.`;
  else if (questions) none = `No message that waits for you has ${kind ? "the decision picked and " : ""}questions for you.`;
  else if (kind) none = view === "waiting" ? "No message that waits for you has the decision picked." : STANDIN_LOG_NONE[kind] ?? STANDIN_LOG_NONE[""];
  standinDrawRows(list, shown, none);
  standinMarkRows();
  if (focused && !list.contains(document.activeElement)) standinRowButtons().find((b) => b.dataset.id === focused)?.focus();
  $("#standin-messages-status").textContent = standinMessagesStatus(view, total, matchedTotal, shown.length, filtered, standinState.queueAsking);
  const left = matchedTotal - shown.length;
  more.hidden = left <= 0 && !standinPageLeft(view);
  more.textContent = view === "waiting" ? "Show more" : `Show ${Math.min(left, STANDIN_LOG_PAGE)} more`;
  if (reader) renderStandinReader();
}

/// Kept for the callers that show the log as it changed: Messages shows it.
function renderStandinLog() {
  renderStandinMessages();
}

/// Show more: read the next page once all the rows already read are shown.
async function standinShowMore() {
  const view = standinState.view;
  const shown = standinState.logShown + STANDIN_LOG_PAGE;
  if (standinMessagesMatched().length < shown && standinPageLeft(view)) {
    const more = $("#standin-messages-more");
    if (buttonBusy(more)) return false;
    const restore = markBusy(more, "Loading…");
    try {
      if (!await standinMore(view) || view !== standinState.view) return false;
    } finally {
      restore();
    }
  }
  standinState.logShown = shown;
  renderStandinMessages();
  return true;
}

/// Whether the card is narrow enough that the reading pane takes the list's place.
function standinNarrow() {
  const pane = $("#standin-messages-pane");
  return typeof getComputedStyle === "function" && getComputedStyle(pane).display === "none";
}

/// The ID of the message the address `hash` names (#settings/standin/message/ID, #3801), or null.
function standinMessageIn(hash) {
  const named = /^#?settings\/standin\/message\/([^/]+)$/.exec(hash ?? "")?.[1];
  if (named === undefined) return null;
  try {
    return decodeURIComponent(named);
  } catch {
    return named;
  }
}

/// Whether the address `hash` is the stand-in's section with no message: its own link, or one to
/// a setting in it, such as #settings/standin/standin (#4552).
function standinSectionIn(hash) {
  return /^#settings\/standin(?:\/[^/]+)?$/.test(hash ?? "");
}

/// Puts the message `id` in the page's address, or takes it out (null), while the address is
/// the stand-in's section, so a reload, Back or a copied link opens it again (#3801). Picking a
/// row adds an entry to the browser's history (`push`); what moves on by itself replaces it.
function standinAddress(id, push = false) {
  if (typeof location === "undefined" || typeof history === "undefined") return;
  const section = standinSectionIn(location.hash);
  if (!section && standinMessageIn(location.hash) === null) return;
  standinState.addressed = id;
  // No message to take out: a link to a setting stays as it is.
  if (!id && section) return;
  const hash = id ? `#settings/standin/message/${encodeURIComponent(id)}` : "#settings/standin";
  if (hash !== location.hash) history[push ? "pushState" : "replaceState"](history.state, "", hash);
}

/// Follows the page's address `hash` (#3801), once Settings shows what it names: the message it
/// names shows, read on its own when no row lists it; the stand-in's section without a message
/// closes the one the address named before (the browser's Back), or names the one still shown
/// after another section. What resolves once a message it opens is read.
async function standinFollow(hash) {
  const id = standinMessageIn(hash);
  const before = standinState.addressed;
  standinState.addressed = id;
  // Elsewhere, as the page starts, nothing of the stand-in's section is looked for.
  if (!id && !standinSectionIn(hash)) return;
  const workspace = $("#standin-workspace");
  if (!id) {
    if (!workspace) return;
    if (before) standinClose();
    else if (standinState.selected && workspace.hasAttribute("data-reading")) standinAddress(standinState.selected);
    return;
  }
  if (standinState.selected !== id && !standinListedRow(id)) standinState.linked = { id, entry: null, error: null, reading: null };
  const read = standinSelect(id, $("#standin-messages-pane").contains(document.activeElement));
  workspace.scrollIntoView?.({ block: "nearest" });
  await Promise.all([read, standinState.linked ? standinLinkedRead() : null]);
  // The message read makes the pane taller.
  if (standinState.addressed === id) workspace.scrollIntoView?.({ block: "nearest" });
}

/// Closes the message shown, as the address no longer names it: in a narrow card, the list again.
function standinClose() {
  if (standinNarrow()) {
    standinBack();
    return;
  }
  const row = standinRowButtons().find((b) => b.dataset.id === standinState.selected);
  const focused = $("#standin-reader").contains(document.activeElement);
  standinState.selected = null;
  standinState.linked = null;
  $("#standin-workspace").removeAttribute("data-reading");
  standinMarkRows();
  renderStandinReader();
  if (focused) (row ?? $("#standin-messages")).focus();
}

/// Shows the message `id` in the reading pane, marking its row and naming it in the address. In
/// a narrow card the pane takes the list's place, and (`focus`, as a row pressed gives it) takes
/// focus; Back gives the list back. A message the log's rows hold only in summary is read in
/// full, once (#3182): what resolves once it is.
function standinSelect(id, focus = false) {
  if (standinState.linked?.id !== id) standinState.linked = null;
  standinAddress(id, focus);
  const workspace = $("#standin-workspace");
  if (!workspace.hasAttribute("data-reading")) standinState.listScroll = $("#standin-messages-pane").scrollTop ?? 0;
  workspace.setAttribute("data-reading", "");
  const read = standinReadDetail(id);
  if (standinState.selected !== id) {
    standinState.selected = id;
    standinMarkRows();
    renderStandinReader();
    $("#standin-reader").scrollTop = 0;
  }
  if (focus && standinNarrow()) $("#standin-reader").focus();
  return read ?? undefined;
}

/// Back to messages: the list again, scrolled where it was, the search and the filter as they
/// were, and focus on the row of the message that was shown.
function standinBack() {
  standinAddress(null);
  $("#standin-workspace").removeAttribute("data-reading");
  $("#standin-messages-pane").scrollTop = standinState.listScroll;
  const row = standinRowButtons().find((b) => b.dataset.id === standinState.selected);
  (row ?? $("#standin-messages")).focus();
}

/// Previous message (`step` -1) or Next message (1): the one before or after the message
/// picked in the list, showing more of the list when it is past the rows shown, and reading the
/// log's next page when it is past the rows read (#3182).
async function standinStep(step) {
  let matched = standinMessagesMatched();
  const at = matched.findIndex((entry) => entry.id === standinState.selected);
  const { view, selected } = standinState;
  if (at >= 0 && !matched[at + step] && step > 0 && (await standinMore(view))) {
    if (view !== standinState.view || selected !== standinState.selected) return;
    matched = standinMessagesMatched();
    renderStandinMessages();
  }
  const next = matched[at + step];
  if (at < 0 || !next) return;
  if (at + step >= standinState.logShown) {
    standinState.logShown += STANDIN_LOG_PAGE;
    renderStandinMessages();
  }
  const read = standinSelect(next.id);
  const pressed = $(step < 0 ? "#standin-reader-prev" : "#standin-reader-next");
  if (pressed.disabled && document.activeElement === pressed) $("#standin-reader").focus();
  await read;
}

/// The arrow keys, Home and End move between the list's rows; Enter or Space shows one.
function standinRowsKey(e) {
  const buttons = standinRowButtons();
  const at = buttons.indexOf(document.activeElement);
  if (at < 0) return;
  const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: buttons.length - 1 }[e.key];
  if (to === undefined) return;
  e.preventDefault();
  const button = buttons[Math.max(0, Math.min(to, buttons.length - 1))];
  for (const b of buttons) b.setAttribute("tabindex", b === button ? "0" : "-1");
  button.focus();
}

/// The reading pane: which message it is of the list, Previous and Next, and the message
/// picked, as one card (see [`standinMessageCard`]). A redraw keeps the button or fold that had
/// focus, the field of a reply being written that had it (with its caret), and the pane's
/// scroll while it shows the same message.
function renderStandinReader() {
  const { queue } = standinState;
  const data = standinState.log;
  let id = standinState.selected;
  const waiting = id ? standinWaitingRow(id) : null;
  const row = id ? standinLogged(id) : null;
  // A row the log's pages hold only in summary shows once it is read in full, and one read in
  // full that left the rows read (a search) shows as read until a read says it left the log
  // (#3182).
  const partial = standinPageLeft("all") || standinState.logPath !== standinLogPath("", []);
  // A message the address opened shows as it was read on its own (#3801), or says why it
  // can't, unless a reply to it is still being written.
  const linked = id && standinState.linked?.id === id ? standinState.linked : null;
  const logged = !id ? null : row || waiting ? standinDetail(id)
    : (partial ? standinState.details.get(id)?.entry : null) ?? linked?.entry ?? null;
  const listed = Boolean(row || logged || (id && standinState.detailReads.has(id))
    || (linked && (linked.reading || !standinComposers.has(id))));
  // A message that left the log with a reply to it still being written shows as the reply
  // last knew it, nothing of it sendable, until the reply is discarded.
  const orphan = id && !waiting && !listed && queue && data ? standinComposers.get(id)?.entry ?? null : null;
  if (id && !waiting && !listed && !orphan && queue && data) {
    // The message left the log: nothing is picked.
    standinState.selected = null;
    id = null;
    standinAddress(null);
    standinMarkRows();
  }
  const matched = id ? standinMessagesMatched() : [];
  const at = matched.findIndex((entry) => entry.id === id);
  const view = standinState.view ?? "all";
  // Next message reads the log's next page past the rows read (#3182).
  const more = standinPageLeft(view);
  $("#standin-reader-h").textContent = !id ? "No message picked"
    : at < 0 ? "A message the list doesn't show" : `Message ${at + 1} of ${standinMatchedTotal(view, matched)}`;
  $("#standin-reader-prev").disabled = at <= 0;
  $("#standin-reader-next").disabled = at < 0 || (at >= matched.length - 1 && !more);
  const body = $("#standin-reader-body");
  const reader = $("#standin-reader");
  const active = document.activeElement;
  const kept = body.contains(active) ? STANDIN_READER_FOCUS.find((sel) => active.matches(sel)) : undefined;
  const scroll = body.dataset.id === (id ?? "") ? reader.scrollTop : 0;
  // A reply's form, or an open Remember for later, moves into the card drawn now: moved, a
  // field loses its focus and caret, and Your answer its scroll.
  const composing = body.contains(active) && active.closest?.(".standin-compose, .standin-remember") ? active : null;
  const caret = composing ? standinCaret(composing) : null;
  const typed = body.querySelector(".standin-compose textarea");
  const typedScroll = typed?.scrollTop ?? 0;
  // The queue's entry is the log's with what waiting adds (where an answer goes, the draft).
  const entry = logged ?? orphan;
  const parts = entry ? [standinMessageCard(entry, Boolean(waiting), Boolean(row || (!waiting && logged)), data)]
    : [el("p", { class: "muted small", text: !id ? "Pick a message in the list to read it here." : standinDetailError(id) ?? linked?.error ?? "Loading…" })];
  standinKeepQuestionFocus(body, () => body.replaceChildren(...parts));
  body.dataset.id = id ?? "";
  if (typed?.isConnected) typed.scrollTop = typedScroll;
  if (composing?.isConnected) {
    composing.focus({ preventScroll: true });
    if (caret) {
      try {
        composing.setSelectionRange(...caret);
      } catch {
        // A control without a caret.
      }
    }
  } else if (kept) {
    body.querySelector(kept)?.focus();
  }
  reader.scrollTop = scroll;
}

// What keeps focus in the reading pane when it shows again: its buttons and its folds.
const STANDIN_READER_FOCUS = [...STANDIN_QUEUE_BUTTONS, ".standin-mark-right", ".standin-mark-wrong", ".standin-view-reply",
  ".standin-response", ".standin-questions-answer", ".standin-reasons summary", ".standin-sources summary", ".standin-confidence summary",
  ".standin-diagnostics summary", ".standin-compose-resume", ".standin-compose-drop"];

/// Where the caret of `control` is ([start, end, direction]), or null for one without a caret.
function standinCaret(control) {
  try {
    return typeof control.selectionStart === "number"
      ? [control.selectionStart, control.selectionEnd, control.selectionDirection ?? "none"] : null;
  } catch {
    return null;
  }
}

/// The question `id`'s `.button` in the reading pane, as it shows now.
function standinQueueButton(id, button) {
  return document.querySelector(`#standin-reader .standin-waiting[data-id="${CSS.escape(id)}"] ${button}`);
}

/// The IDs of the messages Messages lists now (of the view, decision and search picked), in
/// order: what an action reads before it changes the queue, for [`standinQueueNext`].
function standinListedIds() {
  return standinMessagesMatched().map((entry) => entry.id);
}

/// Where focus goes once an action on the message `id` is done, `before` the IDs the list had
/// then. While it still waits, it stays, focus on its `prefer` button. Once it no longer waits,
/// the next message that waits shows: the first after it in the list as it was, else the
/// nearest before it, focus on its `prefer` button, else the first it offers. When none waits,
/// or the list didn't show it, it stays, focus on the reading pane, or on Waiting for you's
/// list once it is empty.
function standinQueueNext(before, id, prefer) {
  const card = () => $("#standin-reader .standin-waiting");
  const button = () => {
    const offered = card() ? [...card().querySelectorAll(".standin-message-bar .standin-entry-actions button")] : [];
    return (prefer ? card()?.querySelector(prefer) : null) ?? offered.find((b) => !b.disabled) ?? $("#standin-reader");
  };
  if (standinWaits(id) && standinState.selected === id) return button();
  const at = before.indexOf(id);
  const listed = standinListedIds();
  const waits = (other) => other !== id && standinWaits(other) && listed.includes(other);
  const next = at < 0 ? undefined
    : before.slice(at + 1).find(waits) ?? before.slice(0, at).reverse().find(waits) ?? listed.find(waits);
  if (!next) {
    if (standinState.view !== "waiting" || standinRowButtons().length) return $("#standin-reader");
    // Nothing waits any more: the (empty) list again, in a narrow card too.
    standinAddress(null);
    $("#standin-workspace").removeAttribute("data-reading");
    return $("#standin-messages");
  }
  const index = listed.indexOf(next);
  if (index >= standinState.logShown) {
    standinState.logShown = (Math.floor(index / STANDIN_LOG_PAGE) + 1) * STANDIN_LOG_PAGE;
    renderStandinMessages();
  }
  standinSelect(next);
  return button();
}

/// A taken message's Answer… and Done.
function standinQueueActions(entry, who, asked) {
  const answer = el("button", {
    type: "button", class: "btn small standin-answer",
    "aria-label": `Answer ${who}'s question, asked ${asked}`,
    "aria-expanded": standinComposeOpen(entry.id, "answer"),
    text: "Answer…",
  });
  answer.addEventListener("click", () => standinCompose(entry, "answer"));
  const done = el("button", {
    type: "button", class: "btn small standin-done",
    "aria-label": `Done: ${who}'s question, asked ${asked}`,
    text: "Done",
  });
  done.addEventListener("click", () => standinDone(entry, done));
  return [answer, done];
}

// ---------- grading what it would have answered where it practices (#1845) ----------

// A grade in words.
const STANDIN_GRADES = { good: "good", "small-edits": "small edits", wrong: "wrong" };

// The control each field the server names in a grade's error belongs to.
const STANDIN_GRADE_FIELDS = {
  grade: "standin-grade-grade",
  text: "standin-grade-text",
  note: "standin-grade-note",
  topic: "standin-grade-topic",
};

// The question the grade dialog grades, the Grade… button that opened it, and where focus
// goes once the dialog closes after grading.
const standinGrading = { entry: null, opener: null, after: null };

/// Whether `entry` is an answer the stand-in would have given where it practices, waiting
/// for the owner's grade. A row's summary says so in `to_grade` (#3182).
function standinToGrade(entry) {
  if (typeof entry.to_grade === "boolean") return entry.to_grade;
  return Boolean(entry.practice) && !entry.practice.graded;
}

/// The owner's grade on an answer the stand-in would have given where it practices, in
/// words: the grade and when, the answer as edited, the note and the topic it was saved to.
function standinGradedWords(graded) {
  const notes = [`Graded ${STANDIN_GRADES[graded.grade] ?? graded.grade} by you ${stamp(graded.at * 1000)}`];
  if (graded.answer) notes.push(`as you edited it: ${graded.answer}`);
  if (graded.note) notes.push(`your note: ${graded.note}`);
  if (graded.saved) notes.push(`saved to the topic ${graded.saved.topic} as an FAQ entry`);
  return notes.join("; ");
}

/// What the stand-in would have answered to `entry` where it practices, posting nothing:
/// the answer, from its topic, with its sources and who it would name for the rest.
function standinPractice(entry) {
  const practice = entry.practice;
  const sources = practice.sources ?? [];
  return el("div", { class: "standin-draft standin-practice small" },
    el("p", {},
      el("span", { class: "badge neutral", text: "Would have answered" }),
      el("span", { class: "muted" }, ...wholeWords(` It practices there, so it posted nothing. From the topic ${practice.topic}:`))),
    el("p", { class: "standin-reply", text: practice.answer }),
    sources.length ? el("ul", { class: "plain-list" }, ...sources.map(standinSource)) : null,
    practice.ask_for_rest ? el("p", { class: "muted", text: `For the rest of the question, it would name ${practice.ask_for_rest}.` }) : null);
}

/// The Grade… of an answer the stand-in would have given where it practices.
function standinPracticeActions(entry, who, asked) {
  const grade = el("button", {
    type: "button", class: "btn small standin-grade",
    "aria-label": `Grade the stand-in's answer to ${who}'s question, asked ${asked}`,
    text: "Grade…",
  });
  grade.addEventListener("click", () => openStandinGrade(entry, grade));
  return [grade];
}

/// Opens the grade dialog for `entry`, from `opener`: the question quoted, the answer the
/// stand-in would have given, no grade picked, and the topics to save to, its own first.
function openStandinGrade(entry, opener) {
  prepareDialog("#standin-grade-dialog");
  standinGrading.entry = entry;
  standinGrading.opener = opener;
  standinGrading.after = null;
  const practice = entry.practice;
  standinClearErrors($("#standin-grade-form"));
  $("#standin-grade-error").textContent = "";
  $("#standin-grade-h").textContent = `Grade the answer to ${entry.asker.name || entry.asker.id}`;
  $("#standin-grade-asked").textContent = `${standinAsker(entry)} asked ${stamp(entry.at_ms)} in ${standinPlace(entry)}:`;
  $("#standin-grade-question").textContent = standinQuestion(entry);
  $("#standin-grade-from").textContent = `The stand-in would have answered, from the topic ${practice.topic}:`;
  $("#standin-grade-answer").textContent = practice.answer;
  standinCheck("standin-grade", null);
  $("#standin-grade-text").value = practice.answer;
  $("#standin-grade-note").value = "";
  const topics = (standinState.info?.topics ?? []).map((t) => t.name);
  const save = $("#standin-grade-save");
  save.checked = false;
  save.disabled = !topics.length;
  $("#standin-grade-save-hint").textContent = topics.length
    ? "Adds the question and the answer, as you edited it, to the topic's knowledge as an FAQ entry, so the stand-in answers from it next time."
    : "The stand-in has no topics yet: add one in Set up…, under Topics, to save answers to it.";
  $("#standin-grade-topic").replaceChildren(...topics.map((name) => el("option", { value: name, text: name })));
  const first = topics.includes(practice.topic) ? practice.topic : topics[0];
  if (first) $("#standin-grade-topic").value = first;
  standinGradeShow();
  $("#standin-grade-dialog").showModal();
  document.querySelector('input[name="standin-grade"]').focus();
}

/// Shows the fields the grade picked takes: the answer to edit with small edits, the note with
/// wrong, and Save to topic but with wrong, its topic once ticked.
function standinGradeShow() {
  const grade = standinChecked("standin-grade");
  $("#standin-grade-text-field").hidden = grade !== "small-edits";
  $("#standin-grade-note-field").hidden = grade !== "wrong";
  $("#standin-grade-save-field").hidden = grade === "wrong";
  $("#standin-grade-topic-field").hidden = grade === "wrong" || !$("#standin-grade-save").checked;
}

/// Saves the grade picked, with what it takes: the answer as edited (small edits), the note
/// (wrong), and the topic to save it to, when ticked. Errors show by the field the server
/// names, keeping what was typed. The question leaves the queue, and focus goes to the next.
async function standinGrade() {
  const entry = standinGrading.entry;
  if (!entry) return;
  const form = $("#standin-grade-form");
  standinClearErrors(form);
  $("#standin-grade-error").textContent = "";
  const grade = standinChecked("standin-grade");
  const body = {};
  if (grade) body.grade = grade;
  if (grade === "small-edits") body.text = $("#standin-grade-text").value;
  if (grade === "wrong") body.note = $("#standin-grade-note").value;
  else if ($("#standin-grade-save").checked) body.topic = $("#standin-grade-topic").value;
  const before = standinListedIds();
  let answer;
  try {
    answer = await standinBusy($("#standin-grade-submit"), "Saving…", () =>
      api(`/api/standin/queue/${encodeURIComponent(entry.id)}/grade`, { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(form, err, "#standin-grade-error", STANDIN_GRADE_FIELDS);
    return;
  }
  standinQueueAfter(answer.queue);
  standinLogReplace(answer.graded);
  renderStandinQueue();
  standinGrading.after = standinQueueNext(before, entry.id);
  $("#standin-grade-dialog").close();
  const saved = body.topic ? ` and saved it to the topic ${body.topic}` : "";
  toast(`Graded the answer to ${entry.asker.name || entry.asker.id}'s question ${STANDIN_GRADES[grade]}${saved}`);
}

// The reactions the stand-in may pick (src/standin/reactions.rs), by their IDs: the emoji and
// what each means. The set is fixed and has no negative reaction.
const STANDIN_EMOJI = {
  eyes: ["👀", "seen and looking"],
  "thumbs-up": ["👍", "acknowledged"],
  "check-mark": ["✅", "answered or done"],
  "folded-hands": ["🙏", "thanks"],
  "party-popper": ["🎉", "congratulations"],
};

/// A reaction the stand-in may pick, by its ID: the emoji and what it means.
function standinEmoji(id) {
  const [emoji, means] = STANDIN_EMOJI[id] ?? [id, id];
  return { emoji, means };
}

/// The reaction the stand-in picked for a question that mentions you, in words: the emoji and
/// what it means, what became of it, why it fits and when you dismissed it.
function standinReactionWords(reaction) {
  const { emoji, means } = standinEmoji(reaction.emoji);
  const reacted = reaction.reacted ?? {};
  const what = reacted.state === "added" ? `added ${stamp(reacted.at * 1000)}`
    : reacted.state === "not-added" ? `suggested to you, not added: ${reacted.why}` : "suggested to you";
  const dismissed = reaction.dismissed ? `; you dismissed it ${stamp(reaction.dismissed * 1000)}` : "";
  return `${emoji} (${means}), ${what}; it fits as ${reaction.why}${dismissed}.`;
}

// The paged queue has a separate list of suggested reactions. Read it only on its jump,
// then follow its collection events while the card shows.
async function standinReadReactions(more = false) {
  if (!readWhenShown("standin-reactions", standinCard(), standinReadReactions, true)) return;
  const path = `${STANDIN_QUEUE}&list=reactions`;
  const error = $("#standin-reactions-error");
  const page = standinState.reactionPage;
  try {
    let answer;
    if (more) {
      if (!page?.next) return;
      const next = await keptPage(path, `${path}&cursor=${encodeURIComponent(page.next)}`);
      if (page !== standinState.reactionPage) return;
      answer = keptAppend(path, "reactions", next.items, standinOldestFirst);
      standinState.reactionPage = next;
    } else {
      answer = await readKept(path, {
        list: "reactions", order: standinOldestFirst, reread: standinReadReactions,
        whole: (first) => {
          standinState.reactionPage = first;
          return first;
        },
      });
    }
    standinState.reactions = answer.reactions;
    error.textContent = "";
    renderStandinReactions();
  } catch (err) {
    error.textContent = `Couldn't read suggested reactions: ${err.message}`;
  }
}

/// The reactions the stand-in suggested for questions that mention you, under Waiting for
/// you until you dismiss them: who asked, when and where, the question, and the reaction with
/// what it means and why it fits, or why it wasn't added. Nothing shows while none waits.
function renderStandinReactions() {
  const suggested = standinState.reactions ?? [];
  const list = $("#standin-reactions");
  const more = Boolean(standinState.reactionPage?.next);
  $("#standin-reactions-more").hidden = !more;
  $("#standin-reactions-h").hidden = !suggested.length && !more;
  list.hidden = !suggested.length && !more;
  const jump = $("#standin-jump-reactions");
  jump.hidden = list.hidden;
  jump.textContent = `Suggested reactions (${more ? standinState.reactionPage.total : suggested.length})`;
  standinKeepQuestionFocus(list, () => list.replaceChildren(...suggested.map((row) => {
    const entry = standinSummary(row) ? standinDetail(row.id) : row;
    if (!entry?.reaction?.emoji) {
      const open = el("button", { type: "button", class: "btn small standin-reaction-open", text: "Show message" });
      open.addEventListener("click", async () => {
        await standinBusy(open, "Loading…", () => standinReadDetail(row.id));
        $("#standin-reactions-error").textContent = standinDetailError(row.id) ?? "";
        const focus = document.activeElement === open;
        renderStandinReactions();
        if (focus) list.querySelector(`[data-id="${CSS.escape(row.id)}"] button`)?.focus();
      });
      return el("li", { class: "standin-entry", "data-id": row.id },
        el("p", { text: `${standinAsker(row)} · ${row.reaction.emoji_shown}: ${row.preview}` }), open);
    }
    const asked = stamp(entry.at_ms);
    const who = entry.asker.name || entry.asker.id;
    const { emoji, means } = standinEmoji(entry.reaction.emoji);
    const reacted = entry.reaction.reacted ?? {};
    const dismiss = el("button", {
      type: "button", class: "btn small standin-reaction-dismiss",
      "aria-label": `Dismiss the reaction suggested for ${who}'s question, asked ${asked}`,
      text: "Dismiss",
    });
    dismiss.addEventListener("click", () => standinDismissReaction(entry, dismiss));
    return el("li", { class: "standin-entry", "data-id": entry.id },
      el("div", { class: "standin-entry-head", text: standinAsker(entry) }),
      el("p", { class: "muted small", text: `Asked ${asked} in ${standinPlace(entry)}` }),
      standinQuestionShown(entry, "reactions"),
      el("p", { class: "standin-reaction", text: `Suggested reaction: ${emoji} (${means}): ${entry.reaction.why}.` }),
      reacted.state === "not-added" ? el("p", { class: "muted small", text: `Not added: ${reacted.why}.` }) : null,
      el("div", { class: "standin-entry-actions" }, dismiss));
  })));
}

/// Dismisses the reaction suggested for `entry`: it leaves the suggestions and stays in the
/// log. Focus goes to the next suggestion's Dismiss, or to Messages' list once none is left.
async function standinDismissReaction(entry, button) {
  $("#standin-reactions-error").textContent = "";
  const at = [...document.querySelectorAll("#standin-reactions .standin-reaction-dismiss")].indexOf(button);
  let answer;
  try {
    answer = await standinBusy(button, "Dismissing…", () =>
      api(`/api/standin/log/${encodeURIComponent(entry.id)}/reaction/dismiss`, { method: "POST" }));
  } catch (err) {
    $("#standin-reactions-error").textContent = err.message;
    button.focus();
    return;
  }
  standinState.reactions = answer.reactions;
  standinState.reactionPage = null;
  standinLogReplace(answer.dismissed);
  renderStandinReactions();
  renderStandinMessages();
  const left = [...document.querySelectorAll("#standin-reactions .standin-reaction-dismiss")];
  (left[Math.min(at, left.length - 1)] ?? $("#standin-messages")).focus();
  toast(`Dismissed the reaction suggested for ${entry.asker.name || entry.asker.id}'s question`);
}

// The tags a written reply may hold (src/standin/teams_html.rs) but links, which the page
// builds it with.
const STANDIN_REPLY_TAGS = new Set(["p", "br", "ul", "ol", "li", "b", "i", "code"]);

/// The text of a written reply's `nodes`.
function standinNodeText(nodes) {
  return (nodes ?? []).map((node) => (node.text !== undefined ? node.text : standinNodeText(node.children))).join("");
}

/// A written reply's `nodes` (its `writing.parts`, as the server's sanitizer kept them) as
/// the page's own elements, as Teams shows the reply: text, the tags it may hold, and links
/// only over http or https, opening with no referrer. Anything else shows as its text.
function standinReplyNodes(nodes) {
  return (nodes ?? []).map((node) => {
    if (node.text !== undefined) return document.createTextNode(node.text);
    const children = standinReplyNodes(node.children);
    const href = node.href ?? "";
    if (node.tag === "a" && /^https?:[/][/]/i.test(href)) {
      const link = externalLink(href, null, standinNodeText(node.children) || href,
        { rel: "noopener noreferrer", referrerpolicy: "no-referrer" });
      link.append(...children);
      return link;
    }
    return el(STANDIN_REPLY_TAGS.has(node.tag) ? node.tag : "span", {}, ...children);
  });
}

/// The reply `item` (a trial or a log entry) holds, as it posts: the written reply as Teams
/// shows it, where the writing step wrote it; else the template reply, in plain text.
function standinReplyShown(item) {
  const parts = item.writing?.parts;
  if (parts?.length) return el("div", { class: "standin-reply standin-written" }, ...standinReplyNodes(parts));
  return el("p", { class: "standin-reply" }, ...wholeWords(item.reply));
}

/// What the writing step did with a reply, in words: the tone the model wrote it in, or why
/// the template reply went instead. Nothing for a reply logged before it wrote replies.
function standinWriting(writing) {
  if (!writing?.shown) return null;
  return el("p", { class: "muted small standin-writing" }, ...wholeWords(`Written: ${writing.shown}.`));
}

/// Whether the stand-in's draft of an answer to `entry` waits for the owner: neither sent
/// nor discarded. A row's summary, without the draft, says so in `held` (#3182).
function standinHeld(entry) {
  const draft = entry.draft;
  if (!draft && typeof entry.held === "boolean") return entry.held;
  return Boolean(draft) && draft.sent?.result !== "posted" && !draft.discarded;
}

/// Why the stand-in held `draft` for the owner when the Rule of Two held it, rather than its
/// score: its `held_by`, as the log keeps it (#2709), with the reason rule_of_two, the topic and
/// the MCP servers whose tools the topic offers (`tools`). "Held: Rule of Two", then its topic and
/// those tools; nothing otherwise.
function standinHeldWhy(draft) {
  const held = draft.held_by;
  if (held?.reason !== "rule_of_two") return null;
  const tools = held.tools?.length ? `the MCP tools of ${standinJoin(held.tools)}` : "MCP tools";
  return el("div", { class: "standin-held-why" },
    el("span", { class: "badge warn", text: "Held: Rule of Two" }),
    el("p", { class: "muted" }, ...wholeWords(`Its topic ${held.topic} reads systems live through ${tools}, and it would have posted to someone else's question in a live place: so it waits for you to send, and the asker got the take-a-message reply.`)));
}

// The kinds of response a draft may suggest (#3044), by the name the API gives: in words, and
// whether the kind comes with answer text to send.
const STANDIN_KINDS = {
  answer: { shown: "Answer in writing", text: true },
  confirm: { shown: "Confirm in writing", text: true },
  ack: { shown: "Acknowledge briefly", text: true },
  react: { shown: "React with an emoji instead of replying", text: false },
  fyi: { shown: "Nothing needed: it's for your information", text: false },
  owner: { shown: "Only you can decide", text: false },
};

/// The kind of response `drafted` (a draft, held or asked for) suggests: `{kind, why, emoji}`,
/// the emoji only for a reaction. Null for a draft that names no kind, or one this page doesn't
/// know.
function standinKindOf(drafted) {
  const kind = drafted?.kind;
  if (typeof kind !== "string" || !Object.prototype.hasOwnProperty.call(STANDIN_KINDS, kind)) return null;
  return { kind, why: drafted.why ?? "", emoji: kind === "react" ? drafted.emoji ?? null : null };
}

/// The text `drafted` gives to send (`answer`, or `text` as older drafts give it): none for a
/// kind that sends no text, whatever the model put there, so advice about replying never
/// reaches Your answer (#3044).
function standinDraftedText(drafted) {
  const kind = standinKindOf(drafted);
  if (kind && !STANDIN_KINDS[kind.kind].text) return "";
  const text = typeof drafted?.answer === "string" ? drafted.answer : drafted?.text;
  return typeof text === "string" ? text : "";
}

/// The suggestion `kind` in words: "Suggested: …", with a reaction's emoji and what it means.
function standinKindWords(kind) {
  const emoji = kind.emoji ? standinEmoji(kind.emoji) : null;
  const means = emoji && emoji.means !== emoji.emoji ? ` (${emoji.means})` : "";
  return `Suggested: ${STANDIN_KINDS[kind.kind].shown}${emoji ? `: ${emoji.emoji}${means}` : ""}.`;
}

/// The stand-in's draft answer to `entry`, as the stand-in wrote it or the owner edited it,
/// with its formatting where the draft keeps it as Teams HTML (`html`, #2825), drawn inert as a
/// question is; with its topic and sources, and whether it was edited, sent or discarded. A
/// draft that suggests a kind of response (#3044) says so first, with why, and shows text only
/// for a kind that sends it.
function standinDraft(entry) {
  const draft = entry.draft;
  if (!draft) return null;
  const notes = [];
  if (draft.edited) notes.push(`Edited by you ${stamp(draft.edited * 1000)}`);
  if (draft.sent?.result === "posted") notes.push(`Sent ${stamp(draft.sent.at * 1000)}`);
  if (draft.sent?.result === "failed") notes.push(`Not sent ${stamp(draft.sent.at * 1000)}: ${draft.sent.error}`);
  if (draft.discarded) notes.push(`Discarded by you ${stamp(draft.discarded * 1000)}: the message stays taken`);
  const sources = draft.sources ?? [];
  const kind = standinKindOf(draft);
  const text = !kind || STANDIN_KINDS[kind.kind].text;
  return el("div", { class: "standin-draft small" },
    standinHeldWhy(draft),
    kind ? el("p", { class: "standin-draft-kind" },
      el("strong", { text: standinKindWords(kind) }),
      kind.why ? el("span", { class: "muted", text: ` ${standinSentence(kind.why)}` }) : null) : null,
    text ? el("p", { class: "muted", text: `The stand-in's draft answer, from the topic ${draft.topic}:` }) : null,
    !text ? null : draft.html
      ? standinFormatted("div", { class: "standin-reply standin-written" }, draft.html)
      : el("p", { class: "standin-reply", text: standinDraftedText(draft) }),
    sources.length ? el("ul", { class: "plain-list" }, ...sources.map(standinSource)) : null,
    notes.length ? el("p", { class: "muted", text: `${notes.join(". ")}.` }) : null);
}

/// Where Send posts the draft of `entry`, or why it can't, as one sentence.
function standinDraftSendTo(entry) {
  if (!standinSendable(entry)) return standinSendTo(entry);
  return `Send posts it in ${entry.send_to.shown}, with the stand-in's label and a note that you reviewed it.`;
}

/// A held draft's Send (disabled where it can't be sent, and while a reply to it is being
/// written, even hidden, which sends with its own button), Edit…, Answer… and Discard. A draft
/// whose suggested kind sends no text (#3044) has no Send: Answer… offers that kind's action,
/// and Draft a reply anyway.
function standinDraftActions(entry, who, asked) {
  const about = `the stand-in's answer to ${who}'s question, asked ${asked}`;
  const sends = Boolean(standinDraftedText(entry.draft));
  const send = el("button", {
    type: "button", class: "btn small standin-draft-send", "data-icon": "send",
    "aria-label": `Send ${about}`, disabled: !standinSendable(entry) || standinComposers.has(entry.id), text: "Send",
  });
  send.addEventListener("click", () => standinDraftSend(entry, send));
  const edit = el("button", {
    type: "button", class: "btn small standin-draft-edit", "data-icon": "edit",
    "aria-label": `Edit ${about}`, "aria-expanded": standinComposeOpen(entry.id, "edit"), text: "Edit…",
  });
  edit.addEventListener("click", () => standinCompose(entry, "edit"));
  // Answer… opens a reply with the held draft in it, to redraft it with the model.
  const answer = el("button", {
    type: "button", class: "btn small standin-answer",
    "aria-label": `Answer ${who}'s question, asked ${asked}`,
    "aria-expanded": standinComposeOpen(entry.id, "answer"),
    text: "Answer…",
  });
  answer.addEventListener("click", () => standinCompose(entry, "answer"));
  const discard = el("button", {
    type: "button", class: "btn small danger standin-draft-discard", "data-icon": "trash",
    "aria-label": `Discard ${about}`, text: "Discard",
  });
  discard.addEventListener("click", () => standinDraftDiscard(entry, discard));
  return [sends ? send : null, edit, answer, discard].filter(Boolean);
}

/// What the digest covers, in words.
const STANDIN_DIGEST_PERIOD = {
  away: "You are away: your time away so far",
  last: "Your last time away",
  since: "The time asked for",
};

/// A question in the digest: who asked and when, its gist, and for an answer the topic, the
/// sources, its confidence score (folded) and your mark on it, with Right and Wrong to mark
/// it where `marking`; for a taken message, whether its draft answer waits for you.
function standinDigestItem(item, note, marking = false) {
  const meta = [`Asked ${stamp(item.at)}`];
  if (item.topic) meta.push(`topic ${item.topic}`);
  if (item.dry_run) meta.push("not posted: a dry run");
  if (item.practice) meta.push("not posted: it practices there");
  const sources = item.sources ?? [];
  return el("li", { class: "standin-entry", "data-id": item.id },
    el("div", { class: "standin-entry-head", text: standinAsker(item) }),
    el("p", { class: "muted small", text: meta.join(" · ") }),
    el("p", { text: item.gist }),
    sources.length ? el("ul", { class: "plain-list small" }, ...sources.map(standinSource)) : null,
    item.confidence ? standinScoreDetails(`digest ${item.id}`, item.confidence, null) : null,
    marking && !item.practice ? standinMarkActions("digest", item, item.mark) : null,
    !marking && item.mark ? el("p", { class: "muted small", text: `You marked it ${item.mark}.` }) : null,
    item.draft_held ? el("p", { class: "muted small", text: "The stand-in's draft answer waits for you under Waiting for you." }) : null,
    note ? el("p", { class: "muted small", text: note }) : null);
}

/// A part of the digest: its title and its list, or nothing when the list is empty.
function standinDigestList(title, items) {
  if (!items.length) return [];
  return [el("h4", { text: title }), el("ul", { class: "list standin-entries", role: "list" }, ...items)];
}

/// Where digests go and the last one, as the server says it.
function standinDigestDelivery(data) {
  const last = data.last;
  if (!last) return null;
  const kind = last.kind === "daily" ? "The last daily digest" : "The last digest, when you were back,";
  const where = {
    mail: "went by mail to your own address",
    teams: "went to your Teams chat, with only the counts",
    "web-only": "is here only: no sign-off notices are set to send it",
    failed: `couldn't be sent (${last.why}), and isn't sent again`,
  }[last.delivery] ?? last.delivery;
  return el("p", { class: "muted small", text: `${kind} from ${stamp(last.from)} to ${stamp(last.to)} ${where}.` });
}

// A place's status now as the digest's section shows it, by its badge's class.
const STANDIN_DIGEST_STATUS = { practice: "badge neutral", live: "badge ok", paused: "badge warn" };

/// A place's section of the digest (`place`, as /api/standin/digest gives it): the place, its
/// status now (practice, live or paused; none for everywhere else), and the questions asked
/// there, answered (with the share answered), taken as messages, stayed quiet and skipped.
function standinDigestPlace(place) {
  const c = place.counts;
  const clarified = c.clarified
    ? `, ${c.clarified} ${c.clarified === 1 ? "clarifying question" : "clarifying questions"} asked` : "";
  const counts = c.asked
    ? `${c.asked} ${c.asked === 1 ? "question" : "questions"}: ${c.answered} answered (${place.share}%), ${c.taken} ${c.taken === 1 ? "message" : "messages"} taken, ${c.quiet} stayed quiet, ${c.skipped} skipped${clarified}.`
    : "No questions.";
  return el("li", { class: "standin-entry standin-digest-place" },
    el("div", { class: "standin-entry-head" },
      el("span", {}, ...wholeWords(standinCap(place.name))),
      place.status ? el("span", {
        class: STANDIN_DIGEST_STATUS[place.status] ?? "badge neutral",
        text: STANDIN_PLACE_STATUS[place.status] ?? place.status,
      }) : null),
    el("p", { class: "small", text: counts }));
}

/// The topic a knowledge gap's Add a source… and Answer and save as FAQ… start from: the one
/// most of its questions were routed to while the stand-in has it, else its first topic; none
/// without topics.
function standinGapTopic(gap) {
  const names = (standinState.info?.topics ?? []).map((t) => t.name);
  return names.includes(gap.topic) ? gap.topic : names[0] ?? null;
}

/// The knowledge gaps of the digest: for each subject, how many questions had no source, the
/// topic they were routed to, each question with whether it still waits, then Add a source…
/// and Answer and save as FAQ… (off while none of them waits, or the stand-in has no topics).
function standinDigestGaps(gaps) {
  if (!gaps.length) return [];
  const topics = standinState.info?.topics ?? [];
  const items = gaps.map((gap, index) => {
    const id = `standin-gap-${index}`;
    const target = standinGapTopic(gap);
    const waits = gap.waiting.length;
    const hint = [];
    hint.push(target ? `Add a source… opens the sources of the topic ${target}.`
      : "The stand-in has no topics yet: Add a source… opens Topics to add one first.");
    if (!waits) hint.push("None of these questions waits for you now.");
    else if (target) hint.push(`Answer and save as FAQ… saves one answer to a topic and marks the ${waits === 1 ? "question that waits" : `${waits} questions that wait`} done, sending nothing to the askers.`);
    const source = el("button", {
      type: "button", class: "btn small standin-gap-source", id: `${id}-source`, "data-icon": "add",
      "aria-describedby": `${id}-hint`, text: "Add a source…",
    });
    source.addEventListener("click", () => standinGapSource(gap, source));
    const answer = el("button", {
      type: "button", class: "btn small standin-gap-answer", id: `${id}-answer`, "data-icon": "book",
      "aria-describedby": `${id}-hint`, disabled: !waits || !topics.length, text: "Answer and save as FAQ…",
    });
    answer.addEventListener("click", () => openStandinGapAnswer(gap, answer));
    return el("li", { class: "standin-entry standin-digest-gap", "data-subject": gap.subject },
      el("div", { class: "standin-entry-head" }, ...wholeWords(standinCap(gap.shown))),
      gap.topic ? el("p", { class: "muted small" }, ...wholeWords(`Routed to the topic ${gap.topic}`)) : null,
      el("ul", { class: "plain-list small standin-gap-questions" }, ...gap.questions.map((q) =>
        el("li", { "data-id": q.id },
          el("span", { class: "muted", text: `${standinAsker(q)}, ${stamp(q.at)}: ` }), q.gist,
          el("span", { class: "muted", text: q.waiting ? " (waits for you)" : " (no longer waits)" })))),
      el("p", { class: "muted small", id: `${id}-hint` }, ...wholeWords(hint.join(" "))),
      el("div", { class: "standin-entry-actions" }, source, answer));
  });
  return [
    el("h4", { text: "Knowledge gaps: messages taken because no source covered them" }),
    el("ul", { class: "list standin-entries standin-digest-gaps", role: "list" }, ...items),
  ];
}

/// A knowledge gap's Add a source…: opens Set up… on Topics, changing the topic `gap` was
/// routed to (else the first), with A Microsoft 365 search picked and its subject as the
/// search's words, focus on them to change before Add search; at the most sources a topic has,
/// focus on the topic. Without topics, focus on the form that adds one. Closing it gives focus
/// back to `button`.
async function standinGapSource(gap, button) {
  await openStandin("topics", button.id);
  if (!$("#standin-dialog").open) return;
  const target = standinGapTopic(gap);
  if (!target) {
    $("#standin-topic-name").focus();
    return;
  }
  standinEditTopic(target);
  standinCheck("standin-source-kind", "search");
  standinShowSourceKind();
  standinState.sourceQueryFilled = gap.subject;
  $("#standin-source-query").value = gap.subject;
  ($("#standin-source-add").disabled ? $("#standin-topic-about") : $("#standin-source-query")).focus();
}

async function standinReadDigest() {
  const summary = standinState.digest;
  if (standinState.digestRead === summary || standinState.digestDetail) return;
  standinState.digestRead = summary;
  $("#standin-digest-error").textContent = "";
  renderStandinDigest();
  try {
    const detail = await api("/api/standin/digest");
    if (standinState.digest !== summary) return;
    standinState.digestDetail = detail;
  } catch (err) {
    if (standinState.digest !== summary) return;
    standinState.digestOpen = false;
    $("#standin-digest-error").textContent = `Couldn't read the stand-in's digest: ${err.message}`;
  } finally {
    if (standinState.digestRead === summary) {
      standinState.digestRead = null;
      renderStandinDigest();
    }
  }
}

function standinToggleDigest() {
  if (standinState.digestRead === standinState.digest) return;
  standinState.digestOpen = !standinState.digestOpen;
  if (standinState.digestOpen && !standinState.digestDetail) return standinReadDigest();
  renderStandinDigest();
}

/// The digest of the owner's time away: counts by decision, how it did in each place, what
/// was answered, the messages that still wait, the knowledge gaps, failed posts, the times the
/// agent wasn't running and the days the stand-in's Work IQ budget was spent. Where it goes
/// shows below it.
function renderStandinDigest() {
  const data = standinState.digestOpen && standinState.digestDetail ? standinState.digestDetail : standinState.digest;
  if (!data) return;
  const focused = document.activeElement?.id === "standin-digest-toggle";
  const digest = data.digest;
  const parts = [];
  if (!digest) {
    parts.push(el("p", { class: "muted small", text: "No time away yet. Once the stand-in is on and you are away, this shows what it did while you were away." }));
  } else {
    const c = digest.counts;
    const clarified = c.clarified ?? 0;
    const waiting = digest.waiting_count ?? digest.waiting.length;
    const total = c.answered + c.taken + c.skipped + clarified;
    const asked = clarified ? `, ${clarified} ${clarified === 1 ? "clarifying question" : "clarifying questions"} asked` : "";
    parts.push(el("p", { class: "muted small", text: `${STANDIN_DIGEST_PERIOD[data.period] ?? ""}, from ${stamp(digest.from)} to ${stamp(digest.to)}.` }));
    parts.push(el("p", {
      text: total
        ? `${total} ${total === 1 ? "question" : "questions"}: ${c.answered} answered, ${c.taken} ${c.taken === 1 ? "message" : "messages"} taken, ${c.skipped} skipped${asked}. ${waiting} still ${waiting === 1 ? "waits" : "wait"} for you.`
        : "No questions.",
    }));
    if (standinState.digest.summary) {
      const busy = standinState.digestRead === standinState.digest;
      const toggle = el("button", {
        id: "standin-digest-toggle", type: "button", class: "btn small",
        "aria-expanded": String(standinState.digestOpen), "aria-disabled": String(busy),
        text: busy ? "Loading…" : standinState.digestOpen ? "Hide details" : "Show details",
      });
      toggle.addEventListener("click", standinToggleDigest);
      parts.push(toggle);
    }
    if (!data.summary) standinDigestDetails(digest, parts);
  }
  const goes = data.notices?.to === "mail"
    ? `When you are back, it goes by mail to ${data.notices.address ?? "your own address"}, in full`
    : data.notices?.to === "teams"
      ? "When you are back, it goes to your Teams chat, with only the counts"
      : "It shows here only: set sign-off notices (proofkin workiq notices mail|teams) to also get it by mail or in Teams";
  const daily = standinState.info?.digest?.daily ?? data.daily;
  parts.push(el("p", { class: "muted small", text: `${goes}${data.notices && daily ? ", and each morning while you are away" : ""}.` }));
  parts.push(standinDigestDelivery(data));
  $("#standin-digest").replaceChildren(...parts.filter(Boolean));
  if (focused) $("#standin-digest-toggle")?.focus();
}

function standinDigestDetails(digest, parts) {
  parts.push(...standinDigestList("By place", (digest.places ?? []).map(standinDigestPlace)));
  parts.push(...standinDigestList("Answered", digest.answered.map((item) => standinDigestItem(item, null, true))));
  parts.push(...standinDigestList("Taken messages that still wait for you", digest.waiting.map((item) => standinDigestItem(item))));
  parts.push(...standinDigestGaps(digest.gaps ?? []));
  parts.push(...standinDigestList("Replies whose post failed (never retried)", digest.failed.map((item) =>
    standinDigestItem(item, `Failed ${stamp(item.failed_at)}: ${item.error}`))));
  parts.push(...standinDigestList("Reactions to questions that mention you", (digest.reactions ?? []).map((item) =>
    standinDigestItem(item, `Reaction: ${standinReactionWords(item.reaction)}`))));
  const stops = digest.not_running.map((gap) => el("li", { text: `${stamp(gap.from)} to ${stamp(gap.to)}` }));
  if (digest.not_running_since) stops.push(el("li", { text: `Since ${stamp(digest.not_running_since)}: no poll has come since` }));
  parts.push(...standinDigestList("The agent wasn't running when polls were due (its machine off or asleep), so nothing was answered", stops));
  parts.push(...standinDigestList("The stand-in's daily Work IQ budget was spent, so polling paused until midnight",
    digest.budget_spent.map((at) => el("li", { text: stamp(at) }))));
}

/// A source of an answer: its title, a link only to an http or https address (opening with
/// no referrer), and the section of the topic's knowledge it comes from.
function standinSource(source) {
  const title = source.title || source.link || source.section || "";
  const link = source.link ?? "";
  const safe = /^https?:[/][/]/i.test(link);
  return el("li", {},
    safe ? externalLink(link, title, title, { rel: "noopener noreferrer", referrerpolicy: "no-referrer" }) : title,
    link && !safe && link !== title ? el("span", { class: "muted", text: ` (${link})` }) : null,
    source.section && source.section !== title ? el("span", { class: "muted", text: ` · ${source.section}` }) : null);
}

/// The answers the owner wrote to `entry` from the queue, oldest first: each as written, when,
/// whether it was sent to the asker and the topic it was saved to. None when there are none.
function standinAnswers(entry) {
  const answers = entry.answers ?? [];
  if (!answers.length) return null;
  return el("div", { class: "standin-answers small" },
    el("p", { class: "muted", text: answers.length > 1 ? "Your answers:" : "Your answer:" }),
    ...answers.flatMap((answer) => {
      const notes = [`Written ${stamp(answer.at_ms)}`];
      if (answer.sent?.result === "posted") notes.push(`sent to the asker ${stamp(answer.sent.at * 1000)}`);
      if (answer.sent?.result === "failed") notes.push(`not sent ${stamp(answer.sent.at * 1000)}: ${answer.sent.error}`);
      if (answer.saved) notes.push(`saved to the topic ${answer.saved.topic} as an FAQ entry`);
      return [
        el("p", { class: "standin-reply", text: answer.text }),
        el("p", { class: "muted", text: `${notes.join(", ")}.` }),
      ];
    }));
}

/// Marks the taken message `entry` done: it leaves the queue (and the count), and the log
/// says when. In Waiting for you, the next question shows and focus goes to its Done button,
/// or to the list once nothing waits.
async function standinDone(entry, button) {
  $("#standin-queue-error").textContent = "";
  const before = standinListedIds();
  let answer;
  try {
    const done = () => api(`/api/standin/queue/${encodeURIComponent(entry.id)}/done`, { method: "POST" });
    const reply = standinComposers.get(entry.id);
    answer = await standinBusy(button, "Marking done…", () => (reply ? standinAnswersFirst(reply, done) : done()));
  } catch (err) {
    $("#standin-queue-error").textContent = err.message;
    if (standinState.selected === entry.id) button.focus();
    return;
  }
  // Another message picked meanwhile keeps the pane and focus.
  const shown = standinState.selected === entry.id;
  standinQueueAfter(answer.queue);
  standinLogReplace(answer.done);
  renderStandinQueue();
  if (shown) standinQueueNext(before, entry.id, ".standin-done").focus();
  toast(`Marked done: ${entry.asker.name || entry.asker.id}'s question`);
}

/// Puts `changed` in the log, and in the queue if it still waits, in place of the entry with
/// its ID. The server leaves out what an entry no longer has (a mark taken off...), so the
/// queue's entry keeps only what the queue adds to it: why the model gives it no draft.
function standinLogReplace(changed) {
  standinState.details.delete(changed.id);
  if (standinState.linked?.id === changed.id) standinState.linked.entry = changed;
  if (standinState.queue?.some((e) => e.id === changed.id)) {
    standinState.queue = standinState.queue.map((e) => (e.id !== changed.id ? e
      : "no_draft" in changed ? changed : { ...changed, no_draft: e.no_draft }));
  }
  if (!standinState.log) return;
  const log = standinState.log.log.map((e) => (e.id === changed.id ? changed : e));
  standinState.log = { ...standinState.log, log };
}

// ---------- marking answers right or wrong ----------

/// Whether the owner can mark `entry` right or wrong: an answer the stand-in gave, or its
/// draft the owner sent; not one it would have given where it practices, which is graded.
function standinMarkable(entry) {
  if (entry.practice) return false;
  return entry.decision === "answer" || entry.draft?.sent?.result === "posted";
}

/// Your mark on the answer `entry` (`mark`: right, wrong or none) in the digest or the log
/// (`where`), with Right and Wrong: each marks it so, or, pressed, takes the mark off. The
/// confidence of its topic's next answers counts your marks. A refusal shows under them.
function standinMarkActions(where, entry, mark) {
  const who = entry.asker?.name || entry.asker?.id || "the asker";
  const error = el("p", { class: "form-error field-error", id: `standin-${where}-${entry.id}-mark-error`, role: "alert" });
  const button = (value, text) => {
    const b = el("button", {
      type: "button", class: `btn small standin-mark-${value}`, "aria-pressed": String(mark === value),
      "aria-describedby": `standin-${where}-${entry.id}-mark-hint ${error.id}`, text,
    });
    b.addEventListener("click", () => standinMark(where, entry, mark === value ? null : value, value, b, error));
    return b;
  };
  const said = mark ? `You marked it ${mark}.` : "Was it right?";
  return el("div", { class: "standin-mark small" },
    el("p", { class: "muted", id: `standin-${where}-${entry.id}-mark-hint`, text: `${said} Your marks count in the confidence of the topic's next answers; press a mark again to take it off.` }),
    el("div", { class: "standin-entry-actions", role: "group", "aria-label": `Mark ${who}'s answer` },
      button("right", "Right"), button("wrong", "Wrong")),
    error);
}

/// Marks the answer `entry` `mark` (null: takes its mark off) from `button`, its `value`
/// one, in the digest or the log (`where`), then shows both as they are now, focus staying
/// on that button. A refusal shows in `error`, in the server's words, changing nothing.
async function standinMark(where, entry, mark, value, button, error) {
  error.textContent = "";
  let answer;
  try {
    answer = await standinBusy(button, "Marking…", () =>
      api(`/api/standin/log/${encodeURIComponent(entry.id)}/mark`, { method: "POST", body: JSON.stringify({ mark }) }));
  } catch (err) {
    error.textContent = err.message;
    button.focus();
    return;
  }
  const marked = answer.marked;
  standinLogReplace(marked);
  const field = standinState.digest?.summary ? "digestDetail" : "digest";
  const digest = standinState[field]?.digest;
  if (digest) {
    const withMark = (items) => items.map((item) => (item.id === marked.id ? { ...item, mark: marked.mark ?? null } : item));
    standinState[field] = {
      ...standinState[field],
      digest: { ...digest, answered: withMark(digest.answered), waiting: withMark(digest.waiting), failed: withMark(digest.failed) },
    };
  }
  renderStandinDigest();
  renderStandinMessages();
  const shown = where === "log" ? "#standin-reader .standin-logged" : "#standin-digest li";
  document.querySelector(`${shown}[data-id="${CSS.escape(entry.id)}"] .standin-mark-${value}`)?.focus();
  const who = entry.asker?.name || entry.asker?.id || "the asker";
  toast(mark ? `Marked ${who}'s answer ${mark}` : `Took the mark off ${who}'s answer`);
}

// ---------- replying inline in the reading pane (#2749) ----------

/// Whether the owner's answer to `entry` can be sent where it was asked: its Teams chat,
/// quoting it, or its watched channel's thread (the server decides, in `send_to`; this only
/// says so up front).
function standinSendable(entry) {
  return Boolean(entry.send_to?.place);
}

/// Where sending the owner's answer to `entry` posts it, or why it can't be sent, as one
/// sentence in the server's words.
function standinSendTo(entry) {
  const shown = entry.send_to?.shown ?? "";
  if (standinSendable(entry)) return `Sending your answer posts it in ${shown}.`;
  return shown ? `${shown.charAt(0).toUpperCase()}${shown.slice(1)}.` : "";
}

/// `text` as a sentence: its first letter capitalized, ending with a full stop.
function standinSentence(text) {
  const trimmed = text.trim().replace(/[.]$/, "");
  return trimmed ? `${trimmed.charAt(0).toUpperCase()}${trimmed.slice(1)}.` : "";
}

// The part of a reply's form that each field the server names in an error belongs to, by the
// reply's kind: the owner's own answer (Answer…), or an edit of the stand-in's draft (Edit…).
const STANDIN_COMPOSE_FIELDS = {
  answer: { text: "text", send: "send", topic: "topic", note: "note" },
  edit: { text: "text" },
};

// A reply's start, as its hidden form shows it: this many characters at most.
const STANDIN_COMPOSE_PREVIEW = 120;

// The replies being written, by the ID of the message each answers. Each has its form, built
// once and moved into the message's card whenever the reading pane shows it, so what was
// typed, a draft the model is working on and a send's idempotency key outlive the pane's
// redraws and the owner reading other messages; whether it is hidden; whether Your answer is
// the model's draft (`drafted`, sent with its AI label), the draft's sources, what it was
// drafted without, the Microsoft 365 search it ran and the line of what it used (`used`); what
// the owner chose it reads (`context`: what the agent said it would read, and what is ticked,
// #2826); what Undo brings back (`before`); the
// draft the model is working on (`busy`: its button, the button's label and what it holds);
// whether the message no longer takes it (`gone`); where it went when the reply started
// (`shownTo`); what the form held then (`initial`); the kind of response the last draft
// suggested (`kind`, #3044); and the stand-in's questions for the owner on show (`questions`,
// #3045), the answers to them the agent keeps (`keptAnswers`, by question), and the save of
// those typed since (`saveTimer`, `saving`, `saveAgain`, and `savedSince`, those saved since the
// last draft began, #3801). In memory only: but for those answers, nothing of a reply is saved
// or sent until the owner sends or saves it, and reloading the page drops it.
const standinComposers = new Map();

/// The values of the reply `state`'s fields, to tell whether it changed since it started.
function standinComposeValues(state) {
  const { parts } = state;
  return {
    text: parts.text.value,
    note: parts.note?.value ?? "",
    send: parts.send?.checked ?? false,
    save: parts.save?.checked ?? false,
    topic: parts.save?.checked ? parts.topic.value : "",
  };
}

/// Whether the reply `state` changed since it started, or has answers to the stand-in's
/// questions not saved: discarding it would lose something.
function standinComposeChanged(state) {
  const now = standinComposeValues(state);
  return standinAnswersUnsaved(state).length > 0 || Object.entries(state.initial).some(([key, value]) => now[key] !== value);
}

/// Whether the reply `state` shows, its form in the reading pane.
function standinComposeShown(state) {
  return !state.hidden && state.form.isConnected;
}

/// Where the reply `state` would go now, or null when it can't be sent.
function standinComposeGoes(state) {
  return standinSendable(state.entry) ? state.entry.send_to.shown : null;
}

/// Whether where the reply `state` goes changed since it started, to somewhere it can still go.
function standinComposeMoved(state) {
  const now = standinComposeGoes(state);
  return Boolean(state.shownTo && now && now !== state.shownTo);
}

/// A new reply to `entry` (see [`standinComposers`]). In `mode` "answer", the owner's own
/// answer (Answer…), as the answer dialog was: a draft held for the owner in Your answer, with
/// its sources; Send to asker ticked where it can be sent; the topics to save to, the
/// question's own first; and for a question the stand-in's model gives no draft, why, in place
/// of Draft and Redraft. In `mode` "edit", the stand-in's held draft (Edit…), its answer to
/// change, to send or to save for later. Each control's ID starts with the reply's own
/// (standin-compose-ID), so replies to two messages never share one.
function standinComposeNew(entry, mode) {
  const p = `standin-compose-${standinDomId(entry.id)}`;
  const edit = mode === "edit";
  const who = entry.asker?.name || entry.asker?.id || "Someone";
  const parts = {};
  const part = (name, tag, attrs = {}, ...children) => {
    parts[name] = el(tag, { ...attrs, id: `${p}-${name}` }, ...children);
    return parts[name];
  };
  const ids = (...names) => names.map((name) => `${p}-${name}`).join(" ");
  const error = (name) => part(`${name}-error`, "p", { class: "form-error field-error", role: "alert" });
  const state = {
    id: entry.id, entry, mode, who, prefix: p, parts, form: null, hidden: false, gone: false, busy: null,
    drafted: false, sources: [], leftOut: [], searched: null, used: null, before: null,
    kind: null, questions: [], keptAnswers: new Map(), cleared: false,     saveTimer: null, saving: null, saveAgain: false, savedSince: [],
    context: { read: null, loading: false, pick: draftContextPick(null) },
    shownTo: standinSendable(entry) ? entry.send_to.shown : null, initial: null,
  };
  state.remember = edit ? null : standinComposeRemember(state);
  const held = edit ? null : entry.held_draft ?? null;
  const text = part("text", "textarea", { rows: edit ? "6" : "8", maxlength: "4000", "aria-describedby": ids("text-hint", "text-error") });
  // A held draft whose kind sends no text leaves Your answer empty (#3044).
  state.kind = held ? standinKindOf(entry.draft) : null;
  text.value = edit ? standinDraftedText(entry.draft)
    : held && (!state.kind || STANDIN_KINDS[state.kind.kind].text) ? held.text ?? "" : "";
  // The kind and the reason kept with the stand-in's questions show again (#3801).
  if (!edit) state.kind = standinAskedKind(entry.questions) ?? state.kind ?? standinAskedKind(entry.kept_answers);
  const fields = [];
  if (edit) {
    fields.push(el("div", { class: "field" },
      el("label", { for: text.id, text: "Answer" }),
      text,
      part("text-hint", "span", {
        class: "muted small",
        text: `The stand-in's answer from the topic ${entry.draft.topic}, at most 4000 characters. Its sources stay as they are.`,
      }),
      error("text")));
  } else {
    state.drafted = Boolean(held) && Boolean(text.value);
    state.sources = state.drafted ? held.sources ?? [] : [];
    const never = entry.no_draft ?? null;
    const note = part("note", "input", { type: "text", maxlength: "500", "aria-describedby": ids("note-hint", "note-error") });
    const sendable = standinSendable(entry);
    const send = part("send", "input", { type: "checkbox", "aria-describedby": ids("send-hint", "send-error") });
    send.checked = sendable;
    send.disabled = !sendable;
    const topics = (standinState.info?.topics ?? []).map((t) => t.name);
    const save = part("save", "input", { type: "checkbox", "aria-describedby": ids("save-hint") });
    save.disabled = !topics.length;
    const topic = part("topic", "select", { "aria-describedby": ids("topic-error") },
      ...topics.map((name) => el("option", { value: name, text: name })));
    const own = held?.topic ?? entry.topic;
    const first = topics.includes(own) ? own : topics[0];
    if (first) topic.value = first;
    fields.push(
      part("kind", "div", { class: "standin-compose-kind", hidden: true },
        part("kind-body", "div", { class: "standin-compose-kind-body" }),
        part("kind-status", "p", { class: "muted small standin-compose-kind-status", role: "status" }),
        error("kind")),
      part("questions", "fieldset", { class: "field draft-questions standin-compose-questions", hidden: true },
        el("legend", { text: "The stand-in's questions for you" }),
        part("questions-list", "div", { class: "draft-questions-list" }),
        part("questions-hint", "span", {
          class: "muted small",
          text: "Only you can say these. Your answers are saved as you type, and drafts take them as your own facts. A question you leave empty stays open.",
        }),
        el("div", { class: "standin-compose-row" },
          part("questions-saved", "p", { class: "muted small standin-compose-saved", role: "status" }),
          error("questions"),
          part("save-answers", "button", { type: "button", class: "btn", "data-icon": "save", hidden: true, text: "Save answers" }))),
      part("drafting", "div", { class: "standin-compose-drafting", hidden: Boolean(never) },
        part("draft-row", "div", { class: "standin-compose-row standin-compose-draft-row" },
          part("draft", "button", { type: "button", class: "btn", "data-icon": "sparkle", "aria-describedby": ids("draft-why", "draft-hint"), text: "Draft" }),
          part("skip", "button", { type: "button", class: "btn", hidden: true, text: "Draft without the questions" }),
          part("undo", "button", { type: "button", class: "btn", "data-icon": "reset", hidden: true, text: "Undo" }),
          part("context-toggle", "button", {
            type: "button", class: "btn", "aria-expanded": "false", "aria-controls": `${p}-context`, text: "Context…",
          })),
        part("draft-why", "p", { class: "small standin-compose-draft-why" }),
        error("draft"),
        part("draft-hint", "span", {
          class: "muted small",
          text: "Asks the stand-in's model for an answer in your voice. Context… shows what it reads, to leave some out or add an MCP source. It replaces Your answer; Undo brings back what was there. Nothing is sent.",
        }),
        part("context", "div", { class: "standin-compose-context", hidden: true },
          part("context-body", "div", { class: "standin-compose-context-body" }),
          error("context"))),
      part("never", "p", { class: "muted small", hidden: !never, text: never ? `No draft: ${standinSentence(never)}` : "" }),
      el("div", { class: "field" },
        el("label", { for: text.id, text: "Your answer" }),
        text,
        part("text-hint", "span", {
          class: "muted small",
          text: "In your own words, at most 4000 characters. You can change a draft as you like before you send it. It waits here while you read other messages, but isn't saved: reloading the page drops it.",
        }),
        error("text")),
      part("revising", "div", { class: "standin-compose-drafting", hidden: Boolean(never) },
        part("sources", "div", { class: "standin-compose-sources small", hidden: true }),
        el("div", { class: "field" },
          el("label", { for: note.id, text: "How should it change?" }),
          el("div", { class: "standin-compose-row" },
            note,
            part("redraft", "button", { type: "button", class: "btn", "data-icon": "refresh", hidden: true, text: "Redraft" })),
          part("note-hint", "span", {
            class: "muted small",
            text: "Like shorter, more formal or in Spanish. A new draft follows it too. Redraft, there once Your answer has text, rewrites that text, your edits included.",
          }),
          error("note"))),
      el("div", { class: "field" },
        el("label", { class: "check" }, send, el("span", { text: "Send to asker" })),
        part("send-hint", "span", { class: "muted small" }),
        error("send")),
      el("div", { class: "field" },
        el("label", { class: "check" }, save, el("span", { text: "Save to topic" })),
        part("save-hint", "span", { class: "muted small" })),
      part("topic-field", "div", { class: "field", hidden: true },
        el("label", { for: topic.id, text: "Topic" }),
        topic,
        error("topic")));
  }
  const intro = edit
    ? "Change its answer, then send it, or save your edit to send later. Sending marks the question done. It waits here while you read other messages, until you send or discard it. Nothing of it is saved: reloading the page drops it."
    : "Send it to the asker, save it to a topic, or both. Either marks the question done.";
  state.form = el("form", {
    class: "tool-form standin-compose", id: p, "data-id": entry.id, "aria-labelledby": `${p}-h`,
    "aria-describedby": `${p}-intro`, novalidate: true,
  },
  part("h", "h5", { text: edit ? `Your edit of the stand-in's answer to ${who}` : `Your answer to ${who}` }),
  part("intro", "p", { class: "muted small", text: intro }),
  part("notice", "p", { class: "standin-compose-notice small", role: "status", hidden: true }),
  ...fields,
  el("div", { class: "standin-compose-footer" },
    part("to", "p", { class: "muted small standin-compose-to" }),
    part("error", "p", { class: "form-error field-error", role: "alert" }),
    el("div", { class: "form-actions standin-compose-actions" },
      part("hide", "button", { type: "button", class: "btn", text: "Hide" }),
      part("cancel", "button", { type: "button", class: "btn", text: "Cancel" }),
      edit ? part("save-edit", "button", { type: "button", class: "btn", "data-icon": "save", text: "Save draft" }) : null,
      part("submit", "button", {
        type: "submit", class: "btn primary", "data-icon": "send", "aria-describedby": ids("to"),
        text: edit ? "Send" : "Send to asker",
      }))));
  state.form.addEventListener("submit", (e) => {
    e.preventDefault();
    return edit ? standinComposeEdit(state, true) : standinComposeAnswer(state);
  });
  // Escape hides the reply, as a dialog's would close it, but keeps it.
  state.form.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || e.isComposing || e.defaultPrevented) return;
    e.preventDefault();
    standinComposeHide(state);
  });
  parts.hide.addEventListener("click", () => standinComposeHide(state));
  parts.cancel.addEventListener("click", () => standinComposeDiscard(state));
  if (edit) {
    parts["save-edit"].addEventListener("click", () => standinComposeEdit(state, false));
  } else {
    for (const name of ["send", "save", "topic"]) parts[name].addEventListener("change", () => standinComposeShow(state));
    parts.draft.addEventListener("click", () => standinComposeDraftNew(state));
    parts.redraft.addEventListener("click", () => standinComposeDraft(state, true));
    parts.undo.addEventListener("click", () => standinComposeUndo(state));
    parts["save-answers"].addEventListener("click", () => standinAnswersRetry(state));
    parts.skip.addEventListener("click", () => standinComposeDraft(state, false, { button: parts.skip, kind: "answer", skip: true }));
    parts["context-toggle"].addEventListener("click", () => standinComposeContextToggle(state));
    // Your answer emptied is no longer the model's draft: what is typed next is the owner's own.
    text.addEventListener("input", () => {
      standinComposeDraftShow(state);
      if (text.value.trim() || !state.drafted) return;
      state.drafted = false;
      state.sources = [];
      state.leftOut = [];
      state.searched = null;
      state.used = null;
      standinComposeDrafted(state);
    });
    // Enter in How should it change? redrafts, or drafts while there is nothing to redraft,
    // rather than sending the answer.
    parts.note.addEventListener("keydown", (e) => {
      if (e.key !== "Enter" || e.isComposing) return;
      e.preventDefault();
      if (!parts.redraft.hidden) standinComposeDraft(state, true);
      else if (!parts.draft.disabled) standinComposeDraftNew(state);
    });
    standinComposeDrafted(state);
    standinComposeDraftShow(state);
    if (!entry.no_draft) {
      standinComposeKindShow(state);
      standinComposeQuestionsShow(state, entry.questions ?? [], standinKeptAnswers(entry.kept_answers));
    }
  }
  state.initial = standinComposeValues(state);
  standinComposeShow(state);
  return state;
}

/// Where the reply `state` offers Remember for later (#3799): beside each question with an
/// answer in its box. Once the message no longer waits, only an answer the agent already keeps
/// can be remembered.
function standinComposeRemember(state) {
  const kept = (question) => (state.keptAnswers.get(question) ?? "").trim();
  return standinRememberHost(state.id, state.prefix, {
    topic: state.entry.topic,
    answer: (question) => {
      const typed = standinComposeAnswerFields(state).find((f) => f.getAttribute("data-question") === question)?.value.trim() ?? "";
      return state.gone && typed !== kept(question) ? "" : typed;
    },
    ready: async (question) => {
      await standinAnswersSave(state);
      if (standinAnswersUnsaved(state).some((a) => a.question === question)) {
        throw new Error(state.parts["questions-error"].textContent || "Your answer isn't saved with the message yet, so it can't be remembered. Try again.");
      }
      return kept(question);
    },
  });
}

/// Answer… (`mode` "answer") or Edit… ("edit") on `entry`: opens its reply under the
/// stand-in's response, or shows it again as it was left, with focus on the stand-in's first
/// open question, else in its text. A reply of the other kind to the same message goes first,
/// asking before it loses anything.
async function standinCompose(entry, mode) {
  let state = standinComposers.get(entry.id);
  if (state && state.mode !== mode) {
    if (state.busy || buttonBusy(state.parts.submit) || !(await standinComposeDrop(state))) {
      if (state.hidden) standinComposeResume(state);
      return;
    }
    state = null;
  }
  const created = !state;
  if (created) {
    // As it is now: its answers may have been saved since its card was drawn.
    state = standinComposeNew(standinDetail(entry.id) ?? entry, mode);
    standinComposers.set(entry.id, state);
  }
  state.hidden = false;
  // A new reply marks its row too.
  if (created) renderStandinMessages();
  else {
    renderStandinReader();
    standinComposeQuestionsFresh(state);
  }
  if (standinComposeShown(state)) standinComposeReveal(state);
}

/// Shows the reply `state` from its start as it opens (#3803), with the buttons that draft in
/// view, and gives focus to where the owner writes first, which stays in view when both don't
/// fit.
function standinComposeReveal(state) {
  const { form, parts } = state;
  const field = standinComposeFocus(state);
  field.focus({ preventScroll: true });
  form.scrollIntoView?.({ block: "start" });
  parts["draft-row"]?.scrollIntoView?.({ block: "nearest" });
  field.scrollIntoView?.({ block: "nearest" });
}

/// Where focus goes as the reply `state` opens (#3801): the stand-in's first question still
/// open, else its text.
function standinComposeFocus(state) {
  const { parts } = state;
  const asks = state.mode === "answer" && !parts.questions.hidden;
  return (asks ? standinComposeAnswerFields(state).find((field) => !field.value.trim()) : null) ?? parts.text;
}

/// As the reply `state` shows again: adds the questions its message asks now that it doesn't
/// show, as a draft asked for elsewhere may ask more.
function standinComposeQuestionsFresh(state) {
  const { entry } = state;
  if (state.mode !== "answer" || state.busy || entry.no_draft) return;
  const open = entry.questions ?? [];
  const shows = new Set(state.questions.map((q) => q.question));
  if (open.every((q) => shows.has(q.question))) return;
  const now = new Set(open.map((q) => q.question));
  standinComposeQuestionsShow(state, [...open, ...state.questions.filter((q) => !now.has(q.question))],
    standinKeptAnswers(entry.kept_answers));
  state.kind = standinAskedKind(open) ?? state.kind;
  standinComposeKindShow(state);
}

/// Whether Answer… (`mode` "answer") or Edit… ("edit") on the message `id` has its reply open.
function standinComposeOpen(id, mode) {
  const state = standinComposers.get(id);
  return String(Boolean(state && state.mode === mode && !state.hidden));
}

/// The reply to `entry` as its card shows it (`waiting`: the message still waits for you),
/// right under the stand-in's response: its form, or while it is hidden, its start with Resume
/// and Discard. None while no reply to it is being written.
function standinComposePart(entry, waiting) {
  const state = standinComposers.get(entry.id);
  if (!state) return null;
  standinComposeSync(state, waiting ? entry : null);
  return state.hidden ? standinComposeHeld(state) : state.form;
}

/// Brings the reply `state` up to date with its message as it is now (`entry`, null once it no
/// longer waits): a message that no longer waits, or whose draft is no longer held for an
/// edit, keeps what was typed but sends nothing, and says so; where it goes having changed, it
/// says so, and sending asks first; a message that can no longer be sent where it was asked
/// has Send to asker cleared.
function standinComposeSync(state, entry) {
  if (entry) state.entry = entry;
  const { parts, mode, who } = state;
  const edit = mode === "edit";
  state.gone = !entry || (edit && !standinHeld(entry));
  const now = standinComposeGoes(state);
  let notice = "";
  if (state.gone) {
    notice = edit
      ? "The stand-in's draft is no longer held for you: it was sent or discarded, or the question was dealt with. Nothing here can be sent: copy what you need, then discard it."
      : "This question no longer waits for you: it was answered or marked done. Nothing here can be sent or saved: copy what you need, then discard it.";
  } else if (state.shownTo && now !== state.shownTo) {
    notice = now
      ? `Where this goes changed since you started: it now goes to ${who} in ${now}, not in ${state.shownTo}. Sending asks you first.`
      : `This can no longer be sent to ${who}: ${standinSendTo(state.entry)}`;
  }
  parts.notice.textContent = notice;
  parts.notice.hidden = !notice;
  if (state.remember) standinRememberFill(state.remember, state.entry.kept_answers);
  // A button that is busy keeps its focus: it is only held.
  const able = (button, off) => {
    if (!button.hasAttribute("data-busy")) button.disabled = off;
  };
  able(parts.submit, state.gone || (edit && !now));
  if (edit) {
    able(parts["save-edit"], state.gone);
  } else {
    if (!now) parts.send.checked = false;
    parts.send.disabled = state.gone || !now;
    // The topics as they are now (added or removed in Set up… meanwhile), keeping the one
    // picked while it is still there.
    const topics = (standinState.info?.topics ?? []).map((t) => t.name);
    const listed = [...parts.topic.querySelectorAll("option")].map((o) => o.value);
    if (topics.join("\n") !== listed.join("\n")) {
      const picked = listed.length ? parts.topic.value : null;
      const own = state.entry.held_draft?.topic ?? state.entry.topic;
      parts.topic.replaceChildren(...topics.map((name) => el("option", { value: name, text: name })));
      const first = [picked, own].find((name) => topics.includes(name)) ?? topics[0];
      if (first) parts.topic.value = first;
    }
    if (!topics.length) parts.save.checked = false;
    parts.save.disabled = state.gone || !topics.length;
    for (const name of ["undo", "react", "kind-done"]) if (parts[name]) able(parts[name], state.gone);
    standinComposeDraftShow(state);
    standinComposeDrafted(state);
  }
  standinComposeShow(state);
}

/// The reply `state` hidden: what it starts with, and Resume and Discard.
function standinComposeHeld(state) {
  const { who, mode } = state;
  const edit = mode === "edit";
  const what = edit ? "your edit of the stand-in's answer" : "your answer";
  let text = state.parts.text.value.replace(/\s+/g, " ").trim();
  if (text.length > STANDIN_COMPOSE_PREVIEW) text = `${text.slice(0, STANDIN_COMPOSE_PREVIEW - 1).trimEnd()}…`;
  const resume = el("button", {
    type: "button", class: "btn small standin-compose-resume", "aria-label": `Resume ${what} to ${who}`, text: "Resume",
  });
  resume.addEventListener("click", () => standinComposeResume(state));
  const drop = el("button", {
    type: "button", class: "btn small danger standin-compose-drop", "data-icon": "trash",
    "aria-label": `Discard ${what} to ${who}`, text: "Discard",
  });
  drop.addEventListener("click", () => standinComposeDiscard(state));
  const said = edit ? "Your edit, not saved or sent" : "Your answer, not sent";
  return el("div", { class: "standin-compose-held", id: `${state.prefix}-held` },
    el("p", { class: "small" },
      el("strong", { text: text ? `${said}:` : `${said} (empty).` }),
      text ? ` ${text}` : null),
    state.busy ? el("p", { class: "muted small", text: "The stand-in's model is still drafting it." }) : null,
    el("div", { class: "standin-compose-held-actions" }, resume, drop));
}

/// Hide (or Escape): the reply `state` folds to its start, kept, with Resume, which takes focus.
function standinComposeHide(state) {
  if (state.hidden) return;
  state.hidden = true;
  renderStandinReader();
  (document.getElementById(`${state.prefix}-held`)?.querySelector(".standin-compose-resume") ?? $("#standin-reader")).focus();
}

/// Resume: the reply `state` shows again as it was left, with focus on the stand-in's first
/// open question, else in its text.
function standinComposeResume(state) {
  state.hidden = false;
  renderStandinReader();
  standinComposeQuestionsFresh(state);
  if (standinComposeShown(state)) standinComposeReveal(state);
}

/// Whether the reply `state` may go, and if so it goes: at once while nothing in it changed
/// since it started, else once the owner says Discard. The answers typed to the stand-in's
/// questions are saved first, as they are the message's. A draft the model is working on for it
/// is then dropped as it comes back. Never while it sends.
async function standinComposeDrop(state) {
  const sends = () => buttonBusy(state.parts.submit) || state.parts["save-edit"]?.hasAttribute("data-busy");
  if (sends()) return false;
  if (standinAnswersPending(state)) {
    await standinAnswersSave(state);
    if (sends() || standinComposers.get(state.id) !== state) return false;
  }
  if (standinComposeChanged(state)) {
    const edit = state.mode === "edit";
    const yes = await confirmDialog({
      title: edit ? "Discard your edits to the answer?" : "Discard your answer?",
      body: "What you wrote here isn't sent or saved, and is lost.",
      confirm: "Discard",
      cancel: "Keep editing",
      danger: true,
      irreversible: true,
    });
    if (!yes) return false;
  }
  standinComposeIdle(state);
  if (standinComposers.get(state.id) === state) standinComposers.delete(state.id);
  return true;
}

/// Cancel, or Discard while hidden: the reply `state` goes, asking first when it changed, and
/// focus goes back to the button that opened it.
async function standinComposeDiscard(state) {
  if (!(await standinComposeDrop(state))) return;
  renderStandinMessages();
  const opener = state.mode === "edit" ? ".standin-draft-edit" : ".standin-answer";
  (standinQueueButton(state.id, opener) ?? $("#standin-reader")).focus();
}

/// Shows the topic picker only while Save to topic is ticked, names the primary button for
/// what it does, and says next to it where the reply goes before it is sent.
function standinComposeShow(state) {
  const { parts, entry, who } = state;
  if (state.mode === "edit") {
    parts.to.textContent = state.gone ? "Nothing can be sent from here." : standinDraftSendTo(entry);
    return;
  }
  const send = parts.send.checked;
  const save = parts.save.checked;
  const topic = parts.topic.value;
  parts["topic-field"].hidden = !save;
  if (!buttonBusy(parts.submit)) parts.submit.textContent = send && save ? "Send and save" : save ? "Save to topic" : "Send to asker";
  const now = standinComposeGoes(state);
  parts.to.textContent = state.gone ? "Nothing can be sent or saved from here."
    : send && now && save ? `Goes to ${who} in ${now}, and to the topic ${topic} as an FAQ entry.`
      : send && now ? `Goes to ${who} in ${now}.`
        : save ? `Goes to the topic ${topic} only, as an FAQ entry: nothing is sent to ${who}.`
          : "Goes nowhere yet: tick Send to asker, Save to topic, or both.";
}

/// Shows what the reply `state` knows of the draft in Your answer: what it used (#2826), its
/// sources, the Microsoft 365 search it ran and what it was drafted without, unless what it used
/// already says so (#3803), Undo when there is something to bring back, and hints that say
/// whether sending or saving it adds the stand-in's AI label.
function standinComposeDrafted(state) {
  const { parts, entry, drafted, sources, leftOut, searched, used, before } = state;
  const shown = sources.map((s) => (s.shown ? el("li", { text: s.shown }) : standinSource(s)));
  const without = leftOut.filter((why) => !used?.includes(why));
  parts.sources.hidden = !drafted || (!shown.length && !without.length && !searched && !used);
  parts.sources.replaceChildren(...[
    used ? el("p", { class: "muted standin-compose-used", text: used }) : null,
    shown.length ? el("p", { class: "muted", text: "The draft's sources:" }) : null,
    shown.length ? el("ul", { class: "plain-list" }, ...shown) : null,
    searched ? el("p", { class: "muted", text: `Searched Microsoft 365: ${searched}.` }) : null,
    without.length ? el("p", { class: "muted", text: "Drafted without:" }) : null,
    without.length ? el("ul", { class: "plain-list muted" }, ...without.map((why) => el("li", { text: why }))) : null,
  ].filter(Boolean));
  parts.undo.hidden = !before;
  parts["send-hint"].textContent = !standinSendable(entry) ? standinSendTo(entry)
    : drafted
      ? `Posts your answer as you in ${entry.send_to.shown}, with the stand-in's AI label and a line saying you reviewed it: the stand-in's model drafted it.`
      : `Posts your answer as you in ${entry.send_to.shown}, without the stand-in's AI label.`;
  const topics = standinState.info?.topics ?? [];
  parts["save-hint"].textContent = !topics.length
    ? "The stand-in has no topics yet: add one in Set up…, under Topics, to save answers to it."
    : drafted
      ? "Adds the question and your answer to the topic's knowledge as an FAQ entry, with the AI label and a line saying you reviewed it, so the stand-in answers from it next time."
      : "Adds the question and your answer to the topic's knowledge as an FAQ entry, so the stand-in answers from it next time.";
}

/// Context… on the reply `state` (#2826): shows what its draft reads, read from the agent the
/// first time it shows, or hides it again, keeping what was ticked.
function standinComposeContextToggle(state) {
  const { parts } = state;
  const open = parts.context.hidden;
  parts.context.hidden = !open;
  parts["context-toggle"].setAttribute("aria-expanded", String(open));
  if (open && !state.context.read && !state.context.loading) return standinComposeContextLoad(state);
  return null;
}

/// Reads what a draft of the reply `state` would read (its thread or conversation, and the
/// sources it could read), asking no model; it lands in this reply unless it was discarded.
async function standinComposeContextLoad(state) {
  const { context, parts } = state;
  context.loading = true;
  parts["context-error"].textContent = "";
  standinComposeContextShow(state);
  let read = null;
  let failed = null;
  try {
    read = await api(`/api/standin/queue/${encodeURIComponent(state.id)}/context`);
  } catch (err) {
    failed = err;
  }
  if (standinComposers.get(state.id) !== state) return;
  context.loading = false;
  context.read = read;
  if (failed) parts["context-error"].textContent = failed.message;
  standinComposeContextShow(state);
}

/// Draws what a draft of the reply `state` reads: how much changed since the question, each
/// source with a box, and each message of its thread (or mail of its conversation) with one,
/// the messages held while the thread is unticked. Unread yet, it says so; unreadable, it offers
/// to read again.
function standinComposeContextShow(state) {
  const { parts, prefix, context } = state;
  const body = parts["context-body"];
  if (context.loading) {
    body.replaceChildren(el("p", { class: "muted small", role: "status", text: "Reading what the draft would read…" }));
    return;
  }
  const read = context.read;
  if (!read) {
    body.replaceChildren(
      el("p", { class: "muted small", text: "Proofkin couldn't read what the draft would read." }),
      el("button", {
        type: "button", class: "btn small", id: `${prefix}-context-again`, onclick: () => standinComposeContextLoad(state),
      }, "Read again"));
    return;
  }
  const sources = read.sources ?? [];
  const mails = Boolean(read.mails?.length);
  const messages = mails ? read.mails : read.thread ?? [];
  const around = sources.find((source) => source.key === "thread" || source.key === "conversation");
  const held = Boolean(around) && !draftContextTicked(context.pick, around);
  const redraw = () => standinComposeContextShow(state);
  const focused = document.activeElement && body.contains(document.activeElement) ? document.activeElement.id : null;
  const since = draftContextSince(read.since);
  const limits = read.over_limits
    ? `${draftContextCount(read.over_limits, mails ? "older mail" : "older message")} past the draft's limits ${read.over_limits === 1 ? "isn't" : "aren't"} listed.`
    : "";
  body.replaceChildren(...[
    since ? el("p", { class: "muted small", text: since }) : null,
    draftContextSources(`${prefix}-context`, sources, context.pick, { changed: redraw, described: `${prefix}-context-error` }),
    messages.some((message) => message.id && !message.asked)
      ? draftContextMessages(`${prefix}-context`, messages, context.pick, {
        mails, disabled: held, note: [held ? `Tick ${mails ? "the mail's conversation" : "the thread"} to choose among them.` : "", limits].filter(Boolean).join(" "),
      })
      : null,
    standinContextAllowed(`${prefix}-context`, read.allowed, context.pick, redraw),
  ].filter(Boolean));
  if (focused) document.getElementById(focused)?.focus();
}

/// What else the Drafts tab of Set up… lets the draft look up, as Context… lists it (#3799):
/// each with a box that turns it off in `pick`, for this draft only, and why the draft goes
/// without it, if so. Null from an agent that doesn't say.
function standinContextAllowed(prefix, allowed, pick, changed) {
  if (!Array.isArray(allowed)) return null;
  return el("div", { class: "draft-context-allowed" },
    allowed.length
      ? draftContextSources(`${prefix}-allowed`, allowed, pick, { changed, legend: "What it may look up", described: `${prefix}-error` })
      : el("p", { class: "muted small", text: "It looks nothing else up: everything in Drafts is off." }),
    el("p", { class: "muted small", text: "Set for every draft in Stand-in, Set up…, under Drafts. The draft's Used line names each piece it took." }));
}

/// Shows `err` in the reply `state` next to the field it names, in the server's words, and
/// moves focus there while the reply shows; an error that names none of its fields shows in
/// its `fallback` part.
function standinComposeError(state, err, fallback = "error") {
  const name = STANDIN_COMPOSE_FIELDS[state.mode][err.body?.field];
  const control = name ? state.parts[name] : null;
  if (!control) {
    state.parts[fallback].textContent = err.message;
    return;
  }
  state.parts[`${name}-error`].textContent = err.message;
  control.setAttribute("aria-invalid", "true");
  if (standinComposeShown(state)) control.focus();
}

/// Drafts Your answer of the reply `state` with the stand-in's model: a new draft (`redraft`
/// false, as How should it change? says when it says something), or Your answer rewritten as
/// it says. A new draft sends the owner's answers to the stand-in's questions (#3045), those
/// answered and those whose kept answer was cleared, unless `how.skip`; `how.kind` asks for that
/// kind ("answer": Draft a reply anyway, Draft without the questions); `how.button` is the
/// button pressed, Draft or Redraft by default.
/// The draft replaces Your answer, which Undo brings back, with its text only for a kind that
/// sends text, and shows the kind it suggests and its questions (#3044); asked for a reply in
/// writing (`how.kind`, or a redraft), a draft that still suggests a kind that sends no text
/// leaves Your answer as it was, and says so; a draft that fails
/// keeps what was typed and says why, by the field the server names. The owner may read other
/// messages, or hide the reply, meanwhile: the draft lands in this reply all the same, unless
/// it was discarded.
async function standinComposeDraft(state, redraft, how = {}) {
  const { parts } = state;
  if (state.busy || state.gone || buttonBusy(parts.submit)) return;
  const entry = state.entry;
  standinClearErrors(state.form);
  parts.error.textContent = "";
  parts["kind-status"].textContent = "";
  const note = parts.note.value.trim();
  const body = redraft ? { note, text: parts.text.value } : note ? { note } : {};
  if (how.kind) body.kind = how.kind;
  const choice = draftContextChoice(state.context.pick);
  if (choice) body.context = choice;
  const button = how.button ?? (redraft ? parts.redraft : parts.draft);
  const others = [...standinComposeDraftButtons(state), parts.submit].filter((b) => b !== button && !b.disabled);
  // Busy as busyButton makes a button (#2670), with the others held, but given back at once
  // when the reply is discarded mid-draft.
  const busy = { button, label: [...button.childNodes], release: standinHoldButtons([button, ...others]) };
  state.busy = busy;
  parts.text.readOnly = true;
  button.setAttribute("data-busy", "");
  button.textContent = redraft ? "Redrafting…" : "Drafting…";
  let drafted;
  let failed = null;
  let answers = [];
  try {
    // A save of the answers under way lands first, so the draft's are the last.
    if (state.saving) await state.saving;
    if (standinComposers.get(state.id) !== state || state.busy !== busy) return;
    state.savedSince = [];
    if (!redraft && !how.skip) answers = standinComposeAnswers(state);
    if (answers.length) {
      body.answers = answers;
      clearTimeout(state.saveTimer);
    }
    drafted = await api(`/api/standin/queue/${encodeURIComponent(entry.id)}/draft`, { method: "POST", body: JSON.stringify(body) });
  } catch (err) {
    failed = err;
  }
  // The reply was discarded while the model drafted: what came back is for no reply.
  if (standinComposers.get(state.id) !== state || state.busy !== busy) return;
  standinComposeIdle(state);
  if (failed) {
    // The answers it didn't take are saved on their own.
    standinAnswersLater(state);
    if (failed.body?.field === "never") {
      state.entry.no_draft = failed.message;
      parts.drafting.hidden = true;
      parts.revising.hidden = true;
      parts.kind.hidden = true;
      parts.questions.hidden = true;
      parts.never.hidden = false;
      parts.never.textContent = `No draft: ${standinSentence(failed.message)}`;
      if (standinComposeShown(state)) parts.text.focus();
    } else if (failed.body?.field === "context") {
      // What it reads was refused: said under the choice, shown, the focus on Context….
      parts["context-error"].textContent = failed.message;
      if (parts.context.hidden) standinComposeContextToggle(state);
      if (standinComposeShown(state)) parts["context-toggle"].focus();
    } else {
      standinComposeError(state, failed, "draft-error");
    }
    if (state.hidden) renderStandinReader();
    return;
  }
  const { drafted: was, sources, leftOut, searched, used, kind: suggested } = state;
  state.before = { text: parts.text.value, drafted: was, sources, leftOut, searched, used, kind: suggested };
  state.kind = standinKindOf(drafted);
  // Asked for a reply in writing, a draft that still suggests a kind that sends no text wrote
  // no reply: Your answer stays as the owner left it (#3044).
  const unwritten = (redraft || how.kind === "answer") && state.kind && !STANDIN_KINDS[state.kind.kind].text;
  const said = unwritten ? parts.text.value : standinDraftedText(drafted);
  if (!unwritten) {
    parts.text.value = said;
    state.drafted = Boolean(said);
    // A redraft names no sources of its own: the text it rewrote keeps its draft's.
    if (!drafted.redraft || !was) {
      state.sources = drafted.sources ?? [];
      state.leftOut = drafted.left_out ?? [];
      state.searched = drafted.searched ?? null;
    }
    state.used = drafted.used || state.used;
  }
  standinComposeDrafted(state);
  standinComposeKindShow(state);
  const asked = drafted.questions ?? [];
  if ("questions" in drafted || "kept_answers" in drafted) {
    const kept = standinKeptAnswers(drafted.kept_answers);
    // Kept as the agent keeps them (without secrets), they are saved as typed.
    for (const { question, answer } of answers) if (kept.has(question)) kept.set(question, answer);
    // An answer saved while the model drafted is newer than the one the draft was sent.
    for (const { question, answer } of state.savedSince) {
      if (answer) kept.set(question, answer);
      else kept.delete(question);
    }
    // Set before the boxes show again: one that differs from these was changed since, and stays.
    for (const { question } of [...answers, ...state.savedSince]) {
      state.keptAnswers.set(question, kept.get(question) ?? "");
    }
    standinComposeQuestionsShow(state, asked, kept);
    standinEntryNow({ ...state.entry, questions: asked, kept_answers: drafted.kept_answers ?? [] });
  } else {
    standinAnswersKept(state, [...answers, ...state.savedSince]);
  }
  // The draft had what was cleared: the next one waits for an answer again.
  state.cleared = false;
  standinComposeDraftShow(state);
  standinAnswersLater(state);
  if (standinComposeShown(state)) standinComposeDraftFocus(state).focus();
  // Hidden, its start shows the draft.
  else if (state.hidden) renderStandinReader();
  const kind = state.kind && !STANDIN_KINDS[state.kind.kind].text ? state.kind : null;
  toast(unwritten ? `The model still suggests: ${STANDIN_KINDS[kind.kind].shown}. Write the reply yourself, or draft again`
    : asked.length && !said ? "The stand-in asks you first: answer its questions, then Draft with your answers"
      : kind ? `The stand-in suggests: ${STANDIN_KINDS[kind.kind].shown}`
        : drafted.redraft ? "Redrafted your answer: read it before you send it" : "Drafted your answer: read it before you send it");
}

/// Gives back what a draft the model is working on held: Your answer to edit, its button's
/// label, and the buttons it held.
function standinComposeIdle(state) {
  const busy = state.busy;
  if (!busy) return;
  state.busy = null;
  state.parts.text.readOnly = false;
  busy.release();
  busy.button.removeAttribute("data-busy");
  busy.button.replaceChildren(...busy.label);
  standinComposeDraftShow(state);
}

// ---------- a draft's suggested kind of response (#3044) and its questions for you (#3045) ----------

/// The buttons of the reply `state` that draft or act on a draft, as they show now: what a
/// request beside them holds.
function standinComposeDraftButtons(state) {
  const { parts } = state;
  return ["draft", "skip", "undo", "redraft", "react", "kind-done"].map((name) => parts[name]).filter(Boolean);
}

/// Whether Draft on the reply `state` asks for a reply in writing whatever the message needs
/// (Draft a reply anyway): its last draft suggested a kind that sends no text, and asks nothing.
function standinComposeAnyway(state) {
  return state.parts.questions.hidden && Boolean(state.kind) && !STANDIN_KINDS[state.kind.kind].text;
}

/// Draft, as its label says: with the answers typed, a reply anyway, or a new draft.
function standinComposeDraftNew(state) {
  return standinComposeDraft(state, false, standinComposeAnyway(state) ? { kind: "answer" } : {});
}

/// Shows the buttons that draft as the reply `state` is now (#3803): Draft, named for what it
/// sends, which waits for an answer while the stand-in's questions show, unless one it kept was
/// cleared, and says so; Draft without the questions beside it while they show; and Redraft once
/// Your answer has text. While the model drafts they stay as they are.
function standinComposeDraftShow(state) {
  const { parts, gone } = state;
  if (state.mode !== "answer" || (state.busy && !gone)) return;
  const asks = !parts.questions.hidden;
  const answers = standinComposeAnswers(state);
  const waits = asks && !answers.length && !state.cleared;
  for (const [name, off] of [["draft", gone || waits], ["skip", gone], ["redraft", gone]]) {
    if (!parts[name].hasAttribute("data-busy")) parts[name].disabled = off;
  }
  if (!parts.draft.hasAttribute("data-busy")) {
    parts.draft.textContent = answers.some((a) => a.answer) ? "Draft with your answers"
      : standinComposeAnyway(state) ? "Draft a reply anyway" : "Draft";
  }
  parts["draft-why"].textContent = waits && !gone ? "Answer a question to draft with it, or draft without the questions." : "";
  parts.skip.hidden = !asks;
  parts.redraft.hidden = !parts.text.value.trim();
}

/// The owner's answers the agent keeps for a message (`[{question, answer}]`), by question.
function standinKeptAnswers(kept) {
  const answers = new Map();
  for (const a of Array.isArray(kept) ? kept : []) {
    if (typeof a?.question === "string" && typeof a.answer === "string") answers.set(a.question, a.answer);
  }
  return answers;
}

/// The boxes of the stand-in's questions the reply `state` shows, one per question.
function standinComposeAnswerFields(state) {
  return [...state.parts["questions-list"].querySelectorAll("textarea")];
}

/// The owner's answers to the questions the reply `state` shows, as a draft sends them
/// (`[{question, answer}]`): those answered, and those whose kept answer was cleared, empty, so
/// the agent opens them again; an empty box leaves its question open.
function standinComposeAnswers(state) {
  if (state.parts.questions.hidden) return [];
  return standinComposeAnswerFields(state)
    .map((field) => ({ question: field.getAttribute("data-question"), answer: field.value.trim() }))
    .filter((a) => a.answer || state.keptAnswers?.has(a.question));
}

/// Shows the stand-in's `questions` for the owner (`[{question, from}]`, `from` the message it
/// comes from) in the reply `state`, as the plan drafter shows its own: each with a box for its
/// answer, filled with what was typed in it and not saved yet or else the answer `kept` (by
/// question), then each question answered before that the draft no longer asks, with its answer,
/// so the owner can change it. None hides them. What is typed is saved with the message
/// (see [`standinAnswersSave`]).
function standinComposeQuestionsShow(state, questions, kept) {
  const { parts, prefix } = state;
  const typed = new Map(standinComposeAnswerFields(state).map((f) => [f.getAttribute("data-question"), f.value]));
  const unsaved = new Set(standinAnswersUnsaved(state).map((a) => a.question));
  const shownIn = (question) => {
    const was = typed.get(question) ?? "";
    const has = kept.get(question) ?? "";
    return unsaved.has(question) || was.trim() === has.trim() ? was : has;
  };
  const shown = questions.filter((q) => typeof q?.question === "string" && q.question.trim());
  for (const question of kept.keys()) {
    if (!shown.some((q) => q.question === question)) shown.push({ question, from: "" });
  }
  state.questions = shown;
  state.keptAnswers = kept;
  parts["questions-list"].replaceChildren(...shown.map((q, at) => {
    const id = `${prefix}-question-${at}`;
    const from = typeof q.from === "string" ? q.from.trim() : "";
    const field = el("textarea", {
      id, rows: "2", maxlength: "1000", "data-question": q.question,
      "aria-describedby": [from ? `${id}-from` : null, `${prefix}-questions-hint`].filter(Boolean).join(" "),
    });
    field.value = shownIn(q.question);
    const slot = standinRememberSlot(state.remember, q.question);
    const typedNow = () => {
      standinComposeDraftShow(state);
      standinAnswersLater(state);
      standinRememberShow(state.remember, slot);
    };
    // Not while an input method composes a word: once it is in.
    field.addEventListener("input", (e) => (e.isComposing ? undefined : typedNow()));
    field.addEventListener("compositionend", typedNow);
    return el("div", { class: "field" },
      el("label", { for: id }, ...wholeWords(q.question)),
      field,
      from ? el("span", { class: "muted small", id: `${id}-from` }, ...wholeWords(`From: ${from}`)) : null,
      slot.node);
  }));
  parts.questions.hidden = !shown.length;
  for (const slot of state.remember.slots.values()) standinRememberShow(state.remember, slot);
  standinComposeDraftShow(state);
}

// How long after the last key the answers to the stand-in's questions are saved, in ms.
const STANDIN_ANSWERS_WAIT = 800;

/// The kind of response and the reason kept with the last of `asked` that has them (#3801), or
/// null.
function standinAskedKind(asked) {
  const last = (Array.isArray(asked) ? asked : []).findLast((q) => standinKindOf(q));
  return last ? standinKindOf(last) : null;
}

/// The answers to the stand-in's questions in the reply `state` that differ from those the
/// agent keeps (`[{question, answer}]`, an emptied one empty): what a reload would lose. None
/// once the message no longer waits, as nothing can be saved with it.
function standinAnswersUnsaved(state) {
  if (state.mode !== "answer" || state.gone || state.parts.questions.hidden) return [];
  return standinComposeAnswerFields(state)
    .map((field) => ({ question: field.getAttribute("data-question"), answer: field.value.trim() }))
    .filter((a) => a.answer !== (state.keptAnswers.get(a.question) ?? "").trim());
}

/// Notes that the agent keeps `answers` for the reply `state`'s message, as they were typed, and
/// whether one it kept was cleared, which a new draft may be asked for.
function standinAnswersKept(state, answers) {
  for (const { question, answer } of answers) {
    if (answer) state.keptAnswers.set(question, answer);
    else if (state.keptAnswers.delete(question)) state.cleared = true;
  }
}

/// Whether the agent may not have the answers in the reply `state` as they are now: some aren't
/// saved, or a save is under way of what may have been changed back since.
function standinAnswersPending(state) {
  return Boolean(state.saving) || standinAnswersUnsaved(state).length > 0;
}

/// Saves the answers typed in the reply `state` once the owner stops typing; until then, the
/// page warns before it goes.
function standinAnswersLater(state) {
  clearTimeout(state.saveTimer);
  standinUnloadWatch();
  if (!standinAnswersUnsaved(state).length) return;
  state.parts["questions-saved"].textContent = "";
  state.saveTimer = setTimeout(() => standinAnswersSave(state), STANDIN_ANSWERS_WAIT);
}

/// Saves the answers typed in the reply `state` with its message (#3801), asking no model: one
/// save at a time, what was changed meanwhile next, also back to what was kept before. It says
/// so under the questions; one that fails says why, with Save answers to try again, and keeps
/// what was typed. An emptied box opens its question again. What resolves once those there at
/// the last call are saved, or a save failed.
function standinAnswersSave(state) {
  clearTimeout(state.saveTimer);
  if (state.saving) {
    state.saveAgain = true;
    return state.saving;
  }
  if (standinComposers.get(state.id) !== state || !standinAnswersUnsaved(state).length) return Promise.resolve();
  const { parts } = state;
  state.saving = (async () => {
    let failed = null;
    parts["questions-saved"].textContent = "Saving your answers…";
    do {
      state.saveAgain = false;
      const answers = standinAnswersUnsaved(state);
      if (!answers.length) break;
      try {
        const { saved } = await api(`/api/standin/queue/${encodeURIComponent(state.id)}/answers`, {
          method: "POST", body: JSON.stringify({ answers }),
        });
        failed = null;
        standinAnswersKept(state, answers);
        state.savedSince.push(...answers);
        standinEntryNow(saved);
      } catch (err) {
        failed = err;
      }
    } while (state.saveAgain && standinComposers.get(state.id) === state);
    state.saving = null;
    const left = standinAnswersUnsaved(state).length > 0;
    parts["questions-saved"].textContent = failed || left ? "" : "Your answers are saved.";
    parts["questions-error"].textContent = failed ? `Couldn't save your answers: ${failed.message}` : "";
    parts["save-answers"].hidden = !failed;
    if (left && !failed) standinAnswersLater(state);
    else standinUnloadWatch();
  })();
  return state.saving;
}

/// Does `complete`, which answers the message of the reply `state` or marks it done, and so
/// drops its open questions, once the answers typed are saved with it; they can't be changed
/// meanwhile. When they can't be saved, it doesn't, and fails saying why.
async function standinAnswersFirst(state, complete) {
  const fields = state.mode === "answer" ? standinComposeAnswerFields(state) : [];
  for (const field of fields) field.readOnly = true;
  try {
    if (standinAnswersPending(state)) await standinAnswersSave(state);
    if (standinAnswersUnsaved(state).length) {
      throw new Error(`${standinSentence(state.parts["questions-error"].textContent)} Nothing else was done. Try again, or clear the answers.`.trim());
    }
    return await complete();
  } finally {
    for (const field of fields) field.readOnly = false;
  }
}

/// Save answers, after a save failed: tries again, and gives focus back to the questions once
/// the button goes.
async function standinAnswersRetry(state) {
  const button = state.parts["save-answers"];
  await standinBusy(button, "Saving…", () => standinAnswersSave(state));
  if (button.hidden && standinComposeShown(state)) standinComposeFocus(state).focus();
}

/// Shows `entry`, a message that waits read in full just now, wherever Messages keeps it: its
/// row's count of open questions, and the reading pane, unless your reply shows there: it has
/// the questions, and isn't moved under what the owner types or presses. A message that waits no
/// more stays as it is.
function standinEntryNow(entry) {
  if (!entry?.id || !standinWaits(entry.id)) return;
  const { id } = entry;
  const count = standinOpenCount(entry);
  const row = (old) => (old.id !== id ? old
    : standinSummary(old) ? { ...old, open_questions: count } : { ...entry, no_draft: entry.no_draft ?? old.no_draft });
  const old = standinState.queue?.find((e) => e.id === id);
  if (old) {
    standinState.queueAsking += (count > 0) - (standinOpenCount(old) > 0);
    standinState.queue = standinState.queue.map(row);
  }
  if (standinState.log) standinState.log = { ...standinState.log, log: standinState.log.log.map(row) };
  if (standinState.linked?.id === id) standinState.linked.entry = entry;
  if (standinState.details.get(id)?.entry) {
    standinState.details.set(id, { entry, summary: JSON.stringify(standinDetailRow(id)) });
  }
  const reply = standinComposers.get(id);
  if (reply) {
    reply.entry = entry;
    if (reply.remember) standinRememberFill(reply.remember, entry.kept_answers);
  }
  renderStandinMessages(true, !(reply && standinComposeShown(reply)));
}

/// Has the browser ask before the page goes, only while answers to the stand-in's questions
/// are typed and not saved.
function standinUnloadWatch() {
  if (typeof window === "undefined" || typeof window.addEventListener !== "function") return;
  if ([...standinComposers.values()].some(standinAnswersPending)) {
    window.addEventListener("beforeunload", standinBeforeUnload);
  } else {
    window.removeEventListener("beforeunload", standinBeforeUnload);
  }
}

/// The browser's own "Leave site?" question, unless the reply that had unsaved answers is gone.
function standinBeforeUnload(e) {
  if (![...standinComposers.values()].some(standinAnswersPending)) {
    standinUnloadWatch();
    return;
  }
  e.preventDefault();
  e.returnValue = "";
}

/// Shows the kind of response the reply `state`'s draft suggests (#3044) above Your answer:
/// what it is and why, with its action when it sends no text (React with the emoji, Mark done
/// for an FYI). None hides it.
function standinComposeKindShow(state) {
  const { parts, prefix, kind } = state;
  for (const name of ["react", "kind-done"]) delete parts[name];
  parts.kind.hidden = !kind;
  standinComposeDraftShow(state);
  if (!kind) {
    parts["kind-body"].replaceChildren();
    return;
  }
  const make = (name, text, act) => {
    const button = el("button", {
      type: "button", class: "btn", id: `${prefix}-${name}`, "aria-describedby": `${prefix}-kind-why`, disabled: state.gone, text,
    });
    button.addEventListener("click", () => act(button));
    parts[name] = button;
    return button;
  };
  const emoji = kind.emoji ? standinEmoji(kind.emoji).emoji : "";
  // A reaction kept with the questions has no emoji to add: it only says what was suggested.
  const action = kind.kind === "react" ? kind.emoji && make("react", `React ${emoji}`.trim(), (b) => standinComposeReact(state, b))
    : kind.kind === "fyi" ? make("kind-done", "Mark done", (b) => standinComposeMarkDone(state, b)) : null;
  parts["kind-body"].replaceChildren(...[
    el("p", { class: "standin-compose-kind-line" }, el("strong", { text: standinKindWords(kind) })),
    el("p", { class: "muted small", id: `${prefix}-kind-why` }, ...wholeWords(kind.why ? `Why: ${standinSentence(kind.why)}` : "")),
    action ? el("div", { class: "standin-compose-row" }, action) : null,
  ].filter(Boolean));
}

/// Where focus goes once a draft lands in the reply `state`: the first question left open when
/// the draft asks before it answers, the suggested kind's action (Draft a reply anyway, for one
/// with none) when it sends no text, else Your answer.
function standinComposeDraftFocus(state) {
  const { parts } = state;
  const open = standinComposeAnswerFields(state).find((field) => !field.value.trim());
  if (open && !parts.text.value) return open;
  if (state.kind && !STANDIN_KINDS[state.kind.kind].text) {
    return parts.react ?? parts["kind-done"] ?? (parts.draft.disabled ? parts.text : parts.draft);
  }
  return parts.text;
}

/// React, for a reaction instead of a reply: adds the suggested emoji to the message through
/// the stand-in's reactions and Work IQ, which marks the message done: the reply goes with it,
/// and the next message that waits shows, as after Mark done. Where reactions are refused
/// there, the reaction stays a suggestion, the message still waits, and the reply says why; a
/// refusal of the request shows in the server's words.
async function standinComposeReact(state, button) {
  const { parts, kind } = state;
  if (state.busy || state.gone || !kind?.emoji || buttonBusy(parts.submit)) return;
  parts["kind-error"].textContent = "";
  parts["kind-status"].textContent = "";
  const { emoji } = standinEmoji(kind.emoji);
  const before = standinListedIds();
  const release = standinHoldButtons([...standinComposeDraftButtons(state), parts.submit, parts.hide, parts.cancel]
    .filter((b) => b !== button && !b.disabled));
  let answer;
  try {
    answer = await standinBusy(button, "Reacting…", () => standinAnswersFirst(state, () =>
      api(`/api/standin/queue/${encodeURIComponent(state.id)}/react`, { method: "POST", body: JSON.stringify({ emoji: kind.emoji }) })));
  } catch (err) {
    if (standinComposers.get(state.id) === state) parts["kind-error"].textContent = err.message;
    return;
  } finally {
    release();
  }
  if (!answer?.reacted) {
    if (standinComposers.get(state.id) !== state) return;
    const why = standinSentence(answer?.why ?? "");
    parts["kind-status"].textContent = `Not added: the reaction ${emoji} stays a suggestion.${why ? ` ${why}` : ""}`;
    return;
  }
  const shown = standinState.selected === state.id;
  if (standinComposers.get(state.id) === state) standinComposers.delete(state.id);
  standinQueueAfter(answer.queue);
  standinLogReplace(answer.entry);
  renderStandinQueue();
  if (shown) standinQueueNext(before, state.id, ".standin-done").focus();
  toast(`Reacted with ${emoji} to ${state.who}'s message, and marked it done`);
}

/// Mark done, for an FYI: marks the message done, as Done does, and the reply goes with it. The
/// next message that waits shows, as after Done; a refusal shows in the server's words.
async function standinComposeMarkDone(state, button) {
  const { parts } = state;
  if (state.busy || state.gone || buttonBusy(parts.submit)) return;
  parts["kind-error"].textContent = "";
  const before = standinListedIds();
  const release = standinHoldButtons([...standinComposeDraftButtons(state), parts.submit, parts.hide, parts.cancel]
    .filter((b) => b !== button && !b.disabled));
  let answer;
  try {
    answer = await standinBusy(button, "Marking done…", () => standinAnswersFirst(state, () =>
      api(`/api/standin/queue/${encodeURIComponent(state.id)}/done`, { method: "POST" })));
  } catch (err) {
    if (standinComposers.get(state.id) === state) parts["kind-error"].textContent = err.message;
    return;
  } finally {
    release();
  }
  const shown = standinState.selected === state.id;
  if (standinComposers.get(state.id) === state) standinComposers.delete(state.id);
  standinQueueAfter(answer.queue);
  standinLogReplace(answer.done);
  renderStandinQueue();
  if (shown) standinQueueNext(before, state.id, ".standin-done").focus();
  toast(`Marked done: ${state.who}'s question`);
}

/// Brings back Your answer as it was before the last draft, and whether it was drafted.
function standinComposeUndo(state) {
  const before = state.before;
  if (!before || state.busy) return;
  state.parts.text.value = before.text;
  state.drafted = before.drafted;
  state.sources = before.sources;
  state.leftOut = before.leftOut;
  state.searched = before.searched;
  state.used = before.used;
  state.kind = before.kind;
  state.before = null;
  standinComposeDrafted(state);
  standinComposeKindShow(state);
  state.parts.text.focus();
}

/// Before a reply goes somewhere other than where it would go when it started: asks first.
async function standinComposeConfirmMove(state) {
  const now = standinComposeGoes(state);
  const yes = await confirmDialog({
    title: `Send your reply to ${state.who} in the new place?`,
    body: `Where it goes changed since you started it: it now goes in ${now}, not in ${state.shownTo}.`,
    confirm: "Send to the new place",
    irreversible: true,
  });
  if (yes) state.shownTo = now;
  return yes;
}

/// The reply `state` sent, saved, or both, as ticked (Answer…), once the answers typed to the
/// stand-in's questions are saved (see [`standinAnswersFirst`]). Errors show by the field the
/// server names, keeping what was typed; a send that failed is in the log too. Done, the reply
/// goes, the question leaves Waiting for you, and while it was the message shown, the next
/// that waits shows, focus on its Answer….
async function standinComposeAnswer(state) {
  const { parts, who } = state;
  if (state.busy || state.gone || buttonBusy(parts.submit)) return;
  const entry = state.entry;
  standinClearErrors(state.form);
  parts.error.textContent = "";
  const send = parts.send.checked;
  const save = parts.save.checked;
  if (send && standinComposeMoved(state) && !(await standinComposeConfirmMove(state))) return;
  const body = { text: parts.text.value, send, topic: save ? parts.topic.value : null, drafted: state.drafted };
  const release = standinHoldButtons([...standinComposeDraftButtons(state), parts.hide, parts.cancel].filter((b) => !b.disabled));
  let answer;
  try {
    answer = await standinBusy(parts.submit, send ? "Sending…" : "Saving…", (key) => standinAnswersFirst(state, () =>
      api(`/api/standin/queue/${encodeURIComponent(entry.id)}/answer`, {
        method: "POST", body: JSON.stringify(body), headers: send ? { "Idempotency-Key": key } : undefined,
      })));
  } catch (err) {
    standinComposeError(state, err);
    standinComposeShow(state);
    // A send that failed is logged, with the answer, and the question still waits.
    if (err.body?.field === "send") loadStandinLog();
    return;
  } finally {
    release();
  }
  const before = standinListedIds();
  const shown = standinState.selected === state.id;
  standinComposers.delete(state.id);
  standinQueueAfter(answer.queue);
  standinLogReplace(answer.answered);
  renderStandinQueue();
  if (shown) standinQueueNext(before, state.id, ".standin-answer").focus();
  const topic = body.topic ? `the topic ${body.topic}` : "";
  toast(send && save ? `Sent your answer to ${who} and saved it to ${topic}`
    : send ? `Sent your answer to ${who}` : `Saved your answer to ${topic}`);
}

/// The edit of the stand-in's draft `state`'s Send (`send`) or Save draft: sends the answer as
/// edited, or saves the edit to send later. Errors show by the field the server names, keeping
/// what was typed; a send that failed is in the log too. While it runs, it is busy (#2670) and
/// the other buttons are held. Done, the reply goes; a send moves on to the next message that
/// waits, a save gives focus back to Edit….
async function standinComposeEdit(state, send) {
  const { parts, who } = state;
  const [button, other] = send ? [parts.submit, parts["save-edit"]] : [parts["save-edit"], parts.submit];
  if (state.gone || button.disabled || buttonBusy(button) || buttonBusy(other)) return;
  const entry = state.entry;
  standinClearErrors(state.form);
  parts.error.textContent = "";
  if (send && standinComposeMoved(state) && !(await standinComposeConfirmMove(state))) return;
  const text = parts.text.value;
  const release = standinHoldButtons([other, parts.hide, parts.cancel].filter((b) => !b.disabled));
  const before = standinListedIds();
  let answer;
  try {
    answer = await standinBusy(button, send ? "Sending…" : "Saving…", (key) =>
      standinDraftCall(entry, send ? "send" : "edit", { text }, send ? key : undefined));
  } catch (err) {
    if (err.body?.field === "send") {
      // The send that failed is logged, and the question still waits.
      await loadStandinLog();
      parts.error.textContent = err.message;
    } else {
      standinComposeError(state, err);
    }
    return;
  } finally {
    release();
  }
  const shown = standinState.selected === state.id;
  standinComposers.delete(state.id);
  standinDraftChanged(answer);
  if (shown) (send ? standinQueueNext(before, state.id) : standinQueueButton(state.id, ".standin-draft-edit") ?? $("#standin-reader")).focus();
  toast(send ? `Sent the stand-in's answer to ${who}, as you edited it` : `Saved your edit of the stand-in's answer to ${who}`);
}

// ---------- answering a knowledge gap of the digest (#1848) ----------

// The control each field the server names in a gap's answer's error belongs to; `ids` (a
// question that no longer waits) shows under the form.
const STANDIN_GAP_FIELDS = { text: "standin-gap-text", topic: "standin-gap-topic" };

// The gap the dialog answers and the button that opened it, so focus goes back to that gap
// once the dialog closes.
const standinGapAnswering = { gap: null, opener: null };

/// The `.button` of the digest's gap about `subject`, as the digest shows now.
function standinGapButton(subject, button) {
  const gap = [...document.querySelectorAll("#standin-digest li.standin-digest-gap")]
    .find((li) => li.dataset.subject === subject);
  return gap?.querySelector(button) ?? null;
}

/// Opens Answer and save as FAQ for the knowledge gap `gap`, from `opener`: what it is, the
/// questions that still wait, an empty answer, and the topics to save to, the one its
/// questions were routed to first.
function openStandinGapAnswer(gap, opener) {
  prepareDialog("#standin-gap-dialog");
  standinGapAnswering.gap = gap;
  standinGapAnswering.opener = opener;
  const form = $("#standin-gap-form");
  standinClearErrors(form);
  $("#standin-gap-error").textContent = "";
  standinWords($("#standin-gap-shown"), `${standinCap(gap.shown)}. The ${gap.waiting.length === 1 ? "one that waits" : `${gap.waiting.length} that wait`} for you:`);
  $("#standin-gap-questions").replaceChildren(...gap.questions.filter((q) => q.waiting).map((q) =>
    el("li", { "data-id": q.id }, el("span", { class: "muted", text: `${standinAsker(q)}, ${stamp(q.at)}: ` }), q.gist)));
  $("#standin-gap-text").value = "";
  const topics = (standinState.info?.topics ?? []).map((t) => t.name);
  $("#standin-gap-topic").replaceChildren(...topics.map((name) => el("option", { value: name, text: name })));
  const first = standinGapTopic(gap);
  if (first) $("#standin-gap-topic").value = first;
  $("#standin-gap-dialog").showModal();
  $("#standin-gap-text").focus();
}

/// Saves one answer to the waiting questions of the gap as an FAQ entry of the topic picked,
/// marking each done; nothing is sent to the askers. Errors show by the field the server
/// names, keeping what was typed. Then the queue, the log and the digest show as they are now.
async function standinGapAnswer() {
  const gap = standinGapAnswering.gap;
  if (!gap) return;
  const form = $("#standin-gap-form");
  standinClearErrors(form);
  $("#standin-gap-error").textContent = "";
  const body = { ids: gap.waiting, text: $("#standin-gap-text").value, topic: $("#standin-gap-topic").value };
  let answer;
  try {
    answer = await standinBusy($("#standin-gap-submit"), "Saving…", () =>
      api("/api/standin/digest/gaps/answer", { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(form, err, "#standin-gap-error", STANDIN_GAP_FIELDS);
    if (!STANDIN_GAP_FIELDS[err.body?.field]) $("#standin-gap-submit").focus();
    return;
  }
  standinQueueAfter(answer.queue);
  for (const entry of answer.answered) standinLogReplace(entry);
  renderStandinQueue();
  // The digest again: the gap's questions no longer wait.
  await loadStandinLog();
  $("#standin-gap-dialog").close();
  const n = answer.answered.length;
  toast(`Saved your answer to the topic ${body.topic} as an FAQ entry and marked ${n} ${n === 1 ? "question" : "questions"} done`);
}

/// Where focus goes once Answer and save as FAQ closes: back to its Answer button while it
/// can be pressed, else that gap's Add a source…, else Messages' list.
function standinGapAfter() {
  const { gap, opener } = standinGapAnswering;
  if (opener?.isConnected && !opener.disabled) return opener;
  if (!gap) return $("#standin-messages");
  const answer = standinGapButton(gap.subject, ".standin-gap-answer");
  if (answer && !answer.disabled) return answer;
  return standinGapButton(gap.subject, ".standin-gap-source") ?? $("#standin-messages");
}

// ---------- the stand-in's drafts in the queue ----------

/// Shows the queue and the log as a change to a draft left them (`answer`: `draft`, the
/// question's entry as changed, and `queue`, the queue now).
function standinDraftChanged(answer) {
  standinQueueAfter(answer.queue);
  standinLogReplace(answer.draft);
  renderStandinQueue();
}

/// POSTs `action` (send, edit or discard) on the draft of `entry`, with `body`; a send carries
/// `key`, its button's idempotency key (busyButton), so a retry of it is the same send.
function standinDraftCall(entry, action, body, key) {
  return api(`/api/standin/queue/${encodeURIComponent(entry.id)}/${action}`, {
    method: "POST",
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    ...(key ? { headers: { "Idempotency-Key": key } } : {}),
  });
}

/// After a send that failed, which the server logged: the queue and the log as they are now,
/// the question still waiting, then `message` where `error` shows it.
async function standinSendFailed(error, message) {
  await loadStandinLog();
  $(error).textContent = message;
}

/// Send: posts the draft of `entry` as the stand-in's answer where it was asked, quoting the
/// question, and marks it done. Focus goes to the next question, or to the queue once it is
/// empty. A refusal shows under the queue in the server's words; a send that failed is in the
/// log, and the question still waits.
async function standinDraftSend(entry, button) {
  $("#standin-queue-error").textContent = "";
  const before = standinListedIds();
  let answer;
  try {
    answer = await standinBusy(button, "Sending…", (key) => standinDraftCall(entry, "send", {}, key));
  } catch (err) {
    if (err.body?.field === "send") await standinSendFailed("#standin-queue-error", err.message);
    else $("#standin-queue-error").textContent = err.message;
    if (standinState.selected === entry.id) (standinQueueButton(entry.id, ".standin-draft-send") ?? $("#standin-reader")).focus();
    return;
  }
  // Another message picked meanwhile keeps the pane and focus.
  const shown = standinState.selected === entry.id;
  standinDraftChanged(answer);
  if (shown) standinQueueNext(before, entry.id).focus();
  toast(`Sent the stand-in's answer to ${entry.asker.name || entry.asker.id}`);
}

/// Discard, once confirmed: the draft is dropped and the message stays taken, so the question
/// still waits, now with Answer… and Done, and focus goes to its Answer….
async function standinDraftDiscard(entry, button) {
  const who = entry.asker.name || entry.asker.id;
  const ok = await confirmDialog({
    title: `Discard the stand-in's answer to ${who}?`,
    body: "Nothing is sent. The message stays taken: the question still waits for you to answer it yourself or mark it done.",
    confirm: "Discard draft",
    danger: true,
    irreversible: true,
  });
  if (!ok) {
    button.focus();
    return;
  }
  $("#standin-queue-error").textContent = "";
  let answer;
  try {
    answer = await standinBusy(button, "Discarding…", () => standinDraftCall(entry, "discard"));
  } catch (err) {
    $("#standin-queue-error").textContent = err.message;
    (standinQueueButton(entry.id, ".standin-draft-discard") ?? $("#standin-reader")).focus();
    return;
  }
  standinDraftChanged(answer);
  (standinQueueButton(entry.id, ".standin-answer") ?? $("#standin-reader")).focus();
  toast(`Discarded the stand-in's answer: ${who}'s question still waits for you`);
}

// ---------- the card's toggle ----------

async function standinToggle() {
  const info = standinState.info;
  if (!info) return;
  const on = !info.enabled;
  $("#standin-card-error").textContent = "";
  try {
    standinState.info = await standinBusy($("#standin-toggle"), on ? "Turning on…" : "Turning off…", () => standinPut({ enabled: on }));
  } catch (err) {
    $("#standin-card-error").textContent = err.message;
    return;
  }
  renderStandin();
  toast(on ? "Stand-in on: it answers while you are away" : "Stand-in off");
}

// ---------- wiring ----------
(function initStandin() {
  const dialog = $("#standin-dialog");
  const submit = (form, save) => $(form).addEventListener("submit", (e) => {
    e.preventDefault();
    return save();
  });
  whenSettingsReady(initStandinSettings);
  onDialogReady("#standin-dialog", () => {
    $("#standin-close").addEventListener("click", () => dialog.close());
    for (const id of ["#standin-general-cancel", "#standin-listening-cancel", "#standin-rules-cancel", "#standin-drafts-cancel", "#standin-try-cancel"]) {
      $(id).addEventListener("click", () => dialog.close());
    }
    $("#standin-topic-cancel").addEventListener("click", () => {
      standinFillTopic(null);
      $("#standin-topic-name").focus();
    });
    const skillSearch = $("#standin-skill-search");
    // When no knowledge base topic is ticked, the form offers the ways to give the topic some.
    $("#standin-topic-knowledge-list").addEventListener("change", standinShowKnowledgeNone);
    $("#standin-knowledge-import").addEventListener("click", standinImportKnowledge);
    skillSearch.addEventListener("input", standinShowSkills);
    // Enter searches as typing does: it doesn't add the topic.
    skillSearch.addEventListener("keydown", (e) => {
      if (e.key === "Enter") e.preventDefault();
    });
    const draftSkillSearch = $("#standin-drafts-skill-search");
    draftSkillSearch.addEventListener("input", standinShowDraftSkills);
    // Enter searches as typing does: it doesn't save the tab.
    draftSkillSearch.addEventListener("keydown", (e) => {
      if (e.key === "Enter") e.preventDefault();
    });
    $("#standin-skill-all").addEventListener("click", () => {
      const all = $("#standin-skill-all").getAttribute("aria-expanded") !== "true";
      $("#standin-skill-all").setAttribute("aria-expanded", String(all));
      if (all) skillSearch.value = "";
      standinShowSkills();
    });
    // Its sources: the kind picked shows its fields; Add adds it, or opens the file picker, and
    // picking a file adds it. Enter in a link or a search adds it: it doesn't save the topic.
    for (const radio of document.querySelectorAll('input[name="standin-source-kind"]')) {
      radio.addEventListener("change", () => {
        standinClearErrors($("#standin-topic-sources"));
        standinShowSourceKind();
      });
    }
    $("#standin-source-add").addEventListener("click", () => standinAddSource());
    $("#standin-source-file").addEventListener("change", async () => {
      const input = $("#standin-source-file");
      const [picked] = [...(input.files ?? [])];
      input.value = "";
      if (!picked) return;
      standinClearErrors($("#standin-topic-sources"));
      let file;
      try {
        file = await standinSourceFile(picked);
      } catch (err) {
        $("#standin-source-error").textContent = err.message;
        $("#standin-source-add").focus();
        return;
      }
      await standinAddSource(file);
    });
    for (const id of ["#standin-source-link", "#standin-source-query"]) {
      $(id).addEventListener("keydown", (e) => {
        if (e.key !== "Enter") return undefined;
        e.preventDefault();
        return standinAddSource();
      });
    }
    dialog.addEventListener("close", () => {
      clearTimeout(standinState.learnTimer);
      standinState.learnTimer = null;
      document.getElementById(standinState.opener)?.focus({ preventScroll: true });
    });
    const tablist = $("#standin-tabs");
    tablist.addEventListener("click", (e) => {
      const tab = e.target.closest("[role=tab]");
      if (tab) selectStandinTab(tab.dataset.tab);
    });
    tablist.addEventListener("keydown", (e) => {
      const tabs = [...tablist.querySelectorAll("[role=tab]")];
      const i = tabs.findIndex((t) => t.dataset.tab === standinState.tab);
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      selectStandinTab(tabs[(next + tabs.length) % tabs.length].dataset.tab, true);
    });
    $("#standin-label").addEventListener("input", standinLabelPreview);
    $("#standin-away-message").addEventListener("input", standinAwayMessageCount);
    for (const radio of document.querySelectorAll('input[name="standin-audience"]')) {
      radio.addEventListener("change", standinShowAudience);
    }
    $("#standin-mention-add").addEventListener("click", standinAddMentions);
    // Each form's footer says when it has unsaved changes, as they are typed and picked.
    for (const [name, changed] of Object.entries(standinUnsaved)) {
      $(`#standin-${name}-form`).hasUnsavedChanges = () => {
        if (!standinState.info) return undefined;
        // A source is saved separately from the topic. A gap prefills its search.
        return changed() || (name === "topic" && (Boolean($("#standin-source-link").value)
          || $("#standin-source-query").value !== standinState.sourceQueryFilled
          || $("#standin-source-from").value !== "all" || $("#standin-source-weekly").checked));
      };
    }
    for (const type of ["input", "change"]) dialog.addEventListener(type, () => standinShowUnsaved());
    submit("#standin-general-form", standinSaveGeneral);
    submit("#standin-rules-form", standinSaveRules);
    submit("#standin-drafts-form", standinSaveDrafts);
    submit("#standin-topic-form", standinSaveTopic);
    submit("#standin-never-form", standinAddNever);
    submit("#standin-try-form", standinTry);
    $("#standin-try-askers").addEventListener("change", (e) => {
      $("#standin-try-asker").value = e.target.value;
    });
    $("#standin-try-asker").addEventListener("input", () => {
      $("#standin-try-askers").value = "";
    });
    submit("#standin-listening-form", standinSaveListening);
    submit("#standin-find-form", standinFind);
    submit("#standin-learn-form", standinLearnStart);
    $("#standin-learn-stop").addEventListener("click", standinLearnStop);
    $("#standin-read-toggle").addEventListener("click", standinToggleReads);
    $("#standin-learn-topic").addEventListener("change", (e) => {
      standinState.learnTopic = e.target.value;
    });
    $("#standin-try-place").addEventListener("change", renderStandinEvals);
  });
  onDialogReady("#standin-gap-dialog", () => {
    const gapAnswering = $("#standin-gap-dialog");
    $("#standin-gap-cancel").addEventListener("click", () => gapAnswering.close());
    submit("#standin-gap-form", standinGapAnswer);
    gapAnswering.addEventListener("close", () => {
      const back = standinGapAfter();
      back?.focus({ preventScroll: back !== $("#standin-messages") });
      standinGapAnswering.gap = null;
      standinGapAnswering.opener = null;
    });
  });
  onDialogReady("#standin-grade-dialog", () => {
    const grading = $("#standin-grade-dialog");
    $("#standin-grade-cancel").addEventListener("click", () => grading.close());
    for (const radio of document.querySelectorAll('input[name="standin-grade"]')) {
      radio.addEventListener("change", standinGradeShow);
    }
    $("#standin-grade-save").addEventListener("change", standinGradeShow);
    submit("#standin-grade-form", standinGrade);
    grading.addEventListener("close", () => {
      const { entry, opener, after } = standinGrading;
      const back = opener?.isConnected ? opener : entry ? standinQueueButton(entry.id, ".standin-grade") : null;
      (after ?? back ?? $("#standin-reader"))?.focus({ preventScroll: !after && Boolean(back) });
      standinGrading.entry = null;
      standinGrading.opener = null;
      standinGrading.after = null;
    });
  });
})();

function initStandinSettings() {
  $("#standin-toggle").addEventListener("click", () => standinToggle());
  $("#standin-open").addEventListener("click", () => openStandin("general", "standin-open"));
  $("#standin-try-open").addEventListener("click", () => openStandin("try", "standin-try-open"));
  // Settings › Data and retention opens the General tab at the log's retention.
  $("#settings-retention-open")?.addEventListener("click", async () => {
    await openStandin("general", "settings-retention-open");
    if ($("#standin-dialog").open) $("#standin-retention").focus();
  });
  $("#owner-name-form")?.addEventListener("submit", (e) => {
    e.preventDefault();
    return saveOwnerName();
  });
  $("#owner-name")?.addEventListener("input", ownerNameControls);
  $("#owner-name-cancel")?.addEventListener("click", cancelOwnerName);
  // Messages: the views, the search and the filter list from the first rows again, the search
  // and the filter read from the server (#3182); Show N more gives focus to the first row it
  // adds.
  const listFrom = () => {
    standinState.logShown = STANDIN_LOG_PAGE;
    renderStandinMessages(false);
    // Search the entire collection, including pages that have not been opened.
    if (standinState.view === "waiting") {
      if (standinState.queuePath && standinState.queuePath !== standinQueuePath()) return loadStandinLog(["queue"]);
      return undefined;
    }
    const shown = standinState.logPath ?? standinLogPath("", []);
    if (standinState.log && shown !== standinLogPath()) return loadStandinLog(["log"]);
    return undefined;
  };
  for (const view of Object.keys(STANDIN_VIEWS)) {
    $(`#standin-view-${view}`).addEventListener("click", () => {
      standinState.view = view;
      return listFrom();
    });
  }
  $("#standin-messages-search").addEventListener("input", listFrom);
  // Enter searches as typing does.
  $("#standin-messages-search").addEventListener("keydown", (e) => {
    if (e.key === "Enter") e.preventDefault();
  });
  $("#standin-log-kind").addEventListener("change", listFrom);
  $("#standin-questions-only").addEventListener("change", listFrom);
  $("#standin-messages-reset").addEventListener("click", () => {
    $("#standin-messages-search").value = "";
    $("#standin-questions-only").checked = false;
    $("#standin-log-kind").value = "";
    const loading = listFrom();
    $("#standin-messages-search").focus();
    return loading;
  });
  $("#standin-messages-more").addEventListener("click", async () => {
    const from = standinRowButtons().length;
    if (await standinShowMore()) (standinRowButtons()[from] ?? $("#standin-messages")).focus();
  });
  $("#standin-messages").addEventListener("keydown", standinRowsKey);
  $("#standin-reader-back").addEventListener("click", standinBack);
  $("#standin-reader-prev").addEventListener("click", () => standinStep(-1));
  $("#standin-reader-next").addEventListener("click", () => standinStep(1));
  $("#standin-jump-reactions").addEventListener("click", async () => {
    if (!standinState.reactions) await standinBusy($("#standin-jump-reactions"), "Loading…", () => standinReadReactions());
    if (standinState.reactions?.length) $("#standin-reactions").focus();
    else if (standinState.reactions) {
      toast("No suggested reactions.");
      $("#standin-messages").focus();
    }
  });
  $("#standin-reactions-more").addEventListener("click", (e) =>
    standinBusy(e.currentTarget, "Loading…", () => standinReadReactions(true)));
  $("#standin-jump-digest").addEventListener("click", () => $("#standin-digest").focus());
}
