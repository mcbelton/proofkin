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
  /// The peer or squad, and the reviewers, the owner picked in New from an idea, by field.
  picked: new Map(),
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
      el("span", { class: `status ${cls}`, "data-wait": f.status === "approving" ? "person" : null, text: word })),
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
  return el("option", { value: c.value, text: c.away ? `${label} (${c.away})` : label });
}

/** Fills `select` with `groups` ([label, choices]), keeping the owner's pick unless it is away
 * now, else picking `preferred` or the first that isn't. It never picks one that is away: with
 * none to pick, `none` says so in an empty first option. */
function ideaFillSelect(select, groups, none, preferred = []) {
  const before = ideaState.picked.get(select.id);
  const all = groups.flatMap(([, choices]) => choices);
  const ready = all.filter((c) => !c.away);
  const pick = ready.find((c) => c.value === before)
    ?? preferred.map((value) => ready.find((c) => c.value === value)).find(Boolean)
    ?? ready[0];
  select.replaceChildren(
    ...(pick ? [] : [el("option", { value: "", text: none })]),
    ...groups.filter(([, choices]) => choices.length)
      .map(([label, choices]) => el("optgroup", { label }, ...choices.map((c) => ideaOption(c, c.label)))));
  select.value = pick?.value ?? "";
  return all;
}

function ideaFillPeers() {
  const { peers, squads } = ideaChoices();
  const all = ideaFillSelect($("#idea-peer"), [["Peers", peers], ["Squads", squads]],
    peers.length || squads.length ? "Pick a peer or squad" : "No peer or squad can do the work");
  $("#idea-peer-note").textContent = !all.length
    ? "None of your connected peers can do the work: connect a peer that runs Copilot, Claude or Codex and shares a folder you may edit, or make a squad with one. Microsoft 365 workers don't run coding steps."
    : all.every((c) => c.away)
      ? "Every peer and squad that can do the work is paused or offline: pick one, and the work waits for it."
      : "";
  ideaFillReviewers();
  ideaFillFolders();
}

/** The reviewers: the squads with a member that can do the work, `qa` first when it can. */
function ideaFillReviewers() {
  const squads = ideaChoices().squads.map((c) => ({
    ...c,
    value: c.squad.name,
    label: c.squad.built_in
      ? `${c.name} (every peer on your allowlist)`
      : `${c.name} (${c.squad.members.map((m) => m.name).join(", ")})`,
  }));
  const all = ideaFillSelect($("#idea-reviewers"), [["Squads", squads]],
    squads.length ? "Pick a squad" : "No squad can review",
    ["qa", ...squads.filter((c) => !c.squad.built_in).map((c) => c.value)]);
  $("#idea-reviewers-note").textContent = all.length ? "" : `No squad of yours has a connected member that can review the work: ${IDEA_SQUAD_HOW}`;
}

function ideaFillFolders() {
  const select = $("#idea-folder");
  const before = select.value;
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
  $("#idea-folder-note").textContent = !choice
    ? ""
    : !folders.length
      ? "This peer shares no folder with you besides its data folder: pick another peer, or make a new repository."
      : share && !share.pull_requests
        ? "This folder doesn't take pull request steps: each stage's work stays on its plan's branches."
        : "";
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

/** Says next to each field why its choice can't work, in the agent's words. */
function ideaShowProblems(problems) {
  for (const [key, id] of IDEA_PROBLEM_FIELDS) $(`${id}-error`).textContent = problems[key] ?? "";
  $("#idea-checks-note").textContent = problems.checks ?? "";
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
    if (seq === ideaState.checkSeq && !authLost) $("#idea-new-error").textContent = err.message;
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
  $("#idea-new-error").textContent = "";
  ideaFillPeers();
  ideaSyncWhere();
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

/** Shows the dialog's fields, or (`preview`) the preview of what Start runs, with Back. */
function ideaShowPane(preview) {
  $("#idea-new-fields").hidden = preview;
  $("#idea-preview").hidden = !preview;
  $("#idea-new-back").hidden = !preview;
  $("#idea-new-submit").textContent = preview ? "Start" : IDEA_NEXT;
}

function ideaPreviewing() {
  return !$("#idea-preview").hidden;
}

/** Next on the fields, Start on the preview. */
function submitIdeaNew(e) {
  e.preventDefault();
  return ideaPreviewing() ? ideaStart() : ideaNext();
}

/** Says what is missing before Next or Start can go on, at its field: false when something is. */
function ideaReady() {
  const error = $("#idea-new-error");
  const stop = (text, field) => {
    ideaShowPane(false);
    error.textContent = text;
    $(field).focus();
    return false;
  };
  if (!$("#idea-problem").value.trim()) return stop("Say what problem the idea solves.", "#idea-problem");
  if (!$("#idea-peer").value) {
    return stop($("#idea-peer").querySelector("optgroup")
      ? "Pick the peer or squad that does the work."
      : "No peer or squad can do the work: connect a peer that runs coding tasks, or make a squad with one.", "#idea-peer");
  }
  if (!$("#idea-reviewers").value) {
    $("#idea-more").open = true;
    return stop($("#idea-reviewers").querySelector("optgroup")
      ? "Pick the squad that reviews the implementation, under Reviewers and checks."
      : `No squad can review the implementation: ${IDEA_SQUAD_HOW}`, "#idea-reviewers");
  }
  const fresh = ideaWhere() === "new";
  if (!fresh && !$("#idea-folder").value) return stop("Pick a folder the peer shares, or make a new repository.", "#idea-folder");
  if (fresh && !$("#idea-repo").value.trim()) return stop("Name the new repository.", "#idea-repo");
  return true;
}

/** Stops at the first choice the agent's check says can't work, saying why at its field:
 * whether one does. */
function ideaBlocked(problems) {
  const blocked = IDEA_PROBLEM_FIELDS.find(([key]) => problems[key]);
  if (!blocked) return false;
  const [key, id] = blocked;
  ideaShowPane(false);
  $("#idea-new-error").textContent = problems[key];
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
  };
}

/** Runs `work(submit, images)` with the dialog's buttons disabled, saying what failed inline
 * in the agent's words, with what was typed kept. */
async function ideaBusy(work) {
  if (ideaState.creating) return;
  const submit = $("#idea-new-submit");
  const back = $("#idea-new-back");
  const images = ideaImages();
  ideaState.creating = true;
  submit.disabled = true;
  back.disabled = true;
  images?.disable(true);
  try {
    await work(submit, images);
  } catch (err) {
    // Images the agent refused: the box says so, with Start without images.
    if (images?.failed(err)) {
      ideaShowPane(false);
      images.point();
    } else {
      $("#idea-new-error").textContent = err.message;
    }
  } finally {
    ideaState.creating = false;
    images?.disable(false);
    submit.disabled = false;
    back.disabled = false;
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
  $("#idea-new-error").textContent = "";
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
    $("#idea-preview-plan-note").textContent = edit && !keep
      ? "Your choices changed, so the first stage's plan was built again from its playbook, without your edit."
      : "";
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
  $("#idea-preview-intro").textContent = `Work in ${place} on ${preview.target}, reviewed by #${preview.reviewers}. ${lands} Nothing has started: no run, repository or issue is made until Start.${made}`;
  $("#idea-preview-stages").replaceChildren(...preview.stages.map(ideaPreviewStage));
  ideaShowPlanCheck(check ?? { problems: [] });
}

/** A stage of the preview: what it does, its model runs and about how long it takes, and its
 * plans with their steps. */
function ideaPreviewStage(s, at) {
  const head = `idea-preview-stage-${at}`;
  const tries = s.most_model_runs > s.model_runs ? `, up to ${s.most_model_runs} if checks fail and steps try again` : "";
  const took = s.took
    ? `about ${ideaAbout(s.took.secs)}, going by ${nOf(s.took.runs, "recent run")}`
    : "no recent runs show how long it takes";
  return el("li", { class: "idea-stage", "aria-labelledby": `${head}-h` },
    el("h4", { id: `${head}-h`, text: `${at + 1}. ${s.title}` }),
    el("p", { class: "task-meta", text: s.about }),
    el("p", { class: "small", id: `${head}-runs`, text: `${nOf(s.model_runs, "model run")}${tries} · ${took}` }),
    ...s.plans.map((p) => el("div", { class: "idea-preview-plan" },
      el("p", { class: "small", text: `Plan ${p.playbook}${p.edited ? ", as you edited it" : ""}: ${nOf(p.steps.length, "step")}` }),
      el("ul", { class: "idea-preview-steps", "aria-label": `Steps of plan ${p.playbook}` }, ...p.steps.map(ideaPreviewStep)))));
}

/** A step of the preview: what it is, where it runs, its checks, tries and what it waits for. */
function ideaPreviewStep(s) {
  const parts = [s.kind === "sign-off" ? `sign-off by ${s.runs}` : `${s.kind} on ${s.runs}`];
  if (s.checks?.length) parts.push(`checks ${s.checks.join(", ")}`);
  if (s.attempts > 1) parts.push(`up to ${s.attempts} tries`);
  if (s.after?.length) parts.push(`after ${s.after.join(", ")}`);
  return el("li", {}, el("span", { class: "mono", text: s.id }), `: ${parts.join(" · ")}`);
}

/** The check of the first stage's plan, as the plan editor shows a plan's. */
function ideaShowPlanCheck(check) {
  const box = $("#idea-preview-check");
  // What its model steps run on and cost (#2269), after what the check found.
  const estimate = check.error ? [] : planCheckEstimate(check.estimate);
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
        el("strong", { text: `${p.error ? "Error" : "Warning"}${p.step ? ` (step ${p.step})` : ""}: ` }), p.message)),
      ...notes.map(planCheckInfo)),
      ...estimate);
  }
}

/** Start: the choices checked again, the first stage's plan as edited checked like any other
 * plan, the new repository confirmed, then the flow. */
async function ideaStart() {
  $("#idea-new-error").textContent = "";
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
        $("#idea-new-error").textContent = "The first stage's plan can't run as it is: its check, under it, says why.";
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
  pause.disabled = pausing;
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
      el("span", { class: `status ${cls}`, "data-wait": s.status === "approving" ? "person" : null, text: word })),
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
        onclick: () => openRun(r.run),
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
      el("div", { class: "result", tabindex: "0" }, renderMarkdown(request.text))),
    el("label", { class: "field", for: noteId }, el("span", { text: "Note" })),
    note,
    el("span", { class: "muted small", id: `${noteId}-hint`, text: "Needed to ask for changes or reject: what to change. Asking for changes does the stage again at once; rejecting stops it until you redo it." }),
    el("p", { class: "form-error", id: `idea-answer-error-${at}`, role: "alert", text: ideaState.errors.get(key) ?? "" }),
    el("div", { class: "approval-actions" },
      el("button", { type: "button", class: "btn primary small", id: `idea-approve-${at}`, "data-icon": "approve", disabled: busy, onclick: () => answer("approve") },
        ideaState.busy.has(`${key}-approve`) ? "Approving…" : "Approve"),
      el("button", { type: "button", class: "btn small", id: `idea-changes-${at}`, disabled: busy, onclick: () => answer("changes") },
        ideaState.busy.has(`${key}-changes`) ? "Asking…" : "Ask for changes"),
      el("button", { type: "button", class: "btn small danger", id: `idea-reject-${at}`, "data-icon": "reject", disabled: busy, onclick: () => answer("reject") },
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
  renderIdeaPage();
  try {
    await api(`/api/approvals/${request}`, {
      method: "POST",
      body: JSON.stringify({ approved: how === "approve", changes: how === "changes", note }),
    });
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
      el("button", { type: "submit", class: "btn primary small", id: `idea-redo-${at}`, disabled: busy },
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
  $("#idea-new-cancel").addEventListener("click", () => $("#idea-new-dialog").close());
  $("#idea-new-dialog").addEventListener("close", () => $("#idea-new-btn").focus());
  $("#idea-new-form").addEventListener("submit", submitIdeaNew);
  $("#idea-new-back").addEventListener("click", () => {
    $("#idea-new-error").textContent = "";
    ideaShowPane(false);
    $("#idea-new-submit").focus();
  });
  // The first stage's plan, checked like any other plan as it is edited.
  $("#idea-preview-plan").addEventListener("input", () => {
    clearTimeout(ideaState.planTimer);
    ideaState.planTimer = setTimeout(() => ideaCheckPlan(), 900);
  });
  $("#idea-preview-plan").addEventListener("change", () => ideaCheckPlan());
  $("#idea-peer").addEventListener("change", () => {
    ideaFillFolders();
    return ideaCheck();
  });
  for (const id of ["#idea-peer", "#idea-reviewers"]) {
    $(id).addEventListener("change", (e) => ideaState.picked.set(e.currentTarget.id, e.currentTarget.value));
  }
  $("#idea-folder").addEventListener("change", () => {
    ideaFillFolders();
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
    (back?.isConnected ? back : $("#idea-new-btn")).focus();
  });
}
