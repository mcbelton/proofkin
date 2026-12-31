// Proofkin web UI: menu buttons. A button opens a short menu of actions, or of choices with
// the current one checked, above the page (the Popover API), so a list that scrolls never
// clips it. Arrow keys, Home and End move between its items; Escape, Tab or a click elsewhere
// closes it, and focus goes back to the button. A list doesn't redraw under an open menu:
// its render waits until the menu closes (deferWhileMenuOpen). Uses app.js's el().

/** Renders deferred while a menu was open, run once it closes. */
const menuDeferred = new Set();

/** Puts off `render` while a menu in one of `containers` is open: true if it did. */
function deferWhileMenuOpen(containers, render) {
  const open = containers.some((list) => list?.querySelector?.(".menu-pop:popover-open"));
  if (open) menuDeferred.add(render);
  return open;
}

function menuItems(pop) {
  return [...pop.querySelectorAll("[role^='menuitem']")];
}

/** Below its button, or above it when there's no room below, kept on screen. */
function placeMenu(pop, button) {
  const margin = 8;
  const at = button.getBoundingClientRect();
  const width = pop.offsetWidth;
  const height = pop.offsetHeight;
  const left = Math.max(margin, Math.min(at.left, innerWidth - width - margin));
  const below = at.bottom + 4;
  const above = at.top - 4 - height;
  const top = below + height > innerHeight - margin && above >= margin ? above : below;
  pop.style.left = `${left}px`;
  pop.style.top = `${Math.max(margin, top)}px`;
}

function menuKeys(event, pop) {
  const items = menuItems(pop);
  if (!items.length) return;
  const at = items.indexOf(document.activeElement);
  const last = items.length - 1;
  const next = {
    ArrowDown: at < 0 || at === last ? 0 : at + 1,
    ArrowUp: at <= 0 ? last : at - 1,
    Home: 0,
    End: last,
  }[event.key];
  if (next !== undefined) {
    event.preventDefault();
    items[next].focus();
  } else if (event.key === "Escape") {
    // Not every browser closes a popover on Escape by itself (as with dialogs).
    event.preventDefault();
    pop.hidePopover();
    document.querySelector(`[popovertarget="${pop.id}"]`)?.focus();
  } else if (event.key === "Tab") {
    pop.hidePopover();
  }
}

/** A button (id `id`) that opens a menu of `items`: { text, name?, hint?, onclick, checked?,
 * disabled?, danger? }, nulls skipped. With `checked` on any item, the items are choices
 * (menuitemradio) and the checked one shows a mark. `label` is the button's content. `items` can
 * also be a function that gives them, called as the menu opens: a long list with a menu on each
 * row then builds only the one that shows. */
function menuButton({ id, label, ariaLabel, title, items, className = "btn small", disabled = false }) {
  const itemNodes = (all) => {
    const list = all.filter(Boolean);
    const choices = list.some((item) => item.checked !== undefined);
    return list.map((item) => menuItemButton(item, choices, () => pop));
  };
  const onOpen = typeof items === "function";
  const popId = `${id}-menu`;
  let button = null;
  const pop = el("div", {
    id: popId, class: "menu-pop", popover: "auto", role: "menu", "aria-label": ariaLabel,
    onbeforetoggle: (event) => {
      const open = event.newState === "open";
      button.setAttribute("aria-expanded", String(open));
      if (!open) return;
      if (onOpen) pop.replaceChildren(...itemNodes(items()));
      placeMenu(pop, button);
      // Measured once it shows, before it's painted.
      requestAnimationFrame(() => placeMenu(pop, button));
    },
    ontoggle: (event) => {
      if (event.newState === "open") {
        focusMenuChoice(pop);
        return;
      }
      const focused = document.activeElement === button;
      runDeferredRenders();
      // A redraw replaced the button that had focus: its new one gets it.
      if (focused && !button.isConnected) document.getElementById(id)?.focus();
    },
    onkeydown: (event) => menuKeys(event, pop),
  }, onOpen ? [] : itemNodes(items));
  button = el("button", {
    type: "button", id, class: `${className} menu-btn`, popovertarget: popId,
    "aria-haspopup": "menu", "aria-expanded": "false", "aria-controls": popId,
    "aria-label": ariaLabel, title, disabled,
  }, label);
  return el("span", { class: "menu-wrap" }, button, pop);
}

/** A menu's item `item` (see menuButton): a menuitem, or among `choices` a menuitemradio whose
 * mark shows when it is checked; choosing it closes its menu (`popOf()`) first, and a disabled
 * one does nothing. With a `name`, screen readers read that instead of its text ("Remove w1 from
 * the allowlist" for Remove…), then its hint. */
function menuItemButton(item, choices, popOf) {
  return el("button", {
    type: "button", class: `menu-item${item.danger ? " danger" : ""}`,
    role: choices ? "menuitemradio" : "menuitem",
    "aria-checked": choices ? String(Boolean(item.checked)) : null,
    "aria-disabled": item.disabled ? "true" : null,
    tabindex: "-1",
    onclick: (event) => {
      if (item.disabled) return undefined;
      popOf().hidePopover();
      return item.onclick(event);
    },
  },
  choices ? el("span", { class: "menu-check", "aria-hidden": "true", text: item.checked ? "✓" : "" }) : null,
  el("span", { class: "menu-text" },
    el("span", { text: item.text, "aria-hidden": item.name ? "true" : null }),
    item.name ? el("span", { class: "visually-hidden", text: item.name }) : null,
    item.hint ? el("span", { class: "menu-hint", text: item.hint }) : null));
}

/** Focuses the item of open menu `pop` that is checked, else its first enabled one. */
function focusMenuChoice(pop) {
  const items = menuItems(pop);
  const enabled = items.filter((item) => item.getAttribute("aria-disabled") !== "true");
  (items.find((item) => item.getAttribute("aria-checked") === "true") ?? enabled[0] ?? items[0])?.focus();
}

/** Runs the renders put off while a menu was open (deferWhileMenuOpen). */
function runDeferredRenders() {
  const renders = [...menuDeferred];
  menuDeferred.clear();
  for (const render of renders) render();
}

/** Opens a menu of `items` (as menuButton's) for `anchor`, a control the page draws itself rather
 * than a menuButton's button (a plan card's Priority in the Plans view's SVG drawing, #1839): in
 * `container`, inside the anchor's dialog (which leaves the rest of the page inert), placed under
 * the anchor, its checked or first item focused, the anchor saying it is expanded while it shows.
 * Arrow keys, Home and End move between its items; Escape, Tab, a click elsewhere or a choice
 * close it, and the focus goes back to what `back()` finds (the anchor, or the same control drawn
 * again since) unless it went elsewhere. Renders put off while it was open then run; opening it
 * again replaces it. Returns the menu. */
function openMenuAt({ id, anchor, ariaLabel, items, container, back = () => anchor }) {
  document.getElementById(id)?.remove();
  const list = items.filter(Boolean);
  const choices = list.some((item) => item.checked !== undefined);
  const expanded = (open) => {
    for (const control of new Set([anchor, back()])) control?.setAttribute("aria-expanded", String(open));
  };
  const pop = el("div", {
    id, class: "menu-pop", popover: "auto", role: "menu", "aria-label": ariaLabel,
    ontoggle: (event) => {
      if (event.newState === "open") return;
      const active = document.activeElement;
      const inside = !active || active === document.body || pop.contains(active);
      expanded(false);
      pop.remove();
      runDeferredRenders();
      if (inside) back()?.focus();
    },
    onkeydown: (event) => {
      // Tab closes it, the focus back on its control, where Tab goes on from.
      if (event.key === "Tab") {
        event.preventDefault();
        pop.hidePopover();
        return;
      }
      menuKeys(event, pop);
    },
  }, list.map((item) => menuItemButton(item, choices, () => pop)));
  container.append(pop);
  anchor.setAttribute("aria-controls", id);
  expanded(true);
  pop.showPopover();
  placeMenu(pop, anchor);
  // Measured once it shows, before it's painted.
  requestAnimationFrame(() => placeMenu(pop, anchor));
  focusMenuChoice(pop);
  return pop;
}
