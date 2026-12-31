
// ---------- statuses ----------
// The closed set of statuses the page shows for steps, tasks and plans (#2620, guideline 2.1
// in docs/ux-guidelines.md), defined here once. The server's are src/status.rs's, in its order
// (worst first); `resumed` is the page's own: a failed or cancelled step that a later run of its
// plan took up (ui/plan-family.js). Every .status chip on the page is one of these, with its
// word, its one icon and its one colour (.status.<key> in ui/app.css), and the UX check's rule 7
// (e2e/ux/status-vocabulary.mjs) holds the page to it.

/** The statuses, worst first, each { key, word, glyph, tone, ended }: `word` what its chip says
 * (one or two words), `glyph` the icon drawn before it (one per status, never shared; its
 * data-glyph, apart from the buttons' data-icon), `tone` its colour, `ended` whether it is an
 * outcome rather than a lifecycle state. */
function statusSet() {
  statusSet.list ??= Object.freeze([
    { key: "failed", word: "Failed", glyph: "✕", tone: "danger", ended: true },
    { key: "timed_out", word: "Timed out", glyph: "◔", tone: "danger", ended: true },
    { key: "lost_contact", word: "Lost contact", glyph: "↯", tone: "warn", ended: false },
    { key: "needs_you", word: "Needs you", glyph: "!", tone: "warn", ended: false },
    { key: "cancelling", word: "Cancelling…", glyph: "◌", tone: "warn", ended: false },
    { key: "paused", word: "Paused", glyph: "‖", tone: "warn", ended: false },
    { key: "running", word: "Running", glyph: "▸", tone: "accent", ended: false },
    { key: "waiting", word: "Waiting", glyph: "⋯", tone: "muted", ended: false },
    { key: "resumed", word: "Resumed", glyph: "↻", tone: "info", ended: true },
    { key: "cancelled", word: "Cancelled", glyph: "⊘", tone: "warn", ended: true },
    { key: "skipped", word: "Skipped", glyph: "»", tone: "muted", ended: true },
    { key: "done", word: "Done", glyph: "✓", tone: "success", ended: true },
  ].map((s) => Object.freeze(s)));
  return statusSet.list;
}

/** The status `key` names ({ key, word, icon, tone, ended }), or null for a key the set
 * doesn't have (a newer release's). */
function statusEntry(key) {
  statusEntry.byKey ??= new Map(statusSet().map((s) => [s.key, s]));
  return statusEntry.byKey.get(key) ?? null;
}

/** Each status's word by its key: { failed: "Failed", ... }. */
function statusWords() {
  return Object.fromEntries(statusSet().map((s) => [s.key, s.word]));
}

/** `count` parts in status `key`, in words: "1 failed", "2 need you", as src/status.rs says
 * them. */
function statusCounted(key, count) {
  if (key === "needs_you") return `${count} ${count === 1 ? "needs you" : "need you"}`;
  if (key === "cancelling") return `${count} cancelling`;
  return `${count} ${(statusEntry(key)?.word ?? key).toLowerCase()}`;
}

/** The roll-up of parts in statuses `keys`: { worst, text }, the worst of them and how many
 * are in each, worst first ("1 failed · 2 need you · 5 done"); null for none. A key the set
 * doesn't have isn't counted. */
function statusRollUp(keys) {
  const counts = new Map();
  for (const key of keys) if (statusEntry(key)) counts.set(key, (counts.get(key) ?? 0) + 1);
  const shown = statusSet().filter((s) => counts.has(s.key));
  if (!shown.length) return null;
  return { worst: shown[0].key, text: shown.map((s) => statusCounted(s.key, counts.get(s.key))).join(" · ") };
}

/** Task or step `t`'s status (GET /api/state's tasks): the server's `state`, or, from a boss
 * that doesn't send one yet, what its status, progress, pause and approval say. */
function statusOfTask(t) {
  if (statusEntry(t.state) && t.state !== "resumed") return t.state;
  const progress = t.progress ?? {};
  const going = t.status === "running" || t.status === "waiting";
  if (going && t.approval_wait?.kind === "answer" && t.approval_wait.owner) return "needs_you";
  if (going && progress.waiting === "merge" && t.paused?.merge) return "needs_you";
  if (t.status === "running" && (progress.waiting === "person" || progress.merge_left || progress.merge_owner || progress.retry || (progress.owner_merge && !progress.owner_merge.approved))) return "needs_you";
  if (going && progress.phase === "reconnecting") return "lost_contact";
  // One that waits for the peer holding its branch (#4013), or for its peer's upgrade (#4163),
  // goes on by itself.
  if (going && progress.phase === "peer_paused" && !["holder", "upgrade"].includes(progress.waiting)) return "paused";
  if (t.status === "waiting" && (t.paused?.plan || t.paused?.step)) return "paused";
  if (t.status === "running" && (progress.waiting || progress.phase === "queued")) return "waiting";
  return statusEntry(t.status) ? t.status : "waiting";
}

/** Whether the merge of step `t` is held and due (#4575): its pull request is ready, and the
 * hold is all that keeps it from merging. The server's `state` says when a sign-off holds it
 * too, which its progress doesn't tell the page. */
function mergeHoldDue(t) {
  return Boolean(t.paused?.merge && t.progress?.waiting === "merge" && statusOfTask(t) === "needs_you");
}

/** The pull request of step `t`, whose merge is held, in words: by its number once known. */
function heldPullWords(t) {
  const pull = t.progress?.pull ?? t.pull ?? t.card?.continuing_pull;
  return pull ? `pull request #${pull.number}` : "its pull request";
}

/** The chip of status `key`: its icon and its word, in its colour, with `title` its tooltip. A
 * key the set doesn't have shows as Waiting, never as a word of its own. */
function statusNode(key, title = undefined) {
  const s = statusEntry(key) ?? statusEntry("waiting");
  return el("span", { class: `status ${s.key}`, "data-status": s.key, title },
    el("span", { class: "status-icon", "data-glyph": s.glyph, "aria-hidden": "true" }), s.word);
}
