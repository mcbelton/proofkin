// ---------- live updates ----------
function hasUnsavedText() {
  if ($("#chat-input").value || $("#composer-input").value || $("#develop-input")?.value) return true;
  // The text box, not the copy stored when switching away, owns the active draft.
  for (const [conversation, text] of chat.drafts) if (conversation !== chat.active && text) return true;
  if (chat.quotedDrafts?.size) return true;
  return Array.from(document.querySelectorAll("dialog[open] :is(input, textarea)")).some(({ type, value }) =>
    value && !["button", "checkbox", "color", "hidden", "image", "radio", "range", "reset", "submit"].includes(type));
}

async function reloadUpdatedUi() {
  if (hasUnsavedText() && !(await confirmDialog({
    title: "Reload Proofkin?",
    body: "Reloading discards any unsaved text in this tab. Saved work on the agent stays as it is.",
    confirm: "Reload Proofkin",
    danger: true,
    irreversible: true,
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

// How fresh the live parts are, and their pause (#2619). The feed, Tasks and the evidence runs
// each say how fresh they are ("Live · updated just now"); Pause live updates holds what the
// stream brings them until the owner resumes ("Paused · 3 updates waiting", WCAG 2.2.2). A lost
// stream keeps what they show, says "Last seen 12:04" on each, and one banner says the page is
// reconnecting, until a new state has loaded.
/** The live parts' state, made on first use: a function, so the page's other functions reach it
 * wherever they run. */
function live() {
  live.state ??= {
    paused: false, pausedAt: 0, held: [], heard: 0, lost: false, delayed: false, shown: new Set(),
  };
  return live.state;
}

/** The time the page last heard from the agent: a state, an event or a keepalive. */
function liveHeard(part = null) {
  live().heard = Date.now();
  if (part) live().shown.add(part);
  renderLive();
}

/** What Pause holds for `part`, counted as updates. */
function liveWaiting(part = null) {
  return live().held.filter((op) => !part || op.part === part).reduce((n, op) => n + op.count, 0);
}

function liveWaitingText(part = null) {
  const n = liveWaiting(part);
  return `Paused · ${n ? `${n} update${n === 1 ? "" : "s"}` : "no updates"} waiting`;
}

/** Holds the stream's change `op` ({ part, count, ... }) while live updates are paused: true if
 * held. A part's new state stands for its changes held before it; the runs are read once; a
 * task's change takes the place of its change held before, counted once. */
function liveHold(op) {
  if (!live().paused) return false;
  const runs = op.part === "runs" && live().held.find((h) => h.part === "runs");
  if (runs) {
    runs.count = Math.max(runs.count, op.count);
    renderLive();
    return true;
  }
  const same = op.task && live().held.find((h) => h.task?.id === op.task.id);
  if (same) {
    same.task = op.task;
    renderLive();
    return true;
  }
  if (op.snapshot) live().held = live().held.filter((h) => h.part !== op.part);
  live().held.push(op);
  renderLive();
  return true;
}

/** How many of `next`'s entries are new or changed against `shown`, and, with `gone`, gone from
 * it: 0 if the same. An entry with an id (a task, a feed item) is the same entry changed, not
 * one gone and one new. The feed drops its oldest items as it grows: those aren't news. */
function liveChanges(shown, next, gone = true) {
  const keyed = (list) => new Map((list ?? []).map((item) => {
    const text = JSON.stringify(item);
    return [item?.id ?? text, text];
  }));
  const was = keyed(shown);
  const now = keyed(next);
  let n = 0;
  for (const [key, text] of now) if (was.get(key) !== text) n++;
  if (gone) for (const key of was.keys()) if (!now.has(key)) n++;
  return n;
}

/** Pauses or resumes live updates. Resuming applies what was held, in the order it came. */
function setLivePaused(paused) {
  if (paused === live().paused) return;
  live().paused = paused;
  live().pausedAt = Date.now();
  if (!paused) liveRelease();
  renderLive();
}

/** Applies the held changes (of `part`, else all) in the order they came, then draws the parts
 * that changed once. A task that finished meanwhile gets no toast: the owner asked for quiet. */
function liveRelease(part = null) {
  const held = live().held.filter((op) => !part || op.part === part);
  if (!held.length) return;
  live().held = live().held.filter((op) => part && op.part !== part);
  for (const op of held) {
    if (op.feed) takeFeed(op.feed, op.feedNext ?? null);
    else if (op.item && !state.ignored.includes(op.item.peer)) state.feed.push(op.item);
    else if (op.tasks) state.tasks = op.tasks;
    else if (op.task) {
      const i = state.tasks.findIndex((t) => t.id === op.task.id);
      if (i < 0) state.tasks.push(op.task);
      else state.tasks[i] = op.task;
    }
  }
  const parts = new Set(held.map((op) => op.part));
  if (parts.has("feed")) {
    renderFeed();
    liveHeard("feed");
  }
  if (parts.has("tasks")) {
    requestRedraw("tasks", { rows: true });
    // A peer's card says which steps are on it.
    requestRedraw("peers");
    syncAskTurns();
    liveHeard("tasks");
  }
  if (parts.has("runs")) liveRuns({ lists: true }).catch((err) => toast(err.message, "error"));
}

/** The evidence runs read again, and their stamp says so. A read that answers once live
 * updates are paused draws nothing: the runs are read again on Resume. While their section
 * isn't in view (a hidden Tasks pane, or the cards above it filling the pane), the runs aren't
 * read: the read waits until it is (#3182). With `lists` (a change of the runs, not a state
 * read that brought them), what the task cards show of them is read meanwhile (loadRunLists). */
async function liveRuns({ lists = false } = {}) {
  if (typeof readWhenShown === "function" && !readWhenShown("runs", $("#runs-h")?.closest("section"), liveRuns, true)) {
    if (lists) await loadRunLists({ hold: () => liveHold({ part: "runs", count: 0 }) });
    return;
  }
  await loadRuns({ lists, hold: () => liveHold({ part: "runs", count: 0 }) });
  liveHeard("runs");
}

/** The stream is lost (`lost`) or back with a new state: the banner, the stamps and the marks. */
function setLiveLost(lost) {
  if (lost === live().lost) return;
  live().lost = lost;
  renderLive();
}

/** A stream open again that missed nothing (#3182): what the page shows is the agent's latest,
 * read again or not, so the lost-contact banner, the "Last seen" stamps and the pill's
 * Reconnecting… go, as a new state's load clears them. */
function liveBack() {
  if (live().lost) {
    setLiveLost(false);
    if (state.me) renderMe();
  }
  liveHeard();
}

/** The pause button, the stamps, the lost-contact banner and the lists' marks, as they are. */
function renderLive(now = Date.now()) {
  const say = (node, text) => {
    if (node && node.textContent !== text) node.textContent = text;
  };
  const button = $("#live-pause");
  if (button) {
    if (button.getAttribute("aria-pressed") !== String(live().paused)) {
      button.setAttribute("aria-pressed", String(live().paused));
    }
    const waiting = $("#live-paused");
    if (waiting.hidden === live().paused) waiting.hidden = !live().paused;
    say(waiting, live().paused ? liveWaitingText() : "");
  }
  // Paused, the page shows what it had when the owner paused.
  const seen = live().paused ? Math.min(live().pausedAt, live().heard || live().pausedAt) : live().heard;
  const parts = { feed: "#feed-live", tasks: "#tasks-live", runs: "#runs-live" };
  for (const [part, sel] of Object.entries(parts)) {
    const node = $(sel);
    if (!node) continue;
    if (node.hidden === live().shown.has(part)) node.hidden = !live().shown.has(part);
    let text;
    if (live().lost) text = `Last seen ${stamp(seen)}`;
    else if (live().paused) text = liveWaitingText(part);
    else {
      const when = now - live().heard < 60000 ? "just now" : stamp(live().heard);
      text = live().delayed ? `Updated ${when}` : `Live · updated ${when}`;
    }
    say(node, text);
    const mark = live().lost ? "lost" : live().paused ? "paused" : "live";
    if (node.dataset.live !== mark) node.dataset.live = mark;
  }
  for (const sel of ["#feed", "#task-list", "#runs-list"]) {
    const list = $(sel);
    if (!list?.dataset || (list.dataset.live === "lost") === live().lost) continue;
    if (live().lost) list.dataset.live = "lost";
    else list.removeAttribute("data-live");
  }
  const banner = $("#live-banner");
  if (!banner) return;
  if (banner.hidden !== !live().lost) {
    banner.hidden = !live().lost;
    banner.replaceChildren();
    if (live().lost) {
      banner.append(statusNode("lost_contact"), el("span", { class: "live-banner-text", id: "live-banner-text" }));
    }
  }
  if (live().lost) {
    say($("#live-banner-text"),
      `Reconnecting… What the page shows is from ${stamp(seen)}, and updates once the agent answers again.`);
  }
}

let stateRequest = 0;
// What the newest state read begun says its `seq` is, once it answers (null if it failed):
// the stream's `opened` compares it with its own (#3182).
let stateRead = null;
// The `seq` of the newest event the page heard on its stream.
let heardSeq = null;

/** The state read again as a collection event says it changed (#5173): only the state, when each
 * notice since the last read named its parts; all that the page shows, as loadState, when one
 * (an older boss's) didn't, or when a read of them failed. */
async function rereadState() {
  const named = rereadState.named === true;
  rereadState.named = null;
  return loadState({ named });
}

/** A notice that the state changed: whether it, and those before it not read yet, named their parts. */
function stateNotice(msg) {
  rereadState.named = Array.isArray(msg.parts) && rereadState.named !== false;
}

/** The feed once the agent's newest page of it, `items`, is in; `head` is the cursor to those
 * before them, null when that page is the whole feed. Answers the `feed`, the cursor to what is
 * before it (`next`), and the `count` of its items that are new, changed or gone. With news it is
 * that page, and the earlier items the page read aren't counted as gone. Else the page keeps what
 * it has, those items and its own cursor too, but for what the agent dropped: an item from that
 * page's first on that isn't in it, any not in the whole feed, and the refusals of the peers
 * `ignored`, however early. */
function feedNews(items, head, ignored = state.ignored) {
  const had = state.feed ?? [];
  const first = items?.[0]?.id;
  const ids = new Set((items ?? []).map((item) => item.id));
  // Where the agent's page starts in what the page has: at its first item, else, as when deletions
  // brought an earlier one the page never read, at the first item newer than it; -1 if none is.
  const at = had.findIndex((item) => item.id === first);
  const from = head === null ? 0 : at >= 0 ? at : had.findIndex((item) => item.id > first);
  const fresh = liveChanges(had, items, false);
  if (fresh) {
    const gone = from < 0 ? 0 : had.slice(from).filter((item) => !ids.has(item.id)).length;
    return { feed: items, next: head, count: fresh + gone };
  }
  const feed = had.filter((item, i) => (i < from || ids.has(item.id)) && !ignored?.includes(item.peer));
  const earlier = head !== null && feed[0]?.id !== first;
  return { feed, next: earlier ? state.feedNext ?? null : head, count: had.length - feed.length };
}

/** Takes the feed's newest page as the state has it (feedNews; the `first` as it is): whether
 * what the feed shows changed. */
function takeFeed(items, head, first = false) {
  const { feed, next, count } = first ? { feed: items, next: head, count: 1 } : feedNews(items, head);
  if (!count && next === (state.feedNext ?? null)) return false;
  Object.assign(state, { feed, feedNext: next });
  return true;
}

/** State `s` compared with what the page has, but for the feed (takeFeed): the `parts` that
 * differ, its `tasks` with those that say the same as the same objects, and the `ids` of the
 * tasks that came, changed or went. */
function stateChanges(s) {
  const fields = {
    me: s.me, peers: s.peers, trusted: s.trusted, squads: s.squads, ignored: s.ignored, projects: s.projects ?? [],
    peerNames: s.peer_names ?? {}, approvals: s.approvals, builtinChecks: s.builtin_checks ?? [], releases: s.releases ?? [],
    backlogNeedsYou: s.backlog_needs_you ?? [], lessonsNeedYou: s.lessons_need_you ?? [],
    runLinks: s.run_links ?? [], autoResumes: s.auto_resumes ?? [], runSuperseded: s.run_superseded ?? [], savedRuns: s.saved_runs ?? [],
  };
  const parts = new Set(Object.keys(fields).filter((part) => JSON.stringify(fields[part]) !== JSON.stringify(state[part])));
  const was = new Map((state.tasks ?? []).map((t) => [t.id, t]));
  const ids = [];
  const tasks = (s.tasks ?? []).map((t) => {
    const before = was.get(t.id);
    was.delete(t.id);
    if (before && JSON.stringify(before) === JSON.stringify(t)) return before;
    ids.push(t.id);
    return t;
  });
  return { parts, tasks, ids: [...ids, ...was.keys()] };
}

/** What a Tasks card says of its peers: the names shown, and their Rust versions when a CI fix
 * hasn't run a check yet. */
function peersOnCards() {
  return JSON.stringify([state.peerNames ?? {}, (state.peers ?? []).filter((p) => p.rustc || p.rust_toolchains?.length)
    .map((p) => [p.name, p.rustc, p.rust_toolchains?.map((f) => [f.share, f.rustc])])]);
}

/** What only some steps' cards say of the peers, squads and projects (taskCardSetting): their
 * places in the peers' queues, the models refused and the projects' order. As it changes, Tasks
 * looks for those cards, and draws only them again. */
function peersOnSomeCards() {
  return JSON.stringify([(state.peers ?? []).filter((p) => p.queue?.tasks?.length || p.model_warnings?.length)
    .map((p) => [p.name, p.shown_as, p.queue, p.model_warnings]), state.squads ?? [], state.projects ?? []]);
}

/** Reads the page's state, then what each part shows, as one load (see currentLoad): each
 * endpoint is read once, however many parts ask for it (#3182). Only the areas whose part of the
 * state changed are drawn (#5173), Tasks by the ids that did. `named`, a notice that named its
 * parts, reads the state alone: the other endpoints have events of their own. */
async function loadState({ named = false } = {}) {
  // Owed until a read ends with it: a named read may take the place of one of everything.
  if (!named) loadState.full = true;
  const load = currentLoad() ?? beginLoad();
  const request = ++stateRequest;
  heldEvents ??= [];
  // Live events mutate the page's lists. Keep the versioned snapshot separate so
  // a delta always merges into the exact state its `since` names.
  const asked = readKept("/api/state", {
    list: "tasks", order: (a, b) => a.id - b.id, cache: "no-store", reread: rereadState, streamed: true,
  }).then(loadCopy);
  stateRead = asked.then((s) => (Number.isFinite(s?.seq) ? s.seq : null), () => null);
  const s = await asked.catch((err) => {
    endLoad(load);
    if (!authLost && request === stateRequest && state.me) releaseHeldEvents(snapshotSeq);
    throw err;
  });
  if (authLost || request !== stateRequest || checkUiUpdate(s.me?.version)) return endLoad(load);
  try {
    // A cached snapshot can predate events already drawn before this read began.
    // Keep those rows and replay only the events held during the read.
    if (s.seq < snapshotSeq) {
      releaseHeldEvents(snapshotSeq);
      chaseState();
      return;
    }
    stateCaughtUp();
    const first = !state.me;
    // Paused, the feed's, the tasks' and the runs' new state waits for Resume, if it changed or
    // changes wait already: it is newer than those.
    const paused = live().paused;
    const lost = live().lost;
    const { parts, tasks: merged, ids } = stateChanges(s);
    const changed = (...names) => first || names.some((name) => parts.has(name));
    const onCards = peersOnCards();
    const onSome = peersOnSomeCards();
    const startSaid = getStartedSays();
    const counts = JSON.stringify(state.inboxCounts);
    const runLists = changed("runLinks", "autoResumes", "runSuperseded", "savedRuns");
    const peersChanged = changed("peers", "trusted", "squads", "ignored", "projects", "peerNames", "builtinChecks");
    const feedHead = s.feed_page?.next ?? null;
    if (paused) {
      const waits = (part) => live().held.some((h) => h.part === part);
      const { next, count } = feedNews(s.feed, feedHead, s.ignored);
      if (count || waits("feed") || next !== (state.feedNext ?? null)) {
        liveHold({ part: "feed", snapshot: true, feed: s.feed, feedNext: feedHead, count });
      }
      const tasks = liveChanges(state.tasks, s.tasks);
      if (tasks || waits("tasks")) liveHold({ part: "tasks", snapshot: true, tasks: s.tasks, count: tasks });
    }
    Object.assign(state, {
      me: s.me, peers: s.peers, trusted: s.trusted, squads: s.squads,
      ...(paused ? {} : {
        tasks: merged, runLinks: s.run_links ?? [], autoResumes: s.auto_resumes ?? [], runSuperseded: s.run_superseded ?? [],
        savedRuns: s.saved_runs ?? [],
      }),
      ignored: s.ignored, projects: s.projects ?? [], peerNames: s.peer_names ?? {},
      approvals: s.approvals, builtinChecks: s.builtin_checks ?? [],
      releases: s.releases ?? [],
      backlogNeedsYou: s.backlog_needs_you ?? [],
      lessonsNeedYou: s.lessons_need_you ?? [],
      inboxCounts: s.seq < inboxCountsShown().seq ? state.inboxCounts : {
        ...s.counts?.inbox,
        needs_you: Number.isFinite(s.counts?.needs_you)
          ? s.counts.needs_you - needsYouItems(s.tasks, s.approvals, null, null, s.releases, s.backlog_needs_you, s.lessons_need_you).length
          : s.counts?.needs_you,
        inbox_error: s.counts?.inbox_error,
      },
    });
    const feedChanged = !paused && takeFeed(s.feed, feedHead, first);
    live().delayed = !!delayedRefresh;
    setLiveLost(false);
    // The lost stream's pill says so until this draws it again.
    if (changed("me") || lost) {
      renderMe();
      renderPlanDraftModels();
    }
    if (delayedRefresh) showStreamDelayed();
    // A peer's card says this agent's name and machine, and the steps on that peer, too. Drawing
    // the peers draws the composer's choices.
    if (peersChanged || changed("me") || (!paused && ids.length)) requestRedraw("peers");
    if (peersChanged) {
      // What else the peers' event draws again.
      if (!first) {
        renderMeAvatar();
        renderSquads();
        renderPlansDialog();
        renderWorkers();
        if (typeof developRenderProjects === "function") developRenderProjects();
      }
      if (typeof renderProjects === "function") renderProjects();
    }
    if (changed("me", "peers", "trusted", "squads") && typeof startRender === "function") startRender();
    if (!paused && (feedChanged || changed("trusted", "ignored", "peerNames"))) renderFeed();
    // Paused too: they are no news of the feed's, so Resume doesn't draw them.
    else getStartedRedraw(startSaid);
    if (!paused) {
      // What any card may say changed, or only some tasks did.
      if (runLists) requestRedraw("tasks");
      else if (ids.length) requestRedraw("tasks", { rows: true, ids });
    }
    // Paused too, as the peers' event does.
    if (peersOnCards() !== onCards) requestRedraw("tasks");
    else if (peersOnSomeCards() !== onSome) requestRedraw("tasks", { rows: true });
    if (!first && (changed("me") || peersChanged)) redrawChats();
    if (changed("releases", "backlogNeedsYou", "lessonsNeedYou") || JSON.stringify(state.inboxCounts) !== counts) {
      requestRedraw("needs-you");
    }
    // Keep the snapshot and event replay together. Only the first draw is
    // split across frames; each pane reads the latest state when it draws.
    if ((first || redraws().first) && typeof requestAnimationFrame === "function") redraws().first = true;
    else flushRedraws();
    // The Ask conversation's turns follow their tasks, paused or not.
    syncAskTurns(paused ? s.tasks : undefined);
    if (changed("approvals")) keepTasksPlace(renderApprovals);
    if (!paused) {
      live().shown.add("feed");
      live().shown.add("tasks");
    }
    liveHeard();
    releaseHeldEvents(s.seq);
    if (!loadState.full) {
      if (changed("approvals") && typeof onFactoryApprovals === "function") onFactoryApprovals();
      if (changed("approvals") && typeof onIdeasEvent === "function") onIdeasEvent();
      // Paused, the cards' run lists are read on Resume.
      if (runLists && !liveHold({ part: "runs", count: 0 })) await liveRuns();
      return;
    }
    loadState.full = false;
    // A new state may or may not have new runs: they are read on Resume, not counted as waiting.
    const runs = paused ? (liveHold({ part: "runs", count: 0 }), null) : liveRuns();
    // The first view reads only what it shows (#3182): the Tasks pane's cards as they come into
    // view, the Inbox once its page shows (#3523), with only what Needs you lists of it before,
    // and the agent's settings once a page of them shows (settingRead).
    await Promise.all([liveAudit(), runs, liveOps(), loadSchedules(), readSettings(), loadWorkers(),
      typeof liveScheduleSettings === "function" ? liveScheduleSettings() : null,
      loadChats(), loadChatMemory(),
      typeof loadDevelop === "function" ? loadDevelop($("#develop-view")?.hidden === true) : null,
      typeof loadDevelopAfter === "function" ? loadDevelopAfter() : null,
      typeof loadIdeas === "function" ? readShown("ideas", $("#ideas-panel"), loadIdeas, true) : null,
      typeof loadInbox === "function" ? loadInbox({ live: true }) : null,
      typeof loadInboxAsked === "function" ? loadInboxAsked() : null,
      typeof loadInboxHandlers === "function" ? readShown("inbox-handlers", $("#inbox-page"), loadInboxHandlers) : null]);
  } finally {
    endLoad(load);
  }
}

/** Reads the state again after a wait: the snapshot just read is older than the events drawn, so
 * it wasn't shown, and no later event may tell of what else it brought. A few tries, each after
 * twice as long, then none until a snapshot is as new as the page (stateCaughtUp). A try due
 * while the page is hidden waits until it shows (chaseShown). */
function chaseState() {
  const retries = 6;
  const chase = chaseState.chase ??= { tries: 0, timer: null, hidden: false };
  if (chase.timer !== null || chase.hidden || authLost || chase.tries >= retries) return;
  chase.timer = setTimeout(() => {
    chase.timer = null;
    chase.hidden = pageHidden();
    if (!chase.hidden) chaseRead();
  }, 1000 * 2 ** chase.tries);
  chase.tries += 1;
}

/** One try of chaseState. */
function chaseRead() {
  loadState().catch(() => {
    // Still behind: a read that failed after its snapshot was shown isn't tried again.
    if (chaseState.chase.tries) chaseState();
  });
}

/** The page shows again: makes the try that came due while it was hidden, if any. */
function chaseShown() {
  const chase = chaseState.chase;
  if (!chase?.hidden) return;
  chase.hidden = false;
  chaseRead();
}

/** The page shows a snapshot as new as its events: chaseState has nothing left to read. */
function stateCaughtUp() {
  const chase = chaseState.chase;
  if (!chase) return;
  if (chase.timer !== null) clearTimeout(chase.timer);
  Object.assign(chase, { tries: 0, timer: null, hidden: false });
}

/** The reads shared by Settings, Get started and live updates. */
function settingReaders() {
  const reads = {
    plans: loadPlanSettings, "merge-freeze": loadMergeFreezeSetting, lessons: loadLessonsPulls,
    deps: loadDepsPulls, reviews: loadPeerReviews, invites: loadInvites, "chat-settings": loadChatSettings,
    skills: loadSkills, accounts: loadRepoAccounts, branches: loadGithubBranches,
  };
  if (typeof loadTools === "function") reads.tools = loadTools;
  if (typeof loadConnect === "function") reads.connect = loadConnect;
  if (typeof loadFactory === "function") reads.factory = loadFactory;
  if (typeof loadFactoryCatalog === "function") reads.catalog = loadFactoryCatalog;
  if (typeof loadStandinInfo === "function") reads.standin = loadStandinInfo;
  if (typeof loadStandinLog === "function") reads["standin-log"] = loadStandinLog;
  if (typeof loadOwnerName === "function") reads["owner-name"] = loadOwnerName;
  if (typeof loadInboxRepos === "function") reads["inbox-repos"] = loadInboxRepos;
  if (typeof loadInboxHandlers === "function") reads.handlers = loadInboxHandlers;
  if (typeof loadInboxAssigned === "function") reads["inbox-assigned"] = loadInboxAssigned;
  if (typeof loadInboxStanding === "function") reads.standing = loadInboxStanding;
  if (typeof loadTunnel === "function") reads.tunnel = loadTunnel;
  if (typeof loadDevices === "function") reads.devices = loadDevices;
  if (typeof loadDraftDefaults === "function") reads["draft-defaults"] = loadDraftDefaults;
  if (typeof loadSettingsHistory === "function") reads.history = loadSettingsHistory;
  if (typeof loadApprovalMessages === "function") reads["approval-messages"] = loadApprovalMessages;
  return reads;
}

/** On a fresh state, refresh settings already in use and arm Get started's reads. A direct
 * Settings address waits for this first state before drawing the section. */
function readSettings() {
  const reads = settingReaders();
  // The stand-in's card a refresh reads again is drawn with the others of its frame (#3184).
  if (reads.standin) reads.standin = () => loadStandinInfo({ live: true });
  const pending = Object.entries(reads).map(([key, read]) => settingRead(key, read));
  // A message may have been sent while the page wasn't connected.
  if (typeof approvalCardsRead === "function") approvalCardsRead();
  if (typeof settingsPage !== "undefined" && settingsPage.route.open) settingsShow();
  return Promise.all(pending);
}

/** The audit log, read as the evidence runs above it come into view (#3182): its own section
 * shows only once the log says auditing is on. */
function liveAudit() {
  return readShown("audit", $("#runs-h")?.closest("section"), loadAudit, true);
}

/** The health panel, read while it is in view (#3182). */
function liveOps() {
  return readShown("ops", $("#health")?.closest("section"), loadOps, true);
}

/** The skills and agents (state.skills, state.agents), read once what draws them shows (#3182):
 * the Skills list in view, the plan composer's options or the plan editor. Settings shares its
 * own read between the factory and tools. Null while the read waits. */
function liveSkills() {
  const places = [
    ["skills", $("#skills-box"), true], ["skills-plan", $("#playbook-opts")],
    ["skills-editor", $("#plan-editor-page")],
  ];
  const read = () => {
    for (const [key] of places) listReads().delete(key);
    return loadSkills();
  };
  const shows = places.map(([key, node, inView]) => readWhenShown(key, node, read, inView));
  return shows.some(Boolean) ? read() : null;
}

/** The schedules, read while they are in view, or once Get started shows, whose Set up more
 * says whether any is set up (#3182). Null while the read waits. */
function liveSchedules(fresh = true) {
  const refresh = scheduleRefresh();
  if (refresh.pending) {
    refresh.again = true;
    return null;
  }
  const places = [["schedules", $("#schedules-h")?.closest("section"), true]];
  const start = $("#start");
  if (start) places.push(["schedules-start", start]);
  // readsShown can queue both callbacks together. Only the latest one still waiting is due.
  const resume = () => {
    if (refresh.deferred === resume) return liveSchedules();
  };
  const shows = places.map(([key, node, inView]) => readWhenShown(key, node, resume, inView));
  if (!shows.some(Boolean)) {
    refresh.deferred = resume;
    return null;
  }
  for (const [key] of places) listReads().delete(key);
  // Replace only this endpoint's pre-change answer, keeping normal page-load sharing.
  const path = "/api/schedules";
  refresh.reads = currentLoad()?.reads;
  if (fresh || refresh.deferred) refresh.reads?.delete(path);
  refresh.deferred = null;
  refresh.pending = scheduleRequest(path);
  return refresh.pending;
}

let events = null;
// A hidden tab holds no connection to the agent (#2020): the browser keeps 6 for all its tabs,
// and an open stream holds one. Hidden, the tab closes its stream; shown again, it opens it,
// and the stream's open reads again what the page shows. This beats one tab sharing its stream
// with the others: each tab works on its own, and no tab has to take over when another closes.
let streamPaused = false;
let eventsRetry = null;
// State-backed events wait while a snapshot is loading. Apply those not already covered
// by it in stream order, including any that arrive through a Dev Tunnel before the state.
const STATE_EVENTS = new Set(["me", "peers", "feed", "task", "tasks", "approvals", "approval-review-changed", "release-flows", "backlog-needs-you", "lessons-need-you"]);
let heldEvents = [];
let snapshotSeq;
/** The `seq` of the Inbox event whose counts show: an older snapshot doesn't replace them. A
 * function, as live() is, so the page's other functions reach it wherever they run. */
function inboxCountsShown() {
  return inboxCountsShown.state ??= { seq: undefined };
}
// The events that bring what changed with them: the others make the page read something again,
// so a load's reads begun before them are not shared after them (#3182).
const LOAD_KEEPS = new Set(["feed", "task", "tasks", "me", "peers", "approvals", "approval-review-changed", "keepalive", "repo-accounts", "release-flows", "backlog-needs-you", "lessons-need-you"]);
function receiveEvent(msg) {
  if (!LOAD_KEEPS.has(msg.type)) loadChanged();
  const inboxCounts = msg.collection === "inbox" && msg.inbox_counts;
  if (STATE_EVENTS.has(msg.type) || inboxCounts) {
    if (heldEvents) {
      heldEvents.push(msg);
      return;
    }
    // An older agent may not send sequence numbers.
    if (msg.seq <= snapshotSeq) return;
    // The Inbox's counts have a guard of their own (inboxCountsShown): a snapshot behind them
    // still shows the rest of what it brings.
    if (!inboxCounts && Number.isFinite(msg.seq)) snapshotSeq = msg.seq;
  }
  applyEvent(msg);
  // Get started, shown, reads its steps again on the events that change them (ui/start.js).
  if (typeof startOnEvent === "function") startOnEvent(msg);
}
function releaseHeldEvents(seq) {
  const held = heldEvents;
  heldEvents = null;
  snapshotSeq = seq;
  for (const msg of held) receiveEvent(msg);
}
function connectEvents() {
  if (authLost) return;
  streamPaused = false;
  const source = new EventSource(`/api/events?token=${encodeURIComponent(token)}`);
  events = source;
  watchStream(source, delayedRefresh ? STREAM_SILENCE : STREAM_OPEN_WAIT);
  // Reads again what the page shows: changes made while no stream was open show.
  const reload = (opened) => {
    // A reconnect can be to a restarted agent whose sequence starts over. Once the stream has
    // said where it starts, keep what it sent since: the next state may cover only `opened`.
    heldEvents = opened === undefined ? [] : (heldEvents ?? []).filter((msg) => msg.seq > opened);
    snapshotSeq = undefined;
    inboxCountsShown().seq = undefined;
    heardSeq = null;
    beginLoad();
    loadState().catch((err) => toast(err.message, "error"));
    Promise.resolve(liveSkills()).catch(() => {});
    // GitHub and Tracker load on their events, which a closed stream (a hidden tab) misses.
    onGithubEvent(true);
    onTrackerEvent();
  };
  // A new stream's first open (the first, one after the tab was hidden, the agent's reopen)
  // waits for its `opened`, which says which event it starts after: the page reads again only
  // if it missed one (#3182). Another open of the same stream (the browser reconnecting after
  // an error) reads again at once.
  source.onopen = () => {
    watchStream(source, STREAM_SILENCE);
    endStreamDelay();
    catchUpPrivateChat(true);
    source.opens = (source.opens ?? 0) + 1;
    if (source.opens === 1 && (stateRead || heardSeq !== null)) {
      source.awaitOpened = true;
      return;
    }
    // A native reconnect can read the cached state before the server's `opened`
    // watermark is ready. Check that read against the watermark as well.
    source.awaitOpened = true;
    reload();
  };
  source.addEventListener("opened", async (e) => {
    watchStream(source, STREAM_SILENCE);
    if (!source.awaitOpened || events !== source) return;
    source.awaitOpened = false;
    const opened = JSON.parse(e.data).seq;
    // What the page heard before this stream: an event heard on it while the state read
    // answers comes after `opened`, and says nothing of those the page missed before it.
    const heard = heardSeq;
    const read = await stateRead;
    const known = Math.max(read ?? -Infinity, heard ?? -Infinity);
    if (events !== source) return;
    if (!(known >= opened)) reload(opened);
    else liveBack();
  });
  source.onmessage = (e) => {
    watchStream(source, STREAM_SILENCE);
    live().heard = Date.now();
    const msg = JSON.parse(e.data);
    if (Number.isFinite(msg.seq)) heardSeq = Math.max(heardSeq ?? msg.seq, msg.seq);
    receiveEvent(msg);
  };
  source.addEventListener("keepalive", () => {
    watchStream(source, STREAM_SILENCE);
    liveHeard();
  });
  // The private chat's messages come on this stream too, so a tab holds one stream (#2020).
  source.addEventListener("private-chat", (e) => {
    watchStream(source, STREAM_SILENCE);
    rememberPrivate([JSON.parse(e.data)], true);
  });
  source.addEventListener("private-chat-refresh", () => {
    watchStream(source, STREAM_SILENCE);
    loadChanged();
    catchUpPrivateChat();
  });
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
      setLiveLost(true);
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
    connectEvents();
  }, wait);
}

/** Closes the stream while the tab is hidden, and opens it again once it is shown. */
function followTabVisibility() {
  document.addEventListener("visibilitychange", () => {
    if (authLost) return;
    if (document.visibilityState === "hidden") {
      pauseEvents();
      return;
    }
    if (streamPaused) connectEvents();
    chaseShown();
  });
}

/** Closes the stream, and every timer that would open it again, until connectEvents. */
function pauseEvents() {
  streamPaused = true;
  clearTimeout(streamWatch);
  clearTimeout(eventsRetry);
  const source = events;
  events = null;
  source?.close();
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
  live().delayed = false;
  const pill = $("#net-status");
  pill.dataset.state = "online";
  pill.title = "";
  if (state.me) renderMe();
  else pill.querySelector(".label").textContent = "Online";
}

function showStreamDelayed() {
  live().delayed = true;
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
    setLiveLost(true);
  });
  // The private chat's messages are held back with the stream.
  api(PRIVATE_CHAT).then(rememberPrivate).catch(() => {});
}

/** Every 5 minutes while the tab shows (#3181), what no event tells of: the health panel's
 * monitors and the machine invites' expiries, each only while its card shows (their `ops` and
 * `invites` events read them at once); GitHub, Tracker and Remote access, which answer from what
 * the agent last found (#3180) and look again once a request finds it stale, so a change made
 * elsewhere (a sign-in with the CLI, a new issue) shows; and the kept collections whose answer
 * named no collection, which no collection event follows. The Inbox and the stand-in's log,
 * queue and digest update on their collection events (onCollectionEvent). */
function refreshSlowPanels() {
  if (!token || authLost || document.hidden) return;
  if (sectionShows($("#health"))) Promise.resolve(liveOps()).catch(() => {});
  if (!settingsTemplate() && sectionShows($("#machine-invites"))) loadInvites();
  onGithubEvent(true);
  onTrackerEvent();
  settingRead("accounts", loadRepoAccounts);
  if (typeof loadTunnel === "function") settingRead("tunnel", loadTunnel);
  rereadUnversioned();
}

function applyEvent(msg) {
  if (msg.type === "feed") {
    if (msg.item.id != null && state.feed.some((item) => item.id === msg.item.id)) return;
    // The owner's own message shows at once, after what the feed held back.
    if (msg.item.self) liveRelease("feed");
    if (msg.item.self || !liveHold({ part: "feed", item: msg.item, count: 1 })) {
      appendFeed(msg.item);
      liveHeard("feed");
    }
  }
  else if (msg.type === "task") {
    if (liveHold({ part: "tasks", task: msg.task, count: 1 })) syncAskTurn(msg.task);
    else {
      upsertTask(msg.task, { live: true });
      liveHeard("tasks");
    }
  }
  else if (msg.type === "tasks") {
    if (live().paused) {
      liveHold({ part: "tasks", snapshot: true, tasks: msg.tasks, count: Math.max(1, liveChanges(state.tasks, msg.tasks)) });
      syncAskTurns(msg.tasks);
    } else {
      state.tasks = msg.tasks;
      requestRedraw("tasks", { rows: true });
      syncAskTurns();
      liveHeard("tasks");
    }
  }
  else if (msg.type === "audit") Promise.resolve(liveAudit()).catch((err) => toast(err.message, "error"));
  else if (msg.type === "runs") {
    if (!liveHold({ part: "runs", count: 1 })) liveRuns({ lists: true }).catch((err) => toast(err.message, "error"));
  }
  else if (msg.type === "schedules") Promise.resolve(liveSchedules()).catch((err) => toast(err.message, "error"));
  else if (msg.type === "keep-awake") showKeepAwake(msg.keep_awake);
  else if (msg.type === "limits" || msg.type === "plan-settings") {
    // A combined request already on its way can predate this change.
    if (planSnapshot.pending) planSnapshot.changed = true;
    else settingRead("plans", loadPlanSettings);
    if (msg.type === "limits") return;
    // Pending automatic resumes follow the owner's setting.
    if (!liveHold({ part: "runs", count: 1 })) liveRuns({ lists: true }).catch((err) => toast(err.message, "error"));
    settingRead("merge-freeze", loadMergeFreezeSetting);
    settingRead("lessons", loadLessonsPulls);
  }
  else if (msg.type === "tools") {
    if (typeof settingsPage !== "undefined") settingsPage.reads.delete("skills");
    Promise.resolve(settingRead("tools", loadTools)).catch((err) => toast(err.message, "error"));
    // A folder or the reviews this agent does for peers changed (#1127).
    settingRead("reviews", loadPeerReviews);
    // Skills and agents changed: a plan naming them is checked again.
    const skills = typeof settingsUses === "function" && settingsUses("skills") ? settingsRead("skills") : liveSkills();
    Promise.resolve(skills).then((read) => read !== null && schedulePlanCheck()).catch(() => {});
  }
  else if (msg.type === "ops") Promise.resolve(liveOps()).catch((err) => toast(err.message, "error"));
  else if (msg.type === "lessons") settingRead("lessons", loadLessonsPulls);
  else if (msg.type === "deps") settingRead("deps", loadDepsPulls);
  else if (msg.type === "approval-messages" && typeof loadApprovalMessages === "function") {
    settingRead("approval-messages", loadApprovalMessages);
    approvalCardsRead();
    if (typeof loadSettingsHistory === "function") settingRead("history", loadSettingsHistory);
  }
  else if (msg.type === "workers") loadWorkers().catch((err) => toast(err.message, "error"));
  else if (msg.type === "invites") settingRead("invites", loadInvites);
  else if (msg.type === "factory") onFactoryEvent(msg);
  else if (msg.type === "develop" && typeof onDevelopEvent === "function") onDevelopEvent(msg);
  else if (msg.type === "chats") onChatsEvent(msg);
  else if (msg.type === "chat-memory") onChatMemoryEvent(msg);
  else if (msg.type === "plan-draft") onPlanDraftProgress(msg.progress);
  else if (msg.type === "repo-skill") onRepoSkillProgress(msg);
  else if (msg.type === "repo-connect" && typeof onRepoConnectProgress === "function") onRepoConnectProgress(msg);
  else if (msg.type === "catalog" && typeof onFactoryCatalogEvent === "function") onFactoryCatalogEvent();
  else if (msg.type === "tunnel" && typeof onTunnelEvent === "function") onTunnelEvent();
  else if (msg.type === "github") onGithubEvent();
  else if (msg.type === "tracker") onTrackerEvent();
  else if (msg.type === "repo-accounts") onRepoAccounts(msg.accounts);
  // A collection the page keeps a copy of changed (#3181): it reads what changed since.
  else if (msg.type === "collection") {
    if (msg.collection === "inbox" && msg.inbox_counts && msg.version > (keptHeard().get("inbox") ?? -1)) {
      state.inboxCounts = msg.inbox_counts;
      inboxCountsShown().seq = msg.seq;
      requestRedraw("needs-you");
    }
    if (msg.collection === "state") stateNotice(msg);
    onCollectionEvent(msg);
    // While the Inbox's page is closed, Needs you reads what waits on you itself (#3523).
    if (msg.collection === "inbox" && typeof loadInboxAsked === "function") loadInboxAsked();
  }
  else if (msg.type === "ideas" && typeof onIdeasEvent === "function") onIdeasEvent();
  else if (msg.type === "release-flows") {
    state.releases = msg.releases;
    requestRedraw("needs-you");
  }
  else if (msg.type === "backlog-needs-you") {
    state.backlogNeedsYou = msg.backlog_needs_you;
    requestRedraw("needs-you");
  }
  else if (msg.type === "lessons-need-you") {
    state.lessonsNeedYou = msg.lessons_need_you;
    requestRedraw("needs-you");
  }
  else if (msg.type === "approvals") {
    const before = new Set((state.approvals ?? []).map((a) => a.id));
    state.approvals = msg.approvals;
    keepTasksPlace(renderApprovals);
    if (typeof onFactoryApprovals === "function") onFactoryApprovals();
    if (typeof onIdeasEvent === "function") onIdeasEvent();
    const asked = msg.approvals.filter((a) => !before.has(a.id));
    // Your own plan step asks to share your knowledge beyond its scope (#1551).
    const others = asked.filter((a) => !a.knowledge);
    // The factory asks you to sign off your own releases; a teammate asks for the rest.
    if (others.some((a) => !/^(Release|Sign off) agent /.test(a.title ?? ""))) toast("A teammate asks for your approval");
    else if (others.length) toast("A release of yours waits for your sign-off");
    else if (asked.length) toast("A plan step waits for you to approve sharing your knowledge beyond its scope");
  }
  else if (msg.type === "approval-review-changed") {
    const approval = (state.approvals ?? []).find((a) => a.id === msg.id);
    if (approval) {
      approval.delegation_error = msg.reason;
      const warning = document.getElementById(`approval-review-error-${msg.id}`);
      if (warning) {
        // It is above Tasks.
        keepTasksPlace(() => {
          warning.textContent = delegationErrorText(msg.reason);
          warning.hidden = !msg.reason;
        });
      }
    }
  }
  else if (msg.type === "me") {
    const startSaid = getStartedSays();
    state.me = msg.me;
    renderMe();
    renderPlanDraftModels();
    redrawChats();
    // Drawing the peers draws the composer's choices.
    requestRedraw("peers");
    getStartedRedraw(startSaid);
  }
  else if (msg.type === "peers") {
    const onCards = peersOnCards();
    const onSome = peersOnSomeCards();
    const startSaid = getStartedSays();
    state.peers = msg.peers;
    state.trusted = msg.trusted;
    state.ignored = msg.ignored;
    state.squads = msg.squads;
    state.peerNames = msg.peer_names ?? {};
    state.projects = msg.projects ?? [];
    // The last hour of each machine, dated by the boss's clock at `now_ms`.
    state.machineHistory = msg.machine_history ?? {};
    state.machineHistoryNow = msg.now_ms ?? Date.now();
    // This agent's avatar: whether it is a boss, and who shares its machine, go by its peers.
    renderMeAvatar();
    requestRedraw("peers");
    renderSquads();
    if (typeof renderProjects === "function") renderProjects();
    if (typeof developRenderProjects === "function") developRenderProjects();
    renderWorkers();
    redrawChats();
    // Get started's steps 3 and 4 say what the connected peers have.
    if (typeof startRender === "function") startRender();
    // The Plans view, open, shows each peer's plan steps and free slots as they change (#1499).
    renderPlansDialog();
    getStartedRedraw(startSaid);
    if (peersOnCards() !== onCards) requestRedraw("tasks");
    else if (peersOnSomeCards() !== onSome) requestRedraw("tasks", { rows: true });
  }
}

// ---------- wiring ----------
/// Edit / Preview (ui/md-preview.js) for the page's text boxes whose text is shown as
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
  // One load (#3182): what these and the state's loads read twice is read once.
  beginLoad();
  for (const load of [loadGithub, loadWorkiq, loadTracker]) load().catch(loadFailed);
  // The skills and the playbooks only once what draws them shows (#3182).
  Promise.resolve(liveSkills()).catch(loadFailed);
  Promise.resolve(readShown("playbooks", $("#playbook-opts"), loadPlaybooks)).catch(loadFailed);
  // The state loads now, not only once the stream opens: a relay may never pass it on (#1080).
  loadState().catch(loadFailed);
  // A tab opened hidden opens its stream once it is shown.
  followTabVisibility();
  if (document.visibilityState === "hidden") streamPaused = true;
  else connectEvents();
}

function openInviteDialog() {
  prepareDialog("#invite-dialog");
  clearInviteCommand();
  $("#invite-dialog").showModal();
  $("#invite-name").focus();
}

function initSettingsControls() {
  if (keepAwake) showKeepAwake(keepAwake, true);
  $("#copy-ticket").addEventListener("click", copyTicket);
  $("#add-peer-btn").addEventListener("click", () => openAddDialog());
  $("#trust-defaults").addEventListener("click", (e) => {
    openAddDialog();
    grantOpener = e.currentTarget;
  });
  $("#invite-open").addEventListener("click", openInviteDialog);
  $("#add-squad-btn").addEventListener("click", () => openSquadDialog());
  $("#tracker-btn").addEventListener("click", openTrackerDialog);
  $("#tracker-dialog").addEventListener("close", () => $("#tracker-btn").focus({ preventScroll: true }));
  $("#workiq-dialog").addEventListener("close", () => focusWorkiq("sign-in"));
  $("#workiq-budget-dialog").addEventListener("close", () => focusWorkiq("budget"));
  $("#workiq-channel-dialog").addEventListener("close", workiqChannelClosed);
  $("#share-tasks-dialog").addEventListener("close", () => focusShareTasks(taskLimitFolder));
  $("#link-repo-btn").addEventListener("click", openRepoDialog);
  $("#new-repo-btn").addEventListener("click", openRepoNewDialog);
  $("#add-project-btn").addEventListener("click", () => openProjectDialog());
  $("#tools-open").addEventListener("click", () => openTools());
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
  initDraftDefaults();
  $("#plan-delegate").addEventListener("click", changeDelegateSetting);
  $("#plan-merge").addEventListener("click", changeMergeSetting);
  $("#plan-merge-queue").addEventListener("click", changeMergeQueueSetting);
  $("#plan-merge-freeze").addEventListener("click", changeMergeFreezeSetting);
  $("#plan-cancel-ci").addEventListener("click", changeCancelCiSetting);
  $("#plan-upgrade-peers").addEventListener("click", upgradePeersSetting.change);
  $("#plan-install-releases").addEventListener("click", installReleasesSetting.change);
  $("#plan-work-off").addEventListener("click", workOffSetting.change);
  $("#plan-install-ci-rust").addEventListener("click", installCiRustSetting.change);
  $("#plan-bring-tools").addEventListener("click", bringToolsSetting.change);
  $("#plan-auto-limits").addEventListener("click", autoLimitsSetting.change);
  $("#plan-delegate-knowledge").addEventListener("click", delegateKnowledgeSetting.change);
  $("#plan-fix-main-first").addEventListener("click", fixMainFirstSetting.change);
}

function init() {
  whenSettingsReady(initSettingsControls);
  applyTheme();
  initLayout();
  $("#tasks-pane-needs-you").addEventListener("click", needsYouShowPane);
  holdBusyActivation(document);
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
  wireModeSwitch();
  radioGroup($("#feed-filter"), (btn) => setFeedShow(btn.dataset.feedShow));
  for (const b of document.querySelectorAll("[data-feed-show]")) {
    b.setAttribute("aria-checked", String(b.dataset.feedShow === feedShow));
    b.tabIndex = b.dataset.feedShow === feedShow ? 0 : -1;
  }
  // Scrolled to its top, the feed draws its earlier items (#3182, #3184), as Show more does.
  $("#feed").addEventListener("scroll", () => {
    if ($("#feed").scrollTop < 40 && $("#feed .feed-more")) loadEarlierFeed();
  }, { passive: true });

  $("#composer").addEventListener("submit", submitComposer);
  window.addEventListener("pagehide", () => {
    clearChatLookup();
    showChatContext();
    if ($("#invite-dialog").open && !$("#invite-result").hidden) {
      $("#invite-dialog").close();
      clearInviteCommand();
    }
  });
  window.addEventListener("pageshow", () => {
    if (!authLost && state.mode === "chat" && chat.active === "ask") renderChatAsk();
  });
  $("#chat-conversation").addEventListener("change", (change) => chooseChat(change.target.value));
  for (const id of ["chat-responder", "chat-model", "chat-effort", "chat-lookup"]) {
    $("#" + id).addEventListener("change", () => {
      // Another responder goes on in the same conversation: it gets none of what the last one
      // was sent, only the turns it answered there itself (#2061).
      if (id === "chat-responder") showChatContext();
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
  $("#chat-input").addEventListener("input", (edit) => {
    if (state.mode === "chat" && chat.active === "ask") updateChatQuestion(true, edit?.inputType);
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
  $("#playbook-pick").addEventListener("click", openPlaybookPicker);
  onDialogReady("#playbook-dialog", () => {
    $("#playbook-cancel").addEventListener("click", () => $("#playbook-dialog").close());
    $("#playbook-back").addEventListener("click", () => {
      setPlaybookStep("pick");
      $("#playbook-choices input:checked")?.focus();
    });
    $("#playbook-form").addEventListener("submit", submitPlaybook);
    $("#playbook-vars").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    // Filled in: on to the plan, to review and run it; otherwise back to the opener.
    $("#playbook-dialog").addEventListener("close", (e) => {
      const filled = e.target.returnValue === "filled";
      $(filled ? "#composer-input" : "#playbook-pick").focus({ preventScroll: !filled });
    });
  });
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
  const editingPlan = () => planEditorShown();
  planTrack = trackChoice($("#plan-track"), composer, composerChanged, inPlanMode);
  editorTrack = trackChoice($("#plan-editor-track"), editor, editorChanged, editingPlan);
  syncPlanModels = planModelChoice("plan-", composer, composerChanged, inPlanMode);
  syncEditorModels = planModelChoice("plan-editor-", editor, editorChanged, editingPlan);
  syncPlanKind = planKindChoice("plan-", composer, composerChanged, inPlanMode);
  syncEditorKind = planKindChoice("plan-editor-", editor, editorChanged, editingPlan);
  onDialogReady("#tracker-dialog", () => {
    $("#tracker-form").addEventListener("submit", submitTracker);
    for (const id of ["#tracker-repo", "#tracker-tasks-repo"]) $(id).addEventListener("input", syncTrackerFields);
    $("#tracker-cancel").addEventListener("click", () => $("#tracker-dialog").close());
  });
  onDialogReady("#board-add-dialog", () => {
    $("#board-add-form").addEventListener("submit", submitBoardAdd);
    $("#board-add-form").addEventListener("change", (e) => { if (e.target.getAttribute("name") === "board-add-which") { syncBoardAddFields(); countBoardAdd(); } });
    $("#board-add-numbers").addEventListener("input", boardAddTyped);
    $("#board-add-cancel").addEventListener("click", () => $("#board-add-dialog").close());
    $("#board-add-dialog").addEventListener("close", () => { boardAdd.seq += 1; clearTimeout(boardAdd.typing); $("#board-add-btn")?.focus({ preventScroll: true }); });
  });
  onDialogReady("#tracker-items-dialog", () => {
    $("#tracker-items-close").addEventListener("click", () => $("#tracker-items-dialog").close());
    $("#tracker-backlog").addEventListener("click", () => openBacklog());
    wireTrackerItems();
  });
  onDialogReady("#backlog-dialog", wireBacklog);
  onDialogReady("#backlog-settings-dialog", wireBacklogSettings);
  onDialogReady("#backlog-item-dialog", wireBacklogItem);
  onDialogReady("#repo-new-dialog", () => {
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
      if (back?.isConnected && !back.hidden) back.focus({ preventScroll: true });
    });
  });
  onDialogReady("#repo-dialog", () => {
    $("#repo-form").addEventListener("submit", submitRepo);
    $("#repo-slug").addEventListener("input", () => clearRepoLinkError($("#repo-error")));
    $("#repo-cancel").addEventListener("click", () => $("#repo-dialog").close());
  });
  onDialogReady("#github-dialog", () => {
    $("#github-form").addEventListener("submit", submitGithubLogin);
    $("#github-cancel").addEventListener("click", () => $("#github-dialog").close());
    $("#github-new-btn").addEventListener("click", signInAnother);
  });
  onDialogReady("#gh-flow-dialog", () => {
    $("#gh-flow-copy").addEventListener("click", () => ghFlow && copy(ghFlow.code, "Code"));
    $("#gh-flow-cancel").addEventListener("click", () => $("#gh-flow-dialog").close());
    $("#gh-flow-dialog").addEventListener("close", ghFlowClosed);
  });
  onDialogReady("#workiq-dialog", () => {
    $("#workiq-form").addEventListener("submit", submitWorkiqSignIn);
    $("#workiq-cancel").addEventListener("click", () => $("#workiq-dialog").close());
    $("#workiq-hosted-copy").addEventListener("click", () => copy($("#workiq-hosted-command").textContent, "Command"));
    $("#workiq-account").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  });
  onDialogReady("#workiq-budget-dialog", () => {
    $("#workiq-budget-form").addEventListener("submit", submitWorkiqBudget);
    $("#workiq-budget-cancel").addEventListener("click", () => $("#workiq-budget-dialog").close());
    for (const id of ["#workiq-per-day", "#workiq-per-run"]) {
      $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
  });
  onDialogReady("#workiq-channel-dialog", () => {
    $("#workiq-channel-form").addEventListener("submit", showWorkiqChannel);
    $("#workiq-channel-name").addEventListener("input", workiqChannelEdited);
    $("#workiq-channel-post").addEventListener("click", postWorkiqChannel);
    $("#workiq-channel-cancel").addEventListener("click", () => $("#workiq-channel-dialog").close());
  });
  onDialogReady("#peer-limits-dialog", () => {
    $("#peer-limits-form").addEventListener("submit", submitPeerLimits);
    $("#peer-limits-cancel").addEventListener("click", () => $("#peer-limits-dialog").close());
    $("#peer-limits-dialog").addEventListener("close", () => {
      const opener = peerLimitsPeer && document.getElementById(peerLimitsPeer.opener);
      if (opener && focusLost()) opener.focus({ preventScroll: true });
    });
    for (const id of Object.values(peerLimitsInputs())) {
      $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
  });
  onDialogReady("#capacity-apply-dialog", () => {
    const dialog = $("#capacity-apply-dialog");
    $("#capacity-apply-form").addEventListener("submit", submitCapacityApply);
    $("#capacity-apply-cancel").addEventListener("click", () => dialog.close());
    dialog.addEventListener("close", () => {
      if (capacityApply && (focusLost() || dialog.contains(document.activeElement))) focusCapacityProposal(capacityApply);
    });
  });
  onDialogReady("#peer-caps-dialog", () => {
    $("#peer-caps-form").addEventListener("submit", submitPeerCaps);
    $("#peer-caps-cancel").addEventListener("click", () => $("#peer-caps-dialog").close());
    $("#peer-caps-dialog").addEventListener("close", () => {
      const opener = peerCapsPeer && document.getElementById(peerCapsPeer.opener);
      if (opener && focusLost()) opener.focus({ preventScroll: true });
    });
    for (const [, id] of PEER_CAPS) {
      $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
  });
  onDialogReady("#checks-run-dialog", () => {
    $("#checks-run-form").addEventListener("submit", submitChecksRun);
    $("#checks-run-cancel").addEventListener("click", () => $("#checks-run-dialog").close());
    $("#checks-run-share").addEventListener("change", renderChecksRunList);
    $("#checks-run-dialog").addEventListener("close", () => {
      const opener = checksRunPeer && document.getElementById(checksRunPeer.opener);
      if (opener && focusLost()) opener.focus({ preventScroll: true });
    });
  });
  $("#skills-box").addEventListener("toggle", skillsToggled);
  $("#kb-import-btn").addEventListener("click", openKbImport);
  onDialogReady("#kb-import-dialog", () => {
    renderKbImportSources();
    $("#kb-import-form").addEventListener("submit", submitKbImport);
    $("#kb-import-cancel").addEventListener("click", () => $("#kb-import-dialog").close());
    $("#kb-import-dialog").addEventListener("close", () => $("#kb-import-btn").focus({ preventScroll: true }));
    $("#kb-import-sources").addEventListener("change", onKbImportSource);
    for (const id of KB_IMPORT_FIELDS) {
      $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
  });
  onDialogReady("#pr-dialog", () => {
    $("#pr-form").addEventListener("submit", submitPr);
    $("#pr-cancel").addEventListener("click", () => $("#pr-dialog").close());
  });
  // Slow panels read again now and then (#3181): the rest updates on the agent's events.
  opsRefresh = setInterval(refreshSlowPanels, 5 * 60 * 1000);
  onDialogReady("#run-dialog", () => {
    $("#run-close").addEventListener("click", () => $("#run-dialog").close());
  });
  onDialogReady("#graph-dialog", () => {
    $("#graph-close").addEventListener("click", () => $("#graph-dialog").close());
    $("#graph-dialog").addEventListener("close", closedGraphDialog);
  });
  $("#plans-btn").addEventListener("click", (e) => openPlansDialog(e.currentTarget));
  onDialogReady("#plans-dialog", () => {
    $("#plans-close").addEventListener("click", () => $("#plans-dialog").close());
    $("#plans-dialog").addEventListener("close", closedPlansDialog);
  });
  wireRunStats();
  onDialogReady("#pull-dialog", () => {
    $("#pull-cancel").addEventListener("click", () => $("#pull-dialog").close());
    $("#pull-form").addEventListener("submit", submitPull);
  });
  onDialogReady("#squad-dialog", () => {
    $("#squad-cancel").addEventListener("click", () => $("#squad-dialog").close());
    // Back to the button that opened it (a squad's own, if it is still there).
    $("#squad-dialog").addEventListener("close", () => {
      const back = squadOpener?.isConnected ? squadOpener
        : [...document.querySelectorAll("#squad-list button")].find((b) => b.getAttribute("aria-label") === squadOpener?.getAttribute("aria-label"));
      (back ?? $("#add-squad-btn"))?.focus({ preventScroll: Boolean(back) });
    });
    $("#squad-form").addEventListener("submit", submitSquad);
  });
  onDialogReady("#project-dialog", () => {
    $("#project-cancel").addEventListener("click", () => $("#project-dialog").close());
    // Back to the button that opened it (a project's own, if it is still there).
    $("#project-dialog").addEventListener("close", () => {
      const back = projectOpener?.isConnected ? projectOpener
        : [...document.querySelectorAll("#project-list button")].find((b) => b.getAttribute("aria-label") === projectOpener?.getAttribute("aria-label"));
      (back ?? $("#add-project-btn"))?.focus({ preventScroll: Boolean(back) });
    });
    $("#project-form").addEventListener("submit", submitProject);
  });
  onDialogReady("#share-tasks-dialog", () => {
    $("#share-tasks-cancel").addEventListener("click", () => $("#share-tasks-dialog").close());
    $("#share-tasks-form").addEventListener("submit", submitShareTasks);
  });
  onDialogReady("#peer-name-dialog", () => {
    $("#peer-name-cancel").addEventListener("click", () => $("#peer-name-dialog").close());
    $("#peer-name-dialog").addEventListener("close", closedPeerNameDialog);
    $("#peer-name-form").addEventListener("submit", submitPeerName);
    $("#peer-name").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  });
  onDialogReady("#checks-detect-dialog", () => {
    $("#checks-detect-cancel").addEventListener("click", () => $("#checks-detect-dialog").close());
    $("#checks-detect-try").addEventListener("click", tryChecksDetect);
    $("#checks-detect-form").addEventListener("submit", saveChecksDetect);
    // An answer that comes after it closed changes nothing.
    $("#checks-detect-dialog").addEventListener("close", () => {
      checksDetect.open++;
      focusChecksDetect(checksDetect.folder);
    });
  });
  onDialogReady("#team-dialog", () => {
    $("#team-cancel").addEventListener("click", () => $("#team-dialog").close());
    $("#team-form").addEventListener("submit", submitTeamPlan);
    $("#team-remove").addEventListener("click", removeTeamPlan);
    $("#team-who").addEventListener("change", showTeamBy);
  });
  $("#clear-tasks-btn").addEventListener("click", clearTasks);
  initTaskClear();
  initKbNew();
  onDialogReady("#kb-edit-dialog", setUpKbEdit);
  $("#add-monitor-btn").addEventListener("click", openMonitorDialog);
  onDialogReady("#monitor-dialog", () => {
    $("#monitor-cancel").addEventListener("click", () => $("#monitor-dialog").close());
    $("#monitor-dialog").addEventListener("close", () => $("#add-monitor-btn").focus({ preventScroll: true }));
    $("#monitor-form").addEventListener("submit", submitMonitor);
    $("#monitor-share").addEventListener("change", renderMonitorChecks);
    $("#monitor-check").addEventListener("change", renderMonitorCommand);
    $("#monitor-name").addEventListener("input", (e) => {
      e.target.dataset.typed = "1";
      e.target.removeAttribute("aria-invalid");
    });
  });
  $("#schedule-open").addEventListener("click", () => planTrack.ready() && openScheduleDialog());
  onDialogReady("#schedule-dialog", () => {
    $("#schedule-cancel").addEventListener("click", () => $("#schedule-dialog").close());
    $("#schedule-form").addEventListener("submit", submitSchedule);
    $("#schedule-anyway").addEventListener("click", confirmScheduleWaits);
    $("#schedule-draft").addEventListener("click", draftForSchedule);
    $("#schedule-replan").addEventListener("change", scheduleReplanChanged);
    $("#when-repeat").addEventListener("change", syncWhenPicker);
    for (const id of ["#when-time", "#when-every", "#when-unit", "#when-custom"]) $(id).addEventListener("input", previewWhen);
    $("#when-days").addEventListener("change", previewWhen);
  });
  onDialogReady("#confirm-dialog", () => {
    $("#confirm-cancel").addEventListener("click", () => $("#confirm-dialog").close(""));
  });
  onDialogReady("#cancel-plan-dialog", () => {
    $("#cancel-plan-back").addEventListener("click", () => $("#cancel-plan-dialog").close());
  });
  onDialogReady("#mark-handled-dialog", () => {
    $("#mark-handled-cancel").addEventListener("click", () => $("#mark-handled-dialog").close());
  });
  onDialogReady("#reply-address-dialog", () => {
    $("#reply-address-cancel").addEventListener("click", () => $("#reply-address-dialog").close());
  });
  $("#plan-expand").addEventListener("click", (e) => openPlanEditor(undefined, { opener: e.currentTarget }));
  $("#plan-draft-open").addEventListener("click", (e) => openPlanDraft(e.currentTarget));
  $("#plan-from-issue").addEventListener("click", openTrackerItems);
  $("#plan-describe").addEventListener("submit", submitPlanDraft);
  // A clear break starts a new drafting session (#2894): another issue, the goal emptied, or
  // Start over.
  $("#plan-draft-issue").addEventListener("change", planDraftIssueChanged);
  $("#plan-draft-goal").addEventListener("input", planDraftGoalTyped);
  $("#plan-draft-restart").addEventListener("click", planDraftRestartClicked);
  $("#plan-draft-stop").addEventListener("click", stopPlanDraft);
  $("#plan-draft-cancel").addEventListener("click", () => planBuilder.setView(planBuilder.view()));
  $("#plan-draft-provider").addEventListener("change", renderPlanDraftModels);
  $("#plan-draft-issue").addEventListener("input", (e) => {
    e.target.removeAttribute("aria-invalid");
    showPlanDraftIssueHint();
  });
  $("#plan-editor-text").addEventListener("input", onPlanEditorInput);
  $("#plan-editor-text").addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      $("#plan-editor-run").click();
    }
  });
  // However the editor's page closes, the plan goes back to the composer, and its drafting
  // session ends.
  $("#plan-editor-page").addEventListener("close", () => {
    endPlanDraftSession();
    setPlanDraftForSchedule(false);
    $("#composer-input").value = $("#plan-editor-text").value;
    if (!$("#composer-input").value.trim()) state.playbook = null;
    renderPlanExplain();
    schedulePlanCheck();
  });
  $("#plan-editor-run").addEventListener("click", runPlanEditor);
  // Schedule… leaves the page, the plan going back to the composer, for the schedule's dialog.
  $("#plan-editor-schedule").addEventListener("click", () => {
    if (!planBuilder.ready() || !editorTrack.ready()) return;
    planDraftPass();
    planEditorLeave();
    openScheduleDialog();
  });
  for (const id of ["#add-dialog", "#invite-dialog", "#squad-dialog", "#project-dialog", "#schedule-dialog", "#run-dialog", "#run-stats-dialog", "#playbook-dialog",
    "#github-dialog", "#repo-dialog", "#repo-new-dialog", "#repo-connect-dialog", "#repo-skill-dialog", "#repo-lessons-dialog", "#inbox-repo-dialog", "#inbox-handler-dialog", "#inbox-assigned-dialog", "#inbox-snooze-dialog", "#pr-dialog", "#tools-dialog", "#confirm-dialog", "#worker-dialog",
    "#share-tasks-dialog", "#peer-name-dialog", "#checks-detect-dialog",
    "#monitor-dialog", "#team-dialog", "#tracker-dialog", "#board-add-dialog", "#repo-account-dialog", "#repo-tracker-dialog", "#repo-review-dialog", "#tracker-items-dialog", "#gh-flow-dialog", "#models-dialog",
    "#backlog-dialog", "#backlog-settings-dialog", "#backlog-item-dialog",
    "#branch-dialog", "#pull-dialog", "#resume-dialog", "#workiq-dialog", "#workiq-budget-dialog", "#workiq-channel-dialog", "#kb-new-dialog", "#kb-edit-dialog", "#kb-import-dialog",
    "#peer-limits-dialog", "#capacity-apply-dialog", "#peer-caps-dialog", "#checks-run-dialog", "#chat-memory-model-dialog", "#chat-memory-chars-dialog",
    "#factory-new-dialog", "#factory-find-dialog", "#factory-agent-dialog", "#factory-catalog-dialog", "#develop-factory-dialog", "#result-dialog", "#standin-dialog", "#standin-setup-dialog",
    "#standin-gap-dialog", "#standin-grade-dialog", "#graph-dialog", "#plans-dialog", "#move-dialog", "#docs-dialog", "#idea-new-dialog", "#idea-dialog",
    "#image-view-dialog", "#cancel-plan-dialog", "#lessons-repair-dialog", "#lessons-repair-confirm-dialog", "#owner-merge-dialog",
    "#mark-handled-dialog", "#reply-address-dialog", "#activity-dialog", "#settings-history-dialog", "#approval-messages-dialog", "#approval-people-dialog", "#approval-ask-dialog", "#worker-view-dialog"]) guardDialog($(id));
  initDevelop();
  wireComposerFrame();
  initPlanEditorPage();
  initPlanDraftKeep();
  initChatList();
  initChatMemory();
  initChatMemorySettings();
  docsView.init();
  if (typeof initIdeas === "function") initIdeas();
  onDialogReady("#repo-skill-dialog", initRepoSkill);
  onDialogReady("#repo-lessons-dialog", initRepoLessons);
  initLessonsRepair();
  initRepoAccounts();
  if (typeof initRepoConnect === "function") initRepoConnect();
  if (typeof initInbox === "function") initInbox();
  onDialogReady("#result-dialog", () => {
    $("#result-close").addEventListener("click", () => $("#result-dialog").close());
  });
  onDialogReady("#activity-dialog", () => {
    $("#activity-close").addEventListener("click", () => $("#activity-dialog").close());
  });
  onDialogReady("#image-view-dialog", () => {
    $("#image-view-close").addEventListener("click", () => $("#image-view-dialog").close());
  });
  onDialogReady("#models-dialog", initModelsDialog);
  onDialogReady("#branch-dialog", initBranchReview);
  onDialogReady("#resume-dialog", initResumeDialog);
  onDialogReady("#move-dialog", initMoveDialog);
  $("#provider").addEventListener("change", renderTaskOptions);
  $("#target").addEventListener("change", () => { renderShareOptions(); renderModelOptions(); updateComposer(); });
  $("#share").addEventListener("change", () => { renderMcpOptions(); renderCheckOptions(); });
  $("#me-id").addEventListener("click", () => state.me && copy(state.me.id, "Endpoint id"));
  onDialogReady("#add-dialog", () => {
    $("#add-cancel").addEventListener("click", () => $("#add-dialog").close());
    // Back to the button that opened it: a peer's Change… (rebuilt by then: found by its label), or Add peer.
    $("#add-dialog").addEventListener("close", () => {
      const label = grantOpener?.getAttribute("aria-label");
      const back = grantOpener?.isConnected ? grantOpener
        : label ? [...document.querySelectorAll("#trust-list button")].find((b) => b.getAttribute("aria-label") === label) : null;
      (back ?? $("#add-peer-btn"))?.focus({ preventScroll: Boolean(back) });
    });
    $("#add-form").addEventListener("submit", submitAdd);
    $("#add-delegate").addEventListener("change", syncDelegateFields);
    $("#add-access").addEventListener("change", syncDelegateFields);
    $("#add-other").addEventListener("change", syncOtherPerson);
    $("#add-other").addEventListener("change", syncOwnOrOther);
    $("#add-own").addEventListener("change", syncOwnOrOther);
    $("#add-m365").addEventListener("change", syncM365Fields);
  });
  onDialogReady("#invite-dialog", () => {
    $("#invite-effort").append(...EFFORTS.map((effort) => el("option", { value: effort, text: effort })));
    $("#invite-cancel").addEventListener("click", () => $("#invite-dialog").close());
    $("#invite-dialog").addEventListener("close", () => {
      clearInviteCommand();
      if (!authLost && !settingsTemplate()) $("#invite-open")?.focus({ preventScroll: true });
    });
    $("#invite-add-folder").addEventListener("click", (e) => addInviteRow("folder", e.currentTarget));
    $("#invite-add-check").addEventListener("click", (e) => addInviteRow("check", e.currentTarget));
    $("#invite-form").addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    $("#invite-form").addEventListener("submit", submitInvite);
    $("#invite-copy").addEventListener("click", copyInviteCommand);
  });
  $("#live-pause").addEventListener("click", () => setLivePaused(!live().paused));
  elapsedTicker = setInterval(() => tickTimers(), 1000);

  startSession();
}

/** The page's timers, each second: how long each running task has run, each question has waited
 * for its answer and each step's progress line has gone on, in place (#2332): only the words that
 * moved on change, never the card or the section they are in. While live updates are paused, the
 * Tasks pane's stand still (#2619); the live parts' stamps say how fresh they are. */
function tickTimers(now = Date.now()) {
  const say = (node, text) => {
    if (node.textContent !== text) node.textContent = text;
  };
  const paused = live().paused;
  const held = (span) => paused && span.closest("#tasks-pane");
  for (const span of document.querySelectorAll(".elapsed[data-start]")) {
    if (held(span)) continue;
    const so = duration(now - Number(span.dataset.start));
    say(span, span.hasAttribute("data-waiting") ? `${so} so far` : `running ${so}`);
  }
  for (const span of document.querySelectorAll(".ask-elapsed[data-start]")) {
    say(span, duration(now - Number(span.dataset.start)));
  }
  for (const span of document.querySelectorAll(".progress-time[data-since]")) {
    if (!held(span)) progressTimeTick(span, now);
  }
  // How long each peer has waited to upgrade, on its card and in Settings › Peers (#2898).
  for (const span of document.querySelectorAll("[data-upgrade-wait]")) {
    upgradeWaitTick(span, now);
  }
  renderLive(now);
}

// The page's scripts are deferred and run in ui/index.html's order, those after this one
// (ui/inbox.js, ui/standin.js, ui/settings.js, ui/start.js…) once it has run. init waits until
// they all have (DOMContentLoaded), so no guard above skips a later script's function (#2563).
document.addEventListener("DOMContentLoaded", init, { once: true });
