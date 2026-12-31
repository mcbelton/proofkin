
// ---------- needs you ----------
// The Needs you strip (#2619), pinned at the top of the tasks pane, above the approvals, the
// Inbox and Tasks: everything that waits on the owner, in one place. Sign-offs (the approvals
// waiting for you, and Inbox actions' changes to sign off), merge holds, merges left to you or yours,
// pull request steps that need a person, plans whose start waits on them, lessons pull requests
// whose repair waits for them to pick a worker (#3995), and requests and drafts in the Inbox.
// Each item says
// what, where, why and since when, with the closed set's Needs you chip (ui/app/12-status.js),
// never Failed: what failed, timed out or lost contact doesn't wait on you here. No item has a
// dismiss: it goes once it is resolved, and the strip with the last of them.

/** How many items the strip lists before it folds the rest under "N more". */
function needsYouShownAtFirst() {
  return 5;
}

/** Why task or step `t` (GET /api/state's tasks) waits on the owner, if it does and the strip
 * lists it for itself: { rank, why, since_ms }, else null. A sign-off isn't: its approval is in
 * the strip already (state.approvals, the same request). */
function needsYouTaskWhy(t) {
  if (t.status !== "running" && t.status !== "waiting") return null;
  const p = t.progress ?? {};
  const since = t.waiting_since_ms ?? p.since_ms ?? t.started_ms ?? null;
  if (mergeHoldDue(t)) {
    const by = t.paused.merge.by;
    return {
      rank: 0, since_ms: t.paused.merge.at_ms ?? since,
      why: `Merge held: ${heldPullWords(t)} is ready to merge. ${by ? `Held by ${by}: release` : "Release"} the hold to merge it`,
    };
  }
  if (t.status !== "running") return null;
  if (p.needs?.cause) return { rank: 1, why: p.needs.cause, since_ms: since };
  if (p.owner_merge && !p.owner_merge.approved) {
    return { rank: 0, why: "Its .proofkin/ change waits for you: Merge as owner…", since_ms: since };
  }
  if (p.merge_left) return { rank: 0, why: "The boss left its merge to you", since_ms: since };
  if (p.merge_owner) return { rank: 0, why: "Its pull request is ready for you to merge", since_ms: since };
  if (p.retry || p.waiting === "person") {
    const difference = ciRustDifference(t.card?.activity?.rounds?.at(-1), t);
    if (difference) {
      const why = p.text && !p.retry ? (p.text.includes(difference) ? p.text : `${difference} ${p.text}`) : difference;
      return { rank: 1, why, since_ms: since };
    }
  }
  if (p.retry) return { rank: 1, why: "A maintenance round of its pull request didn't succeed: it needs you", since_ms: since };
  if (p.waiting === "person") return { rank: 1, why: p.text ? `Waits for a person: ${p.text}` : "Waits for a person", since_ms: since };
  return null;
}

/** A blocked wait needs a decision (#1094). An overlap alone doesn't: the work it
 * follows must be stuck (#4176), as in ui/task-groups.js. */
function needsYouPlanWhy(t) {
  if (t.plan == null || (t.status !== "running" && t.status !== "waiting")) return null;
  const waits = t.paused?.waits ?? [];
  const blocked = waits.find((w) => w.blocked);
  if (blocked) return `Its start waits for you: ${blocked.text}`;
  const stuck = waits.find((w) => w.work?.stuck);
  return stuck ? `${stuck.text}. ${stuck.work.why}` : null;
}

/** Approval request `a` (state.approvals) as the strip says why it waits on the owner. */
function needsYouApprovalWhy(a) {
  if (a.delegation_error) return delegationErrorText(a.delegation_error);
  if (a.knowledge) return "A step waits for you to share your knowledge beyond its scope";
  if (a.pull_request) return `${peerShown(a.from)} asks you to approve its pull request with your GitHub account`;
  if (a.plan_signoff) return "A plan waits for your sign-off";
  return "Waits for your approval";
}

/** The Inbox's requests whose actions wait on the owner (`inbox`, ui/inbox.js's inboxState),
 * each as { r, rank, why, since_ms }: one whose Inbox actions wait for a sign-off, or for a
 * practice draft's grade, since the first of them was proposed. Those done elsewhere, ignored,
 * archived or snoozed don't, nor a deleted one (#3523), which the page no longer holds. The
 * page holds them from the Inbox's page's reads, or, while it is closed, from
 * what Needs you read of them (inboxState.asked, #3523). The other requests that wait for the
 * owner's answer show as one item, `{ r: null, more }`, as the agent counts them (`counts`,
 * state.inboxCounts): the Inbox's page lists them. */
function needsYouInbox(inbox, counts = null) {
  const requests = new Map((inbox?.info?.requests ?? []).map((r) => [r.id, r]));
  for (const [id, r] of inbox?.asked ?? []) requests.set(id, r);
  // One the agent no longer has stays out, though the page read it before (#3523).
  for (const id of inbox?.askedGone ?? []) requests.delete(id);
  const asking = new Map();
  const drafts = new Map();
  const add = (waits, request, at) => {
    const was = waits.get(request) ?? { n: 0, since_ms: null };
    const ms = Number.isFinite(at) ? at * 1000 : null;
    waits.set(request, { n: was.n + 1, since_ms: ms !== null && (was.since_ms === null || ms < was.since_ms) ? ms : was.since_ms });
  };
  for (const run of inbox?.runs ?? []) {
    for (const p of run.proposals ?? []) {
      if (p.acted?.status === "asking") add(asking, run.request, p.acted.at);
      else if (p.acted?.status === "practice" && !p.acted.graded) add(drafts, run.request, p.acted.at);
    }
  }
  const out = [];
  for (const r of requests.values()) {
    if (r.state === "done" || r.state === "done_elsewhere" || r.state === "ignored" || r.state === "archived" || r.snoozed) continue;
    const signOffs = asking.get(r.id);
    const grades = drafts.get(r.id);
    const asked = r.asked_ms ?? null;
    if (signOffs) {
      out.push({ r, rank: 0, since_ms: signOffs.since_ms ?? asked, why: signOffs.n === 1 ? "An Inbox action's change waits for your sign-off"
        : `${signOffs.n} Inbox action changes wait for your sign-off` });
    } else if (grades) {
      out.push({ r, rank: 2, since_ms: grades.since_ms ?? asked, why: grades.n === 1 ? "A practice draft waits for your grade" : `${grades.n} practice drafts wait for your grade` });
    }
  }
  // The agent counts every request that waits on the owner (state.inboxCounts.needs_you); before
  // it has, the Inbox's page's reads do.
  const listed = new Set(out.map(({ r }) => r.id));
  const info = inbox?.info;
  const more = Number.isFinite(counts?.needs_you) ? counts.needs_you - listed.size
    : Number.isFinite(info?.total) && Number.isFinite(info?.counts?.waiting)
      ? info.counts.waiting - [...requests.values()].filter((r) => listed.has(r.id) && r.state === "waiting").length
      : [...requests.values()].filter((r) => r.state === "waiting" && !r.snoozed && !listed.has(r.id)).length;
  if (more > 0) out.push({ r: null, more, rank: 1, since_ms: null, why: more === 1 ? "It waits for your answer" : "They wait for your answer" });
  return out;
}

/** Everything that waits on the owner, in the order the strip lists it: what it blocks first
 * (sign-offs and merges, then questions and replies, then grading), then oldest first. Each is
 * { key, rank, what, where, why, since_ms, go }: `go` names what the item's button goes to
 * ({ kind: "task" | "plan" | "approval" | "inbox" | "release" | "backlog" | "lessons", id }). From `tasks` (state.tasks), `approvals`
 * (state.approvals), `inbox` (ui/inbox.js's inboxState, or null), `counts` (the agent's
 * count of the Inbox's, state.inboxCounts) and `lessons` (state.lessonsNeedYou). */
function needsYouItems(tasks, approvals, inbox, counts = null, releases = [], backlog = [], lessons = []) {
  const items = [];
  for (const { name, repository, number } of lessons) {
    items.push({
      key: `lessons:${name}#${number}`, rank: 1, what: `Lessons pull request #${number}`, where: repository,
      why: "Its repair waits for you: Address now… runs one round on a worker you pick", since_ms: null,
      go: { kind: "lessons", id: name },
    });
  }
  for (const { repository, number, why, run } of backlog) {
    items.push({
      key: `backlog:${repository}#${number}`, rank: 0, what: `Backlog #${number}`,
      where: repository, why, since_ms: null,
      go: { kind: "backlog", id: number, repo: repository.slice(repository.indexOf("/") + 1), run },
    });
  }
  for (const r of releases) {
    // One its owner stopped waits for nothing (#4742): only its card says what was done.
    if (!r.hold || r.enabled === false) continue;
    items.push({
      key: `release:${r.folder}`, rank: 0, what: r.version ? `Release v${r.version}` : "Automatic release",
      where: r.repo, why: needsYouReleaseWhy(r), since_ms: r.held_ms,
      go: { kind: "release", id: r.folder },
    });
  }
  for (const a of approvals ?? []) {
    items.push({
      key: `approval:${a.id}`, rank: 0, what: a.title, where: `From ${peerShown(a.from)}`,
      why: needsYouApprovalWhy(a), since_ms: a.asked_ms || null, go: { kind: "approval", id: a.id },
    });
  }
  const plans = new Set();
  for (const t of tasks ?? []) {
    const start = needsYouPlanWhy(t);
    if (start && !plans.has(t.plan)) {
      plans.add(t.plan);
      items.push({
        key: `plan:${t.plan}`, rank: 1, what: `Plan ${t.plan}`, where: "Waiting to start", why: start,
        since_ms: t.started_ms ?? null, go: { kind: "plan", id: t.plan },
      });
    }
    const wait = needsYouTaskWhy(t);
    if (!wait) continue;
    items.push({
      key: `task:${t.id}`, rank: wait.rank,
      what: t.plan != null && t.step ? `Step ${t.step} of plan ${t.plan}` : `Task ${t.id}`,
      where: `On ${peerTargetText(t.target)}`, why: wait.why, since_ms: wait.since_ms ?? null,
      ...(t.progress?.needs?.cause ? { oneLine: true } : {}),
      go: { kind: "task", id: t.id },
    });
  }
  for (const { r, more, rank, why, since_ms } of needsYouInbox(inbox, counts)) {
    if (!r) {
      items.push({
        key: "inbox:waiting", rank, count: more, what: `${more} Inbox ${more === 1 ? "request" : "requests"}`,
        where: "In the Inbox", why, since_ms, go: { kind: "inbox", id: null },
      });
      continue;
    }
    const place = typeof inboxNewestPlace === "function" ? inboxNewestPlace(r) : null;
    items.push({
      key: `inbox:${r.id}`, rank, what: r.headline || "No subject",
      where: place ? `${place.source_name || place.source} in ${place.where}` : "In the Inbox",
      why, since_ms, go: { kind: "inbox", id: r.id },
    });
  }
  const at = (item) => (Number.isFinite(item.since_ms) ? item.since_ms : Infinity);
  return items.sort((a, b) => a.rank - b.rank || at(a) - at(b));
}

/** Opens card `card` of the tasks pane (its heading's id less "-h") if it is collapsed. */
function needsYouOpenCard(card) {
  if (typeof setLayout !== "function" || typeof paneLayout === "undefined") return;
  if (paneLayout.cards.includes(card)) setLayout(layoutToggleCard(paneLayout, card));
}

/** Goes to what item `go` names ({ kind, id }): its step, task or plan in Tasks, its approval's
 * card, its release, its lessons pull request's row in Settings, or its request in the Inbox,
 * open, in view and focused. */
function needsYouGo(go) {
  if (go.kind === "lessons") {
    showLessonsPull(go.id);
    return;
  }
  if (go.kind === "backlog") {
    if (go.run) openRun(go.run);
    else openBacklog(go.repo, go.id);
    return;
  }
  if (go.kind === "release") {
    needsYouOpenCard("release-flows");
    const card = [...$("#release-flow-list").children].find((row) => row.dataset.release === go.id);
    card?.scrollIntoView?.({ block: "nearest" });
    card?.focus();
    return;
  }
  if (go.kind === "task" || go.kind === "plan") {
    needsYouOpenCard("tasks");
    if (go.kind === "task") showStep(go.id);
    else taskGroupsReveal(`plan:${go.id}`, go.run ? () => openRun(go.run) : null);
    return;
  }
  if (go.kind === "approval") {
    needsYouOpenCard("approvals");
    const card = $(`#approvals-list [data-approval="${go.id}"]`);
    card?.scrollIntoView?.({ block: "nearest" });
    (card ?? $("#approvals-h"))?.focus();
    return;
  }
  // The Inbox is a page of its own (#3523): its address opens it, with the request selected.
  const hash = typeof inboxPageHash === "function" ? inboxPageHash(go.id) : go.id ? `#inbox/${encodeURIComponent(go.id)}` : "#inbox";
  if (typeof location === "undefined") return;
  if (location.hash === hash) {
    if (typeof inboxPageApply === "function") inboxPageApply();
  } else {
    location.hash = hash;
  }
}

/** Item `item`'s row: its Needs you chip, a button that goes to it saying what it is, where,
 * why, and since when. */
function needsYouRow(item) {
  return el("li", { class: "needs-you-item", "data-needs-you": item.key },
    statusNode("needs_you"),
    el("button", {
      type: "button", class: "btn link needs-you-what", "data-needs-you-go": item.key,
      title: "Go to it", onclick: () => needsYouGo(item.go),
    }, item.what),
    el("span", { class: "needs-you-where", text: item.where }),
    Number.isFinite(item.since_ms) ? el("span", { class: "needs-you-since", text: `Since ${stamp(item.since_ms)}` }) : null,
    item.oneLine ? el("span", { class: "needs-you-why review-cause", title: item.why, text: item.why })
      : el("span", { class: "needs-you-why" }, ...wholeWords(item.why)));
}

/** How many items one announcement of the status line names before it counts the rest (#3142). */
function needsYouSaidAtMost() {
  return 3;
}

/** `whats` as one announcement names them: the first few, then how many more (#3142). */
function needsYouNamed(whats) {
  const most = needsYouSaidAtMost();
  const rest = whats.length - most;
  return rest > 0 ? `${whats.slice(0, most).join("; ")}; and ${rest} more` : whats.join("; ");
}

/** What entered and left the strip, from the keys it listed (`before`) to those it lists now
 * (`now`), each a Map of key to { what, count }: the line its status says, or "". An item that
 * stands for several (the Inbox's waiting requests, #3523) enters again when it counts more. */
function needsYouChanges(before, now) {
  const came = [...now].filter(([key, item]) => !before.has(key) || item.count > before.get(key).count)
    .map(([, item]) => item.what);
  const went = [...before].filter(([key]) => !now.has(key)).map(([, item]) => item.what);
  return [
    came.length ? `Needs you now: ${needsYouNamed(came)}.` : "",
    went.length ? `No longer needs you: ${needsYouNamed(went)}.` : "",
  ].filter(Boolean).join(" ");
}

/** What the page has read of what the strip lists (#3142): `state`, the tasks and approvals
 * (GET /api/state brings both; tasks whose state live updates' pause holds for Resume aren't
 * read yet); `inbox`, the Inbox with its handlers' runs (their sign-offs and drafts), or that
 * this profile has none; `settled`, the Inbox answered or failed to. */
function needsYouRead() {
  const held = typeof live === "function" && live().held.some((op) => op.part === "tasks" && op.snapshot);
  const tasks = Array.isArray(state.approvals) && !held;
  if (typeof inboxState !== "object" || !inboxState) return { state: tasks, inbox: true, settled: true };
  // The Inbox's page's reads, or Needs you's own while it is closed (#3523).
  const answered = inboxState.info != null || Boolean(inboxState.askedRead);
  const inbox = inboxState.available === false || (answered && Boolean(inboxState.runsRead));
  return { state: tasks, inbox, settled: inbox || answered || Boolean(inboxState.error) || Boolean(inboxState.askedError) };
}

/** The collapsed tasks pane head's count (#tasks-pane-needs-you, wired by init()): expands the
 * pane and puts the focus on the strip's heading. */
function needsYouShowPane() {
  if (typeof setLayout === "function" && typeof paneLayout !== "undefined" && paneLayout.right.collapsed) {
    setLayout(layoutToggle(paneLayout, "right"));
  }
  // The strip put off while the pane was collapsed is drawn now (#3184).
  if (typeof drawPutOff === "function") drawPutOff($("#needs-you"));
  // If only the unread Inbox needs attention, neither heading is visible yet.
  needsYouShowPane.waiting = $("#needs-you")?.hidden;
  const target = needsYouShowPane.waiting ? $("#tasks-pane-toggle") : $("#needs-you-h");
  target?.scrollIntoView?.({ block: "nearest" });
  target?.focus();
}

/** The Tasks pane's Inbox line (#inbox-line, #3523): how many of the Inbox's requests wait for
 * the owner, as the agent counts them (state.inboxCounts), never from the Inbox's list, which
 * only its page reads; when off, its last look and where to turn it on. Hidden for a profile without an Inbox
 * (`inbox` null) and until the agent has counted. */
function needsYouInboxLine(inbox) {
  const line = $("#inbox-line");
  if (!line) return;
  const counts = state.inboxCounts;
  const n = counts?.needs_you;
  const off = counts?.on === false;
  $("#inbox-line-enable").hidden = !off;
  const parts = [];
  if (off) {
    parts.push("The Inbox is off");
    if (Number.isFinite(counts.last_checked_ms)) parts.push(`Last checked ${stamp(counts.last_checked_ms)}`);
  } else if (counts?.status_error) {
    parts.push(`Couldn't tell whether the Inbox is on: ${counts.status_error}`);
  }
  if (counts?.inbox_error) parts.push(`The Inbox couldn't be counted: ${counts.inbox_error}`);
  else if (n > 0) parts.push(`${n} ${n === 1 ? "request waits" : "requests wait"} for you in the Inbox`);
  else if (n === 0 && !parts.length) parts.push("Nothing in the Inbox waits for you");
  const text = parts.join(" · ");
  line.hidden = !inbox || !text;
  const words = $("#inbox-line-text");
  if (words.textContent !== text) words.textContent = text;
}

/** Draws the strip from what the page knows (state.tasks, state.approvals, the Inbox), hidden
 * while nothing waits on the owner, and the tasks pane head's count of it (shown while the pane
 * is collapsed). Its status line, outside the panes, says what entered or left it once the first
 * draw with tasks, approvals and the Inbox read has set what it had (#3142): that draw says
 * nothing, and waits for Resume while live updates' pause holds the tasks. An Inbox, or its
 * handlers' runs, that couldn't be read then join it unsaid once they are. A button that had
 * focus keeps it when the strip is drawn again. */
function renderNeedsYou() {
  const strip = $("#needs-you");
  if (!strip || typeof state === "undefined") return;
  renderReleaseFlows(state.releases);
  const inbox = typeof inboxState === "object" && inboxState?.available !== false ? inboxState : null;
  const items = needsYouItems(state.tasks, state.approvals, inbox, state.inboxCounts, state.releases, state.backlogNeedsYou, state.lessonsNeedYou);
  needsYouInboxLine(inbox);
  const now = new Map(items.map((i) => [i.key, { what: i.what, count: i.count ?? 1 }]));
  const said = JSON.stringify(items.map(({ go, ...shown }) => shown));
  const changed = said !== renderNeedsYou.said;
  const read = needsYouRead();
  let seen = renderNeedsYou.seen ?? null;
  if (seen && read.inbox && !renderNeedsYou.inboxRead) {
    seen = new Map([...seen, ...[...now].filter(([key]) => key.startsWith("inbox:"))]);
  }
  if (seen) {
    if (changed) $("#needs-you-status").textContent = needsYouChanges(seen, now);
    renderNeedsYou.seen = now;
    renderNeedsYou.inboxRead = read.inbox;
  } else if (read.state && read.settled) {
    renderNeedsYou.seen = now;
    renderNeedsYou.inboxRead = read.inbox;
  }
  // An item may stand for several (the Inbox's waiting requests not read, #3182).
  const total = items.reduce((n, item) => n + (item.count ?? 1), 0);
  const count = $("#tasks-pane-needs-you");
  if (count) {
    // The agent includes the Inbox even before the pane opens. Keep its share of the
    // count as live tasks and approvals change between state reads.
    const local = items.filter((item) => item.go.kind !== "inbox").length;
    const head = Number.isFinite(state.inboxCounts?.needs_you) ? state.inboxCounts.needs_you + local : total;
    const error = state.inboxCounts?.inbox_error;
    count.hidden = head <= 0 && !error;
    count.title = error ? `The Inbox couldn't be counted: ${error}` : "Expand the tasks pane at what needs you";
    const text = head > 0 ? statusCounted("needs_you", head) : "";
    const label = $("#tasks-pane-needs-you-count");
    const value = error ? [text, "Inbox count unavailable"].filter(Boolean).join(" · ") : text;
    if (label.textContent !== value) label.textContent = value;
  }
  if (!changed) return;
  renderNeedsYou.said = said;
  // The strip is in the tasks pane: collapsed, or the page in the background, it is drawn once
  // it shows again, with the latest (#3184), while the count on the pane's head changes above.
  if (typeof deferWhileHidden === "function") {
    if (deferWhileHidden(strip, () => needsYouDrawStrip(items, total), needsYouStripShows)) return;
  }
  needsYouDrawStrip(items, total);
}

/** The live state and release-flows events carry every card, including releases with no hold.
 * When the focused Pause or Resume goes, the focus goes to the other one, else to the card. */
function renderReleaseFlows(releases = []) {
  const panel = $("#release-flows");
  if (!panel || renderReleaseFlows.shown === releases) return;
  renderReleaseFlows.shown = releases;
  panel.hidden = !releases.length;
  const list = $("#release-flow-list");
  const focused = list.contains(document.activeElement) ? document.activeElement : null;
  const folder = focused?.closest("[data-release]")?.dataset.release;
  const day = stampDay();
  reconcileList(list, releases, {
    key: (r) => r.folder,
    ...keyedRows(releaseCard, (r) => JSON.stringify([r, releaseActing().get(r.folder), day])),
  });
  if (!focused || list.contains(document.activeElement)) return;
  const other = { pause: "resume", resume: "pause" }[focused.getAttribute("data-focus")];
  releaseFocus(folder, other)?.focus({ preventScroll: true });
}

/** The control `name` (its data-focus) of folder `folder`'s release card, else the card. */
function releaseFocus(folder, name) {
  const card = [...$("#release-flow-list").children].find((row) => row.dataset.release === folder);
  return (name && card?.querySelector(`[data-focus="${name}"]`)) || card;
}

function releaseStage(stage) {
  return {
    trigger: "Waiting for the trigger", bump: "Version bump", merge: "Waiting for merge",
    checks: "Checks", ready: "Ready", publish: "Publishing", verify: "Checking the published release",
    deploy: "Upgrading the boss", restart: "Restarting the boss", deployed: "Released",
  }[stage] ?? stage;
}

function releaseNamed(r) {
  return r.version ? `release v${r.version} of ${r.repo}` : `the next release of ${r.repo}`;
}

/** Release `r`'s status in the closed set (ui/app/12-status.js), or null while it goes on. */
function releaseStatus(r) {
  if (r.paused_by_hand) return "paused";
  // One being fixed is held too while the boss can't sign in to GitHub or may not release it.
  if (r.hold || r.status === "needs_you") return "needs_you";
  if (r.paused_for_fix) return "paused";
  return r.check_again ? "waiting" : null;
}

/** What was tried for release `r`'s failure, oldest first, but what its hold says already. */
function releaseTried(r) {
  if (r.tried?.length) return r.tried.filter((what) => !r.hold?.includes(what));
  return [
    r.failed_jobs_rerun ? "The failed jobs were run again" : null,
    r.repairs > 0 ? releaseRepairs(r) : null,
  ].filter(Boolean);
}

function releaseRepairs(r) {
  return `${r.repairs} ${r.repairs === 1 ? "repair" : "repairs"}`;
}

/** Why held release `r` needs its owner, as the Needs you strip says it. */
function needsYouReleaseWhy(r) {
  const tried = releaseTried(r);
  return tried.length ? `${r.hold.replace(/\.$/, "")}. Tried so far: ${tried.join("; ")}` : r.hold;
}

function releaseFact(label, ...said) {
  return el("p", { class: "small" }, el("strong", { text: label }), " ", ...said);
}

/** What fixes release `r`'s failure: a link to its issue or pull request, or a button that goes
 * to its plan in Tasks. */
function releaseFixer(r, by) {
  if (!by) return "nothing yet";
  if (by.kind === "plan") {
    return el("button", {
      type: "button", class: "btn link", "data-focus": "fixer", title: "Go to it",
      onclick: () => needsYouGo({ kind: "plan", id: by.number }),
    }, `plan ${by.number}`);
  }
  const pull = by.kind === "pull_request";
  const href = /^https:\/\//i.test(by.url ?? "") ? by.url
    : `https://github.com/${r.repo}/${pull ? "pull" : "issues"}/${by.number}`;
  return externalLink(href, `${pull ? "pull request" : "issue"} #${by.number}`, undefined, { "data-focus": "fixer" });
}

/** The lines of release `r`'s card on why it doesn't go on, what goes on for it, and the
 * release it replaces or that replaces it. */
function releaseFacts(r) {
  // One its owner stopped (#4742) goes on with neither a resume nor a fix.
  const stopped = r.enabled === false;
  const { paused_by_hand: hand, paused_for_fix: fix, check_again: again } = stopped ? {} : r;
  const tried = r.hold || fix || again ? releaseTried(r) : [];
  const repairs = r.tried?.length && r.repairs > 0 ? ` (${releaseRepairs(r)})` : "";
  return [
    hand ? releaseFact("Paused by hand", `by ${hand.by} from ${hand.from} · ${stamp(hand.since_ms)}. `,
      fix ? "Once the fix is in, it still waits for you to resume it." : "It goes on once you resume it.") : null,
    fix ? releaseFact("Paused: being fixed", `· ${stamp(fix.since_ms)}.`,
      hand ? null : " It goes on by itself once the fix is in.") : null,
    fix ? releaseFact("What failed:", ...wholeWords(fix.what),
      fix.stage !== r.stage ? ` (stage: ${releaseStage(fix.stage)})` : null) : null,
    fix ? releaseFact("Being fixed by:", releaseFixer(r, fix.fixed_by)) : null,
    fix ? releaseFact("Waits for:", ...wholeWords(fix.waits_for)) : null,
    r.hold ? el("p", { class: "small warn-text", text: stopped ? r.hold : `On hold: ${r.hold}` }) : null,
    again ? releaseFact(again.after_fix ? "Its fix is in:" : "Resumed without its fix:",
      ...wholeWords(again.what.replace(/\.$/, "")),
      ". The failed check must run again and pass before the release goes on.") : null,
    tried.length ? releaseFact(`Tried so far${repairs}:`) : null,
    tried.length ? el("ol", { class: "plain-list" }, ...tried.map((what) => el("li", {}, ...wholeWords(what)))) : null,
    r.succeeded_by ? releaseFact("Unfinished:", `v${r.succeeded_by} takes its place.`) : null,
    r.replaces ? releaseFact("Replaces", `v${r.replaces}, which wasn't finished.`) : null,
  ];
}

function releaseCard(r) {
  const stopped = r.enabled === false;
  const status = stopped ? null : releaseStatus(r);
  const acted = releaseActing().get(r.folder);
  return el("li", { class: "task", tabindex: "-1", "data-release": r.folder },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", text: r.version ? `${r.repo} · v${r.version}` : r.repo }),
      status ? statusNode(status) : null),
    el("div", { class: "small" }, `${releaseStage(r.stage)} · `, stopped ? (r.held_ms ? `stopped ${stamp(r.held_ms)}` : "automatic releases are off")
      : el("span", { class: "elapsed", "data-start": r.entered_ms, "data-waiting": true },
        `${duration(Date.now() - r.entered_ms)} so far`)),
    ...releaseFacts(r),
    r.agents?.list.length ? releaseAgents(r.agents) : null,
    el("div", { class: "task-actions" },
      r.plan_id ? el("button", {
        type: "button", class: "btn small", "data-focus": "bump-plan",
        onclick: () => needsYouGo({ kind: "plan", id: r.plan_id, run: r.run }),
      }, `Bump plan ${r.plan_id}`) : null,
      !stopped && r.pause_refused === null ? releaseButton(r, "pause") : null,
      !stopped && r.resume_refused === null ? releaseButton(r, "resume") : null),
    acted?.error && acted.of === releaseActed(r)
      ? el("p", { class: "form-error", role: "alert", text: acted.error }) : null);
}

/** The Pause and Resume requests under way ({ going }) or that failed ({ error, of }), by the
 * release's folder: kept here, as a live update can draw the card again meanwhile. */
function releaseActing() {
  return (releaseActing.map ??= new Map());
}

/** What of release `r` an error of its buttons is about: once it changed, the error goes. */
function releaseActed(r) {
  return JSON.stringify([r.version, r.stage, r.paused_by_hand, r.paused_for_fix]);
}

/** Release `r`'s button for `action`, "pause" or "resume". While either's request runs both are
 * aria-disabled, and the pressed one says so. */
function releaseButton(r, action) {
  const going = releaseActing().get(r.folder)?.going;
  const pause = action === "pause";
  const said = going === action ? (pause ? "Pausing…" : "Resuming…") : pause ? "Pause" : "Resume";
  return el("button", {
    type: "button", class: "btn small", "data-icon": pause ? "pause" : "run", "data-focus": action,
    "aria-label": `${said} ${releaseNamed(r)}`,
    title: pause ? "The boss starts nothing more for it until you resume it" : "The release goes on from this stage",
    ...(going === action ? drawnBusy(true) : { "aria-disabled": going ? "true" : null }),
    onclick: () => (pause ? releaseAct(r, "pause") : releaseResume(r)),
  }, said);
}

/** Resumes release `r`, whichever way it is paused. One whose fix isn't in asks first, in the
 * agent's words, and asks again if what failed changed meanwhile. */
async function releaseResume(r) {
  if (releaseActing().get(r.folder)?.going) return;
  let asked = false;
  let confirm = r.resume_confirm;
  do {
    if (confirm && !(await confirmDialog({
      title: `Resume ${releaseNamed(r)} without its fix?`,
      body: asked ? `What failed changed since you were asked. ${confirm.text}` : confirm.text,
      confirm: `Resume ${r.version ? `v${r.version}` : "the next release"} without its fix`,
      irreversible: true,
      focusFallback: () => releaseFocus(r.folder, "resume"),
    }))) return;
    asked = Boolean(confirm);
    confirm = await releaseAct(r, "resume", confirm?.token);
  } while (confirm);
}

/** Sends `action`, "pause" or "resume", for release `r`, with the `token` of what its owner
 * confirmed, if any. Its card says why it failed. Resolves what the agent wants confirmed
 * first, else null. */
async function releaseAct(r, action, token) {
  const acting = releaseActing();
  if (acting.get(r.folder)?.going) return null;
  const redraw = () => {
    renderReleaseFlows.shown = null;
    renderReleaseFlows(state.releases);
  };
  acting.set(r.folder, { going: action });
  redraw();
  const before = state.releases;
  let failed = null;
  try {
    const done = await api(`/api/repos/${encodeURIComponent(r.folder)}/release/${action}`, {
      method: "POST", ...(token ? { body: JSON.stringify({ confirm: token }) } : {}),
    });
    // A list that came meanwhile is newer than this answer.
    if (done.release && state.releases === before) {
      state.releases = before.map((x) => (x.folder === r.folder ? done.release : x));
    }
    if (done.message) toast(done.message);
    return null;
  } catch (err) {
    if (err.body?.confirm) return err.body.confirm;
    failed = err.message;
    return null;
  } finally {
    acting.delete(r.folder);
    const now = state.releases?.find((x) => x.folder === r.folder);
    if (failed && now) acting.set(r.folder, { error: failed, of: releaseActed(now) });
    redraw();
  }
}

/** The other agents on the boss's machine: those still to upgrade to its last release, each with
 * why it waits, and those that did (#4742). */
function releaseAgents({ version, list }) {
  const label = {
    not_asked: "Not asked yet", away: "Away", busy: "Busy", on_hold: "On hold", upgrading: "Upgrading",
  };
  const behind = list.filter((agent) => agent.state !== "upgraded");
  const upgraded = list.filter((agent) => agent.state === "upgraded").map((agent) => agent.name);
  return el("div", { class: "small release-agents" },
    behind.length ? el("p", { text: `Agents on this machine still to upgrade to v${version}:` }) : null,
    behind.length ? el("ul", {}, ...behind.map((agent) => el("li", {
      text: `${agent.name}: ${label[agent.state] ?? agent.state}${agent.why ? ` – ${agent.why}` : ""}`,
    }))) : null,
    upgraded.length ? el("p", { text: `Upgraded to v${version}: ${upgraded.join(", ")}` }) : null);
}

/** Whether the Needs you strip may be drawn now (#3184): its pane shows, and isn't collapsed
 * (a phone shows its one pane whole), and the page isn't in the background. Asked of the pane,
 * as the strip is hidden while nothing waits on the owner. */
function needsYouStripShows(strip) {
  const pane = strip.parentNode;
  if (!pane || !sectionShows(pane) || pageHidden()) return false;
  return !(pane.matches?.(".pane[data-collapsed]") && !phoneLayout());
}

/** How many of the folded items the fold draws at a time, with Show more for the next (#3184). */
function needsYouFoldPage() {
  return 25;
}

/** The rows of `items` drawn into list `list` by their keys (#3184): a row whose item says the
 * same is kept as it is, so a change to one item draws no other row. With `page`, a page at a
 * time with Show more (windowList). */
function needsYouRows(list, items, page = 0) {
  const day = stampDay();
  const rows = keyedRows(needsYouRow, (item) => JSON.stringify([item, day]));
  const options = { key: (item) => item.key, ...rows };
  if (page) windowList(list, items, { ...options, page, noun: "items", focusRow: (row) => row.querySelector("[data-needs-you-go]")?.focus() });
  else reconcileList(list, items, options);
}

/** Draws the Needs you strip with `items`, `total` in all (renderNeedsYou). Each row is kept by
 * its item's key and drawn again only once its item changed (#3184); past five, the rest fold
 * under "N more", whose list is drawn a page at a time, and only while it is open. A button
 * that had focus keeps it. */
function needsYouDrawStrip(items, total) {
  const strip = $("#needs-you");
  strip.hidden = !items.length;
  const head = statusCounted("needs_you", total);
  if ($("#needs-you-h").textContent !== head) $("#needs-you-h").textContent = head;
  const focused = strip.contains(document.activeElement) ? document.activeElement.dataset?.needsYouGo : null;
  const first = needsYouShownAtFirst();
  const more = items.slice(first);
  needsYouRows($("#needs-you-list"), items.slice(0, first));
  needsYouDrawFold(more);
  if (focused && !strip.contains(document.activeElement)) {
    [...strip.querySelectorAll("[data-needs-you-go]")].find((b) => b.dataset.needsYouGo === focused)?.focus();
  }
  if (needsYouShowPane.waiting && !strip.hidden) {
    needsYouShowPane.waiting = false;
    if (document.activeElement === $("#tasks-pane-toggle")) $("#needs-you-h").focus();
  }
}

/** The fold under the strip's first items with `more`, the rest: kept from draw to draw, so it
 * stays open or closed as the owner left it; none while nothing is left to fold. Its list is
 * drawn while it is open, else once it opens (#3184). */
function needsYouDrawFold(more) {
  const holder = $("#needs-you-fold");
  let fold = holder.querySelector("details.needs-you-more");
  if (!more.length) {
    if (fold) holder.replaceChildren();
    return;
  }
  if (!fold) {
    const list = el("ol", { class: "needs-you-list", id: "needs-you-more-list" });
    fold = el("details", {
      class: "needs-you-more", open: Boolean(renderNeedsYou.moreOpen),
      ontoggle: (e) => {
        renderNeedsYou.moreOpen = e.currentTarget.open;
        if (e.currentTarget.open && typeof drawPutOff === "function") drawPutOff(list);
      },
    }, el("summary", {}), list);
    holder.replaceChildren(fold);
  }
  const summary = fold.querySelector("summary");
  const words = `${more.length} more`;
  if (summary.textContent !== words) summary.textContent = words;
  const list = fold.querySelector("ol");
  const draw = () => needsYouRows(list, more, needsYouFoldPage());
  if (typeof deferWhileHidden === "function" && deferWhileHidden(list, draw)) return;
  draw();
}
