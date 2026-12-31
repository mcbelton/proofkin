// Proofkin web UI: the toolbars (ui/pane-filter.js) of the Tasks pane's sections that filter
// and sort what the page has (#2500), and of the Inbox's page (#3523): Waiting for your
// approval, Waiting to start and From an
// idea sort oldest first (the default) or newest; the Inbox filters by source, kind, triage
// grade and state (Ignored among them) and sorts by triage (the default), newest or oldest;
// Health filters its monitors by state, SLO and folder, Knowledge its topics by kind, sharing
// and TSG status, Skills by source, sharing and plugin, and Schedules by state and last run,
// each sorting by name first (Schedules in the order added) or as its spec says. The
// find bar (ui/pane-find.js) applies on top of each, as it does in every section. A section
// with only a few items shows only the find bar (paneFilterWanted): its toolbar shows once it
// holds more, or while its filters or sort aren't the defaults. Each section draws its list from
// paneSectionShow(id, items, redraw), which makes its toolbar once into #<id>-filter-host and
// calls `redraw` when a person changes it; on a page without the host it gives the items as
// they are. The specs are tested in node (tests/pane_sections.test.cjs).
"use strict";

/** The Inbox's sources, as GET /api/inbox's places name them. */
const PANE_SECTION_SOURCES = [
  { value: "teams", label: "Teams" },
  { value: "mail", label: "Mail" },
  { value: "github", label: "GitHub" },
  { value: "azure-boards", label: "Azure Boards" },
];

/** A triage that named no kind, by its verdict, as the Inbox's tallies count it. */
const PANE_SECTION_VERDICTS = { act: "Needs action", fyi: "For your information", none: "Needs nothing" };

/** Oldest first (the default) and newest first, by `at(item)`. */
function paneSectionAge(at) {
  const time = (item) => Number(at(item) ?? 0);
  return [
    { value: "oldest", label: "Oldest first", compare: (a, b) => time(a) - time(b) },
    { value: "newest", label: "Newest first", compare: (a, b) => time(b) - time(a) },
  ];
}

/** Inbox request `r`'s kind: the one its triage named, else its verdict; null untriaged. */
function paneSectionInboxKind(r) {
  return r.triage ? r.triage.kind || r.triage.verdict : null;
}

/** Inbox request `r`'s triage grade: "right" (kind and repository), "wrong" (either), or
 * "ungraded"; null untriaged. */
function paneSectionInboxGrade(r) {
  if (!r.triage) return null;
  if (!r.graded) return "ungraded";
  return r.graded.kind_right && r.graded.repo_right ? "right" : "wrong";
}

/** The Inbox's order by triage: waiting for you, not triaged yet, triaged, ignored, each asked
 * last first (inbox.js's inboxTriageOrder, once the page has it). */
function paneSectionInboxTriage(a, b) {
  if (typeof inboxTriageOrder === "function") return inboxTriageOrder(a, b);
  return b.asked_ms - a.asked_ms;
}

/** The Inbox's toolbar. */
function paneSectionInboxSpec() {
  const chips = [
    ...PANE_SECTION_SOURCES.map((s) => ({
      param: "source", value: s.value, label: s.label,
      test: (r) => (r.places ?? []).some((p) => p.source === s.value),
    })),
    ...[["waiting", "Waits for you"], ["new", "Not triaged yet"], ["triaged", "Triaged"], ["ignored", "Ignored"]]
      .map(([value, label]) => ({ param: "state", value, label, test: (r) => r.state === value })),
    ...[["right", "Right"], ["wrong", "Wrong"], ["ungraded", "Not graded"]]
      .map(([value, label]) => ({ param: "grade", value, label, test: (r) => paneSectionInboxGrade(r) === value })),
  ];
  return {
    // The Inbox is a page of its own (#3523): its toolbar's address is #inbox?….
    id: "inbox", pane: "inbox", prefix: "inbox-", label: "the Inbox", chips,
    // Find includes completed requests, but the unfiltered toolbar counts active work.
    counted: (r) => r.state !== "done" && r.state !== "done_elsewhere" && r.state !== "archived" && !r.snoozed,
    groups: [
      { param: "source", label: "Source" },
      { param: "state", label: "State" },
      {
        param: "kind", label: "Kind", more: true,
        values: (items) => {
          const kinds = [...new Set(items.map(paneSectionInboxKind).filter(Boolean))].sort();
          return kinds.map((value) => ({ value, label: PANE_SECTION_VERDICTS[value] ?? value }));
        },
        test: (r, value) => paneSectionInboxKind(r) === value,
      },
      { param: "grade", label: "Triage grade", more: true },
    ],
    sorts: [
      { value: "triage", label: "By triage", compare: paneSectionInboxTriage },
      { value: "newest", label: "Newest first", compare: (a, b) => b.asked_ms - a.asked_ms },
      { value: "oldest", label: "Oldest first", compare: (a, b) => a.asked_ms - b.asked_ms },
    ],
  };
}

/** By name, as the agent lists them (by their names' code points, not the browser's locale). */
function paneSectionByName(a, b) {
  return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
}

/** Who plan steps may give a topic or skill of yours to, by its sharing's scope; "none" when what
 * you set can't be read, so no step gets it. */
const PANE_SECTION_SCOPES = [
  ["private", "Private"], ["own", "Own peers"], ["peers", "Named peers"], ["any", "Any peer"], ["none", "Not shared"],
];

function paneSectionScope(item) {
  return item.sharing?.scope ?? "none";
}

/** The values `of(item)` gives `items`, each once, sorted, as an open group's chips. */
function paneSectionValues(items, of) {
  return [...new Set(items.map(of).filter(Boolean))].sort().map((value) => ({ value, label: value }));
}

/** A monitor's states, as its line in Health says them (monitorLook in ui/app/50-health.js), the
 * worst first. */
const PANE_SECTION_MONITOR_STATES = [
  ["incident", "Incident"], ["failing", "Failing"], ["misconfigured", "Can't run"], ["unknown", "Unknown"], ["up", "Up"],
];

/** Health's toolbar: its monitors (GET /api/ops). */
function paneSectionHealthSpec() {
  const rank = (m) => PANE_SECTION_MONITOR_STATES.findIndex(([value]) => value === monitorLook(m));
  const availability = (m) => (m.availability == null ? Infinity : m.availability);
  return {
    id: "health", pane: "tasks", prefix: "health-", label: "Health's monitors",
    chips: [
      ...PANE_SECTION_MONITOR_STATES.map(([value, label]) => ({
        param: "state", value, label, test: (m) => monitorLook(m) === value,
      })),
      { param: "slo", value: "missed", label: "Missed", test: (m) => m.meets_slo === false },
      { param: "slo", value: "met", label: "Met", test: (m) => m.meets_slo === true },
    ],
    groups: [
      { param: "state", label: "State" },
      { param: "slo", label: "SLO", more: true },
      {
        param: "folder", label: "Folder", more: true,
        values: (items) => paneSectionValues(items, (m) => m.share), test: (m, value) => m.share === value,
      },
    ],
    sorts: [
      { value: "name", label: "Name A–Z", compare: paneSectionByName },
      { value: "problems", label: "Problems first", compare: (a, b) => rank(a) - rank(b) || paneSectionByName(a, b) },
      {
        value: "availability", label: "Lowest availability first",
        compare: (a, b) => (availability(a) === availability(b) ? 0 : availability(a) - availability(b)) || paneSectionByName(a, b),
      },
    ],
  };
}

/** Knowledge's toolbar: its topics (GET /api/ops' knowledge). */
function paneSectionKnowledgeSpec() {
  return {
    id: "knowledge", pane: "tasks", prefix: "kb-", label: "Knowledge",
    chips: [
      { param: "kind", value: "tsg", label: "TSGs", test: (k) => Boolean(k.tsg) },
      { param: "kind", value: "m365", label: "From Microsoft 365", test: (k) => Boolean(k.workiq) },
      { param: "kind", value: "other", label: "Other topics", test: (k) => !k.tsg && !k.workiq },
      ...PANE_SECTION_SCOPES.map(([value, label]) => ({
        param: "sharing", value, label, test: (k) => paneSectionScope(k) === value,
      })),
      { param: "tsg", value: "active", label: "Active", test: (k) => k.tsg?.status === "active" },
      { param: "tsg", value: "draft", label: "Draft", test: (k) => Boolean(k.tsg) && k.tsg.status !== "active" },
    ],
    groups: [
      { param: "kind", label: "Kind" },
      { param: "sharing", label: "Sharing" },
      { param: "tsg", label: "TSG status", more: true },
    ],
    sorts: [
      { value: "name", label: "Name A–Z", compare: paneSectionByName },
      { value: "changed", label: "Changed last first", compare: (a, b) => (b.modified_unix ?? 0) - (a.modified_unix ?? 0) },
      { value: "largest", label: "Largest first", compare: (a, b) => (b.chars ?? 0) - (a.chars ?? 0) || paneSectionByName(a, b) },
    ],
  };
}

/** Skills' toolbar: GET /api/skills' skills. Only your own have a sharing scope: the others go
 * wherever a step names them. */
function paneSectionSkillsSpec() {
  const sources = ["profile", "plugin", "built-in"];
  return {
    id: "skills", pane: "tasks", prefix: "skills-", label: "Skills",
    chips: [
      ...[["profile", "Yours"], ["plugin", "From a plugin"], ["built-in", "Built-in"]]
        .map(([value, label]) => ({ param: "source", value, label, test: (s) => s.source === value })),
      ...PANE_SECTION_SCOPES.map(([value, label]) => ({
        param: "sharing", value, label, test: (s) => s.source === "profile" && paneSectionScope(s) === value,
      })),
    ],
    groups: [
      { param: "source", label: "Source" },
      { param: "sharing", label: "Sharing of yours", more: true },
      {
        param: "plugin", label: "Plugin", more: true,
        values: (items) => paneSectionValues(items, (s) => s.plugin), test: (s, value) => s.plugin === value,
      },
    ],
    sorts: [
      { value: "name", label: "Name A–Z", compare: paneSectionByName },
      {
        value: "source", label: "Yours first",
        compare: (a, b) => sources.indexOf(a.source) - sources.indexOf(b.source) || paneSectionByName(a, b),
      },
    ],
  };
}

/** A schedule's state, as its card says it. */
function paneSectionScheduleState(s) {
  return s.running ? "running" : s.enabled ? "active" : "paused";
}

/** Schedules' toolbar: GET /api/schedules' schedules. "Order added" is the agent's own order. */
function paneSectionSchedulesSpec() {
  // When it runs next, while it waits for that; one running, paused or without a next run last.
  const next = (s) => (s.enabled && s.next_unix && !s.running ? s.next_unix : Infinity);
  const lastAt = (s) => s.last_skip?.due_unix ?? s.last_run_unix ?? 0;
  const status = (s) => s.last_skip ? "skipped" : s.last_status;
  const last = [["passed", "Passed"], ["unverified", "done · nothing proven"], ["failed", "Failed"],
    ["skipped", "Skipped"], ["missed", "Missed"], ["not-run", "Didn't start"], ["cancelled", "Cancelled"]];
  return {
    id: "schedules", pane: "tasks", prefix: "schedules-", label: "Schedules",
    chips: [
      ...[["running", "Running"], ["active", "Active"], ["paused", "Paused"]]
        .map(([value, label]) => ({ param: "state", value, label, test: (s) => paneSectionScheduleState(s) === value })),
      ...last.map(([value, label]) => ({ param: "last", value, label, test: (s) => status(s) === value })),
      { param: "last", value: "never", label: "Not run yet", test: (s) => !status(s) },
    ],
    groups: [
      { param: "state", label: "State" },
      { param: "last", label: "Last run", more: true },
    ],
    sorts: [
      { value: "added", label: "Order added" },
      {
        value: "next", label: "Next run first",
        compare: (a, b) => (next(a) === next(b) ? 0 : next(a) - next(b)) || paneSectionByName(a, b),
      },
      { value: "name", label: "Name A–Z", compare: paneSectionByName },
      { value: "last", label: "Ran last first", compare: (a, b) => lastAt(b) - lastAt(a) },
    ],
  };
}

/** Each section's toolbar, by the id of its section (#<id>-filter-host, #<id>-list). An
 * approval says no time it was asked: its id is given in the order requests come. */
const PANE_SECTION_SPECS = {
  approvals: {
    id: "approvals", pane: "tasks", prefix: "approvals-", label: "Waiting for your approval",
    sorts: paneSectionAge((a) => a.id),
  },
  "develop-after": {
    id: "develop-after", pane: "tasks", prefix: "after-", label: "Waiting to start",
    sorts: paneSectionAge((w) => w.created_ms),
  },
  inbox: paneSectionInboxSpec(),
  ideas: {
    id: "ideas", pane: "tasks", prefix: "ideas-", label: "From an idea",
    sorts: paneSectionAge((f) => f.created_unix),
  },
  health: paneSectionHealthSpec(),
  knowledge: paneSectionKnowledgeSpec(),
  skills: paneSectionSkillsSpec(),
  schedules: paneSectionSchedulesSpec(),
};

/** What the sections were set up with: { win, storage, profile } (tests give their own). */
let paneSectionsOptions = {};
/** Each section's toolbar once made, and what draws its list again. */
const paneSectionsBars = new Map();
const paneSectionsRedraw = new Map();

/** Sets the sections up with `options` (win, storage, profile), their toolbars made again. */
function paneSectionsInit(options = {}) {
  paneSectionsOptions = options;
  paneSectionsBars.clear();
  paneSectionsRedraw.clear();
}

/** Section `id`'s toolbar's state ({ on, sort }), or null before it has one. */
function paneSectionState(id) {
  return paneSectionsBars.get(id)?.state ?? null;
}

/** The items of `items` section `id` shows, in its toolbar's order. The toolbar is made once
 * into #<id>-filter-host, and shows while paneFilterWanted says so, or while it has the focus;
 * `redraw()` draws the section again when a person changes it. `options` go to the toolbar's
 * apply: { server: true, total } when `items` are what the server found for its chips (the
 * Inbox read by pages, #3182), with `count`, how many the section holds in all, for whether
 * the toolbar shows. Without the host, `items` as they are. */
function paneSectionShow(id, items, redraw, options = {}) {
  const spec = PANE_SECTION_SPECS[id];
  const host = typeof document === "object" ? document.getElementById(`${id}-filter-host`) : null;
  if (!spec || !host || typeof paneFilterBar !== "function") return items.slice();
  paneSectionsRedraw.set(id, redraw);
  let bar = paneSectionsBars.get(id);
  if (!bar || !host.contains(bar.node)) {
    const { win, storage, profile } = paneSectionsOptions;
    bar = paneFilterBar(spec, { win, storage, profile, onChange: () => paneSectionsRedraw.get(id)?.() });
    paneSectionsBars.set(id, bar);
    host.replaceChildren(bar.node);
  }
  const shown = bar.apply(items, options);
  // A control with the focus keeps it: Clear with a few items doesn't hide the toolbar under it.
  const focused = host.contains(document.activeElement);
  host.hidden = !paneFilterWanted(spec, bar.state, options.count ?? items.length) && !focused;
  return shown;
}

/** The placeholder of a section whose filters hide every item it has. */
function paneSectionNone() {
  return el("li", { class: "empty muted small" }, "None shown: the filters hide them. Clear shows them all.");
}
