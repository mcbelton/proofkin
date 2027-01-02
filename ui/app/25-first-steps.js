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
        el("button", { "data-icon": "add", type: "button", class: "btn small", onclick: openWorkerDialog }, "New worker")) : null,
      step(canOwn ? 4 : 3, false, "Starting an app? Make its repository", "A new GitHub repository from a starter, with its checks and CI, linked here or on your worker.",
        el("button", { "data-icon": "add", type: "button", class: "btn small", onclick: openRepoNewDialog }, "New repository")),
      step(canOwn ? 5 : 4, (state.projects ?? []).length > 0, "An app of several repositories? Make it a project",
        "Its web app, API and infrastructure planned together: each step goes to its repository, and the pull requests merge in order.",
        el("button", { "data-icon": "add", type: "button", class: "btn small", onclick: (e) => openProjectDialog(null, e.currentTarget) }, "New project")),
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

/** What getStartedNode says of this agent's linked repositories and its projects, as a string to
 * compare: the feed is drawn again once it changes (getStartedRedraw). */
function getStartedSays() {
  const noCi = (state.me?.shares ?? []).find((s) => s.no_ci);
  return JSON.stringify([noCi ? [noCi.name, noCi.pull_requests, noCi.merge_without_ci] : null, (state.projects ?? []).length > 0]);
}

/** Draws the first steps again, while they show, if they no longer say what they `said`. */
function getStartedRedraw(said) {
  if (getStartedSays() !== said && $("#feed .get-started")) renderFeed();
}

function copyTicket() {
  if (!state.me) return;
  copy(state.me.ticket, "Ticket");
  localStorage.setItem(`${GET_STARTED_KEY}-ticket`, "copied");
  if ($("#feed .get-started")) renderFeed();
}

/** Lets the boss merge pull requests in shared folder `s`, whose repository has no CI, on
 * the checks this agent runs on them (#1153). Named by what it says (Saving… while it saves);
 * what it does is in its tooltip. */
function mergeOnChecksButton(s) {
  const label = "Merge on checks";
  const button = el("button", {
    type: "button", class: "btn small",
    title: `Let the boss merge ${s.name}'s pull requests on this agent's checks: in a repository with no CI workflow, the boss merges a pull request once this agent ran the folder's checks on it merged with its base and they passed; their signed record goes on the pull request`,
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
  const more = el("button", { type: "button", class: "btn small link", "aria-expanded": String(open), "data-focus": `prompt:${t.id}` },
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
// Each status's word by its key, from the one set (ui/app/12-status.js).
const STATUS_TEXT = statusWords();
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

function taskWait(t) {
  // What ended waits for nothing, whatever it still carries (#4602).
  if (t.status !== "running" && t.status !== "waiting") return null;
  if (t.approval_wait?.kind === "answer") {
    return { kind: "person", text: t.approval_wait.owner ? "Waiting for you" : `Waiting for ${t.target}` };
  }
  if (t.status !== "running") return null;
  const { waiting, phase } = t.progress ?? {};
  switch (waiting) {
    case "github": return { kind: "external", text: "Waiting on GitHub" };
    case "merge": if (!t.paused?.merge) return { kind: "external", text: "Waiting to merge" };
      // Held, and its failing main or a sign-off holds it too (#4575).
      if (t.progress.main_failing && !mergeHoldDue(t)) return { kind: "external", text: "Waiting to merge" };
      return { kind: "person", text: mergeHoldDue(t) ? "Waiting for the merge hold to be released" : "Waiting for a sign-off" };
    case "retry": return { kind: "external", text: "Waiting to retry" };
    case "peer": return { kind: "external", text: "Waiting for its peer" };
    case "folder": return { kind: "external", text: "Waiting for a folder" };
    case "person": return { kind: "person", text: t.progress.needs ? "Waiting for you" : "Waiting for a person" };
    case "signoff": return { kind: "person", text: "Waiting for a sign-off" };
    default: return !waiting && phase === "queued"
      ? { kind: "external", text: holdWaitText(t.progress) ?? "Queued for a slot" } : null;
  }
}

/** What a queued step whose peer's machine holds it back waits for (#4247), on its card and on
 * its plan's graph (ui/plan-graph.js): "Waiting for memory", "Waiting: machine at 5 of 5"; null
 * for any other wait. */
function holdWaitText(progress) {
  const words = reportedHold(progress)?.words;
  if (!words) return null;
  return words.startsWith("waiting ") ? `W${words.slice(1)}` : `Waiting: ${words}`;
}

/** What a waiting step waits for, for its badge's tooltip. */
function waitingTitle(progress) {
  const hold = reportedHold(progress);
  if (hold) return `Held by its peer's machine: ${hold.words}`;
  if (!progress?.waiting && progress?.phase === "queued") return "Waiting for a free task slot on its peer";
  return WAITING_ON[progress?.waiting] ?? "Waiting for something outside its peer";
}

function taskStatusText(t) {
  return taskWait(t)?.text ?? statusEntry(statusOfTask(t)).word;
}

/** What task `t` waits for, beside its status chip, which says only its status ("on GitHub"
 * beside Waiting), after a space so the card's text reads as one ("Waiting on GitHub"); null
 * when it waits for nothing more than its chip says. */
function statusDetailNode(t) {
  const text = taskWait(t)?.text.replace(/^Waiting(?:: | (?=on |to |for ))/, "");
  return text && text !== "for you" ? [" ", el("span", { class: "status-detail", text })] : null;
}

const openRounds = new Set();

/** A pull request step's latest maintenance round, as posted on its pull request: the
 * status line says what the step waits for now. Its words are partly the model's, so
 * nothing in them is linked but web links, whose host shows (text from outside, #2624). */
function lastRoundNode(t) {
  const details = el("details", { class: "task-round", open: openRounds.has(t.id) || undefined },
    el("summary", { text: "Last maintenance round" }),
    el("div", { class: "result", tabindex: "0", role: "region", "aria-label": `Last maintenance round of step ${t.step}` },
      renderMarkdown(t.last_round, { untrusted: true })));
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
    away: `waiting for ${r.peer}, which isn't connected, to check what changed since its review${again}`,
    commented: `${r.peer} reviewed${how}: commented${comments}${again}`,
    changes_requested: `${r.peer} reviewed${how}: changes requested${comments}${again}`,
    copilot_requested: `${r.peer} asked GitHub's Copilot code review${again}`,
    refused: `${r.peer} didn't review: ${r.error ?? "it doesn't review this repository for this agent"}`,
    failed: `${r.peer} couldn't review${how}: ${r.error ?? "no reason given"}`,
    // The boss didn't ask it (#2311): "belton-devbox-ai skipped: a personal machine; …".
    skipped: `${r.peer} skipped: ${r.error ?? "not asked"}`,
  }[r.state] ?? `${r.peer}: ${r.state}`;
  const problem = r.state === "refused" || r.state === "failed";
  // What its posted review left undone: a fix it couldn't check, or a thread it couldn't answer.
  const undone = (r.state === "commented" || r.state === "changes_requested") && r.error ? ` · ${r.error}` : "";
  // Its link: the review, or the pull request GitHub's Copilot reviews.
  const link = r.state === "copilot_requested" ? ["pull request", "pull request on GitHub, where Copilot reviews it"]
    : ["review", `${r.peer}'s review on GitHub`];
  return el("p", { class: `task-progress peer-review ${r.state}${problem ? " warn-text" : ""}`, title: `Since ${stamp(r.since_ms)}` },
    text,
    undone,
    r.url ? " · " : null,
    r.url ? externalLink(r.url, ...link) : null);
}

/** A peer asked to approve a pull request step's pull request (#1128): "src/: belton-devbox
 * approves automatically: reviewing, 2 min", then how it ended, with a link to its approval.
 * A comment-only peer's decision is a comment, which approves nothing (#1209). */
function peerApprovalNode(a) {
  // The boss doesn't ask it (#2311): "belton-devbox-ai skipped: a personal machine; …".
  if (a.state === "skipped") {
    return el("p", { class: "task-progress peer-approval skipped", title: `Since ${stamp(a.since_ms)}` },
      `${a.peer} skipped: ${a.reason ?? "not asked"}`);
  }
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

/** The base branch's merge rules a pull request step's pull request doesn't meet yet (#2496):
 * "Merge rules: 2 unresolved conversations (README.md:1, src/lib.rs:4) · required check
 * `test` hasn't started", each conversation a link to it on GitHub or Azure DevOps. */
function mergeRulesNode(rules) {
  const line = rules.flatMap((rule, i) => {
    const links = (rule.links ?? []).flatMap((link, j) => [j ? ", " : "",
      externalLink(link.url, link.label, `${link.label} on ${linkHost(link.url)}`)]);
    return [i ? " · " : "", rule.text, ...(links.length ? [" (", ...links, ")"] : [])];
  });
  return el("p", { class: "task-progress merge-rules" }, "Merge rules: ", ...line);
}

/** The host a link goes to, for its label: "github.com", "dev.azure.com". */
function linkHost(url) {
  return /^https?:\/\/([^/?#]+)/i.exec(url ?? "")?.[1] ?? "its host";
}

/** How the boss merges a pull request step's pull request under the base branch's rules
 * (#2496): "Merge method: squash", "Merge method: GitHub's merge queue". */
function mergeMethodNode(method) {
  return el("p", { class: "task-progress merge-method" }, `Merge method: ${method}`);
}

/** Who merges pull request step `t`'s pull request, and why (#4620), from its `merge_by`
 * ({ who, from, why }): `why` in the boss's words, which also say when a setting couldn't be
 * read, after who merges unless they already say it. None for a step without it. */
function mergeByNode(t) {
  const by = t.merge_by ?? t.progress?.merge_by;
  const who = { owner: "The owner merges", boss: "The boss merges" }[by?.who];
  const why = String(by?.why ?? "").trim();
  if (!who && !why) return null;
  const text = !who || why.startsWith(who) ? why : why ? `${who}: ${why}` : `${who}.`;
  return el("p", { class: "task-progress merge-by", text });
}

/** Merge as owner… (#3040), by `plan:step`: the approvals under way, whose button stays busy
 * and says so while the cards are drawn again, and the last refusal of each ({ hash, text }), in
 * the agent's words, shown while the card shows the diff it refused until the next try. */
const ownerMerges = { going: new Set(), errors: new Map() };

/** The `.proofkin/` files a merge left to its owner changes (`progress.owner_merge.files`). */
function ownerMergeFiles(om) {
  return Array.isArray(om?.files) ? om.files.map(String) : [];
}

/** The revision the boss read this diff against, not a possibly newer pull request update. */
function ownerMergeScope(om) {
  const scope = [];
  if (om.head) scope.push(" at head ", el("span", { class: "mono", text: om.head.slice(0, 7) }));
  if (om.base) {
    scope.push(" on base branch ", el("bdi", { class: "mono", text: om.base }));
    if (om.base_commit) scope.push(` (${om.base_commit.slice(0, 7)})`);
  }
  return scope;
}

/** What pull request step `t`'s card shows of the `.proofkin/` change the boss leaves to its
 * owner (#3040, #3366), from `progress.owner_merge`: while
 * it waits, its files and their diff, as text only (a model or a peer wrote them), with Merge
 * as owner… while its plan runs and a refusal in the agent's words; once approved, that the
 * pull request waits its turn in the merge queue. None for another step. */
function ownerMergeNode(t, planGoing) {
  const om = t.progress?.owner_merge;
  if (!om || !t.pull_request || t.plan == null || t.for_peer || t.status !== "running") return null;
  if (!om.head || !om.base || !om.base_commit) {
    return el("p", { class: "task-progress" },
      "Waiting for the boss to check the .proofkin/ change against the current head and base.");
  }
  const files = ownerMergeFiles(om);
  if (om.approved) {
    return el("p", { class: "task-progress owner-merge-approved" },
      el("span", { class: "badge", text: "Approved" }),
      " Your approval covers this .proofkin/ change", ...ownerMergeScope(om), " in ",
      ...files.flatMap((f, i) => [i ? ", " : "", el("span", { class: "mono", text: f })]),
      ". The pull request waits its turn in the merge queue like any other.");
  }
  const key = `${t.plan}:${t.step}`;
  const going = ownerMerges.going.has(key);
  const error = ownerMerges.errors.get(key);
  const refused = error?.hash === om.diff_hash ? error.text : null;
  const said = going ? "Approving…" : "Merge as owner…";
  return el("div", { class: "owner-merge" },
    el("p", { class: "task-progress" },
      om.approval_dropped_on_base_change
        ? "The base changed. The boss dropped your approval because it couldn't confirm the same .proofkin/ change. Review it before you approve it again."
        : "Left to you: the boss never merges a .proofkin/ change on its own. Review the change before approving it.",
      " Approval is for this change", ...ownerMergeScope(om), "."),
    el("ul", { class: "owner-merge-files", "aria-label": `The .proofkin/ files step ${t.step} changes` },
      ...files.map((f) => el("li", { class: "mono", text: f }))),
    el("pre", {
      class: "check-live owner-merge-diff", role: "region", tabindex: "0", "aria-label": `The diff of step ${t.step}'s .proofkin/ change`,
      text: String(om.diff ?? ""),
    }),
    planGoing ? el("div", { class: "task-actions" }, el("button", {
      type: "button", class: "btn small", "data-owner-merge": key,
      title: "Asks first: approves this .proofkin/ change, and the pull request then merges through the merge queue",
      "aria-label": `${said} step ${t.step}`,
      ...drawnBusy(going),
      onclick: () => mergeAsOwner(t),
    }, said)) : null,
    refused ? el("p", { class: "form-error", role: "alert", text: refused }) : null);
}

/** Asks the owner to approve step `t`'s `.proofkin/` change `om` (#3040), in the Merge as owner
 * dialog, which names its files: resolves true once confirmed. It starts on Cancel, as for any
 * action that leads to a merge. */
function ownerMergeAsk(t, om) {
  const dialog = prepareDialog("#owner-merge-dialog");
  const ok = $("#owner-merge-ok");
  const no = $("#owner-merge-cancel");
  const name = mergeHoldName(t);
  $("#owner-merge-h").textContent = `Merge ${name} as its owner?`;
  $("#owner-merge-scope").replaceChildren(...ownerMergeScope(om));
  $("#owner-merge-files").replaceChildren(...ownerMergeFiles(om).map((f) => el("li", { class: "mono", text: f })));
  ok.textContent = `Merge ${name} as owner`;
  return new Promise((resolve) => {
    let yes = false;
    const confirm = () => {
      yes = true;
      dialog.close();
    };
    const cancel = () => dialog.close();
    ok.addEventListener("click", confirm);
    no.addEventListener("click", cancel);
    dialog.addEventListener("close", () => {
      ok.removeEventListener("click", confirm);
      no.removeEventListener("click", cancel);
      resolve(yes);
    }, { once: true });
    dialog.showModal();
    $("#owner-merge-details").scrollTop = 0;
    no.focus();
  });
}

/** Merge as owner… (#3040): once confirmed, approves step `t`'s `.proofkin/` change as its card
 * showed it (its files and the hash of its diff), and the boss then merges the pull request
 * through its merge queue. A refusal, such as a change that changed since, shows on the card. */
async function mergeAsOwner(t) {
  const om = t.progress?.owner_merge;
  const key = `${t.plan}:${t.step}`;
  if (!om || ownerMerges.going.has(key)) return;
  const button = () => document.querySelector(`[data-owner-merge="${CSS.escape(key)}"]`);
  const back = () => {
    const opener = button();
    (opener ?? document.querySelector(`[data-task="${t.id}"]`))?.focus({ preventScroll: Boolean(opener) });
  };
  if (!(await ownerMergeAsk(t, om))) {
    back();
    return;
  }
  if (ownerMerges.going.has(key)) return;
  ownerMerges.going.add(key);
  ownerMerges.errors.delete(key);
  renderTasks();
  button()?.focus({ preventScroll: true });
  // The same key for each try of this change until the agent answers: a retry after a lost
  // answer can't approve it twice.
  const request = `merge-as-owner:${key}:${om.diff_hash}`;
  try {
    const result = await api(`/api/plans/${t.plan}/steps/${encodeURIComponent(t.step)}/merge-as-owner`, {
      method: "POST", headers: { "Idempotency-Key": requestKey(request) },
      body: JSON.stringify({ files: om.files, diff_hash: om.diff_hash }),
    });
    requestKey(request, true);
    if (result?.message) toast(result.message);
  } catch (err) {
    if (err.status) requestKey(request, true);
    // Kept for the change the card shows now, which may be newer than the one sent: the
    // refusal (that it differs, say) shows at least once, and goes with the next change.
    const shown = state.tasks.find((s) => s.id === t.id)?.progress?.owner_merge?.diff_hash;
    ownerMerges.errors.set(key, { hash: shown ?? om.diff_hash, text: err.message });
  } finally {
    ownerMerges.going.delete(key);
    renderTasks();
    back();
  }
}

/** The evidence runs the page knows of: those read, then the run links of GET /api/state, which
 * say which runs resume which while the runs, read as their section comes into view, aren't read
 * yet (#3182), then the stopped tasks' saved runs (`saved_runs`) the pages read don't have
 * (#3505). */
function runsKnown() {
  const known = [...(state.runs ?? []), ...(state.runLinks ?? [])];
  const ids = new Set(known.map((r) => r.id));
  return [...known, ...(state.savedRuns ?? []).filter((id) => !ids.has(id)).map((id) => ({ id }))];
}

/** What a step can do now, or where its run went on. Active resumptions have a plan card
 * but no saved evidence run yet. Saved runs carry the same step names as the stopped run. */
function stepRetryChoice(task, progress, runs) {
  if (task.plan == null) return null;
  if (task.status === "running") {
    const pr = progress?.pull?.url ?? task.pull?.url;
    if (!task.pull_request || !pr) return null;
    // The boss left the merge to its owner, who may ask it to try again (#1132), of the head
    // the card shows (#2623): a head that moved on since is refused as changed.
    if (progress?.merge_left === true) {
      const head = progress?.ready_pull_request?.head;
      return { kind: "merge", url: "/api/pr/merge", body: head ? { pr, head } : { pr } };
    }
    // Its CI didn't start on the head: its owner may start it again now (#1367).
    if (progress?.run_ci === true) return { kind: "ci", url: "/api/pr/run-ci", body: { pr } };
    // A review wait lists its own actions: Address review comments, and a retry of anything
    // else it waits for.
    if (progress?.needs?.threads?.length) return null;
    // Counts alone can't say whether this head has a retry left, or a cancelled job needs one.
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
  if (task.planGoing) return stepRetryWhileGoing(task);
  if (!run) return { kind: "unavailable", reason: "This run has no saved record to resume." };
  if (task.pull_request) return { kind: "resume", url: "/api/pr/retry", body: { run: run.id } };
  const url = `/api/runs/${encodeURIComponent(run.id)}/resume`;
  // A failed review told to change nothing (#2531): Try again runs the same review, which its
  // checks fail again while the work is as it is; Fix with these findings sends what it found
  // back to the steps whose work it reviewed, then reviews again.
  const findings = task.status === "failed" && task.shape?.changes_nothing === true
    ? { kind: "resume", url, body: { steps: { [task.step]: { how: "send_back" } } }, fix: true } : null;
  return { kind: "resume", url, body: {}, ...(findings ? { findings } : {}) };
}

/** What a failed step does while its run goes on (#2961), from its `retry` ({ kind, run,
 * waits_for, mode, time_factor, timeout_secs, next_timeout_secs, send_back, automatic_n,
 * automatic_of }): an automatic resume follows it, a resume its owner queued does, or it offers
 * Try again when the run stops, which queues one. The run is the retry's own, as a step card
 * of a run still going has no saved run yet. With no `retry`, as the run takes a try asked now
 * before the step's state changes, what the card says of that try stays (#4431). */
function stepRetryWhileGoing(task) {
  const retry = task.retry;
  const run = stepRetryRun(task);
  const url = run ? `/api/runs/${encodeURIComponent(run)}/queued-resume` : undefined;
  if (retry?.kind === "automatic") return { kind: retry.kind, retry, run };
  if (retry?.kind === "queued") return { kind: retry.kind, retry, run, url };
  if (retry?.kind === "offer" && run) return { kind: "queue", retry, run, url };
  const asked = stepRetryAskedText(task);
  if (asked) return { kind: "asked", text: asked };
  return { kind: "unavailable", reason: "The run is still going. You can try again once it stops." };
}

/** The run a failed step's retry resumes: the one going, which its card has no link to yet. */
function stepRetryRun(task) {
  return task.retry?.run ?? task.run;
}

/** Steps `ids` as parts of a line, each in code: "a", "a and b", "a, b and c". */
function stepRetryNames(ids) {
  return ids.flatMap((id, i) => [
    i === 0 ? null : i === ids.length - 1 ? " and " : ", ",
    el("span", { class: "mono", text: id }),
  ]).filter((part) => part != null);
}

/** When a retry of a failed step starts, as parts of a line: "when add ends", "when add and
 * b end", or "when the run stops" once no step is said to run. */
function stepRetryWhen(retry) {
  const ids = retry.waits_for ?? [];
  if (!ids.length) return ["when the run stops"];
  return ["when ", ...stepRetryNames(ids), ids.length === 1 ? " ends" : " end"];
}

/** The more time a retry gives its step, from the timeout it runs again with against the one
 * it timed out after: ", with twice the time", ", with timeout=2d" when that isn't a whole
 * multiple (as with the 7 day cap); none for the same time. */
function stepRetryMoreTime(retry) {
  const next = Number(retry.next_timeout_secs);
  const before = Number(retry.timeout_secs);
  const factor = next > 0 && before > 0 ? next / before : Number(retry.time_factor);
  if (!(factor > 1)) return "";
  if (Number.isInteger(factor)) {
    const words = { 2: "twice", 3: "three times", 4: "four times" }[factor] ?? `${factor} times`;
    return `, with ${words} the time`;
  }
  return typeof resumeTimeoutText === "function" ? `, with timeout=${resumeTimeoutText(next)}` : "";
}

/** What a retry does: the step runs again, or sends its work back to the steps before it. */
function stepRetryVerb(retry) {
  return retry.mode === "send_back" ? "sends its work back" : "tries again";
}

/** A failed step's line while its run goes on (#2961), as parts: "Tries again when add ends
 * (automatic resume 1 of 2), with twice the time", "Queued: tries again when add ends", or
 * "The run goes on while add runs". */
function stepRetryWhileGoingParts(choice) {
  const retry = choice.retry;
  const verb = stepRetryVerb(retry);
  if (choice.kind === "automatic") {
    const which = retry.automatic_n != null && retry.automatic_of != null
      ? ` (automatic resume ${retry.automatic_n} of ${retry.automatic_of})` : " (automatic resume)";
    return [verb.charAt(0).toUpperCase() + verb.slice(1), " ", ...stepRetryWhen(retry), which,
      stepRetryMoreTime(retry)];
  }
  if (choice.kind === "queued") return ["Queued: ", verb, " ", ...stepRetryWhen(retry), stepRetryMoreTime(retry)];
  const ids = retry.waits_for ?? [];
  return ids.length
    ? ["The run goes on while ", ...stepRetryNames(ids), ids.length === 1 ? " runs" : " run"]
    : ["The run is stopping"];
}

/** The line and actions of a failed step while its run goes on (#2961): an automatic resume
 * says when it follows; a queued one names the steps it waits for and what runs then, with
 * Cancel retry; else Try again when the run stops opens the Resume dialog to queue one. A step
 * its timeout cancelled after it made progress also offers Try again now (#2962), as its
 * `retry.now` says, or says what may still come of the one asked (#4431). */
function stepRetryWhileGoingNode(t, choice) {
  const line = el("p", { class: "task-meta step-retry-line", role: "status" }, ...stepRetryWhileGoingParts(choice));
  const now = stepRetryNowButton(t, choice);
  const said = stepRetryAskedText(t);
  const asked = said ? stepRetryAskedLine(said) : null;
  const error = el("p", { class: "form-error", role: "alert", text: stepRetryErrors.get(t.id) });
  if (choice.kind === "automatic") {
    return now || asked
      ? el("div", { class: "step-retry-going" }, line, asked, el("div", { class: "task-actions" }, now, error)) : line;
  }
  const key = `queued:${choice.run}`;
  const busy = stepRetryRequests.has(key);
  const button = choice.kind === "queued"
    ? el("button", {
      type: "button", class: "btn small", "data-step-retry": key, ...drawnBusy(busy),
      "aria-label": busy ? `Cancelling the retry of step ${t.step}` : `Cancel retry of step ${t.step}`,
      title: "Proofkin doesn't resume the run when it stops; you can try again then, or queue it again",
      onclick: () => cancelQueuedRetry(t, choice),
    }, busy ? "Cancelling…" : "Cancel retry")
    : el("button", {
      type: "button", class: "btn small", "data-icon": "refresh", "data-step-retry": key,
      "aria-label": `Try again when the run stops, step ${t.step}`,
      title: "Choose how this step goes on: Proofkin resumes the run with it as soon as the run's last step ends",
      onclick: (e) => openQueuedResumeDialog(t, choice, e.currentTarget),
    }, "Try again when the run stops");
  return el("div", { class: "step-retry-going" }, line, asked,
    el("div", { class: "task-actions" }, button, now, error));
}

/** The steps asked to try again now whose run may still do it (#4431), by task id: what the
 * card says of it (`text`) and the state the step was asked in (`state`, see stepRetryState). */
function stepRetryAsked() {
  stepRetryAsked.byTask ??= new Map();
  return stepRetryAsked.byTask;
}

/** Step `t`'s state, as Try again now changes it: its status, and when it started and ended,
 * which tell a new failure from the one it was asked in. Its `retry` isn't part of it: that
 * also changes as the run's other steps end. */
function stepRetryState(t) {
  return JSON.stringify([t.status, t.started_ms ?? null, t.finished_ms ?? null]);
}

/** What step `t`'s card says of the try asked now that may still come; null when none was
 * asked, or once the step's state changed since, which forgets it. */
function stepRetryAskedText(t) {
  const asked = stepRetryAsked().get(t.id);
  if (!asked) return null;
  if (asked.state === stepRetryState(t)) return asked.text;
  stepRetryAsked().delete(t.id);
  return null;
}

/** The card's line that says `text` of a try asked now (see stepRetryAskedText). */
function stepRetryAskedLine(text) {
  return el("p", { class: "task-meta step-retry-asked", role: "status", text });
}

/** Failed step `t`'s Try again now (#2962), where its `retry.now` offers it: it runs the step
 * again now, in its run going on, from its kept work, with twice its time. None otherwise, as
 * for a step that failed its check, or while its run may still take the one asked (#4431). */
function stepRetryNowButton(t, choice) {
  if (choice.retry?.now !== true || !choice.run || stepRetryAskedText(t)) return null;
  const key = `now:${choice.run}:${t.step}`;
  const busy = stepRetryRequests.has(key);
  const before = Number(choice.retry.timeout_secs);
  const more = before > 0
    ? stepRetryMoreTime({ timeout_secs: before, next_timeout_secs: Math.min(before * 2, 7 * 86400) })
    : ", with twice the time";
  return el("button", {
    type: "button", class: "btn small", "data-icon": "run", "data-step-retry": key, ...drawnBusy(busy),
    "aria-label": busy ? `Trying again now, step ${t.step}` : `Try again now${more}, step ${t.step}`,
    title: `Run this step again now, in its run, from the work it kept${more}: the steps skipped behind it wait again`,
    onclick: () => retryStepNow(t, choice),
  }, busy ? "Trying again…" : `Try again now${more}`);
}

/** Tries failed step `t` again now, in its run going on (#2962), with Try again now busy
 * meanwhile; the agent's refusal, which says why, shows on the card. When its run hasn't taken
 * it yet, or no answer came (the page stopped waiting, or the connection dropped), the card says
 * so instead (#4431), without the button, until the step's state changes. */
async function retryStepNow(t, choice) {
  const run = choice.run ?? stepRetryRun(t);
  const key = `now:${run}:${t.step}`;
  if (stepRetryRequests.has(key)) return;
  const focused = document.activeElement?.getAttribute?.("data-step-retry") === key;
  // Whether the focus is still the button's: during a long wait the owner may move it elsewhere.
  const holdsFocus = () => {
    const active = document.activeElement;
    return focused && (!active || active === document.body || active.getAttribute?.("data-step-retry") === key);
  };
  // The focus stays on the button, or on the card's other action once it is gone, or else
  // on the card itself.
  const refocus = () => {
    const card = document.getElementById(`task-${t.id}`);
    (card?.querySelector(`[data-step-retry="${CSS.escape(key)}"]`)
      ?? card?.querySelector("[data-step-retry]") ?? card)?.focus();
  };
  // The retry this asks about: a newer word from the agent on the step is kept as it is.
  const asked = choice.retry;
  const askedIn = stepRetryState(t);
  const mayStill = (text) => stepRetryAsked().set(t.id, { text, state: askedIn });
  let unsure = false;
  stepRetryRequests.add(key);
  stepRetryErrors.delete(t.id);
  renderTasks();
  if (focused) refocus();
  try {
    const path = `/api/runs/${encodeURIComponent(run)}/steps/${encodeURIComponent(t.step)}/retry-now`;
    const answered = {};
    const result = await api(path, { method: "POST", answered, bodyLimit: 5000 });
    // By its status: the connection may drop or stall before the answer's body is read.
    if (answered.status === 202) {
      mayStill(result?.message || "Asked: the run takes it at its next look");
      return;
    }
    // Until the agent's next word on the step: it isn't offered again.
    for (const s of state.tasks ?? []) {
      if (s.id === t.id && s.retry && s.retry === asked) s.retry = { ...s.retry, now: false };
    }
    toast(result?.message ?? `Trying step ${t.step} again now, with twice its time.`);
  } catch (err) {
    unsure = err.late === true || err.unanswered === true;
    if (unsure) mayStill(`The boss may still try step ${t.step} again: its card changes when it does`);
    else stepRetryErrors.set(t.id, err.message);
  } finally {
    stepRetryRequests.delete(key);
    const back = holdsFocus();
    renderTasks();
    if (back) refocus();
  }
  if (unsure) await rereadStep(t.id);
}

/** Reads task `id` again and draws it. A newer word on it that came meanwhile stays, and paused
 * live updates bring theirs on Resume. A read that fails leaves the card to live updates. */
async function rereadStep(id) {
  const at = () => (state.tasks ?? []).findIndex((s) => s.id === id);
  const shown = state.tasks?.[at()];
  const task = await api(`/api/tasks/${id}`, { cache: "no-store" }).catch(() => null);
  const i = at();
  if (task?.id !== id || i < 0 || state.tasks[i] !== shown || live().paused) return;
  state.tasks[i] = task;
  renderTasks();
}

/** Cancels the resume queued for failed step `t`'s run (#2961), with Cancel retry busy
 * meanwhile; the agent's refusal shows on the card. */
async function cancelQueuedRetry(t, choice) {
  const run = choice.run ?? stepRetryRun(t);
  const key = `queued:${run}`;
  if (stepRetryRequests.has(key)) return;
  const focused = document.activeElement?.getAttribute?.("data-step-retry") === key;
  const refocus = () => {
    if (focused) document.querySelector(`[data-step-retry="${CSS.escape(key)}"]`)?.focus();
  };
  stepRetryRequests.add(key);
  stepRetryErrors.delete(t.id);
  renderTasks();
  refocus();
  try {
    const result = await api(choice.url ?? `/api/runs/${encodeURIComponent(run)}/queued-resume`, { method: "DELETE" });
    // Until the agent's next word on its steps: the run's queued retries are offered again.
    for (const s of state.tasks ?? []) {
      if (stepRetryRun(s) === run && s.retry?.kind === "queued") s.retry = { ...s.retry, kind: "offer" };
    }
    toast(result?.message ?? `Cancelled the retry of step ${t.step}: plan ${t.plan}'s run isn't resumed when it stops.`);
  } catch (err) {
    stepRetryErrors.set(t.id, err.message);
  } finally {
    stepRetryRequests.delete(key);
    renderTasks();
    refocus();
  }
}

/** Address review comments on a running pull request step whose handling of its review
 * threads doesn't go on by itself (#1388): it waits for a person, its rounds stopped, or the
 * boss's judgment of a decline failed. A round then judges every open thread its rounds act
 * on, the declined ones included. */
function addressReviewsChoice(task, progress, action = null) {
  if (task.plan == null || task.status !== "running" || !task.pull_request) return null;
  const pr = progress?.pull?.url ?? task.pull?.url;
  if (!pr || (!action && progress?.address_reviews !== true)) return null;
  const body = { pr };
  if (action?.action === "grant_file") {
    if (!action.file) return null;
    body.allow = [action.file];
  }
  if (action?.action === "reply") body.reply = { thread: action.thread, note: action.note };
  return { kind: "reviews", url: "/api/pr/address-reviews", body };
}

/** Who opened `thread`, in words, when it is a bot whose threads wait for a writer's reply
 * (#4455). Null for a person's, for Copilot's review, whose threads the rounds take anyway,
 * and for data from an older agent. */
function reviewThreadBot(thread) {
  const kind = thread.opened_by_kind === "scanner" ? "a scanner" : thread.opened_by_kind === "bot" ? "a bot" : null;
  const login = thread.opened_by;
  if (!kind || !login || /^copilot-pull-request-reviewer(\[bot\])?$/i.test(login)) return null;
  return `${login} (${kind})`;
}

function reviewThreadLocation(thread) {
  if (!thread.path) return thread.id;
  return thread.line == null ? thread.path : `${thread.path}:${thread.line}`;
}

/** Keep the selection bound to the threads, and the latest comment of each, shown when the
 * dialog opened, even if another arrives while the owner writes a note. The step's live
 * updates clear Needs you. */
function openMarkHandled(t, pr, threads, opener) {
  const dialog = prepareDialog("#mark-handled-dialog");
  const form = $("#mark-handled-form");
  const select = $("#mark-handled-threads");
  const note = $("#mark-handled-note");
  const button = $("#mark-handled-submit");
  const error = $("#mark-handled-error");
  $("#mark-handled-h").textContent = `Mark review threads handled for step ${t.step} of plan ${t.plan}?`;
  const options = threads.map((thread, i) =>
    el("option", { value: thread.id, text: `${i + 1}. ${reviewThreadLocation(thread)}` }));
  if (threads.length > 1) options.unshift(el("option", { value: "", text: `All ${threads.length} listed threads` }));
  select.replaceChildren(...options);
  select.value = threads.length > 1 ? "" : threads[0].id;
  note.value = "";
  error.textContent = "";
  let closed = false;
  let previous;
  const submit = async (event) => {
    event.preventDefault();
    if (buttonBusy(button)) return;
    error.textContent = "";
    const seen = threads.filter((thread) => !select.value || thread.id === select.value)
      .map(({ id, comment }) => ({ id, comment }));
    const body = JSON.stringify({ pr, threads: seen, note: note.value.trim() });
    if (previous !== body) button.removeAttribute("data-idempotency-key");
    previous = body;
    try {
      await busyButton(button, "Marking handled…", async (key) => {
        const result = await api("/api/pr/mark-handled", {
          method: "POST", headers: { "Idempotency-Key": key }, body,
        });
        if (result?.message) toast(result.message);
        if (!closed) dialog.close();
      });
    } catch (err) {
      if (closed) toast(err.message, "error");
      else error.textContent = err.message;
    }
  };
  form.addEventListener("submit", submit);
  dialog.addEventListener("close", () => {
    closed = true;
    form.removeEventListener("submit", submit);
    (opener.isConnected ? opener : document.getElementById(`task-${t.id}`))?.focus({ preventScroll: opener.isConnected });
  }, { once: true });
  dialog.showModal();
  $("#mark-handled-cancel").focus();
}

/** The notes whose request failed after their dialog closed, each with its error, by its
 * button's key: that thread's dialog opens with them again. */
function replyAddressKept() {
  return (replyAddressKept.notes ??= new Map());
}

/** Asks for the owner's note on a bot's `thread` (#4455), which the boss posts in it before it
 * asks for a review round. */
function openReplyAddress(t, thread, opener) {
  const dialog = prepareDialog("#reply-address-dialog");
  const form = $("#reply-address-form");
  const note = $("#reply-address-note");
  const button = $("#reply-address-submit");
  const error = $("#reply-address-error");
  const focusKey = opener.getAttribute("data-focus");
  const kept = replyAddressKept().get(focusKey);
  $("#reply-address-h").textContent = `Reply and address the thread at ${reviewThreadLocation(thread)}?`;
  $("#reply-address-opener").textContent = `Opened by ${reviewThreadBot(thread)}.`;
  drawFormProblems(form, []);
  note.value = kept?.note ?? "";
  error.textContent = kept?.error ?? "";
  let closed = false;
  const submit = async (event) => {
    event.preventDefault();
    if (buttonBusy(button)) return;
    if (!formReady(form, () => [{
      field: note, text: note.value.trim() ? "" : "say what the round should change.",
    }])) return;
    error.textContent = "";
    const typed = note.value;
    const action = { action: "reply", thread: thread.id, note: typed.trim() };
    const { url, body: ask } = addressReviewsChoice(t, t.progress, action);
    const body = JSON.stringify(ask);
    try {
      await busyButton(button, "Replying…", async () => {
        const result = await api(url, {
          method: "POST", headers: { "Idempotency-Key": requestKey(`reply:${body}`) }, body,
        });
        requestKey(`reply:${body}`, true);
        replyAddressKept().delete(focusKey);
        if (result?.message) toast(result.message);
        if (!closed) dialog.close();
      });
    } catch (err) {
      if (closed) {
        replyAddressKept().set(focusKey, { note: typed, error: err.message });
        toast(err.message, "error");
      } else error.textContent = err.message;
    }
  };
  form.addEventListener("submit", submit);
  dialog.addEventListener("close", () => {
    closed = true;
    form.removeEventListener("submit", submit);
    // The card may have been drawn again since.
    const card = document.getElementById(`task-${t.id}`);
    const again = [...(card?.querySelectorAll("[data-focus]") ?? [])]
      .find((node) => node.getAttribute("data-focus") === focusKey);
    (opener.isConnected ? opener : again ?? card)?.focus();
  }, { once: true });
  dialog.showModal();
  note.focus();
}

/** Reply and address… on a bot's `thread` (#4455), where the owner can ask for it. */
function reviewThreadReplyNode(t, thread, acts) {
  const offered = acts && addressReviewsChoice(t, t.progress, { action: "reply", thread: thread.id, note: "" });
  if (!offered) return null;
  return el("div", { class: "task-actions" },
    el("button", {
      type: "button", class: "btn small", "data-focus": `reply:${t.id}:${thread.id}`,
      "aria-label": `Reply and address…, ${reviewThreadLocation(thread)}`,
      onclick: (e) => openReplyAddress(t, thread, e.currentTarget),
    }, "Reply and address…"));
}

/** The step names the actions that apply. Never infer a grant from a thread's path. */
function reviewNeedsNode(t, needs) {
  const threads = needs.threads ?? [];
  const pr = t.progress?.pull?.url ?? t.pull?.url;
  const acts = t.plan != null && !t.for_peer && !t.finished_ms;
  const node = el("div", { class: "review-needs" },
    el("p", { class: "task-progress", text: needs.cause }));
  if (threads.length) {
    node.append(el("ol", { class: "review-threads", "aria-label": "Review threads" }, ...threads.map((thread) => {
      const location = reviewThreadLocation(thread);
      const link = /^https?:\/\//i.test(thread.url)
        ? externalLink(thread.url, location, `${location} on ${linkHost(thread.url)}`) : location;
      const bot = reviewThreadBot(thread);
      return el("li", {}, link, `${bot ? `, opened by ${bot}` : ""}: ${thread.why}`,
        bot ? reviewThreadReplyNode(t, thread, acts) : null);
    })));
  }
  if (!acts) return node;
  for (const action of needs.actions ?? []) {
    let row;
    if (action.action === "address_comments" || action.action === "grant_file") {
      row = stepRetryNode(t, addressReviewsChoice(t, t.progress, action));
      if (!row) continue;
    } else if (action.action === "retry" && pr) {
      row = stepRetryNode(t, { kind: "round", url: "/api/pr/retry", body: { pr } });
    } else {
      let button;
      if (action.action === "mark_handled" && pr && threads.length) {
        button = el("button", {
          type: "button", class: "btn small", onclick: (e) => openMarkHandled(t, pr, threads, e.currentTarget),
        }, "Mark handled…");
      } else if (action.action === "move" && stepMovable(t)) {
        button = moveStepButton(t);
      } else if (action.action === "cancel") {
        button = el("button", {
          type: "button", class: "btn small", onclick: (e) => cancelTask(t, e.currentTarget),
        }, icon(ICONS.stop), "Cancel plan");
      } else continue;
      row = el("div", { class: "task-actions" }, button);
    }
    row.append(el("span", { class: "task-meta", text: action.what }));
    if (action.action === "mark_handled" && needs.unclear) {
      row.append(el("span", { class: "task-meta", text: needs.unclear }));
    }
    node.append(row);
  }
  return node;
}

const stepRetryRequests = new Set();
const stepRetryErrors = new Map();

function stepRetryKey(t, choice) {
  if (choice.kind === "reviews" && choice.body.allow) return `grant:${t.id}:${choice.body.allow[0]}`;
  return choice.kind === "resume" ? `run:${t.run}` : choice.kind === "reviews" ? `reviews:${t.id}` : `step:${t.id}`;
}

/** Where a step action's refusal is kept: Address review comments shows its own, beside
 * the card's other action. */
function stepRetryErrorKey(t, choice) {
  if (choice.kind !== "reviews") return t.id;
  const key = stepRetryKey(t, choice);
  return t.progress?.head ? `${key}:${t.progress.head}` : key;
}

function stepRetryNode(t, choice) {
  stepRetryAskedText(t); // Forgets a try asked now as soon as the card shows another state.
  if (!choice) return null;
  if (choice.kind === "resumed") {
    const plan = choice.plan ?? state.tasks.find((s) => s.run === choice.run)?.plan;
    const link = el("a", {
      href: plan == null ? `#run-${choice.run}` : `#plan-${plan}`,
      onclick: (event) => {
        event.preventDefault();
        if (plan == null) openRun(choice.run);
        else taskGroupsReveal(`plan:${plan}`, () => openRun(choice.run));
      },
    }, plan == null ? `run ${choice.run}` : `plan ${plan}`);
    return el("p", { class: "task-meta", role: "status" }, "Resumed in ", link,
      choice.outcome ? ` · ${choice.outcome}` : null);
  }
  if (choice.kind === "unavailable") return el("p", { class: "task-meta", text: choice.reason });
  if (choice.kind === "asked") return stepRetryAskedLine(choice.text);
  if (["automatic", "queued", "queue"].includes(choice.kind)) return stepRetryWhileGoingNode(t, choice);
  const round = choice.kind === "round";
  const merge = choice.kind === "merge";
  const ci = choice.kind === "ci";
  const reviews = choice.kind === "reviews";
  const grant = reviews && choice.body.allow?.[0];
  const busy = stepRetryRequests.has(stepRetryKey(t, choice));
  // Which of a failed review's two buttons asked (see stepRetryChoice's findings).
  const fixing = busy && stepRetryRequests.has(`fix:${stepRetryKey(t, choice)}`);
  const label = merge ? (busy ? "Merging…" : "Try the merge again")
    : ci ? (busy ? "Asking…" : "Run CI again")
    : grant ? (busy ? "Asking…" : `Let a round change ${grant}`)
    : reviews ? (busy ? "Asking…" : "Address review comments")
    : round ? (busy ? "Asking…" : "Try another round") : (busy && !fixing ? "Resuming…" : "Try again");
  const title = merge ? "Ask the boss to check the pull request and merge it again"
    : ci ? "Push an empty commit with the head's tree so GitHub starts the pull request's CI again"
    : grant ? `Allow the next review round to change ${grant} once`
    : reviews ? "Run a review round on every open review thread, the declined ones included: it fixes each comment that holds, resolves those a commit on the branch already fixed, and answers the others with its reasons"
    : round ? "Ask this pull request step to try another round"
    : choice.findings ? "Resume the run and run the same review again: it changes nothing, so its checks fail again while the work is as it is"
    : "Resume the run this step is in";
  // What Try the merge again approves (#2623): the head the card shows, nothing pushed after,
  // in a label of its own that the button's description names.
  const boundId = merge && choice.body.head ? `step-merge-bound-${t.id}` : null;
  return el("div", { class: "task-actions" },
    el("button", {
      type: "button", class: "btn small", title, ...drawnBusy(busy), "data-step-retry": stepRetryKey(t, choice),
      // Each asks for its work again (#1874), but addressing review comments, which isn't a retry.
      "data-icon": reviews ? null : "refresh", "aria-describedby": boundId,
      onclick: () => retryStep(t, choice),
    }, label),
    ...(choice.findings ? [el("button", {
      type: "button", class: "btn small", ...drawnBusy(busy), "data-icon": "refresh",
      "data-step-retry": `fix:${stepRetryKey(t, choice)}`,
      title: "Resume the run sending what the review found, with its failing checks' output, back to the steps whose work it reviewed; then it reviews their new work",
      onclick: () => retryStep(t, choice.findings),
    }, fixing ? "Resuming…" : "Fix with these findings")] : []),
    el("p", { class: "form-error", role: "alert", text: stepRetryErrors.get(stepRetryErrorKey(t, choice)) }),
    boundId ? approvalBound({ kind: "head", head: choice.body.head }, { id: boundId }) : null);
}

function reviewText(t) {
  if (t.approval_wait?.kind === "redo") return t.approval_wait.text;
  return t.redo ? `Redoing for review (round ${t.redo.round} of ${t.redo.allowed})` : "";
}

/** A team run's steps as its lead reports them: each one's status, who runs it and
 * what it is doing, as text from outside (#2624); a team step's own team run nested a level
 * further down. Its status is the closed set's (`state`, #2620), or from an older lead its
 * `status`. */
function teamStepsNode(steps, label) {
  return el("ol", { class: "team-steps", "aria-label": label },
    ...steps.map((s) => el("li", { class: `team-step ${s.status}` },
      el("div", { class: "team-step-top" },
        statusNode(statusEntry(s.state) ? s.state : s.status),
        el("span", { class: "mono", text: s.id }),
        el("span", { class: "muted small", text: `on ${s.target}${s.signed ? " · signed ✓" : ""}` })),
      s.text ? el("div", { class: "team-step-text" }, renderMarkdown(s.text, { untrusted: true })) : null,
      s.steps?.length ? teamStepsNode(s.steps, `Team run of step ${s.id}`) : null)));
}

/** A team step's result without the summary of its team run at the top (its card
 * shows the run and its steps above it); Copy still copies all of it. */
function teamResult(t) {
  if (!t.team || !t.output.startsWith("Team run ")) return t.output;
  const at = t.output.indexOf("\n### ");
  return at < 0 ? t.output : t.output.slice(at + 1);
}

function flakeRerunText(text) {
  return text.replace(/(re-ran `[^`]+`): it failed only on (a known flake|known flakes):/g,
    "$1 once without using a CI fix: it failed only on $2:");
}

/** Keep the agent's two budgets and any extra fixes together, wherever the round or wait
 * names them. Older agents' progress still reads as it did. */
function pullProgressParts(text) {
  const line = flakeRerunText(text);
  const budgets = line.match(/review rounds \d+ of \d+, CI fixes \d+ of \d+(?:, and \d+ for (?:a review round's head|review rounds' heads))?/);
  if (!budgets) return progressParts(line);
  return [
    ...progressParts(line.slice(0, budgets.index)),
    el("strong", { class: "round-budgets", text: budgets[0] }),
    ...progressParts(line.slice(budgets.index + budgets[0].length)),
  ];
}

/** A progress line's text, with the pull request it names (a pull request step) as a link. */
function progressParts(text) {
  text = text.replace(/trying again at ([0-9-]{10}) ([0-9:]{8}) UTC:/,
    (_, day, time) => `trying again at ${stamp(Date.parse(`${day}T${time}Z`))}:`);
  const parts = [];
  let at = 0;
  for (const m of text.matchAll(/https:\/\/[^\s()]+\/pull\/(\d+)/g)) {
    parts.push(...wholeWords(text.slice(at, m.index)), externalLink(m[0], m[0], `${m[0]}, pull request #${m[1]} on GitHub`));
    at = m.index + m[0].length;
  }
  parts.push(...wholeWords(text.slice(at)));
  return parts.filter((p) => p !== "");
}

/** The move a part of a step's progress line says (#2783): "moved by you from w1: why", or that
 * its pull request step took over, or was asked to follow, the pull request of the peer its
 * owner moved it from ("took over the pull request from w1: moved by you: why"). Null for any
 * other part. */
function stepMoveOf(part) {
  const took = part.match(/^(?:took over|asked to follow) the pull request from (\S+): moved by (.+?)(?:: (.+))?$/);
  if (took) return { by: took[2], from: took[1], why: took[3] ?? null };
  const moved = part.match(/^moved by (.+?) from (.+?)(?:: (.+))?$/);
  return moved ? { by: moved[1], from: moved[2], why: moved[3] ?? null } : null;
}

/** The parts of a step's progress line `text`, with the parts that say the same move folded
 * into one `move` (see stepMoveOf); a move from elsewhere stays a part of its own. */
function stepMoveFolded(text) {
  let move = null;
  const parts = [];
  for (const part of text.split("; ")) {
    const said = stepMoveOf(part);
    if (said && (!move || (said.from === move.from && said.by === move.by))) {
      move = move ? { ...move, why: move.why ?? said.why } : said;
    } else {
      parts.push(part);
    }
  }
  return { move, parts };
}

/** Failed checks `names` in short (#2783): each named, but several of one workflow, such as
 * `windows / …`, counted: "`test` and 3 Windows checks". */
function checksSummary(names) {
  const OS = { windows: "Windows", linux: "Linux", macos: "macOS", ubuntu: "Ubuntu" };
  const kindOf = (name) => name.includes(" / ") ? name.slice(0, name.indexOf(" / ")) : null;
  const counts = new Map();
  for (const name of names) {
    const kind = kindOf(name);
    if (kind !== null) counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const said = [];
  const counted = new Set();
  for (const name of names) {
    const kind = kindOf(name);
    if (kind === null || counts.get(kind) < 2) {
      said.push(`\`${name}\``);
    } else if (!counted.has(kind)) {
      counted.add(kind);
      said.push(`${counts.get(kind)} ${OS[kind.toLowerCase()] ?? `\`${kind}\``} checks`);
    }
  }
  return said.length < 2 ? said.join("") : `${said.slice(0, -1).join(", ")} and ${said[said.length - 1]}`;
}

/** What a round does, as its progress line's part says it after the round (#2783): "the model
 * is fixing failed checks `test`, `windows / a`, `windows / b`" in short, "fixing `test` and 2
 * Windows checks"; anything else as it is. */
function stepRoundDoes(text) {
  const fixing = text.match(/^(?:the model is )?fixing failed checks? /);
  if (!fixing) return text;
  let rest = text.slice(fixing[0].length);
  const names = [];
  for (let code = rest.match(/^`([^`]*)`/); code; code = rest.match(/^`([^`]*)`/)) {
    names.push(code[1]);
    rest = rest.slice(code[0].length);
    if (!rest.startsWith(", `")) break;
    rest = rest.slice(2);
  }
  return names.length ? `fixing ${checksSummary(names)}${rest}` : text;
}

/** A pull request step's round as a part of its progress line says it, each fact once and
 * apart (#2783): "CI fix 3, asked for · attempt 1 of 2: the model is fixing failed check `test`"
 * as "CI fix 3 (asked for) · attempt 1 of 2 · fixing `test`". Null for a part that names no
 * round. */
function stepRoundLine(part) {
  const lead = part.match(/^pull request #\d+: /)?.[0] ?? "";
  const rest = part.slice(lead.length);
  if (!/^(?:review round|CI fix|conflict update with|update with) /.test(rest)) return null;
  const at = rest.indexOf(": ");
  const head = at < 0 ? rest : rest.slice(0, at);
  const said = head.split(" · ").map((fact) => fact.replace(/^(.+), asked for$/, "$1 (asked for)"));
  if (at >= 0) said.push(stepRoundDoes(rest.slice(at + 2)));
  return lead + said.join(" · ");
}

/** A running step's progress line, each fact once (#2783): its round, why it ran, its attempt and
 * what it fixes, then the peer `peer` it runs on with who moved it there, from where and why,
 * however many parts of `text` say that move: "CI fix 3 (asked for) · attempt 1 of 2 · fixing
 * `test` and 3 Windows checks · on w2 (moved by you from w1)". */
function stepStatusLine(text, peer) {
  const { move, parts } = stepMoveFolded(text);
  const round = parts.findIndex((part) => stepRoundLine(part) !== null);
  if (round >= 0) parts[round] = stepRoundLine(parts[round]);
  if (move) {
    const moved = `moved by ${move.by} from ${move.from}${move.why ? `: ${move.why}` : ""}`;
    const on = peer ? `on ${peerShown(peer)} (${moved})` : moved;
    if (round >= 0) parts[round] += ` · ${on}`;
    else parts.unshift(on);
  }
  return parts.join("; ");
}

/** The peer running step task `t` runs on, as its card names it; null for a squad's step its
 * card doesn't name a member of. */
function stepRunsOn(t) {
  const peer = t.card?.peer ?? String(t.target ?? "").split(":")[0].replace(/^@/, "");
  return peer && !peer.startsWith("#") ? peer : null;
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

/** Progress time `span` (a progressTimeNode) as of `now`, by the page's timer (see tickTimers):
 * its words changed in place (#2332), or the node drawn again only as it turns into the warning
 * that the step runs longer than usual. */
function progressTimeTick(span, now = Date.now()) {
  const fresh = progressTimeNode(progressTimeOf(span), now);
  if (!fresh) return;
  const [was, will] = [span.querySelector(".long-run"), fresh.querySelector(".long-run")];
  if (Boolean(was) !== Boolean(will)) {
    span.replaceWith(fresh);
    return;
  }
  const [node, text] = was ? [was, will.textContent] : [span, fresh.textContent];
  if (node.textContent !== text) node.textContent = text;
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

/** What a request to a Copilot model counts as, by its multiplier as the server knows it:
 * "each request to claude-opus-5.5 counts as 3 premium requests". Where the multiplier isn't
 * known, it says so rather than guess one. */
function premiumText(premium) {
  const model = premium.model ?? "the default model";
  if (premium.multiplier == null) {
    return `Proofkin doesn't know how many premium requests a request to ${model} counts as`;
  }
  const x = Number(premium.multiplier.toFixed(2));
  return `each request to ${model} counts as ${x.toLocaleString()} premium request${x === 1 ? "" : "s"}`;
}

function taskActivityNode(activity) {
  // Only how long its machine slept, as for a pull request step that waits: no model's work.
  if (activity.slept_secs != null && !activity.tool_calls && !activity.edits
    && !activity.checks?.length && !activity.note && !activity.idle_secs) return [];
  const count = (value, word) => `${value} ${word}${value === 1 ? "" : "s"}`;
  const parts = [activity.edits
    ? `${count(activity.files.length, "file")} changed (${count(activity.edits, "edit")})`
    : count(activity.tool_calls, "tool call")];
  if (activity.checks?.length) {
    const marks = { passed: "✓", failed: "✗", running: "…" };
    parts.push(`checks: ${activity.checks.map((check) =>
      `${check.name} ${marks[check.status] ?? "?"}${checkToolchainText(check.toolchain)}`).join(", ")}`);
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

/** How many of an attempt's newest lines the Activity… dialog shows open; its earlier ones
 * fold behind a control (#2783). */
const ACTIVITY_OPEN_LINES = 20;
/** The most lines an attempt's log keeps (step_activity::MAX_LINES). */
const ACTIVITY_MAX_LINES = 200;

/** The step whose log the Activity… dialog shows: its task's id, the log as last drawn, which
 * folds you opened or closed, by their key, so a live redraw keeps them (#2783), and the keys of
 * the lines it drew among the earlier ones. */
let activityShown = null;

/** A step's or task's name in the activity log's words: "step build", "task #12". */
function activityTaskName(t) {
  return t.step ? `step ${t.step}` : `task #${t.id}`;
}

function checkToolchainText(tools) {
  const versions = [];
  if (tools?.rustc) versions.push(`rustc ${tools.rustc}`);
  if (tools?.clippy) versions.push(`clippy ${tools.clippy}`);
  return versions.length ? ` · ${versions.join(", ")}` : "";
}

/** A build timeout can leave the tests to CI and still have a signed attempt.
 * Keep its warning, time and versions instead of listing the check twice.
 * `leftWarning` is the signed warning of a `changed` that left its tests to CI. */
function signedCheckResults(checks = [], leftToCi = [], leftWarning = null) {
  const left = leftToCi.filter((name) => !checks.some((c) => c.name === name && c.timed_out_to_ci)).map((name) => {
    const warning = name === "changed" ? leftWarning : null;
    return { name, warning, text: `${name} left to CI` + (warning ? `; ${warning}` : "") };
  });
  const results = checks.filter((c) => c.timed_out_to_ci || !leftToCi.includes(c.name)).map((c) => ({
    text: `${c.name} ${c.timed_out_to_ci ? "timed out on this worker; CI decides" : c.passed ? "passed" : "failed"}`
      + (c.warning ? `; ${c.warning}` : ""),
    warning: c.warning,
    millis: c.millis,
    versions: checkToolchainText(c.toolchain),
  }));
  return { results, left };
}

/** Use the round's own comparison. Only older records need a check or peer fallback. */
function ciRustDifference(round, task) {
  if (!round?.ci_rustc) return "";
  if (round.rust_note != null) return round.rust_note;
  const checked = round.lines?.findLast((l) => l.kind === "check" && l.toolchain?.rustc);
  let worker = checked?.toolchain.rustc;
  if (!worker && task?.status === "running") {
    const [target, share] = (task.target ?? "").split(":");
    const name = round.peer ?? task.card?.peer ?? task.peer ?? target;
    const peer = state.peers?.find((p) => p.name === name);
    worker = peer?.rust_toolchains?.find((f) => f.share === (task.folder ?? share))?.rustc ?? peer?.rustc;
  }
  if (!worker || worker === round.ci_rustc) return "";
  return `CI ran rustc ${round.ci_rustc}, this worker ${worker}. Clippy can report different lints.`;
}

/** A check can return success without running its tests. The signed result then lists
 * it as left to CI, even if the earlier activity line still says "passed". */
function activityCheckResult(line, leftToCi) {
  if (line.kind !== "check") return line;
  const left = leftToCi?.find((name) => line.text.startsWith(`check ${name} passed`));
  if (left) {
    const note = line.text.indexOf("; Not run: ");
    const text = `check ${left} left to CI` + (note < 0 ? "" : line.text.slice(note));
    return { ...line, ok: null, text, toolchain: null };
  }
  if (!/\bleft to (?:the )?(?:pull request(?:'s)? )?CI\b/i.test(line.text)) return line;
  return { ...line, ok: null, text: line.text.replace(/^(check \S+) passed[ ,;:]*/, "$1 ") };
}

/** The line of a tool call that never ran because another call of its batch was refused
 * (#4456), as skipped; null for any other line. A worker on an older release logs one as a
 * failed tool, in Copilot's words. */
function activitySkippedLine(line) {
  const how = "skipped: another call in its batch was refused";
  if (line.ok == null && line.text.endsWith(` ${how}`)) return line;
  const older = line.ok === false && line.text.match(
    /^(tool \S+) failed: This tool call was not run because the user rejected another tool call in the same batch/);
  return older ? { ...line, ok: null, text: `${older[1]} ${how}` } : null;
}

/** What a failed command's line kept of why it failed (#4447), as labels and texts: the whole
 * command, then the tool's error, or the exit code and the output's last lines. Empty for any
 * other line, and for one from an older peer. */
function activityFailureParts(line) {
  if (line.kind !== "command" || line.ok !== false) return [];
  return [
    line.command ? ["Whole command", line.command] : null,
    line.error ? ["Error", line.error] : null,
    line.exit_code != null ? [`Exit code ${line.exit_code}`] : null,
    line.output ? ["Last lines of its output", line.output] : null,
  ].filter(Boolean);
}

/** A key for each of an attempt's `lines`, the same in every draw of the dialog. Lines alike in
 * the same millisecond are told apart by their order. */
function activityLineKeys(roundKey, lines) {
  const seen = new Map();
  return lines.map((line) => {
    const key = `line:${roundKey}|${line.at_ms}|${line.text}`;
    const nth = seen.get(key) ?? 0;
    seen.set(key, nth + 1);
    return `${key}|${nth}`;
  });
}

/** An event in the Activity… dialog: a failed command's line opens to why it failed (#4447),
 * all of it untrusted text, and has the whole command in its tooltip. */
function activityDialogLineNode(line, key) {
  const parts = activityFailureParts(line);
  const node = activityLineNode(line);
  if (!parts.length) return node;
  if (line.command) node.setAttribute("title", line.command);
  // .inbox-body and .check-live are the page's plain fold and its box for output.
  node.querySelector(".activity-text").replaceWith(
    activityFold(key, false, { class: "activity-text inbox-body" }, wholeWords(line.text),
      ...parts.flatMap(([label, text]) => [
        el("p", { class: "muted small", text: label }),
        text ? el("pre", {
          class: "check-live", role: "region", tabindex: "0", "data-key": `${key}|${label}`,
          "aria-label": `${label}, ${stamp(line.at_ms)}`, text,
        }) : null,
      ])));
  return node;
}

/** One event of a step's activity log (#2783): when, how it ended (the text says it too, so
 * the mark is only for the eye), and what happened. */
function activityLineNode(line) {
  const skipped = activitySkippedLine(line);
  if (skipped) {
    return el("li", { class: "activity-line skipped" },
      el("span", { class: "activity-when", text: stamp(line.at_ms) }),
      el("span", { class: "muted", "aria-hidden": "true", text: "»" }),
      el("span", { class: "activity-text" }, ...wholeWords(skipped.text)));
  }
  return el("li", { class: `activity-line${line.ok === false ? " failed" : ""}` },
    el("span", { class: "activity-when", text: stamp(line.at_ms) }),
    line.ok == null ? null
      : el("span", { class: "activity-mark", "aria-hidden": "true", text: line.ok ? "✓" : "✗" }),
    el("span", { class: "activity-text" }, ...wholeWords(line.text + checkToolchainText(line.toolchain))));
}

/** Step `t`'s latest events from its activity log (#2783), newest last, and the Activity…
 * button that opens its whole log. None before it has logged any. */
function stepLogNode(t) {
  const latest = t.card?.activity?.latest;
  if (!latest?.length) return null;
  // The full log keeps placements, and pushes that failed before a later push or placement or on
  // another head than the one it follows. The current try's own failed push stays on the card.
  const movedOn = latest.findLastIndex((line) =>
    line.kind === "placement" || (line.kind === "push" && line.ok !== false));
  const head = t.progress?.head ?? t.card.activity.head;
  const shown = pullPastPlacement(t)
    ? latest.filter((line, at) => line.kind !== "placement"
      && !(line.kind === "push" && line.ok === false
        && (at < movedOn || (head && line.head && line.head !== head))))
    : latest;
  const name = activityTaskName(t);
  return el("div", { class: "step-log" },
    shown.length ? el("ol", { class: "step-log-latest", "aria-label": `Latest activity of ${name}` },
      ...shown.map((line) => activityLineNode(activityCheckResult(line, t.card.left_to_ci)))) : null,
    el("button", {
      type: "button", class: "btn small", "data-activity": t.id,
      title: "Every event it logged, by round and attempt",
      "aria-label": `Activity log of ${name}`,
      onclick: (e) => openActivityDialog(t.id, e.currentTarget),
    }, "Activity…"));
}

/** Which attempt `round` is, in words: "Review round 1 of 3 · attempt 2 · on w1 · started
 * 10:02". */
function activityRoundTitle(round) {
  const parts = [];
  if (round.round) parts.push(round.round);
  if (round.attempt != null) parts.push(`attempt ${round.attempt}`);
  if (!parts.length) parts.push("run");
  if (round.peer) parts.push(`on ${peerShown(round.peer)}`);
  if (round.started_ms) parts.push(`started ${stamp(round.started_ms)}`);
  const text = parts.join(" · ");
  return text.charAt(0).toLocaleUpperCase() + text.slice(1);
}

/** How the dialog tells attempt `round` apart from the others of its step. */
function activityRoundKey(round) {
  return [round.peer ?? "", round.round ?? "", round.attempt ?? "", round.started_ms ?? 0].join("|");
}

/** A fold of the Activity… dialog, open as you left it, else as `open` says, that remembers
 * what you do with it under `key`. */
function activityFold(key, open, attrs, summary, ...children) {
  const opened = activityShown?.opened;
  const was = opened?.has(key) ? opened.get(key) : open;
  const details = el("details", { ...attrs, open: was || undefined },
    el("summary", { "data-key": key }, ...summary), ...children);
  details.addEventListener("toggle", () => opened?.set(key, details.open));
  return details;
}

/** One attempt's log in the Activity… dialog (#2783): its title and what it did in a line,
 * then its newest lines, its earlier ones folded behind a control that counts them and the
 * ones it left out. Only the newest attempt starts open. */
function activityRoundNode(round, newest, leftToCi) {
  const key = activityRoundKey(round);
  const title = activityRoundTitle(round);
  const lines = (round.lines ?? []).map((line) => activityCheckResult(line, newest ? leftToCi : null));
  const difference = ciRustDifference(round);
  const summary = lines.some((line) => line.kind === "check" && line.ok == null)
    ? round.summary?.replace(/ \((?:all )?passed\)/, "") : round.summary;
  const earlier = lines.slice(0, Math.max(0, lines.length - ACTIVITY_OPEN_LINES));
  const recent = lines.slice(earlier.length);
  const keys = activityLineKeys(key, lines);
  const leftOut = round.left_out ?? 0;
  const dropped = leftOut
    ? `${nOf(leftOut, "older line")} left out: each attempt keeps its newest ${ACTIVITY_MAX_LINES}`
    : null;
  const body = [];
  if (earlier.length) {
    const label = `Show ${nOf(earlier.length, "earlier line")}${dropped ? ` (${dropped})` : ""}`;
    const { opened, earlier: before } = activityShown ?? {};
    const inEarlier = keys.slice(0, earlier.length);
    // A line you opened stays in view as newer ones push it in here, even if you closed this
    // fold before; closed after that, it stays closed.
    if (inEarlier.some((k) => opened?.get(k) && !before.has(k))) opened.set(`earlier:${key}`, true);
    for (const k of inEarlier) before?.add(k);
    body.push(activityFold(`earlier:${key}`, false, { class: "activity-earlier" }, [label],
      el("ol", { class: "activity-lines", "aria-label": `Earlier events of ${title}` },
        ...earlier.map((line, i) => activityDialogLineNode(line, keys[i])))));
  } else if (dropped) {
    body.push(el("p", { class: "muted small", text: `${dropped}.` }));
  }
  body.push(recent.length
    ? el("ol", { class: "activity-lines", "aria-label": `Events of ${title}` },
      ...recent.map((line, i) => activityDialogLineNode(line, keys[earlier.length + i])))
    : el("p", { class: "muted small", text: "No events logged yet." }));
  return activityFold(`round:${key}`, newest, { class: "activity-round" }, [
    el("span", { class: "activity-round-title" }, ...wholeWords(title)),
    el("span", { class: "activity-summary muted small" }, ...wholeWords(summary ?? "")),
    difference ? el("span", { class: "small warn-text", text: difference }) : null,
  ], ...body);
}

/** A summary in the state (#3505) keeps the latest events and a compact CI comparison.
 * Read the full log again as either changes. */
function shownActivity(shown, t) {
  if (!t || t.prompt != null || t.title == null) {
    return t?.card?.activity ?? openTaskDetails().get(shown.id)?.task?.card?.activity ?? { latest: [], rounds: [] };
  }
  const latest = JSON.stringify(t.card?.activity ?? {});
  if (shown.latest !== latest) {
    shown.latest = latest;
    readShownActivity(shown);
  }
  return shown.task ? shown.task.card?.activity ?? { latest: [], rounds: [] } : null;
}

/** Reads the task of the Activity… dialog `shown` for its whole log, and draws it once read;
 * only the newest read counts. */
async function readShownActivity(shown) {
  const read = (shown.reads ?? 0) + 1;
  shown.reads = read;
  let task = null;
  let error = null;
  try {
    task = await api(`/api/tasks/${shown.id}`, { cache: "no-store" });
    if (task?.id !== shown.id) throw new Error("The agent didn't return this task.");
  } catch (err) {
    error = err.message;
  }
  if (activityShown !== shown || shown.reads !== read) return;
  if (task && !error) shown.task = task;
  shown.error = error;
  drawActivityDialog();
}

/** Draws the Activity… dialog's log again, as its step's card has it now; nothing while it is
 * as drawn. It keeps its folds as you left them, where it and its boxes of output scrolled to,
 * and the fold or box you were on. */
function drawActivityDialog() {
  const shown = activityShown;
  if (!shown) return;
  const t = (state.tasks ?? []).find((task) => task.id === shown.id);
  const activity = shownActivity(shown, t);
  const leftToCi = t?.card?.left_to_ci;
  const drawn = JSON.stringify([activity ?? { error: shown.error ?? null }, leftToCi]);
  if (drawn === shown.drawn) return;
  shown.drawn = drawn;
  const body = $("#activity-body");
  if (!activity) {
    body.replaceChildren(shown.error
      ? el("p", { class: "form-error", text: shown.error })
      : el("p", { class: "muted", text: "Loading its activity log…" }));
    return;
  }
  const active = document.activeElement;
  const focusKey = active && body.contains(active) ? active.closest("[data-key]")?.dataset.key : null;
  const top = body.scrollTop;
  const tops = new Map([...body.querySelectorAll("pre[data-key]")].filter((node) => node.scrollTop)
    .map((node) => [node.dataset.key, node.scrollTop]));
  const rounds = [...(activity.rounds ?? [])].reverse();
  const nodes = rounds.map((round, i) => activityRoundNode(round, i === 0, leftToCi));
  if (!nodes.length) nodes.push(el("p", { class: "muted", text: "Nothing logged yet." }));
  if (activity.rounds_left_out) {
    nodes.push(el("p", {
      class: "muted small",
      text: `${nOf(activity.rounds_left_out, "older attempt")} left out: the boss keeps a step's newest 30.`,
    }));
  }
  body.replaceChildren(...nodes);
  body.scrollTop = top;
  for (const node of body.querySelectorAll("pre[data-key]")) {
    if (tops.has(node.dataset.key)) node.scrollTop = tops.get(node.dataset.key);
  }
  if (focusKey) {
    const again = [...body.querySelectorAll("[data-key]")].find((node) => node.dataset.key === focusKey);
    again?.focus();
    // Gone, or in a fold you closed, where nothing takes the focus.
    if (document.activeElement !== again) body.focus();
  }
}

/** Opens task `id`'s whole activity log (#2783) by round and attempt, from `opener`, which it
 * focuses again once closed. It follows the log while it is open. */
function openActivityDialog(id, opener) {
  const t = (state.tasks ?? []).find((task) => task.id === id);
  const name = activityTaskName(t ?? { id });
  const dialog = prepareDialog("#activity-dialog");
  $("#activity-h").replaceChildren(...wholeWords(`Activity of ${name}`));
  $("#activity-desc").replaceChildren(...wholeWords(`What ${name} did, by round and attempt, the newest first. `
    + `Each attempt shows its newest ${ACTIVITY_OPEN_LINES} events, with its earlier ones folded.`));
  activityShown = { id, drawn: null, opened: new Map(), earlier: new Set() };
  drawActivityDialog();
  dialog.addEventListener("close", () => {
    activityShown = null;
    // Its card may have redrawn while it was open.
    const back = opener.isConnected ? opener
      : document.querySelector(`[data-task="${id}"] button[data-activity]`);
    (back ?? $("#tasks-h")).focus({ preventScroll: Boolean(back) });
  }, { once: true });
  dialog.showModal();
  $("#activity-body").focus();
}

/** Why plan step `t`, which runs a model, isn't on peers whose provider refused that model a
 * short while ago (#1963), from the warnings the boss keeps on its connected peers: for a squad
 * step, each member its placement skips ("skipped w1: Copilot refused claude-opus-5.5 at
 * 09:05"); for a step pinned to such a peer, that it waits for it. Leaves out what `shown`, its
 * progress as its card shows it, says already. */
function stepModelSkips(t, shown, nowMs = Date.now()) {
  const card = t.card ?? {};
  const model = card.model?.name;
  if (t.plan == null || !model || !["model", "squad"].includes(card.kind)) return [];
  if (!["running", "waiting"].includes(t.status)) return [];
  const refused = (p) => (p?.model_warnings ?? []).find((w) => w.provider === t.provider
    && String(w.model).toLowerCase() === model.toLowerCase() && w.skipped_until_ms > nowMs);
  const said = String(shown ?? "");
  const saysSkipped = (name) => said.split(/[;:]\s*/).some((part) => part.trim().startsWith(`${name} skipped`));
  const why = (w) => `${providerLabel(w.provider)} refused ${w.model} at ${stamp(w.since_ms)}`;
  if (card.kind === "squad") {
    const squad = String(t.squad ?? card.who ?? "").replace(/^#/, "").split(":")[0];
    const members = (state.squads ?? []).find((s) => s.name === squad)?.members?.map((m) => m.name);
    return (state.peers ?? [])
      .filter((p) => p.name !== card.peer && (!members || members.includes(p.name)) && !saysSkipped(p.name))
      .map((p) => [p.name, refused(p)])
      .filter(([, w]) => w)
      .map(([name, w]) => `skipped ${name}: ${why(w)}`);
  }
  if (t.status !== "waiting") return [];
  const name = card.peer ?? String(t.target ?? "").split(":")[0].replace(/^@/, "");
  const w = refused((state.peers ?? []).find((p) => p.name === name));
  if (!w || said.includes(`refused ${w.model}`)) return [];
  return [`waiting: ${name}'s ${why(w)}; it goes to ${name} again at ${stamp(w.skipped_until_ms)}, or move it (Move to…)`];
}

function pullPastPlacement(t) {
  return Boolean(t.pull_request && (t.progress?.needs || t.progress?.head || t.finished_ms));
}

/** The parts of why the boss sent a step where it runs (`placed`): each but the last ends at a
 * "; ", and the two that say how a fan-in that ran out of time goes on, "join ran out of time on
 * light; trying again on big", are one (#3830). */
function placedParts(placed) {
  const parts = [];
  for (const part of String(placed).split("; ")) {
    if (part.startsWith("trying again on ") && parts.length && isEscalationPart(parts.at(-1))) {
      parts[parts.length - 1] += `; ${part}`;
    } else if (part) {
      parts.push(part);
    }
  }
  return parts;
}

/** Whether `part` (of placedParts) says how a fan-in that ran out of time goes on. */
function isEscalationPart(part) {
  return /^\S+ ran out of time on /.test(part);
}

/** The parts of why the boss sent step task `t` where it runs or ran (`card.placed`, #1943), but
 * for what its card says already: its progress (while that shows) or its note, including a move
 * they say in other words (#2783). */
function stepPlacedParts(t) {
  const placed = t.card?.placed;
  if (!placed || pullPastPlacement(t)) return [];
  const paused = t.status === "waiting" && t.progress?.phase === "peer_paused";
  const shown = [t.status === "running" || paused ? t.progress?.text : null, t.note].filter(Boolean);
  const moves = shown.map((text) => stepMoveFolded(text).move).filter(Boolean);
  const said = (part) => {
    const move = stepMoveOf(part);
    return shown.some((text) => text.includes(part))
      || (move && moves.some((m) => m.from === move.from && m.by === move.by));
  };
  return placedParts(placed).filter((part) => !said(part));
}

/** What step task `t`'s card says of why the boss sent it where it runs or ran, but for a
 * timed-out fan-in's own line (stepEscalationText). Null when that leaves nothing. */
function stepPlacedText(t) {
  return stepPlacedParts(t).filter((part) => !isEscalationPart(part)).join("; ") || null;
}

/** What step task `t`'s card says of a fan-in that ran out of time (#3830): the model it tries
 * again on, or why it stays on its light one. Null for any other step, or once said. */
function stepEscalationText(t) {
  return stepPlacedParts(t).find(isEscalationPart) ?? null;
}

/** How many files fan-in step task `t`'s merge left with conflicts for its model (#3830), in
 * words. Null for another step, before it merged, and from an older member. */
function stepConflictsText(t) {
  const count = t.progress?.conflicts ?? t.card?.conflicts;
  if (typeof count !== "number") return null;
  return `Its merge left ${count ? nOf(count, "conflicted file") : "no conflicted files"} for its model`;
}

/** What plan step task `t`'s card says of what became of it when the boss restarted while its
 * run waited for it at a peer (its `restart`, #1991): sent again to that peer; resumed
 * automatically as new work, its peer having stopped it as one the boss no longer waited for;
 * or not sent again, and why (`warn`). Its `lead` is a badge's words, and its `text` leaves out
 * what its progress (while that shows) or its note says already. Null when nothing is left. */
function stepRestartWords(t) {
  const r = t.restart;
  if (!r?.text) return null;
  const paused = t.status === "waiting" && t.progress?.phase === "peer_paused";
  const shown = [t.status === "running" || paused ? t.progress?.text : null, t.note].filter(Boolean);
  const said = shown.some((text) => text.includes(r.text));
  if (r.sent_again && r.text.includes("as new work")) {
    const peer = r.peer || "its peer";
    return {
      lead: "Resumed automatically",
      text: said ? `${peer} had stopped it with “no longer waits for it” after the restart`
        : `${peer} had stopped it with “no longer waits for it” before the restarted run sent it again, `
          + "so it is sent again as new work, for machine reasons, not as a failure",
      warn: false,
    };
  }
  if (said) return null;
  return { lead: null, text: `${r.text.charAt(0).toUpperCase()}${r.text.slice(1)}`, warn: !r.sent_again };
}

/** Why step task `t`'s model works, or worked, without the checks tool (#2781), and whether it
 * still does (`now`): its progress says so while it runs; else a pull request step's last
 * round, or a finished step's result, says "Its model worked without the checks tool (…)."
 * Null when its model had the tool, or its peer doesn't say. */
function checksToolGap(t) {
  const live = t.status === "running" || (t.status === "waiting" && t.progress?.phase === "peer_paused");
  if (live && t.progress?.checks_tool) return { why: String(t.progress.checks_tool), now: true };
  const said = live ? t.last_round
    : t.redo || ["cancelled", "skipped"].includes(t.status) ? null : t.output;
  const why = checksToolReason(said);
  return why ? { why, now: false } : null;
}

/** The reason in "Its model worked without the checks tool (reason)." in `text`, as a round's
 * result or a step's output ends. The reason may hold parentheses of its own, such as a
 * program's line on stderr: it ends at the first ")." outside them, or else at the first ").". */
function checksToolReason(text) {
  const said = "Its model worked without the checks tool (";
  const s = String(text ?? "");
  const at = s.indexOf(said);
  if (at < 0) return null;
  const start = at + said.length;
  const line = s.indexOf("\n", start) < 0 ? s.length : s.indexOf("\n", start);
  let end = -1;
  for (let i = start, depth = 0; i < line && end < 0; i++) {
    if (s[i] === "(") depth++;
    else if (s[i] === ")" && depth > 0) depth--;
    else if (s[i] === ")" && s[i + 1] === "." && (i + 2 >= line || /\s/.test(s[i + 2]))) end = i;
  }
  if (end < 0) {
    const first = s.indexOf(").", start);
    end = first >= 0 && first < line ? first : -1;
  }
  const why = end < 0 ? "" : s.slice(start, end).trim();
  return why || null;
}

/** The card's warning that its model works, or worked, without the checks tool, with why, and
 * what that means: its shell's sandbox blocks loopback, and on Windows Git's sh.exe, so the
 * tests that need them run only in the checks after the model. */
function checksToolGapNode({ why, now }) {
  const reason = why.replace(/[.\s]+$/, "");
  return el("p", { class: "task-meta warn-text step-checks-tool" },
    el("strong", { text: "Warning:" }),
    ` ${reason.charAt(0).toUpperCase()}${reason.slice(1)}. Tests that need loopback, or Git's sh.exe on Windows, ${now ? "can't" : "couldn't"} run in the model's shell, only in the checks after it.`);
}

function taskPromptNodes(t) {
  const name = activityTaskName(t);
  return [
    promptNode(t),
    t.images?.length ? imageShownList(t.images, `Images sent with ${name}`, `task-${t.id}-image`) : null,
    t.attachments?.length ? attachmentShownList(t.attachments, `Attached to ${name}`) : null,
  ];
}

/** Only open cards keep their detail read. The task list gets rebuilt on every live update. */
function openTaskDetails() {
  openTaskDetails.byId ??= new Map();
  return openTaskDetails.byId;
}

function taskDetailsNode(t, title) {
  const opened = openTaskDetails();
  const label = t.has_output ? (t.status === "failed" ? "Prompt and error" : "Prompt and result") : "Prompt";
  const parts = [label];
  for (const word of ["image", "attachment", "check"]) {
    const count = t.counts?.[`${word}s`];
    if (count) parts.push(nOf(count, word));
  }
  const summary = el("summary", { text: parts.join(" · "), "data-focus": `details:${t.id}` });
  const body = el("div");
  const details = el("details", { class: "task-details", open: opened.has(t.id) }, summary, body);
  const draw = (entry) => {
    if (entry.error) {
      body.replaceChildren(el("p", { class: "form-error", role: "alert", text: entry.error }),
        el("button", { type: "button", class: "btn small", onclick: () => {
          summary.focus();
          read();
        } }, "Retry"));
    } else if (entry.task) {
      const task = entry.task;
      body.replaceChildren(...taskPromptNodes(task).filter(Boolean));
      // Its card shows its latest events already.
      appendTaskActivity(body, task, false);
      // A live warning already shows on the summary, but a past one is in the output.
      const gap = checksToolGap(task);
      if (gap && !gap.now) body.append(checksToolGapNode(gap));
      appendTaskResult(body, task, title);
    } else {
      body.replaceChildren(el("p", { class: "muted small", role: "status", text: "Loading task…" }));
    }
  };
  const read = async () => {
    const entry = { key: JSON.stringify(t), draw };
    opened.set(t.id, entry);
    draw(entry);
    try {
      const task = await api(`/api/tasks/${t.id}`, { cache: "no-store" });
      if (task?.id !== t.id || typeof task.prompt !== "string") throw new Error("The agent didn't return this task.");
      entry.task = task;
    } catch (err) {
      entry.error = err.message;
    }
    // Redraws replace the body. Closing or changing the task invalidates the read.
    if (opened.get(t.id) !== entry) return;
    entry.draw(entry);
    if ($("#activity-dialog")?.open) drawActivityDialog();
  };
  const current = opened.get(t.id);
  if (current) {
    if (current.key !== JSON.stringify(t)) read();
    else {
      current.draw = draw;
      draw(current);
    }
  }
  details.addEventListener("toggle", () => {
    if (!details.isConnected) return;
    if (!details.open) {
      opened.delete(t.id);
      body.replaceChildren();
    } else if (!opened.has(t.id)) return read();
  });
  return details;
}

/** The card of task or step `t`; `unstarted`, whether its work is in Tasks' Not started (#4602),
 * where nothing says it started. */
function taskNode(t, planGoing = false, unstarted = t.plan == null && workNotStarted([t])) {
  const summary = t.prompt == null && t.title != null;
  if (!summary) openTaskDetails().delete(t.id);
  const needs = t.status === "running" && t.pull_request && t.progress?.needs;
  const retry = stepRetryChoice({ ...t, planGoing }, t.progress, runsKnown());
  const elapsed = (t.finished_ms || Date.now()) - t.started_ms;
  // The model that did the work, after the provider, once its provider (or peer) said.
  const runs = (label) => t.model ? `${label} · ${t.model}` : label;
  const stepLabel = () => {
    switch (t.availability?.state) {
      case "online": return "Bring online";
      case "paused": return "Pause";
      case "offline": return t.availability.now ? "Take offline now" : "Take offline";
    }
    if (t.pull_request) {
      const pull = planStepPull(t);
      return pull ? `Pull request #${pull.number}` : "Pull request";
    }
    return t.approval ? "Approval" : t.team_step ? "Team" : runs(providerLabel(t.provider));
  };
  // Its peer by the name you show it by (#1890): as words for its names, and as parts with its
  // real name in its tooltip.
  const [head, tail] = t.step
    ? [`Step ${t.step} · ${stepLabel()} → `, ""]
    : [`#${t.id} · ${runs(providerLabel(t.provider))} → `, t.squad ? ` · #${t.squad}` : ""];
  const target = t.folder && !t.target?.includes(":") ? `${t.peer ?? t.target}:${t.folder}` : t.target ?? t.peer;
  const title = t.workiq
    ? `${t.step ? `Step ${t.step}` : `#${t.id}`} · ${workiqWho(t.target)}`
    : `${head}${peerTargetText(target)}${tail}`;
  const titleParts = t.workiq ? wholeWords(title) : peerTargetParts(target, head, tail);
  // Started by another agent (over MCP or A2A), a lead session, the Inbox or a schedule, not
  // in this UI; or a step of a team run this agent leads for a peer.
  const via = t.via === "Develop" ? " · asked by a lead session"
    : t.via === "Inbox" ? " · started by the Inbox"
      : t.via === "Schedule" ? " · started by a schedule"
        : t.via ? ` · asked by another agent (${t.via})` : t.for_peer ? ` · for ${t.for_peer}'s team step` : "";
  // A task the agent stopped in the middle (it restarted since) has no end time.
  // A step that waits (see shownStatus), or whose connection dropped, has been under way that
  // long, not running.
  const status = shownStatus(t);
  const waits = t.status === "running" && (status === "waiting" || t.progress?.phase === "reconnecting");
  const ran = t.status === "running" ? (waits ? `${duration(elapsed)} so far` : `running ${duration(elapsed)}`)
    : t.finished_ms ? `took ${duration(elapsed)}` : null;
  const paused = t.status === "waiting" && t.progress?.phase === "peer_paused";
  const held = unstarted && (t.paused?.waits?.length || t.progress?.text);
  const meta = t.status === "waiting"
    ? t.approval_wait || paused ? null
      : el("div", { class: "task-meta" },
        ...wholeWords((t.after?.length ? `Waits for: ${t.after.join(", ")}` : held ? "Not started yet" : "Starting…") + via))
    : el("div", { class: "task-meta" }, `${unstarted ? "Sent" : "Started"} ${stamp(t.started_ms)}`,
      ran ? " · " : null,
      ran ? el("span", { class: "elapsed", "data-start": t.status === "running" ? t.started_ms : null, "data-waiting": waits || null }, ran) : null,
      t.usage ? " · " : null,
      t.usage ? el("span", { title: "What the work used, as its provider reported it" }, `used ${usageText(t.usage)}`) : null,
      t.after?.length ? " · " : null, t.after?.length ? wholeWords(`after ${t.after.join(", ")}`) : null,
      via ? wholeWords(via) : null);
  const node = el("li", { class: `task ${t.status}`, id: `task-${t.id}`, "data-task": t.id, tabindex: "-1" },
    el("div", { class: "task-top" },
      el("span", { class: "task-title" }, ...titleParts),
      t.issue ? stepIssueLink(t.issue) : null,
      t.evidence ? el("span", {
        class: `badge evidence ${t.redo ? "earlier" : t.evidence}`,
        title: t.redo ? "This evidence is for the earlier result, not this redo"
          : t.evidence === "verified" ? "The result carries evidence signed by the peer that did the work"
          : "The evidence is NOT validly signed by that peer",
        text: t.redo ? (t.evidence === "verified" ? "Signed (earlier result)" : "Unverified (earlier result)")
          : t.evidence === "verified" ? "Signed ✓" : "Unverified ✗",
      }) : null,
      retry?.kind === "resumed" ? statusNode("resumed")
        : statusNode(statusOfTask(t), status === t.status ? undefined : waitingTitle(t.progress)),
      retry?.kind === "resumed" ? null : statusDetailNode(t)),
    ...(summary ? [el("div", { class: "task-prompt", text: t.title })] : taskPromptNodes(t)),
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
  if ((t.status === "running" || paused) && (needs || t.progress?.text)) {
    if (needs) {
      node.append(reviewNeedsNode(t, needs),
        ...(t.progress.warnings ?? []).map((text) => el("p", { class: "task-meta warn-text", text })));
    } else {
      const line = stepStatusLine(t.progress.text, stepRunsOn(t));
      const parts = t.pull_request ? pullProgressParts(line) : progressParts(line);
      // A wait for the peer holding its branch (#4013), or for its peer's upgrade (#4163), isn't
      // a pause: it goes on by itself.
      const goesOn = ["holder", "upgrade"].includes(t.progress.waiting);
      const phase = goesOn ? t.progress.waiting : t.progress.phase ?? "";
      node.append(el("p", { class: `task-progress ${phase}` }, ...parts, progressTimeNode(t.progress)));
      // What its owner can do while it waits for the peer holding its branch (#4013).
      if (t.progress.hint) node.append(el("p", { class: "task-meta step-hint", text: t.progress.hint }));
    }
    // How much of its timeout it has used, as the boss says it once its task runs (#1629), and
    // that the time it merges its base branch in doesn't count, until it has merged as long as
    // its timeout (#1943), nor the time its checks run after its model (#2004).
    if (t.progress.timeout?.text) {
      const merging = !t.progress.merging ? ""
        : t.progress.timeout.merging_counts ? "; merging its base branch now, which counts: it has merged as long as its timeout"
        : "; merging its base branch now, which doesn't count";
      node.append(el("p", {
        class: "task-activity step-timeout",
        title: "Only the time its task runs counts toward its timeout, not the time it waits on its peer, nor the time its checks run after its model, nor the time it merges its base branch in, up to as long as its timeout",
        text: `Timeout: ${t.progress.timeout.text}${merging}`,
      }));
    }
    // What the model is doing, only while one works: while the step waits, since when.
    if (status !== t.status) {
      if (t.waiting_since_ms) node.append(el("p", { class: "task-activity", text: `waiting since ${stamp(t.waiting_since_ms)}` }));
    } else if (t.progress.activity) {
      node.append(...taskActivityNode(t.progress.activity));
    }
  }
  if (!summary) appendTaskActivity(node, t);
  else {
    // The state's summary keeps its latest events; its detail, the rest (#3505).
    const log = stepLogNode(t);
    if (log) node.append(log);
  }
  // The unfinished work a resumed step goes on from, or why it starts over (#4837).
  const kept = t.card?.kept_work ? resumeKeptText(t.card.kept_work) : null;
  if (kept) node.append(el("p", { class: "task-meta step-kept", text: kept }));
  // A fan-in: how it goes on once it ran out of time, and what its merge left to resolve (#3830).
  const escalation = stepEscalationText(t);
  if (escalation) {
    node.append(el("p", {
      class: "task-meta step-escalation", title: "The model it runs on after it ran out of time", text: escalation,
    }));
  }
  const conflicts = stepConflictsText(t);
  if (conflicts) node.append(el("p", { class: "task-meta step-conflicts", text: conflicts }));
  const difference = ciRustDifference(t.card?.activity?.rounds?.at(-1), t);
  if (difference) node.append(el("p", { class: "task-meta warn-text", text: difference }));
  // A signed result can outlast its entry in the three latest events.
  const signed = signedCheckResults(t.card?.checks, t.card?.left_to_ci, t.card?.left_to_ci_warning);
  for (const { text, versions, warning } of signed.results) {
    if (!versions && !warning) continue;
    const result = `check ${text}`;
    if (t.card.activity?.latest?.some((line) => line.kind === "check"
      && line.text.startsWith(result) && checkToolchainText(line.toolchain) === versions)) continue;
    node.append(el("p", { class: "task-meta", text: result + versions }));
  }
  const left = signed.left.filter(({ name, warning }) => !t.card.activity?.latest?.some((line) =>
    line.kind === "check" && (line.text.startsWith(`check ${name} passed`) || line.text.startsWith(`check ${name} left to `))
      && (!warning || line.text.includes(warning))));
  for (const { text } of left.filter((c) => c.warning)) {
    node.append(el("p", { class: "task-meta", text: `check ${text}` }));
  }
  const plain = left.filter((c) => !c.warning).map((c) => c.name);
  if (plain.length) {
    node.append(el("p", { class: "task-meta", text: `Checks left to CI: ${plain.join(", ")}` }));
  }
  // What became of it when the boss restarted while its run waited for it at a peer (#1991).
  const restart = stepRestartWords(t);
  if (restart) {
    node.append(el("p", {
      class: `task-meta step-restart${restart.warn ? " warn-text" : ""}`,
      title: "What became of this step when the boss restarted",
    }, restart.lead ? el("span", { class: "badge", text: restart.lead }) : null, restart.lead ? " " : null, restart.text));
  }
  // Where a plan step waits for room, its place in line, and that it moved up a priority for
  // waiting long (#1839).
  const inLine = t.plan != null && typeof stepInLineNode === "function" ? stepInLineNode(t) : null;
  if (inLine) node.append(inLine);
  const noChecksTool = checksToolGap(t);
  if (noChecksTool) node.append(checksToolGapNode(noChecksTool));
  forgetMergeAnyways(t);
  // A ready pull request's turn in the boss's merge queue for its repository.
  if (t.status === "running" && t.progress?.merge_queue) {
    // Held while its repository's main is failing (#1879): its owner may merge it anyway.
    node.append(el("p", { class: "task-progress merge-queue" }, t.progress.merge_queue,
      mergeAnywayNode(t, planGoing)));
    // While its base is merged in: since when the queue waits for it (#1164).
    if (t.progress.merge_queue_since_ms) {
      node.append(el("p", { class: "task-activity merge-queue-since",
        text: `waiting since ${stamp(t.progress.merge_queue_since_ms)}` }));
    }
  }
  // Who merges its pull request, and the setting that says so (#4620).
  const mergeBy = t.pull_request && ["running", "waiting"].includes(t.status) ? mergeByNode(t) : null;
  if (mergeBy) node.append(mergeBy);
  // The .proofkin/ change of a merge the boss left to its owner, who may approve it (#3040).
  const ownerMerge = t.status === "running" ? ownerMergeNode(t, planGoing) : null;
  if (ownerMerge) node.append(ownerMerge);
  // What its pull request still needs approved, and by whom (#1126).
  if (t.status === "running" && t.pull_request && t.progress?.approvals) {
    node.append(approvalsNode(t.progress.approvals));
  }
  // The message that asks its code owners for that approval (ui/approval-messages.js, #4783).
  const asked = typeof approvalCardNode === "function" ? approvalCardNode(t) : null;
  if (asked) node.append(asked);
  // The base branch's rules its merge waits for (#2496).
  if (t.status === "running" && t.pull_request && t.progress?.merge_rules?.length) {
    node.append(mergeRulesNode(t.progress.merge_rules));
  }
  if (t.status === "running" && t.pull_request && t.progress?.merge_method) {
    node.append(mergeMethodNode(t.progress.merge_method));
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
  if (!needs && t.status === "running" && t.pull_request && t.progress?.held_reviews?.length) {
    node.append(heldReviewsNode(t.progress.held_reviews));
  }
  // Why it failed, before its details are read: a peer or a model may have written it, so as text.
  if (summary && t.step && t.status === "failed" && t.reason && retry?.kind !== "resumed") {
    node.append(el("p", { class: "task-meta task-why", text: t.reason }));
  }
  const retryNode = stepRetryNode(t, retry);
  if (retryNode) node.append(retryNode);
  const addressNode = needs ? null : stepRetryNode(t, addressReviewsChoice(t, t.progress));
  if (addressNode) node.append(addressNode);
  if (paused && t.plan && !t.for_peer) {
    node.append(el("button", {
      "data-icon": "run", "data-focus": `resume:${t.id}`,
      type: "button", class: "btn small", title: "Resume this plan on another peer or squad",
      onclick: (event) => resumeWaitingStep(t, event.currentTarget),
    }, "Resume…"));
  }
  // Its owner holds, stops or pauses a step of a running plan, and resumes it (#1035).
  const stepPause = t.status === "running" || t.status === "waiting" ? t.paused?.step : null;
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
  // Whether every merge is held is read as an open pull request step's card first asks (#3182).
  if (mergeOpen && typeof settingWanted === "function") {
    settingWanted("merge-freeze", loadMergeFreezeSetting, state.mergeFreeze);
  }
  const mergeGoing = mergeOpen && planGoing && ["running", "waiting"].includes(t.status);
  if (mergeHeld) {
    const since = `${mergeHeld.by} since ${stamp(mergeHeld.at_ms)}`;
    const releasing = mergeGoing && mergeReleases.has(`${t.plan}:${t.step}`);
    // One left to its owner to merge, the boss doesn't merge once released either.
    const yours = Boolean(t.progress?.merge_owner);
    const merges = yours
      ? `is ready for you to merge. Held by ${since}. Releasing the hold leaves the merge to you.`
      : `is ready to merge. Held by ${since}. The boss merges it once the hold is released and CI is green.`;
    node.append(el("p", { class: "task-meta merge-held" },
      el("span", { class: "badge paused", text: "Merge held" }),
      mergeHoldDue(t)
        ? `: ${heldPullWords(t)} ${merges} The time it stays held doesn't count against the step's timeout.`
        : `: waits for you once its pull request is ready. Held by ${since}. Its progress says what it waits for; once ready, the time it stays held doesn't count against the step's timeout.`,
      mergeGoing ? el("button", {
        type: "button", class: "btn small", "data-release-step": `${t.plan}:${t.step}`,
        title: yours ? "Asks first: the merge stays yours to make" : "Asks first: the boss then merges it as soon as it's ready",
        "aria-label": releasing ? `Releasing the hold on step ${t.step}` : `Release hold on step ${t.step}`,
        ...drawnBusy(releasing),
        onclick: () => releaseMergeHold(t),
      }, releasing ? "Releasing…" : "Release hold…") : null));
  }
  if (allHeld) {
    node.append(el("p", { class: "task-meta merge-held" },
      el("span", { class: "badge paused", text: "All merges held" }),
      ` By ${allHeld.by} since ${stamp(allHeld.at_ms)}: the boss merges no pull request until they are released.`));
  }
  // Offered while it needs a person too: once they answer, the boss may merge it at once.
  const holdOffer = !mergeGoing || mergeHeld ? null
    : { pause: true, label: "Hold merge", busy: "Holding…", title: "The step keeps it ready, but the boss doesn't merge it until you release the hold", merge: true };
  // A step moves to another peer or squad (#1050); a running one stops on its peer first, and
  // a pull request step takes its pull request over there (#1309).
  const moveOffer = !needs && planGoing && typeof stepMovable === "function" && stepMovable(t);
  // More… of its open pull request: Ask for approval… (ui/approval-messages.js, #4783).
  const more = typeof approvalAskMenu === "function" ? approvalAskMenu(t) : null;
  if (pauseOffer || holdOffer || moveOffer || more) {
    node.append(el("div", { class: "task-actions" },
      pauseOffer ? pauseButton(t.plan, t.step, pauseOffer) : null,
      holdOffer ? pauseButton(t.plan, t.step, holdOffer) : null,
      moveOffer ? moveStepButton(t) : null,
      more,
      // Last, so that no other button moves as it comes and goes (#4360).
      moveOffer ? restartAttemptNodes(t) : null));
  }
  // A check left to CI at opening still matters after the placement note has expired.
  const note = t.status === "running" && pullPastPlacement(t) ? t.progress?.opening_warning : t.note;
  if (note) node.append(el("p", { class: "task-meta warn-text", text: note }));
  // A team step: its lead's team, live, then as the team run ended.
  const team = t.status === "running" ? t.progress?.steps : t.redo ? null : t.team?.steps;
  if (team?.length) {
    node.append(el("div", { class: "team-run" },
      el("p", { class: "task-meta", text: t.team ? `${t.team.lead}'s team run ${t.team.run}: ${t.team.verdict}` : `${t.target}'s team:` }),
      teamStepsNode(team, `The team steps of ${t.step ? `step ${t.step}` : `task #${t.id}`}`)));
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
      type: "button", class: "btn small", "aria-label": `Cancel task #${t.id}`, "data-focus": `cancel:${t.id}`,
      onclick: (e) => cancelTask(t, e.currentTarget),
    }, icon(ICONS.stop), "Cancel"));
  }
  if (!t.plan && t.run) {
    node.append(el("div", { class: "task-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-label": `Open the evidence run of task #${t.id}`, "data-focus": `run:${t.id}`,
        onclick: () => openRun(t.run, { title: t.title || title }),
      }, "Evidence run")));
  }
  if (summary) node.append(taskDetailsNode(t, title));
  else appendTaskResult(node, t, title);
  return node;
}

function appendTaskActivity(node, t, log = true) {
  const latest = log ? stepLogNode(t) : null;
  if (latest) node.append(latest);
  const placed = stepPlacedText(t);
  if (placed) {
    node.append(el("p", { class: "task-meta step-placed", title: "Why the boss sent it to this peer", text: placed }));
  }
  const paused = t.status === "waiting" && t.progress?.phase === "peer_paused";
  const modelSkips = stepModelSkips(t, t.status === "running" || paused ? t.progress?.text : null);
  if (modelSkips.length) {
    node.append(el("p", { class: "task-meta warn-text step-model-skips", text: modelSkips.join("; ") }));
  }
  if (t.status === "running" && t.last_round) node.append(lastRoundNode(t));
  // The jobs re-run since, and why, once the progress line has moved on from saying so.
  if (t.status === "running" && t.rerun && !t.progress?.text?.includes(t.rerun)) {
    node.append(el("p", { class: "task-progress", text: flakeRerunText(t.rerun) }));
  }
  // Checks run on demand: their output as it comes, its latest part, scrolled to the end.
  if (t.status === "running" && t.progress?.output) {
    const live = el("pre", { class: "check-live", tabindex: "0", "aria-label": `Output of task #${t.id} so far`, text: t.progress.output });
    node.append(live);
    requestAnimationFrame(() => { live.scrollTop = live.scrollHeight; });
  }
}

function appendTaskResult(node, t, title) {
  if (["cancelled", "skipped"].includes(t.status)) {
    if (t.output) node.append(t.status === "cancelled" ? cancellationLine(t.output) : el("p", { class: "task-meta task-why", text: t.output }));
  } else if (t.output != null) {
    const open = openResults.has(t.id) ? openResults.get(t.id) : true;
    const heading = t.redo ? "Earlier result" : t.status === "failed" ? "Error" : "Result";
    const details = el("details", { open: open || undefined },
      el("summary", { text: heading, "data-focus": `result:${t.id}` }),
      resultContent(t, `${heading} of ${title}`),
      el("div", { class: "task-actions" },
        el("button", {
          type: "button", class: "btn small", "aria-label": `Open the ${heading.toLowerCase()} of ${title} in a large view`,
          "data-focus": `result-open:${t.id}`,
          onclick: (e) => openResultView(t, heading, title, e.currentTarget),
        }, icon(ICONS.expand), "Open"),
        el("button", { type: "button", class: "btn small", "data-focus": `result-copy:${t.id}`, onclick: () => copy(t.output, t.redo ? heading : "Result") }, icon(ICONS.copy), "Copy")));
    details.addEventListener("toggle", () => openResults.set(t.id, details.open));
    node.append(details);
  }
  // A chat question that failed or was cancelled is asked again from its card (ui/task-ask-again.js).
  if (typeof taskAskAgainNodes === "function") node.append(...taskAskAgainNodes(t));
}

/** A task's result as its card and the large view show it, drawn only by the Markdown renderer
 * (ui/markdown.js) as text from outside, as a peer may have written any of it (#2624): no image
 * from elsewhere loads, each link shows its host and each hidden character shows, counted; an
 * error as a code block, as written. A pull request step's ending is in its own words (its pull
 * request was closed), with the link: shown as written, not as raw text. */
function resultContent(t, label) {
  const outside = { untrusted: true };
  return t.status === "failed" && !t.pull_request
    ? el("div", { class: "result", tabindex: "0", role: "region", "aria-label": label }, renderMarkdown(fencedMarkdown(t.output), outside))
    : t.workiq_ask ? askAnswerNode(t)
      : t.pull_request
        ? linkPullRequests(el("div", { class: "result", tabindex: "0", role: "region", "aria-label": label }, renderMarkdown(t.output, outside)))
        : el("div", { class: "result", tabindex: "0", role: "region", "aria-label": label }, renderMarkdown(teamResult(t), outside));
}

/** `text` as a Markdown code block, fenced with more backticks than any run of them in it, so
 * no line of it closes the block: the renderer shows it as written. */
function fencedMarkdown(text) {
  const longest = [...String(text).matchAll(/`+/g)].reduce((most, m) => Math.max(most, m[0].length), 2);
  const fence = "`".repeat(longest + 1);
  return `${fence}\n${text}\n${fence}`;
}

/** A task's whole result in a large view, to read, copy or save as a file. */
function openResultView(t, heading, title, opener) {
  const dialog = prepareDialog("#result-dialog");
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
    (back ?? $("#tasks-h")).focus({ preventScroll: Boolean(back) });
  }, { once: true });
  dialog.showModal();
  $("#result-body").focus();
}

/** The step of a plan, or a task, shown in Tasks (ui/task-groups.js): its group expanded, its
 * plan's steps open, and it in view and focused; a note says so when the filters or the find
 * hide it. */
function showStep(id) {
  taskGroupsReveal(`task:${id}`);
}

function planStepPull(s) {
  return s.pull ?? s.card?.continuing_pull;
}

function planStepPullLabel(s) {
  const pull = planStepPull(s);
  return pull ? ` (#${pull.number})` : "";
}

/** A plan card's title: its plan ID, the plan its run resumes when the saved runs name it,
 * and when it started, or, while its work is `unstarted`, when it was added (#4602). */
function planTitle(planId, steps, unstarted = workNotStarted(steps)) {
  const resumes = steps.find((s) => s.resumes)?.resumes;
  const earlier = resumes ? state.runs.find((r) => r.id === resumes)?.plan : null;
  const start = steps[0].plan_run?.started_ms ?? steps[0].started_ms;
  return `Plan ${planId}${earlier != null ? ` · resumes plan ${earlier}` : ""} · ${unstarted ? "added" : "started"} ${stamp(start)}`;
}

/** Whether the work of `steps` (a plan's, or a task alone: [it]) is in Tasks' Not started
 * (ui/task-groups.js, #4602): none of its steps has started, nor one of the runs it resumes, nor
 * one of `kin`, the steps of all its family's runs. */
function workNotStarted(steps, kin = steps) {
  if (typeof taskGroupOf !== "function" || !steps.some((s) => s.status === "waiting" || s.status === "running")) return false;
  const tasks = typeof state === "object" && state ? state.tasks ?? [] : [];
  const all = [...kin];
  const runs = new Set();
  // The runs a resumed run resumes are read as they are added.
  for (const { resumes } of all) {
    if (!resumes || runs.has(resumes)) continue;
    runs.add(resumes);
    all.push(...tasks.filter((t) => t.run === resumes));
  }
  return taskGroupOf(steps, all) === "not-started";
}

/** Whether the work of plan `fam`'s family (see planFamilies) is in Not started: its newest run
 * says, as in Tasks' groups, whichever of its runs `fam` is. */
function familyNotStarted(fam, plans) {
  const kin = planFamilyMembers(plans, fam.root).flatMap((id) => plans.get(id).steps);
  return workNotStarted(planFamilyNewest(plans, fam.root).steps, kin);
}

/** What wait `w` of the plan of `steps` waits for, by name (#4602): a plan with its issue,
 * "plan 4737 (#4476)", or "pull request #4600" or "issue #4476", as the work in `tasks` tells
 * them apart. One nothing here tells apart stays "#4600", as the plan wrote it. */
function planWaitName(w, steps, tasks) {
  const plan = /^plan (\d+)$/i.exec(w.wait)?.[1];
  if (plan) {
    const its = tasks.filter((t) => t.plan === Number(plan));
    const issue = its.find((s) => s.shape?.named_issue && s.issue)?.issue ?? its.find((s) => s.plan_issue)?.plan_issue;
    if (!issue) return `plan ${plan}`;
    return `plan ${plan} (${planText.isWorkItem(issue) ? "work item " : "#"}${issue.number})`;
  }
  const [, named, digits] = /^([^\s#]+)?#(\d+)$/.exec(w.wait) ?? [];
  if (!digits) return w.wait;
  const number = Number(digits);
  const repoOf = (url) => /^https?:\/\/[^/]+\/(.+?)\/(?:issues|pull)\/\d+/.exec(url ?? "")?.[1].toLowerCase();
  const repo = named?.toLowerCase() ?? repoOf(steps.find((s) => s.plan_issue)?.plan_issue.url)
    ?? steps.find((s) => s.shape?.repo)?.shape.repo.toLowerCase();
  const same = (ref) => ref?.number === number && (!repo || repoOf(ref.url) === repo);
  const pull = w.work || new RegExp(`pull request (?:[^\\s#]+)?#${digits}\\b`, "i").test(w.text ?? "")
    || (!named && steps.some((s) => s.paused?.overlaps?.some((o) => o.pull === number)))
    || tasks.some((t) => same(planStepPull(t)));
  if (pull) return `pull request ${w.wait}`;
  return tasks.some((t) => same(t.issue) || same(t.plan_issue)) ? `issue ${w.wait}` : w.wait;
}

/** What step `s`, which hasn't started, waits for before it can: { at, what } when an hourly
 * limit says when it frees a task, else { what }, such as "a free slot on w1" or "w1 to upgrade
 * to v0.40.0"; null when its card has nothing to say of it. */
function stepStartWait(s) {
  const { phase, waiting, text = "" } = s.progress ?? {};
  if (waiting === "signoff") return null;
  if (s.status === "running" && phase === "queued" && !waiting) {
    const peer = peerShown(s.peer ?? String(s.target ?? "").split(":")[0]);
    const hold = reportedHold(s.progress);
    if (!hold) return { what: `a free slot on ${peer}` };
    const what = { memory: "memory", disk: "disk space", cpu: "the processors", check: "a free check slot", budget: "a free slot" }[hold.kind];
    return { what: `${what} on ${peer}'s machine` };
  }
  const limit = /^waiting for ([^\s:]+'s hourly limit \(\d+ tasks\)): it frees one at (\d\d:\d\d)$/.exec(text);
  if (limit) return { at: limit[2], what: limit[1] };
  const turn = /^waiting for its turn: ([^(;]+)/.exec(text);
  if (turn) return { what: `its turn, ${turn[1].trim()}` };
  const what = /^(?:waiting|waits) for ([^:;(]+)/.exec(text)?.[1].trim();
  return what ? { what } : null;
}

/** What a Not started plan of `steps` waits for, in one phrase (#4602): "Starts after plan 4737
 * (#4476) and pull request #4600.", "Waits for a free slot on w1.", or "Starts at 23:41, when
 * w1's hourly limit (20 tasks) frees one."; null once it started, or while nothing says. */
function planStartsText(steps) {
  if (!workNotStarted(steps)) return null;
  const waits = steps.find((s) => s.paused?.waits)?.paused.waits ?? [];
  const after = [...new Set(waits.map((w) => planWaitName(w, steps, state.tasks ?? [])))];
  const own = steps.map(stepStartWait).filter(Boolean);
  const rest = [...new Set(own.filter((w) => !w.at).map((w) => w.what))];
  const times = [...new Set(own.filter((w) => w.at).map((w) => `at ${w.at}, when ${w.what} frees one`))];
  const text = [
    after.length ? `starts after ${resumeAnd(after)}` : null,
    rest.length ? `waits for ${resumeAnd(rest)}` : null,
    times.length ? `starts ${resumeAnd(times)}` : null,
  ].filter(Boolean).join("; ");
  return text ? `${text.charAt(0).toUpperCase()}${text.slice(1)}.` : null;
}

function cancellationLine(output) {
  const parts = output.split(/(\bplan \d+\b)/ig).map((part, i) => i % 2
    ? el("a", { href: `#plan-${part.slice(5)}` }, part) : part);
  return el("p", { class: "task-meta task-why" }, ...parts);
}

/** What the owner can do now to the running plan of `steps` as a whole (#5226), as the boss says
 * on each step's task (`plan_run.actions`): `run_after`, `start_without_waiting`, `not_overlap`,
 * `pause`, `move`, `priority` and `cancel`. Its card offers these and leaves out the others; the
 * boss refuses one that went meanwhile. Empty until the boss has worked them out. */
function planActions(steps) {
  return new Set(steps.find((s) => s.plan_run?.actions?.length)?.plan_run.actions);
}

/** A plan run (here, or a team run this agent leads for a peer): how far it is, its
 * steps in the order they can run, then each step. In a family (`plans`, see planFamilies)
 * the runs that resume it show inside its card, and the outer card sums up the newest run. */
function planNode(planId, steps, plans = null) {
  const fam = plans?.get(planId) ?? null;
  const child = fam?.parent != null;
  // Each step's status in the closed set (ui/app/12-status.js); a running step that only waits
  // for something outside its peer is Waiting.
  const statusOf = (s) => (fam ? planFamilyStatus(s, fam, statusOfTask) : statusOfTask(s));
  const going = (s) => s.status === "running" || s.status === "waiting";
  const ended = !steps.some(going);
  const unstarted = fam ? familyNotStarted(fam, plans) : workNotStarted(steps);
  const lead = steps.find((s) => s.for_peer)?.for_peer;
  // Its steps rolled up, worst first: "1 failed · 2 need you · 5 done".
  const words = statusRollUp(steps.map(statusOf))?.text ?? "No steps";
  // A family's outer card shows its newest run's state; its resumes, their own words.
  const newest = fam && !child && fam.children.length ? planFamilyNewest(plans, planId) : null;
  const barSteps = newest?.steps ?? steps;
  const barCount = (status) => barSteps.filter((s) => (newest ? planFamilyStatus(s, newest, statusOfTask) : statusOf(s)) === status).length;
  const summary = newest ? planFamilySummary(plans, planId, statusOfTask) : words;
  const bar = child ? null : el("div", {
    class: "plan-bar", role: "progressbar", "aria-label": lead ? `Team run for ${lead}` : "Plan progress",
    "aria-valuemin": "0", "aria-valuemax": String(barSteps.length),
    "aria-valuenow": String(barSteps.length - barSteps.filter(going).length),
    "aria-valuetext": summary,
  });
  // The steps that ended first, best first, then those still going.
  const order = [...statusSet().filter((s) => s.ended).reverse(), ...statusSet().filter((s) => !s.ended)];
  for (const { key: status } of order) {
    if (!bar || !barCount(status)) continue;
    const seg = el("span", { class: `seg ${status}` });
    seg.style.flexGrow = String(barCount(status));
    bar.append(seg);
  }
  // Columns by how long each step waits, those in a column side by side, and the lines between
  // them, drawn once the card is in view (planLinesWatch).
  const lines = planLinesOf(planId, steps, statusOf);
  const graph = el("ol", {
    class: "plan-graph", "aria-label": "Its steps in the order they can run", onscroll: () => planLinesScrolled(lines, graph),
  },
    ...lines.columns.map((col) => el("li", { class: "plan-col" },
      ...col.map(({ id, step: s }) => {
        const resumedIn = statusOf(s) === "resumed" ? fam.children.at(-1) : null;
        const status = resumedIn != null ? `Resumed in plan ${resumedIn}` : taskStatusText(s);
        const review = reviewText(s);
        const stepPause = going(s) ? s.paused?.step : null;
        // A step that goes on in a later run says where, and goes there (#2785).
        const goesOn = resumedIn != null ? `in plan ${resumedIn}` : null;
        const chipText = [stepPause ? "Paused" : null, s.approval_wait ? status : null, goesOn, review]
          .filter(Boolean).join(" · ");
        const redo = s.approval_wait?.kind !== "redo" ? s.redo : null;
        const pausedBy = stepPause ? `paused by ${stepPause.by}` : null;
        const progress = s.status === "running" ? (s.progress?.needs?.cause ?? s.progress?.text)
          : s.status === "waiting" && s.progress?.waiting === "upgrade" ? s.progress.text : null;
        const detail = [pausedBy, review, redo?.note, progress].filter(Boolean).join(" · ");
        // Its name starts with what it shows, its step, peer and review in words, then says
        // how it stands.
        const said = [s.approval_wait ? null : status, pausedBy, redo?.note, progress].filter(Boolean).join(", ");
        const reveal = goesOn && typeof taskGroupsReveal === "function";
        const pull = planStepPullLabel(s);
        const moves = !ended && !lead && typeof stepMovable === "function" && stepMovable(s);
        const after = planStepAfter(lines, id);
        const chip = el("button", {
          type: "button", "data-focus": `plan-step:${planId}:${id}`, "data-step": moves ? null : id,
          class: `step-chip ${statusOf(s)}${chipText ? " has-review" : ""}${stepPause ? " paused" : ""}`,
          title: s.approval_wait ? chipText : detail || s.title || s.prompt,
          // Shown in the narrow card's list (ui/app.css), a name not broken at its hyphens.
          "data-after": after?.replace(/[-/]/g, "$&\u2060"),
          "aria-label": `${[s.step + pull, s.target, chipText, after].filter(Boolean).join(", ")}${said ? `: ${said}` : ""}. ${reveal ? `Go to plan ${resumedIn}` : "Show it"}`,
          onclick: reveal ? () => taskGroupsReveal(`plan:${resumedIn}`) : () => showStep(s.id),
        }, el("span", { class: "mono", text: s.step }), pull || null,
        // Spaces keep its words apart for screen readers; the chip, a flex box, draws none.
        " ", el("span", { class: "chip-who", text: s.target }),
        chipText ? [" ", el("span", { class: "chip-review", text: chipText })] : null);
        // A step moves from its chip too (#1050, #1309).
        return moves ? el("span", { class: "step-chip-move", "data-step": id }, chip, moveStepButton(s, true)) : chip;
      }))));
  planLinesMade(lines, graph);
  const active = steps.find((s) => s.status === "running" || s.status === "waiting");
  // A step's summary says why it stopped (`reason`) before its output is read.
  const stopStep = active ? null : steps.find((s) => s.status === "cancelled" && (s.reason ?? s.output));
  // Its owner paused it (#1035): every step's card carries who and when.
  const planPause = steps.find((s) => s.paused?.plan)?.paused.plan;
  const runId = steps.find((s) => s.run)?.run;
  const actions = planActions(steps);
  // Its priority beside its title while it runs or waits (#1839), and Priority among its buttons
  // while that changes something (#5226).
  const priority = typeof planPriorityParts === "function" ? planPriorityParts(planId, steps, Boolean(active && !lead)) : {};
  // A run that stopped is resumed from here; the runs it resumes and that resume it link.
  // In a family, only the newest run offers Resume…: an earlier one links to where it goes on.
  const resume = resumeOffer(steps, state.tasks, runsKnown());
  const resumeParts = planResumeParts(fam ?? { id: planId, steps, children: [] }, plans, resume);
  // A stopped run whose work goes on in another plan leads with that plan, and how it stopped
  // is history under it (#2785).
  const goesOn = active || typeof planGoesOn !== "function" ? null
    : planGoesOn(fam ?? { id: planId, steps, children: [] }, plans, resume, state.runSuperseded ?? []);
  const head = el("div", { class: "plan-head" },
    el("span", {
      // Takes the focus of an action that went (planCardRefocus).
      class: "task-title", tabindex: "-1", "data-focus": `plan-title:${planId}`,
      text: child ? planFamilyTitle(fam) : lead ? `Team run for ${lead}'s team step · plan ${planId}` : planTitle(planId, steps, unstarted),
    }),
    priority.badge ?? null,
    el("span", { class: "head-actions" },
      ...planIssueLinks(steps),
      runId ? el("button", {
        type: "button", class: "btn small", "aria-label": "Open the plan's evidence run", "data-focus": `plan-run:${planId}`,
        onclick: () => openRun(runId, { title: `Plan ${planId}`, counts: words }),
      }, "Evidence run") : null,
      el("button", {
        "data-icon": "plans",
        type: "button", class: "btn small", id: `plan-graph-btn-${planId}`, "aria-label": "View graph of the plan's steps",
        onclick: (e) => openPlanGraph(planId, e.currentTarget),
      }, "View graph"),
      ...resumeParts.actions,
      // A paused plan can always go on.
      active && !lead && (planPause || actions.has("pause")) ? pauseButton(planId, null, planPause
        ? { pause: false, label: "Resume plan", busy: "Resuming…", title: "Go on where the plan left off" }
        : { pause: true, label: "Pause plan", busy: "Pausing…", title: "No step that hasn't started starts until you resume the plan" }) : null,
      actions.has("priority") ? priority.menu ?? null : null,
      // All its steps that haven't ended move at once (#1309); the last one has its own Move….
      active && !lead && actions.has("move") && typeof stepMovable === "function" && steps.some(stepMovable)
        ? movePlanButton(planId, steps) : null,
      active && !lead ? el("button", {
        type: "button", class: "btn small", "aria-label": `Cancel plan ${planId}`, "data-focus": `plan-cancel:${planId}`, onclick: (e) => cancelTask(active, e.currentTarget),
      }, icon(ICONS.stop), "Cancel plan") : null));
  const open = openPlans.has(planId) ? openPlans.get(planId) : !ended;
  // Closed, its steps are drawn as it opens (#3184), but while the find looks through them.
  const starts = unstarted ? planStartsText(steps) : null;
  const stepList = () => el("ol", { class: "task-list" }, ...steps.map((s) => taskNode(s, !ended, unstarted)));
  let stepsDrawn = open || (typeof taskGroupsFindOn === "function" && taskGroupsFindOn());
  const details = el("details", { class: "plan-steps", open: open || undefined },
    el("summary", { text: `Steps (${steps.length})`, "data-focus": `plan-steps:${planId}` }), stepsDrawn ? stepList() : null);
  details.drawSteps = () => {
    if (stepsDrawn) return;
    stepsDrawn = true;
    details.append(stepList());
    details.saySteps?.();
  };
  details.addEventListener("toggle", () => {
    openPlans.set(planId, details.open);
    if (details.open) details.drawSteps();
  });
  // Its resumes, inside it: a second resume inside the first.
  const children = fam?.children.length ? el("ol", {
    class: "plan-children", "aria-label": `Runs that resume ${child ? `plan ${planId}` : "this plan"}`,
  }, ...fam.children.map((id) => planNode(id, plans.get(id).steps, plans))) : null;
  return el("li", {
    class: `plan-group${ended ? " ended" : ""}${child ? " plan-child" : ""}`, "data-plan": planId, id: `plan-${planId}`,
    tabindex: "-1",
  },
    head, active && !lead ? planUrgentWaitLine(planId, steps) : null, priority.error ?? null,
    goesOn ? planGoesOnLine(goesOn) : null,
    el("p", { class: "task-meta", text: lead ? `${summary}. Your team runs it; ${lead} sees each step as it goes.` : summary }),
    resumeParts.basis ?? null,
    stopStep ? cancellationLine(goesOn ? planStopHistory(stopStep) : stopStep.reason ?? stopStep.output) : null,
    planPause && active ? pausedLine(planPause, "No step that hasn't started starts until you resume the plan; steps already running finish.") : null,
    starts ? el("p", { class: "task-meta plan-starts" }, ...wholeWords(starts)) : null,
    ...(lead ? [] : active ? planWaitParts(planId, steps) : planWaitsOver(steps)),
    // What its owner can do while a step waits for the peer holding its branch (#4013), its
    // steps closed too: on a family's outer card, of its newest run.
    ...(child ? [] : barSteps.filter((s) => s.status === "waiting" && s.progress?.waiting === "holder" && s.progress.hint)
      .map((s) => el("p", { class: "task-meta plan-hint", text: `Step ${s.step}: ${s.progress.hint}` }))),
    fam && (child || fam.children.length) ? null : resumeCardLine(resume), resumeParts.line, bar, graph,
    typeof planPullGroups === "function" ? planPullGroups(steps) : null, details, children);
}

/** A step's task's link to its sub-issue on GitHub (#N), or, for a run tracked in Azure Boards
 * (#1891), to its Task there. */
function stepIssueLink(issue) {
  return planText.isWorkItem(issue)
    ? externalLink(issue.url, `Task ${issue.number}`, `Task ${issue.number}: its Task, in Azure Boards`, { class: "issue-link" })
    : externalLink(issue.url, `#${issue.number}`, `Its issue, #${issue.number}, on GitHub`, { class: "issue-link" });
}

/** A plan card's links to GitHub (#1171): the issue the plan is for (the one a step names
 * with `issue=`) as Issue #N, and the issue the boss keeps the plan's record in (from
 * `track:`) apart as Plan record #N; without an issue of its own, that one is its Issue. A run
 * tracked in Azure Boards (#1891) names no issue: its link is to its work item there.
 * A plan the boss drafted from a `P0` issue (#1879, Fix main first) links that issue first, as
 * P0 issue #N, in place of the same issue's other link.
 * Each is named with what it says, then what it is. */
function planIssueLinks(steps) {
  const p0 = steps.find((s) => s.plan_run?.p0_issue)?.plan_run.p0_issue;
  const links = planOwnIssueLinks(steps, p0?.url).filter(Boolean);
  if (!p0) return links;
  const what = p0.verdict === "flaky" ? "its tests failed without a change"
    : p0.verdict === "urgent" ? "labeled P0 by a person" : "main is failing";
  return [externalLink(p0.url, `P0 issue #${p0.issue}`,
    `P0 issue #${p0.issue}: ${what} in ${p0.repo}, the issue this plan fixes, on GitHub`, { class: "btn small" }),
  ...links];
}

/** planIssueLinks's links but to the issue at `skip` (the plan's `P0` issue, linked apart). */
function planOwnIssueLinks(steps, skip) {
  const record = steps.find((s) => s.plan_issue)?.plan_issue;
  const own = steps.find((s) => s.shape?.named_issue && s.issue)?.issue;
  const link = (issue, text, what) => (skip && issue.url?.toLowerCase() === skip.toLowerCase() ? null
    : externalLink(issue.url, text, `${text}: ${what}`, { class: "btn small" }));
  if (!own && record && planText.isWorkItem(record)) {
    return [link(record, `Work item ${record.number}`, "the plan's work item, in Azure Boards")];
  }
  if (!own) return record ? [link(record, `Issue #${record.number}`, "the plan's issue, on GitHub")] : [];
  return [
    link(own, `Issue #${own.number}`, "the issue this plan is for, on GitHub"),
    record && record.number !== own.number
      ? link(record, `Plan record #${record.number}`, "the issue where the boss keeps the plan's record, on GitHub")
      : null,
  ];
}

/** Whether `r`, one of a project's repositories, is the repository `slug` on `host`: one that
 * names no host is that of its slug on any (#4183). Azure Repos has several hosts, and only its
 * slugs have three parts, so there the slug says it all. */
function projectRepoIs(r, slug, host) {
  const own = (r.slug ?? r.repo).toLowerCase();
  if (own !== slug.toLowerCase()) return false;
  if (r.repo.toLowerCase() === own || own.split("/").length > 2) return true;
  return !!host && host.toLowerCase() === r.host?.toLowerCase();
}

/** A project plan's pull requests (#1158), grouped by repository in the order the project's
 * changes land (repositories it doesn't list last): each one's step, how it stands, its pull
 * request and, while it waits, its turn. The same owner/repo on two hosts is two repositories,
 * each shown with its host (#4183). Null for a plan outside a project. */
function planPullGroups(steps) {
  const pulls = steps.filter((s) => s.pull_request && s.shape?.project && s.shape?.repo);
  if (!pulls.length) return null;
  const name = pulls[0].shape.project;
  const order = (state.projects ?? []).find((p) => p.name === name)?.repos ?? [];
  const groups = new Map();
  for (const s of pulls) {
    const { repo: slug, repo_host: host } = s.shape;
    const key = `${slug.split("/").length > 2 ? "" : host ?? ""}/${slug}`.toLowerCase();
    if (!groups.has(key)) groups.set(key, { slug, host, steps: [] });
    groups.get(key).steps.push(s);
  }
  const rank = ({ slug, host }) => {
    const i = order.findIndex((r) => projectRepoIs(r, slug, host));
    return i < 0 ? order.length : i;
  };
  const repos = [...groups.values()].sort((a, b) => rank(a) - rank(b));
  const alike = ({ slug }) => repos.filter((g) => g.slug.toLowerCase() === slug.toLowerCase()).length > 1;
  return el("div", { class: "plan-pulls" },
    el("p", { class: "task-meta", text: `Project ${name}: its pull requests by repository, in the order they merge` }),
    el("ol", { class: "plan-pull-repos" }, ...repos.map((repo) => el("li", {},
      el("span", { class: "mono", text: repo.host && alike(repo) ? `${repo.host}/${repo.slug}` : repo.slug }),
      el("ul", { class: "plan-pull-steps" }, ...repo.steps.map((s) => el("li", {},
        el("a", { href: `#task-${s.id}`, onclick: (e) => { e.preventDefault(); showStep(s.id); } }, `Step ${s.step}`),
        ` · ${taskStatusText(s)}`,
        s.pull ? " · " : null,
        s.pull ? externalLink(s.pull.url, `#${s.pull.number}`, `Its pull request, #${s.pull.number}, on GitHub`) : null,
        s.status === "running" && s.progress?.merge_queue ? ` · ${s.progress.merge_queue}` : null)))))));
}

/** Plans whose overlap Details are open: the cards are drawn again on each change. */
const openOverlaps = new Set();

/** The step doing the work, even inside a collapsed family (#4176). */
function planWaitLine(w) {
  const { work } = w;
  const needs = w.blocked || work?.stuck;
  const parts = [
    el("span", { class: `badge ${needs ? "warn" : "neutral"}`, text: needs ? "Waits for you" : "Waiting" }),
    ...wholeWords(`${w.text}.`),
  ];
  if (!work) return parts;
  const step = el("a", {
    href: `#task-${work.task}`,
    onclick: (e) => { e.preventDefault(); showStep(work.task); },
  }, ...wholeWords(`Plan ${work.plan}'s ${work.step} step`));
  return [
    ...parts, " ", step,
    work.pull != null ? ` (#${work.pull})` : null,
    work.resumes_plan != null ? ` (it resumed plan ${work.resumes_plan})` : null,
    ...peerTargetParts(work.peer, work.running ? " runs on " : " on ", ": "),
    ...pullProgressParts(stepStatusLine(work.status, null)),
    work.stuck && work.why !== work.status ? ` · ${work.why}` : null,
  ];
}

/** What a running plan's `wait:` lines still hold it for (#1094), with Start without waiting;
 * a wait for an overlap with Not a real overlap, which stops that wait alone, and under it the
 * sentences that made it (#2346); why a wait for an overlap ended before the plan it was for did
 * (#4172); and one short line on the running plans and open pull
 * requests that change the same files (#1171, #2739), whose View shared files lists each with its
 * files and Run after it when the plan can wait for it. Each button shows only while the boss says
 * it changes something (planActions, #5226). */
function planWaitParts(planId, steps) {
  const actions = planActions(steps);
  const paused = steps.find((s) => s.paused?.waits || s.paused?.overlaps)?.paused ?? {};
  const waits = paused.waits ?? [];
  const overlaps = paused.overlaps ?? [];
  // An urgent plan's first line offers it already (planUrgentWaitLine).
  const offered = planUrgentOverlapWaits(steps).length > 0;
  const parts = waits.flatMap((w, i) => [el("p", { class: "task-meta plan-waits" },
    ...planWaitLine(w),
    // A wait for an overlap names the files that make the plan wait; one of its own `wait:`
    // lines names none.
    w.files?.length && actions.has("not_overlap") ? waitButton(planId, w.wait, {
      label: "Not a real overlap", busy: "Clearing…", notOverlap: true,
      title: `Stop waiting for ${w.wait} alone: the two don't really change the same files`,
    }) : null,
    i === waits.length - 1 && !offered && actions.has("start_without_waiting") ? startWithoutWaitingButton(planId) : null),
  waitGuesses(planId, w)].filter(Boolean));
  parts.push(...planWaitsOver(steps));
  if (overlaps.length) parts.push(planOverlaps(planId, overlaps, actions));
  return parts;
}

/** Why a plan's waits for overlaps ended before the plans they were for did (#4172), a line each:
 * its card keeps them once the plan has ended. */
function planWaitsOver(steps) {
  const over = (steps.find((s) => s.plan_run?.waits)?.plan_run.waits ?? []).filter((w) => w.why);
  return over.map((w) => el("p", { class: "task-meta plan-waits" },
    el("span", { class: "badge neutral", text: "Wait over" }), `${w.text}.`));
}

/** The button that has plan `planId` stop every wait and start its steps now. */
function startWithoutWaitingButton(planId) {
  return waitButton(planId, null, {
    label: "Start without waiting", busy: "Starting…", icon: "run",
    title: "Start the plan's steps now, without waiting for what it waits for",
  });
}

/** What an urgent plan waits for because its work overlaps (#2577): the waits for an overlap
 * that the plan conventions (`wait: overlapping`) added when it started, which its priority
 * doesn't skip. None for a plan of another priority. */
function planUrgentOverlapWaits(steps) {
  if (typeof planPriorityOf !== "function" || planPriorityOf(steps) !== "urgent") return [];
  const waits = steps.find((s) => s.paused?.waits)?.paused.waits ?? [];
  return waits.filter((w) => w.files?.length);
}

/** An urgent plan's first line while it waits for overlapping work (#2577): what it waits
 * for, that the plan conventions added the wait when it started, with Start without waiting.
 * Null when it waits for no overlap, isn't urgent, or can't start without waiting now. */
function planUrgentWaitLine(planId, steps) {
  const waits = planUrgentOverlapWaits(steps);
  if (!waits.length || !planActions(steps).has("start_without_waiting")) return null;
  const names = waits.map((w) => w.wait);
  return el("p", { class: "task-meta plan-waits plan-urgent-wait" },
    el("span", { class: "badge danger", text: "Urgent, waiting" }),
    `This urgent plan waits for ${namesAnd(names)}, which change${names.length === 1 ? "s" : ""} the same files: `
      + "the plan conventions add this wait when a plan starts (wait: overlapping), whatever its "
      + "priority. Start without waiting runs it now, and their pull requests may conflict.",
    startWithoutWaitingButton(planId));
}

/** What made plan `planId` wait for `w`, a wait for an overlap (#2346), as a list under it:
 * each step whose sentence says it changes the files that make the plan wait, this plan's or
 * that of the plan it waits for (`plan`), with that sentence. Null for a wait without one: a
 * `wait:` line, or files that both sides' commits or pull requests change. */
function waitGuesses(planId, w) {
  const guesses = w.guesses ?? [];
  if (!guesses.length) return null;
  return el("ul", { class: "plan-wait-guesses", "aria-label": `What made plan ${planId} wait for ${w.wait}` },
    ...guesses.map((g) => el("li", {},
      ...wholeWords(`${g.plan == null ? "Step" : `Plan ${g.plan}'s step`} ${g.step} says “${g.sentence}”`))));
}

/** Who else changes a file: `plan 284, #1167`, `plan 241` or `#1090`. */
function overlapWho(o) {
  if (o.plan == null) return `#${o.pull}`;
  return o.pull == null ? `plan ${o.plan}` : `plan ${o.plan}, #${o.pull}`;
}

/** `names` in a sentence: "a", "a and b", "a, b and c". */
function namesAnd(names) {
  return names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
}

/** What the line of a plan's overlaps says (#1171): while a step is left to start (`waitable`),
 * how many plans and pull requests it shares files with; then, as none can wait any more, which
 * ones its pull request may conflict with (#5226). It names no file (#2739). */
function planOverlapsText(overlaps, waitable) {
  if (!waitable) {
    const names = [...new Set(overlaps.map((o) => (o.plan == null ? `#${o.pull}` : `plan ${o.plan}`)))];
    return `Its pull request may conflict with ${namesAnd(names)}.`;
  }
  const plans = overlaps.filter((o) => o.plan != null).length;
  const pulls = overlaps.length - plans;
  const count = (n, what) => n ? `${n} ${what}${n === 1 ? "" : "s"}` : null;
  const sharers = [count(plans, "plan"), count(pulls, "pull request")].filter(Boolean).join(" and ");
  return `File overlap: ${sharers}. Non-blocking — their pull requests may conflict.`;
}

/** The overlaps of plan `planId` (#1171), whose owner can do `actions` now: one short warning line
 * (planOverlapsText); View shared files lists each plan or pull request under its own line, with
 * Run after it while this plan has a step to start and can wait for it, and the files it shares
 * as code, those both sides change for sure first. */
function planOverlaps(planId, overlaps, actions) {
  const waitable = actions.has("run_after");
  const details = el("details", { class: "plan-overlaps-details", open: openOverlaps.has(planId) || undefined },
    el("summary", { text: "View shared files", "data-focus": `plan-overlaps:${planId}` }),
    waitable && overlaps.some((o) => o.wait) ? el("p", {
      class: "muted small",
      text: "Run after it holds this plan's steps that haven't started until that plan or pull request has merged; steps already running finish.",
    }) : null,
    el("ul", { class: "plan-overlaps", "aria-label": "Plans and pull requests that change the same files" },
      ...overlaps.map((o) => el("li", { class: "task-meta" },
        el("div", { class: "plan-overlap-who" },
          `${o.message}.`,
          o.wait && waitable ? waitButton(planId, o.wait, {
            label: "Run after it", busy: "Adding…",
            title: `No step that hasn't started starts until ${o.wait} has merged`,
          }) : null),
        el("ul", { class: "plan-overlap-files", "aria-label": `Files shared with ${overlapWho(o)}` },
          ...sureFirst(o).map((file) => el("li", {}, el("code", { text: file }))))))));
  details.addEventListener("toggle", () => {
    if (details.open) openOverlaps.add(planId);
    else openOverlaps.delete(planId);
  });
  return el("div", { class: "plan-overlap" },
    el("p", { class: "task-meta" },
      el("span", { class: "badge warn", text: "Warning" }),
      planOverlapsText(overlaps, waitable)),
    details);
}

/** The files of overlap `o`, those more sides change for sure first, in their order otherwise. */
function sureFirst(o) {
  return o.files.map((file, order) => ({ file, order, sure: o.sure?.[file] ?? 0 }))
    .sort((a, b) => b.sure - a.sure || a.order - b.order)
    .map((f) => f.file);
}

/** Wait requests under way, by plan and what it is to wait for (`7:` to stop waiting,
 * `7:not-overlap:plan 5` to stop waiting for plan 5 alone; see waitKey): their button stays
 * busy and says so while the cards are drawn again. */
const waitRequests = new Map();

/** The attributes of a button drawn again while its request runs (#2670), `going` its busy
 * words or true: busy and aria-disabled, never disabled, so that it keeps the focus and
 * busyButton ignores it; none while nothing runs. */
function drawnBusy(going) {
  return going ? { "data-busy": "", "aria-disabled": "true" } : {};
}

/** The idempotency key of request `name` (#2670), for a merge-leading request whose button is
 * drawn again while it runs, so that it can't hold its own key: the same for every try until
 * one succeeds (`done`, which lets it go). */
function requestKey(name, done = false) {
  const keys = (requestKey.keys ??= new Map());
  if (done) {
    keys.delete(name);
    return null;
  }
  if (!keys.has(name)) keys.set(name, newIdempotencyKey());
  return keys.get(name);
}

/** The key in waitRequests of plan `planId`'s request to wait for `wait`, or, without one, to
 * stop waiting; with `notOverlap`, to stop waiting for `wait` alone. */
function waitKey(planId, wait, notOverlap) {
  return `${planId}:${notOverlap ? "not-overlap:" : ""}${wait ?? ""}`;
}

/** The button that has plan `planId` wait for `wait` (a `wait:` line's value), or, without
 * one, start without waiting; with `notOverlap`, it stops the plan's wait for `wait` alone, as
 * not a real overlap (#2346). */
function waitButton(planId, wait, { label, busy, title, icon: iconName = null, notOverlap = false }) {
  const key = waitKey(planId, wait, notOverlap);
  const going = waitRequests.get(key);
  return el("button", {
    type: "button", class: "btn small", "data-wait-for": key, title, "data-icon": iconName,
    "aria-label": wait ? `${going ?? label}: wait for ${wait}` : `${going ?? label}: plan ${planId}`,
    ...drawnBusy(going),
    onclick: () => setWait(planId, wait, busy, { notOverlap }),
  }, going ?? label);
}

/** Has a running plan wait for `wait` as well (Run after it), or stop waiting; with
 * `notOverlap`, stop waiting for `wait` alone, as not a real overlap, while its other waits
 * still hold it (#2346). Start now keeps focus in the Plans view rather than Tasks. */
async function setWait(planId, wait, busy, { startNow = false, notOverlap = false } = {}) {
  const key = waitKey(planId, wait, notOverlap);
  if (waitRequests.has(key)) return;
  const refocus = () => {
    if (!startNow) document.querySelector(`[data-wait-for="${CSS.escape(key)}"]`)?.focus();
  };
  waitRequests.set(key, busy);
  renderTasks();
  refocus();
  try {
    const headers = { "X-Proofkin-From": "web_ui" };
    if (startNow) headers["X-Proofkin-Action"] = "start_now";
    const result = await api(`/api/plans/${planId}/waits${notOverlap ? "/not-overlap" : ""}`, wait
      ? { method: "POST", headers, body: JSON.stringify({ wait }) }
      : { method: "DELETE", headers });
    if (result.message) toast(result.message);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    waitRequests.delete(key);
    renderTasks();
    // Unless the focus went elsewhere meanwhile; the button gone, on its card's heading (#5226).
    if (!startNow && focusGone()) {
      refocus();
      focusPlanTitle(planId);
    }
  }
}

/** Who paused a plan or a step, where from when the agent says so (`from`, in words ready to
 * show, #4359), and when, with what that means. */
function pausedLine(pause, means) {
  const from = pause.from ? `, ${pause.from}` : "";
  return el("p", { class: "task-meta plan-paused" },
    el("span", { class: "badge paused", text: "Paused" }),
    ` by ${pause.by}${from} · ${stamp(pause.at_ms)}. ${means}`);
}

/** The page a pause or resume is sent from, as its request names it (#4359): `lead` while Lead
 * shows, beside the plan cards or under the Plans view, else `tasks`, as when Tasks fills the
 * page or is the tab a phone shows. */
function pausePage() {
  if (state.mode !== "develop") return "tasks";
  const layout = typeof paneLayout === "undefined" ? null : paneLayout;
  const tasksAlone = phoneLayout() ? layout?.tab === "right" : layout?.maximized === "right";
  return tasksAlone ? "tasks" : "lead";
}

/** Pause and resume requests under way, by plan and step (`7:` for the plan itself): their
 * button stays busy and says so while the cards are drawn again. */
const pauseRequests = new Map();

/** The button that pauses or resumes plan `planId`, or its step `step` (with `merge`, holds
 * or releases the merge of its pull request, #1125): `label` is what it says, `title` what it
 * does. With `round`, what a pull request step's round in progress does: pausing stops it,
 * after asking (#1309). */
function pauseButton(planId, step, { pause, label, busy, title, stop = false, merge = false, round = null }) {
  const key = `${planId}:${step ?? ""}${merge ? ":merge" : ""}`;
  const going = pauseRequests.get(key);
  const said = going ?? label;
  // "Hold step" names its step as "Hold step review", not "Hold step step review" (#2540).
  const named = step == null ? `plan ${planId}` : said.endsWith(" step") ? step : `step ${step}`;
  return el("button", {
    type: "button", class: "btn small", "data-pause": key, title,
    "aria-label": `${said} ${named}`,
    // Pause and Hold pause it, Resume runs it (#1874); Stop keeps its own stop icon.
    "data-icon": stop ? null : pause ? "pause" : "run",
    ...drawnBusy(going),
    onclick: () => setPause(planId, step, { pause, busy, stop, merge, round }),
  }, stop ? icon(ICONS.stop) : null, said);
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
 * merge. With `keepFocus`, the focus stays where the caller's view keeps it as it is drawn again
 * (the Plans view's, #1499), rather than going to this button in Tasks. */
async function setPause(planId, step, { pause, busy, stop, merge = false, round = null, keepFocus = false }) {
  const key = `${planId}:${step ?? ""}${merge ? ":merge" : ""}`;
  if (pauseRequests.has(key)) return;
  const from = merge ? {} : { body: JSON.stringify({ page: pausePage() }) };
  if (stop && !(await confirmDialog({
    title: `Stop step ${step}?`,
    body: `Its peer stops the step now; what it did so far is dropped. The rest of the plan goes on, and the steps after it wait. Resume step starts it again, reusing the plan's finished steps.`,
    confirm: "Stop step",
    danger: true,
    irreversible: true,
  }))) return;
  if (round && !(await confirmDialog({
    title: `Pause step ${step} and stop its round?`,
    body: `Its peer stops the round in progress now (${round}): its model and checks stop, and what it changed and hasn't committed is dropped. It makes no other round and doesn't merge until you resume it; Resume step goes on with a new round.`,
    confirm: "Pause and stop round",
    danger: true,
    irreversible: true,
  }))) return;
  const refocus = () => {
    if (!keepFocus) document.querySelector(`[data-pause="${CSS.escape(key)}"]`)?.focus();
  };
  pauseRequests.set(key, busy);
  renderTasks();
  refocus();
  try {
    const action = merge ? (pause ? "hold" : "release") : pause ? "pause" : "resume";
    const path = step == null
      ? `/api/plans/${planId}/${action}`
      : `/api/plans/${planId}/steps/${encodeURIComponent(step)}/${action}`;
    const result = await api(path, { method: "POST", ...from });
    if (result.message) toast(result.message);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    pauseRequests.delete(key);
    renderTasks();
    // Unless the focus went elsewhere meanwhile; the plan's button gone, on its card's heading.
    if (!keepFocus && focusGone()) {
      refocus();
      if (step == null) focusPlanTitle(planId);
    }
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
    .map((p) => [`@${p.name}`, `@${peerShown(p.name)}${p.availability?.standby ? " (standby)" : ""}`]);
  const squads = (state.squads ?? []).map((q) => [`#${q.name}`, `#${q.name}: a member that can run it`]);
  return [...peers, ...squads].filter(([value]) => value !== now);
}

/** Move to…'s choice `[value, label]`: a peer by the name you show it by, its real name, which
 * the move sends, in its tooltip (#1890). */
function moveOption([value, label]) {
  return el("option", { value, ...peerRealName(value.startsWith("@") ? value.slice(1) : null) }, label);
}

/** The Move dialog's state: the step it moves (`task`) or a plan's or a peer's steps
 * (`group`); the `when` its move request sends while it runs (`busy`); for a running step, how
 * far it got as the boss said (`soFar`, #1600) and whether it is asking (`loading`); `asked`
 * counts what it asked, so an answer for a dialog opened since is dropped. */
const moveDialog = { task: null, opener: null, busy: false, group: null, soFar: null, loading: false, asked: 0 };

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
    "aria-label": `Move to another peer or squad: plan ${planId}'s steps`,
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
    title: `Send the ${steps.length} plan step${steps.length === 1 ? "" : "s"} on ${peerShown(p.name)} to another peer or squad; running ones stop there first`,
    "aria-label": `Move its steps to another peer or squad: ${peerShown(p.name)}'s plan steps`,
    onclick: (event) => openGroupMoveDialog({ peer: p, steps }, event.currentTarget),
  }, "Move its steps to…");
}

/** What the Move dialog says it does to a plan's or a peer's steps (#1309). */
function groupMoveIntro(group) {
  const n = group.steps.length;
  const steps = `${n} step${n === 1 ? "" : "s"}`;
  const running = group.steps.filter(stepStarted).length;
  const whose = group.peer
    ? `the ${steps} of plans running here on ${peerShown(group.peer.name)}`
    : `the ${steps} of plan ${group.plan} that haven't ended`;
  const stop = running
    ? ` ${running} running stop${running === 1 ? "s" : ""} first, dropping what ${running === 1 ? "it hasn't" : "they haven't"} committed; a pull request step takes its open pull request over there, keeping a review or CI-fix round's uncommitted changes.`
    : "";
  return `Send ${whose} to another peer or squad. Each keeps its folder.${stop} Steps that can't move stay where they are, and Proofkin says why.`;
}

/** Opens the Move dialog for a plan's steps (`{ plan, steps }`) or a peer's
 * (`{ peer, steps }`), #1309. */
function openGroupMoveDialog(group, opener) {
  prepareDialog("#move-dialog");
  Object.assign(moveDialog, { task: null, group, opener, busy: false, soFar: null, loading: false, asked: moveDialog.asked + 1 });
  $("#move-h").textContent = group.peer ? `Move ${peerShown(group.peer.name)}'s steps` : `Move plan ${group.plan}'s steps`;
  $("#move-intro").textContent = groupMoveIntro(group);
  const peers = state.peers.filter((p) => p.capabilities.length && p.name !== group.peer?.name)
    .map((p) => [`@${p.name}`, `@${peerShown(p.name)}${p.availability?.standby ? " (standby)" : ""}`]);
  const squads = (state.squads ?? []).map((q) => [`#${q.name}`, `#${q.name}: a member that can run each`]);
  const choices = [...peers, ...squads];
  const select = $("#move-to");
  select.replaceChildren(...(choices.length
    ? choices.map(moveOption)
    : [el("option", { value: "" }, "No other peer or squad is connected")]));
  $("#move-why").value = "";
  $("#move-error").textContent = "";
  renderMoveSoFar();
  renderMoveSubmit();
  $("#move-dialog").showModal();
  select.focus();
}

/** The button that opens the Move dialog for plan step `t` (`chip`: the one beside its chip
 * in the plan's graph), named with what it says first ("Move…", "Move to…"). */
function moveStepButton(t, chip = false) {
  const started = stepStarted(t);
  return el("button", {
    type: "button", class: `btn small${chip ? " chip-move" : ""}`,
    "data-move": `${chip ? "chip:" : ""}${t.plan}:${t.step}`,
    title: started
      ? `Stop this step on ${peerShown(stepPeer(t))} and run it on another peer or squad`
      : "Send this step, which hasn't started, to another peer or squad",
    "aria-label": `Move to another peer or squad: step ${t.step}`,
    onclick: (event) => openMoveDialog(t, event.currentTarget),
  }, chip ? "Move…" : "Move to…");
}

/** How long a running step's model must have been silent for its card to offer Restart attempt
 * (#4360). */
const RESTART_ATTEMPT_SILENT_SECS = 10 * 60;

/** What was asked of Restart attempt, by step (`7:build`): `at`, when, and `busy` while its
 * request runs, else the refusal (`error`) if it was refused. Kept here, as the cards are drawn
 * again meanwhile. */
function restartAsks() {
  restartAsks.byStep ??= new Map();
  return restartAsks.byStep;
}

/** When the silence plan step `t`'s peer last reported began, in ms, or null if it reports none.
 * It counts back from when that report was first seen: counted from now, the silence of a peer
 * that stopped reporting would begin later each time its card is drawn. */
function stepSilentSince(t) {
  stepSilentSince.byStep ??= new Map();
  const key = `${t.plan}:${t.step}`;
  const { attempt, activity } = t.progress ?? {};
  if (typeof activity?.silent_secs !== "number") {
    stepSilentSince.byStep.delete(key);
    return null;
  }
  const report = JSON.stringify([attempt, activity]);
  let seen = stepSilentSince.byStep.get(key);
  if (seen?.report !== report) {
    seen = { report, since: Date.now() - activity.silent_secs * 1000 };
    stepSilentSince.byStep.set(key, seen);
  }
  return seen.since;
}

/** Since when running plan step `t` has been silent for long enough to restart its attempt, in
 * ms; null when it hasn't. Only its peer's `silent_secs` says so: a long `idle_secs` alone may
 * be a tool call at work. */
function restartSilentSince(t) {
  const since = stepSilentSince(t);
  if (since === null || t.progress.activity.silent_secs < RESTART_ATTEMPT_SILENT_SECS) return null;
  if (!stepMovable(t) || !stepStarted(t) || shownStatus(t) !== "running" || t.target.startsWith("#")) return null;
  return since;
}

/** Whether plan step `t`'s card offers Restart attempt. A silence that began before a restart
 * the boss accepted is the stopped attempt's: it isn't offered again for that one. */
function restartOffered(t) {
  const since = restartSilentSince(t);
  if (since === null) return false;
  const ask = restartAsks().get(`${t.plan}:${t.step}`);
  return !ask || ask.busy || Boolean(ask.error) || since > ask.at;
}

/** Restart attempt on running plan step `t`'s card, with the refusal of the last one asked for
 * in this silence; none while its model isn't silent for long. */
function restartAttemptNodes(t) {
  if (!restartOffered(t)) return [];
  const key = `${t.plan}:${t.step}`;
  const ask = restartAsks().get(key);
  const said = ask?.busy ? "Restarting…" : "Restart attempt";
  const refused = ask?.error && restartSilentSince(t) <= ask.at ? ask.error : null;
  return [
    el("button", {
      type: "button", class: "btn small", "data-icon": "refresh", "data-move": `restart:${key}`,
      title: `This attempt has been silent for a while: stop it on ${peerShown(stepPeer(t))} and start it over there`,
      "aria-label": `${said}: step ${t.step}`,
      ...drawnBusy(ask?.busy),
      onclick: () => restartAttempt(t),
    }, said),
    refused ? el("p", { class: "form-error", role: "alert", text: refused }) : null,
  ];
}

/** Stops running plan step `t`'s silent attempt and starts it over on the same peer (#4360),
 * after asking: a move to the peer it runs on. Nothing is sent if, once confirmed, the step has
 * ended, moved or is active again. A refusal shows on its card in the server's words, or in a
 * toast when the card no longer offers it. */
async function restartAttempt(t) {
  const key = `${t.plan}:${t.step}`;
  const asks = restartAsks();
  if (asks.get(key)?.busy) return;
  const peer = peerShown(stepPeer(t));
  if (!(await confirmDialog({
    title: `Restart the attempt of step ${t.step}?`,
    body: t.pull_request
      ? `${peer} stops the step's round in progress now, and the step goes on there. A review or CI-fix round goes on from what it changed and hasn't committed; a conflict round's changes are dropped. Pull request #${t.pull.number} stays open.`
      : `${peer} stops the attempt now, dropping what it hasn't committed. The step starts over on ${peer}, in the same folder. The plan's other steps go on.`,
    confirm: "Restart attempt",
    danger: true,
    irreversible: true,
    focusFallback: () => document.querySelector(`[data-move="${CSS.escape(`restart:${key}`)}"]`)
      ?? document.getElementById(`task-${t.id}`),
  }))) return;
  const current = () => state.tasks.find((s) => s.id === t.id);
  const step = current();
  if (asks.get(key)?.busy) return;
  if (!step || stepPeer(step) !== stepPeer(t) || !restartOffered(step)) {
    toast(`Step ${t.step} ended, moved or is active again, so its attempt wasn't restarted.`);
    return;
  }
  const at = Date.now();
  asks.set(key, { at, busy: true });
  renderTasks();
  let error = null;
  try {
    const result = await api(`/api/plans/${t.plan}/steps/${encodeURIComponent(t.step)}/move`, {
      method: "POST", body: JSON.stringify({ to: stepGoesTo(step), when: "now" }),
    });
    if (result.message) toast(result.message);
  } catch (err) {
    error = err.message;
  }
  asks.set(key, { at, error });
  const after = current();
  if (error && !(after && restartOffered(after))) toast(error, "error");
  renderTasks();
}

/** The id of the card whose Restart attempt in `list` has the focus, if one has. */
function restartFocused(list) {
  const active = document.activeElement;
  if (!active?.getAttribute?.("data-move")?.startsWith("restart:") || !list.contains(active)) return null;
  return active.closest("[data-task]")?.getAttribute("id") ?? null;
}

/** Restart attempt goes as its step is active again or ends: the focus it had goes to its card
 * `id`, or, that hidden or gone, to the heading of Tasks. */
function restartRefocus(id) {
  if (!id || !focusGone()) return;
  document.getElementById(id)?.focus({ preventScroll: true });
  if (focusGone()) $("#tasks-h").focus({ preventScroll: true });
}

/** Whether nothing on the page has the focus: what had it went, or was drawn again. */
function focusGone() {
  return focusLost() || !document.activeElement.isConnected;
}

/** Gives the focus, if nothing has it, to the heading of plan `planId`'s card in Tasks. */
function focusPlanTitle(planId) {
  if (focusGone()) document.querySelector(`[data-focus="plan-title:${planId}"]`)?.focus({ preventScroll: true });
}

/** The control of a plan's own card in `list` that has the focus (not one of a step's card in it),
 * as { plan, like }, `like` a selector of the same one drawn again; null when none has it. */
function planActionFocused(list) {
  const active = document.activeElement;
  const card = active && list.contains(active) ? active.closest("[data-plan]") : null;
  if (!card || active === card || active.closest("[data-task]")) return null;
  const like = reconcileFocusSelector(active, card);
  return like ? { plan: card.getAttribute("data-plan"), like } : null;
}

/** An action goes from its plan's card once it can't change anything (#5226): the focus it had,
 * `was` (see planActionFocused), goes to the card's heading; one that is still there has it again,
 * also where its card moved to another group. Never takes the focus from anything else. */
function planCardRefocus(was) {
  if (!was || !focusGone()) return;
  const same = document.getElementById(`plan-${was.plan}`)?.querySelector(was.like);
  if (same) same.focus({ preventScroll: true });
  else focusPlanTitle(was.plan);
}

/** Whether the Move dialog's step runs on its peer: as the boss says how far it got (#1600),
 * else as its card says (#1309). */
function moveRunning() {
  const { task: t, soFar } = moveDialog;
  if (!t) return false;
  return soFar ? Boolean(soFar.running) : stepStarted(t);
}

/** Whether the Move dialog offers to move its running step once the attempt its model is on, or
 * a pull request step's round in progress, ends (#1600): as the boss says, or, while the dialog
 * asks it, as the step's card suggests. A step's last attempt ends the step, so it only moves
 * now. */
function moveWaitOffered() {
  const { task: t, soFar, loading } = moveDialog;
  if (!moveRunning()) return false;
  if (soFar) return Boolean(soFar.when?.includes("attempt_end"));
  return loading && (t.pull_request ? pullRoundRunning(t) : moveAttemptsLeft(t));
}

/** Whether running plan step `t`'s card says another attempt may follow the one its model is on
 * (#1600): most steps make one. */
function moveAttemptsLeft(t) {
  const attempt = t.progress?.attempt ?? 1;
  return attempt < (t.progress?.attempts ?? t.card?.attempts ?? 1);
}

/** The Move dialog's button that moves running plan step `t` once what it is in the middle of
 * ends (#1600): a pull request step's round, or the attempt its model is on. */
function moveWaitLabel(t) {
  return t.pull_request ? "Move when this round ends" : "Move when this attempt ends";
}

/** The Move dialog's buttons: for a running step in an attempt or a round, Move when this
 * attempt (or round) ends, the primary one, with Move now beside it (#1600); else one that
 * moves now. While the dialog asks how far the step got, or a move request runs, both are
 * aria-disabled, never disabled, so that the focus stays (#2670), and the one pressed says
 * "Moving…". With nowhere to move it they stay enabled: pressed, they say why. */
function renderMoveSubmit() {
  const { task: t, group, busy, loading } = moveDialog;
  const wait = moveWaitOffered();
  const held = Boolean(busy) || loading;
  const now = $("#move-now");
  const submit = $("#move-submit");
  now.hidden = !wait;
  for (const button of [now, submit]) {
    if (held) button.setAttribute("aria-disabled", "true");
    else button.removeAttribute("aria-disabled");
  }
  now.textContent = wait && busy === "now" ? "Moving…" : "Move now";
  submit.textContent = busy && !(wait && busy === "now") ? "Moving…"
    : group ? "Move steps" : wait ? moveWaitLabel(t) : moveRunning() ? "Move now" : "Move step";
}

/** What the Move dialog says it does to plan step `t` (`running`: it runs on its peer): a
 * running one stops on its peer to move (#1309), now or once its attempt or round ends (#1600),
 * and a pull request step takes its pull request over where it goes, a review or CI-fix round
 * in progress going on there. */
function moveIntro(t, running = stepStarted(t)) {
  if (!running) {
    return "Send a step that hasn't started to another peer or squad. It keeps its folder; the pull request steps that open its branch go with it.";
  }
  const peer = peerShown(stepPeer(t));
  if (t.pull_request) {
    return `Send this step, which follows pull request #${t.pull.number} on ${peer}, to another peer or squad, which takes the pull request over. `
      + "A review or CI-fix round in progress goes on there from what it changed and hasn't committed; a conflict round's changes are dropped.";
  }
  return `Send this step, which runs on ${peer}, to another peer or squad. ${peer} stops it, and it starts over there, in the same folder.`;
}

/** What moving running plan step `t` now drops, as far as the boss says it got (`so`, #1600):
 * a step's attempt and what it hasn't committed; a pull request step's round, whose changes go
 * with it unless it is a conflict round. */
function moveNowWords(t, so) {
  const peer = peerShown(so.peer || stepPeer(t));
  const count = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
  const check = so.check ? ` and its check ${so.check}` : "";
  if (!t.pull_request) {
    const attempt = so.attempt == null ? "its attempt"
      : so.attempts == null ? `attempt ${so.attempt}` : `attempt ${so.attempt} of ${so.attempts}`;
    const lost = so.edits === 0 ? `${attempt}, which has made no edits yet`
      : so.edits ? `what ${attempt} hasn't committed: ${count(so.edits, "edit")} to ${count(so.files ?? 0, "file")}`
        : `what ${attempt} hasn't committed`;
    // Its last attempt ends the step, so it can't wait for it (#1600).
    const last = so.when?.includes("attempt_end") ? "" : " It can only move now: this attempt, its last, ends the step.";
    return `${peer} stops it${check} now, dropping ${lost}. It starts over where you move it.${last}`;
  }
  const pull = `pull request #${t.pull?.number}`;
  if (!so.when?.includes("attempt_end")) {
    return `No round runs, so nothing is dropped: where you move it, ${pull} is taken over and goes on with its next round.`;
  }
  if (!so.round) {
    return `${peer} stops its round in progress${check} now. A review or CI-fix round goes on where you move it from what it changed and hasn't committed; a conflict round's changes are dropped.`;
  }
  if (/^(review round|CI fix) /.test(so.round)) {
    return `${peer} stops ${so.round}${check} now. What it changed and hasn't committed goes with the step: where you move it, the round goes on from those changes and runs its checks again.`;
  }
  return `${peer} stops ${so.round}${check} now, dropping what it changed and hasn't committed. Where you move it, ${pull} is taken over and goes on with its next round.`;
}

/** What moving running plan step `t` once its attempt or round ends does (#1600), as far as the
 * boss says it got (`so`). */
function moveWaitWords(t, so) {
  const peer = peerShown(so.peer || stepPeer(t));
  if (t.pull_request) {
    return `${peer} finishes ${so.round ?? "its round in progress"} first, and the step moves before its next round, with nothing dropped.`;
  }
  const attempt = so.attempt == null ? "its attempt"
    : so.attempts == null ? `attempt ${so.attempt}` : `attempt ${so.attempt} of ${so.attempts}`;
  return `${peer} finishes ${attempt} first, and the step moves as its next attempt begins. It doesn't move if that attempt ends the step.`;
}

/** What the Move dialog says of its running step `t` from how far the boss says it got (`so`,
 * GET /api/plans/ID/steps/STEP/move, #1600): its attempt or round so far, a move asked for once
 * that ends, and what each button does; [term, words, the id its button names] each. */
function moveFacts(t, so) {
  const peer = peerShown(so.peer || stepPeer(t));
  const wait = so.when?.includes("attempt_end");
  const facts = [["How far it got", so.progress ?? (t.pull_request ? `No round runs on ${peer} now.` : `It runs on ${peer}.`), null]];
  if (so.moving_to) {
    const ends = t.pull_request ? "this round ends" : "this attempt ends";
    facts.push(["Moving already", `It moves to ${so.moving_to} when ${ends}, as asked. A new move takes its place.`, null]);
  }
  facts.push(["Move now", moveNowWords(t, so), wait ? "move-now-does" : "move-submit-does"]);
  if (wait) facts.push([moveWaitLabel(t), moveWaitWords(t, so), "move-submit-does"]);
  return facts;
}

/** Shows in the Move dialog how far its running step got and what each way of moving it does
 * (#1600), and that it asks while it does; nothing for a step that hasn't started, or for a
 * plan's or a peer's steps. */
function renderMoveSoFar() {
  const box = $("#move-so-far");
  const { task: t, soFar, loading } = moveDialog;
  const facts = !moveRunning() ? []
    : soFar ? moveFacts(t, soFar)
      : loading ? [["How far it got", "Loading…", null]] : [];
  box.hidden = !facts.length;
  box.replaceChildren(...facts.flatMap(([term, words, id]) => [el("dt", { text: term }), el("dd", { id, text: words })]));
}

/** Asks the boss how far running plan step `t` got, for the Move dialog to say what moving it
 * now drops and to offer moving it once its attempt or round ends (#1600). A refusal shows in
 * the dialog in the server's words, and the step can still move now; an answer for a dialog
 * opened or closed since is dropped. */
async function loadMoveSoFar(t) {
  const asked = moveDialog.asked;
  let soFar = null;
  let error = "";
  try {
    soFar = await api(`/api/plans/${t.plan}/steps/${encodeURIComponent(t.step)}/move`);
  } catch (err) {
    error = err.message;
  }
  if (moveDialog.asked !== asked) return;
  Object.assign(moveDialog, { soFar, loading: false });
  if (error) $("#move-error").textContent = error;
  if (soFar && !soFar.running) $("#move-intro").textContent = moveIntro(t, false);
  renderMoveSoFar();
  renderMoveSubmit();
}

function openMoveDialog(t, opener) {
  prepareDialog("#move-dialog");
  const started = stepStarted(t);
  Object.assign(moveDialog, { task: t, group: null, opener, busy: false, soFar: null, loading: started, asked: moveDialog.asked + 1 });
  $("#move-h").textContent = `Move step ${t.step} of plan ${t.plan}`;
  $("#move-intro").textContent = moveIntro(t);
  const choices = moveChoices(t);
  const select = $("#move-to");
  select.replaceChildren(...(choices.length
    ? choices.map(moveOption)
    : [el("option", { value: "" }, "No other peer or squad is connected")]));
  $("#move-why").value = "";
  $("#move-error").textContent = "";
  renderMoveSoFar();
  renderMoveSubmit();
  $("#move-dialog").showModal();
  select.focus();
  if (started) loadMoveSoFar(t);
}

/** Sends the Move dialog's move: a running step's once its attempt or round ends when the
 * dialog offers it (#1600), unless `now` (Move now); else now. */
async function submitMove(e, now = false) {
  e.preventDefault();
  const { task: t, group } = moveDialog;
  const to = $("#move-to").value;
  if ((!t && !group) || moveDialog.busy || moveDialog.loading) return;
  if (!to) {
    // Incomplete: the button stays enabled and says why it can't move it (#2670).
    $("#move-error").textContent = "No other peer or squad is connected to move it to.";
    $("#move-to").focus();
    return;
  }
  const why = $("#move-why").value.trim();
  const wait = !now && moveWaitOffered();
  // One step, or a plan's or a peer's steps (#1309).
  const route = group?.peer ? `/api/peers/${encodeURIComponent(group.peer.id)}/steps/move`
    : group ? `/api/plans/${group.plan}/move`
    : `/api/plans/${t.plan}/steps/${encodeURIComponent(t.step)}/move`;
  moveDialog.busy = wait ? "attempt_end" : "now";
  $("#move-error").textContent = "";
  renderMoveSubmit();
  try {
    const body = { to, ...(why ? { why } : {}), ...(wait ? { when: "attempt_end" } : {}) };
    const result = await api(route, { method: "POST", body: JSON.stringify(body) });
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
  $("#move-form").addEventListener("submit", (event) => submitMove(event));
  $("#move-now").addEventListener("click", (event) => submitMove(event, true));
  $("#move-cancel").addEventListener("click", () => $("#move-dialog").close());
  $("#move-to").addEventListener("change", renderMoveSubmit);
  // Back to the button that opened it, or the same button drawn again since; an answer still
  // to come for it is dropped.
  $("#move-dialog").addEventListener("close", () => {
    moveDialog.asked += 1;
    const opener = moveDialog.opener;
    const key = opener?.getAttribute("data-move") ?? "";
    const back = opener?.isConnected ? opener : document.querySelector(`[data-move="${CSS.escape(key)}"]`);
    back?.focus({ preventScroll: true });
    // A plan's Move to… went while the dialog was open (#5226).
    const plan = /^plan:(\d+)$/.exec(key)?.[1];
    if (!back && plan) focusPlanTitle(plan);
  });
}

/** Draws Tasks, and what follows its tasks elsewhere on the page, keeping the reader's place
 * (keepTasksPlace). With `rows` (a live update of some tasks, #3184), only the cards of the items
 * whose tasks changed are made again, and those of the tasks `ids`, which the caller says did:
 * the others stay the same elements. Without it, anything a card shows may have changed: every
 * card is looked at anew, and only those that say something else are replaced (taskCardKept). */
function renderTasks(options = {}) {
  return keepTasksPlace(() => drawTasks(options));
}

/** renderTasks with `rows`, for a draw put off while a menu is open: one put off whole has said
 * so to taskCards already. */
function renderTaskRows() {
  renderTasks({ rows: true });
}

function drawTasks(options) {
  const rows = options?.rows === true;
  if (!rows) {
    taskCards().epoch += 1;
    // A task changed in place (its retry cancelled, say) may change group too (ui/task-groups.js).
    if (typeof taskGroupItems === "function") taskGroupItems.made = null;
  } else if (options.ids?.length) {
    const ids = new Set(options.ids);
    for (const card of taskCards().byKey.values()) if (card.steps.some((s) => ids.has(s.id))) card.epoch = null;
  }
  const opened = openTaskDetails();
  if (opened.size) {
    const kept = new Set(state.tasks.map((t) => t.id));
    for (const id of opened.keys()) if (!kept.has(id)) opened.delete(id);
  }
  // An open Priority menu on a plan's card stays put: the list is drawn again once it closes.
  if (typeof deferWhileMenuOpen === "function" && deferWhileMenuOpen([$("#task-list")], renderTaskRows)) return;
  // The Merging card in Settings says which pull requests wait and which are held (#1198).
  if (typeof renderMergeCard === "function") renderMergeCard();
  // The counts show on the pane's head and rail too: changed in place, the list hidden or not.
  $("#task-count").textContent = state.tasks.length;
  if (typeof layoutCounts === "function") layoutCounts();
  // What waits on you, pinned above Tasks (ui/app/27-needs-you.js).
  if (typeof renderNeedsYou === "function") renderNeedsYou();
  drawTaskList();
  // Each peer's load badge says its counts in place (#2332).
  for (const p of state.peers) {
    const badge = document.getElementById(`peer-load-${p.id}`);
    const fresh = badge && loadBadge(p);
    if (fresh) sayInPlace(badge, fresh);
  }
  renderSquads();
  // A lead session's plan chips show their plan's status (ui/develop.js).
  if (typeof renderDevelopMade === "function") renderDevelopMade();
  // A plan's graph, open, shows its steps as they run.
  if ($("#graph-dialog")?.open && graphShown?.plan != null) drawGraphDialog();
  // A step's activity log, open, follows it (#2783).
  if ($("#activity-dialog")?.open) drawActivityDialog();
  renderPlansDialog();
}

/** The Tasks list: each plan's card and each task's, through its groups, filters and find, with
 * what is picked to clear. Drawn while it shows, else once it shows again (#2332). A card whose
 * item didn't change since it was made, nor anything else (taskCards' epoch), is kept: the list
 * keeps its elements, its focus and its scroll (#3184). */
function drawTaskList() {
  return keepTasksPlace(drawTaskListNow);
}

function drawTaskListNow() {
  const list = $("#task-list");
  // A find with no match among the cards drawn folds Tasks to its heading: drawn, with every
  // card the find reads, it shows the matches drawn only now (#3184).
  const shows = (node) => {
    if (paneShows(node)) return true;
    const fold = node.closest?.(".pane-find-folded");
    return Boolean(fold) && paneShows(fold);
  };
  if (deferWhileHidden(list, drawTaskList, shows)) return;
  // A group's toggle keeps the focus when the list is drawn again, as a card's checkbox does.
  const focusedPick = taskClearFocused(list);
  const focusedGroup = typeof taskGroupsFocused === "function" ? taskGroupsFocused(list) : null;
  const focusedRestart = restartFocused(list);
  const focusedAction = planActionFocused(list);
  if (!state.tasks.length) {
    list.replaceChildren(el("li", { class: "empty" }, "No tasks yet. Choose ", el("strong", { text: "Run task" }),
      " below to run a prompt on this agent or a peer."));
  }
  // A plan's steps together, and the runs that resume it inside its card, where the family's
  // newest step is (ui/plan-family.js).
  const plans = planFamilies(state.tasks, state.runLinks ?? []);
  // Each card carries what the pane's find bar (ui/pane-find.js) reads of it, and its checkbox
  // to clear it once finished (ui/task-clear.js).
  const clearable = new Map(taskClearItems(state.tasks).map((i) => [i.key, i]));
  // What was picked and is no longer finished, or gone, is no longer picked.
  for (const key of [...taskClearPicked]) if (!clearable.has(key)) taskClearPicked.delete(key);
  const found = (node, record) => (typeof paneFindTag === "function" ? paneFindTag(node, record()) : node);
  const card = (key, steps, links, make) => {
    const node = taskCardKept(key, steps, links, make);
    taskClearMarkCard(node, clearable.get(key));
    planLinesAsk();
    return node;
  };
  const taskCard = (t) => card(`task:${t.id}`, [t], "", () => found(taskNode(t), () => paneFindTaskRecord(t)));
  const planCard = (root, steps = planFamilyMembers(plans, root).flatMap((id) => plans.get(id).steps)) => card(
    `plan:${root}`, steps, taskCardLinks(plans, root),
    () => found(planNode(root, plans.get(root).steps, plans), () => paneFindPlanRecord(plans, root)));
  // By status, through the section's filters, sort and the find (ui/task-groups.js).
  const grouped = typeof taskGroupsDraw === "function"
    ? taskGroupsDraw(list, state.tasks, state.runLinks ?? [], (item) => (item.kind === "task" ? taskCard(item.task) : planCard(item.id, item.steps)), focusedGroup)
    : null;
  if (!grouped && state.tasks.length) {
    // Newest first.
    const items = [];
    const shown = new Set();
    for (const t of [...state.tasks].reverse()) {
      if (t.plan == null) items.push({ key: `task:${t.id}`, task: t });
      else {
        const root = plans.get(t.plan).root;
        if (shown.has(root)) continue;
        shown.add(root);
        items.push({ key: `plan:${root}`, root });
      }
    }
    const cardOf = (item) => (item.task ? taskCard(item.task) : planCard(item.root));
    reconcileList(list, items, { key: (item) => item.key, create: cardOf, update: (_, item) => cardOf(item) });
  }
  taskCardsPrune(state.tasks, plans);
  planLinesPrune(plans);
  // Also when no card is drawn, as when the filters hide them all: those are watched no more.
  planLinesAsk();
  // The checkbox that had the focus has it again, its card now on the page, wherever it moved.
  taskClearRefocus(list, focusedPick);
  restartRefocus(focusedRestart);
  planCardRefocus(focusedAction);
  // Select failed and Clear finished act on the cards shown.
  renderTaskClearHead(state.tasks, grouped?.shown ?? null);
  renderTaskClearBar();
  // The find reads the cards inside the groups, drawn again without a change to the list's own
  // children (which its watch sees): it finds again, so they follow the query.
  if (typeof paneFindRefresh === "function") paneFindRefresh();
}

/** The cards Tasks made, by key (task:ID, plan:ID): { epoch, steps, links, clock, node } each, with
 * the tasks and the links to other plans each was made from, those tasks' JSON (`text`) and what
 * the card said (`says`, taskCardSays) as it was made; `epoch` changes as renderTasks draws the
 * whole list again (#3184). */
function taskCards() {
  taskCards.state ??= { epoch: 0, byKey: new Map() };
  return taskCards.state;
}

/** Card `key`'s node: the one made before while nothing else changed since, its tasks (`steps`)
 * say the same, the same objects or ones alike, and so do the clock (taskCardClock) and the
 * setting (taskCardSetting) it reads; else made by `make()` and kept. Made again from the same
 * tasks, it may say the same too: the one before then stays, as keyedRows keeps a row, with its
 * focus, its selection and what is open in it (#5173). */
function taskCardKept(key, steps, links, make) {
  const cards = taskCards();
  const was = cards.byKey.get(key);
  const clock = `${taskCardClock(steps)} ${taskCardSetting(steps)}`;
  if (was && was.epoch === cards.epoch && was.links === links && was.clock === clock && was.steps.length === steps.length
    && was.steps.every((s, i) => s === steps[i] || JSON.stringify(s) === JSON.stringify(steps[i]))) {
    was.steps = steps;
    return was.node;
  }
  const text = JSON.stringify(steps);
  const goOn = was && was.links === links && was.text === text ? taskCardGoesOn(steps) : null;
  const node = make();
  const says = taskCardSays(node);
  taskCardSaySteps(node);
  if (goOn && was.says === says && taskCardStepsSame(was.node, node)) {
    goOn(was.node);
    if (node.paneFind !== undefined) was.node.paneFind = node.paneFind;
    Object.assign(was, { epoch: cards.epoch, steps, clock });
    return was.node;
  }
  cards.byKey.set(key, { epoch: cards.epoch, steps, links, clock, node, text, says });
  return node;
}

/** What `node`, a card just made or a part of it, says and shows, as a string to compare. Left
 * out is what changes in place in a card that is kept: what the reader opened, the times the
 * page's timer counts, the message to code owners, and where its lines need room. So are a
 * plan's steps, which are drawn as they open (taskCardStepsSame). */
function taskCardSays(node) {
  if (node.nodeType === 3) return JSON.stringify(node.data);
  const classes = (node.getAttribute("class") ?? "").split(/\s+/);
  const is = (...names) => names.some((name) => classes.includes(name));
  const attrs = node.getAttributeNames()
    .filter((name) => !["class", "open"].includes(name) && !(name === "style" && is("plan-graph")))
    .map((name) => [name, node.getAttribute(name)]);
  const inPlace = is("elapsed", "progress-time", "approval-card");
  const readers = is("task-details") ? "div" : is("plan-steps") ? "ol" : is("task-prompt-box") ? "button" : null;
  const parts = inPlace ? [] : [...node.childNodes].filter((part) => !readers || part.localName !== readers);
  return `<${node.localName} ${JSON.stringify([classes.filter((name) => name !== "clamped"), attrs])}${parts.map(taskCardSays).join("")}>`;
}

/** The list of steps drawn in `details`, a plan's Steps, or null before it opens. */
function taskCardSteps(details) {
  return [...details.children].find((part) => part.localName === "ol") ?? null;
}

/** Keeps what the steps in `card`, just made, say as they are drawn: now, or as their plan's
 * Steps open. */
function taskCardSaySteps(card) {
  for (const details of card.querySelectorAll("details.plan-steps")) {
    details.saySteps = () => {
      const list = taskCardSteps(details);
      if (list) list.cardSays = taskCardSays(list);
    };
    details.saySteps();
  }
}

/** Whether card `old` shows the same plan's steps, and in the details read in it the same, as
 * `fresh`, made in its place, does. */
function taskCardStepsSame(old, fresh) {
  const made = [...fresh.querySelectorAll("details.plan-steps")];
  const steps = [...old.querySelectorAll("details.plan-steps")].every((details, i) => {
    if (made[i].hasAttribute("open") && !details.hasAttribute("open")) return false;
    const shown = taskCardSteps(details);
    if (shown && !taskCardSteps(made[i])) made[i].drawSteps();
    return (shown?.cardSays ?? null) === (taskCardSteps(made[i])?.cardSays ?? null);
  });
  if (!steps) return false;
  // They are read and drawn as they open, and show a request made from them (Ask again).
  const read = (card) => [...card.querySelectorAll(".task-details")]
    .map((details) => [...details.children].filter((part) => part.localName === "div").map(taskCardSays).join(""));
  return JSON.stringify(read(old)) === JSON.stringify(read(fresh));
}

/** Called before a card of `steps` is made again: what then has the card before it, kept after
 * all, go on getting what changes in place, which the one made took over (the details being
 * read, the message to code owners and the lines between its steps). */
function taskCardGoesOn(steps) {
  const messages = typeof approvalCards === "function" ? approvalCards() : new Map();
  const held = steps.flatMap(({ id }) => [[openTaskDetails().get(id), "draw"], [messages.get(id), "node"]])
    .filter(([entry]) => entry).map(([entry, field]) => [entry, field, entry[field]]);
  return (card) => {
    for (const [entry, field, was] of held) entry[field] = was;
    for (const graph of card.querySelectorAll(".plan-graph")) if (graph.planLines) planLinesMade(graph.planLines, graph);
  };
}

/** What of the clock a card of `steps` shows, beyond the times the page's timer changes in place:
 * the day stamp() says its times from, and, while a peer reviews or approves its pull request,
 * the minute its "reviewing, 3 min" line counts to. */
function taskCardClock(steps) {
  const counting = (list, states) => (list ?? []).some((x) => states.includes(x.state));
  const ticking = steps.some((s) => s.status === "running" && s.pull_request
    && (counting(s.progress?.peer_reviews, ["reviewing"]) || counting(s.progress?.peer_approvals, ["reviewing", "waiting_owner"])));
  return ticking ? `${stampDay()} ${Math.floor(Date.now() / 60000)}` : stampDay();
}

/** What a card of `steps` shows that its tasks don't say: the hold on every merge
 * (state.mergeFreeze), which only a pull request step that hasn't ended says; a step's place in
 * its peer's queue; the peers that refused its model; and the order the pull requests merge in
 * of each project its plans are of: a family's runs may be of several. */
function taskCardSetting(steps) {
  const held = steps.some((s) => s.pull_request && !s.finished_ms) ? state.mergeFreeze ?? null : null;
  const spots = typeof stepInLine === "function" ? steps.map((s) => stepInLine(s, state.peers)).filter(Boolean) : [];
  const projects = new Set(steps.filter((s) => s.pull_request && s.shape?.project).map((s) => s.shape.project));
  const orders = [...projects].map((name) => (state.projects ?? []).find((p) => p.name === name)?.repos ?? null);
  return JSON.stringify([held, spots, steps.flatMap((s) => stepModelSkips(s)), orders]);
}

/** What plan `root`'s card says of the runs that its family builds on or that build on it, and
 * of those plans' state ("Continued in plan 91 · running", and whether Resume… asks first), and
 * of what it starts after: those change with other plans' tasks. */
function taskCardLinks(plans, root) {
  return JSON.stringify(planFamilyMembers(plans, root).map((id) => {
    const p = plans.get(id);
    const continued = typeof planFamilyContinued === "function" ? planFamilyContinued(p, plans).map((c) => c.text) : null;
    return [p.buildsOn, p.continuedIn, continued, p.automatic, p.how, planStartsText(p.steps)];
  }));
}

/** Forgets the cards of what `tasks` (with their `plans`) no longer have. */
function taskCardsPrune(tasks, plans) {
  const keys = new Set(tasks.map((t) => (t.plan == null ? `task:${t.id}` : `plan:${plans.get(t.plan).root}`)));
  for (const key of taskCards().byKey.keys()) if (!keys.has(key)) taskCards().byKey.delete(key);
}

// ---------- the lines between a card's steps (#4825) ----------

/** What the cards' lines go by: `byPlan`, for each plan's card, its `graph` (planLayout.cardGraph)
 * and what that was read from (`says`); the list element `made` last for it and the one `watched`
 * now; whether that is in view (`seen`); its drawing (`svg`) with the sizes and the `lines` it is
 * of; its steps' `boxes`; how wide the card is (`room`), whether it is so narrow that ui/app.css
 * makes its steps a `list`, without lines, and how far its row is scrolled (`left`). `pointed` and
 * `focused` are the chip under the pointer and the one with the focus, { of, step, keys } each,
 * `keys` whether the focus shows, as it does when the keyboard moved it. */
function planLines() {
  planLines.state ??= { byPlan: new Map(), pointed: null, focused: null, view: null, sizes: null, asked: false };
  return planLines.state;
}

/** Plan `planId`'s lines, from its `steps` as they are now, with its `columns`: { id, step } for
 * each step. One that started running since is to be scrolled to (`reveal`). */
function planLinesOf(planId, steps, statusOf) {
  const { byPlan } = planLines();
  const of = byPlan.get(planId) ?? { says: null, running: [], reveal: null, left: 0, made: null, watched: null, seen: false };
  byPlan.set(planId, of);
  const list = steps.map((s, i) => ({ id: String(s.step ?? `step${i + 1}`), after: s.after, status: statusOf(s) }));
  const says = JSON.stringify(list);
  if (of.says !== says) {
    of.says = says;
    of.graph = typeof planLayout === "undefined" ? { columns: [list.map((s) => s.id)], links: [] } : planLayout.cardGraph(list);
  }
  const byId = new Map();
  list.forEach(({ id }, i) => (byId.get(id) ?? byId.set(id, []).get(id)).push(steps[i]));
  of.columns = of.graph.columns.map((col) => col.map((id) => ({ id, step: byId.get(id).shift() })));
  // One shown as Waiting doesn't run: it is in its peer's queue, or waits for its checks, say.
  const going = list.filter((_, i) => steps[i].status === "running");
  const running = going.filter((s) => s.status !== "waiting").map((s) => s.id);
  const kept = going.map((s) => s.id).filter((id) => of.running.includes(id) && !running.includes(id));
  of.reveal = running.find((id) => !of.running.includes(id)) ?? (going.some((s) => s.id === of.reveal) ? of.reveal : null);
  // Kept while it waits or none runs, so that a step that runs once more doesn't scroll the card again.
  if (running.length) of.running = [...running, ...kept];
  return of;
}

/** The steps that step `id` waits for in words, "after rule and docs": those its lines come from,
 * so none that others imply. Null when it waits for none. */
function planStepAfter({ graph }, id) {
  const names = graph.links.filter((l) => l.to === id).map((l) => l.from);
  return names.length ? `after ${resumeAnd(names)}` : null;
}

/** `graph` is the list element of the card just made: as tall as the one before from the start. */
function planLinesMade(of, graph) {
  graph.planLines = of;
  of.made = graph;
  if (of.lines) planLinesRoom(of, graph);
}

/** Has the cards on the page watched once the script that draws them is done. */
function planLinesAsk() {
  const own = planLines();
  if (own.asked || typeof planLayout === "undefined" || typeof IntersectionObserver !== "function" || typeof ResizeObserver !== "function") return;
  own.asked = true;
  queueMicrotask(planLinesWatch);
}

/** Watches each card on the page: whether it is in view, and while it is, its size and its
 * chips'. An observer tells of a size before the frame shows, so a card made again has its
 * lines from its first frame. */
function planLinesWatch() {
  const own = planLines();
  own.asked = false;
  if (!own.view) {
    own.view = new IntersectionObserver(planLinesSeen);
    own.sizes = new ResizeObserver((entries) => {
      const graphs = new Set(entries.map((e) => e.target.closest(".plan-graph")));
      planLinesDraw([...graphs].filter((graph) => graph?.planLines.watched === graph).map((graph) => graph.planLines));
    });
    for (const type of ["pointerover", "pointerout", "focusin", "focusout"]) {
      $("#task-list").addEventListener(type, planLinesPoint, true);
    }
  }
  for (const of of own.byPlan.values()) {
    const card = of.made?.isConnected ? of.made.closest("[data-key]") : null;
    const place = [card?.parentNode, card?.previousElementSibling];
    if (!card) planLinesHide(of);
    else if (of.watched !== of.made) {
      planLinesUnwatch(of);
      of.watched = of.made;
      own.view.observe(of.watched);
      if (of.seen) planLinesMeasure(of, true);
    } else if (of.seen && of.left > 0 && place.some((node, i) => node !== of.place[i])) {
      // Moved on the page, it lost its scroll: observed anew, it is told of again, and has it back.
      own.sizes.unobserve(of.watched);
      own.sizes.observe(of.watched);
    }
    of.place = place;
  }
}

/** Observes the sizes of the watched card and its chips (`on`), or no longer does. */
function planLinesMeasure({ watched }, on) {
  const { sizes } = planLines();
  for (const node of [watched, ...watched.querySelectorAll("[data-step]")]) {
    if (on) sizes.observe(node);
    else sizes.unobserve(node);
  }
}

function planLinesUnwatch(of) {
  if (!of.watched) return;
  planLines().view.unobserve(of.watched);
  if (of.seen) planLinesMeasure(of, false);
  of.watched = null;
}

/** A card that left the page: watched no more, and without its drawing. */
function planLinesHide(of) {
  planLinesUnwatch(of);
  of.seen = false;
  of.svg?.remove();
}

/** Forgets the lines of the plans that Tasks no longer has. */
function planLinesPrune(plans) {
  const own = planLines();
  for (const [id, of] of own.byPlan) {
    if (plans.has(id)) continue;
    planLinesHide(of);
    own.byPlan.delete(id);
    for (const by of ["pointed", "focused"]) if (own[by]?.of === of) own[by] = null;
  }
}

/** Cards came into view, to be measured and drawn, or left it. */
function planLinesSeen(entries) {
  for (const { target, isIntersecting } of entries) {
    const of = target.planLines;
    if (of.watched !== target) continue;
    if (!target.isConnected) planLinesHide(of);
    else if (of.seen !== isIntersecting) {
      of.seen = isIntersecting;
      planLinesMeasure(of, isIntersecting);
      if (!isIntersecting) of.svg?.remove();
    }
  }
}

/** Draws the lines of `cards` whose steps, their states or their sizes changed, and scrolls each
 * card to a step that started, else to where it was. The step with the focus stays in view: none
 * that starts scrolls it away, and it is shown again once the card got another width or its own
 * place in the row changed, as when a step before it grew, unless the person had scrolled it out of
 * view by then. A list has no lines, and keeps its row's scroll for when it is one again. Every size
 * is read before any is changed. */
function planLinesDraw(cards) {
  const half = (v) => Math.round(v * 2) / 2;
  const boxOf = (box, from) => (
    { left: half(box.left - from.left), top: half(box.top - from.top), width: half(box.width), height: half(box.height) });
  const read = [];
  for (const of of cards) {
    const [corner] = of.watched.children;
    const from = corner?.getBoundingClientRect();
    // Not shown (its pane is closed, say): it is told of again once it is.
    if (!from?.width) continue;
    const boxes = new Map();
    for (const part of of.watched.querySelectorAll("[data-step]")) {
      const id = part.getAttribute("data-step");
      if (boxes.has(id)) continue;
      const box = boxOf(part.getBoundingClientRect(), from);
      // Beside its Move…, or over it, the chip has a box of its own, which its lines join.
      const chip = part.querySelector(".step-chip");
      boxes.set(id, chip ? { ...box, chip: boxOf(chip.getBoundingClientRect(), from) } : box);
    }
    const left = of.watched.scrollLeft;
    const start = from.left - of.watched.getBoundingClientRect().left + left;
    // Not by where the chips are: a row of one column has them all at its left too.
    const list = getComputedStyle(of.watched).flexDirection === "column";
    read.push({ of, corner, boxes, left, start, list, room: of.watched.clientWidth });
  }
  for (const { of, corner, boxes, left, start, list, room } of read) {
    const sizes = JSON.stringify([...boxes]);
    const fresh = of.drawn !== of.says || of.sizes !== sizes;
    const before = of.boxes;
    of.boxes = boxes;
    if (fresh) {
      const all = [...boxes.values()];
      Object.assign(of, {
        drawn: of.says, sizes, lines: planLayout.cardLines(of.graph, boxes),
        width: Math.max(...all.map((b) => b.left + b.width)), height: Math.max(...all.map((b) => b.top + b.height)),
      });
      planLinesRoom(of, of.watched);
    }
    planLinesPaint(of, fresh);
    if (!of.lines.connections.some((c) => c.points)) of.svg.remove();
    else if (of.svg.parentNode !== corner) corner.append(of.svg);
    of.list = list;
    const resized = of.room !== room;
    of.room = room;
    if (of.list) {
      of.watched.classList.remove("more-left", "more-right");
      continue;
    }
    const focused = document.activeElement?.closest?.("[data-step]");
    if (focused && of.watched.contains(focused)) {
      const id = focused.getAttribute("data-step");
      const [was, is] = [before?.get(id), boxes.get(id)];
      const shown = !was || (start + was.left < of.left + room && start + was.left + was.width > of.left);
      of.reveal = resized || (shown && (was?.left !== is?.left || was?.width !== is?.width)) ? id : null;
    }
    // The row's end has the room its start has.
    of.most = Math.max(0, start + of.width + start - room);
    let to = Math.min(of.left, of.most);
    const box = of.reveal === null ? null : boxes.get(of.reveal);
    if (box) {
      const at = start + box.left;
      // What fades at an edge, and the focus ring.
      const edge = 24 + 4;
      if (at < to + edge || at + box.width > to + room - edge) {
        // In the middle, or from its start if it is wider than the card.
        to = Math.min(Math.max(0, Math.min(at + (box.width - room) / 2, at - edge)), of.most);
      }
      of.reveal = null;
    }
    of.left = to;
    if (Math.abs(left - to) >= 1) of.watched.scrollLeft = to;
    planLinesEdges(of);
  }
}

/** Room over and under the chips of `graph` for the lines that go past them there. */
function planLinesRoom({ lines, height }, graph) {
  graph.style.setProperty("--over", `${Math.max(0, -lines.top)}px`);
  graph.style.setProperty("--under", `${Math.max(0, lines.bottom - height)}px`);
}

/** Puts the lines in the card's drawing, one path a state, if they are `fresh` or another chip is
 * pointed at or focused than when they were drawn: that one's own lines then, over the others.
 * The keyboard's focus goes before the pointer, which may just have been left on the card. */
function planLinesPaint(of, fresh) {
  const { pointed, focused } = planLines();
  const on = (focused?.keys ? [focused, pointed] : [pointed, focused]).find((by) => by?.of === of)?.step ?? null;
  if (!fresh && of.on === on) return;
  of.on = on;
  const { top, bottom } = of.lines;
  const { waiting, done, running } = on === null ? of.lines.paths : planLayout.cardLinesOf(of.lines, on).paths;
  const paths = { others: on === null ? "" : planLayout.cardOthers(of.lines, on), waiting, done, running };
  of.svg ??= svgNode("svg", { class: "plan-lines", "aria-hidden": "true" });
  // Its size is set as a style: ui/app.css sizes every svg as an icon.
  of.svg.setAttribute("viewBox", `0 ${top} ${of.width} ${bottom - top}`);
  Object.assign(of.svg.style, { top: `${top}px`, width: `${of.width}px`, height: `${bottom - top}px` });
  of.svg.replaceChildren(...Object.entries(paths).filter(([, d]) => d)
    .map(([name, d]) => svgNode("path", { class: `plan-line ${name}`, d })));
}

/** The pointer or the focus came to a chip or left it. A step that the keyboard comes to is scrolled
 * wholly into view: Chromium leaves one where it is once 32 px of it show. Not when the focus comes
 * from no other element, as when a card made again has it back: the person may have scrolled since. */
function planLinesPoint(e) {
  const own = planLines();
  const by = e.type.startsWith("pointer") ? "pointed" : "focused";
  const part = (e.type.endsWith("out") ? e.relatedTarget : e.target)?.closest?.("[data-step]");
  const of = part?.closest(".plan-graph")?.planLines ?? null;
  const keys = of !== null && e.type === "focusin" && e.target.matches(":focus-visible");
  if (keys && e.relatedTarget) {
    part.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
  const step = of && part.getAttribute("data-step");
  const was = own[by];
  if ((was?.of ?? null) === of && (was?.step ?? null) === step && (was?.keys ?? false) === keys) return;
  own[by] = of && { of, step, keys };
  for (const card of new Set([was?.of, of])) if (card?.lines) planLinesPaint(card, false);
}

/** Someone scrolled the card, or planLinesDraw did: it stays there as it is made again. */
function planLinesScrolled(of, graph) {
  if (of.watched !== graph || of.most === undefined || of.list) return;
  of.left = graph.scrollLeft;
  planLinesEdges(of);
}

/** Shows at which of its edges the card has more steps to scroll to. */
function planLinesEdges({ watched, left, most }) {
  watched.classList.toggle("more-left", left >= 1);
  watched.classList.toggle("more-right", left <= most - 1);
}

// ---------- a plan's graph (ui/plan-graph.js) ----------
/// What the graph dialog shows: a plan of the Tasks list (`plan`), drawn again as it runs,
/// or a fixed `graph` (a playbook's) titled `title`; focus goes back to `opener` when it closes
/// (or, drawn again since, to what `back()` finds).
let graphShown = null;

/// Opens the graph dialog on plan `planId`'s steps, live; as it closes, the focus goes back to
/// `opener`, or, once that was drawn again, to what `back()` finds (a Plans view's card, #1499),
/// else to the plan's View graph in Tasks.
function openPlanGraph(planId, opener, back = null) {
  graphShown = { plan: planId, opener, back };
  openGraphDialog();
}

/// Opens the graph dialog on `graph`, titled `title`.
function openGraph(graph, title, opener) {
  graphShown = { graph, title, opener };
  openGraphDialog();
}

/// Opens the graph dialog on what graphShown names, its graph laid out for the dialog at 100%
/// from its first drawing: the dialog opens first, so the graph is never laid out for the width
/// it takes while hidden (760 px) and then shown in the dialog's box (#1676). Its first step has
/// the focus, else Close.
function openGraphDialog() {
  const dialog = prepareDialog("#graph-dialog");
  if (!dialog.open) dialog.showModal();
  drawGraphDialog();
  planGraph.fit($("#graph-dialog-graph"));
  if (!planGraph.focusFirst($("#graph-dialog-graph"))) $("#graph-close").focus();
}

/// Draws the graph dialog's plan view (ui/plan-graph.js), again as a plan's steps change: its
/// summary strip and its Graph, Timeline and Table, each step with its status, linked to its
/// task, issue and pull request; a step that a later run did again says which plan resumed it.
/// It is titled as the plan's card is, and named by its plan alone, so the parts opened and
/// folded stay as the plan runs, and another plan starts with its parts as the layout opens them.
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
  const title = fam.parent != null ? planFamilyTitle(fam) : planTitle(shown.plan, fam.steps, familyNotStarted(fam, plans));
  const caption = [
    fam.parent != null ? `It resumes plan ${fam.parent}.` : "",
    later != null ? `Plan ${later} resumes it: the steps it runs again say so.` : "",
  ].filter(Boolean).join(" ");
  $("#graph-dialog-h").textContent = title;
  planGraph.show(box, planGraph.fromTasks(fam.steps, { resumedIn }), {
    label: `Plan ${shown.plan}`,
    caption,
    // Stay on Timeline in the same dialog, keeping its original return focus.
    onTimeline: (plan) => openPlanGraph(plan, shown.opener, shown.back),
    actionLabel: "Show its task",
    onActivate: (n) => {
      shown.opener = null;
      $("#graph-dialog").close();
      // Its task is in Tasks, under the Plans view when that opened the plan (#1499).
      leavePlansDialog();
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
    : shown.back?.() ?? (shown.plan != null ? document.getElementById(`plan-graph-btn-${shown.plan}`) : null);
  back?.focus({ preventScroll: true });
}

// ---------- the Plans view (ui/plans-view.js, #1499) ----------
/// What opened the Plans view's dialog: the focus goes back there as it closes (nowhere once the
/// user went on to a step in Tasks).
let plansOpener = null;

/// Opens the Plans view in its dialog, as View graph opens a plan's: every plan here as one
/// graph, live, laid out for the dialog's width with its first card focused (else Close); the
/// focus goes back to `opener` as it closes.
function openPlansDialog(opener) {
  prepareDialog("#plans-dialog");
  plansOpener = opener;
  plansSaid("");
  drawPlansDialog();
  const dialog = $("#plans-dialog");
  if (!dialog.open) dialog.showModal();
  plansView.fit($("#plans-dialog-view"));
  if (!plansView.focusFirst($("#plans-dialog-view"))) $("#plans-close").focus();
}

/// Draws the Plans view (ui/plans-view.js) in its dialog from the page's state, and again as
/// that changes, as the plan cards in Tasks are. A plan's card opens its plan view over it, the
/// focus back on the card as that closes; its buttons do what its card in Tasks does, with the
/// same requests, and show the requests under way there too.
function drawPlansDialog() {
  const box = $("#plans-dialog-view");
  plansView.show(box, plansGraphShown(plansGraph.of(state)), {
    label: "Plans",
    onOpen: (n, card) => openPlanGraph(n.id, card, () => plansView.elementOf(box, n.key)),
    onAction: plansAction,
    busy: plansBusy,
  });
}

/// The Plans view's `graph` with the names you show peers by (#1890): each peer's `shownAs`,
/// and each running step's `peerShown`; as it was when you show none by another name.
function plansGraphShown(graph) {
  const names = state.peerNames ?? {};
  if (!Object.keys(names).length) return graph;
  return {
    ...graph,
    peers: (graph.peers ?? []).map((p) => ({ ...p, shownAs: names[p.name] ?? null })),
    nodes: (graph.nodes ?? []).map((n) => (n.running?.length
      ? { ...n, running: n.running.map((r) => ({ ...r, peerShown: names[r.peer] ?? null })) } : n)),
  };
}

/// What a plan card's button in the Plans view says while its request runs, as its card in Tasks
/// does (`step`: the plan's step a move button moves, #1839): "Pausing…", "Starting…",
/// "Saving…" (its priority) or "Moving…"; true for the other move buttons of the plan or step a
/// move runs for, which keep their words; null while none runs.
function plansBusy(n, action, step = null) {
  if (action === "start") return waitRequests.get(`${n.id}:`) ?? null;
  if (action === "pause" || action === "resume") return pauseRequests.get(`${n.id}:`) ?? null;
  if (action === "priority") return planPriorityRequests.get(n.id) ?? null;
  const moving = planOrderRequests.get(step == null ? `plan:${n.id}` : `step:${n.id}:${step}`);
  return moving == null ? null : moving === action ? "Moving…" : true;
}

/// The Plans view, while its dialog is open, drawn again as what it shows changes: the plans
/// (renderTasks, on each task the agent sends) and the peers (their live event). It polls
/// nothing and asks the agent for nothing of its own. An open Priority menu stays put: it is
/// drawn again once that closes.
function renderPlansDialog() {
  if (!$("#plans-dialog")?.open) return;
  if (typeof deferWhileMenuOpen === "function" && deferWhileMenuOpen([$("#plans-dialog")], renderPlansDialog)) return;
  drawPlansDialog();
}

/// What the agent said to a request from the Plans view (#1839): its answer in the dialog's
/// status line, or its refusal in its alert, in its words, as toasts don't show over the dialog;
/// "" says nothing.
function plansSaid(text, failed = false) {
  $("#plans-said").textContent = failed ? "" : text;
  $("#plans-error").textContent = failed ? text : "";
}

/// A plan card's button in the Plans view, as its card in Tasks does it: Pause plan and Resume
/// plan (setPause), and Start now (setWait, as Start without waiting), which first asks, naming
/// what the plan waits for; Priority opens its menu under the button (`element`); Move up, Move
/// down and Move to top move the plan, or its step `step`, within its priority (#1839). The view
/// keeps the focus as it is drawn again: on the button, or on its card once the button is gone.
async function plansAction(n, action, { step = null, element = null } = {}) {
  const box = $("#plans-dialog-view");
  if (action === "pause" || action === "resume") {
    const pause = action === "pause";
    await setPause(n.id, null, { pause, busy: pause ? "Pausing…" : "Resuming…", keepFocus: true });
    return;
  }
  if (action === "priority") {
    openPlansPriorityMenu(n, element);
    return;
  }
  if (["up", "down", "top"].includes(action)) {
    plansSaid("");
    await movePlanOrder(n.id, step, action, plansSaid);
    return;
  }
  if (action !== "start") return;
  const ok = await confirmDialog({
    ...plansView.startAsk(n),
    // The button is in the drawing (not an HTML element), and may have been drawn again.
    focusFallback: () => plansView.elementOf(box, n.key, "start"),
  });
  if (ok) await setWait(n.id, null, "Starting…", { startNow: true });
}

/// The Priority menu of plan node `n`'s card in the Plans view (#1839), under its button
/// `element` in the drawing: the plan's priority checked, each saying what it does. A choice
/// changes it, the agent's answer in the dialog; the focus goes back to the button as the menu
/// closes, even once the view was drawn again.
function openPlansPriorityMenu(n, element) {
  if (!element) return;
  plansSaid("");
  const box = $("#plans-dialog-view");
  openMenuAt({
    id: "plans-priority-menu",
    anchor: element,
    ariaLabel: `Priority for plan ${n.id}`,
    items: planPriorityItems(n.id, n.priority, { said: plansSaid }),
    container: $("#plans-dialog"),
    back: () => plansView.elementOf(box, n.key, "priority"),
  });
}

/// Closes the Plans view's dialog, if it is open, without taking the focus back to what opened
/// it: the user went on to a step in Tasks.
function leavePlansDialog() {
  if (!$("#plans-dialog")?.open) return;
  plansOpener = null;
  $("#plans-dialog").close();
}

/// Back to what opened the Plans view (the Plans button in Tasks) as its dialog closes.
function closedPlansDialog() {
  const opener = plansOpener;
  plansOpener = null;
  if (opener?.isConnected) opener.focus({ preventScroll: true });
}

async function clearTasks() {
  // While filters or the find hide some cards, only the finished ones shown (ui/task-clear.js).
  const shown = typeof taskGroupsShown === "function" ? taskGroupsShown() : null;
  if (shown) return taskClearShownFinished(shown);
  // Nothing finished to clear: it says why, and does nothing (#2670).
  const button = $("#clear-tasks-btn");
  if (button.getAttribute("aria-disabled") === "true") return undefined;
  // Recoverable: it clears at once and offers Undo (#2672). Plans and tasks that failed, timed
  // out or lost contact stay until they are picked and cleared (#3118), and running ones and
  // evidence runs stay.
  const res = await taskClearSend(button, null, (message) => toast(message, "error"));
  if (!res) return undefined;
  state.tasks = res.tasks;
  renderTasks();
  return taskClearUndo(res, `Cleared ${res.cleared} finished task${res.cleared === 1 ? "" : "s"}; failed, timed-out and lost-contact ones stay`);
}

