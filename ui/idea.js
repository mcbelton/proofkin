// From an idea (#1047): New from an idea, the flows in Tasks, and a flow's page with its
// stages, their plans, documents and approvals. Plain JS; text only through textContent.
"use strict";

const ideaState = {
  flows: [],
  loadSeq: 0,
  /// The flow the page shows, and the button that opened it.
  open: null,
  opener: null,
  /// What runs now, by key ("pause", "redo-1", "answer-0"…), and the inline errors.
  busy: new Set(),
  errors: new Map(),
  /// What the owner typed in a stage's note boxes, kept across redraws.
  notes: new Map(),
  creating: false,
  /// The field New from an idea's error is about: marked invalid, described by it.
  flagged: null,
  /// The owner's last picks in New from an idea, by key, while the browser refuses its storage
  /// (see ideaLastPick).
  unsaved: new Map(),
  /// Whether the owner picked the peer or squad by hand since opening New from an idea: the
  /// folder's conventions then don't move it to their squad.
  peerByHand: false,
  /// What New from an idea filled in Test and Lint for the folder: a value other than these is
  /// one the owner named.
  checkDefaults: { test: "", lint: "" },
  /// The knowledge topics the owner checked (true) or unchecked (false) in New from an idea, by
  /// name: the others are unchecked.
  knowledgeByHand: new Map(),
  /// The last check of New from an idea's choices: only its answer is shown.
  checkSeq: 0,
  /// The preview Next built: the first stage's plan as its playbook gives it (`original`) and
  /// as the owner left it (`text`), and whether its last check passed for that text.
  preview: null,
  previewSeq: 0,
  planTimer: null,
};

const IDEA_STATUS = {
  waiting: ["waiting", "Waiting"],
  running: ["running", "Running"],
  approving: ["waiting", "Needs you"],
  approved: ["done", "Approved"],
  rejected: ["failed", "Rejected"],
  failed: ["failed", "Failed"],
};

const IDEA_FLOW_STATUS = {
  running: ["running", "Running"],
  approving: ["waiting", "Needs you"],
  paused: ["waiting", "Paused"],
  rejected: ["failed", "Rejected"],
  failed: ["failed", "Failed"],
  done: ["done", "Done"],
};

/** Loads the flows: Tasks lists them, and the open page shows its flow again. */
async function loadIdeas() {
  const seq = ++ideaState.loadSeq;
  try {
    const { ideas } = await api("/api/ideas");
    if (seq !== ideaState.loadSeq) return;
    ideaState.flows = ideas ?? [];
    renderIdeas();
    if ($("#idea-dialog").open) renderIdeaPage();
  } catch (err) {
    if (seq === ideaState.loadSeq && !authLost) toast(err.message, "error");
  }
}

/** A flow changed, or the approvals did (a stage's request comes or goes). */
function onIdeasEvent() {
  loadIdeas();
}

function ideaOf(id) {
  return ideaState.flows.find((f) => f.id === id) ?? null;
}

function ideaStatus(table, status) {
  return table[status] ?? ["waiting", status];
}

function renderIdeas() {
  const flows = ideaState.flows;
  $("#ideas-count").textContent = flows.length || "";
  // Its toolbar (ui/pane-sections.js) sorts them; each card carries what the find bar reads.
  const shown = typeof paneSectionShow === "function" ? paneSectionShow("ideas", flows, renderIdeas) : flows;
  const found = (f) => {
    const node = ideaNode(f);
    const [cls] = ideaStatus(IDEA_FLOW_STATUS, f.status);
    return typeof paneFindTag === "function" ? paneFindTag(node, paneFindIdeaRecord(f, cls)) : node;
  };
  $("#ideas-list").replaceChildren(...shown.map(found));
}

/** A flow in Tasks: its title, where it is, and Open. */
function ideaNode(f) {
  const head = `idea-item-${f.id}`;
  const [cls, word] = ideaStatus(IDEA_FLOW_STATUS, f.status);
  return el("li", { class: "task idea-item", id: head },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", id: `${head}-h`, text: `${f.id}: ${f.title}` }),
      el("span", { class: `tag ${cls}`, "data-wait": f.status === "approving" ? "person" : null, text: word })),
    el("p", { class: "task-meta" },
      `${f.summary} · ${f.peer}:${f.folder} · started `,
      el("time", { text: stamp(f.created_unix * 1000) })),
    el("div", { class: "task-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-describedby": `${head}-h`,
        onclick: (e) => openIdea(f.id, e.currentTarget),
      }, "Open")));
}

// ---------- New from an idea ----------

const IDEA_SQUAD_HOW = "make one with New squad under Settings › Peers and allowlist, or run proofkin squad create NAME --member PEER, with a peer that runs coding tasks and shares a folder you may edit.";

/** Puts `text` in `node` after what it is in words ("Warning: ", "Error: "), so its color never
 * says it alone; empty `text` empties it. */
function ideaWord(node, kind, text) {
  node.replaceChildren(...(text ? [el("strong", { text: `${kind}: ` }), ...wholeWords(text)] : []));
}

/** Says `text` in the dialog's error and marks `field`, the one it is about, invalid, its
 * aria-describedby naming the error, so a screen reader says why as the field gets the focus
 * (`own`: the field's own error, which it names already, says the same). The field marked
 * before is unmarked; empty `text` only clears. */
function ideaSay(text, field = null, own = false) {
  ideaWord($("#idea-new-error"), "Error", text);
  const before = ideaState.flagged;
  if (before) {
    // A field whose own error still says why stays invalid.
    if (!$(`#${before.id}-error`)?.textContent) before.removeAttribute("aria-invalid");
    ideaDescribedBy(before, false);
  }
  ideaState.flagged = text && field ? field : null;
  if (!ideaState.flagged) return;
  field.setAttribute("aria-invalid", "true");
  if (!own) ideaDescribedBy(field, true);
}

/** Adds the dialog's error to `field`'s aria-describedby (`on`), or takes it off. */
function ideaDescribedBy(field, on) {
  const ids = (field.getAttribute("aria-describedby") ?? "").split(" ").filter((id) => id && id !== "idea-new-error");
  if (on) ids.push("idea-new-error");
  if (ids.length) field.setAttribute("aria-describedby", ids.join(" "));
  else field.removeAttribute("aria-describedby");
}

/** Whether the dialog holds what the owner typed or attached: a field's text, images or
 * documents with the problem, or the first stage's plan as they edited it. */
function ideaTyped() {
  const fields = ["#idea-problem", "#idea-users", "#idea-constraints", "#idea-repo", "#idea-repo-owner"];
  if (fields.some((id) => $(id).value.trim()) || ideaNamedChecks().length || ideaKnowledgeChanged()) return true;
  const images = ideaImages();
  if (images && (images.count() || images.attachments())) return true;
  const p = ideaState.preview;
  return Boolean(p) && $("#idea-preview-plan").value !== p.original;
}

/** Escape, the browser's own close request or a click on the backdrop (guardDialog): whether to
 * close. With something typed it asks first, so it never goes out of sight without a word. */
function ideaAskClose() {
  if (!ideaTyped()) return true;
  return confirmDialog({
    title: "Close New from an idea?",
    body: "What you typed stays in it while this tab is open, and shows again when you open New from an idea. Reloading or closing the tab loses it. Nothing has started.",
    confirm: "Close New from an idea",
    focusFallback: () => $("#idea-new-submit"),
  });
}

/** The folders of a peer's that its model may edit, besides its data folder. */
function ideaEditable(peer) {
  return (peer.shares ?? []).filter((s) => s.name !== "data" && s.access !== "read-only");
}

/** A digital worker of yours for Microsoft 365 work (such as m365-reader): it uses your Work IQ
 * and shares no repository with you, so it doesn't run coding steps. */
function ideaM365Worker(peer) {
  const shares = peer.shares ?? [];
  const workiq = peer.chat_workiq || shares.some((s) => s.mcp?.includes("workiq"));
  return Boolean(peer.owner) && workiq && !shares.some((s) => s.name !== "data" && s.repo);
}

/** Whether a connected peer runs coding steps: it runs tasks and isn't a Microsoft 365 worker. */
function ideaCodes(peer) {
  return Boolean(peer.capabilities?.length) && !ideaM365Worker(peer);
}

/** "offline" or "paused" when the peer takes no new work now, else null. */
function ideaAway(peer) {
  if (peer.availability?.standby) return "offline";
  return peer.paused || peerReportsPause(peer) ? "paused" : null;
}

/** The connected members of `squad` that can do a flow's work in a folder they share. */
function ideaSquadWorkers(squad) {
  const names = new Set(squad.members.map((m) => m.name));
  return (state.peers ?? []).filter((p) => (squad.built_in || names.has(p.name))
    && ideaCodes(p) && ideaEditable(p).length);
}

/** Why a squad whose members can do the work takes none now: when every one of them is away. */
function ideaSquadAway(workers) {
  const away = workers.map(ideaAway);
  if (!away.every(Boolean)) return null;
  return away.includes("paused") ? "paused" : "offline";
}

/** The peers and squads that can do a flow's work: connected coding peers that share a folder
 * they may edit or link a new repository for you, then the squads with a member that can.
 * Each has its `value`, `name`, the `members` that do the work, and `away` when they can't
 * take it now. */
function ideaChoices() {
  const peers = (state.peers ?? []).filter((p) => ideaCodes(p) && (ideaEditable(p).length || p.new_repo === true))
    .map((p) => ({ value: p.name, name: p.name, peer: p, members: [p], away: ideaAway(p) }));
  const squads = (state.squads ?? []).map((q) => ({ q, members: ideaSquadWorkers(q) }))
    .filter(({ members }) => members.length)
    .map(({ q, members }) => ({ value: `#${q.name}`, name: `#${q.name}`, squad: q, members, away: ideaSquadAway(members) }));
  return { peers, squads };
}

function ideaChoice(value) {
  const { peers, squads } = ideaChoices();
  return [...peers, ...squads].find((c) => c.value === value) ?? null;
}

/** An option of a choice, its name marked when it takes no work now. */
function ideaOption(c, label = c.name) {
  return el("option", { value: c.value, title: c.title ?? null, text: c.away ? `${label} (${c.away})` : label });
}

/** Where the browser keeps New from an idea's last picks: null when it refuses. */
function ideaStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** The key of the owner's last pick of `field` ("peer", "folder", "reviewers"), for the page's
 * profile: each profile keeps its own. */
function ideaPickKey(field) {
  const profile = document.querySelector('meta[name="proofkin-profile"]')?.getAttribute("content") ?? "";
  return `proofkin-idea-pick:${profile}:${field}`;
}

/** The owner's last pick of `field` in New from an idea, kept by the browser for the profile
 * (for the page's life when it refuses its storage); null when none. */
function ideaLastPick(field) {
  const key = ideaPickKey(field);
  const storage = ideaStorage();
  if (storage) {
    try {
      return storage.getItem(key) || null;
    } catch {
      // Refused now: what this page kept, below.
    }
  }
  return ideaState.unsaved.get(key) ?? null;
}

/** Keeps `value` as the owner's last pick of `field` (see ideaLastPick). */
function ideaRememberPick(field, value) {
  const key = ideaPickKey(field);
  ideaState.unsaved.set(key, value);
  try {
    ideaStorage()?.setItem(key, value);
  } catch {
    // Refused: the page keeps it while it is open.
  }
}

/** Fills `select` with `groups` ([label, choices]), picking the first of `preferred` that isn't
 * away now, else the first that isn't. It never picks one that is away: with none to pick,
 * `none` says so in an empty first option. */
function ideaFillSelect(select, groups, none, preferred = []) {
  const all = groups.flatMap(([, choices]) => choices);
  const ready = all.filter((c) => !c.away);
  const pick = preferred.map((value) => ready.find((c) => c.value === value)).find(Boolean)
    ?? ready[0];
  select.replaceChildren(
    ...(pick ? [] : [el("option", { value: "", text: none })]),
    ...groups.filter(([, choices]) => choices.length)
      .map(([label, choices]) => el("optgroup", { label }, ...choices.map((c) => ideaOption(c, c.label)))));
  select.value = pick?.value ?? "";
  return all;
}

/** Peer or squad: the owner's last pick, then the folder's conventions' squad (see
 * ideaFollowConventions). */
function ideaFillPeers() {
  const { peers, squads } = ideaChoices();
  const all = ideaFillSelect($("#idea-peer"), [["Peers", peers], ["Squads", squads]],
    peers.length || squads.length ? "Pick a peer or squad" : "No peer or squad can do the work",
    [ideaLastPick("peer")]);
  ideaWord($("#idea-peer-note"), "Warning", !all.length
    ? "None of your connected peers can do the work: connect a peer that runs Copilot, Claude or Codex and shares a folder you may edit, or make a squad with one. Microsoft 365 workers don't run coding steps."
    : all.every((c) => c.away)
      ? "Every peer and squad that can do the work is paused or offline: pick one, and the work waits for it."
      : "");
  ideaFillReviewers();
  ideaFillFolders();
}

const IDEA_REVIEWERS_HINT = "The squad whose member reviews the implementation: one of yours with a connected member that can do the work.";

/** The reviewers: the squads with a member that can do the work, the owner's last pick first,
 * then `qa` when it can. Each says how many members it has and how many are connected; their
 * names are in its title and, for the one picked, in the field's hint. */
function ideaFillReviewers() {
  const squads = ideaChoices().squads.map((c) => {
    const members = c.squad.members;
    const connected = members.filter((m) => m.online).length;
    return {
      ...c,
      value: c.squad.name,
      label: c.squad.built_in
        ? `${c.name} (every peer on your allowlist)`
        : `${c.name} (${nOf(members.length, "member")}, ${connected} connected)`,
      title: members.map((m) => m.name).join(", "),
    };
  });
  const all = ideaFillSelect($("#idea-reviewers"), [["Squads", squads]],
    squads.length ? "Pick a squad" : "No squad can review",
    [ideaLastPick("reviewers"), "qa", ...squads.filter((c) => !c.squad.built_in).map((c) => c.value)]);
  ideaWord($("#idea-reviewers-note"), "Warning", all.length ? "" : `No squad of yours has a connected member that can review the work: ${IDEA_SQUAD_HOW}`);
  ideaReviewersHint();
}

/** The reviewers' hint, naming the members of the squad picked. */
function ideaReviewersHint() {
  const picked = (state.squads ?? []).find((q) => q.name === $("#idea-reviewers").value);
  const members = picked && !picked.built_in && picked.members.length
    ? ` Members of #${picked.name}: ${picked.members.map((m) => m.name).join(", ")}.`
    : "";
  $("#idea-reviewers-hint").textContent = `${IDEA_REVIEWERS_HINT}${members}`;
}

function ideaFillFolders() {
  const select = $("#idea-folder");
  const before = select.value || ideaLastPick("folder");
  const choice = ideaChoice($("#idea-peer").value);
  // A squad's: the folders its members share, taking pull request steps when each one's does.
  const byName = new Map();
  for (const p of choice?.members ?? []) {
    for (const s of choice.squad ? ideaEditable(p) : (p.shares ?? []).filter((f) => f.name !== "data")) {
      const seen = byName.get(s.name);
      byName.set(s.name, { name: s.name, pull_requests: Boolean(s.pull_requests) && (seen?.pull_requests ?? true) });
    }
  }
  const folders = [...byName.values()];
  select.replaceChildren(...folders.map((s) => el("option", {
    value: s.name,
    text: s.pull_requests ? `${s.name} (takes pull requests)` : s.name,
  })));
  if (folders.some((s) => s.name === before)) select.value = before;
  const share = folders.find((s) => s.name === select.value);
  ideaWord($("#idea-folder-note"), "Warning", !choice
    ? ""
    : !folders.length
      ? "This peer shares no folder with you besides its data folder: pick another peer, or make a new repository."
      : share && !share.pull_requests
        ? "This folder doesn't take pull request steps: each stage's work stays on its plan's branches."
        : "");
  ideaFillChecks();
}

/** The picked folder as each member of the picked peer or squad shares it: none for a new
 * repository. */
function ideaFolderShares() {
  if (ideaWhere() === "new") return [];
  const folder = $("#idea-folder").value;
  if (!folder) return [];
  return (ideaChoice($("#idea-peer").value)?.members ?? [])
    .map((p) => (p.shares ?? []).find((s) => s.name === folder))
    .filter(Boolean);
}

/** The plan conventions of the picked folder's repository ({squad, verify, checks}), null when
 * it keeps none. */
function ideaConventions() {
  return ideaFolderShares().find((s) => s.conventions)?.conventions ?? null;
}

/** The picked folder's own checks: those any member that shares it runs. */
function ideaFolderChecks() {
  return [...new Set(ideaFolderShares().flatMap((s) => s.checks ?? []))];
}

/** The built-in checks, which Test and Lint take in any folder (changed among them). */
function ideaBuiltInChecks() {
  return (state.builtinChecks ?? []).map((c) => c.name);
}

/** Moves the work to the squad the picked folder's conventions name (`squad:`), unless the
 * owner picked the peer or squad by hand since opening, or that squad can't take the work in
 * the folder now. */
function ideaFollowConventions() {
  const squad = ideaConventions()?.squad?.replace(/^#/, "");
  if (!squad || ideaState.peerByHand) return;
  const value = `#${squad}`;
  const folder = $("#idea-folder").value;
  const choice = ideaChoice(value);
  if (!choice || choice.away || $("#idea-peer").value === value) return;
  if (!choice.members.some((p) => ideaEditable(p).some((s) => s.name === folder))) return;
  $("#idea-peer").value = value;
  ideaFillFolders();
}

const IDEA_CHECK_FIELDS = ["test", "lint"];

/** Test and Lint: the picked folder's conventions' `verify:` checks (the first in Test, the
 * second in Lint), else empty (test and lint), each field the owner changed kept as it is. The
 * list under them offers the folder's own checks, then the built-in ones; the hint says where
 * the defaults came from, and that tests are left to CI when the conventions say `checks: ci`. */
function ideaFillChecks() {
  const conventions = ideaConventions();
  const verify = conventions?.verify ?? [];
  const next = { test: verify[0] ?? "", lint: verify[1] ?? "" };
  for (const key of IDEA_CHECK_FIELDS) {
    const input = $(`#idea-${key}`);
    if (input.value.trim() === ideaState.checkDefaults[key]) input.value = next[key];
  }
  ideaState.checkDefaults = next;
  const own = ideaFolderChecks();
  const builtIn = ideaBuiltInChecks().filter((name) => !own.includes(name));
  $("#idea-checks-list").replaceChildren(
    ...own.map((name) => el("option", { value: name, label: "the folder's check" })),
    ...builtIn.map((name) => el("option", { value: name, label: "built-in check" })));
  const from = verify.length ? ` These come from the folder's conventions (verify: ${verify.join(", ")}).` : "";
  const ci = conventions?.checks === "ci"
    ? " Tests are left to the pull request's CI (checks: ci): the worker doesn't run the checks CI runs."
    : "";
  $("#idea-checks-hint").textContent = `The checks the implementation runs: the folder's own, or a built-in one such as changed. Empty: test and lint.${from}${ci}`;
  ideaFillKnowledge();
}

/** Knowledge: a box for each of your knowledge topics, saying where it came from. None is
 * checked until the owner checks it (#2562), and their checks stay as the folder changes. */
function ideaFillKnowledge() {
  const topics = state.knowledge ?? [];
  $("#idea-knowledge").replaceChildren(...(topics.length ? topics.map((k) => {
    const origin = k.workiq ? knowledgeOrigin(k.workiq) : null;
    const about = [origin?.text, k.tsg ? "TSG" : k.chars != null ? `${k.chars} chars` : null].filter(Boolean).join(" · ");
    return el("label", { class: "check", title: origin?.title },
      el("input", {
        type: "checkbox",
        value: k.name,
        checked: ideaState.knowledgeByHand.get(k.name) ?? false,
        onchange: (e) => ideaState.knowledgeByHand.set(k.name, e.currentTarget.checked),
      }),
      ` ${k.name}`, about ? el("span", { class: "muted small", text: ` (${about})` }) : null);
  }) : [el("p", { class: "muted small", text: "You have no knowledge topics yet." })]));
}

/** The knowledge topics checked, for the stages' spec, design and implementation steps. */
function ideaPickedKnowledge() {
  return [...$("#idea-knowledge").querySelectorAll('input[type="checkbox"]')]
    .filter((input) => input.checked)
    .map((input) => input.value);
}

/** Whether the owner checked a knowledge topic. */
function ideaKnowledgeChanged() {
  return [...ideaState.knowledgeByHand.values()].some(Boolean);
}

/** The checks the owner named in Test and Lint: those they typed, not the defaults filled in. */
function ideaNamedChecks() {
  const named = [];
  for (const key of IDEA_CHECK_FIELDS) {
    const value = $(`#idea-${key}`).value.trim();
    if (value && value !== ideaState.checkDefaults[key] && !named.includes(value)) named.push(value);
  }
  return named;
}

/** The warning under the checks: only when a check the owner named is missing, naming the
 * checks to pick instead. A default they didn't choose is never warned about. With every check
 * there, it is the agent's word on the access they need; for a new repository, on its starter. */
function ideaChecksWarning(problems) {
  const builtIn = new Set(ideaBuiltInChecks());
  const named = ideaNamedChecks().filter((c) => !builtIn.has(c));
  if (!named.length) return "";
  if (ideaWhere() === "new") return problems.checks ?? "";
  const folder = $("#idea-folder").value;
  if (!folder) return "";
  const own = ideaFolderChecks();
  const missing = named.filter((c) => !own.includes(c));
  const changed = builtIn.has("changed") ? " such as changed" : "";
  if (!missing.length) {
    const runs = IDEA_CHECK_FIELDS.map((key) => $(`#idea-${key}`).value.trim() || key);
    return runs.every((c) => builtIn.has(c) || own.includes(c)) ? problems.checks ?? "" : "";
  }
  const which = missing.join(" or ");
  return own.length
    ? `Folder '${folder}' has no check ${which}: pick one of its checks instead (${own.join(", ")}), or a built-in one${changed}.`
    : `Folder '${folder}' has no checks of its own, so no check ${which}: pick a built-in one${changed} instead, or ask its owner to add ${missing.length === 1 ? "it" : "them"} with share add --check NAME=COMMAND.`;
}

function ideaWhere() {
  return document.querySelector('input[name="idea-where"]:checked')?.value ?? "folder";
}

function ideaSyncWhere() {
  const fresh = ideaWhere() === "new";
  $("#idea-folder-field").hidden = fresh;
  for (const id of ["#idea-repo-field", "#idea-repo-starter-field", "#idea-repo-visibility-field", "#idea-repo-owner-field"]) {
    $(id).hidden = !fresh;
  }
  ideaFillChecks();
}

/** The fields the agent's check flags a choice of, in the order Start goes to them. */
const IDEA_PROBLEM_FIELDS = [["peer", "#idea-peer"], ["folder", "#idea-folder"], ["repo", "#idea-repo"], ["reviewers", "#idea-reviewers"]];

/** The choices as the check takes them: a new repository's name only when `named`, since
 * checking it asks GitHub and each peer. */
function ideaPicked(named = true) {
  const fresh = ideaWhere() === "new";
  const visibility = document.querySelector('input[name="idea-repo-visibility"]:checked')?.value ?? "private";
  return {
    peer: $("#idea-peer").value,
    folder: fresh ? null : $("#idea-folder").value,
    new_repo: fresh ? (named ? $("#idea-repo").value.trim() : "") : null,
    ...(fresh ? { starter: $("#idea-repo-starter").value, private: visibility !== "public", owner: $("#idea-repo-owner").value.trim() || null } : {}),
    reviewers: $("#idea-reviewers").value || null,
    test: $("#idea-test").value.trim() || null,
    lint: $("#idea-lint").value.trim() || null,
  };
}

/** Says next to each field why its choice can't work, in the agent's words, marking it invalid
 * while it can't (the field the dialog's error is about stays marked). */
function ideaShowProblems(problems) {
  for (const [key, id] of IDEA_PROBLEM_FIELDS) {
    ideaWord($(`${id}-error`), "Error", problems[key] ?? "");
    if (problems[key]) $(id).setAttribute("aria-invalid", "true");
    else if ($(id) !== ideaState.flagged) $(id).removeAttribute("aria-invalid");
  }
  ideaWord($("#idea-checks-note"), "Warning", ideaChecksWarning(problems));
  if (problems.reviewers) $("#idea-more").open = true;
}

/** Asks the agent whether the choices can work, as soon as one is made, and shows why not
 * next to each field (an answer to an earlier ask that comes later is dropped). Start runs
 * the same check. The problems, or null when the agent couldn't be asked. */
async function ideaCheck(named = true) {
  const seq = ++ideaState.checkSeq;
  const picked = ideaPicked(named);
  if (!picked.peer) {
    ideaShowProblems({});
    return {};
  }
  try {
    const { problems = {} } = await api("/api/ideas/check", { method: "POST", body: JSON.stringify(picked) });
    if (seq === ideaState.checkSeq) ideaShowProblems(problems);
    return problems;
  } catch (err) {
    if (seq === ideaState.checkSeq && !authLost) ideaSay(err.message);
    return null;
  }
}

/** The new repository as the owner asked for it, for the flow and for its check first. */
function ideaNewRepo(name) {
  const visibility = document.querySelector('input[name="idea-repo-visibility"]:checked')?.value ?? "private";
  return {
    starter: $("#idea-repo-starter").value,
    private: visibility !== "public",
    owner: $("#idea-repo-owner").value.trim() || null,
    name,
    folder: name,
  };
}

function openIdeaNew() {
  prepareDialog("#idea-new-dialog");
  ideaSay("");
  ideaState.peerByHand = false;
  ideaFillPeers();
  ideaSyncWhere();
  ideaFollowConventions();
  ideaImages();
  ideaShowPane(false);
  $("#idea-new-dialog").showModal();
  $("#idea-problem").focus();
  return ideaCheck();
}

/** The images sent with the idea's problem (#1401): made the first time, in place of
 * #idea-images; null on a page without it. The agent decides whether the turns that plan from
 * the idea take them as the flow starts. */
function ideaImages() {
  if (ideaImages.box) return ideaImages.box;
  const slot = $("#idea-images");
  if (!slot) return null;
  const box = imageAttacher("idea-images", { attach: true });
  slot.replaceWith(box.node);
  box.watch($("#idea-problem"));
  box.dropOn($("#idea-new-form"));
  box.onSend(() => (ideaState.preview ? ideaStart() : ideaNext()), "Start without images");
  box.note("They are kept with the flow and go to the turns that plan from the idea, never to the tracker.");
  ideaImages.box = box;
  return box;
}

const IDEA_NEXT = "Next: preview the stages";

/** Shows the dialog's fields, or (`preview`) the preview of what Start runs, with Back. The
 * header says where you are, and the body starts at its top when the pane changes. */
function ideaShowPane(preview) {
  const changed = $("#idea-preview").hidden === preview;
  $("#idea-new-fields").hidden = preview;
  $("#idea-preview").hidden = !preview;
  $("#idea-new-back").hidden = !preview;
  $("#idea-new-submit").textContent = preview ? "Start" : IDEA_NEXT;
  for (const [id, current] of [["#idea-new-step-idea", !preview], ["#idea-new-step-preview", preview]]) {
    if (current) $(id).setAttribute("aria-current", "step");
    else $(id).removeAttribute("aria-current");
  }
  if (changed) $("#idea-new-body").scrollTop = 0;
}

function ideaPreviewing() {
  return !$("#idea-preview").hidden;
}

/** Next on the fields, Start on the preview. */
function submitIdeaNew(e) {
  e.preventDefault();
  return ideaPreviewing() ? ideaStart() : ideaNext();
}

/** Says what is missing before Next or Start can go on, at the first field in the dialog's order
 * that needs something: false when one does. */
function ideaReady() {
  const stop = (text, field) => {
    ideaShowPane(false);
    ideaSay(text, $(field));
    $(field).focus();
    return false;
  };
  if (!$("#idea-problem").value.trim()) return stop("Say what problem the idea solves.", "#idea-problem");
  if (!$("#idea-peer").value) {
    return stop($("#idea-peer").querySelector("optgroup")
      ? "Pick the peer or squad that does the work."
      : "No peer or squad can do the work: connect a peer that runs coding tasks, or make a squad with one.", "#idea-peer");
  }
  const fresh = ideaWhere() === "new";
  if (!fresh && !$("#idea-folder").value) return stop("Pick a folder the peer shares, or make a new repository.", "#idea-folder");
  if (fresh && !$("#idea-repo").value.trim()) return stop("Name the new repository.", "#idea-repo");
  if (!$("#idea-reviewers").value) {
    $("#idea-more").open = true;
    return stop($("#idea-reviewers").querySelector("optgroup")
      ? "Pick the squad that reviews the implementation, under Reviewers, checks and knowledge."
      : `No squad can review the implementation: ${IDEA_SQUAD_HOW}`, "#idea-reviewers");
  }
  return true;
}

/** Stops at the first choice the agent's check says can't work, saying why at its field:
 * whether one does. */
function ideaBlocked(problems) {
  const blocked = IDEA_PROBLEM_FIELDS.find(([key]) => problems[key]);
  if (!blocked) return false;
  const [key, id] = blocked;
  ideaShowPane(false);
  ideaSay(problems[key], $(id), true);
  if (key === "reviewers") $("#idea-more").open = true;
  $(id).focus();
  return true;
}

/** The flow as the owner set it up, for its preview and for Start. */
function ideaFlowBody() {
  const fresh = ideaWhere() === "new";
  return {
    problem: $("#idea-problem").value.trim(),
    users: $("#idea-users").value,
    constraints: $("#idea-constraints").value,
    peer: $("#idea-peer").value,
    folder: fresh ? null : $("#idea-folder").value,
    new_repo: fresh ? $("#idea-repo").value.trim() : null,
    ...(fresh ? { starter: $("#idea-repo-starter").value } : {}),
    reviewers: $("#idea-reviewers").value,
    test: $("#idea-test").value.trim() || null,
    lint: $("#idea-lint").value.trim() || null,
    knowledge: ideaPickedKnowledge(),
  };
}

/** Runs without the Microsoft 365 content the plan check refused (#2562): unchecks the topics
 * `fix` takes off the steps and previews the stages again; a plan the owner edited keeps their
 * edit, less those topics. */
async function ideaRunWithout(fix) {
  await ideaBusy(async (submit) => {
    submit.textContent = "Previewing…";
    clearTimeout(ideaState.planTimer);
    ++ideaState.previewSeq;
    const dropped = fix.edits
      .filter((e) => e.do === "remove" && e.option?.startsWith("context="))
      .flatMap((e) => e.option.slice("context=".length).split(","));
    for (const name of dropped) {
      if (name !== "all") ideaState.knowledgeByHand.set(name, false);
    }
    ideaFillKnowledge();
    const before = ideaState.preview;
    const text = $("#idea-preview-plan").value;
    const edited = before && text !== before.original ? planText.applyFix(text, fix.edits) : null;
    const answer = await ideaAskPreview(edited);
    const original = answer.preview.playbook_first;
    const now = edited ?? original;
    ideaState.preview = { original, text: now, checked: now, ok: answer.check?.ok !== false };
    $("#idea-preview-plan").value = now;
    ideaRenderPreview(answer);
    $("#idea-preview-plan").focus();
  });
}

/** Runs `work(submit, images)` with the dialog's buttons busy (aria-disabled, so that they keep
 * their focus, #2670), saying what failed inline in the agent's words, with what was typed
 * kept. */
async function ideaBusy(work) {
  if (ideaState.creating) return;
  const submit = $("#idea-new-submit");
  const back = $("#idea-new-back");
  const images = ideaImages();
  ideaState.creating = true;
  const restore = markBusy(submit);
  const release = holdButtons([back]);
  images?.disable(true);
  try {
    await work(submit, images);
  } catch (err) {
    // Images the agent refused: the box says so, with Start without images.
    if (images?.failed(err)) {
      ideaShowPane(false);
      images.point();
    } else {
      ideaSay(err.message);
    }
  } finally {
    ideaState.creating = false;
    images?.disable(false);
    restore();
    release();
    submit.textContent = ideaPreviewing() ? "Start" : IDEA_NEXT;
  }
}

/** Asks the agent what Start would run, with `plan` in place of the first stage's plan. */
function ideaAskPreview(plan) {
  return api("/api/ideas/preview", { method: "POST", body: JSON.stringify({ ...ideaFlowBody(), plan }) });
}

/** Next: the same check of the choices as Start's, then the preview of the stages, their plans
 * and steps. It starts nothing. An edit of the first stage's plan made before going Back stays
 * while the choices still give the same plan. */
async function ideaNext() {
  ideaSay("");
  if (!ideaReady()) return;
  await ideaBusy(async (submit) => {
    submit.textContent = "Checking…";
    const problems = await ideaCheck(false);
    if (!problems || ideaBlocked(problems)) return;
    submit.textContent = "Previewing…";
    const before = ideaState.preview;
    const edit = before && before.text !== before.original ? before : null;
    const answer = await ideaAskPreview(null);
    const original = answer.preview.playbook_first;
    const keep = edit?.original === original;
    ideaState.preview = { original, text: original, checked: original, ok: answer.check?.ok !== false };
    $("#idea-preview-plan").value = keep ? edit.text : original;
    ideaWord($("#idea-preview-plan-note"), "Warning", edit && !keep
      ? "Your choices changed, so the first stage's plan was built again from its playbook, without your edit."
      : "");
    ideaRenderPreview(answer);
    ideaShowPane(true);
    $("#idea-preview-h").focus();
    if (keep) await ideaCheckPlan();
  });
}

/** Checks the first stage's plan as the owner left it, like any other plan, and shows the stages
 * with it (an answer to an earlier ask that comes later is dropped). */
async function ideaCheckPlan() {
  const p = ideaState.preview;
  if (!p) return;
  clearTimeout(ideaState.planTimer);
  const seq = ++ideaState.previewSeq;
  const text = $("#idea-preview-plan").value;
  p.text = text;
  $("#idea-preview-check").replaceChildren(el("p", { class: "muted", text: "Checking the plan…" }));
  let answer;
  try {
    answer = await ideaAskPreview(text === p.original ? null : text);
  } catch (err) {
    answer = { error: err.message };
  }
  if (seq !== ideaState.previewSeq) return;
  p.checked = text;
  p.ok = !answer.error && answer.check?.ok !== false;
  if (answer.error) ideaShowPlanCheck({ error: answer.error });
  else ideaRenderPreview(answer);
}

/** About how long `secs` is, in words. */
function ideaAbout(secs) {
  const minutes = Math.max(1, Math.round(secs / 60));
  if (minutes < 60) return nOf(minutes, "minute");
  const hours = Math.round(secs / 1800) / 2;
  return `${hours} ${hours === 1 ? "hour" : "hours"}`;
}

/** The preview: where the work goes, then each stage with its plans and their steps, and the
 * first stage's plan's check. */
function ideaRenderPreview({ preview, check }) {
  const fresh = ideaWhere() === "new";
  const place = fresh ? `the new repository ${preview.folder}` : `folder ${preview.folder}`;
  const lands = preview.lands
    ? "Each stage's work lands by a pull request."
    : "The folder doesn't take pull request steps: each stage's work stays on its plans' branches.";
  const made = fresh ? " Start makes the repository first, once you confirm it." : "";
  $("#idea-preview-intro").replaceChildren(...wholeWords(`Work in ${place} on ${preview.target}, reviewed by #${preview.reviewers}. ${lands} Nothing has started: no run, repository or issue is made until Start.${made}`));
  $("#idea-preview-stages").replaceChildren(...preview.stages.map(ideaPreviewStage));
  ideaShowPlanCheck(check ?? { problems: [] });
}

/** A stage of the preview: what it does, its model runs and about how long it takes, and its
 * plans with their steps. Names with a hyphen (tech-review, builder-one) stay whole on their
 * lines (wholeWords). */
function ideaPreviewStage(s, at) {
  const head = `idea-preview-stage-${at}`;
  const tries = s.most_model_runs > s.model_runs ? `, up to ${s.most_model_runs} if checks fail and steps try again` : "";
  const took = s.took
    ? `about ${ideaAbout(s.took.secs)}, going by ${nOf(s.took.runs, "recent run")}`
    : "no recent runs show how long it takes";
  return el("li", { class: "idea-stage", "aria-labelledby": `${head}-h` },
    el("h4", { id: `${head}-h` }, ...wholeWords(`${at + 1}. ${s.title}`)),
    el("p", { class: "task-meta" }, ...wholeWords(s.about)),
    el("p", { class: "small", id: `${head}-runs` }, ...wholeWords(`${nOf(s.model_runs, "model run")}${tries} · ${took}`)),
    ...s.plans.map((p) => el("div", { class: "idea-preview-plan" },
      el("p", { class: "small" }, ...wholeWords(`Plan ${p.playbook}${p.edited ? ", as you edited it" : ""}: ${nOf(p.steps.length, "step")}`)),
      el("ul", { class: "idea-preview-steps", "aria-label": `Steps of plan ${p.playbook}` }, ...p.steps.map(ideaPreviewStep)))));
}

/** A step of the preview: what it is, where it runs, its checks, tries and what it waits for. */
function ideaPreviewStep(s) {
  const parts = [s.kind === "sign-off" ? `sign-off by ${s.runs}` : `${s.kind} on ${s.runs}`];
  if (s.checks?.length) parts.push(`checks ${s.checks.join(", ")}`);
  if (s.attempts > 1) parts.push(`up to ${s.attempts} tries`);
  if (s.after?.length) parts.push(`after ${s.after.join(", ")}`);
  return el("li", {}, el("span", { class: "mono whole-word", text: s.id }), ...wholeWords(`: ${parts.join(" · ")}`));
}

/** The fix the preview offers for Microsoft 365 content its check refused (#2562): Run without
 * that content, first, before the members and commands a grant would take. The plan's other
 * fixes are made in its text, like any plan's. */
function ideaPlanCheckFixes(p) {
  if (p.code !== "m365-content" || !p.fixes?.length) return null;
  return el("span", { class: "fixes plan-check-fixes" }, ...p.fixes.map((f) => el("button", {
    type: "button", class: "btn small", onclick: () => ideaRunWithout(f),
  }, f.label)));
}

/** The check of the first stage's plan, as the plan editor shows a plan's. */
function ideaShowPlanCheck(check) {
  const box = $("#idea-preview-check");
  // What its model steps run on and cost (#2269), after what the check found, then the factory
  // release each step's agent= runs, or why it is unavailable (#3048).
  const estimate = check.error ? [] : [...planCheckEstimate(check.estimate), ...planAgentReleases(check.agents, box)];
  if (check.error) {
    box.replaceChildren(el("p", { class: "bad", text: `Can't run yet: ${check.error}` }));
  } else if (!check.problems?.length) {
    box.replaceChildren(el("p", { class: "ok", text: "✓ Its check found no problems." }), ...estimate);
  } else {
    // Info notes ask nothing of the plan (#2034): info lines after the problems.
    const notes = check.problems.filter((p) => p.info);
    const problems = check.problems.filter((p) => !p.info);
    box.replaceChildren(
      problems.length
        ? el("p", { class: check.ok ? "warn" : "bad", text: check.ok ? "Ready to run, with warnings:" : "Can't run yet:" })
        : el("p", { class: "ok", text: "✓ Its check found no problems." }),
      el("ul", {}, ...problems.map((p) => el("li", { class: p.error ? "bad" : "warn" },
        el("strong", { text: `${p.error ? "Error" : "Warning"}${p.step ? ` (step ${p.step})` : ""}: ` }), ...wholeWords(p.message),
        ideaPlanCheckFixes(p), planCheckDetails(p))),
      ...notes.map(planCheckInfo)),
      ...estimate);
  }
}

/** Start: the choices checked again, the first stage's plan as edited checked like any other
 * plan, the new repository confirmed, then the flow. */
async function ideaStart() {
  ideaSay("");
  if (!ideaReady()) return;
  const sent = ideaImages()?.payload() ?? [];
  const attachments = ideaImages()?.attachments() ?? null;
  await ideaBusy(async (submit, images) => {
    // The same check as each choice's, which Start on the agent runs too: a choice that
    // can't work stops here, said next to its field. The new repository's name is checked
    // next, before the owner confirms it.
    submit.textContent = "Checking…";
    const problems = await ideaCheck(false);
    if (!problems || ideaBlocked(problems)) return;
    const p = ideaState.preview;
    const text = $("#idea-preview-plan").value;
    const plan = p && text !== p.original ? text : null;
    if (plan !== null) {
      if (p.checked !== plan) await ideaCheckPlan();
      if (!p.ok) {
        ideaShowPane(true);
        ideaSay("The first stage's plan can't run as it is: its check, under it, says why.", $("#idea-preview-plan"));
        $("#idea-preview-plan").focus();
        return;
      }
    }
    const flow = ideaFlowBody();
    const fresh = flow.new_repo !== null;
    const fields = fresh ? ideaNewRepo(flow.new_repo) : null;
    if (fresh) {
      // Nothing is made before the owner confirms the name, the visibility and the owner.
      const { plan: made } = await api("/api/new-repo", {
        method: "POST",
        body: JSON.stringify({ ...fields, peer: flow.peer, confirm: false }),
      });
      const ok = await confirmDialog({
        title: `Create ${made.visibility} ${made.slug}?`,
        body: `${made.summary} Then the flow starts there.`,
        confirm: "Create repository and start",
        irreversible: true,
        focusFallback: () => $("#idea-new-submit"),
      });
      if (!ok) {
        $("#idea-new-error").textContent = "Nothing was created.";
        return;
      }
    }
    submit.textContent = "Starting…";
    const answer = await api("/api/ideas", {
      method: "POST",
      body: JSON.stringify({
        ...flow,
        private: fields ? fields.private : undefined,
        owner: fields?.owner,
        confirmed: fresh,
        ...(plan !== null ? { plan } : {}),
        ...(sent.length ? { images: sent } : {}),
        ...(attachments ? { attachments } : {}),
      }),
    });
    $("#idea-new-form").reset();
    ideaState.checkDefaults = { test: "", lint: "" };
    ideaState.knowledgeByHand.clear();
    images?.sent();
    ideaState.preview = null;
    ideaShowPane(false);
    $("#idea-new-dialog").close();
    toast(answer.message);
    await loadIdeas();
    openIdea(answer.id, $("#idea-new-btn"));
  });
}

// ---------- a flow's page ----------

function openIdea(id, opener) {
  prepareDialog("#idea-dialog");
  ideaState.open = id;
  ideaState.opener = opener ?? null;
  ideaState.errors.clear();
  renderIdeaPage();
  const dialog = $("#idea-dialog");
  if (!dialog.open) dialog.showModal();
  $("#idea-h").focus();
}

/** Draws the open flow again, keeping focus on the control that had it. */
function renderIdeaPage() {
  const f = ideaOf(ideaState.open);
  if (!f) {
    $("#idea-h").textContent = `${ideaState.open ?? "The flow"}`;
    $("#idea-summary").textContent = "This flow is gone.";
    $("#idea-stages").replaceChildren();
    return;
  }
  const focused = document.activeElement?.id;
  $("#idea-h").textContent = `${f.id}: ${f.title}`;
  $("#idea-summary").textContent = `${f.summary}. Work in ${f.folder} on ${f.peer}.`;
  $("#idea-error").textContent = ideaState.errors.get("flow") ?? "";
  $("#idea-problem-text").textContent = f.idea.problem;
  $("#idea-users-text").textContent = f.idea.users || "Not given";
  $("#idea-constraints-text").textContent = f.idea.constraints || "Not given";
  // The images sent with its problem, each opening full size.
  const images = f.images ?? [];
  $("#idea-images-h").hidden = !images.length;
  $("#idea-images-shown").hidden = !images.length;
  $("#idea-images-shown").replaceChildren(...(images.length ? [imageShownList(images, "Images sent with the problem", "idea-image")] : []));
  // What else was attached to it (#1840), by name.
  const attached = f.attachments ?? [];
  $("#idea-attachments-h").hidden = !attached.length;
  $("#idea-attachments-shown").hidden = !attached.length;
  $("#idea-attachments-shown").replaceChildren(...(attached.length ? [attachmentShownList(attached, "Attached to the problem")] : []));
  const pause = $("#idea-pause");
  const paused = Boolean(f.paused);
  const pausing = ideaState.busy.has("pause");
  pause.hidden = f.status === "done";
  // Busy, aria-disabled (#2670): it keeps its focus, and ideaTogglePause ignores another press.
  pause.disabled = false;
  if (pausing) pause.setAttribute("aria-disabled", "true");
  else pause.removeAttribute("aria-disabled");
  pause.textContent = pausing ? (paused ? "Resuming…" : "Pausing…") : paused ? "Resume" : "Pause";
  // Its icon says what it does, as its words do (#1874).
  pause.setAttribute("data-icon", paused ? "run" : "pause");
  pause.setAttribute("aria-describedby", "idea-pause-hint");
  $("#idea-pause-hint").textContent = paused
    ? `Paused by ${f.paused.by} since ${stamp(f.paused.since_unix * 1000)}: nothing of it starts and you aren't asked until you resume it.`
    : "";
  $("#idea-stages").replaceChildren(...f.stages.map((s, at) => ideaStageNode(f, s, at)));
  if (focused && focused !== "idea-h") document.getElementById(focused)?.focus();
}

/** A stage: its status, its plans with their documents, graph and prototype, and what it needs. */
function ideaStageNode(f, s, at) {
  const head = `idea-stage-${at}`;
  const [cls, word] = ideaStatus(IDEA_STATUS, s.status);
  const current = f.current === at;
  const attempt = s.attempt > 1 ? ` · attempt ${s.attempt}` : "";
  return el("li", { class: `idea-stage${current ? " current" : ""}`, "aria-current": current ? "step" : null },
    el("div", { class: "task-top" },
      el("h3", { class: "task-title", id: `${head}-h`, text: `${at + 1}. ${s.title}` }),
      el("span", { class: `tag ${cls}`, "data-wait": s.status === "approving" ? "person" : null, text: word })),
    el("p", { class: "task-meta", text: `${s.about} · ${s.playbooks.join(" then ")}${attempt}` }),
    s.error ? el("p", { class: "warn-text small", text: s.error }) : null,
    s.note ? el("p", { class: "small", text: `Your note: ${s.note}` }) : null,
    s.answer && s.status !== "approving" ? el("p", { class: "muted small", text: `Answer: ${s.answer}` }) : null,
    s.runs.length ? el("ul", { class: "idea-runs", "aria-label": `${s.title}: its plans` },
      ...s.runs.map((r) => ideaRunNode(r))) : null,
    s.status === "approving" ? ideaApprovalBox(f, s, at) : null,
    current && ["rejected", "failed"].includes(s.status) ? ideaRedoBox(f, s, at) : null);
}

/** One of a stage's plans: its outcome, and its graph, documents, prototype and run. */
function ideaRunNode(r) {
  const ended = r.verdict != null;
  const outcome = !ended ? "running" : r.passed ? "passed" : "didn't pass";
  const label = `plan ${r.plan} (${r.playbook})`;
  return el("li", { class: "idea-run" },
    el("span", { class: "small", text: `Plan ${r.plan}, ${r.playbook}, attempt ${r.attempt}: ${outcome}${r.lands ? " · lands by a pull request" : ""}` }),
    ended ? el("span", { class: "muted small", text: r.verdict }) : null,
    el("span", { class: "task-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-label": `Graph of ${label}`,
        onclick: (e) => openPlanGraph(r.plan, e.currentTarget),
      }, "Graph"),
      ended ? el("button", {
        "data-icon": "documents",
        type: "button", class: "btn small", "aria-label": `Documents of ${label}`,
        title: "Read the documents this plan wrote, with their diagrams, drawn in a sandbox",
        onclick: (e) => docsView.open({ run: r.run }, e.currentTarget),
      }, "Documents") : null,
      ended && r.playbook === "spec" ? el("button", {
        type: "button", class: "btn small", "aria-label": `Open the prototype of ${label}`,
        onclick: (e) => openPreview({ run: r.run, step: "ux" }, e.currentTarget),
      }, "Open prototype") : null,
      ended ? el("button", {
        type: "button", class: "btn small", "aria-label": `Evidence run of ${label}`,
        onclick: () => openRun(r.run, { title: label, verdict: r.verdict }),
      }, "Evidence run") : null));
}

/** The stage's approval: what it asks, a note, and Approve, Ask for changes, Reject. */
function ideaApprovalBox(f, s, at) {
  const key = `answer-${at}`;
  const request = (state.approvals ?? []).find((a) => a.id === s.approval_request);
  if (!request) {
    return el("p", { class: "muted small", text: f.paused ? "You are asked once you resume the flow." : "Asking you…" });
  }
  const noteId = `idea-note-${at}`;
  const note = el("textarea", {
    id: noteId, rows: "2", maxlength: "500", class: "approval-note",
    "aria-describedby": `${noteId}-hint`,
    oninput: (e) => ideaState.notes.set(key, e.currentTarget.value),
  });
  note.value = ideaState.notes.get(key) ?? "";
  const busy = ideaState.busy.has(key);
  const answer = (how) => ideaAnswer(f, at, request.id, how);
  return el("div", { class: "idea-approval", role: "group", "aria-labelledby": `idea-stage-${at}-h` },
    el("details", {}, el("summary", { text: "What you're approving" }),
      el("div", { class: "result", tabindex: "0" }, renderMarkdown(request.text, { untrusted: true }))),
    el("label", { class: "field", for: noteId }, el("span", { text: "Note" })),
    note,
    el("span", { class: "muted small", id: `${noteId}-hint`, text: "Needed to ask for changes or reject: what to change. Asking for changes does the stage again at once; rejecting stops it until you redo it." }),
    el("p", { class: "form-error", id: `idea-answer-error-${at}`, role: "alert", text: ideaState.errors.get(key) ?? "" }),
    el("div", { class: "approval-actions" },
      el("button", { type: "button", class: "btn primary small", id: `idea-approve-${at}`, "data-icon": "approve", ...drawnBusy(busy), onclick: () => answer("approve") },
        ideaState.busy.has(`${key}-approve`) ? "Approving…" : "Approve"),
      el("button", { type: "button", class: "btn small", id: `idea-changes-${at}`, ...drawnBusy(busy), onclick: () => answer("changes") },
        ideaState.busy.has(`${key}-changes`) ? "Asking…" : "Ask for changes"),
      el("button", { type: "button", class: "btn small danger", id: `idea-reject-${at}`, "data-icon": "reject", ...drawnBusy(busy), onclick: () => answer("reject") },
        ideaState.busy.has(`${key}-reject`) ? "Rejecting…" : "Reject")));
}

async function ideaAnswer(f, at, request, how) {
  const key = `answer-${at}`;
  if (ideaState.busy.has(key)) return;
  const note = (ideaState.notes.get(key) ?? "").trim();
  if (how !== "approve" && !note) {
    ideaState.errors.set(key, how === "changes" ? "Say what to change." : "Say why you reject it.");
    renderIdeaPage();
    $(`#idea-note-${at}`)?.focus();
    return;
  }
  ideaState.errors.delete(key);
  ideaState.busy.add(key);
  ideaState.busy.add(`${key}-${how}`);
  // The buttons are drawn again busy (#2670): aria-disabled, so the one pressed keeps the focus.
  const pressed = document.activeElement?.id;
  const refocus = () => {
    if (pressed && document.activeElement?.id !== pressed) document.getElementById(pressed)?.focus();
  };
  renderIdeaPage();
  refocus();
  // Approve carries an idempotency key, the same for each try until one succeeds: a retry
  // can't approve twice.
  const idempotency = `idea-approve:${request}`;
  try {
    await api(`/api/approvals/${request}`, {
      method: "POST",
      ...(how === "approve" ? { headers: { "Idempotency-Key": requestKey(idempotency) } } : {}),
      body: JSON.stringify({ approved: how === "approve", changes: how === "changes", note }),
    });
    if (how === "approve") requestKey(idempotency, true);
    ideaState.notes.delete(key);
    toast(how === "approve" ? `Approved: ${f.id} goes on`
      : how === "changes" ? "Asked for changes: the stage is done again with your note"
        : "Rejected: the stage waits until you redo it");
  } catch (err) {
    ideaState.errors.set(key, err.message);
  } finally {
    ideaState.busy.delete(key);
    ideaState.busy.delete(`${key}-${how}`);
    await loadIdeas();
    refocus();
    if (!document.activeElement || document.activeElement === document.body) $("#idea-h").focus();
  }
}

/** A rejected or failed stage: a note, and Do it again. */
function ideaRedoBox(f, s, at) {
  const key = `redo-${at}`;
  const noteId = `idea-redo-note-${at}`;
  const note = el("textarea", {
    id: noteId, rows: "2", maxlength: "2000", "aria-describedby": `${noteId}-hint`,
    oninput: (e) => ideaState.notes.set(key, e.currentTarget.value),
  });
  note.value = ideaState.notes.get(key) ?? "";
  const busy = ideaState.busy.has(key);
  return el("form", {
    class: "idea-redo", novalidate: true, "aria-labelledby": `idea-stage-${at}-h`,
    onsubmit: (e) => { e.preventDefault(); ideaRedo(f, at); },
  },
    el("label", { class: "field", for: noteId }, el("span", { text: "What to change" })),
    note,
    el("span", { class: "muted small", id: `${noteId}-hint`, text: s.note ? "Empty: your last note again." : "The stage's plans get it with the idea." }),
    el("p", { class: "form-error", id: `idea-redo-error-${at}`, role: "alert", text: ideaState.errors.get(key) ?? "" }),
    el("div", { class: "dialog-actions" },
      el("button", { type: "submit", class: "btn primary small", id: `idea-redo-${at}`, ...drawnBusy(busy) },
        busy ? "Starting…" : "Do it again")));
}

async function ideaRedo(f, at) {
  const key = `redo-${at}`;
  if (ideaState.busy.has(key)) return;
  ideaState.errors.delete(key);
  ideaState.busy.add(key);
  renderIdeaPage();
  try {
    const answer = await api(`/api/ideas/${encodeURIComponent(f.id)}/redo`, {
      method: "POST",
      body: JSON.stringify({ note: ideaState.notes.get(key) ?? "" }),
    });
    ideaState.notes.delete(key);
    toast(answer.message);
  } catch (err) {
    ideaState.errors.set(key, err.message);
  } finally {
    ideaState.busy.delete(key);
    await loadIdeas();
    if (!document.activeElement || document.activeElement === document.body) $("#idea-h").focus();
  }
}

async function ideaTogglePause() {
  const f = ideaOf(ideaState.open);
  if (!f || ideaState.busy.has("pause")) return;
  ideaState.errors.delete("flow");
  ideaState.busy.add("pause");
  renderIdeaPage();
  try {
    const action = f.paused ? "resume" : "pause";
    const answer = await api(`/api/ideas/${encodeURIComponent(f.id)}/${action}`, { method: "POST" });
    toast(answer.message);
  } catch (err) {
    ideaState.errors.set("flow", err.message);
  } finally {
    ideaState.busy.delete("pause");
    await loadIdeas();
    $("#idea-pause").focus();
  }
}

/** The flow as a graph: each stage's plans, then its approval, in order, with their status. */
function ideaFlowGraph(f) {
  const steps = [];
  let before = [];
  f.stages.forEach((s, at) => {
    const paused = f.paused && f.current === at;
    let after = before;
    s.playbooks.forEach((playbook, part) => {
      const id = s.playbooks.length > 1 ? playbook : s.key;
      const status = s.status === "approved" || s.status === "approving" || s.status === "rejected" || part < s.part
        ? "done"
        : part > s.part ? "waiting"
          : s.status === "failed" ? "failed"
            : paused ? "paused" : s.status === "running" ? "running" : "waiting";
      steps.push({ id, kind: "model", target: `${f.peer}:${f.folder}`, after, status });
      after = [id];
    });
    const ok = `${s.key}-ok`;
    const okStatus = s.status === "approved" ? "done"
      : s.status === "rejected" ? "failed"
        : s.status === "approving" ? (paused ? "paused" : "running") : "waiting";
    steps.push({ id: ok, kind: "approval", target: "you", after, status: okStatus });
    before = [ok];
  });
  return planGraph.fromSteps(steps);
}

function initIdeas() {
  $("#idea-new-btn").addEventListener("click", openIdeaNew);
  onDialogReady("#idea-new-dialog", () => {
    // Escape and the backdrop ask first while something typed would go out of sight (guardDialog).
    $("#idea-new-dialog").askToClose = ideaAskClose;
    $("#idea-new-cancel").addEventListener("click", () => $("#idea-new-dialog").close());
    $("#idea-new-dialog").addEventListener("close", () => $("#idea-new-btn").focus({ preventScroll: true }));
    $("#idea-new-form").addEventListener("submit", submitIdeaNew);
    $("#idea-new-back").addEventListener("click", () => {
      ideaSay("");
      ideaShowPane(false);
      $("#idea-new-submit").focus();
    });
    // The first stage's plan, checked like any other plan as it is edited.
    $("#idea-preview-plan").addEventListener("input", () => {
      clearTimeout(ideaState.planTimer);
      ideaState.planTimer = setTimeout(() => ideaCheckPlan(), 900);
    });
    $("#idea-preview-plan").addEventListener("change", () => ideaCheckPlan());
    $("#idea-peer").addEventListener("change", (e) => {
      ideaState.peerByHand = true;
      ideaRememberPick("peer", e.currentTarget.value);
      ideaFillFolders();
      return ideaCheck();
    });
    $("#idea-reviewers").addEventListener("change", (e) => {
      ideaRememberPick("reviewers", e.currentTarget.value);
      ideaReviewersHint();
    });
    $("#idea-folder").addEventListener("change", (e) => {
      ideaRememberPick("folder", e.currentTarget.value);
      ideaFillFolders();
      ideaFollowConventions();
      return ideaCheck();
    });
    for (const radio of document.querySelectorAll('input[name="idea-where"]')) {
      radio.addEventListener("change", () => {
        ideaSyncWhere();
        return ideaCheck();
      });
    }
    // Each other choice the check looks at, as soon as it's made.
    for (const id of ["#idea-reviewers", "#idea-repo", "#idea-repo-starter", "#idea-repo-owner", "#idea-test", "#idea-lint"]) {
      $(id).addEventListener("change", () => ideaCheck());
    }
  });
  onDialogReady("#idea-dialog", () => {
    $("#idea-close").addEventListener("click", () => $("#idea-dialog").close());
    $("#idea-pause").addEventListener("click", ideaTogglePause);
    $("#idea-graph").addEventListener("click", (e) => {
      const f = ideaOf(ideaState.open);
      if (f) openGraph(ideaFlowGraph(f), `${f.id}: the flow`, e.currentTarget);
    });
    $("#idea-dialog").addEventListener("close", () => {
      ideaState.open = null;
      const back = ideaState.opener;
      ideaState.opener = null;
      (back?.isConnected ? back : $("#idea-new-btn")).focus({ preventScroll: Boolean(back?.isConnected) });
    });
  });
}
