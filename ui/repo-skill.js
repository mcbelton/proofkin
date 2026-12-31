// Learn this repository (#1157): the profile's own model drafts a skill for a linked
// repository from its docs, build and CI files and its folder layout, read-only, and its owner
// reviews, edits and saves it here. Nothing uses a draft: only the saved skill goes with the
// model tasks in the folder, unless their step names skills of its own. Or the owner proposes
// it to the repository by pull request, as one of the skills it keeps in .proofkin/skills/
// (new, or updating the one there). Below it, the development lessons (#1550) the boss proposes
// to the repository's development skill. Plain JS; text only through textContent.
"use strict";

const repoSkill = {
  /// The linked repository the dialog shows (from /api/github), and the button that opened it.
  repo: null,
  opener: null,
  /// The skill saved for it and the draft that waits for review (GET /api/repos/{name}/skill).
  saved: null,
  draft: null,
  /// The skills the repository keeps itself ({ name, file, text }), and the files left out.
  repository: { skills: [], left_out: [] },
  /// The text the box was filled with, to tell what its owner typed since.
  base: "",
  /// The folders whose drafts run now; whether the dialog loads, or a save or removal runs.
  drafting: new Set(),
  loading: false,
  busy: false,
  /// Answers older than the last request for the dialog are dropped.
  seq: 0,
  diffTimer: 0,
};

/** The most cells the line diff compares (lines before × lines after, past the lines both
 * start and end with); past it, the changes show as the whole text replaced. */
const REPO_SKILL_DIFF_CELLS = 4_000_000;

/** Where the API keeps linked repository `name`'s skill, and `rest` under it. */
const repoSkillPath = (name, rest = "") => `/api/repos/${encodeURIComponent(name)}/skill${rest}`;

/** What the GitHub card's button for linked repository `r` says. */
function repoSkillLabel(r) {
  if (r.skill_draft) return "Review the skill draft";
  return r.skill ? "Edit the skill" : "Learn this repository";
}

/** Whether the dialog is open on linked repository `r`. */
function repoSkillShows(r) {
  return $("#repo-skill-dialog").open && repoSkill.repo?.name === r.name;
}

/** Opens Learn this repository for linked repository `r`, from `opener`: the skill saved for
 * it, or the draft that waits for review. With `draft` and nothing yet, the model drafts one at
 * once (the offer after linking). */
async function openRepoSkill(r, opener, { draft = false } = {}) {
  prepareDialog("#repo-skill-dialog");
  const seq = ++repoSkill.seq;
  Object.assign(repoSkill, {
    repo: r, opener, saved: null, draft: null, repository: { skills: [], left_out: [] }, base: "", loading: true,
  });
  $("#repo-skill-h").textContent = `Learn ${r.slug}`;
  $("#repo-skill-error").textContent = "";
  $("#repo-skill-progress").textContent = repoSkill.drafting.has(r.name) ? "Your model is drafting the skill…" : "";
  $("#repo-skill-agents-md").checked = false;
  $("#repo-skill-text").value = "";
  $("#repo-skill-text").removeAttribute("aria-invalid");
  $("#repo-skill-name").removeAttribute("aria-invalid");
  setRepoSkillTo(false);
  $("#repo-skill-state").textContent = "Loading the skill…";
  $("#repo-skill-files").hidden = true;
  $("#repo-skill-changes").hidden = true;
  syncRepoSkillButtons();
  $("#repo-skill-dialog").showModal();
  let shown;
  try {
    shown = await api(repoSkillPath(r.name));
  } catch (err) {
    if (seq !== repoSkill.seq) return;
    $("#repo-skill-state").textContent = "";
    $("#repo-skill-error").textContent = err.message;
    return;
  } finally {
    if (seq === repoSkill.seq) {
      repoSkill.loading = false;
      syncRepoSkillButtons();
    }
  }
  if (seq !== repoSkill.seq) return;
  renderRepoSkill(shown);
  if (draft && !repoSkill.saved && !repoSkill.draft && !repoSkill.drafting.has(r.name)) draftRepoSkill();
  else if (repoSkill.saved || repoSkill.draft) $("#repo-skill-text").focus();
  else $("#repo-skill-draft").focus();
}

/** Shows `shown` (what the API answers for a folder's skill: `saved`, `draft` and the skills
 * the `repository` keeps); the box gets the draft, else what the place it goes to has, unless
 * `keep` keeps what it has. A draft for the repository's skill picks the repository. */
function renderRepoSkill(shown, { keep = false } = {}) {
  repoSkill.saved = shown.saved ?? null;
  repoSkill.draft = shown.draft ?? null;
  repoSkill.repository = shown.repository ?? { skills: [], left_out: [] };
  const { saved, draft } = repoSkill;
  const box = $("#repo-skill-text");
  if (!keep) {
    const toRepo = draft ? Boolean(draft.repository) : repoSkillToRepository();
    setRepoSkillTo(toRepo, draft?.repository ?? (toRepo ? repoSkillName() : ""));
    box.value = draft?.text ?? repoSkillFill();
    repoSkill.base = box.value;
  }
  syncRepoSkillTarget();
  $("#repo-skill-state").textContent = repoSkillState(saved, draft);
  const files = draft ? repoSkillFiles(draft) : "";
  $("#repo-skill-files").textContent = files;
  $("#repo-skill-files").hidden = !files;
  syncRepoSkillButtons();
  showRepoSkillChanges();
}

/** Whether the skill goes to the repository, by pull request, rather than with the folder. */
function repoSkillToRepository() {
  return $("#repo-skill-to-repo").checked;
}

/** The name of the repository's skill the dialog drafts and proposes. */
function repoSkillName() {
  return $("#repo-skill-name").value.trim();
}

/** The skill the repository keeps under `name` ({ name, file, text }), or null. */
function repoSkillKept(name) {
  return repoSkill.repository.skills.find((s) => s.name === name) ?? null;
}

/** Picks where the skill goes: the repository (`toRepo`), as its skill `name` (else the first
 * it keeps, else "<folder>-dev"), or the folder. */
function setRepoSkillTo(toRepo, name) {
  $("#repo-skill-to-folder").checked = !toRepo;
  $("#repo-skill-to-repo").checked = toRepo;
  $("#repo-skill-name").value = name || repoSkill.repository.skills[0]?.name || `${repoSkill.repo?.name ?? "repository"}-dev`;
  syncRepoSkillTarget();
}

/** Shows the fields and the primary button for where the skill goes. */
function syncRepoSkillTarget() {
  const toRepo = repoSkillToRepository();
  $("#repo-skill-name-field").hidden = !toRepo;
  $("#repo-skill-agents-md-field").hidden = toRepo;
  $("#repo-skill-agents-md-hint").hidden = toRepo;
  $("#repo-skill-name-hint").textContent = repoSkillNameHint();
  if (!repoSkill.busy) $("#repo-skill-save").textContent = toRepo ? "Open the pull request" : "Save the skill";
}

/** What the skill name's hint says: the file the pull request adds or updates, and the skills
 * the repository keeps. */
function repoSkillNameHint() {
  const name = repoSkillName();
  const kept = repoSkillKept(name);
  const { skills, left_out: left } = repoSkill.repository;
  const where = kept
    ? `The repository has it: the pull request updates ${kept.file}.`
    : name ? `The pull request adds .proofkin/skills/${name}.md.` : "Name the skill: letters, digits, -, _ or .";
  const has = skills.length
    ? ` The repository's skills: ${skills.map((s) => s.name).join(", ")}.`
    : " The repository has no skills yet.";
  const out = left?.length ? ` Left out: ${left.join("; ")}.` : "";
  return where + has + out;
}

/** What the place the skill goes to has, to compare the box with: the skill saved for the
 * folder, or the repository's file; null when it has none. */
function repoSkillBefore() {
  if (!repoSkillToRepository()) return repoSkill.saved?.text ?? null;
  return repoSkillKept(repoSkillName())?.text || null;
}

/** What the box gets with no draft: what the place has; for a skill new to the repository,
 * the skill saved for the folder, to propose it there. */
function repoSkillFill() {
  return repoSkillBefore() ?? repoSkill.saved?.text ?? "";
}

/** Where the skill goes, or its name, changed: the box gets what that place has, unless its
 * owner typed in it or a draft waits in it. */
function retargetRepoSkill() {
  const box = $("#repo-skill-text");
  const untouched = box.value.trim() === repoSkill.base.trim();
  $("#repo-skill-name").removeAttribute("aria-invalid");
  syncRepoSkillTarget();
  if (untouched && !repoSkill.draft) {
    box.value = repoSkillFill();
    repoSkill.base = box.value;
  }
  syncRepoSkillButtons();
  showRepoSkillChanges();
}

/** What the dialog says of the draft that waits and of the skill saved for the folder. */
function repoSkillState(saved, draft) {
  const parts = [];
  if (draft) {
    const model = draft.model ? ` (${draft.model})` : "";
    const what = draft.repository ? ` for the repository's skill ${draft.repository}` : "";
    const from = draft.updates ? `, from ${draft.updates}` : draft.refresh ? ", from the saved skill" : "";
    const then = draft.repository ? "open its pull request" : "save it";
    parts.push(`Drafted ${stamp(draft.at_ms)} by ${providerLabel(draft.provider)}'s model${model}${what}${from}: review and edit it, then ${then}. Nothing uses a draft.`);
  }
  if (saved) {
    const committed = saved.agents_md ? ` It was also committed as AGENTS.md on ${saved.agents_md}.` : "";
    parts.push(`The skill you saved ${stamp(saved.saved_ms)} goes with the model tasks in this folder, unless their step names skills of its own.${committed}`);
  } else {
    parts.push(draft
      ? "No skill is saved yet: the folder's tasks follow none."
      : "No skill is saved yet: the folder's tasks follow none. Have your model draft one, or write it below.");
  }
  return parts.join(" ");
}

/** The files `draft` was drafted from, and those left out. */
function repoSkillFiles(draft) {
  const read = draft.files.length
    ? `Read ${nOf(draft.files.length, "file")} and the folder layout: ${draft.files.join(", ")}.`
    : "Found none of the files it reads: drafted from the folder layout only.";
  const left = draft.left_out?.length
    ? ` Left out, as there was too much to read: ${draft.left_out.join(", ")}.`
    : "";
  return read + left;
}

/** Enables and names the dialog's buttons for what it shows and what runs. */
function syncRepoSkillButtons() {
  const r = repoSkill.repo;
  const drafting = Boolean(r && repoSkill.drafting.has(r.name));
  const idle = !repoSkill.busy && !repoSkill.loading && !drafting;
  const ask = $("#repo-skill-draft");
  const has = repoSkill.saved || repoSkill.draft || (repoSkillToRepository() && repoSkillKept(repoSkillName()));
  ask.textContent = drafting ? "Drafting…" : has ? "Draft again" : "Draft a skill";
  ask.disabled = !idle;
  // The draft fills the box when it's done: nothing typed meanwhile is lost.
  $("#repo-skill-text").readOnly = drafting;
  $("#repo-skill-discard").hidden = !repoSkill.draft;
  $("#repo-skill-remove").hidden = !repoSkill.saved;
  for (const id of [
    "#repo-skill-discard", "#repo-skill-remove", "#repo-skill-save", "#repo-skill-agents-md",
    "#repo-skill-to-folder", "#repo-skill-to-repo", "#repo-skill-name",
  ]) {
    $(id).disabled = !idle;
  }
}

/** Shows what the box changes in what the place the skill goes to has (the saved skill, or
 * the repository's file), as its owner edits it. */
function showRepoSkillChanges() {
  clearTimeout(repoSkill.diffTimer);
  const before = repoSkillBefore();
  $("#repo-skill-changes").hidden = !before;
  if (!before) return;
  const what = repoSkillToRepository() ? repoSkillKept(repoSkillName()).file : "the saved skill";
  $("#repo-skill-changes-h").textContent = `Changes from ${what}`;
  const lines = repoSkillDiff(before.trim(), $("#repo-skill-text").value.trim());
  $("#repo-skill-diff").replaceChildren(...(lines.length
    ? diffFileNodes([{ path: what, lines }])
    : [el("p", { class: "muted small", text: `None: the box has ${what}.` })]));
}

/** The unified diff of `after` against `before`, line by line, with `context` lines around
 * each change: the lines diffFileNodes shows ({kind, text}), none when they're the same. */
function repoSkillDiff(before, after, context = 3) {
  const a = before.split("\n");
  const b = after.split("\n");
  // The lines both start and end with need no comparing.
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head += 1;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head
    && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail += 1;
  const n = a.length - head - tail;
  const m = b.length - head - tail;
  const ops = a.slice(0, head).map((line) => [" ", line]);
  if (n * m > REPO_SKILL_DIFF_CELLS) {
    for (let i = 0; i < n; i += 1) ops.push(["-", a[head + i]]);
    for (let j = 0; j < m; j += 1) ops.push(["+", b[head + j]]);
  } else {
    // common[i * w + j]: how many lines a[head + i…] and b[head + j…] have in common, at most
    // min(n, m), which the cell limit keeps within 16 bits.
    const w = m + 1;
    const common = new Uint16Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i -= 1) {
      for (let j = m - 1; j >= 0; j -= 1) {
        common[i * w + j] = a[head + i] === b[head + j]
          ? common[(i + 1) * w + j + 1] + 1
          : Math.max(common[(i + 1) * w + j], common[i * w + j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && a[head + i] === b[head + j]) {
        ops.push([" ", a[head + i]]);
        i += 1;
        j += 1;
      } else if (j === m || (i < n && common[(i + 1) * w + j] >= common[i * w + j + 1])) {
        ops.push(["-", a[head + i]]);
        i += 1;
      } else {
        ops.push(["+", b[head + j]]);
        j += 1;
      }
    }
  }
  for (let k = a.length - tail; k < a.length; k += 1) ops.push([" ", a[k]]);
  // Each change shows with `context` lines around it; changes that close make one hunk.
  const shown = new Uint8Array(ops.length);
  ops.forEach(([mark], k) => {
    if (mark === " ") return;
    for (let c = Math.max(0, k - context); c <= Math.min(ops.length - 1, k + context); c += 1) shown[c] = 1;
  });
  const lines = [];
  let older = 0;
  let newer = 0;
  for (let k = 0; k < ops.length;) {
    if (!shown[k]) {
      older += 1;
      newer += 1;
      k += 1;
      continue;
    }
    let end = k;
    while (end < ops.length && shown[end]) end += 1;
    const part = ops.slice(k, end);
    const olderLines = part.filter(([mark]) => mark !== "+").length;
    const newerLines = part.filter(([mark]) => mark !== "-").length;
    const from = olderLines ? older + 1 : older;
    const to = newerLines ? newer + 1 : newer;
    lines.push({ kind: "hunk", text: `@@ -${from},${olderLines} +${to},${newerLines} @@` });
    for (const [mark, text] of part) {
      lines.push({ kind: mark === "+" ? "add" : mark === "-" ? "del" : "ctx", text: `${mark}${text}` });
    }
    older += olderLines;
    newer += newerLines;
    k = end;
  }
  return lines;
}

/** Has the profile's model draft the skill for the repository the dialog shows, again if it
 * has one: the folder's own, or the repository's skill named, from its file if it keeps it.
 * The draft fills the box for its owner to review, and nothing uses it until saved. */
async function draftRepoSkill() {
  const r = repoSkill.repo;
  if (!r || repoSkill.drafting.has(r.name) || repoSkill.busy || repoSkill.loading) return;
  const toRepo = repoSkillToRepository();
  const name = repoSkillName();
  if (toRepo && !repoSkillNameOk(name)) return;
  const box = $("#repo-skill-text");
  if (box.value.trim() !== repoSkill.base.trim() && !(await confirmDialog({
    title: `Draft the skill for ${r.name} again?`,
    body: toRepo
      ? "The new draft replaces the text in the box, and your edits to it. The repository's skill stays as it is until its pull request merges."
      : "The new draft replaces the text in the box, and your edits to it. The saved skill stays as it is until you save.",
    confirm: "Draft skill again",
    irreversible: true,
  }))) return;
  repoSkill.drafting.add(r.name);
  $("#repo-skill-error").textContent = "";
  $("#repo-skill-progress").textContent = "Your model is reading the repository's docs and build files…";
  syncRepoSkillButtons();
  try {
    const ask = toRepo ? { repository: name } : {};
    const shown = await api(repoSkillPath(r.name, "/draft"), { method: "POST", body: JSON.stringify(ask) });
    if (repoSkillShows(r)) {
      // A load that started before the draft was kept would show the folder without it.
      repoSkill.seq += 1;
      repoSkill.loading = false;
      renderRepoSkill(shown);
      box.focus();
    } else {
      toast(`Drafted a skill for ${r.name}: review it under Settings › GitHub and the tracker`);
    }
  } catch (err) {
    if (repoSkillShows(r)) $("#repo-skill-error").textContent = err.message;
    else toast(err.message, "error");
  } finally {
    repoSkill.drafting.delete(r.name);
    if (repoSkillShows(r)) $("#repo-skill-progress").textContent = "";
    syncRepoSkillButtons();
    loadGithub().catch(() => {});
  }
}

/** What the model says it is doing while it drafts (see POST /api/repos/{name}/skill/draft). */
function onRepoSkillProgress(msg) {
  const r = repoSkill.repo;
  if (r && msg.name === r.name && msg.progress && repoSkill.drafting.has(r.name) && repoSkillShows(r)) {
    $("#repo-skill-progress").textContent = `${msg.progress}…`;
  }
}

/** Runs `request` for the repository the dialog shows, with `button` saying `busy` meanwhile,
 * and shows what it answers (keeping the box with `keep`); errors show in the dialog. The
 * answer, or null. */
async function sendRepoSkill(button, busy, request, { keep = false } = {}) {
  const r = repoSkill.repo;
  const label = button.textContent;
  repoSkill.busy = true;
  $("#repo-skill-error").textContent = "";
  syncRepoSkillButtons();
  button.textContent = busy;
  try {
    const shown = await request();
    if (repoSkillShows(r)) renderRepoSkill(shown, { keep });
    await loadGithub().catch(() => {});
    return shown;
  } catch (err) {
    if (repoSkillShows(r)) $("#repo-skill-error").textContent = err.message;
    return null;
  } finally {
    repoSkill.busy = false;
    button.textContent = label;
    syncRepoSkillTarget();
    syncRepoSkillButtons();
  }
}

/** Whether `name` can name the repository's skill; if not, the name field says why. */
function repoSkillNameOk(name) {
  const field = $("#repo-skill-name");
  field.removeAttribute("aria-invalid");
  if (/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(name)) return true;
  field.setAttribute("aria-invalid", "true");
  $("#repo-skill-error").textContent = name
    ? "The skill's name can have letters, digits, -, _ and ., at most 64, not starting with a dot."
    : "Name the skill: the repository keeps it as .proofkin/skills/<name>.md.";
  field.focus();
  return false;
}

/** Saves the skill as its owner edited it: the model tasks in the folder follow it from now
 * on. With the box ticked, it is first committed as AGENTS.md on a new branch. For the
 * repository, it opens the pull request that adds or updates the repository's skill instead. */
async function saveRepoSkill(e) {
  e.preventDefault();
  const r = repoSkill.repo;
  const button = $("#repo-skill-save");
  if (!r || button.disabled) return;
  const box = $("#repo-skill-text");
  box.removeAttribute("aria-invalid");
  const text = box.value.trim();
  if (!text) {
    box.setAttribute("aria-invalid", "true");
    $("#repo-skill-error").textContent = "Write the skill, or have your model draft one.";
    box.focus();
    return;
  }
  if (repoSkillToRepository()) {
    await proposeRepoSkill(r, text);
    return;
  }
  const agentsMd = $("#repo-skill-agents-md").checked;
  const saved = await sendRepoSkill(button, "Saving…", () => api(repoSkillPath(r.name), {
    method: "PUT",
    body: JSON.stringify({ text, agents_md: agentsMd }),
  }));
  if (!saved) return;
  const committed = saved.branch
    ? `, and committed it as AGENTS.md on ${saved.branch}`
    : saved.unchanged ? " (its AGENTS.md says that already)" : "";
  toast(`Saved the skill for ${r.name}${committed}`);
  if (repoSkillShows(r)) $("#repo-skill-dialog").close();
}

/** Opens the pull request that puts `text` in linked repository `r` as the skill named in the
 * dialog: the skill saved for the folder stays as it is. */
async function proposeRepoSkill(r, text) {
  const name = repoSkillName();
  if (!repoSkillNameOk(name)) return;
  const opened = await sendRepoSkill($("#repo-skill-save"), "Opening…", () => api(repoSkillPath(r.name, "/pull-request"), {
    method: "POST",
    body: JSON.stringify({ text, repository: name }),
  }), { keep: true });
  if (!opened) return;
  toast(`Opened pull request ${opened.url}: it ${opened.updated ? "updates" : "adds"} ${opened.file}`);
  if (repoSkillShows(r)) $("#repo-skill-dialog").close();
}

/** Discards the draft that waits for review, after asking: the box gets the saved skill back. */
async function discardRepoSkillDraft() {
  const r = repoSkill.repo;
  if (!r || !repoSkill.draft) return;
  const ok = await confirmDialog({
    title: `Discard the skill draft for ${r.name}?`,
    body: repoSkill.saved
      ? "The draft and your edits to it are lost. The saved skill stays, and the folder's tasks keep following it."
      : "The draft and your edits to it are lost. No skill is saved, so the folder's tasks follow none.",
    confirm: "Discard the draft",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  await sendRepoSkill($("#repo-skill-discard"), "Discarding…", () =>
    api(repoSkillPath(r.name, "/draft"), { method: "DELETE" }));
}

/** Stops using the saved skill, after asking; the box keeps its text, to save again. */
async function stopRepoSkill() {
  const r = repoSkill.repo;
  if (!r || !repoSkill.saved) return;
  const ok = await confirmDialog({
    title: `Stop using the skill for ${r.name}?`,
    body: "The model tasks in this folder no longer get it. A draft that waits for review stays, and so does AGENTS.md on a branch it was committed to.",
    confirm: "Stop using skill",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  const shown = await sendRepoSkill($("#repo-skill-remove"), "Stopping…", () =>
    api(repoSkillPath(r.name), { method: "DELETE" }), { keep: true });
  if (shown) toast(`The tasks in ${r.name} no longer follow a skill`);
}

/** Offers to learn linked repository `name` right after it is linked, as nothing tells its
 * tasks yet how it is laid out, built and checked. */
async function offerRepoSkill(name) {
  const r = github?.repos?.find((repo) => repo.name === name);
  if (!r || r.skill || r.skill_draft) return;
  const ok = await confirmDialog({
    title: `Learn ${r.slug}?`,
    body: "Your model can read its README, contributing guide, AGENTS.md, build and CI files and folder layout, read-only, and draft a skill for the tasks in this folder: its layout, how to build and test, its conventions and what not to touch. Nothing uses it until you review and save it.",
    confirm: "Draft a skill",
    irreversible: true,
    focusFallback: () => $("#link-repo-btn"),
  });
  if (ok) openRepoSkill(r, $("#link-repo-btn"), { draft: true });
}

function initRepoSkill() {
  $("#repo-skill-form").addEventListener("submit", saveRepoSkill);
  $("#repo-skill-draft").addEventListener("click", draftRepoSkill);
  $("#repo-skill-discard").addEventListener("click", discardRepoSkillDraft);
  $("#repo-skill-remove").addEventListener("click", stopRepoSkill);
  $("#repo-skill-cancel").addEventListener("click", () => $("#repo-skill-dialog").close());
  $("#repo-skill-to").addEventListener("change", retargetRepoSkill);
  $("#repo-skill-name").addEventListener("input", retargetRepoSkill);
  $("#repo-skill-text").addEventListener("input", () => {
    clearTimeout(repoSkill.diffTimer);
    repoSkill.diffTimer = setTimeout(showRepoSkillChanges, 300);
  });
  // Back to the button that opened it, drawn again by then if the card was: found by its folder.
  $("#repo-skill-dialog").addEventListener("close", () => {
    clearTimeout(repoSkill.diffTimer);
    const name = repoSkill.repo?.name ?? "";
    const back = repoSkill.opener?.isConnected ? repoSkill.opener
      : document.querySelector(`#github [data-repo-skill="${CSS.escape(name)}"]`);
    repoSkill.opener = null;
    (back ?? $("#link-repo-btn"))?.focus({ preventScroll: Boolean(back) });
  });
}

// ---------- Development lessons (#1550) ----------
// What your model learned from a linked repository's merged pull requests, for its development
// skill (GET /api/repos/{name}/lessons): the lessons waiting for a lessons pull request, those
// in the open one, linked, and those its owner rejected, each with its evidence, the switch
// that turns them on or off (PUT), who merges its lessons pull requests (#2462), and whether the
// boss repairs them by itself (#2889). Nothing
// here applies a lesson: the boss proposes them by pull request, which merges as that setting
// says. Lesson text and evidence show as plain text.

const repoLessons = {
  /// The linked repository the dialog shows (from /api/github), and the button that opened it.
  repo: null,
  opener: null,
  /// What the API answered for it last; null until it does.
  shown: null,
  /// Whether the dialog loads, the folders whose switch saves now, those whose merge setting
  /// does (#2462), and those whose repair setting does (#2889).
  loading: false,
  saving: new Set(),
  savingMerge: new Set(),
  savingRepairs: new Set(),
  /// How many saves of each folder's lessons run now, and the folders whose saves overlapped.
  putting: new Map(),
  overlapped: new Set(),
  /// Answers older than the last request for the dialog are dropped.
  seq: 0,
};

/** How many lessons waiting open a lessons pull request (PROPOSE_AT in
 * src/repo_lessons/proposals.rs; the API doesn't say). */
const REPO_LESSONS_PROPOSE_AT = 5;

/** Where the API keeps linked repository `name`'s development lessons. */
const repoLessonsPath = (name) => `/api/repos/${encodeURIComponent(name)}/lessons`;

/** Whether the dialog is open on linked repository `r`'s lessons. */
function repoLessonsShows(r) {
  return $("#repo-lessons-dialog").open && repoLessons.repo?.name === r.name;
}

/** Opens the development lessons of linked repository `r`, from `opener`. */
async function openRepoLessons(r, opener) {
  prepareDialog("#repo-lessons-dialog");
  const seq = ++repoLessons.seq;
  Object.assign(repoLessons, { repo: r, opener, shown: null, loading: true });
  $("#repo-lessons-h").textContent = `Development lessons of ${r.slug}`;
  $("#repo-lessons-error").textContent = "";
  $("#repo-lessons-merge-error").textContent = "";
  $("#repo-lessons-repairs-error").textContent = "";
  $("#repo-lessons-on-why").textContent = "";
  $("#repo-lessons-list").replaceChildren(el("p", { class: "muted small", text: "Loading the lessons…" }));
  syncRepoLessonsSwitch();
  $("#repo-lessons-dialog").showModal();
  let shown;
  try {
    shown = await api(repoLessonsPath(r.name));
  } catch (err) {
    if (seq !== repoLessons.seq) return;
    repoLessons.loading = false;
    syncRepoLessonsSwitch();
    $("#repo-lessons-list").replaceChildren();
    $("#repo-lessons-error").textContent = err.message;
    return;
  }
  if (seq !== repoLessons.seq) return;
  repoLessons.loading = false;
  renderRepoLessons(shown);
  if (repoLessonsShows(r)) $("#repo-lessons-on").focus();
}

/** Shows the switch as the dialog's lessons are: on or off, or what it is doing. */
function syncRepoLessonsSwitch() {
  const { repo: r, shown, loading } = repoLessons;
  const saving = Boolean(r && repoLessons.saving.has(r.name));
  const button = $("#repo-lessons-on");
  button.disabled = saving || loading || !shown;
  button.setAttribute("aria-checked", String(Boolean(shown?.on)));
  const said = saving ? "Saving…" : loading ? "Loading…" : !shown ? "" : shown.on ? "On" : "Off";
  const line = $("#repo-lessons-on-state");
  if (line.textContent !== said) line.textContent = said;
  syncRepoLessonsMerge();
}

/** Shows the merge setting as the dialog's repository has it, or that it saves (#2462). */
function syncRepoLessonsMerge() {
  const { repo: r, shown, loading } = repoLessons;
  const saving = Boolean(r && repoLessons.savingMerge.has(r.name));
  const select = $("#repo-lessons-merge");
  select.disabled = saving || loading || !shown;
  if (shown?.merge && !saving) select.value = shown.merge;
  const said = saving ? "Saving…" : loading ? "Loading…" : "";
  const line = $("#repo-lessons-merge-state");
  if (line.textContent !== said) line.textContent = said;
  syncRepoLessonsRepairs();
}

/** Shows the repair setting as the dialog's repository has it, or that it saves (#2889). */
function syncRepoLessonsRepairs() {
  const { repo: r, shown, loading } = repoLessons;
  const saving = Boolean(r && repoLessons.savingRepairs.has(r.name));
  const select = $("#repo-lessons-repairs");
  select.disabled = saving || loading || !shown;
  if (shown?.repairs && !saving) select.value = shown.repairs;
  const said = saving ? "Saving…" : loading ? "Loading…" : "";
  const line = $("#repo-lessons-repairs-state");
  if (line.textContent !== said) line.textContent = said;
}

/** Shows `shown`, what the API answers for the dialog's repository: whether its lessons are on,
 * why none are gathered while it keeps no skills, and its lessons by state, each with its
 * evidence. */
function renderRepoLessons(shown) {
  repoLessons.shown = shown;
  syncRepoLessonsSwitch();
  $("#repo-lessons-on-why").replaceChildren(...(shown.skills ? [] : [
    "This repository keeps no skills in ", el("span", { class: "mono", text: ".proofkin/skills/" }),
    " yet, so nothing is gathered: lessons go into its development skill. Propose one first, from Learn this repository.",
  ]));
  const lessons = shown.lessons ?? [];
  const items = (state) => lessons.filter((lesson) => lesson.state === state)
    .map((lesson) => repoLessonItem(lesson, shown.repository));
  const waiting = items("waiting");
  const proposed = items("in_pull_request");
  const rejected = items("rejected");
  const groups = [];
  if (waiting.length) {
    groups.push(repoLessonsGroup("waiting", "Waiting", repoLessonsWait(shown, lessons), waiting));
  }
  if (shown.pull_request) {
    groups.push(repoLessonsGroup("proposed", "In the open pull request", repoLessonsPull(shown), proposed,
      repoLessonsWorkers(shown)));
  }
  if (rejected.length) {
    groups.push(repoLessonsGroup("rejected", "Rejected", ["They are never proposed again."], rejected));
  }
  $("#repo-lessons-list").replaceChildren(...[repoLessonsNoRoom(shown)].filter(Boolean), ...(groups.length ? groups
    : [el("p", { class: "muted small", text: repoLessonsEmpty(shown) })]));
}

/** That the boss couldn't make room in the development skill of the dialog's repository
 * (`shown`): how many attempts failed in a row, why the last did and when the next may start
 * (#4732). Null while none failed. */
function repoLessonsNoRoom(shown) {
  const failures = shown.compaction_failures;
  if (!failures?.failed) return null;
  const { failed, why, next_unix: next } = failures;
  const count = failed === 1
    ? "The boss's last attempt to make room in the development skill failed"
    : `The boss's last ${failed} attempts to make room in the development skill failed`;
  const reason = /[.!?…]$/.test(why) ? why : `${why}.`;
  const when = next * 1000 > Date.now() ? `after ${stamp(next * 1000)}` : "at its next check";
  return el("p", { class: "small", "data-repo-lessons-no-room": "" },
    el("strong", { text: "Warning: " }),
    `${count}. ${failed === 1 ? "The reason" : "The last reason"}: ${reason} It tries again ${when}, or sooner if the skill changes on the linked branch.`);
}

/** A group of the dialog's lessons: `title` with how many, then `note` (text and links),
 * `extra` if any, and the lessons' `items`. */
function repoLessonsGroup(id, title, note, items, extra = null) {
  const heading = `repo-lessons-${id}-h`;
  return el("section", { class: "repo-lessons-group", "aria-labelledby": heading },
    el("h3", { id: heading, text: `${title} (${items.length})` }),
    el("p", { class: "small" }, ...note),
    extra,
    items.length ? el("ul", { class: "repo-lessons-items" }, ...items) : null);
}

/** Who could repair the dialog's repository's open lessons pull request (`shown`), while it
 * needs a repair (#2854): each connected peer that shares a folder linked to the repository,
 * named with whether it may or the first condition it misses, in the agent's words. One that
 * its owner may confirm says so first, but only while Address now… can run a round (#3995).
 * Null while it needs none. */
function repoLessonsWorkers(shown) {
  if (!shown.pull_request?.repair_needed) return null;
  const said = (w) => (w.confirm && lessonsRepairWanted(shown)
    ? w.said.replace("isn't yours: ", "isn't yours: Address now… runs one round on it, after you confirm; or ")
    : w.said);
  const workers = (shown.workers ?? []).filter((w) => w.misses !== "no_folder");
  if (!workers.length) {
    return el("p", { class: "muted small", "data-repo-lessons-workers": "" },
      "No connected peer shares a folder linked to it: share one with pull request steps on from your own peer.");
  }
  return el("div", { "data-repo-lessons-workers": "" },
    el("p", { class: "small", id: "repo-lessons-workers-h", text: "Who could repair it:" }),
    el("ul", { class: "repo-lessons-workers", "aria-labelledby": "repo-lessons-workers-h" },
      ...workers.map((w) => el("li", { class: "small" }, el("strong", { text: peerShown(w.name) }), ` ${said(w)}`))));
}

/** What the lessons waiting for the dialog's repository (`shown`, its `lessons`) wait for. */
function repoLessonsWait(shown, lessons) {
  if (!shown.on) return ["Nothing is proposed while development lessons are off."];
  if (!shown.skills) return ["Nothing is proposed while the repository keeps no development skill."];
  const pull = shown.pull_request;
  if (pull) return [`They wait until pull request #${pull.number} merges or closes: one lessons pull request is open at a time.`];
  const waiting = lessons.filter((lesson) => lesson.state === "waiting");
  if (waiting.length >= REPO_LESSONS_PROPOSE_AT) return ["Enough wait: the boss proposes them in one pull request at its next check."];
  const oldest = Math.min(...waiting.map((lesson) => lesson.at_unix));
  return [`The boss proposes them in one pull request once ${REPO_LESSONS_PROPOSE_AT} wait, or once one has waited a week: the oldest was kept ${stamp(oldest * 1000)}.`];
}

/** What the dialog says of the open lessons pull request of its repository (`shown`), linked,
 * and why it waits to merge. */
function repoLessonsPull(shown) {
  const pull = shown.pull_request;
  const waiting = lessonsWaitSaid(shown);
  const name = `Pull request #${pull.number}`;
  return [
    repoLessonsLink(pull.url, name, `${name} of ${shown.repository} on GitHub`) ?? name,
    " adds them to ", el("span", { class: "mono", text: pull.file }), `, opened ${stamp(pull.at_unix * 1000)}. `,
    "Review it on GitHub: edit a line to keep its lesson in your words, or remove it to reject the lesson. Closing it without merging rejects them all.",
    ...(waiting ? [` Its merge: ${waiting}.`] : []),
  ];
}

/** A link to `url` that opens a new tab, saying `text` (`label` to screen readers); null when
 * `url` isn't a web address. */
function repoLessonsLink(url, text, label) {
  return /^https?:\/\//i.test(url ?? "") ? externalLink(url, text, label) : null;
}

/** Lesson `lesson` of repository `slug` as the dialog lists it: its text, then its evidence and
 * when it was kept, and for a rejected one where and why. */
function repoLessonItem(lesson, slug) {
  const evidence = (lesson.evidence ?? []).flatMap((cited, i) => [i ? "; " : "Evidence: ", ...repoLessonEvidence(cited)]);
  const kept = `Kept ${stamp(lesson.at_unix * 1000)}.`;
  return el("li", { class: "repo-lesson" },
    el("p", { class: "repo-lesson-text", text: lesson.text }),
    el("p", { class: "muted small" }, ...(evidence.length ? [...evidence, `. ${kept}`] : [kept])),
    lesson.state === "rejected" ? el("p", { class: "muted small" }, ...repoLessonRejected(lesson, slug)) : null);
}

/** A piece of a lesson's evidence in words: its pull request, its round (ci-1: the first CI-fix
 * round; review-1: the first review round; check-1: the first check a step fixed between its
 * attempts) and its commit's first 10 characters, the whole commit in their tooltip. */
function repoLessonEvidence(cited) {
  const [, kind, n] = /^(ci|review|check)-(\d+)$/.exec(cited.round ?? "") ?? [];
  const round = kind === "ci" ? `CI-fix round ${n}`
    : kind === "review" ? `review round ${n}`
    : kind === "check" ? `check ${n} fixed between attempts`
    : `round ${cited.round}`;
  const said = `#${cited.pull_request} ${round}`;
  if (!cited.commit) return [said];
  return [`${said}, commit `, el("span", { class: "mono", title: cited.commit, text: cited.commit.slice(0, 10) })];
}

/** Where and why `lesson` of repository `slug` was rejected: its lessons pull request, linked. */
function repoLessonRejected(lesson, slug) {
  const why = lesson.why ? `: ${lesson.why}.` : ".";
  const number = /\/pull\/(\d+)\/?$/.exec(lesson.pull_request ?? "")?.[1];
  const link = number ? repoLessonsLink(lesson.pull_request, `#${number}`, `Pull request #${number} of ${slug} on GitHub`) : null;
  return link ? ["Rejected in ", link, why] : [`Rejected${why}`];
}

/** What the dialog says while the repository (`shown`) has no lessons. */
function repoLessonsEmpty(shown) {
  if (!shown.on) return "No lessons. Turn development lessons on for your model to learn from this repository's merged pull requests.";
  if (!shown.skills) return "No lessons yet.";
  return "No lessons yet. Once one of this repository's pull requests merges after a CI-fix or review round, or a check fixed between attempts, your model keeps what it teaches here, with its evidence.";
}

/** Saves `change` to linked repository `r`'s lessons, and shows what the API answers while the
 * dialog shows them, `saving` (the folders whose setting saves) without `r` by then. Its switch
 * and settings save at once, and their answers may come back out of order: once the last of
 * saves that overlapped ends, the dialog shows what is saved then, not an older answer. */
async function saveRepoLessons(r, change, saving) {
  const { putting, overlapped } = repoLessons;
  putting.set(r.name, (putting.get(r.name) ?? 0) + 1);
  if (putting.get(r.name) > 1) overlapped.add(r.name);
  try {
    const answer = await api(repoLessonsPath(r.name), { method: "PUT", body: JSON.stringify(change) });
    if (repoLessonsShows(r)) {
      // A load that started before it saved would show it as it was.
      repoLessons.seq += 1;
      repoLessons.loading = false;
      saving.delete(r.name);
      renderRepoLessons(answer);
    }
  } finally {
    const left = putting.get(r.name) - 1;
    if (left) {
      putting.set(r.name, left);
    } else {
      putting.delete(r.name);
      if (overlapped.delete(r.name)) await reloadRepoLessons(r);
    }
  }
}

/** Shows what is saved of linked repository `r`'s lessons, while the dialog shows them; when
 * that fails, it shows what it did. */
async function reloadRepoLessons(r) {
  if (!repoLessonsShows(r)) return;
  const seq = ++repoLessons.seq;
  let shown;
  try {
    shown = await api(repoLessonsPath(r.name));
  } catch {
    return;
  }
  if (seq === repoLessons.seq && repoLessonsShows(r)) renderRepoLessons(shown);
}

/** Turns development lessons on or off for the dialog's repository, as its switch asks. The
 * switch says "Saving…" meanwhile; a refusal shows under it in the server's words, the switch
 * staying as it was. */
async function switchRepoLessons() {
  const { repo: r, shown } = repoLessons;
  if (!r || !shown || repoLessons.loading || repoLessons.saving.has(r.name)) return;
  repoLessons.saving.add(r.name);
  $("#repo-lessons-error").textContent = "";
  syncRepoLessonsSwitch();
  try {
    await saveRepoLessons(r, { on: !shown.on }, repoLessons.saving);
  } catch (err) {
    if (repoLessonsShows(r)) $("#repo-lessons-error").textContent = err.message;
    else toast(err.message, "error");
  } finally {
    repoLessons.saving.delete(r.name);
    syncRepoLessonsSwitch();
    // Disabled while it saved, the switch may have lost the focus.
    if (repoLessonsShows(r) && !$("#repo-lessons-dialog").contains(document.activeElement)) $("#repo-lessons-on").focus();
  }
}

/** Sets who merges the dialog's repository's lessons pull requests, as its select asks
 * (#2462). It says "Saving…" meanwhile; a refusal shows under it in the server's words, the
 * select going back to what is saved. */
async function setRepoLessonsMerge() {
  const { repo: r, shown } = repoLessons;
  const merge = $("#repo-lessons-merge").value;
  if (!r || !shown || repoLessons.loading || repoLessons.savingMerge.has(r.name) || merge === shown.merge) return;
  repoLessons.savingMerge.add(r.name);
  $("#repo-lessons-merge-error").textContent = "";
  syncRepoLessonsMerge();
  try {
    await saveRepoLessons(r, { merge }, repoLessons.savingMerge);
  } catch (err) {
    if (repoLessonsShows(r)) $("#repo-lessons-merge-error").textContent = err.message;
    else toast(err.message, "error");
  } finally {
    repoLessons.savingMerge.delete(r.name);
    syncRepoLessonsMerge();
    if (repoLessonsShows(r) && !$("#repo-lessons-dialog").contains(document.activeElement)) $("#repo-lessons-merge").focus();
  }
}

/** Sets whether the boss repairs the dialog's repository's lessons pull requests by itself, as
 * its select asks (#2889): automatic, ask (only on Address now) or off. It says "Saving…"
 * meanwhile; a refusal shows under it in the server's words, the select going back to what is
 * saved. */
async function setRepoLessonsRepairs() {
  const { repo: r, shown } = repoLessons;
  const repairs = $("#repo-lessons-repairs").value;
  if (!r || !shown || repoLessons.loading || repoLessons.savingRepairs.has(r.name) || repairs === shown.repairs) return;
  repoLessons.savingRepairs.add(r.name);
  $("#repo-lessons-repairs-error").textContent = "";
  syncRepoLessonsRepairs();
  try {
    await saveRepoLessons(r, { repairs }, repoLessons.savingRepairs);
  } catch (err) {
    if (repoLessonsShows(r)) $("#repo-lessons-repairs-error").textContent = err.message;
    else toast(err.message, "error");
  } finally {
    repoLessons.savingRepairs.delete(r.name);
    syncRepoLessonsRepairs();
    if (repoLessonsShows(r) && !$("#repo-lessons-dialog").contains(document.activeElement)) $("#repo-lessons-repairs").focus();
  }
}

function initRepoLessons() {
  $("#repo-lessons-on").addEventListener("click", switchRepoLessons);
  $("#repo-lessons-merge").addEventListener("change", setRepoLessonsMerge);
  $("#repo-lessons-repairs").addEventListener("change", setRepoLessonsRepairs);
  $("#repo-lessons-close").addEventListener("click", () => $("#repo-lessons-dialog").close());
  // Back to the button that opened it, drawn again by then if the card was: found by its folder.
  $("#repo-lessons-dialog").addEventListener("close", () => {
    const name = repoLessons.repo?.name ?? "";
    const back = repoLessons.opener?.isConnected ? repoLessons.opener
      : document.querySelector(`#github [data-repo-lessons="${CSS.escape(name)}"]`);
    repoLessons.opener = null;
    (back ?? $("#link-repo-btn"))?.focus({ preventScroll: Boolean(back) });
  });
}
