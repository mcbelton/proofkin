// Proofkin web UI: the filter-and-sort toolbar every section of a pane shares (#2497): toggle
// chips (aria-pressed) that show only the items they match, a sort select, the "N of M" count,
// Clear, and a polite status line ("3 of 41 shown") said once the list settles. A section's
// filters and sort are kept per profile in the browser's storage and in the address
// (#tasks?is=failed&sort=oldest), so a reload or a shared link keeps them; Clear resets both.
// As the Settings page's "Find a setting" (ui/settings.js) does, the address, the storage and
// the matching are pure functions, tested in node (tests/pane_filter.test.cjs); the toolbar
// itself uses app.js's el.
//
// A section describes its toolbar once:
//   { id: "tasks", pane: "tasks", prefix: "", label: "Tasks",
//     chips: [{ param: "is", value: "failed", label: "Failed", test: (item) => … }, …],
//     sorts: [{ value: "newest", label: "Newest first", compare: (a, b) => … }, …] }
// `pane` is the address's route (#tasks); `prefix` keeps the section's parameters apart from
// the other sections' in the same address ("runs-" makes them runs-is and runs-sort). A chip's
// `param` (default "is", never "sort") groups it: chips of one parameter show the items any of
// them matches, chips of different parameters must all match. The first sort is the default.
// A section with many parameters lays its chips out in labelled groups (#2498):
//   groups: [{ param: "is", label: "Status" },
//            { param: "on", label: "Runs on", more: true, values: (items) => [{ value, label }],
//              test: (item, value) => … }, …]
// each its own group of chips under its label, those marked `more` inside a "More filters"
// disclosure that says how many are on. A group with `values` is open: its chips are the
// values its items have (a peer, a repository), found again each time the list is drawn, and
// one that is on stays while no item has it, so it can be turned off; any value of it is kept
// in the address and storage, and `test` says whether an item has it.
// paneFilterBar(spec, { onChange }) makes the toolbar: put its node in the section once, and
// draw the section's list from bar.apply(items) each time, live updates too, so they keep the
// filters and the focus stays on the toolbar's control while the list is drawn again.
// A section the server searches and pages (`server: true`, ui/pane-pages.js, #2499) asks the
// server for what its chips are on: its chips need no `test`, apply keeps the items as the
// server sent them, and apply(items, { total }) says how many of the matches the list holds
// ("20 of 57"). A section that filters what it has may hold what the server found for its
// chips instead (the Inbox read by pages, #3182): apply(items, { server: true, total }) then
// only sorts them, and counts them as a server section's.
// A section with only a few items shows only the find bar (#2500): paneFilterWanted says when
// its toolbar shows. A spec with sorts but no chips is a sort-only toolbar. A spec's
// `counted(item)`, when it has one, says which items its count and status line count: the
// Inbox's done-elsewhere requests show but count in none (#2892). A spec's `renamed`
// ({ is: { ended: ["done", "failed"] } }) says which chips a value it no longer has stands for,
// so an older link, or what the browser kept, doesn't hide what it showed (#4602).
// A section with no find bar over it (Settings' allowlist, #4448) can ask for more:
//   find: { label: "Filter by name", controls: "trust-list", text: (item) => … }
// is a search field before the chips: only the items whose text has what is typed, in any case,
// show. It is kept in the storage with the chips, not in the address, and Clear empties it. A
// chip with `all: true` is on while no other is, and turns the others off. `counts: true` says
// on each chip how many items it would show with what else is on, and `countText(shown, items)`
// words the count, by the toolbar and in the status line, which then says each change of it,
// also while nothing filters.
"use strict";

/** How long the list must settle before the status line says how much it shows. */
const PANE_FILTER_SAY_MS = 400;

/** The most items a section holds with no toolbar: the find bar alone is enough. */
const PANE_FILTER_FEW = 5;

/** The most values of an open parameter kept, and the longest. */
const PANE_FILTER_OPEN_MAX = 50;
const PANE_FILTER_OPEN_LEN = 200;

/** The parameter `name` of `spec`'s section in the address. */
function paneFilterParam(spec, name) {
  return `${spec.prefix ?? ""}${name}`;
}

/** The parameters of `spec`'s chips and groups, in their order, each once. */
function paneFilterParams(spec) {
  return [...new Set([...(spec.chips ?? []).map((c) => c.param ?? "is"), ...(spec.groups ?? []).map((g) => g.param)])];
}

/** `spec`'s group of parameter `param`, or null. */
function paneFilterGroup(spec, param) {
  return (spec.groups ?? []).find((g) => g.param === param) ?? null;
}

/** Whether `param` is open: its group finds its values among the items. */
function paneFilterOpen(spec, param) {
  return typeof paneFilterGroup(spec, param)?.values === "function";
}

/** No chip on, the first sort and, for a spec with a `find`, nothing typed. */
function paneFilterDefaults(spec) {
  return { on: {}, sort: spec.sorts?.[0]?.value ?? "", ...(spec.find ? { text: "" } : {}) };
}

/** `raw` as a state of `spec`'s toolbar: { on: { param: [values] }, sort }, with only the chips
 * the spec has (in its order, each once, a parameter without any left out; a value it renamed as
 * the chips it stands for), any value of an open parameter (each once, as given, up to
 * PANE_FILTER_OPEN_MAX), and a sort it has (else the default). A spec with a `find` has its
 * `text` too. An `all` chip is never among those on. */
function paneFilterClean(spec, raw) {
  const on = {};
  for (const param of paneFilterParams(spec)) {
    const given = raw?.on?.[param];
    const renamed = new Map(Object.entries(spec.renamed?.[param] ?? {}));
    const list = (Array.isArray(given) ? given.map(String) : []).flatMap((v) => renamed.get(v) ?? [v]);
    const wanted = new Set(list);
    const values = paneFilterOpen(spec, param)
      ? [...new Set(list.filter((v) => v !== "" && v.length <= PANE_FILTER_OPEN_LEN))].slice(0, PANE_FILTER_OPEN_MAX)
      : (spec.chips ?? []).filter((c) => !c.all && (c.param ?? "is") === param && wanted.has(c.value)).map((c) => c.value);
    if (values.length) on[param] = values;
  }
  const sort = (spec.sorts ?? []).some((s) => s.value === raw?.sort) ? raw.sort : paneFilterDefaults(spec).sort;
  if (!spec.find) return { on, sort };
  return { on, sort, text: typeof raw?.text === "string" ? raw.text.slice(0, PANE_FILTER_OPEN_LEN) : "" };
}

/** Whether a chip is on or a text typed, so the section shows only some of its items. */
function paneFilterActive(state) {
  return Object.keys(state.on).length > 0 || Boolean(state.text?.trim());
}

/** Whether `state` is `spec`'s defaults: nothing for Clear to reset. */
function paneFilterIsDefault(spec, state) {
  return !paneFilterActive(state) && state.sort === paneFilterDefaults(spec).sort;
}

/** Whether a section of `count` items shows its toolbar in `state`: once it holds more than a
 * few, or while its filters or sort aren't the defaults, so what hides its items can be seen and
 * cleared. */
function paneFilterWanted(spec, state, count) {
  return count > PANE_FILTER_FEW || !paneFilterIsDefault(spec, state);
}

/** Where `hash` goes: { pane, params } for an address `#pane` or `#pane?a=1&b=2`, else null
 * (the main page's "", #settings/<section>, a sign-in link's #t=…). */
function paneFilterRoute(hash) {
  const m = /^#([a-z][\w-]*)(?:\?(.*))?$/.exec(hash ?? "");
  return m ? { pane: m[1], params: new URLSearchParams(m[2] ?? "") } : null;
}

/** Whether `hash` is another page's address, which the sections leave alone: Settings
 * (#settings, #settings/<section>), Get started (#start), the plan editor (#plan/edit/<view>),
 * the Inbox (#inbox, #inbox?…, #inbox/<request>, #3523), or a sign-in link (#t=…). */
function paneFilterElsewhere(hash) {
  const h = hash ?? "";
  return /^#settings(?:\/|$)/.test(h) || h === "#start" || /^#plan\/edit(?:\/|$)/.test(h)
    || /^#inbox(?:[/?]|$)/.test(h) || new URLSearchParams(h.slice(1)).has("t");
}

/** The panes that are pages of their own (#3523): their sections set only their page's address,
 * never the main page's, which would open the page. */
const PANE_FILTER_PAGES = new Set(["inbox"]);

/** The address `hash` as pane `pane`'s, to set its parameters in: { pane, params, main }. The
 * main page's ("", "#", or an in-page link's such as #plan-41) is the pane's without any
 * (`main`); null for another page's (paneFilterElsewhere) or another pane's (#runs?a=1). A page
 * with sections of its own (the Inbox's, #inbox?…) is their pane's, and only its address is. */
function paneFilterBase(hash, pane) {
  const here = hash === "#" ? "" : hash ?? "";
  const route = paneFilterRoute(here);
  if (route?.pane === pane) return { ...route, main: false };
  if (paneFilterElsewhere(here) || PANE_FILTER_PAGES.has(pane)) return null;
  return here.includes("?") ? null : { pane, params: new URLSearchParams(), main: true };
}

/** `spec`'s state as `hash` gives it, { state, given }: null unless `hash` is the address of the
 * spec's pane; `given` is whether it names any of the section's parameters (those it doesn't
 * name are the defaults). */
function paneFilterFromHash(spec, hash) {
  const route = paneFilterRoute(hash);
  if (!route || route.pane !== spec.pane) return null;
  const on = {};
  let given = false;
  for (const param of paneFilterParams(spec)) {
    const values = route.params.getAll(paneFilterParam(spec, param));
    if (values.length) given = true;
    on[param] = values;
  }
  const sortParam = paneFilterParam(spec, "sort");
  if (route.params.has(sortParam)) given = true;
  return { state: paneFilterClean(spec, { on, sort: route.params.get(sortParam) }), given };
}

/** The address that shows `state` for `spec`'s section, from `hash`: the section's parameters
 * set (none for a default), every other one kept as it was; an in-page link's (#plan-41) is
 * the main page's. Null leaves the address as it is: it is another page's (#settings/…), or it
 * would not change. "" is the main page again. */
function paneFilterHash(spec, hash, state) {
  const here = hash === "#" ? "" : hash ?? "";
  const route = paneFilterBase(here, spec.pane);
  if (!route) return null;
  const params = route.params;
  for (const param of paneFilterParams(spec)) params.delete(paneFilterParam(spec, param));
  params.delete(paneFilterParam(spec, "sort"));
  for (const [param, values] of Object.entries(state.on)) {
    for (const value of values) params.append(paneFilterParam(spec, param), value);
  }
  if (state.sort !== paneFilterDefaults(spec).sort) params.set(paneFilterParam(spec, "sort"), state.sort);
  const query = params.toString();
  const next = query ? `#${spec.pane}?${query}` : route.main ? "" : `#${spec.pane}`;
  return next === here ? null : next;
}

/** The profile the page belongs to, from its <meta name="proofkin-profile">. */
function paneFilterProfile(doc = document) {
  return doc.querySelector('meta[name="proofkin-profile"]')?.getAttribute("content") ?? "";
}

/** Where the browser keeps `spec`'s state for `profile`. */
function paneFilterKey(profile, spec) {
  return `proofkin-pane-filter:${profile}:${spec.id}`;
}

/** `spec`'s state kept in `storage` under `key`. The defaults when none is kept, when the
 * browser refuses its storage, or when what is kept isn't a state (left by an older page). */
function paneFilterLoad(storage, key, spec) {
  let text = null;
  try {
    text = storage?.getItem(key) ?? null;
  } catch {
    return paneFilterDefaults(spec);
  }
  if (text === null) return paneFilterDefaults(spec);
  try {
    return paneFilterClean(spec, JSON.parse(text));
  } catch {
    return paneFilterDefaults(spec);
  }
}

/** Keeps `state` in `storage` under `key`, or forgets it once it is the defaults. False when
 * the browser refuses (its storage blocked or full): the address keeps the state still. */
function paneFilterSave(storage, key, spec, state) {
  try {
    if (paneFilterIsDefault(spec, state)) storage.removeItem(key);
    else storage.setItem(key, JSON.stringify(state));
    return true;
  } catch {
    return false;
  }
}

/** The `items` `state` shows, in its sort's order: those that, for each parameter with a chip
 * on, match one of its chips that are on (have one of an open parameter's values), and whose
 * text has what is typed. `items` stays as it was. */
function paneFilterApply(spec, state, items) {
  const tests = Object.entries(state.on).map(([param, values]) => {
    if (paneFilterOpen(spec, param)) {
      const group = paneFilterGroup(spec, param);
      return (item) => values.some((v) => group.test(item, v));
    }
    const chips = (spec.chips ?? []).filter((c) => (c.param ?? "is") === param && values.includes(c.value));
    return (item) => chips.some((c) => c.test(item));
  });
  const text = state.text?.trim().toLowerCase();
  if (text && spec.find) tests.push((item) => spec.find.text(item).toLowerCase().includes(text));
  const shown = items.filter((item) => tests.every((test) => test(item)));
  const sort = (spec.sorts ?? []).find((s) => s.value === state.sort);
  return sort?.compare ? shown.sort(sort.compare) : shown;
}

/** How many of `items` each of `spec`'s chips would show, in their order, with what is typed and
 * the chips of the other parameters that are on; an `all` chip, with what is typed alone. */
function paneFilterChipCounts(spec, state, items) {
  return (spec.chips ?? []).map((chip) => {
    const on = chip.all ? {} : { ...state.on };
    delete on[chip.param ?? "is"];
    const left = paneFilterApply(spec, { on, text: state.text }, items);
    return chip.all ? left.length : left.filter((item) => chip.test(item)).length;
  });
}

/** The count by the toolbar: "3 of 41" while a chip filters, else "41". */
function paneFilterCount(shown, total, active) {
  return active ? `${shown} of ${total}` : String(total);
}

/** What the status line says of the list: "3 of 41 shown", "All 41 shown", "Nothing to show",
 * with the order when it isn't the default ("3 of 41 shown, oldest first"). `counted`, the
 * section's own words for the count, replaces them while it shows any. */
function paneFilterStatus(shown, total, active, sortLabel = null, counted = null) {
  const words = !total ? "Nothing to show"
    : counted && shown ? counted
      : !active ? `All ${total} shown`
        : !shown ? `None of ${total} shown. Clear shows them all.`
          : `${shown} of ${total} shown`;
  return sortLabel && total ? `${words}, ${sortLabel.toLowerCase()}` : words;
}

/** The count by a server section's toolbar: "20 of 57" while the list holds only some of the
 * `total` matches, else how many it holds (`total` null: the server doesn't say). */
function paneFilterServerCount(held, total) {
  return total !== null && held < total ? `${held} of ${total}` : String(held);
}

/** What a server section's status line says: "20 of 57 shown", "All 57 shown", "20 shown"
 * (the server doesn't say how many match), or that nothing matches the filters. */
function paneFilterServerStatus(held, total, active) {
  if (!held) return active ? "Nothing matches these filters. Clear shows them all." : "Nothing to show";
  if (total === null) return `${held} shown`;
  return held < total ? `${held} of ${total} shown` : `All ${total} shown`;
}

/** The toolbar for `spec`'s section: { node, state, apply(items), clear() }. `options`: win
 * (the window, or a stand-in in tests), storage (else win.localStorage), profile (else the
 * page's), and onChange(state), called after a person changes a chip, the sort, Clear or the
 * address, to draw the section's list again through apply. */
function paneFilterBar(spec, options = {}) {
  const win = options.win ?? window;
  let storage = options.storage;
  if (storage === undefined) {
    try {
      storage = win.localStorage;
    } catch {
      // The browser refuses storage to this page: the address alone keeps the state.
      storage = null;
    }
  }
  const key = paneFilterKey(options.profile ?? paneFilterProfile(), spec);
  const linked = paneFilterFromHash(spec, win.location.hash);
  let state = linked?.given ? linked.state : paneFilterLoad(storage, key, spec);
  if (linked?.given) paneFilterSave(storage, key, spec, state);

  const id = `${spec.id}-filter`;
  const chipButton = (param, value, label, title = undefined) => el("button", {
    type: "button", class: "chip pane-filter-chip", "aria-pressed": "false", title,
    "data-param": param, "data-chip": value, text: label,
    onclick: () => toggle(param, value),
  });
  const chips = (spec.chips ?? []).map((chip) => chipButton(chip.param ?? "is", chip.value, chip.label, chip.title));
  const allChip = (spec.chips ?? []).findIndex((chip) => chip.all);
  const find = spec.find
    ? el("input", {
      type: "search", id: `${id}-find`, maxlength: String(PANE_FILTER_OPEN_LEN), autocomplete: "off", spellcheck: "false",
      "aria-controls": spec.find.controls, oninput: () => change({ ...state, text: find.value }),
    })
    : null;
  /** The open groups' chips, by parameter: { group, holder, buttons: Map(value → button) }. */
  const open = new Map();
  const sort = spec.sorts?.length
    ? el("select", { id: `${id}-sort`, onchange: () => change({ ...state, sort: sort.value }) },
      spec.sorts.map((s) => el("option", { value: s.value, text: s.label })))
    : null;
  const count = el("span", { class: "count", id: `${id}-count` });
  const clear = el("button", {
    type: "button", class: "btn small", id: `${id}-clear`,
    title: `Show every item of ${spec.label}, in the first order`, onclick: () => bar.clear(),
  }, "Clear");
  const status = el("p", { class: "visually-hidden", id: `${id}-status`, role: "status" });
  let chipNodes = [];
  let more = null;
  let moreSummary = null;
  if (spec.groups?.length) {
    const shown = [];
    const hidden = [];
    for (const g of spec.groups) {
      const labelId = `${id}-${g.param}-label`;
      const holder = el("span", { class: "pane-filter-chip-list" },
        chips.filter((b) => b.getAttribute("data-param") === g.param));
      if (paneFilterOpen(spec, g.param)) open.set(g.param, { group: g, holder, buttons: new Map() });
      (g.more ? hidden : shown).push(el("span", {
        class: "pane-filter-chips", role: "group", "aria-labelledby": labelId, "data-group": g.param,
      }, el("span", { class: "muted small", id: labelId, text: g.label }), holder));
    }
    chipNodes = shown;
    if (hidden.length) {
      moreSummary = el("summary", { id: `${id}-more-summary`, text: "More filters" });
      more = el("details", { class: "pane-filter-more", id: `${id}-more` }, moreSummary,
        el("div", { class: "pane-filter-more-body" }, hidden));
      chipNodes.push(more);
    }
  } else if (chips.length) {
    chipNodes = [el("span", { class: "pane-filter-chips", role: "group", "aria-labelledby": `${id}-show` },
      el("span", { class: "muted small", id: `${id}-show`, text: allChip < 0 ? "Show only" : "Show" }), chips)];
  }
  const filters = Boolean(spec.chips?.length || spec.groups?.length || find);
  const node = el("div", { class: "pane-filter", id, role: "group", "aria-label": `${filters ? "Filter and sort" : "Sort"} ${spec.label}` },
    find ? el("span", { class: "pane-filter-find" },
      el("label", { class: "small", for: `${id}-find`, text: spec.find.label }), find) : null,
    chipNodes,
    sort ? el("span", { class: "pane-filter-sort" },
      el("label", { class: "small", for: `${id}-sort`, text: "Sort" }), sort) : null,
    count, clear, status);

  /** What apply last saw: { shown, total }, with the spec's `words` for them and its chips'
   * `counts` when it has them. */
  let last = null;
  /** What the status line last said, and whether a person's change must be said even so. */
  let said = "";
  let force = false;
  let timer = null;

  /** An open group's chips: the values `items` have, then those on that none has, each once;
   * the buttons kept are the same nodes, so one with focus keeps it. */
  function openChips(items) {
    for (const [param, o] of open) {
      const found = o.group.values(items) ?? [];
      const values = new Map(found.map((v) => [String(v.value), v.label ?? String(v.value)]));
      for (const v of state.on[param] ?? []) if (!values.has(v)) values.set(v, v);
      const next = [...values].map(([value, label]) => {
        let b = o.buttons.get(value);
        if (!b) {
          b = chipButton(param, value, label);
          o.buttons.set(value, b);
        } else if (b.textContent !== label) b.textContent = label;
        return b;
      });
      for (const value of [...o.buttons.keys()]) if (!values.has(value)) o.buttons.delete(value);
      const now = [...o.holder.children];
      if (now.length !== next.length || now.some((b, i) => b !== next[i])) o.holder.replaceChildren(...next);
    }
  }

  // Changes the controls' attributes and text only, never the nodes, so focus stays put.
  function draw() {
    for (const b of [...chips, ...[...open.values()].flatMap((o) => [...o.buttons.values()])]) {
      const on = b === chips[allChip] ? !Object.keys(state.on).length
        : Boolean(state.on[b.getAttribute("data-param")]?.includes(b.getAttribute("data-chip")));
      if (b.getAttribute("aria-pressed") !== String(on)) b.setAttribute("aria-pressed", String(on));
    }
    last?.counts?.forEach((n, i) => {
      const text = `${spec.chips[i].label} (${n})`;
      if (chips[i].textContent !== text) chips[i].textContent = text;
    });
    // Only when it differs: setting it moves the caret of who is typing.
    if (find && find.value !== state.text) find.value = state.text;
    if (moreSummary) {
      const n = (spec.groups ?? []).filter((g) => g.more).reduce((sum, g) => sum + (state.on[g.param]?.length ?? 0), 0);
      const text = n ? `More filters (${n} on)` : "More filters";
      if (moreSummary.textContent !== text) moreSummary.textContent = text;
    }
    if (sort && sort.value !== state.sort) sort.value = state.sort;
    // aria-disabled, not disabled: Clear keeps the focus it had once it has nothing to reset.
    clear.setAttribute("aria-disabled", String(paneFilterIsDefault(spec, state)));
    if (last) {
      const text = last.words ?? (last.server ? paneFilterServerCount(last.shown, last.total)
        : paneFilterCount(last.shown, last.total, paneFilterActive(state)));
      if (count.textContent !== text) count.textContent = text;
    }
  }

  function speak() {
    timer = null;
    if (!last) return;
    const active = paneFilterActive(state);
    const order = state.sort === paneFilterDefaults(spec).sort ? null
      : spec.sorts.find((s) => s.value === state.sort)?.label;
    const text = last.server ? paneFilterServerStatus(last.shown, last.total, active)
      : paneFilterStatus(last.shown, last.total, active, order, last.words);
    // A live update is said only once what it shows changed, and only while it filters, unless
    // the section words its count: then what it first shows is noted, not said.
    if (!force && (text === said || (!active && !last.words))) return;
    if (!force && !active && !said) {
      said = text;
      return;
    }
    force = false;
    said = text;
    status.textContent = text;
  }

  function schedule() {
    if (timer !== null) win.clearTimeout(timer);
    timer = win.setTimeout(speak, PANE_FILTER_SAY_MS);
  }

  function show(next) {
    state = next;
    draw();
    force = true;
    options.onChange?.(state);
    schedule();
  }

  function change(next) {
    const clean = paneFilterClean(spec, next);
    paneFilterSave(storage, key, spec, clean);
    const hash = paneFilterHash(spec, win.location.hash, clean);
    if (hash !== null) {
      win.history.replaceState(null, "", hash === "" ? `${win.location.pathname}${win.location.search}` : hash);
    }
    show(clean);
  }

  function toggle(param, value) {
    const all = spec.chips?.[allChip];
    if (all && (all.param ?? "is") === param && all.value === value) {
      change({ ...state, on: {} });
      return;
    }
    const values = state.on[param] ?? [];
    // A group's "any" chip replaces specific choices, and vice versa.
    const any = paneFilterGroup(spec, param)?.any;
    const next = values.includes(value) ? values.filter((v) => v !== value)
      : value === any ? [value] : [...values.filter((v) => v !== any), value];
    change({ ...state, on: { ...state.on, [param]: next } });
  }

  // A link opened in this tab, or the address edited, sets the section's filters when it names
  // them, as opening the page does: one that names none (#tasks?q=…) leaves them as they are.
  win.addEventListener("hashchange", () => {
    const given = paneFilterFromHash(spec, win.location.hash);
    if (!given?.given || JSON.stringify(given.state) === JSON.stringify(state)) return;
    paneFilterSave(storage, key, spec, given.state);
    show(given.state);
  });

  const bar = {
    node,
    /** Follow a link to this section with just these filters. */
    setFilters(on) {
      change({ on });
    },
    get state() {
      return state;
    },
    /** The items the section shows of `items`, in order; updates the count and, once the
     * list settles, the status line. A server section's are as the server sent them, and
     * `options.total` is how many match in all (null or left out: the server doesn't say).
     * With `options.server`, a section that filters what it has holds what the server found
     * for its chips (the Inbox read by pages, #3182): they are only sorted, and counted as a
     * server section's are; its open groups offer the values of `options.offered` (the items
     * it read unfiltered), so a chip on doesn't take the others away. */
    apply(items, options = {}) {
      const server = Boolean(spec.server || options.server);
      const shown = spec.server ? items.slice()
        : paneFilterApply(spec, options.server ? { on: {}, sort: state.sort } : state, items);
      const counted = spec.counted ?? (() => true);
      last = server ? { shown: shown.length, total: options.total ?? null, server }
        : { shown: shown.filter(counted).length, total: items.filter(counted).length, server };
      if (spec.countText) last.words = spec.countText(shown, items);
      if (spec.counts) last.counts = paneFilterChipCounts(spec, state, items);
      openChips(options.server && options.offered ? [...options.offered, ...items] : items);
      draw();
      schedule();
      return shown;
    },
    /** Clear: every chip off, nothing typed and the first sort, in storage and the address too. */
    clear() {
      if (paneFilterIsDefault(spec, state)) return;
      change(paneFilterDefaults(spec));
    },
  };
  openChips([]);
  draw();
  // Filters under More filters that the address or storage turned on stay in sight.
  if (more && (spec.groups ?? []).some((g) => g.more && state.on[g.param])) more.open = true;
  return bar;
}
