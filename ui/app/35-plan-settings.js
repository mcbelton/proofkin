// ---------- plan settings ----------
/** All the controls share one read. Keep writes in the working copy, not the original
 * snapshot readKept needs if the agent answers 304. A late read mustn't undo a save, and a
 * save its read already holds mustn't undo a newer change: each try keeps only the saves that
 * finish while it is on its way. */
async function planSnapshot() {
  if (planSnapshot.pending) return planSnapshot.pending;
  planSnapshot.pending = (async () => {
    let answer;
    let saved;
    do {
      planSnapshot.changed = false;
      planSnapshot.saved = saved = {};
      answer = await readKept("/api/plans/settings");
    } while (planSnapshot.changed);
    planSnapshot.values = { ...answer, ...saved };
    return planSnapshot.values;
  })().finally(() => {
    planSnapshot.pending = null;
    planSnapshot.saved = null;
  });
  return planSnapshot.pending;
}

async function planSetting(name) {
  const values = planSnapshot.values ?? await planSnapshot();
  if (!values[name]) throw new Error(`The agent didn't return the ${name} setting.`);
  return values[name];
}

async function savePlanSetting(path, options) {
  const answer = await api(path, options);
  const key = path.startsWith("/api/limits") ? "limits" : path.split("/")[3];
  if (planSnapshot.values) planSnapshot.values[key] = answer;
  if (planSnapshot.saved) planSnapshot.saved[key] = answer;
  return answer;
}

async function loadPlanSettings() {
  planSnapshot.values = null;
  // Before the first visit only Tasks (Resume), Schedules (Resume and sign-offs) and the feed
  // (Keep awake) use this read.
  if (settingsTemplate()) return Promise.all([loadAutoResume(), loadDelegateSetting(), loadKeepAwake()]);
  return Promise.all([loadAutoResume(), loadDelegateSetting(), loadMergeSetting(), loadMergeQueueSetting(),
    loadCancelCiSetting(), loadChecksSetting(), loadUpgradeSettings(), loadKeepAwake(), loadAgentLimits()]);
}

let autoResumeEnabled;
let savingAutoResume = false;

function renderAutoResume() {
  if (typeof renderScheduleSettings === "function") renderScheduleSettings();
  if (deferUntilSettings(renderAutoResume)) return;
  const btn = $("#plan-auto-resume");
  // Busy, it keeps its focus and says "Saving…" (busyButton, #2670).
  btn.disabled = autoResumeEnabled === undefined;
  if (buttonBusy(btn)) return;
  btn.textContent = autoResumeEnabled === undefined ? "Loading…"
    : autoResumeEnabled ? "Turn off automatic resumes" : "Turn on automatic resumes";
}

async function loadAutoResume() {
  const before = autoResumeEnabled;
  try {
    const { enabled } = await planSetting("auto-resume");
    if (!savingAutoResume) autoResumeEnabled = enabled;
    settingReadMessage("#plan-auto-resume-error", "");
  } catch (err) {
    settingReadMessage("#plan-auto-resume-error", err.message);
  }
  renderAutoResume();
  // Only a stopped plan with a saved run can offer Resume and say it's off.
  if (autoResumeEnabled !== before && state.tasks.some((t) => t.plan != null && t.run)) renderTasks();
}

async function changeAutoResume() {
  const button = $("#plan-auto-resume");
  if (buttonBusy(button) || autoResumeEnabled === undefined) return;
  savingAutoResume = true;
  $("#plan-auto-resume-error").textContent = "";
  try {
    await busyButton(button, "Saving…", async () => {
      const { enabled } = await savePlanSetting("/api/plans/auto-resume", {
        method: "PUT", body: JSON.stringify({ enabled: !autoResumeEnabled }),
      });
      autoResumeEnabled = enabled;
    });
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
  if (typeof renderScheduleSettings === "function") renderScheduleSettings();
  if (deferUntilSettings(renderDelegateSetting)) return;
  const button = $("#plan-delegate");
  button.disabled = delegateSetting === undefined;
  if (buttonBusy(button)) return;
  button.textContent = delegateSetting === undefined ? "Loading…"
    : `Turn ${delegateSetting ? "off" : "on"} delegated sign-offs`;
}

async function loadDelegateSetting() {
  try {
    const { enabled } = await planSetting("delegate");
    if (!savingDelegate) delegateSetting = enabled;
    settingReadMessage("#plan-delegate-error", "");
  } catch (err) {
    settingReadMessage("#plan-delegate-error", err.message);
  }
  renderDelegateSetting();
}

async function changeDelegateSetting() {
  const button = $("#plan-delegate");
  if (buttonBusy(button) || delegateSetting === undefined) return;
  savingDelegate = true;
  $("#plan-delegate-error").textContent = "";
  try {
    await busyButton(button, "Saving…", async () => {
      const { enabled } = await savePlanSetting("/api/plans/delegate", {
        method: "PUT", body: JSON.stringify({ enabled: !delegateSetting }),
      });
      delegateSetting = enabled;
    });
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
 * or Off; `busy` while it saves. It is aria-disabled, never disabled, while it saves, loads or
 * is `blocked`, so that it keeps the focus (#2670): its change handler then does nothing. */
function renderMergeSwitch(id, { on, saving, busy = "Saving…", blocked = false, text }) {
  const button = $(`#${id}`);
  if (!button) return;
  if (saving || on === undefined || blocked) button.setAttribute("aria-disabled", "true");
  else button.removeAttribute("aria-disabled");
  if (saving) button.setAttribute("data-busy", "");
  else button.removeAttribute("data-busy");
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
    const { mode } = await planSetting("merge");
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
    const { mode } = await savePlanSetting("/api/plans/merge", {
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
    const { mode } = await planSetting("merge-queue");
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
    const { mode } = await savePlanSetting("/api/plans/merge-queue", {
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

/** The reads of it begun, and the newest whose answer, or a save's after it, the page shows: an
 * older read that answers later is dropped. One a save overtook (`saved`) may also tell of a
 * change made after that save: unless a newer read is under way, it is read again. */
function mergeFreezeReads() {
  return mergeFreezeReads.state ??= { begun: 0, shown: 0, saved: 0 };
}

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
  const reads = mergeFreezeReads();
  const read = ++reads.begun;
  let changed = false;
  try {
    const { freeze } = await api("/api/plans/merge-freeze");
    if (read < reads.shown) return reads.saved === reads.begun ? loadMergeFreezeSetting() : undefined;
    if (!savingMergeFreeze) {
      reads.shown = read;
      changed = JSON.stringify(state.mergeFreeze ?? null) !== JSON.stringify(freeze ?? null);
      state.mergeFreeze = freeze ?? null;
    }
    settingReadMessage("#plan-merge-freeze-error", "");
  } catch (err) {
    if (read < reads.shown) return;
    settingReadMessage("#plan-merge-freeze-error", err.message);
  }
  whenSettingsReady(renderMergeFreezeSetting);
  // The pull request steps' cards say every merge is held, and only they are drawn again once
  // that changed (#5173); paused, Tasks draws on Resume.
  if (!changed) return;
  if (!state.tasks.some((t) => t.pull_request && t.plan && !t.for_peer && !t.finished_ms)) return;
  if (typeof liveHold !== "function" || !liveHold({ part: "tasks", count: 0 })) renderTasks({ rows: true });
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
      irreversible: true,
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
    const reads = mergeFreezeReads();
    reads.shown = reads.saved = ++reads.begun;
    state.mergeFreeze = freeze ?? null;
  } catch (err) {
    $("#plan-merge-freeze-error").textContent = err.message;
  } finally {
    savingMergeFreeze = false;
    renderMergeFreezeSetting();
    renderTasks();
  }
}

/** Releases of a step's merge hold under way, by `plan:step`: their buttons stay busy and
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
      ...drawnBusy(going),
      onclick: () => releaseMergeHold(t, { inline: true }),
    }, going ? "Releasing…" : "Release…"));
}

/** The Merging card's held pull requests, each with Release…: drawn while the list shows, else
 * once it shows again (#2332). */
function renderMergeHolds() {
  const list = $("#plan-merge-holds");
  if (!list || deferWhileHidden(list, renderMergeHolds)) return;
  const held = mergeHeldSteps();
  // The Release… button that has focus keeps it when the list is drawn again.
  const focused = document.activeElement?.closest?.("[data-release-hold]");
  const key = focused && list.contains(focused) ? focused.getAttribute("data-release-hold") : null;
  list.replaceChildren(...(held.length ? held.map(mergeHoldRow)
    : [el("li", { class: "muted small", text: "None held. To hold one, use Hold merge on its step's card in Tasks." })]));
  if (key) list.querySelector(`[data-release-hold="${CSS.escape(key)}"]`)?.focus();
  $("#plan-merge-holds-error").textContent = mergeHoldsError;
}

/** Your plans' pull request steps whose merge waits for the base branch's rules (#2496): the
 * rules their progress names, the approvals they still need, or GitHub's merge queue. */
function mergeRuleSteps() {
  const seen = new Set();
  return (state.tasks ?? []).filter((t) => {
    if (!t.pull_request || t.for_peer || t.finished_ms || t.status !== "running") return false;
    if (!t.progress?.merge_rules?.length && !approvalsNeeded(t.progress) && !inGithubQueue(t.progress)) return false;
    const key = `${t.plan ?? ""}:${t.step ?? t.id}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** Whether a pull request step still needs approvals its base branch requires (#1126). */
function approvalsNeeded(progress) {
  return Boolean(progress?.approvals && !progress.approvals.ready);
}

/** Whether the boss added a pull request step's pull request to GitHub's merge queue, which
 * its base branch's rules require (#2496): its place says so. */
function inGithubQueue(progress) {
  return Boolean(progress?.merge_queue?.startsWith("in GitHub's merge queue"));
}

/** A step waiting for the base branch's rules in the Merging card: its pull request (linked),
 * its plan and step, the rules it doesn't meet yet, the approvals it still needs, its place in
 * GitHub's merge queue, and how the boss merges it. */
function mergeRuleRow(t) {
  const progress = t.progress;
  const pull = progress.pull;
  const where = t.plan ? ` · plan ${t.plan}, step ${t.step}` : "";
  const since = progress.merge_queue_since_ms ? ` since ${stamp(progress.merge_queue_since_ms)}` : "";
  return el("li", { class: "merge-hold" },
    el("p", {},
      pull ? externalLink(pull.url, `#${pull.number}`, `Pull request #${pull.number}`) : `Task #${t.id}'s pull request`,
      where),
    progress.merge_rules?.length ? mergeRulesNode(progress.merge_rules) : null,
    approvalsNeeded(progress) ? approvalsNode(progress.approvals) : null,
    inGithubQueue(progress) ? el("p", { class: "task-progress merge-queue", text: `${progress.merge_queue}${since}` }) : null,
    progress.merge_method ? mergeMethodNode(progress.merge_method) : null);
}

function renderMergeRules() {
  const list = $("#plan-merge-rules");
  if (!list) return;
  const waiting = mergeRuleSteps();
  list.replaceChildren(...(waiting.length ? waiting.map(mergeRuleRow)
    : [el("li", { class: "muted small", text: "None waiting." })]));
}

/** Draws again what the Merging card says of the tasks: how many wait, which are held, and
 * which wait for the base branch's rules. */
function renderMergeCard() {
  if (deferUntilSettings(renderMergeCard)) return;
  renderMergeFreezeSetting();
  renderMergeHolds();
  renderMergeRules();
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
    body: `The boss merges it as soon as it's ready: CI passed and sign-offs approved.${all} Once it is merged it can't be held again; the step and its plan go on as they are.`,
    confirm: `Release hold on ${mergeHoldName(t)}`,
    irreversible: true,
    focusFallback: () => button() ?? (inline ? $("#plan-merge-holds-h") : holdButton()),
  }))) return;
  if (mergeReleases.has(key)) return;
  mergeReleases.add(key);
  if (inline) mergeHoldsError = "";
  renderTasks();
  // Drawn again, busy: it keeps the focus (#2670).
  button()?.focus();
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

// Lessons pull requests (#2462): each linked repository's open lessons pull request, as
// /api/lessons/pulls says (undefined while it loads), with who merges it and why it waits,
// and what each row's buttons are doing now, by folder.
let lessonsPulls;
let lessonsPullsLoad = 0;
let lessonsPullsError = "";
const lessonsActing = new Map();
// Why Check now or Follow it was refused, by pull request: `act`, and `text` in the agent's words.
const lessonsCheckErrors = new Map();
// How far the boss goes with a repair (#2816), as /api/lessons/pulls says: its most rounds, and
// its most rounds in a row that leave the head as it was.
let lessonsRepairLimits = null;

/** Who merges a lessons pull request under its repository's merge setting `mode`. */
function lessonsMergeSaid(mode) {
  return mode === "auto" ? "the boss, after an hour ready"
    : mode === "off" ? "you, on GitHub"
    : "the boss, once you approve";
}

async function loadLessonsPulls() {
  // A live update can overtake the refresh sent when Check now was accepted.
  const load = ++lessonsPullsLoad;
  try {
    const { pulls, repair } = await api("/api/lessons/pulls");
    if (load !== lessonsPullsLoad) return;
    lessonsPulls = pulls ?? [];
    lessonsRepairLimits = repair ?? null;
    lessonsPullsError = "";
  } catch (err) {
    if (load !== lessonsPullsLoad) return;
    lessonsPullsError = err.message;
  }
  renderLessonsPulls();
}

/** Whether lessons pull request `p` only waits for the boss to merge it at the commit its owner
 * approved (#3995): nothing is left to say of a repair from before that. */
function lessonsApproved(p) {
  const pull = p.pull_request;
  const state = pull.repair?.state;
  return Boolean(pull.approved) && p.merge !== "off" && !pull.repair_needed && state !== "assigned" && state !== "running";
}

/** Why lessons pull request `p` waits, for its row, its worker picker and its repository's
 * Lessons dialog: the boss's words when it last looked. While a worker can run a round its owner
 * asks for, they never say that none can (#3995), as a peer may have connected since: they name
 * Address now… and that worker, and keep the boss's warning of the skill's size. What marking a
 * peer yours brings follows the repair setting now, which may have changed since too. */
function lessonsWaitSaid(p) {
  const then = `mark a peer yours so ${p.repairs === "automatic" ? "repairs start by themselves" : "Address now… needs no confirmation"}`;
  const waiting = (p.pull_request.waiting ?? "")
    .replace(/mark a peer yours so (?:repairs start by themselves|Address now… needs no confirmation)/, then);
  const workers = p.workers ?? [];
  const worker = workers.find((w) => w.eligible) ?? workers.find((w) => w.confirm);
  const none = waiting.indexOf("no worker can repair it");
  if (none < 0 || !worker || !lessonsRepairWanted(p)) return waiting;
  const why = waiting.slice(0, none).replace(/[\s;:,.]+$/, "");
  const round = `Address now… runs one round on a worker you pick, such as ${peerShown(worker.name)}`;
  const trust = worker.eligible ? ""
    : `, after you confirm; or ${then} (that also grants it Microsoft 365 as you, knowledge topics and MCP servers)`;
  const size = /\. Warning: the development skill exceeds .*$/.exec(waiting)?.[0] ?? "";
  return `${why ? `${why}. ` : ""}${round}${trust}${size}`;
}

/** A commit `sha` in short, with the whole of it in its tooltip. */
function lessonsCommit(sha) {
  return el("span", { class: "mono", title: sha, text: String(sha).slice(0, 12) });
}

/** Lessons pull request `p`'s repair (#2816), as the Merging card shows it under its row: what
 * it is doing now (its worker and round, what the worker last said, and since when), or a
 * warning with why the boss stopped and what to do; the head the boss verified, the rounds in
 * a row that left it as it was and when the next one starts; and, where its owner approves the
 * merge, that the repaired head still needs their approval; and, after the boss restarted
 * (#2848), that its worker keeps the round running, waiting for the boss to come back, or that
 * the boss rejoined it. None without a repair, nor once its owner approved the merge. */
function lessonsRepairNodes(p) {
  const pull = p.pull_request;
  const r = pull.repair;
  if (!r || lessonsApproved(p)) return [];
  const limits = lessonsRepairLimits;
  const round = `Repair round ${r.round}${limits ? ` of ${limits.rounds}` : ""}`;
  const since = stamp(r.at_unix * 1000);
  const said = r.progress ? `: ${r.progress}` : "";
  const blocked = r.state === "blocked";
  const active = r.state === "assigned" || r.state === "running";
  // After the boss's restart (#2848): its worker keeps the round running until the boss
  // rejoins it there.
  const restart = !active ? ""
    : r.away_unix ? ` · ${r.worker} keeps it running, waiting for the boss to come back (since ${stamp(r.away_unix * 1000)})`
    : r.rejoined_unix ? ` · rejoined after the boss restarted, ${stamp(r.rejoined_unix * 1000)}`
    : "";
  // A last round that acted on nothing used up no round (#3188): its blocker says how many did,
  // and its row names none.
  const after = r.idle ? "" : ` after ${round.toLowerCase()}`;
  const ended = r.idle ? `${r.worker}'s round` : `${round} by ${r.worker}`;
  const status = blocked
    ? [el("strong", { text: "Warning: " }), `left to you${after} by ${r.worker}: ${r.blocker ?? "the boss stopped repairing it"}`]
    : [({
      assigned: `${round}: sent to ${r.worker}, since ${since}`,
      running: `${round}: ${r.worker} repairing it${said}`,
      ended: `${ended} ended${said}${pull.asking ? "" : " · the boss checks its head when it next looks"}`,
      waiting: `${ended} ended${said}`,
    }[r.state] ?? `${round} by ${r.worker}: ${r.state}`) + restart];
  const head = ["Verified head ", lessonsCommit(r.head)];
  if (r.tries) {
    const most = limits ? ` of ${limits.tries}` : "";
    head.push(` · ${r.tries}${most} ${r.tries === 1 && !limits ? "round" : "rounds"} in a row left it as it was`);
  }
  const retry = r.retry_unix * 1000;
  // Waiting for its owner to pick a worker, no next round starts by itself (#3995).
  if (r.state === "waiting" && !pull.asking && !pull.waits_for_worker) {
    head.push(retry > Date.now() ? ` · next round not before ${stamp(retry)}` : " · next round when the boss next looks");
  }
  // Under ask, the head a repair ends on merges only once its owner approves it there.
  const approval = p.merge !== "ask" || blocked ? null
    : pull.asking && pull.asked ? ["Repaired: its merge waits for your approval at commit ", lessonsCommit(pull.asked)]
    : ["Its merge still needs your approval: the boss asks once the repaired head is ready, and merges only that head"];
  return [
    el("p", {
      class: `small lessons-repair-line ${blocked ? "warn-text" : "muted"}`, "data-lessons-repair": p.name,
      title: `Since ${since}`,
    }, ...status),
    el("p", { class: "muted small lessons-repair-line", "data-lessons-repair-head": p.name }, ...head),
    approval ? el("p", { class: "muted small lessons-repair-line", "data-lessons-repair-approval": p.name }, ...approval) : null,
  ];
}

/** Lessons pull request `p` in the Merging card: the pull request (linked) and its repository,
 * the peer that says it opened it if the boss took it over from one (#4732), who merges it, or
 * the commit its owner approved, and why it waits, Address now… while it needs a repair and none
 * runs, Approve merge… when the boss asks, and Hold or Release… unless its owner merges it.
 * Needs you goes to the row itself, so it can take the focus. A compaction the boss only watches
 * offers Decline… instead, with the boss's notice of why it isn't followed and about fitting new
 * lessons, and Follow it when its branch is this boss's (#4460). Follow it also shows for one
 * left to a boss that its owner no longer marks as their own (#4732). */
function lessonsPullRow(p) {
  const pull = p.pull_request;
  const name = `#${pull.number} of ${p.repository}`;
  const acting = lessonsActing.get(p.name);
  let waiting = lessonsWaitSaid(p);
  const merge = [];
  if (lessonsApproved(p)) {
    // The boss's own words for an approved merge join the line that says the commit.
    const next = /^approved: (.+)$/.exec(waiting)?.[1];
    if (next) waiting = "";
    merge.push(`Approved at commit ${pull.approved.slice(0, 12)}: ${next ?? "the boss merges it once it's ready"}`);
  } else {
    merge.push(`Merged by ${lessonsMergeSaid(p.merge)}`);
  }
  // The commit whose merge the boss asks to approve: the one to review on GitHub.
  if (pull.asking && pull.asked) merge.push(`at commit ${pull.asked.slice(0, 12)}`);
  // What the boss last said it waits for covers a hold; before it looks, the hold shows.
  const why = [];
  if (waiting) why.push(waiting);
  else if (pull.held) why.push(`held by ${pull.held}`);
  if (pull.next_look) why.push(`Looks again ${stamp(Date.parse(pull.next_look))}`);
  const checkWord = acting === "check" ? "Checking…" : "Check now";
  const refused = lessonsCheckErrors.get(pull.url);
  // Followed since, as at the boss's own look: why Follow it was refused no longer holds.
  const error = refused?.act === "follow" && !pull.can_decline && !pull.can_follow ? "" : refused?.text;
  const approving = acting === "approve";
  const declineWord = acting === "decline" ? "Declining…" : "Decline…";
  const followWord = acting === "follow" ? "Following…" : "Follow it";
  const holding = acting === "hold" || acting === "release";
  const held = Boolean(pull.held);
  const holdWord = holding ? (held ? "Releasing" : "Holding") : held ? "Release" : "Hold";
  return el("li", { class: "merge-hold", tabindex: "-1", "data-lessons-row": p.name },
    el("p", {}, externalLink(pull.url, `#${pull.number}`, `Lessons pull request ${name}`), ` · ${p.repository}`),
    pull.opened_by ? el("p", {
      class: "muted small", text: `Opened by your own peer ${pull.opened_by}, on that peer's word`,
    }) : null,
    pull.can_decline ? null : el("p", { class: "muted small", text: merge.join(" · ") }),
    why.length ? el("p", { class: "muted small lessons-wait", text: why.join(" · ") }) : null,
    pull.can_decline || pull.can_follow ? el("p", { class: "muted small" },
      pull.can_decline ? "Merge or close it on GitHub. Decline closes it without merging and lets new lessons fit. " : "",
      pull.can_follow ? "Follow it has the boss check the branch's current commit, then repair the pull request as your repair setting says. The boss merges it only once you approve." : "") : null,
    ...lessonsRepairNodes(p),
    el("div", { class: "row-actions" },
      lessonsRepairWanted(p) ? el("button", {
        type: "button", class: "btn small", "data-repair-lessons": p.name,
        "aria-label": `Address now… lessons pull request ${name}`,
        ...drawnBusy(acting),
        onclick: (e) => openLessonsRepair(p, e.currentTarget),
      }, "Address now…") : null,
      !pull.can_decline && (pull.asking || approving) ? el("button", {
        type: "button", class: "btn small", "data-approve-lessons": p.name,
        "aria-label": approving ? `Approving the merge of ${name}` : `Approve merge of ${name}`,
        ...drawnBusy(acting),
        onclick: () => approveLessonsMerge(p),
      }, approving ? "Approving…" : "Approve merge…") : null,
      pull.can_follow ? el("button", {
        type: "button", class: "btn small", "data-follow-lessons": p.name,
        "aria-label": `${followWord}: lessons compaction ${name}`,
        ...drawnBusy(acting),
        onclick: () => followLessonsCompaction(p),
      }, followWord) : null,
      pull.can_decline ? el("button", {
        type: "button", class: "btn small", "data-decline-lessons": p.name,
        "aria-label": `${declineWord} lessons compaction ${name}`,
        ...drawnBusy(acting),
        onclick: () => declineLessonsCompaction(p),
      }, declineWord) : null,
      !pull.can_decline && (p.merge !== "off" || held) ? el("button", {
        type: "button", class: "btn small", "data-hold-lessons": p.name,
        "aria-label": `${holdWord} ${name}`,
        ...drawnBusy(acting),
        onclick: () => holdLessonsPull(p, !held),
      }, holding ? `${holdWord}…` : held ? "Release…" : "Hold") : null,
      el("button", {
        type: "button", class: "btn small", "data-check-lessons": p.name,
        "aria-label": `${checkWord} lessons pull request ${name}`,
        ...drawnBusy(acting),
        onclick: () => checkLessonsPull(p),
      }, checkWord)),
    error ? el("p", { class: "form-error", role: "alert", text: error }) : null);
}

function renderLessonsPulls() {
  const list = $("#lessons-pulls");
  if (!list) return;
  // The button, or the row, that has focus keeps it when the list is drawn again.
  const marks = ["data-approve-lessons", "data-follow-lessons", "data-decline-lessons", "data-hold-lessons", "data-repair-lessons", "data-check-lessons", "data-lessons-row"];
  const focused = document.activeElement?.closest?.(marks.map((m) => `[${m}]`).join(", "));
  const mark = focused && list.contains(focused) ? marks.find((m) => focused.hasAttribute(m)) : null;
  const key = mark ? focused.getAttribute(mark) : null;
  list.replaceChildren(...(lessonsPulls === undefined ? [el("li", { class: "muted small", text: "Loading…" })]
    : lessonsPulls.length ? lessonsPulls.map(lessonsPullRow)
    : [el("li", { class: "muted small", text: "None open." })]));
  if (key) {
    const drawn = (m) => list.querySelector(`[${m}="${CSS.escape(key)}"]`);
    // Follow it goes once the boss follows the pull request: its row says so.
    (drawn(mark) ?? (mark === "data-follow-lessons" ? drawn("data-lessons-row") : null) ?? $("#lessons-pulls-h"))?.focus();
  }
  $("#lessons-pulls-error").textContent = lessonsPullsError;
}

/** Goes to the row of repository folder `name`'s lessons pull request on Settings › GitHub and
 * the tracker, in view and focused, or to its list's heading once it has none. Settings reads
 * the list as its section shows (#3182): the heading has the focus until the row is there. */
function showLessonsPull(name) {
  const go = (node) => {
    node?.scrollIntoView?.({ block: "nearest" });
    node?.focus();
  };
  const show = async () => {
    const row = () => $("#lessons-pulls")?.querySelector(`[data-lessons-row="${CSS.escape(name)}"]`);
    const heading = $("#lessons-pulls-h");
    go(row() ?? heading);
    if (row()) return;
    await settingsRead("lessons");
    if (document.activeElement === heading && row()) go(row());
  };
  if (location.hash === "#settings/github") {
    show();
    return;
  }
  // After Settings' own listener, which moves the focus to the section's heading.
  window.addEventListener("hashchange", show, { once: true });
  location.hash = "#settings/github";
}

/** Does `act` on lessons pull request `p` by `request` (its path and options), after `ask`
 * says yes: its button says so meanwhile, `done` goes in a toast, and a refusal shows on
 * the row for Check now and Follow it, under the list otherwise or once the row is gone. `key`
 * names the request's idempotency key (requestKey), let go once it succeeds. */
async function lessonsPullAct(p, act, { ask, request, done, mark, key = null }) {
  if (lessonsActing.has(p.name)) return;
  const button = () => document.querySelector(`[${mark}="${CSS.escape(p.name)}"]`);
  if (ask && !(await ask(() => button() ?? $("#lessons-pulls-h")))) return;
  if (lessonsActing.has(p.name)) return;
  lessonsActing.set(p.name, act);
  lessonsCheckErrors.delete(p.pull_request.url);
  lessonsPullsError = "";
  renderLessonsPulls();
  let refused = "";
  try {
    const result = await api(...request);
    if (key) requestKey(key, true);
    toast(done instanceof Function ? done(result) : done);
  } catch (err) {
    refused = err.message;
  } finally {
    lessonsActing.delete(p.name);
    await loadLessonsPulls();
    if (refused) {
      const onRow = act === "check" || act === "follow";
      if (onRow && lessonsPulls?.some((row) => row.pull_request.url === p.pull_request.url)) {
        lessonsCheckErrors.set(p.pull_request.url, { act, text: refused });
      } else {
        lessonsPullsError = refused;
      }
      renderLessonsPulls();
    }
    if (!["check", "decline", "follow"].includes(act)) (button() ?? $("#lessons-pulls-h"))?.focus();
  }
}

function checkLessonsPull(p) {
  return lessonsPullAct(p, "check", {
    mark: "data-check-lessons",
    request: ["/api/lessons/pulls/check", { method: "POST", body: JSON.stringify({ repo: p.repository }) }],
    done: ({ started }) => `${started ? "Checking" : "Already checking"} lessons pull request #${p.pull_request.number} of ${p.repository}`,
  });
}

/** Approves the merge the boss asks for of lessons pull request `p` at the commit its row
 * shows, after asking: the boss merges it if it is still ready at that commit, and the agent
 * refuses when the boss asks about another one now. */
function approveLessonsMerge(p) {
  const name = `#${p.pull_request.number} of ${p.repository}`;
  const head = p.pull_request.asked ?? "";
  // An idempotency key, the same for each try until one succeeds: a retry can't approve twice.
  const key = `lessons-approve:${p.name}:${head}`;
  return lessonsPullAct(p, "approve", {
    mark: "data-approve-lessons",
    key,
    ask: (focusFallback) => confirmDialog({
      title: `Approve the merge of lessons pull request ${name}?`,
      body: `The boss merges it at commit ${head.slice(0, 12)} if it is still ready there: its checks passed, nothing holds it and it changes only lessons. A lesson line that fails the lesson checks is removed first.`,
      confirm: "Approve merge",
      irreversible: true,
      focusFallback,
    }),
    request: [`/api/repos/${encodeURIComponent(p.name)}/lessons/approve`, {
      method: "POST", headers: { "Idempotency-Key": requestKey(key) }, body: JSON.stringify({ head }),
    }],
    done: `Approved: the boss merges lessons pull request ${name} once it is still ready`,
  });
}

/** Has the boss follow compaction `p`, which it only watches, from its branch's head (#4460). It
 * asks nothing first: Hold stops the boss again, and a merge still needs its owner's approval.
 * The agent refuses one whose branch isn't this boss's, with the reason. */
function followLessonsCompaction(p) {
  const { url } = p.pull_request;
  const key = `lessons-follow:${url}`;
  return lessonsPullAct(p, "follow", {
    mark: "data-follow-lessons",
    key,
    request: [`/api/repos/${encodeURIComponent(p.name)}/lessons/follow`, {
      method: "POST", headers: { "Idempotency-Key": requestKey(key) }, body: JSON.stringify({ url }),
    }],
    done: ({ notice }) => notice,
  });
}

function declineLessonsCompaction(p) {
  const { number, url } = p.pull_request;
  const name = `#${number} of ${p.repository}`;
  const key = `lessons-decline:${url}`;
  return lessonsPullAct(p, "decline", {
    mark: "data-decline-lessons",
    key,
    ask: (focusFallback) => confirmDialog({
      title: `Decline lessons compaction ${name}?`,
      body: "The boss comments on the pull request and closes it on GitHub without merging. Waiting lessons stay in the queue. New lessons are fitted while space remains.",
      confirm: "Decline compaction",
      irreversible: true,
      focusFallback,
    }),
    request: [`/api/repos/${encodeURIComponent(p.name)}/lessons/decline`, {
      method: "POST", headers: { "Idempotency-Key": requestKey(key) }, body: JSON.stringify({ url }),
    }],
    done: ({ notice }) => notice,
  });
}

/** Holds lessons pull request `p` (`held`), so that the boss doesn't merge it, or releases it
 * after asking. */
function holdLessonsPull(p, held) {
  const name = `#${p.pull_request.number} of ${p.repository}`;
  return lessonsPullAct(p, held ? "hold" : "release", {
    mark: "data-hold-lessons",
    ask: held ? null : (focusFallback) => confirmDialog({
      title: `Release lessons pull request ${name}?`,
      body: `The boss merges it once it's ready, as its repository's merge setting says: ${lessonsMergeSaid(p.merge)}.`,
      confirm: `Release pull request #${p.pull_request.number}`,
      irreversible: true,
      focusFallback,
    }),
    request: [`/api/repos/${encodeURIComponent(p.name)}/lessons/hold`, { method: "PUT", body: JSON.stringify({ held }) }],
    done: held ? `Held lessons pull request ${name}: the boss doesn't merge it until you release it`
      : `Released lessons pull request ${name}`,
  });
}

// Address now (#2854, #2889): the lessons pull request whose repair round the worker picker
// starts, the row's button that opened it, the peer that isn't its owner's own that the
// confirmation asks about, and how many times the picker opened: an answer to a picker since
// closed or opened again leaves the dialogs alone.
const lessonsRepair = { pull: null, opener: null, worker: null, opened: 0 };

/** Whether its owner may ask for a repair round of lessons pull request `p` now: the boss
 * found it needs a repair when it last looked, nothing holds it, no round is sent or running,
 * and it hasn't had its most rounds yet, whatever state its last one is in. The agent refuses
 * in its own words otherwise. */
function lessonsRepairWanted(p) {
  const pull = p.pull_request;
  const r = pull.repair;
  if (!pull.repair_needed || pull.held) return false;
  if (r && (r.state === "assigned" || r.state === "running")) return false;
  const rounds = lessonsRepairLimits?.rounds;
  return !(r && rounds && r.round >= rounds);
}

/** Peer `w` in the worker picker, as a choice: one that may repair it, one that isn't its
 * owner's own but misses nothing else (they confirm it for this round), or, disabled, one that
 * misses something else, with what in the agent's words. */
function lessonsRepairChoice(w, checked) {
  const folder = w.folder ?? "a folder linked to it";
  const said = w.confirm ? `shares ${folder} but isn't yours: you confirm it for this round first` : w.said;
  return el("label", { class: "check" },
    el("input", {
      type: "radio", name: "lessons-repair-worker", value: w.name,
      checked: checked || undefined, disabled: !(w.eligible || w.confirm),
    }),
    el("span", {}, el("strong", { text: peerShown(w.name) }), ` ${said}`));
}

/** Opens the worker picker of lessons pull request `p` from `opener`, its row's Address now…:
 * the workers that may repair it first, the first of them picked, then each other connected
 * peer with the condition it misses. */
function openLessonsRepair(p, opener) {
  prepareDialog("#lessons-repair-dialog");
  const pull = p.pull_request;
  Object.assign(lessonsRepair, { pull: p, opener, worker: null, opened: lessonsRepair.opened + 1 });
  $("#lessons-repair-h").textContent = `Address lessons pull request #${pull.number} of ${p.repository} now`;
  $("#lessons-repair-why").textContent = pull.waiting ? `It waits: ${lessonsWaitSaid(p)}` : "Its checks failed or a review asked for changes.";
  const workers = p.workers ?? [];
  const first = workers.find((w) => w.eligible);
  $("#lessons-repair-workers").replaceChildren(...(workers.length
    ? workers.map((w) => lessonsRepairChoice(w, w === first))
    : [el("p", { class: "muted small", text: "None of your peers that could repair it is connected." })]));
  $("#lessons-repair-error").textContent = "";
  $("#lessons-repair-dialog").showModal();
  ($("#lessons-repair-workers").querySelector("input:checked") ?? $("#lessons-repair-submit")).focus();
}

/** Starts a repair round on the picked worker: a peer that isn't its owner's own asks them
 * first. */
async function submitLessonsRepair(e) {
  e.preventDefault();
  const p = lessonsRepair.pull;
  const button = $("#lessons-repair-submit");
  if (!p || buttonBusy(button)) return;
  const picked = $("#lessons-repair-workers").querySelector("input:checked");
  const worker = picked ? (p.workers ?? []).find((w) => w.name === picked.value) : null;
  if (worker && !worker.eligible && worker.confirm) {
    openLessonsRepairConfirm(worker);
    return;
  }
  await startLessonsRepair(worker?.name ?? null, false, button);
}

/** Asks its owner to confirm peer `w`, which isn't theirs, for this round: what it does with
 * it, or Mark yours… on its allowlist entry. */
function openLessonsRepairConfirm(w) {
  prepareDialog("#lessons-repair-confirm-dialog");
  const p = lessonsRepair.pull;
  const peer = peerShown(w.name);
  lessonsRepair.worker = w;
  $("#lessons-repair-confirm-h").textContent = `Let ${peer} repair #${p.pull_request.number} of ${p.repository} though it isn't yours?`;
  $("#lessons-repair-confirm-body").textContent = `${peer} isn't yours. For this round only, it pushes to the lessons pull request's branch with its own GitHub account, under the lessons-only scope checks and the merge gate. It gets no other round by itself.`;
  $("#lessons-repair-confirm-ok").textContent = `Run this round on ${peer}`;
  $("#lessons-repair-confirm-dialog").showModal();
  $("#lessons-repair-confirm-cancel").focus();
}

/** Starts a repair round of the picker's lessons pull request on `worker` (null: the first
 * that may), `confirm` once its owner confirmed a peer that isn't theirs, `button` busy
 * meanwhile. Started, the dialogs close and its row follows the round as an automatic one; a
 * refusal shows in the picker in the agent's words, and one that asks to confirm the peer opens
 * the confirmation. Once the picker it was sent from closed, or opened again, its row still
 * follows the round, and a refusal shows as a toast. */
async function startLessonsRepair(worker, confirm, button) {
  const p = lessonsRepair.pull;
  const pull = p.pull_request;
  const opened = lessonsRepair.opened;
  const stale = () => opened !== lessonsRepair.opened || !$("#lessons-repair-dialog").open;
  $("#lessons-repair-error").textContent = "";
  let answer;
  try {
    answer = await busyButton(button, "Starting…", () => api(`/api/lessons/pulls/${pull.number}/repair`, {
      method: "POST",
      body: JSON.stringify({ repository: p.name, ...(worker ? { worker } : {}), ...(confirm ? { confirm: true } : {}) }),
    }));
  } catch (err) {
    if (stale()) {
      toast(err.message, "error");
      return;
    }
    if (err.status === 409 && err.body?.confirm === true && worker && !confirm) {
      openLessonsRepairConfirm((p.workers ?? []).find((w) => w.name === worker) ?? { name: worker });
      return;
    }
    if ($("#lessons-repair-confirm-dialog").open) $("#lessons-repair-confirm-dialog").close();
    $("#lessons-repair-error").textContent = err.message;
    $("#lessons-repair-submit").focus({ preventScroll: true });
    return;
  }
  if (answer === undefined) return;
  const started = answer.started;
  const current = !stale();
  if (current) {
    if ($("#lessons-repair-confirm-dialog").open) $("#lessons-repair-confirm-dialog").close();
    $("#lessons-repair-dialog").close();
  }
  toast(started
    ? `Repair round ${started.round} of lessons pull request #${pull.number} of ${p.repository} started on ${peerShown(started.worker)}`
    : `A repair round of lessons pull request #${pull.number} of ${p.repository} started`);
  await loadLessonsPulls();
  // Its row follows the round now, without Address now….
  if (current && !$("#lessons-pulls").contains(document.activeElement)) $("#lessons-pulls-h").focus();
}

/** Mark yours…: opens the allowlist entry of the peer the confirmation asks about, on its "This
 * is one of my own machines or agents" box, instead of running the round; the boss never marks
 * it by itself. */
function markLessonsRepairPeerYours() {
  const w = lessonsRepair.worker;
  const entry = (state.trusted ?? []).find((t) => t.id === w?.id) ?? (state.trusted ?? []).find((t) => t.name === w?.name);
  const opener = lessonsRepair.opener;
  $("#lessons-repair-confirm-dialog").close();
  $("#lessons-repair-dialog").close();
  if (!entry) {
    location.hash = "#settings/peers";
    return;
  }
  openGrantDialog(entry, opener?.isConnected ? opener : $("#lessons-pulls-h"));
  $("#add-own").focus();
}

function initLessonsRepair() {
  onDialogReady("#lessons-repair-dialog", () => {
    $("#lessons-repair-form").addEventListener("submit", submitLessonsRepair);
    $("#lessons-repair-cancel").addEventListener("click", () => $("#lessons-repair-dialog").close());
  });
  onDialogReady("#lessons-repair-confirm-dialog", () => {
    $("#lessons-repair-confirm-cancel").addEventListener("click", () => $("#lessons-repair-confirm-dialog").close());
    $("#lessons-repair-confirm-ok").addEventListener("click", (e) => startLessonsRepair(lessonsRepair.worker?.name, true, e.currentTarget));
    $("#lessons-repair-confirm-mark").addEventListener("click", markLessonsRepairPeerYours);
  });
  // Back to the picker's button, or to the row's Address now… (drawn again by then, found by
  // its folder), else the list's heading.
  $("#lessons-repair-confirm-dialog").addEventListener("close", () => {
    if ($("#lessons-repair-dialog").open) $("#lessons-repair-submit").focus({ preventScroll: true });
  });
  $("#lessons-repair-dialog").addEventListener("close", () => {
    const name = lessonsRepair.pull?.name ?? "";
    const back = lessonsRepair.opener?.isConnected ? lessonsRepair.opener
      : document.querySelector(`[data-repair-lessons="${CSS.escape(name)}"]`);
    (back ?? $("#lessons-pulls-h"))?.focus({ preventScroll: Boolean(back) });
  });
}

/** Only GitHub repositories support automatic releases and taking over bots' pull requests. */
function linkedGithubRepos() {
  return (github?.repos ?? []).filter((r) => {
    const h = String(r.host ?? "").trim().toLowerCase();
    return r.name && !(h === "dev.azure.com" || h === "ssh.dev.azure.com" || h.endsWith(".visualstudio.com"));
  });
}

/** Read only the repository being edited. A refresh of GitHub's branches keeps its form. */
function renderReleaseRepos() {
  const list = $("#release-auto-repos");
  if (!list) return;
  const repos = linkedGithubRepos();
  reconcileList(list, repos, {
    key: (r) => JSON.stringify([r.name, r.host, r.slug]),
    create: releaseRepoRow,
  });
  if (!repos.length) list.append(el("li", { class: "muted small", text: "Link a repository on the GitHub card first." }));
}

function releaseRepoRow(repo) {
  const path = `/api/repos/${encodeURIComponent(repo.name)}/release-auto`;
  const error = el("p", { class: "form-error", role: "alert" });
  const name = el("span", { class: "repo-settings-name mono", id: `release-repo-${encodeURIComponent(repo.name)}` },
    `${repo.slug} · ${repo.name}`);
  const edit = el("button", { type: "button", class: "btn small", "aria-describedby": name.id }, "Edit releases");
  const row = el("li", { class: "repo-settings-row", "data-repo": repo.name },
    name, edit, error);
  edit.addEventListener("click", async () => {
    if (buttonBusy(edit)) return;
    error.textContent = "";
    try {
      const settings = await busyButton(edit, "Loading…", () => api(path));
      if (!row.isConnected) return;
      const form = releaseSettingsForm(repo, path, settings, error, edit);
      row.append(form);
      if (document.activeElement === edit) form.querySelector("input").focus();
      edit.hidden = true;
    } catch (err) {
      error.textContent = err.message;
    }
  });
  return row;
}

/** What a protected repository's release choice says under it (#4742): who allowed it and when,
 * or that its releases are refused. */
function protectedReleaseSaid(settings) {
  if (!settings.protected_allowed) {
    return "Off by default: releases of this repository are refused until its owner allows them here, which also turns automatic releases on. The profile's GitHub account needs the admin or maintain role there.";
  }
  const when = settings.protected_at ? `, ${stamp(settings.protected_at)}` : "";
  return `Allowed by ${settings.protected_by || "its owner"}${when}. Turning this or automatic releases off takes it back before the boss's next write, even in the middle of a release.`;
}

function releaseSettingsForm(repo, path, settings, error, edit) {
  const id = `release-auto-${encodeURIComponent(repo.name)}`;
  const enabled = el("input", { type: "checkbox", checked: settings.enabled });
  const trigger = el("select", { id: `${id}-trigger` },
    el("option", { value: "after" }, "After N merged items"),
    el("option", { value: "after-set" }, "After a set finishes"),
    el("option", { value: "urgent" }, "As soon as a P0 or P1 merges"),
    el("option", { value: "schedule" }, "On a schedule"));
  const count = el("input", { type: "number", id: `${id}-count`, min: 1, max: 4294967295, value: settings.trigger.after });
  const schedule = el("input", { type: "text", id: `${id}-schedule`, value: settings.trigger.schedule,
    "aria-describedby": `${id}-hint` });
  const numberField = el("div", { class: "field" }, el("label", { for: count.id }, "Number of merged items"), count);
  const scheduleField = el("div", { class: "field" }, el("label", { for: schedule.id }, "Schedule"), schedule,
    el("span", { class: "muted small", id: `${id}-hint` }, "Use a plan schedule in the boss's local time, for example weekdays 08:30."));
  trigger.value = settings.trigger.after ? "after" : settings.trigger.schedule ? "schedule" : settings.trigger;
  function showTrigger() {
    numberField.hidden = trigger.value !== "after";
    scheduleField.hidden = trigger.value !== "schedule";
  }
  trigger.addEventListener("change", showTrigger);
  showTrigger();
  error.id = `${id}-error`;
  const allow = settings.protected
    ? el("input", { type: "checkbox", checked: Boolean(settings.protected_allowed),
      "aria-describedby": `${id}-protected ${error.id}` })
    : null;
  // The agent keeps the two together: allowing it turns releases on, either one off turns both off.
  allow?.addEventListener("change", () => { enabled.checked = allow.checked; });
  enabled.addEventListener("change", () => { if (allow && !enabled.checked) allow.checked = false; });
  // Last, so that a refusal shows right under it.
  const protectedField = allow && el("div", { class: "field" },
    el("label", { class: "check" }, allow, "Let the boss release this protected repository"),
    el("span", { class: "muted small", id: `${id}-protected` }, protectedReleaseSaid(settings)));
  const cancel = el("button", { type: "button", class: "btn small", onclick: close }, "Cancel");
  const save = el("button", { type: "submit", class: "btn small primary" }, "Save release settings");
  const fields = el("fieldset", { class: "field" },
    el("legend", { class: "visually-hidden" }, repo.slug),
    el("label", { class: "check" }, enabled, "Enable automatic releases"),
    el("div", { class: "field" }, el("label", { for: trigger.id }, "Release trigger"), trigger),
    numberField, scheduleField, protectedField);
  const form = el("form", { novalidate: true, onsubmit: submit }, fields, error,
    el("div", { class: "form-actions" }, cancel, save));
  function close() {
    const focused = form.contains(document.activeElement);
    form.after(error);
    form.remove();
    error.textContent = "";
    edit.hidden = false;
    if (focused) edit.focus();
  }
  function problems() {
    const n = Number(count.value);
    if (trigger.value === "after" && (!Number.isInteger(n) || n < 1 || n > 4294967295)) {
      return [{ field: count, text: "Enter a whole number from 1 to 4294967295." }];
    }
    if (trigger.value === "schedule" && !schedule.value.trim()) {
      return [{ field: schedule, text: "Enter a schedule." }];
    }
    return [];
  }
  async function submit(event) {
    event.preventDefault();
    if (buttonBusy(save)) return;
    error.textContent = "";
    if (!formReady(form, problems)) return;
    const change = {
      enabled: enabled.checked,
      trigger: trigger.value === "after" ? { after: Number(count.value) }
        : trigger.value === "schedule" ? { schedule: schedule.value.trim() } : trigger.value,
    };
    if (allow && allow.checked !== Boolean(settings.protected_allowed)) {
      if (JSON.stringify(change.trigger) === JSON.stringify(settings.trigger)) delete change.trigger;
      // Turning releases off takes the permission back by itself, from any session.
      if (enabled.checked) change.allow_protected = allow.checked;
    }
    const automatic = "The boss can start a bump plan as soon as the trigger is met. It signs off only matching version changes in Cargo.toml and Cargo.lock. After merge and passing checks it can tag the commit, publish the release and upgrade the boss when idle.";
    let ask = null;
    if (change.allow_protected) {
      ask = {
        title: `Let the boss release ${repo.slug}, a protected repository?`,
        body: `The boss will then tag, publish and deploy ${repo.slug} by itself. A published release can't be taken back. ${automatic}`,
        confirm: `Allow releases of ${repo.slug}`,
        irreversible: true,
      };
    } else if (change.enabled) {
      ask = {
        title: `Allow automatic releases for ${repo.slug}?`, body: automatic, confirm: "Allow automatic releases",
        irreversible: true,
      };
    }
    if (ask && !(await confirmDialog(ask))) return;
    if (!form.isConnected) return;
    const restore = holdButtons([cancel]);
    if (fields.contains(document.activeElement)) save.focus();
    fields.disabled = true;
    try {
      const saved = await busyButton(save, "Saving…", () => api(path, { method: "PUT", body: JSON.stringify(change) }));
      close();
      const permission = Boolean(saved.protected_allowed) === Boolean(settings.protected_allowed) ? ""
        : `; releasing this protected repository: ${saved.protected_allowed ? "allowed" : "refused"}`;
      toast(`Automatic releases for ${repo.slug}: ${saved.enabled ? "on" : "off"}${permission}`);
    } catch (err) {
      error.textContent = err.message;
    } finally {
      fields.disabled = false;
      restore();
    }
  }
  return form;
}

// Dependency bots' pull requests (#2529): for each linked GitHub repository, the switch that lets
// the boss take over its Dependabot and Renovate pull requests whose CI fails and merge those
// whose CI passes after a review, and what it did with each, as /api/deps/pulls says (undefined
// while it loads). It names only the repositories
// that are on or have pull requests it handled: the other linked ones are off, with none. The
// switches saving now, by folder, and the take-overs under way, by `folder:number`.
let depsRepos;
let depsReposError = "";
const depsSwitching = new Set();
const depsTaking = new Set();

async function loadDepsPulls() {
  try {
    const { repos } = await api("/api/deps/pulls");
    depsRepos = repos ?? [];
    depsReposError = "";
  } catch (err) {
    depsReposError = err.message;
  }
  renderDepsRepos();
}

/** The repositories the Merging card lists for dependency bots: each linked GitHub repository,
 * in the GitHub card's order, as the agent says of it, else off with none handled; then any
 * other the agent names. */
function depsRows() {
  const said = new Map((depsRepos ?? []).map((r) => [r.name, r]));
  const rows = linkedGithubRepos()
    .map((r) => said.get(r.name) ?? { name: r.name, repository: r.slug, on: false, pulls: [] });
  const listed = new Set(rows.map((r) => r.name));
  return [...rows, ...(depsRepos ?? []).filter((r) => !listed.has(r.name))];
}

/** What the boss did with bot pull request `p` of a repository whose switch is `on`. */
function depsPullSaid(p, on) {
  if (p.state === "waiting" || p.state === "held") return `Waits for you: ${p.why}`;
  if (p.state === "taking") return `Drafting the plan that takes it over, since ${stamp(p.at_ms)}`;
  if (p.state === "taken") return `Taken over by plan ${p.plan} (run ${p.run}) · ${stamp(p.at_ms)}`;
  if (p.state === "failed") {
    return `Couldn't take it over: ${p.why} · ${stamp(p.at_ms)}${on ? " · the boss tries again 6 hours later" : ""}`;
  }
  if (p.state === "merged") return `Merged by the boss at ${String(p.head).slice(0, 12)} · ${stamp(p.at_ms)}`;
  if (p.state === "queued") return `In GitHub's merge queue at ${String(p.head).slice(0, 12)}, added by the boss · ${stamp(p.at_ms)}`;
  if (p.state === "rebasing") return `Behind its base branch at ${String(p.head).slice(0, 12)}: the boss asked ${p.bot} to rebase it · ${stamp(p.at_ms)}`;
  return "";
}

/** Bot pull request `p` of repository `r`: linked, with its bot and title, what the boss did
 * with it, and Take over… when it waits for its owner or couldn't be taken over. */
function depsPullRow(r, p) {
  const key = `${r.name}:${p.number}`;
  const name = `#${p.number} of ${r.repository}`;
  const taking = depsTaking.has(key);
  const offer = taking || p.state === "waiting" || p.state === "held" || p.state === "failed";
  return el("li", { class: "merge-hold" },
    el("p", {}, externalLink(p.url, `#${p.number}`, `${p.bot}'s pull request ${name}`), ` · ${p.bot} · ${p.title}`),
    el("p", { class: "muted small", text: depsPullSaid(p, r.on) }),
    offer ? el("button", {
      type: "button", class: "btn small", "data-take-deps": key,
      "aria-label": taking ? `Taking over ${name}` : `Take over ${name}`,
      ...drawnBusy(taking),
      onclick: () => takeDepsPull(r, p),
    }, taking ? "Taking over…" : "Take over…") : null);
}

/** Linked repository `r` in the Merging card: its switch, which says whether it is on, and the
 * bot pull requests the boss handled. */
function depsRepoRow(r) {
  const saving = depsSwitching.has(r.name);
  const stateId = `deps-state-${r.name}`;
  return el("li", { class: "deps-repo" },
    el("button", {
      type: "button", role: "switch", class: "merge-switch", "data-deps-switch": r.name,
      "aria-checked": String(Boolean(r.on)), "aria-describedby": `${stateId} deps-repos-hint`,
      ...drawnBusy(saving),
      onclick: () => switchDeps(r),
    }, `Take over ${r.repository}'s bot pull requests`),
    el("p", {
      class: "small merge-state", id: stateId,
      text: saving ? "Saving…" : r.on ? "On: failing ones are taken over and passing ones merged after a review; major version updates wait for you" : "Off",
    }),
    r.pulls?.length
      ? el("ul", { class: "merge-holds", "aria-label": `Bot pull requests of ${r.repository}` }, ...r.pulls.map((p) => depsPullRow(r, p)))
      : null);
}

function renderDepsRepos() {
  const list = $("#deps-repos");
  if (!list) return;
  // The control that has focus keeps it when the list is drawn again.
  const focused = document.activeElement?.closest?.("[data-deps-switch], [data-take-deps]");
  const mark = focused && list.contains(focused)
    ? (focused.hasAttribute("data-deps-switch") ? "data-deps-switch" : "data-take-deps") : null;
  const key = mark ? focused.getAttribute(mark) : null;
  const rows = depsRows();
  list.replaceChildren(...(rows.length ? rows.map(depsRepoRow)
    : depsRepos === undefined && !depsReposError ? [el("li", { class: "muted small", text: "Loading…" })]
    : [el("li", { class: "muted small", text: "No linked GitHub repository yet: link one on the GitHub card." })]));
  if (key) list.querySelector(`[${mark}="${CSS.escape(key)}"]`)?.focus();
  $("#deps-repos-error").textContent = depsReposError;
}

/** Turns taking over repository `r`'s bot pull requests on or off: its switch says "Saving…"
 * meanwhile, and a refusal shows under the list in the agent's words. */
async function switchDeps(r) {
  if (depsSwitching.has(r.name)) return;
  depsSwitching.add(r.name);
  depsReposError = "";
  renderDepsRepos();
  try {
    const saved = await api(`/api/repos/${encodeURIComponent(r.name)}/deps`, {
      method: "PUT", body: JSON.stringify({ on: !r.on }),
    });
    depsRepos = [...(depsRepos ?? []).filter((d) => d.name !== saved.name), saved];
  } catch (err) {
    depsReposError = err.message;
  } finally {
    depsSwitching.delete(r.name);
    renderDepsRepos();
  }
}

/** Takes over bot pull request `p` of repository `r` after asking: the boss drafts and starts
 * the plan that supersedes it, a major version update too. Its button says "Taking over…"
 * meanwhile; what the boss did goes in a toast, and a refusal under the list in the agent's
 * words. */
async function takeDepsPull(r, p) {
  const key = `${r.name}:${p.number}`;
  if (depsTaking.has(key)) return;
  const name = `#${p.number} of ${r.repository}`;
  const button = () => document.querySelector(`[data-take-deps="${CSS.escape(key)}"]`);
  const waits = p.state === "waiting" ? ` It waits for you: ${p.why}.` : "";
  if (!(await confirmDialog({
    title: `Take over ${p.bot}'s pull request ${name}?`,
    body: `Your model drafts a plan that redoes its update in a pull request of its own and fixes what it breaks, and the boss starts it. That pull request supersedes ${name}: once it merges, ${p.bot} closes its own.${waits}`,
    confirm: `Take over #${p.number}`,
    irreversible: true,
    focusFallback: () => button() ?? $("#deps-repos-h"),
  }))) return;
  if (depsTaking.has(key)) return;
  depsTaking.add(key);
  depsReposError = "";
  renderDepsRepos();
  // Drawn again, busy: it keeps the focus (#2670).
  button()?.focus();
  let refused = "";
  try {
    const result = await api(`/api/repos/${encodeURIComponent(r.name)}/deps/take`, {
      method: "POST", body: JSON.stringify({ pull: p.number }),
    });
    toast(result.message ?? `Took over ${name}`);
  } catch (err) {
    refused = err.message;
  } finally {
    depsTaking.delete(key);
    await loadDepsPulls();
    if (refused) {
      depsReposError = refused;
      renderDepsRepos();
    }
    (button() ?? $("#deps-repos-h"))?.focus();
  }
}

/** Merge anyway (#1879), by `mergeAnywayKey`: the releases under way, whose buttons stay
 * busy and say so while the cards are drawn again, and those done, until its card no longer
 * says that main is failing, or shows another key. */
const mergeAnyways = { going: new Set(), done: new Set() };

/** The key in `mergeAnyways` of plan step `t`'s release from the failing main its card shows. A
 * new head or a setting that now keeps the merge with its owner (#4620) isn't released yet. */
function mergeAnywayKey(t) {
  const { main_failing: issue, merge_by: by, ready_pull_request: ready } = t.progress ?? {};
  return `${t.plan}:${t.step}:${issue}:${by?.who ?? ""}:${ready?.head ?? ""}`;
}

/** Forgets the releases of plan step `t` that are over: its card, in the merge queue or not, no
 * longer shows what they were for (another head, issue or setting, or none, #4620). Back at it,
 * the pull request needs a new one. */
function forgetMergeAnyways(t) {
  if (!t.pull_request || t.plan == null || t.for_peer || typeof mergeAnyways === "undefined") return;
  const key = mergeAnywayKey(t);
  for (const done of mergeAnyways.done) {
    if (done !== key && done.startsWith(`${t.plan}:${t.step}:`)) mergeAnyways.done.delete(done);
  }
}

/** A ready pull request held while its repository's main is failing (`progress.main_failing`,
 * the issue that says so): Merge anyway… for its owner while its plan runs, or that it was
 * released; none for another pull request. */
function mergeAnywayNode(t, planGoing) {
  const issue = t.progress?.main_failing;
  const pr = t.progress?.pull?.url ?? t.pull?.url;
  const key = mergeAnywayKey(t);
  if (!issue || !t.pull_request || t.plan == null || t.for_peer || !planGoing || !pr) return null;
  if (mergeAnyways.done.has(key)) {
    return el("span", { class: "muted small merge-anyway-done", text: "Released: it merges once it's ready" });
  }
  const going = mergeAnyways.going.has(key);
  return el("button", {
    type: "button", class: "btn small", "data-merge-anyway": key,
    title: "Asks first: the boss then merges it once it's ready, though main is failing",
    "aria-label": going ? `Releasing ${mergeHoldName(t)} to merge anyway` : `Merge ${mergeHoldName(t)} anyway`,
    ...drawnBusy(going),
    onclick: () => mergeAnyway(t),
  }, going ? "Releasing…" : "Merge anyway…");
}

/** Releases plan step `t`'s pull request from the hold of its repository's failing main, after
 * asking (#1879): the boss merges it once it's ready. A refusal shows in a toast, in the
 * agent's words. */
async function mergeAnyway(t) {
  const issue = t.progress?.main_failing;
  const key = mergeAnywayKey(t);
  const head = t.progress?.ready_pull_request?.head;
  // The boss merges one a setting keeps with its owner only at the head its card showed (#4620).
  const kept = t.progress?.merge_by?.who === "owner" && head;
  if (mergeAnyways.going.has(key)) return;
  const button = () => document.querySelector(`[data-merge-anyway="${CSS.escape(key)}"]`);
  const name = mergeHoldName(t);
  if (!(await confirmDialog({
    title: `Merge ${name} anyway?`,
    body: `Main is failing (#${issue}): the boss holds the other pull requests until it passes. Released, ${name} merges as soon as it's ready, before main is fixed, and may make main harder to fix. Only this pull request goes on.${kept ? ` You merge it by your settings: the boss does it for you at commit ${head.slice(0, 7)}, and asks again after a new push.` : ""}`,
    confirm: `Merge ${name} anyway`,
    danger: true,
    irreversible: true,
    focusFallback: () => button(),
  }))) return;
  if (mergeAnyways.going.has(key)) return;
  mergeAnyways.going.add(key);
  renderTasks();
  button()?.focus();
  try {
    // An idempotency key, the same for each try until one succeeds: a retry can't release it twice.
    const result = await api("/api/pr/merge-anyway", {
      method: "POST", headers: { "Idempotency-Key": requestKey(`merge-anyway:${key}`) },
      body: JSON.stringify({ pr: t.progress?.pull?.url ?? t.pull?.url, ...(kept ? { head } : {}) }),
    });
    requestKey(`merge-anyway:${key}`, true);
    mergeAnyways.done.add(key);
    if (result.message) toast(result.message);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    mergeAnyways.going.delete(key);
    renderTasks();
    (button() ?? document.querySelector(`[data-task="${t.id}"]`))?.focus();
  }
}

// Whether pull request steps cancel CI on a head that conflicts with its base (#1145).
let cancelCiEnabled;
let savingCancelCi = false;

function renderCancelCiSetting() {
  const button = $("#plan-cancel-ci");
  button.disabled = cancelCiEnabled === undefined;
  if (buttonBusy(button)) return;
  button.textContent = cancelCiEnabled === undefined ? "Loading…"
    : cancelCiEnabled ? "Leave CI running on conflicts" : "Cancel CI on conflicts";
}

async function loadCancelCiSetting() {
  try {
    const { enabled } = await planSetting("cancel-ci-on-conflict");
    if (!savingCancelCi) cancelCiEnabled = enabled;
    $("#plan-cancel-ci-error").textContent = "";
  } catch (err) {
    $("#plan-cancel-ci-error").textContent = err.message;
  }
  renderCancelCiSetting();
}

async function changeCancelCiSetting() {
  const button = $("#plan-cancel-ci");
  if (buttonBusy(button) || cancelCiEnabled === undefined) return;
  savingCancelCi = true;
  $("#plan-cancel-ci-error").textContent = "";
  try {
    await busyButton(button, "Saving…", async () => {
      const { enabled } = await savePlanSetting("/api/plans/cancel-ci-on-conflict", {
        method: "PUT", body: JSON.stringify({ enabled: !cancelCiEnabled }),
      });
      cancelCiEnabled = enabled;
    });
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
/** Where Where CI's checks run comes from, and each folder's own (#2622): `origin` and `folders`
 * ({ folder, mode, origin }) as /api/plans/checks answers them; null from an agent that serves
 * none. */
let checksOrigins = null;
let savingChecks = false;

/** A place of CI's checks in words: "on the worker". */
function checksPlaceWords(mode) {
  return CHECKS_PLACES.find((p) => p.mode === mode)?.short ?? originValueWords(mode);
}

/** Keeps what /api/plans/checks answered: the mode, and where it and each folder's come from. */
function checksApply(answer) {
  checksMode = answer.mode;
  if (answer.origin || Array.isArray(answer.folders)) {
    checksOrigins = { origin: answer.origin ?? null, folders: answer.folders ?? [] };
  }
}

/** Draws where Where CI's checks run comes from, with its Reset, and each folder's (#2622): its
 * place, which a menu sets for that folder alone, where it comes from and its Reset. A busy
 * button keeps its focus: they are drawn again once its save has ended. */
function renderChecksOrigins() {
  const own = $("#plan-checks-origin");
  const list = $("#plan-checks-folder-list");
  if (!own || !list || own.querySelector("[data-busy]") || list.querySelector("[data-busy]")) return;
  const line = originLine(checksOrigins?.origin, {
    name: "Where CI's checks run", say: checksPlaceWords, reset: (button) => resetChecksSetting(null, button),
  });
  own.replaceChildren(...(line ? [line] : []));
  const folders = checksOrigins?.folders ?? [];
  $("#plan-checks-folders").hidden = !folders.length;
  list.replaceChildren(...folders.map(checksFolderItem));
}

/** Folder `f`'s row in Where CI's checks run: a menu of the places, its own checked, which sets
 * that folder's alone, and where its place comes from, with its Reset. */
function checksFolderItem(f) {
  const label = `${f.folder}: ${checksPlaceWords(f.mode)}`;
  const what = `Where steps in ${f.folder} run the checks its pull request CI also runs`;
  const own = f.origin?.source === "set";
  return el("li", { class: "checks-folder", "data-folder": f.folder },
    menuButton({
      id: `plan-checks-folder-${f.folder}`, label, ariaLabel: `${label}. ${what}`, title: what,
      items: CHECKS_PLACES.map((p) => ({
        text: p.text, hint: p.hint, checked: p.mode === f.mode,
        onclick: () => (own && p.mode === f.mode ? undefined : changeFolderChecks(f.folder, p.mode)),
      })),
    }),
    originLine(f.origin, {
      name: `Where CI's checks run for ${f.folder}`, say: checksPlaceWords, reset: (button) => resetChecksSetting(f.folder, button),
    }));
}

/** Sets `folder`'s own Where CI's checks run to `mode`, over the profile's: its button says
 * "Saving…" meanwhile, keeping its focus, and a refusal shows under the card. */
async function changeFolderChecks(folder, mode) {
  const button = document.getElementById(`plan-checks-folder-${folder}`);
  if (!button || buttonBusy(button)) return;
  savingChecks = true;
  $("#plan-checks-error").textContent = "";
  button.setAttribute("aria-label", `Saving…. Where steps in ${folder} run the checks its pull request CI also runs`);
  try {
    await busyButton(button, "Saving…", async () => {
      checksApply(await savePlanSetting("/api/plans/checks", { method: "PUT", body: JSON.stringify({ mode, folder }) }));
    });
  } catch (err) {
    $("#plan-checks-error").textContent = err.message;
  } finally {
    savingChecks = false;
    renderChecksSetting();
    document.getElementById(`plan-checks-folder-${folder}`)?.focus();
  }
}

/** Reset (#2622): takes away `folder`'s own Where CI's checks run, so that it inherits the
 * profile's again; without a folder, gives the profile's its default. Applies at once: where the
 * checks run gives no one more power. Focus goes to the menu of what was reset. */
async function resetChecksSetting(folder, button) {
  if (buttonBusy(button)) return;
  savingChecks = true;
  $("#plan-checks-error").textContent = "";
  try {
    await busyButton(button, "Resetting…", async () => {
      checksApply(await savePlanSetting("/api/plans/checks/reset", { method: "POST", body: JSON.stringify(folder ? { folder } : {}) }));
    });
    toast(folder ? `Reset Where CI's checks run for ${folder}` : "Reset Where CI's checks run to its default");
  } catch (err) {
    $("#plan-checks-error").textContent = err.message;
  } finally {
    savingChecks = false;
    renderChecksSetting();
    (folder ? document.getElementById(`plan-checks-folder-${folder}`) : $("#plan-checks"))?.focus();
  }
}

function renderChecksSetting() {
  renderChecksOrigins();
  // A busy button (busyButton) keeps its focus: it is drawn again once its save has ended.
  if (buttonBusy($("#plan-checks"))) return;
  const place = CHECKS_PLACES.find((p) => p.mode === checksMode);
  const label = place ? `CI's checks: ${place.short}` : "Loading…";
  $("#plan-checks-control").replaceChildren(menuButton({
    id: "plan-checks", label,
    ariaLabel: `${label}. Where steps run the checks a folder's pull request CI also runs`,
    title: "Where steps run the checks a folder's pull request CI also runs",
    disabled: !place,
    items: CHECKS_PLACES.map((p) => ({
      text: p.text, hint: p.hint, checked: p.mode === checksMode,
      onclick: () => p.mode === checksMode ? undefined : changeChecksSetting(p.mode),
    })),
  }));
}

async function loadChecksSetting() {
  try {
    const answer = await planSetting("checks");
    if (!savingChecks) checksApply(answer);
    $("#plan-checks-error").textContent = "";
  } catch (err) {
    $("#plan-checks-error").textContent = err.message;
  }
  renderChecksSetting();
}

async function changeChecksSetting(mode) {
  const button = $("#plan-checks");
  if (!button || buttonBusy(button)) return;
  savingChecks = true;
  $("#plan-checks-error").textContent = "";
  // Its name starts with what it shows, "Saving…" too.
  button.setAttribute("aria-label", "Saving…. Where steps run the checks a folder's pull request CI also runs");
  try {
    await busyButton(button, "Saving…", async () => {
      checksApply(await savePlanSetting("/api/plans/checks", {
        method: "PUT", body: JSON.stringify({ mode }),
      }));
    });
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
    button.disabled = enabled === undefined;
    if (buttonBusy(button)) return;
    if (label) button.textContent = enabled === undefined ? "Loading…" : label(enabled);
    else button.setAttribute("aria-checked", String(enabled === true));
  }

  return {
    enabled: () => enabled,
    async load() {
      try {
        const setting = await planSetting(name);
        if (!saving) enabled = setting.enabled;
        $(`${selector}-error`).textContent = "";
      } catch (err) {
        $(`${selector}-error`).textContent = err.message;
      }
      render();
    },
    async change() {
      const button = $(selector);
      if (buttonBusy(button) || enabled === undefined) return;
      saving = true;
      $(`${selector}-error`).textContent = "";
      try {
        await busyButton(button, "Saving…", async () => {
          const setting = await savePlanSetting(path, { method: "PUT", body: JSON.stringify({ enabled: !enabled }) });
          enabled = setting.enabled;
        });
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
const installCiRustSetting = upgradeToggle("install-ci-rust");
// The profile's bring_tools (#4895), on by default: Proofkin brings the tools a model's shell
// needs and the machine lacks.
const bringToolsSetting = upgradeToggle("bring-tools");
// Automatic limits (#1114): the boss applies its capacity proposals within the owners' ranges.
const autoLimitsSetting = upgradeToggle("auto-limits", (enabled) =>
  enabled ? "Only propose limits" : "Apply limits within the owners' ranges");
// Delegated knowledge approvals (#1551): the boss approves sharing a topic beyond its scope for
// you, only a topic without labels that isn't marked personal.
const delegateKnowledgeSetting = upgradeToggle("delegate-knowledge", (enabled) =>
  `Turn ${enabled ? "off" : "on"} delegated knowledge approvals`);
// Fix main first (#1879), on by default for an agent that runs plans (#2347): the boss takes P0
// issues as urgent work and holds other merges while main is failing.
const fixMainFirstSetting = upgradeToggle("fix-main-first", (enabled) =>
  `Turn ${enabled ? "off" : "on"} Fix main first`);

function loadUpgradeSettings() {
  return Promise.all([upgradePeersSetting.load(), installReleasesSetting.load(), workOffSetting.load(),
    installCiRustSetting.load(), bringToolsSetting.load(), autoLimitsSetting.load(), delegateKnowledgeSetting.load(),
    fixMainFirstSetting.load()]);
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
  button.disabled = onBattery;
  if (buttonBusy(button)) return;
  button.textContent = onBattery ? "Keep awake on battery is on" : "Keep awake on battery";
}

function keepAwakeAction() {
  const error = el("p", { class: "form-error", role: "alert" });
  const button = el("button", {
    type: "button", class: "btn small keep-awake-action",
    onclick: async () => {
      if (savingKeepAwake || keepAwake?.mode === "always") return;
      error.textContent = "";
      try {
        await saveKeepAwake("always", button);
      } catch (err) {
        error.textContent = err.message;
      }
    },
  });
  renderKeepAwakeButton(button);
  return [button, error];
}

function renderKeepAwakeControls() {
  for (const button of document.querySelectorAll("#feed .keep-awake-action")) {
    renderKeepAwakeButton(button);
  }
  if (settingsTemplate()) return;
  const select = $("#plan-keep-awake");
  select.disabled = savingKeepAwake || !keepAwake;
  const unchanged = select.disabled || select.value === keepAwake.mode;
  $("#plan-keep-awake-cancel").disabled = unchanged;
  const save = $("#plan-keep-awake-save");
  // Busy, Save keeps its focus and says "Saving…" (busyButton, #2670).
  if (!buttonBusy(save)) {
    save.disabled = unchanged;
    save.textContent = "Save";
  }
}

function showKeepAwake(snapshot, reset = false) {
  if (!keepAwake) settingReadMessage("#plan-keep-awake-error", "");
  if (!settingsTemplate()) {
    const select = $("#plan-keep-awake");
    if (reset || !keepAwake || select.value === keepAwake.mode) select.value = snapshot.mode;
    $("#plan-keep-awake-status").textContent = keepAwakeText(snapshot);
  }
  keepAwake = snapshot;
  renderKeepAwakeControls();
}

async function loadKeepAwake() {
  const before = keepAwake;
  try {
    const snapshot = await planSetting("keep-awake");
    if (keepAwake === before) showKeepAwake(snapshot);
  } catch (err) {
    if (!keepAwake) settingReadMessage("#plan-keep-awake-error", err.message);
  }
}

async function changeKeepAwake(event) {
  event.preventDefault();
  const mode = $("#plan-keep-awake").value;
  if (!keepAwake || mode === keepAwake.mode || savingKeepAwake) return;
  const error = $("#plan-keep-awake-error");
  error.textContent = "";
  try {
    await saveKeepAwake(mode, $("#plan-keep-awake-save"));
  } catch (err) {
    error.textContent = err.message;
  }
}

/** Saves keep-awake mode `mode`, with `button`, the one that asked, busy while it does. */
async function saveKeepAwake(mode, button) {
  const before = keepAwake;
  savingKeepAwake = true;
  try {
    await busyButton(button, "Saving…", async () => {
      renderKeepAwakeControls();
      const saved = await savePlanSetting("/api/plans/keep-awake", {
        method: "PUT", body: JSON.stringify({ mode }),
      });
      showKeepAwake(keepAwake !== before && keepAwake.mode === saved.mode ? keepAwake : saved, true);
    });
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
    if (buttonBusy(dismiss) || buttonBusy(apply)) return;
    error.textContent = "";
    // The other one does nothing meanwhile, and says so.
    const other = button === apply ? dismiss : apply;
    other.setAttribute("aria-disabled", "true");
    try {
      await busyButton(button, busy, async () => {
        renderAgentLimits(await savePlanSetting(`/api/limits/proposals/${action}`, {
          method: "POST", body: JSON.stringify({ from: proposal.from }),
        }));
      });
      if (action === "apply") toast(`Applied ${proposal.from}'s proposal: ${proposal.changed.join(", ")}`);
      if (focusLost()) $("#agent-limits-save").focus();
    } catch (err) {
      error.textContent = err.message;
    } finally {
      other.removeAttribute("aria-disabled");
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
  $("#agent-limits-cancel").disabled = savingAgentLimits || !agentLimits;
  // Busy, Save limits keeps its focus and says "Saving…" (busyButton, #2670).
  if (buttonBusy(save)) return;
  save.disabled = !agentLimits;
  save.textContent = "Save limits";
}

async function loadAgentLimits() {
  try {
    const info = await planSetting("limits");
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
    await busyButton($("#agent-limits-save"), "Saving…", async () => {
      const info = await savePlanSetting("/api/limits", { method: "POST", body: JSON.stringify(body) });
      savingAgentLimits = false;
      renderAgentLimits(info, true);
    });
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
  if (buttonBusy(button)) return;
  const error = $("#agent-limits-error");
  error.textContent = "";
  try {
    await busyButton(button, "Resetting…", async () => {
      renderAgentLimits(await savePlanSetting("/api/limits/reset-boss", { method: "POST" }));
    });
  } catch (err) {
    error.textContent = err.message;
  } finally {
    // The button hides with the boss's changes: focus goes on to the form.
    if (focusLost() || (document.activeElement === button && $("#agent-limits-boss").hidden)) {
      $("#agent-limits-save").focus();
    }
  }
}

// This agent › Pull request reviews (#1127): the repositories whose pull requests this agent
// reviews for which peers, how, and the form that opts it in. It posts with its own GitHub
// account, never approving.
let peerReviews = null;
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
  if (!typed.requesters.length) return { problem: "Choose at least one peer to review for." };
  const how = PEER_REVIEW_HOW[typed.how];
  const name = typed.name.trim();
  if (how.name && !name) return { problem: `Name the ${how.name.toLowerCase()} that reviews.` };
  const body = { on: true, requesters: typed.requesters, engine: how.engine(name) };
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
function peerReviewsPeople(info, body, editing) {
  if (body.approve !== "auto") return [];
  const offer = info.offers.find((o) => o.repo === editing);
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
    confirm: `Approve ${one ? "its" : "their"} pull requests automatically`,
    irreversible: true,
    focusFallback: () => $("#peer-reviews-save"),
  };
}

function renderPeerReviewModel() {
  const picker = renderPeerReviewModel.picker;
  if (!picker || savingPeerReviews) return;
  // Both skills and agent roles use the executor's first provider (peer_review.rs).
  const me = state.me;
  picker.render([me], me?.providers?.[0] ?? "", true);
}

// Offers store either a folder name (so reviews can run its checks) or a diff-only
// owner/repo. Compare their destinations, but always send the original name.
function peerReviewRepositories() {
  const links = new Map(linkedGithubRepos().map((r) => [r.name, r]));
  const host = github?.account?.host ?? "github.com";
  const key = (repo) => {
    const link = links.get(repo);
    return `${link?.host ?? host}/${link?.slug ?? repo}`.toLowerCase();
  };
  const offers = peerReviews?.offers ?? [];
  const reviewed = new Set(offers.map((o) => key(o.repo)));
  // Until GitHub's data has the folder's link, what it reviews isn't known. One linked to
  // another host (Azure DevOps) can't be the same repository as one on GitHub.
  const loaded = new Set((github?.repos ?? []).map((r) => r.name));
  const unresolved = offers.some((o) => o.folder && peerReviews.folders.includes(o.repo) && !loaded.has(o.repo));
  const folders = new Map();
  for (const name of peerReviews?.folders ?? []) {
    const link = links.get(name);
    if (!link?.slug) continue;
    const repo = link.host && link.host !== host ? `${link.host}/${link.slug}` : link.slug;
    const id = key(name);
    folders.set(name, { name, repo, access: peerReviews.folder_access?.[name], key: id, reviewed: reviewed.has(id) });
  }
  return { folders, key, reviewed, unresolved };
}

function renderPeerReviewFolders() {
  const list = $("#peer-reviews-folders");
  const { folders } = peerReviewRepositories();
  const focused = document.activeElement;
  const hadFocus = list.contains(focused);
  // A refresh may temporarily lack the share or its GitHub link. Keep a pending choice
  // tied to its original destination, never silently move it to a newly linked repo.
  for (const box of list.querySelectorAll("input:checked")) {
    const folder = folders.get(box.value);
    if (!folder || folder.key !== box.dataset.repo) {
      folders.set(box.value, { name: box.value, key: box.dataset.repo, unavailable: true, reviewed: false });
    }
  }
  const label = (f) => f.unavailable ? `${f.name} · Link unavailable. Clear this choice or wait for the link to return.`
    : folderChoiceLabel(f) + (f.reviewed ? " · Already reviewing" : "");
  reconcileList(list, [...folders.values()], {
    key: (f) => JSON.stringify([f.name, f.key, f.reviewed]),
    create: (f) => el("label", { class: "check" },
      el("input", { type: "checkbox", value: f.name, disabled: f.reviewed, "data-repo": f.key }),
      el("span", { text: label(f) })),
    update: (row, f) => {
      const span = row.querySelector("span");
      const text = label(f);
      if (span.textContent !== text) span.textContent = text;
    },
  });
  if (hadFocus && !focused.isConnected) $("#peer-reviews-repo").focus();
  if (!folders.size) list.append(el("span", { class: "muted small", text: !peerReviews ? "Loading…"
    : peerReviews.folders?.length ? "Linked folder details are unavailable." : "No shared folders linked to GitHub yet." }));
}

/** Why `repo` can't be reviewed besides `others`, or "": the agent ignores case in an offer's
 * name, so saving folder "app" would change the offer for folder "App" instead of adding one. */
function peerReviewNameClash(repo, others) {
  const other = others.find((o) => o.repo.toLowerCase() === repo.toLowerCase());
  return other ? `Can't review both ${other.repo} and ${repo}: their names differ only in capitals. Share one of the folders under another name.` : "";
}

function peerReviewTargets() {
  const group = $("#peer-reviews-repo");
  const editing = $("#peer-reviews-editing").dataset.repo;
  if (editing) {
    if (!peerReviews.offers.some((o) => o.repo === editing)) {
      return { field: group, text: "This review no longer exists. Cancel to choose another repository." };
    }
    return { editing, targets: [{ repo: editing, label: editing }] };
  }
  const { folders, key, reviewed, unresolved } = peerReviewRepositories();
  const field = $("#peer-reviews-other");
  const repo = field.value.trim();
  if (unresolved) {
    return { field: repo ? field : group, text: "Can't check existing reviews until the linked repositories load. Try again." };
  }
  const chosen = new Map();
  for (const input of group.querySelectorAll("input:checked")) {
    const folder = folders.get(input.value);
    if (!folder || folder.reviewed || folder.key !== input.dataset.repo) {
      return { field: group, text: "The linked repositories changed. Choose the folders again." };
    }
    const clash = peerReviewNameClash(folder.name, [...peerReviews.offers, ...chosen.values()]);
    if (clash) return { field: group, text: clash };
    chosen.set(folder.key, { repo: folder.name, label: `${folder.name} (${folder.repo})`, input, id: folder.key });
  }
  if (repo) {
    if (!/^[a-z0-9-]+\/(?!\.{1,2}$)[a-z0-9_.-]+$/i.test(repo)) {
      return { field, text: "Enter a GitHub repository as owner/repo." };
    }
    const id = key(repo);
    if (reviewed.has(id)) return { field, text: `Already reviewing ${repo}. Use Edit to change it.` };
    if (chosen.has(id)) return { field, text: "Choose the linked folder or enter its repository, not both." };
    chosen.set(id, { repo, label: repo, input: field, id });
  }
  if (!chosen.size) return { field: group, text: "Choose at least one repository." };
  return { targets: [...chosen.values()] };
}

function peerReviewModelProblem() {
  const field = $("#peer-reviews-model-name");
  const missing = $("#peer-reviews-engine").value !== "copilot-review"
    && $("#peer-reviews-model").value === OTHER_MODEL && !field.value.trim();
  return missing ? { field, text: "Name the model, or choose one from the list." } : {};
}

function editPeerReview(offer) {
  resetPeerReviews();
  const editing = $("#peer-reviews-editing");
  editing.dataset.repo = offer.repo;
  editing.textContent = `Editing ${offer.repo}. Choose the peers to add or update.`;
  editing.hidden = false;
  $("#peer-reviews-choices").hidden = true;
  $("#peer-reviews-repo-hint").hidden = true;
  $("#peer-reviews-repo").setAttribute("aria-describedby", editing.id);
  const [engine, name] = offer.engine.split(":");
  $("#peer-reviews-engine").value = offer.engine === "skill:code-review" ? "code-review" : engine;
  $("#peer-reviews-name").value = name ?? "";
  renderPeerReviewModel.picker.choose(offer);
  renderPeerReviewsHow();
  $("#peer-reviews-repo").focus();
}

function peerReviewConnection(peer) {
  if (peer.connected) return { text: "Connected" };
  const since = peer.away_since_ms;
  if (!Number.isFinite(since)) return { text: "Offline" };
  if (Date.now() - since > 7 * 86_400_000) return { text: "Not seen for over 7 days", stale: true };
  return { text: `Away since ${stamp(since)}` };
}

function renderPeerReviewPeers() {
  const list = $("#peer-reviews-peers");
  const online = [], offline = [];
  for (const peer of state.trusted) {
    const status = peerReviewConnection(peer);
    (peer.connected ? online : offline).push({ ...status, name: peer.name, id: peer.id });
  }
  const items = [...online];
  if (offline.length) items.push({ text: "Not connected" }, ...offline);
  if (!items.length) items.push({ text: "No peers on the allowlist yet." });
  const focused = document.activeElement;
  const active = list.contains(focused) && focused.closest("[data-key]")?.dataset.key;
  const checked = new Set([...list.querySelectorAll("input:checked")].map((i) => i.closest("[data-key]").dataset.key));
  const rows = reconcileList(list, items, {
    key: (item) => item.id ?? item.text,
    ...keyedRows(({ name, id, text, stale }) => {
      if (!name) return el("span", { class: "muted small", text });
      return el("div", { class: "peer-reviews-peer" },
        el("label", { class: "check" },
          el("input", { type: "checkbox", value: name, checked: checked.has(id), "data-focus": "review" }),
          el("span", {}, peerNameNode(name), " ", el("span", { class: "muted small", text }))),
        stale ? el("a", {
          href: `#settings/peers/${id}`, text: "View in allowlist", class: "small",
          "aria-label": `View in allowlist: ${peerShown(name)}`, "data-focus": "allowlist",
        }) : null);
    }, (item) => JSON.stringify([item, peerShown(item.name)])),
  });
  // The focused link disappears when its peer returns, or the peer itself was removed.
  if (active && !focused.isConnected && !list.contains(document.activeElement)) {
    const row = rows.find((node) => node.dataset.key === active);
    (row?.querySelector("input") ?? list.querySelector("input") ?? $("#peer-reviews-engine")).focus();
  }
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
  if (deferUntilSettings(renderPeerReviews)) return;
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
  const list = $("#peer-reviews-list");
  const focused = document.activeElement;
  const hadFocus = list.contains(focused);
  reconcileList(list, info?.offers ?? [], {
    key: (o) => o.repo,
    ...keyedRows(peerReviewOfferRow, (o) => JSON.stringify([o, savingPeerReviews])),
  });
  if (hadFocus && !list.contains(document.activeElement)) $("#peer-reviews-repo").focus();
  renderPeerReviewFolders();
  renderPeerReviewPeers();
  renderPeerReviewsHow();
  renderPeerReviewsControls();
  renderPeerReviewModel();
}

function peerReviewOfferRow(o) {
  return el("li", { class: "peer-reviews-offer" },
    el("span", { class: "small", text: peerReviewOfferText(o) }),
    el("button", {
      type: "button", class: "btn small", "data-icon": "edit", "aria-disabled": savingPeerReviews && "true",
      "aria-label": `Edit reviews for ${o.repo}`, "data-focus": "edit",
      onclick: () => savingPeerReviews ? undefined : editPeerReview(o),
    }, "Edit"),
    peerApproveText(o) ? el("button", {
      type: "button", class: "btn small", "aria-disabled": savingPeerReviews && "true",
      "aria-label": `Stop approving ${o.repo}'s pull requests`, "data-focus": "stop-approving",
      onclick: () => savingPeerReviews ? undefined : stopPeerApproving(o),
    }, "Stop approving") : null,
    el("button", {
      type: "button", class: "btn small", "aria-disabled": savingPeerReviews && "true",
      "aria-label": `Stop reviewing ${o.repo}'s pull requests`, "data-focus": "stop",
      onclick: () => savingPeerReviews ? undefined : stopPeerReviews(o),
    }, "Stop"));
}

function renderPeerReviewsControls() {
  const save = $("#peer-reviews-save");
  $("#peer-reviews-cancel").disabled = savingPeerReviews;
  for (const field of $("#peer-reviews-form").querySelectorAll("fieldset, select, input")) {
    if (!field.parentElement.closest("fieldset")) field.disabled = savingPeerReviews;
  }
  // Busy, it keeps its focus and says "Saving…" (busyButton, #2670).
  if (buttonBusy(save)) return;
  save.disabled = !peerReviews;
  save.textContent = "Review pull requests";
}

async function requestPeerReviews(options) {
  const info = await api("/api/reviews", options);
  if (!Array.isArray(info?.offers)) throw new Error("Could not read the list of reviews.");
  return info;
}

/** `fresh`: doesn't share a read made earlier in the page's load, which can predate a save. */
async function loadPeerReviews({ fresh = false } = {}) {
  const request = loadPeerReviews.request = (loadPeerReviews.request ?? 0) + 1;
  const before = peerReviews;
  loadPeerReviews.again = false;
  let info, problem = "";
  try {
    info = await requestPeerReviews(fresh ? { answered: {} } : undefined);
  } catch (err) {
    problem = err.message;
  }
  if (request !== loadPeerReviews.request) return;
  // Each POST publishes a tools event. A read that overlaps a save must not replace the last
  // POST's complete list, but it may hold another client's later change: read it again.
  if (savingPeerReviews) {
    loadPeerReviews.again = true;
    return;
  }
  if (before !== peerReviews) {
    await loadPeerReviews({ fresh: true });
    return;
  }
  if (info) peerReviews = info;
  settingReadMessage("#peer-reviews-load-error", problem);
  renderPeerReviews();
}

function peerReviewsSaveEnded() {
  savingPeerReviews = false;
  renderPeerReviews();
  if (loadPeerReviews.again) loadPeerReviews({ fresh: true });
}

async function savePeerReviews(event) {
  event.preventDefault();
  if (savingPeerReviews || !peerReviews) return;
  const error = $("#peer-reviews-error");
  error.textContent = "";
  const form = $("#peer-reviews-form");
  const { targets, editing } = peerReviewTargets();
  if (!formReady(form, () => [peerReviewTargets(), peerReviewModelProblem()])) return;
  const peers = $("#peer-reviews-peers");
  const requesters = [...peers.querySelectorAll("input:checked")].map((i) => i.value);
  const { body, problem } = peerReviewsBody({
    requesters,
    how: $("#peer-reviews-engine").value,
    name: $("#peer-reviews-name").value,
    model: renderPeerReviewModel.picker.selected().model ?? "",
    approve: $("#peer-reviews-approve").value,
    never: $("#peer-reviews-never").value,
    maxLines: $("#peer-reviews-max-lines").value,
    perHour: $("#peer-reviews-per-hour").value,
    commentOnly: $("#peer-reviews-comment-only").checked,
  });
  if (!body) {
    error.textContent = problem;
    if (!requesters.length) (peers.querySelector("input") ?? peers.closest("fieldset")).focus();
    return;
  }
  // Omission keeps the old model (including when only approvals change).
  if (editing && body.engine !== "copilot-review" && !body.model
      && peerReviews.offers.find((o) => o.repo === editing)?.model) body.model = "";
  // Another person's agent: its owner confirms, naming that person, before this agent decides
  // on their changes automatically with its GitHub account (#1209).
  const people = peerReviewsPeople(peerReviews, body, editing);
  if (people.length) {
    if (!await confirmDialog(peerReviewsConfirmation(people, body.comment_only))) return;
    body.confirm_person = [...new Set(people.map((p) => p.login))];
  }
  savingPeerReviews = true;
  // Enter in a field submits too: disabling that field would lose the focus.
  if (form.contains(document.activeElement)) $("#peer-reviews-save").focus();
  renderPeerReviewsControls();
  try {
    const saved = [], failed = [], unconfirmed = [];
    await busyButton($("#peer-reviews-save"), "Saving…", async () => {
      // A timed-out POST may already have saved its offer. Check before retrying.
      if (!editing && savePeerReviews.recheck) {
        try {
          peerReviews = await requestPeerReviews({ answered: {} });
          savePeerReviews.recheck = false;
        } catch (err) {
          failed.push(`Could not check existing reviews: ${err.message}`);
          return;
        }
      }
      // Each reply lists all offers, including changes made while this save was running.
      for (const { repo, label, input, id } of targets) {
        if (!editing) {
          const { reviewed, unresolved, key, folders } = peerReviewRepositories();
          if (unresolved || key(repo) !== id || (input !== $("#peer-reviews-other") && !folders.has(repo))) {
            failed.push(`${label}: The linked repositories changed. Check your choices and try again.`);
            continue;
          }
          if (reviewed.has(id)) {
            failed.push(`Already reviewing ${label}. Use Edit to check the settings.`);
            continue;
          }
          const clash = peerReviewNameClash(repo, peerReviews.offers);
          if (clash) {
            failed.push(clash);
            continue;
          }
        }
        try {
          peerReviews = await requestPeerReviews({ method: "POST", body: JSON.stringify({ ...body, repo }) });
        } catch (err) {
          // Without the agent's refusal, the offer may be saved though its reply was lost.
          const unknown = !err.status || err.status >= 500;
          if (!editing && unknown) savePeerReviews.recheck = true;
          (unknown ? unconfirmed : failed).push(targets.length === 1 ? err.message : `${label}: ${err.message}`);
          continue;
        }
        saved.push(label);
        if (input === $("#peer-reviews-other")) input.value = "";
        else if (input) input.checked = false;
      }
    });
    if (failed.length || unconfirmed.length) {
      const outcomes = [`Saved: ${saved.join(", ") || "none"}`];
      if (failed.length) outcomes.push(`Not saved: ${failed.join("; ").replace(/\.$/, "")}`);
      if (unconfirmed.length) {
        outcomes.push(`Not confirmed, check the existing reviews before trying again: ${unconfirmed.join("; ").replace(/\.$/, "")}`);
      }
      error.textContent = targets.length === 1 ? failed[0] ?? unconfirmed[0] : `${outcomes.join(". ")}.`;
      return;
    }
    resetPeerReviews();
    const approving = body.comment_only ? "; comments automatically, never approving"
      : { auto: "; approves them automatically", ask: "; asks you before approving them" }[body.approve] ?? "";
    const what = saved.length === 1 ? `${targets[0].repo}'s pull requests` : `pull requests in ${saved.join(", ")}`;
    toast(`Reviews ${what} for ${body.requesters.join(", ")}${approving}`);
  } finally {
    peerReviewsSaveEnded();
  }
}

function resetPeerReviews() {
  const form = $("#peer-reviews-form");
  form.reset();
  drawFormProblems(form, []);
  $("#peer-reviews-editing").removeAttribute("data-repo");
  $("#peer-reviews-editing").hidden = true;
  $("#peer-reviews-choices").hidden = false;
  $("#peer-reviews-repo-hint").hidden = false;
  $("#peer-reviews-repo").setAttribute("aria-describedby", "peer-reviews-repo-hint");
  for (const box of document.querySelectorAll("#peer-reviews-peers input")) box.checked = false;
  $("#peer-reviews-error").textContent = "";
}

function cancelPeerReviews() {
  resetPeerReviews();
  renderPeerReviewFolders();
  renderPeerReviewModel();
  renderPeerReviewsHow();
}

async function stopPeerReviews(offer) {
  const yes = await confirmDialog({
    title: `Stop reviewing ${offer.repo}?`,
    body: `${offer.requesters.join(", ")} can no longer ask this agent to review ${offer.repo}'s pull requests. Reviews it already posted stay on GitHub.`,
    confirm: "Stop reviewing pull requests",
    danger: true,
    irreversible: true,
    focusFallback: () => $("#peer-reviews-repo"),
  });
  if (!yes) return;
  savingPeerReviews = true;
  renderPeerReviews();
  try {
    peerReviews = await requestPeerReviews({
      method: "POST", body: JSON.stringify({ repo: offer.repo, on: false, requesters: offer.requesters }),
    });
    if ($("#peer-reviews-editing").dataset.repo === offer.repo) resetPeerReviews();
    $("#peer-reviews-error").textContent = "";
  } catch (err) {
    $("#peer-reviews-error").textContent = err.message;
  } finally {
    peerReviewsSaveEnded();
    // Its Stop button left with it: focus goes on to the form.
    if (focusLost()) $("#peer-reviews-repo").focus();
  }
}

async function stopPeerApproving(offer) {
  const approving = Object.entries(offer.approve ?? {}).filter(([, p]) => p.mode !== "off").map(([name]) => name);
  const yes = await confirmDialog({
    title: `Stop approving ${offer.repo}?`,
    body: `This agent goes on reviewing ${offer.repo}'s pull requests for ${offer.requesters.join(", ")}, but no longer approves them for ${approving.join(", ")}. Approval requests waiting for you are declined now. Approvals it already posted stay on GitHub.`,
    confirm: "Stop approving pull requests",
    danger: true,
    irreversible: true,
    focusFallback: () => $("#peer-reviews-repo"),
  });
  if (!yes) return;
  savingPeerReviews = true;
  renderPeerReviews();
  try {
    peerReviews = await requestPeerReviews({
      method: "POST", body: JSON.stringify({ repo: offer.repo, on: true, requesters: approving, approve: "off" }),
    });
    $("#peer-reviews-error").textContent = "";
  } catch (err) {
    $("#peer-reviews-error").textContent = err.message;
  } finally {
    peerReviewsSaveEnded();
    if (focusLost()) $("#peer-reviews-repo").focus();
  }
}

function initPeerReviews() {
  renderPeerReviewModel.picker = modelPicker("peer-reviews-", { modelOnly: true });
  renderPeerReviewModel();
  $("#peer-reviews-folders").addEventListener("change", ({ target }) => {
    if (target.checked) {
      for (const box of $("#peer-reviews-folders").querySelectorAll("input:checked")) {
        if (box !== target && box.dataset.repo === target.dataset.repo) box.checked = false;
      }
    }
    renderPeerReviewFolders();
  });
  $("#peer-reviews-form").addEventListener("submit", savePeerReviews);
  $("#peer-reviews-approve").addEventListener("change", renderPeerReviewsHow);
  $("#peer-reviews-cancel").addEventListener("click", cancelPeerReviews);
  $("#peer-reviews-engine").addEventListener("change", renderPeerReviewsHow);
}

