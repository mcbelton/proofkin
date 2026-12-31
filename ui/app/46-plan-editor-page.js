// ---------- the plan editor's page ----------
// The plan editor is a page of its own (#plan-editor-page), in place of the main page while it
// shows. Each of its views has its own address, #plan/edit/<view> (builder, text, describe,
// graph); choosing a view adds an entry to the browser's history, so Back and Forward go
// through the views it showed, and Back from the first leaves the page. Each entry the page
// adds says how many of its entries lead to it (history.state.planEditor), so its own Back
// goes back through all of them at once.

/// What the address asks for: { view } for the plan editor's page, the view null for
/// `#plan/edit` alone or a view it doesn't have (the editor shows the one used last); null for
/// another page.
function planEditorRoute(hash) {
  const m = /^#plan\/edit(?:\/([\w-]*))?$/.exec(hash ?? "");
  if (!m) return null;
  return { view: ["builder", "text", "describe", "graph"].includes(m[1]) ? m[1] : null };
}

/// The address of the editor's view `view`.
function planEditorHash(view) {
  return `#plan/edit/${view}`;
}

/// The window whose address and history the page uses: none on a page without them.
function planEditorWindow() {
  return typeof window === "object" && window?.history && window.location ? window : null;
}

/// Whether the plan editor's page shows.
function planEditorShown() {
  const page = document.getElementById("plan-editor-page");
  return Boolean(page && !page.hidden);
}

/// The view the editor shows now.
function planEditorView() {
  return document.getElementById("plan-editor-body")?.dataset.view || "builder";
}

/// How many of the history's entries, up to the one shown, the page added since it opened; 0
/// for an entry it didn't add.
function planEditorDepth(win) {
  const n = Number(win?.history.state?.planEditor);
  return Number.isInteger(n) && n > 0 ? n : 0;
}

/// Marks the history's entry the page opens over (`state` with planEditorBase, at `url`), so
/// Keep editing (planDraftRouted) knows when the browser's Back went there from the page.
function planEditorMarkBase(win, state, url) {
  win.history.replaceState({ ...(state && typeof state === "object" ? state : {}), planEditorBase: true }, "", url);
}

/// Whether the history's entry shown is the one the page opened over (planEditorMarkBase).
function planEditorAtBase(win) {
  return win?.history.state?.planEditorBase === true && !planEditorDepth(win);
}

/// The page's header for `kind`: what it edits, and what Back does with it.
function planEditorHeader(kind) {
  const lead = kind === "lead";
  $("#plan-editor-h").textContent = lead ? "The lead's plan" : "New plan";
  $("#plan-editor-what").textContent = lead
    ? "The plan the lead asks to run, for you to change before it runs. Back leaves the lead's request waiting."
    : "The plan in the message box. Run plan starts it and shows it in Tasks; leaving with unsaved changes asks first.";
}

/// Shows the page in place of the main page, on view `view`: `kind` says what it edits ("new"
/// for the message box's plan, "lead" for a lead's plan from its approval card), and `opener`
/// gets the focus back when it closes (else what has it now). Unless `push` is false (the
/// address is the page's already), the history gets an entry for the view, so Back leaves it.
function planEditorShow(view, { kind = "new", opener = null, push = true } = {}) {
  const page = $("#plan-editor-page");
  const was = !page.hidden;
  page.hidden = false;
  const main = document.querySelector(".layout");
  if (main) main.hidden = true;
  page.dataset.kind = kind;
  planEditorHeader(kind);
  if (was) return;
  page.opener = opener ?? document.activeElement;
  const win = planEditorWindow();
  if (!push || !win) return;
  planEditorMarkBase(win, win.history.state, `${win.location.pathname}${win.location.search}${win.location.hash}`);
  win.history.pushState({ planEditor: 1 }, "", planEditorHash(view));
}

/// The editor shows `view` (planBuilder.setView): while the page shows, the history gets an
/// entry for it, so Back goes to the view before.
function planEditorViewShown(view) {
  const win = planEditorWindow();
  if (!win || !planEditorShown()) return;
  const hash = planEditorHash(view);
  if (win.location.hash === hash) return;
  win.history.pushState({ planEditor: planEditorDepth(win) + 1 }, "", hash);
}

/// Hides the page and shows the main page again (unless Settings or Get started has the
/// window, and with it the focus), then tells the parts that listen for its "close" (the
/// message box gets the plan back, a lead's plan its own text back). The focus goes back to
/// what opened it, or to the message box, unless `focus` is false.
function planEditorClose(focus = true) {
  const page = $("#plan-editor-page");
  if (page.hidden) return;
  page.hidden = true;
  const main = document.querySelector(".layout");
  // Settings, Get started and the Inbox (#3523) are pages of their own, which hide the panes.
  const elsewhere = ["settings", "start", "inbox-page"].some((id) => document.getElementById(id)?.hidden === false)
    || /^#inbox(?:[/?]|$)/.test(planEditorWindow()?.location?.hash ?? "");
  if (main && !elsewhere) main.hidden = false;
  const opener = page.opener;
  page.opener = null;
  if (focus && !elsewhere) {
    const usable = opener?.isConnected && opener !== document.body && !opener.closest?.("[hidden], dialog:not([open])");
    (usable ? opener : $("#composer-input"))?.focus();
  }
  page.dispatchEvent(new Event("close"));
}

/// Leaves the page as the browser's Back would from its first view: it closes, and the history
/// goes back through the entries it added, to the page it was opened from.
function planEditorLeave(focus = true) {
  const win = planEditorWindow();
  const depth = planEditorDepth(win);
  planEditorClose(focus);
  planDraftLeft();
  if (!win) return;
  if (depth) win.history.go(-depth);
  else if (planEditorRoute(win.location.hash)) win.history.replaceState(null, "", `${win.location.pathname}${win.location.search}`);
}

/// Opens or closes the page as the address says (a link, a reload, the browser's Back or
/// Forward): a view of it shows that view; another page's address closes it, unless it has
/// unsaved changes (planDraftHolds), which planDraftRouted asks about first. Come to by its
/// address alone, the page opens on the message box's plan (or the work kept unsaved, on its
/// view), and the main page goes under it in the history, so Back leaves it there.
function planEditorApply(hash) {
  const route = planEditorRoute(hash);
  if (!route) {
    if (!planDraftHolds()) planEditorClose();
    return;
  }
  const win = planEditorWindow();
  const shown = planEditorShown();
  const view = route.view ?? (shown ? planEditorView() : planDraftResumeView() ?? planBuilder.view());
  if (win && !planEditorDepth(win)) {
    planEditorMarkBase(win, null, `${win.location.pathname}${win.location.search}`);
    win.history.pushState({ planEditor: 1 }, "", planEditorHash(view));
  } else if (win && !route.view) {
    win.history.replaceState(win.history.state, "", planEditorHash(view));
  }
  // Settings shows the main page again as the address changes: the page keeps it hidden.
  const main = document.querySelector(".layout");
  if (main) main.hidden = true;
  if (!shown) {
    openPlanEditor(view, { push: false });
    return;
  }
  if (planEditorView() === view) return;
  planBuilder.setView(view, { focus: false });
  document.querySelector("#plan-view [aria-checked=\"true\"]")?.focus();
}

/// Shows Tasks: expanded and not behind a maximized pane, and the pane shown on a phone.
function planEditorShowTasks() {
  if (typeof setLayout !== "function" || typeof paneLayout === "undefined") return;
  let next = paneLayout;
  if (next.right.collapsed) next = layoutToggle(next, "right");
  if (next.maximized && next.maximized !== "right") next = layoutMaximize(next, next.maximized);
  const phone = planEditorWindow()?.matchMedia?.("(max-width: 760px)").matches;
  if (phone && next.tab !== "right") next = layoutTab(next, "right");
  if (next !== paneLayout) setLayout(next);
}

/// After Run plan started plan `plan`: the page closes, and Tasks shows the plan's card,
/// scrolled into view with the focus, as soon as its steps have come (`tries` more looks, a
/// quarter of a second apart).
function planEditorToTasks(plan, tries = 40) {
  planEditorLeave(false);
  planEditorShowTasks();
  revealStartedPlan(plan, tries, (key) => taskGroupsReveal(key, () => {}));
}

/// The editor and Run now can both answer before the live stream brings the plan's steps.
function revealStartedPlan(plan, tries, reveal) {
  const came = state.tasks.some((t) => t.plan === plan) || document.getElementById(`plan-${plan}`);
  if (came || tries <= 0) {
    reveal(`plan:${plan}`);
    return;
  }
  setTimeout(() => revealStartedPlan(plan, tries - 1, reveal), 250);
}

/// Wires the page: its Back, and the address (the browser's Back and Forward, a link, a reload).
function initPlanEditorPage() {
  $("#plan-editor-close").addEventListener("click", () => planEditorLeave());
  const win = planEditorWindow();
  if (!win?.addEventListener) return;
  win.addEventListener("hashchange", () => planEditorApply(win.location.hash));
  if (planEditorRoute(win.location.hash)) planEditorApply(win.location.hash);
}
