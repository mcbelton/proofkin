// ---------- the plan editor never loses work (#2671) ----------
// While the plan editor shows, what is in it is kept in this browser's storage as it changes:
// the plan's text, the view it is edited in and Describe's fields (never in the address, which
// names only the editor and its view). It comes back when the editor opens again after a
// reload, Back and Forward, and in a second tab; an open editor takes up what another tab
// changes, so it doesn't write its older copy over it. What changed since the editor opened is
// "unsaved" until the plan runs, is scheduled or the changes are discarded: the editor's
// footer says so, the browser asks before the tab closes or reloads (beforeunload, set only
// then), and leaving the editor's page (its Back, the browser's Back, another route) asks
// "Discard …?" first (#2565 part C). The editor is the routed page at #plan/edit
// (ui/app/46-plan-editor-page.js). Its state is on planDraftState, not top-level `let`s, so the
// node tests that run the editor's functions without it don't need it.

/** This tab's part: { base, open, route, passing, held, applying, asking, armed, kept }. */
function planDraftState() {
  planDraftState.s ??= {
    // The plan and Describe's fields as the editor opened (or as last run or discarded): what
    // "unsaved" is measured against. null before the editor first opens.
    base: null,
    // Whether the editor shows in this tab.
    open: false,
    // The editor's address (#plan/edit/text) while it is the page's route: where Keep editing
    // goes back to when another route or the browser's Back left it.
    route: null,
    // Leaving by Run plan or Schedule…, which take the plan with them: nothing to ask.
    passing: false,
    // Work kept unsaved that a different plan the editor opened with would replace: asked about.
    held: null,
    // Filling the editor in from what was kept: not written back.
    applying: false,
    asking: false,
    // The Done button let through once its changes are discarded.
    letThrough: null,
    // Whether beforeunload is set, and whether the last write was kept.
    armed: false,
    kept: true,
  };
  return planDraftState.s;
}

/** Where the work is kept: one draft per browser profile, as the tabs of a profile share it. */
function planDraftKey() {
  return "p2pagents-plan-draft";
}

/** Describe's fields that are kept, each by its key in the draft. */
function planDraftFields() {
  return [["goal", "#plan-draft-goal"], ["note", "#plan-draft-note"], ["issue", "#plan-draft-issue"]];
}

/** The browser's storage, or null where there is none (or it refuses, as in some private modes). */
function planDraftStore() {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** Whether `hash` is the plan editor's route (#plan/edit, with or without its view). */
function planDraftRoute(hash) {
  return /^#plan\/edit(\/(builder|text|describe|graph))?$/.test(hash ?? "");
}

function planDraftHash() {
  return typeof location === "undefined" ? "" : location.hash;
}

/** Describe's kept fields as they are now. */
function planDraftDescribe() {
  return Object.fromEntries(planDraftFields().map(([key, id]) => [key, $(id)?.value ?? ""]));
}

/** What the editor holds now: { text, view, describe }. */
function planDraftNow() {
  return {
    text: $("#plan-editor-text")?.value ?? "",
    view: $("#plan-editor-body")?.dataset.view || "builder",
    describe: planDraftDescribe(),
  };
}

/** Whether `now` ({ text, describe }) differs from `base`, what it is measured against. */
function planDraftDiffers(now, base) {
  if (!base) return false;
  return now.text !== base.text
    || planDraftFields().some(([key]) => (now.describe?.[key] ?? "") !== (base.describe?.[key] ?? ""));
}

/** Whether the open editor has changes not run, scheduled or discarded. */
function planDraftChanged() {
  const s = planDraftState();
  return s.open && planDraftDiffers(planDraftNow(), s.base);
}

/** The kept draft, { text, view, describe, base }, or null. */
function planDraftRead() {
  let draft = null;
  try {
    draft = JSON.parse(planDraftStore()?.getItem(planDraftKey()) ?? "null");
  } catch {
    return null;
  }
  if (typeof draft?.text !== "string") return null;
  const describe = (d) => Object.fromEntries(planDraftFields().map(([key]) => [key, typeof d?.[key] === "string" ? d[key] : ""]));
  return {
    text: draft.text,
    view: ["builder", "text", "describe", "graph"].includes(draft.view) ? draft.view : null,
    describe: describe(draft.describe),
    base: { text: typeof draft.base?.text === "string" ? draft.base.text : "", describe: describe(draft.base?.describe) },
  };
}

/** Keeps `draft`, or forgets the kept one (null). Writes nothing when it is kept already, so
 * the other tabs hear of real changes only. */
function planDraftWrite(draft) {
  const store = planDraftStore();
  const key = planDraftKey();
  try {
    if (!store) throw new Error("no storage");
    if (draft === null) {
      store.removeItem(key);
    } else {
      const text = JSON.stringify(draft);
      if (store.getItem(key) !== text) store.setItem(key, text);
    }
    planDraftState().kept = true;
  } catch {
    planDraftState().kept = false;
  }
}

/** Keeps what the open editor holds, with what it is measured against. */
function planDraftKeep() {
  const s = planDraftState();
  if (!s.open || s.applying || s.held || !s.base) return;
  planDraftWrite({ ...planDraftNow(), base: s.base });
  planDraftShow();
}

/** Says in the editor's footer whether it has unsaved changes, and sets the browser's question
 * before the tab closes or reloads only while it has. */
function planDraftShow() {
  const s = planDraftState();
  const changed = planDraftChanged();
  const words = !changed ? "" : s.kept ? "Unsaved changes to this plan, kept in this browser" : "Unsaved changes to this plan";
  const line = $("#plan-editor-unsaved");
  if (line && line.textContent !== words) line.textContent = words;
  if (changed === s.armed || typeof window === "undefined") return;
  s.armed = changed;
  if (changed) window.addEventListener("beforeunload", planDraftBeforeUnload);
  else window.removeEventListener("beforeunload", planDraftBeforeUnload);
}

/** The browser's own "Leave site?" question. */
function planDraftBeforeUnload(e) {
  e.preventDefault();
  e.returnValue = "";
}

/** Puts `kept` ({ text, view, describe }) in the editor, as if typed there (the builder, the
 * graph and the check follow), without writing it back. */
function planDraftFill(kept) {
  const s = planDraftState();
  const editor = $("#plan-editor-text");
  s.applying = true;
  try {
    for (const [key, id] of planDraftFields()) {
      const field = $(id);
      if (field && field.value !== (kept.describe?.[key] ?? "")) field.value = kept.describe?.[key] ?? "";
    }
    if (editor && editor.value !== kept.text) {
      editor.value = kept.text;
      if (planBuilder.active()) planBuilder.load(kept.text);
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    }
    if (kept.view && $("#plan-editor-body")?.dataset.view !== kept.view) planBuilder.setView(kept.view, { focus: false });
  } finally {
    s.applying = false;
  }
}

/** Whether a kept draft has changes not run, scheduled or discarded. */
function planDraftUnsaved(draft) {
  return Boolean(draft) && planDraftDiffers(draft, draft.base);
}

/** As the editor opens (openPlanEditor, before it fills in from the message box): what was
 * kept comes back, into the message box and Describe, when the box is empty (after a reload,
 * in a second tab) or holds the plan it was kept from. Another plan opens as it is, and is
 * what changes are measured against; unsaved work it would replace is asked about once the
 * editor shows (planDraftOpened). The kept view to open on, or null. */
function planDraftResume() {
  const s = planDraftState();
  const composer = $("#composer-input");
  const incoming = composer?.value ?? "";
  const draft = planDraftRead();
  s.passing = false;
  s.held = null;
  if (planDraftResumes(draft, incoming)) {
    if (composer) composer.value = draft.text;
    for (const [key, id] of planDraftFields()) {
      const field = $(id);
      if (field) field.value = draft.describe[key];
    }
    s.base = draft.base;
    return draft.view;
  }
  s.base = { text: incoming, describe: planDraftDescribe() };
  if (planDraftUnsaved(draft)) s.held = draft;
  return null;
}

/** Whether kept `draft` comes back into an editor opening on the message box's `incoming`. */
function planDraftResumes(draft, incoming) {
  return Boolean(draft) && (!incoming.trim() || incoming === draft.text || incoming === draft.base.text);
}

/** The view the editor opening now comes back to (planDraftResume would), or null. */
function planDraftResumeView() {
  const draft = planDraftRead();
  return planDraftResumes(draft, $("#composer-input")?.value ?? "") ? draft.view : null;
}

/** Whether leaving the editor's route waits for the owner's answer (planDraftRouted asks, or
 * is asking): the page stays until then. */
function planDraftHolds() {
  const s = planDraftState();
  return s.open && !s.passing && (s.asking || (Boolean(s.route) && planDraftChanged()));
}

/** The editor shows (the end of openPlanEditor): what it holds is kept from now on. */
function planDraftOpened() {
  const s = planDraftState();
  s.open = true;
  const hash = planDraftHash();
  if (planDraftRoute(hash)) s.route = hash;
  if (s.held) planDraftAskHeld();
  else planDraftKeep();
  planDraftShow();
}

/** The editor opened with another plan than the unsaved one kept (from before a reload, or
 * another tab's): which one to keep editing. */
async function planDraftAskHeld() {
  const s = planDraftState();
  const replace = await confirmDialog({
    title: "Replace your unsaved plan?",
    body: "The plan editor kept changes to another plan that weren't run or scheduled, from before a reload or from another tab. Opening this plan replaces them.",
    confirm: "Replace unsaved plan",
    cancel: "Keep unsaved plan",
    danger: true,
    irreversible: true,
  });
  // The latest of it: another tab may have changed it meanwhile.
  const held = planDraftRead() ?? s.held;
  s.held = null;
  if (!replace && held && s.open) {
    planDraftFill(held);
    s.base = held.base;
  }
  planDraftKeep();
  planDraftShow();
}

/** Run plan and Schedule… leave the editor with the plan: nothing to ask, and it stays kept
 * until it has run or been scheduled (planDraftDone). */
function planDraftPass() {
  planDraftState().passing = true;
}

/** Plan `text` ran, or was scheduled: what was kept of it is forgotten, and the editor (if
 * it shows) has no unsaved changes. Another plan leaves the kept one as it is. */
function planDraftDone(text) {
  const draft = planDraftRead();
  if (draft && draft.text.trim() !== String(text ?? "").trim()) return;
  planDraftWrite(null);
  const s = planDraftState();
  if (s.open) s.base = { text: planDraftNow().text, describe: planDraftDescribe() };
  planDraftShow();
}

/** Discards what changed since the editor opened: the plan and Describe go back to how they
 * opened, the message box too, and what is kept is the editor as it opened (#2894), so no
 * older kept draft, or its issue, comes back. */
function planDraftDiscard() {
  const s = planDraftState();
  if (s.base) {
    planDraftFill({ ...s.base, view: null });
    const composer = $("#composer-input");
    if (composer) composer.value = s.base.text;
    planDraftWrite({ ...planDraftNow(), base: s.base });
  } else {
    planDraftWrite(null);
  }
  planDraftShow();
}

/** An opener filled Describe's fields `keys` (of planDraftFields) in as the editor opened, such
 * as Draft with a model… from Board items naming the issue (#2894): the editor opened with
 * them, so Discard goes back to them, and the kept draft follows at once. */
function planDraftOpenedWith(...keys) {
  const s = planDraftState();
  if (!s.open || !s.base) return;
  const now = planDraftDescribe();
  const describe = { ...s.base.describe };
  for (const key of keys) describe[key] = now[key];
  s.base = { ...s.base, describe };
  planDraftKeep();
  planDraftShow();
}

/** Whether the editor may be left now: at once without unsaved changes (or by Run plan and
 * Schedule…), else once the owner chooses Discard, which discards them. */
async function planDraftMayLeave() {
  const s = planDraftState();
  if (s.passing || !planDraftChanged()) return true;
  if (s.asking) return false;
  s.asking = true;
  let discard = false;
  try {
    discard = await confirmDialog({
      title: "Discard your changes to the plan?",
      body: "What you changed in the plan editor since it opened hasn't run or been scheduled, and is lost. The plan goes back to how it opened.",
      confirm: "Discard changes",
      cancel: "Keep editing",
      danger: true,
      irreversible: true,
    });
  } finally {
    s.asking = false;
  }
  if (discard) planDraftDiscard();
  return discard;
}

/** The editor no longer shows. Left with nothing unsaved, nothing is kept; unsaved work it
 * didn't ask about (Run plan or Schedule… still sending, a sign-out) stays kept. */
function planDraftLeft() {
  const s = planDraftState();
  if (!s.open) return;
  if (!s.passing && !s.held && !planDraftChanged()) planDraftWrite(null);
  Object.assign(s, { open: false, passing: false, held: null, route: null });
  planDraftShow();
}

/** The page's Back: with unsaved changes, it asks first, and goes on once they are
 * discarded. In the capture phase, so the button's own handler doesn't leave first. */
function planDraftCloseClicked(e) {
  const button = e.target?.closest?.("#plan-editor-close");
  const s = planDraftState();
  if (!button || button === s.letThrough || !planDraftChanged()) return;
  e.preventDefault();
  e.stopPropagation();
  planDraftMayLeave().then((leave) => {
    if (!leave) {
      $("#plan-editor-text")?.focus();
      return;
    }
    s.letThrough = button;
    try {
      button.click();
    } finally {
      s.letThrough = null;
    }
  });
}

/** The page's route changed. Moving between the editor's views keeps it; leaving it for
 * another route, or by the browser's Back, with unsaved changes asks first, the page still
 * showing (planEditorApply leaves it to this): Keep editing goes back to the editor's entry in
 * the history, leaving the one it went to as it was (Forward after the browser's Back from the
 * page's first entry, else Back); Discard changes closes it. */
async function planDraftRouted() {
  const s = planDraftState();
  const hash = planDraftHash();
  if (planDraftRoute(hash)) {
    s.route = hash;
    return;
  }
  const left = s.route;
  if (!left || !s.open) return;
  s.route = null;
  if (await planDraftMayLeave()) {
    planEditorClose();
    planDraftLeft();
    return;
  }
  const win = planEditorWindow();
  if (!win) location.replace(left);
  else win.history.go(planEditorAtBase(win) ? 1 : -1);
}

/** Another tab changed the kept work: the open editor takes it up, so it doesn't write its
 * older copy over it. Forgotten there (run, scheduled or discarded), this one has nothing
 * unsaved either. */
function planDraftTakeUp(e) {
  if (e.key !== null && e.key !== planDraftKey()) return;
  const s = planDraftState();
  if (!s.open || s.held) return;
  const draft = planDraftRead();
  if (draft) {
    planDraftFill(draft);
    s.base = draft.base;
  } else {
    s.base = { text: planDraftNow().text, describe: planDraftDescribe() };
  }
  planDraftShow();
}

/** Wires the plan editor's keeping, after its page (initPlanEditorPage): its text, view and
 * Describe's fields as they change, how it is left, and the other tabs' changes. */
function initPlanDraftKeep() {
  const editor = $("#plan-editor-text");
  if (!editor) return;
  editor.addEventListener("input", planDraftKeep);
  $("#plan-describe")?.addEventListener("input", planDraftKeep);
  const body = $("#plan-editor-body");
  if (body && typeof MutationObserver === "function") {
    new MutationObserver(planDraftKeep).observe(body, { attributes: true, attributeFilter: ["data-view"] });
  }
  document.body.addEventListener("click", planDraftCloseClicked, { capture: true });
  window.addEventListener("hashchange", planDraftRouted);
  window.addEventListener("storage", planDraftTakeUp);
  const hash = planDraftHash();
  planDraftState().route = planDraftRoute(hash) ? hash : null;
}
