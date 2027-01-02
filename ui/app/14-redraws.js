// ---------- redraws coalesced to a frame (#3184) ----------
// A live update (an event, held changes released, a state read) doesn't draw its pane at once:
// it asks for it (requestRedraw), and the pane is drawn once, from the state then, however many
// asks came meanwhile. The draw waits for the next frame (requestAnimationFrame, else a 16 ms
// timer), and while asks keep coming, frame after frame, for the first frame without one, up to
// `burstFrames` frames (about 130 ms at 60 Hz): a burst of events draws each pane it changes
// once. A frame's draws that run over `budgetMs` leave the panes left to the next frame. While
// the page is in the background nothing is drawn: the panes asked for are drawn once it shows
// again. What a pane holds that doesn't show (a collapsed pane, a closed <details>) waits further,
// as deferWhileHidden puts it off, while its counts change in place. An ask that only changed
// some of Tasks' items (`rows`) draws only their cards again: the others' stay as they were.

/** The scheduler's state: the panes asked for (`due`), those of them asked for whole and not
 * only for some rows (`whole`), the ids of Tasks' items said to have changed (`ids`), the frame
 * asked for, the asks since it was asked for, and the frames waited for the asks to stop. */
function redraws() {
  redraws.state ??= {
    due: new Set(), whole: new Set(), ids: new Set(), frame: null, first: false, asked: 0, waited: 0, burstFrames: 8, frameMs: 16, budgetMs: 40,
  };
  return redraws.state;
}

/** The panes a live update draws again, in the order a frame draws them. "needs-you" is drawn
 * by "tasks" and "inbox" too. */
function redrawOrder() {
  return ["peers", "tasks", "inbox", "needs-you", "standin", "feed"];
}

/** Draws `pane` now, by the function that draws it: Tasks, unless `whole`, only the cards of
 * the items that changed, those of `ids` among them. */
function redrawPane(pane, whole = true, ids = []) {
  if (pane === "tasks") {
    if (whole) renderTasks();
    else renderTasks({ rows: true, ids });
  } else if (pane === "peers") renderPeers();
  else if (pane === "inbox" && typeof renderInbox === "function") renderInbox();
  else if (pane === "needs-you" && typeof renderNeedsYou === "function") renderNeedsYou();
  else if (pane === "standin" && typeof renderStandin === "function") renderStandin();
  else if (pane === "feed" && typeof feedRedraw === "function") feedRedraw();
}

/** Asks for `pane` (one of redrawOrder) to be drawn again, once, at a frame to come. With
 * `rows`, what changed is only some of its items (Tasks'; `ids`, if known): only their cards are
 * drawn again, unless another ask meanwhile wants it whole. */
function requestRedraw(pane, { rows = false, ids = [] } = {}) {
  const s = redraws();
  s.due.add(pane);
  if (!rows) s.whole.add(pane);
  for (const id of ids) s.ids.add(id);
  watchPageShown();
  if (s.frame) s.asked += 1;
  else redrawNextFrame();
}

/** Asks for the next frame, unless the page is in the background: then its coming back draws. */
function redrawNextFrame() {
  const s = redraws();
  s.frame = null;
  if (pageHidden()) return;
  s.frame = typeof requestAnimationFrame === "function"
    ? { raf: requestAnimationFrame(redrawFrame) }
    : { timer: setTimeout(redrawFrame, s.frameMs) };
}

/** A frame: draws the panes asked for, unless asks came since the last frame and the burst
 * hasn't waited `burstFrames` yet. */
function redrawFrame() {
  const s = redraws();
  s.frame = null;
  if (!s.due.size || pageHidden()) return;
  // The first state already drew the feed. Give peers their own frame, without
  // waiting for a quiet stream, and leave Tasks for the next frame (#3688).
  if (s.first) return flushRedraws({ budgetMs: 0 });
  if (s.asked > 0 && s.waited < s.burstFrames) {
    s.asked = 0;
    s.waited += 1;
    redrawNextFrame();
    return;
  }
  flushRedraws({ budgetMs: s.budgetMs });
}

/** Draws each pane asked for now, once each, in redrawOrder: those drawn. With `budgetMs`, the
 * panes left once the draws took that long wait for the next frame. A pane that fails to draw
 * doesn't stop the others; the first error is thrown after them. */
function flushRedraws({ budgetMs = Infinity } = {}) {
  const s = redraws();
  if (s.frame?.raf != null && typeof cancelAnimationFrame === "function") cancelAnimationFrame(s.frame.raf);
  if (s.frame?.timer != null) clearTimeout(s.frame.timer);
  Object.assign(s, { frame: null, first: false, asked: 0, waited: 0 });
  const drawn = [];
  if (pageHidden()) return drawn;
  const start = redrawClock();
  let failed = null;
  for (const pane of redrawOrder()) {
    if (!s.due.has(pane)) continue;
    if (drawn.length && redrawClock() - start >= budgetMs) break;
    s.due.delete(pane);
    const whole = s.whole.delete(pane);
    if (pane === "needs-you" && (drawn.includes("tasks") || drawn.includes("inbox"))) continue;
    const ids = pane === "tasks" ? [...s.ids] : [];
    if (pane === "tasks") s.ids.clear();
    try {
      // Needs you is above Tasks: as it grows, the card read stays where it is.
      keepTasksPlace(() => redrawPane(pane, whole, ids));
    } catch (err) {
      failed ??= err;
    }
    drawn.push(pane);
  }
  if (s.due.size) redrawNextFrame();
  if (failed) throw failed;
  return drawn;
}

/** The time in ms, for budgets: performance.now(), else Date.now(). */
function redrawClock() {
  return typeof performance === "object" && typeof performance?.now === "function" ? performance.now() : Date.now();
}

// ---------- the reader's place in Tasks (#5173) ----------

/** Runs `draw`, which may change Tasks or what is above it, and keeps the reader's place: the
 * first card in view stays at its height on the screen, also when cards above it grow, go or
 * come (with none in view, nothing scrolls: the reader is elsewhere on the page), and a focus in
 * a card that the draw took off the page, or the find hides, goes to the like control, else to
 * the card's heading, without scrolling; one in Tasks but in no card, such as on the toggle of a
 * group that went, goes to Tasks' own heading. A pane at its very top stays there, so what comes
 * first shows, unless the focus or selected text is in a card: then someone reads there. Answers
 * what `draw` does. */
function keepTasksPlace(draw) {
  const list = keepTasksPlace.on || typeof document !== "object" ? null : document.querySelector?.("#task-list");
  if (!list) return draw();
  const cards = () => [...list.querySelectorAll("[data-key]")].filter((n) => /^(task|plan):/.test(n.getAttribute("data-key")));
  const scroller = tasksScroller();
  const active = document.activeElement;
  const inList = Boolean(active) && list.contains(active);
  // Its card, not its group, which has a key too.
  const old = inList ? active.closest('[data-key^="task:"], [data-key^="plan:"]') : null;
  const picked = typeof getSelection === "function" ? getSelection() : null;
  const reads = old !== null || Boolean(picked && !picked.isCollapsed && list.contains(picked.anchorNode));
  const scrolled = Boolean(scroller) && (scroller.scrollTop > 0 || reads);
  const before = scrolled || old ? cards() : [];
  // Those from the first in view on, each with its height: the first may be gone after.
  const head = document.querySelector("#tasks-pane .pane-head");
  const top = scrolled && scroller.id === "tasks-pane" ? head?.getBoundingClientRect().bottom ?? 0 : 0;
  const bottom = !scrolled ? 0 : scroller.id === "tasks-pane" ? scroller.getBoundingClientRect().bottom : scroller.clientHeight;
  const below = scrolled ? before.map((node) => ({ key: node.getAttribute("data-key"), box: node.getBoundingClientRect() }))
    .filter(({ box }) => box.height > 0 && box.bottom > top) : [];
  const seen = below.some(({ box }) => box.top < bottom) ? below : [];
  keepTasksPlace.on = true;
  try {
    return draw();
  } finally {
    keepTasksPlace.on = false;
    // A card the find hides can't have the focus, nor show where the reader was.
    const now = new Map(seen.length || old ? cards().filter((node) => !node.matches(".pane-find-miss"))
      .map((node) => [node.getAttribute("data-key"), node]) : []);
    // A card kept but hidden loses the focus too, at once or only as the browser next renders.
    const gone = inList && (!active.isConnected || Boolean(active.closest(".pane-find-miss")));
    if (gone && (focusIsLost() || document.activeElement === active)) tasksRefocus(active, old, before, now);
    for (const { key, box } of seen) {
      const at = now.get(key)?.getBoundingClientRect();
      if (!at?.height) continue;
      if (at.top !== box.top) scroller.scrollTop += at.top - box.top;
      break;
    }
  }
}

/** What scrolls Tasks: its pane, or the page where the panes are under each other. */
function tasksScroller() {
  const pane = document.querySelector("#tasks-pane");
  if (!pane || typeof getComputedStyle !== "function") return null;
  return /auto|scroll/.test(getComputedStyle(pane)?.overflowY ?? "") ? pane : document.scrollingElement ?? null;
}

/** Whether the focus is on nothing, as once its element left the page. */
function focusIsLost() {
  const active = document.activeElement;
  return !active || active === document.body || !active.isConnected;
}

/** Focuses what is like `focused`, which was in card `old` (null: in none): in the card's new
 * element (`now`, by key), else that card's heading, else the next card's that still shows, else
 * Tasks' own. A like control in a part now closed can't take the focus: the heading does. */
function tasksRefocus(focused, old, before, now) {
  const card = old ? now.get(old.getAttribute("data-key")) : null;
  const like = card ? reconcileFocusLike(focused, old, card) : null;
  // Disabled while the owner's request runs: the request gives it the focus back as it ends.
  if (like?.disabled) return;
  const at = before.indexOf(old);
  const near = old ? [...before.slice(at), ...before.slice(0, at).reverse()]
    .map((node) => now.get(node.getAttribute("data-key"))).find(Boolean) : null;
  for (const target of [like, near?.querySelector(".task-title"), document.querySelector("#tasks-h")]) {
    if (!target) continue;
    if (target !== like && !target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
    target.focus({ preventScroll: true });
    if (document.activeElement === target) return;
  }
}

// ---------- a keyed list (#3184) ----------

/** Draws `items` into `parent`, one child each, keyed by `key(item)`: a child whose key is still
 * listed is kept, given to `update(node, item)` (which may answer a node to replace it, put in
 * its place) and moved into place; a new key gets `create(item)`; a key gone is removed. Each
 * child carries its key in data-key. The nodes of `tail` (a placeholder, a nested list) follow
 * the rows, in that order; any other child goes. Only what is out of place moves; the element
 * that had the focus has it again if it is still on the page, else, its row replaced, the new
 * row's element named alike (reconcileFocusSelector); and the parent keeps its scroll.
 * Answers the children in order, without the tail. */
function reconcileList(parent, items, { key, create, update = null, tail = [] }) {
  const focused = typeof document === "object" && parent.contains(document.activeElement) ? document.activeElement : null;
  const top = parent.scrollTop;
  const kept = new Map();
  const tailed = new Set(tail.filter(Boolean));
  for (const child of [...parent.children]) {
    if (tailed.has(child)) continue;
    const k = child.getAttribute("data-key");
    if (k !== null && !kept.has(k)) kept.set(k, child);
    else child.remove();
  }
  let refocus = null;
  const nodes = items.map((item) => {
    const k = String(key(item));
    const old = kept.get(k);
    kept.delete(k);
    const node = old ? (update?.(old, item) ?? old) : create(item);
    // A node made anew in its place: the old one goes.
    if (old && node !== old) {
      if (focused && old.contains(focused)) refocus = { node, old };
      old.remove();
    }
    node.setAttribute("data-key", k);
    return node;
  });
  for (const node of kept.values()) node.remove();
  let prev = null;
  const all = [...nodes, ...tailed];
  for (const node of all) {
    const there = prev ? prev.nextElementSibling : parent.firstElementChild;
    if (there !== node) {
      // One row out of the way moves to its place, after the nearest row before it that is in the
      // list: those it passes, and those after it, keep their selection and scroll.
      if (there?.nextElementSibling === node) {
        let at = all.indexOf(there) - 1;
        while (!parent.contains(all[at])) at -= 1;
        all[at].after(there);
      } else if (prev) prev.after(node);
      else parent.prepend(node);
    }
    prev = node;
  }
  if (focused?.isConnected && document.activeElement !== focused) focused.focus({ preventScroll: true });
  else if (refocus && !focused.isConnected) {
    const target = reconcileFocusLike(focused, refocus.old, refocus.node);
    if (target?.isConnected) target.focus({ preventScroll: true });
  }
  if (typeof top === "number" && parent.scrollTop !== top) parent.scrollTop = top;
  return nodes;
}

/** reconcileList's `create` and `update` for rows drawn whole by `draw(item)`: a row is kept as
 * it is while what it says (`says(item)`, a string of everything the row shows and does) is the
 * same, and drawn again only once that changed, so a change to one row draws no other. */
function keyedRows(draw, says) {
  const create = (item, said = says(item)) => {
    const node = draw(item);
    node.rowSays = said;
    return node;
  };
  return {
    create: (item) => create(item),
    update: (old, item) => {
      const said = says(item);
      return old.rowSays === said ? old : create(item, said);
    },
  };
}

/** A selector that finds, in a row that replaces `row`, the element like `focused` (in `row`):
 * by its id, data-focus or data-inbox-focus, or the key a Tasks card's control carries (its
 * step's pause, wait, move, retry or merge release); null when `focused` is the row itself, ""
 * when nothing names it. */
function reconcileFocusSelector(focused, row) {
  if (focused === row) return null;
  const id = focused.getAttribute("id");
  if (id) return `#${typeof CSS === "object" && CSS.escape ? CSS.escape(id) : id}`;
  for (const attr of ["data-focus", "data-inbox-focus", "data-pause", "data-wait-for", "data-move", "data-step-retry", "data-release-step"]) {
    const value = focused.getAttribute(attr);
    if (value !== null) return `[${attr}="${value.replace(/["\\]/g, "\\$&")}"]`;
  }
  return "";
}

/** The element of `row`, drawn in place of `old`, that is like `focused` (in `old`): the one
 * reconcileFocusSelector finds, or for one that nothing names, such as a disclosure, the one of
 * its kind that says the same, in the same place among those that do. Null when there is none. */
function reconcileFocusLike(focused, old, row) {
  const selector = reconcileFocusSelector(focused, old);
  if (selector === null) return row;
  if (selector) return row.querySelector(selector);
  const says = (node) => node.getAttribute("aria-label") ?? node.textContent.trim();
  const alike = (root) => [...root.querySelectorAll(focused.localName)].filter((node) => says(node) === says(focused));
  return says(focused) ? alike(row)[alike(old).indexOf(focused)] ?? null : null;
}

// ---------- a list shown a page at a time (#3184) ----------

/** Draws the first rows of `items` into list `list` (reconcileList, keyed by `key`), `page` more
 * each time its Show more button, after the list, is pressed. Each row says where it is in the
 * whole list (aria-posinset, aria-setsize), so a screen reader counts every item, drawn or not; a
 * row that has the focus stays drawn. Show more keeps the focus while more are left; once none
 * are, the focus goes to the first row it drew (`focusRow(row)`, else the row's first button or
 * link, else the row). As Show more draws, a visually hidden status says how many show; a later
 * draw that changes that clears it rather than have it read out. `tail`, as reconcileList's,
 * follows the rows in the list. After Show more draws, `onShow(rows)` runs, if given. Answers the
 * rows drawn. */
function windowList(list, items, { key, create, update = null, page = 50, noun = "items", focusRow = null, tail = [], onShow = null }) {
  list.windowPage = page;
  list.windowShown = Math.max(list.windowShown ?? 0, Math.min(items.length, page));
  // A row that has the focus stays drawn, wherever it moved.
  const focused = typeof document === "object" && list.contains(document.activeElement)
    ? document.activeElement.closest?.("[data-key]")?.getAttribute("data-key") : null;
  if (focused != null) {
    const at = items.findIndex((item) => String(key(item)) === focused);
    if (at >= list.windowShown) list.windowShown = at + 1;
  }
  const shown = items.slice(0, list.windowShown);
  const rows = reconcileList(list, shown, { key, create, update, tail });
  rows.forEach((row, i) => {
    row.setAttribute("aria-posinset", String(i + 1));
    row.setAttribute("aria-setsize", String(items.length));
  });
  const left = items.length - shown.length;
  const more = windowMore(list, items, { key, create, update, page, noun, focusRow, tail, onShow });
  more.hidden = left <= 0;
  const words = left > 0 ? `Show ${Math.min(page, left)} more` : "";
  if (more.textContent !== words) more.textContent = words;
  // The status speaks only as Show more draws: a live update that changes how many there are
  // would have it read out each time, so words no longer true are cleared instead.
  const status = list.windowStatus;
  const said = items.length > page ? `Showing ${shown.length} of ${items.length} ${noun}` : "";
  if (list.windowAnnounce) {
    if (status.textContent !== said) status.textContent = said;
  } else if (status.textContent && status.textContent !== said) status.textContent = "";
  return rows;
}

/** List `list`'s Show more button and status line, put after it the first time (or once the
 * list moved away from them); each press draws `page` more of the latest items the list was
 * drawn with. A list whose group is off the page, its button with it, keeps that button. */
function windowMore(list, items, options) {
  list.windowItems = items;
  list.windowOptions = options;
  const was = list.windowMoreButton;
  if (was && list.parentNode && was.parentNode === list.parentNode) return was;
  was?.remove();
  list.windowStatus?.remove();
  const status = el("p", { class: "visually-hidden", role: "status" });
  const more = el("button", {
    type: "button", class: "btn small window-more", hidden: true,
    ...(list.id ? { "aria-controls": list.id } : {}),
    onclick: () => {
      const before = list.windowShown;
      list.windowShown = before + list.windowPage;
      list.windowAnnounce = true;
      let rows;
      try {
        rows = windowList(list, list.windowItems, list.windowOptions);
      } finally {
        list.windowAnnounce = false;
      }
      list.windowOptions.onShow?.(rows);
      const first = rows[before];
      if (!more.hidden || !first) return;
      const { focusRow } = list.windowOptions;
      if (focusRow) focusRow(first);
      else {
        const target = first.querySelector("button, a[href]") ?? first;
        if (target === first && !first.hasAttribute("tabindex")) first.setAttribute("tabindex", "-1");
        target.focus();
      }
    },
  });
  list.after(more, status);
  list.windowMoreButton = more;
  list.windowStatus = status;
  return more;
}

// ---------- a big first draw in chunks (#3184) ----------

/** Draws `items` with `drawOne(item, i)` in chunks of at most about `budgetMs` each, the next
 * chunk at the next frame (requestAnimationFrame, else a timer), so no one task runs long:
 * answers { cancel, done }, `done` a promise that resolves with whether every item was drawn
 * (false once cancelled). With `now`, the clock it measures by. */
function drawInChunks(items, drawOne, { budgetMs = 40, now = redrawClock } = {}) {
  let cancelled = false;
  let next = 0;
  let finish;
  const done = new Promise((resolve) => {
    finish = resolve;
  });
  const chunk = () => {
    if (cancelled) return finish(false);
    const start = now();
    do {
      drawOne(items[next], next);
      next += 1;
    } while (next < items.length && now() - start < budgetMs);
    if (next >= items.length) return finish(true);
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(chunk);
    else setTimeout(chunk, 0);
    return undefined;
  };
  if (items.length) chunk();
  else finish(true);
  return {
    cancel: () => {
      if (cancelled || next >= items.length) return;
      cancelled = true;
    },
    done,
  };
}
