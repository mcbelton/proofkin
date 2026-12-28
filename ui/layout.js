// Proofkin web UI: the page's layout. The peers pane (aside.sidebar) and the tasks pane
// (.tasks-panel) collapse to a slim rail with their title and counts, and any pane, the
// conversation too, can fill the page (maximize). The borders between the panes resize, by
// dragging them or with the arrow keys once focused, and so does the border between the feed
// and the message box. Each card in a pane collapses to its heading, and the message box
// collapses so the feed grows. The layout is kept per browser (localStorage) and Reset layout
// returns to the default. On narrow screens the panes are tabs.
// The pure state functions at the top are tested in node (tests/layout.test.cjs); the rest
// uses app.js helpers ($, el, icon, toast, state) when it runs.
"use strict";

const LAYOUT_KEY = "proofkin-layout";
/** The panes, as the layout names them: the peers pane, the conversation and the tasks pane. */
const LAYOUT_PANES = ["left", "main", "right"];
/** Smallest and largest sizes in pixels: the side panes' widths, the message box's height. */
const LAYOUT_LIMITS = { left: [220, 640], right: [260, 760], composer: [120, 720] };
/** How far an arrow key moves a border; with Shift, the larger step. */
const LAYOUT_STEP = 16;
const LAYOUT_BIG_STEP = 64;

/** The default layout: both side panes open at their default widths (null: the stylesheet's),
 * nothing maximized, the message box open at its own height, every card open, and the
 * conversation's tab on narrow screens. */
function layoutDefault() {
  return {
    left: { collapsed: false, width: null },
    right: { collapsed: false, width: null },
    maximized: null,
    composer: { collapsed: false, height: null },
    cards: [],
    tab: "main",
  };
}

const layoutCopy = (layout) => JSON.parse(JSON.stringify(layout));

function layoutClamp(size, [min, max], room) {
  const top = Math.max(min, Math.min(max, Number.isFinite(room) ? room : max));
  return Math.min(top, Math.max(min, Math.round(size)));
}

/** A saved layout as the page can use it: unknown or broken parts take their defaults and
 * sizes stay within their limits. */
function layoutClean(saved) {
  const layout = layoutDefault();
  if (!saved || typeof saved !== "object") return layout;
  const size = (value, limits) => (Number.isFinite(value) ? layoutClamp(value, limits) : null);
  for (const pane of ["left", "right"]) {
    layout[pane] = {
      collapsed: saved[pane]?.collapsed === true,
      width: size(saved[pane]?.width, LAYOUT_LIMITS[pane]),
    };
  }
  layout.composer = {
    collapsed: saved.composer?.collapsed === true,
    height: size(saved.composer?.height, LAYOUT_LIMITS.composer),
  };
  layout.maximized = LAYOUT_PANES.includes(saved.maximized) ? saved.maximized : null;
  layout.cards = Array.isArray(saved.cards)
    ? [...new Set(saved.cards.filter((id) => typeof id === "string" && /^[\w-]{1,40}$/.test(id)))]
    : [];
  layout.tab = LAYOUT_PANES.includes(saved.tab) ? saved.tab : "main";
  return layout;
}

/** The layout this browser kept, or the default. */
function layoutRead(storage) {
  try {
    return layoutClean(JSON.parse(storage.getItem(LAYOUT_KEY) ?? "null"));
  } catch {
    return layoutDefault();
  }
}

/** Keeps the layout in this browser (a browser that keeps nothing keeps the page's). */
function layoutWrite(storage, layout) {
  try {
    storage.setItem(LAYOUT_KEY, JSON.stringify(layoutClean(layout)));
  } catch {
    // Private windows may refuse to store: the layout lasts as long as the page.
  }
}

/** Forgets the kept layout: the default again. */
function layoutReset(storage) {
  try {
    storage.removeItem(LAYOUT_KEY);
  } catch {
    // Nothing was kept.
  }
  return layoutDefault();
}

/** Collapses a side pane ("left" or "right") to its rail, or expands it again. A maximized
 * pane that collapses is no longer maximized. */
function layoutToggle(layout, pane) {
  const next = layoutCopy(layout);
  next[pane].collapsed = !next[pane].collapsed;
  if (next[pane].collapsed && next.maximized === pane) next.maximized = null;
  return next;
}

/** Makes a pane fill the page, or the panes share it again when it already does. A collapsed
 * side pane expands to fill it. */
function layoutMaximize(layout, pane) {
  const next = layoutCopy(layout);
  next.maximized = next.maximized === pane ? null : pane;
  if (next.maximized && pane !== "main") next[pane].collapsed = false;
  return next;
}

/** Sets a side pane's width or the message box's height ("composer") to `size` pixels, within
 * its limits and the `room` there is (the page's size less what the others need). */
function layoutResize(layout, target, size, room) {
  const next = layoutCopy(layout);
  const value = layoutClamp(size, LAYOUT_LIMITS[target], room);
  if (target === "composer") next.composer.height = value;
  else next[target].width = value;
  return next;
}

/** Collapses the card whose heading is `id`, or opens it again. */
function layoutToggleCard(layout, id) {
  const next = layoutCopy(layout);
  next.cards = next.cards.includes(id) ? next.cards.filter((c) => c !== id) : [...next.cards, id];
  return next;
}

/** Collapses the message box so the feed takes its room, or opens it again. */
function layoutToggleComposer(layout) {
  const next = layoutCopy(layout);
  next.composer.collapsed = !next.composer.collapsed;
  return next;
}

/** The pane shown on narrow screens. */
function layoutTab(layout, tab) {
  const next = layoutCopy(layout);
  next.tab = LAYOUT_PANES.includes(tab) ? tab : "main";
  return next;
}

// ---------- the page ----------

let paneLayout = layoutDefault();
let layoutStorage = null;

const LAYOUT_PANE_IDS = { left: "peers-pane", main: "main", right: "tasks-pane" };
const LAYOUT_PANE_NAMES = { left: "the peers pane", main: "the conversation", right: "the tasks pane" };
/** Each border: what it resizes, its axis, and which way growing that goes. */
const LAYOUT_SPLITS = [
  { id: "peers-pane-resizer", target: "left", axis: "x", grow: 1 },
  { id: "tasks-pane-resizer", target: "right", axis: "x", grow: -1 },
  { id: "composer-split", target: "composer", axis: "y", grow: -1 },
];

function layoutElement(target) {
  return document.getElementById(target === "composer" ? "composer" : LAYOUT_PANE_IDS[target]);
}

/** The size a side pane or the message box has now, in pixels. */
function layoutSizeNow(target) {
  const kept = target === "composer" ? paneLayout.composer.height : paneLayout[target].width;
  if (kept != null) return kept;
  const box = layoutElement(target)?.getBoundingClientRect?.();
  return Math.round((target === "composer" ? box?.height : box?.width) || LAYOUT_LIMITS[target][0]);
}

/** How large a side pane or the message box may grow: the conversation keeps 360 pixels beside
 * the panes, and the feed 120 pixels above the message box. */
function layoutRoom(target) {
  const size = (node, axis) => {
    const box = node?.getBoundingClientRect?.();
    return (axis === "x" ? box?.width : box?.height) || 0;
  };
  if (target === "composer") {
    const main = size($("#main"), "y");
    return main ? main - 160 : undefined;
  }
  const whole = size($(".layout"), "x");
  if (!whole) return undefined;
  const other = target === "left" ? "right" : "left";
  return whole - 32 - 360 - (paneLayout[other].collapsed ? 48 : layoutSizeNow(other));
}

/** Changes the layout, keeps it and shows it. */
function setLayout(next, keep = true) {
  paneLayout = next;
  if (keep && layoutStorage) layoutWrite(layoutStorage, paneLayout);
  applyLayout();
  // A list that shows now, in a pane opened or a card expanded, reads what waited (#3182).
  if (typeof readsShown === "function") readsShown();
}

/** Shows the layout: the panes' states and sizes, and every control's state. */
function applyLayout() {
  const root = $(".layout");
  const main = $("#main");
  if (!root || !main) return;
  const { left, right, maximized, composer, cards, tab } = paneLayout;
  root.dataset.left = left.collapsed ? "collapsed" : "open";
  root.dataset.right = right.collapsed ? "collapsed" : "open";
  root.dataset.tab = tab;
  if (maximized) root.dataset.maximized = maximized;
  else root.removeAttribute("data-maximized");
  for (const [pane, width] of [["left", left.width], ["right", right.width]]) {
    if (width == null) root.style.removeProperty(`--${pane}-w`);
    else root.style.setProperty(`--${pane}-w`, `${width}px`);
  }
  for (const pane of ["left", "right"]) {
    const collapsed = paneLayout[pane].collapsed;
    const node = document.getElementById(LAYOUT_PANE_IDS[pane]);
    if (collapsed) node?.setAttribute("data-collapsed", "");
    else node?.removeAttribute("data-collapsed");
    const toggle = document.getElementById(`${LAYOUT_PANE_IDS[pane]}-toggle`);
    toggle?.setAttribute("aria-expanded", String(!collapsed));
    toggle?.setAttribute("title", `${collapsed ? "Expand" : "Collapse"} ${LAYOUT_PANE_NAMES[pane]}`);
  }
  for (const pane of LAYOUT_PANES) {
    const max = document.getElementById(`${LAYOUT_PANE_IDS[pane]}-max`);
    const on = maximized === pane;
    max?.setAttribute("aria-expanded", String(on));
    max?.setAttribute("title", on ? "Show every pane again" : `Make ${LAYOUT_PANE_NAMES[pane]} fill the page`);
    const tabButton = document.getElementById(`${LAYOUT_PANE_IDS[pane]}-tab`);
    tabButton?.setAttribute("aria-selected", String(tab === pane));
    if (tabButton) tabButton.tabIndex = tab === pane ? 0 : -1;
  }
  main.dataset.composer = composer.collapsed ? "collapsed" : "open";
  if (composer.height == null) {
    main.removeAttribute("data-composer-size");
    main.style.removeProperty("--composer-h");
  } else {
    main.dataset.composerSize = "set";
    main.style.setProperty("--composer-h", `${composer.height}px`);
  }
  const composerToggle = $("#composer-toggle");
  composerToggle?.setAttribute("aria-expanded", String(!composer.collapsed));
  composerToggle?.setAttribute("title", composer.collapsed
    ? "Show the composer" : "Hide the composer so the feed takes its room");
  for (const split of LAYOUT_SPLITS) {
    const handle = document.getElementById(split.id);
    if (!handle) continue;
    const [min, max] = LAYOUT_LIMITS[split.target];
    const now = layoutSizeNow(split.target);
    handle.setAttribute("aria-valuemin", String(min));
    handle.setAttribute("aria-valuemax", String(max));
    handle.setAttribute("aria-valuenow", String(now));
    handle.setAttribute("aria-valuetext", `${now} pixels ${split.axis === "x" ? "wide" : "tall"}`);
  }
  for (const toggle of document.querySelectorAll(".card-toggle")) {
    const id = toggle.dataset.card;
    const open = !cards.includes(id);
    toggle.setAttribute("aria-expanded", String(open));
    toggle.setAttribute("title", open ? "Collapse this card" : "Expand this card");
    const body = document.getElementById(toggle.getAttribute("aria-controls"));
    if (body) body.hidden = !open;
  }
}

/** The counts the panes show in their heads and on their rails: peers online, tasks running. */
function layoutCounts() {
  if (typeof state === "undefined") return;
  const peers = $("#peers-pane-counts");
  if (peers) peers.textContent = `${state.peers.length} online`;
  const tasks = $("#tasks-pane-counts");
  if (tasks) tasks.textContent = `${state.tasks.filter((t) => t.status === "running").length} running`;
}

/** Gives each card in the side panes a button that collapses it to its heading: the card's
 * content moves into a body the button controls, named by the card's heading. */
function layoutCards() {
  const panes = [LAYOUT_PANE_IDS.left, LAYOUT_PANE_IDS.right].map((id) => document.getElementById(id));
  const cards = panes.flatMap((pane) => [...(pane?.children ?? [])]).filter((c) => c.matches("section"));
  for (const card of cards) {
    const head = card.children[0];
    const title = head?.matches(".card-head") ? head.querySelector("h2[id]") : null;
    if (!title || card.querySelector(".card-toggle")) continue;
    const id = title.id.replace(/-h$/, "");
    const body = el("div", { class: "card-body", id: `${id}-card-body` });
    body.append(...[...card.childNodes].filter((node) => node !== head));
    card.append(body);
    const toggle = el("button", {
      type: "button", class: "card-toggle", id: `${id}-card-toggle`, "data-card": id,
      "aria-expanded": "true", "aria-controls": body.id, "aria-labelledby": title.id,
      onclick: () => setLayout(layoutToggleCard(paneLayout, id)),
    }, icon(["M6 9l6 6 6-6"]));
    // The heading (or the box it sits in, with its count) beside its button.
    const box = title.parentNode === head ? title : title.parentNode;
    const group = el("span", { class: "card-title" });
    box.replaceWith(group);
    group.append(toggle, box);
  }
}

/** Drags and arrow keys on a border between panes, or between the feed and the message box. */
function layoutSplit({ id, target, axis, grow }) {
  const handle = document.getElementById(id);
  if (!handle) return;
  const resize = (size) => setLayout(layoutResize(paneLayout, target, size, layoutRoom(target)));
  handle.addEventListener("keydown", (press) => {
    const step = press.shiftKey ? LAYOUT_BIG_STEP : LAYOUT_STEP;
    const moves = axis === "x" ? { ArrowLeft: -step, ArrowRight: step } : { ArrowUp: -step, ArrowDown: step };
    const [min, max] = LAYOUT_LIMITS[target];
    if (press.key in moves) resize(layoutSizeNow(target) + grow * moves[press.key]);
    else if (press.key === "Home") resize(min);
    else if (press.key === "End") resize(max);
    else return;
    press.preventDefault();
  });
  handle.addEventListener("pointerdown", (down) => {
    if (down.button !== 0) return;
    down.preventDefault();
    handle.focus();
    const from = layoutSizeNow(target);
    const start = axis === "x" ? down.clientX : down.clientY;
    const room = layoutRoom(target);
    handle.setPointerCapture?.(down.pointerId);
    handle.dataset.dragging = "true";
    const move = (e) => {
      const moved = (axis === "x" ? e.clientX : e.clientY) - start;
      setLayout(layoutResize(paneLayout, target, from + grow * moved, room), false);
    };
    const end = () => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", end);
      handle.removeEventListener("pointercancel", end);
      handle.removeAttribute("data-dragging");
      setLayout(paneLayout);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", end);
    handle.addEventListener("pointercancel", end);
  });
}

/** The tabs that show one pane at a time on narrow screens: arrow keys, Home and End move. */
function layoutTabs() {
  const tabs = [...document.querySelectorAll("#pane-tabs [role=tab]")];
  for (const tab of tabs) {
    tab.addEventListener("click", () => setLayout(layoutTab(paneLayout, tab.dataset.pane)));
    tab.addEventListener("keydown", (press) => {
      const at = tabs.indexOf(tab);
      const to = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: tabs.length - 1 }[press.key];
      if (to === undefined) return;
      press.preventDefault();
      const next = tabs[(to + tabs.length) % tabs.length];
      setLayout(layoutTab(paneLayout, next.dataset.pane));
      next.focus();
    });
  }
}

/** Shows the composer: open, in the conversation's tab, no other pane maximized over it. */
function layoutShowComposer() {
  if (paneLayout.composer.collapsed) setLayout(layoutToggleComposer(paneLayout));
  if (paneLayout.tab !== "main") setLayout(layoutTab(paneLayout, "main"));
  const max = paneLayout.maximized;
  if (max && max !== "main") setLayout(layoutMaximize(paneLayout, max));
}

function initLayout(storage) {
  if (storage === undefined) {
    try {
      storage = globalThis.localStorage ?? null;
    } catch {
      // Storage turned off: the layout lasts as long as the page.
      storage = null;
    }
  }
  layoutStorage = storage;
  paneLayout = layoutRead(storage);
  layoutCards();
  for (const pane of ["left", "right"]) {
    document.getElementById(`${LAYOUT_PANE_IDS[pane]}-toggle`)
      ?.addEventListener("click", () => setLayout(layoutToggle(paneLayout, pane)));
  }
  for (const pane of LAYOUT_PANES) {
    document.getElementById(`${LAYOUT_PANE_IDS[pane]}-max`)
      ?.addEventListener("click", () => setLayout(layoutMaximize(paneLayout, pane)));
  }
  for (const split of LAYOUT_SPLITS) layoutSplit(split);
  $("#composer-toggle")?.addEventListener("click", () => setLayout(layoutToggleComposer(paneLayout)));
  layoutTabs();
  $("#layout-reset")?.addEventListener("click", () => {
    setLayout(layoutReset(storage), false);
    if (typeof toast === "function") toast("Layout reset: every pane, card and the composer are back to their defaults");
  });
  // Skip to composer: the composer shows first, in the conversation's tab.
  $(".skip-link")?.addEventListener("click", layoutShowComposer);
  applyLayout();
  layoutCounts();
}
