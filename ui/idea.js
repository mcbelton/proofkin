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
  $("#ideas-list").replaceChildren(...flows.map(ideaNode));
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

/** The peers that can run its plans: connected, running tasks, sharing a folder besides data. */
function ideaPeers() {
  return (state.peers ?? []).filter((p) => p.capabilities?.length);
}

function ideaFillPeers() {
  const select = $("#idea-peer");
  const before = select.value;
  const peers = ideaPeers();
  select.replaceChildren(...peers.map((p) => el("option", { value: p.name, text: p.name })));
  if (peers.some((p) => p.name === before)) select.value = before;
  ideaFillFolders();
}

function ideaFillFolders() {
  const select = $("#idea-folder");
  const before = select.value;
  const peer = ideaPeers().find((p) => p.name === $("#idea-peer").value);
  const folders = (peer?.shares ?? []).filter((s) => s.name !== "data");
  select.replaceChildren(...folders.map((s) => el("option", {
    value: s.name,
    text: s.pull_requests ? `${s.name} (takes pull requests)` : s.name,
  })));
  if (folders.some((s) => s.name === before)) select.value = before;
  const share = folders.find((s) => s.name === select.value);
  $("#idea-folder-note").textContent = !folders.length
    ? "This peer shares no folder with you besides its data folder: pick another peer, or make a new repository."
    : share && !share.pull_requests
      ? "This folder doesn't take pull request steps: each stage's work stays on its plan's branches."
      : "";
  ideaRepoNote();
}

function ideaWhere() {
  return document.querySelector('input[name="idea-where"]:checked')?.value ?? "folder";
}

/** Says when the chosen peer can't link a new repository for you. The server decides. */
function ideaRepoNote() {
  const peer = ideaPeers().find((p) => p.name === $("#idea-peer").value);
  $("#idea-repo-note").textContent = ideaWhere() === "new" && peer?.new_repo === false
    ? `${peer.name} doesn't link a new repository for you: pick one of your digital workers, or a connected worker that lets you control it and runs a release that links one.`
    : "";
}

function ideaSyncWhere() {
  const fresh = ideaWhere() === "new";
  $("#idea-folder-field").hidden = fresh;
  for (const id of ["#idea-repo-field", "#idea-repo-starter-field", "#idea-repo-visibility-field", "#idea-repo-owner-field"]) {
    $(id).hidden = !fresh;
  }
  ideaRepoNote();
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
  $("#idea-new-dialog").showModal();
  $("#idea-problem").focus();
}

/** The images sent with the idea's problem (#1401): made the first time, in place of
 * #idea-images; null on a page without it. The agent decides whether the turns that plan from
 * the idea take them as the flow starts. */
function ideaImages() {
  if (ideaImages.box) return ideaImages.box;
  const slot = $("#idea-images");
  if (!slot) return null;
  const box = imageAttacher("idea-images");
  slot.replaceWith(box.node);
  box.watch($("#idea-problem"));
  box.dropOn($("#idea-new-form"));
  box.onSend(() => submitIdeaNew({ preventDefault() {} }), "Start without images");
  box.note("They are kept with the flow and go to the turns that plan from the idea, never to the tracker.");
  ideaImages.box = box;
  return box;
}

async function submitIdeaNew(e) {
  e.preventDefault();
  if (ideaState.creating) return;
  const error = $("#idea-new-error");
  error.textContent = "";
  const problem = $("#idea-problem").value.trim();
  if (!problem) {
    error.textContent = "Say what problem the idea solves.";
    $("#idea-problem").focus();
    return;
  }
  const peer = $("#idea-peer").value;
  if (!peer) {
    error.textContent = "Pick the peer that does the work: none that runs tasks is connected.";
    $("#idea-peer").focus();
    return;
  }
  const fresh = ideaWhere() === "new";
  const folder = fresh ? null : $("#idea-folder").value;
  const repo = fresh ? $("#idea-repo").value.trim() : null;
  if (!fresh && !folder) {
    error.textContent = "Pick a folder the peer shares, or make a new repository.";
    $("#idea-folder").focus();
    return;
  }
  if (fresh && !repo) {
    error.textContent = "Name the new repository.";
    $("#idea-repo").focus();
    return;
  }
  const submit = $("#idea-new-submit");
  const images = ideaImages();
  const sent = images?.payload() ?? [];
  ideaState.creating = true;
  submit.disabled = true;
  images?.disable(true);
  try {
    const fields = fresh ? ideaNewRepo(repo) : null;
    if (fresh) {
      // Nothing is made before the owner confirms the name, the visibility and the owner.
      submit.textContent = "Checking…";
      const { plan } = await api("/api/new-repo", {
        method: "POST",
        body: JSON.stringify({ ...fields, peer, confirm: false }),
      });
      const ok = await confirmDialog({
        title: `Create ${plan.visibility} ${plan.slug}?`,
        body: `${plan.summary} Then the flow starts there.`,
        confirm: "Create and start",
        focusFallback: () => $("#idea-new-submit"),
      });
      if (!ok) {
        error.textContent = "Nothing was created.";
        return;
      }
    }
    submit.textContent = "Starting…";
    const answer = await api("/api/ideas", {
      method: "POST",
      body: JSON.stringify({
        problem,
        users: $("#idea-users").value,
        constraints: $("#idea-constraints").value,
        peer,
        folder,
        new_repo: repo,
        starter: fields?.starter,
        private: fields ? fields.private : undefined,
        owner: fields?.owner,
        confirmed: fresh,
        reviewers: $("#idea-reviewers").value.trim() || null,
        test: $("#idea-test").value.trim() || null,
        lint: $("#idea-lint").value.trim() || null,
        ...(sent.length ? { images: sent } : {}),
      }),
    });
    $("#idea-new-form").reset();
    images?.sent();
    $("#idea-new-dialog").close();
    toast(answer.message);
    await loadIdeas();
    openIdea(answer.id, $("#idea-new-btn"));
  } catch (err) {
    // What was typed stays; the server says what is wrong. Images it refused: the box says
    // so, with Start without images.
    if (images?.failed(err)) images.point();
    else error.textContent = err.message;
  } finally {
    ideaState.creating = false;
    images?.disable(false);
    submit.disabled = false;
    submit.textContent = "Start";
  }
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
  const pause = $("#idea-pause");
  const paused = Boolean(f.paused);
  const pausing = ideaState.busy.has("pause");
  pause.hidden = f.status === "done";
  pause.disabled = pausing;
  pause.textContent = pausing ? (paused ? "Resuming…" : "Pausing…") : paused ? "Resume" : "Pause";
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
      el("button", { type: "button", class: "btn primary small", id: `idea-approve-${at}`, disabled: busy, onclick: () => answer("approve") },
        ideaState.busy.has(`${key}-approve`) ? "Approving…" : "Approve"),
      el("button", { type: "button", class: "btn small", id: `idea-changes-${at}`, disabled: busy, onclick: () => answer("changes") },
        ideaState.busy.has(`${key}-changes`) ? "Asking…" : "Ask for changes"),
      el("button", { type: "button", class: "btn small danger", id: `idea-reject-${at}`, disabled: busy, onclick: () => answer("reject") },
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
  $("#idea-peer").addEventListener("change", ideaFillFolders);
  $("#idea-folder").addEventListener("change", ideaFillFolders);
  for (const radio of document.querySelectorAll('input[name="idea-where"]')) radio.addEventListener("change", ideaSyncWhere);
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
