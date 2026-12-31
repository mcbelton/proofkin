// Proofkin web UI: the Tasks pane's find bar (#2497), one for the whole pane. It shows only the
// cards whose words match what is typed, and qualifiers narrow them by what the page knows of
// each card: is: (needs-me and held too), peer:, repo:, plan:, pr:, issue:, model:, priority:
// and since:. Each qualifier typed shows as a chip under the field, whose × takes it out; /
// comes to the field from anywhere on the page but a text field or a dialog. Under the field,
// each section says how many of its cards match, with a link to the section, and a section
// without a match folds to its heading; a polite status line says it in a sentence once the
// typing settles. The words found are marked (<mark>) in the cards. What is typed is kept per
// profile in the browser's storage and in the address (#tasks?q=…), beside the toolbar's
// parameters (ui/pane-filter.js), so a reload or a shared link keeps it.
//
// The find works on what the sections draw: it hides the cards of each section's list that
// don't match (the class pane-find-miss), and finds them again each time a section draws its
// list, live updates too, so no section needs to know of it. A card's words are its text, and
// the peers, repositories and models of its record; what a qualifier reads is the record its
// section gave it with paneFindTag(node, record) as it drew it, { text, numbers, is, peer,
// repo, plan, pr, issue, model, priority, at } (all lists, `at` in ms): a card without one
// matches no qualifier. Evidence runs and the Audit log hold more than the page has, so the
// server finds in them instead (ui/pane-pages.js, #2499): their lists hold what it found, and
// the find hides none of their cards. As the Settings page's "Find a setting" (ui/settings.js)
// does, the query, the matching, the address and the storage are pure functions, tested in node
// (tests/pane_find.test.cjs).
"use strict";

/** How long the typing must settle before the status line and an error say what it found. */
const PANE_FIND_SAY_MS = 400;

/** The qualifiers, each with what its value is: words, numbers, a priority or a time. */
const PANE_FIND_QUALIFIERS = {
  is: "word", peer: "word", repo: "word", model: "word",
  plan: "number", pr: "number", issue: "number",
  priority: "priority", since: "time",
};

const PANE_FIND_PRIORITIES = ["urgent", "high", "normal", "low"];

/** The pane's sections the find looks in, in the pane's order: each its heading, the lists
 * whose cards it finds, and what its link says. A `server` section's list holds what the server
 * found for the find (ui/pane-pages.js, #2499): its cards aren't hidden here, and its link
 * says how many it holds, of how many match when its list says (data-total). A section folds
 * the <section> its heading is in, or the element `fold` names (Skills, a <details> inside
 * Knowledge). */
const PANE_FIND_SECTIONS = [
  { id: "approvals", heading: "approvals-h", lists: ["approvals-list"], label: "Waiting for your approval" },
  { id: "develop-after", heading: "develop-after-h", lists: ["develop-after-list"], label: "Waiting to start" },
  { id: "ideas", heading: "ideas-h", lists: ["ideas-list"], label: "From an idea" },
  { id: "tasks", heading: "tasks-h", lists: ["task-list"], label: "Tasks" },
  { id: "health", heading: "health-h", lists: ["monitor-list"], label: "Health" },
  { id: "knowledge", heading: "kb-h", lists: ["kb-received-list", "kb-list"], label: "Knowledge" },
  { id: "skills", heading: "skills-summary", lists: ["skill-list"], label: "Skills", fold: "skills-box" },
  { id: "schedules", heading: "schedules-h", lists: ["schedule-list"], label: "Schedules" },
  { id: "runs", heading: "runs-h", lists: ["runs-list"], label: "Evidence runs", server: true },
  { id: "audit", heading: "audit-h", lists: ["audit-list"], label: "Audit log", server: true },
];

/** The Inbox's page's one section (#3523), for its own find bar (#inbox-find): its list never
 * folds (`fold: false`), as its own "No request matches" says so. */
const INBOX_FIND_SECTIONS = [
  { id: "inbox", heading: "inbox-h", lists: ["inbox-list"], label: "Inbox", fold: false },
];

/** `value` as a since: time, in ms by `now`'s clock: a day (2025-01-31, from its local
 * midnight), a day and time (2025-01-31T09:30), a time ago (30m, 3h, 2d, 1w), today or
 * yesterday (from their local midnight). Null when it is none of them. */
function paneFindSince(value, now) {
  const v = value.toLowerCase();
  const ago = /^(\d+)([mhdw])$/.exec(v);
  if (ago) return now - Number(ago[1]) * { m: 60e3, h: 3600e3, d: 86400e3, w: 7 * 86400e3 }[ago[2]];
  if (v === "today" || v === "yesterday") {
    const day = new Date(now);
    day.setHours(0, 0, 0, 0);
    if (v === "yesterday") day.setDate(day.getDate() - 1);
    return day.getTime();
  }
  const at = /^(\d{4})-(\d{2})-(\d{2})(?:t(\d{2}):(\d{2}))?$/.exec(v);
  if (!at) return null;
  const [y, mo, d, h, mi] = at.slice(1).map((n) => Number(n ?? 0));
  const date = new Date(y, mo - 1, d, h, mi);
  // 2025-02-31 isn't a day: the Date would roll it over to March.
  if (date.getFullYear() !== y || date.getMonth() !== mo - 1 || date.getDate() !== d || h > 23 || mi > 59) return null;
  return date.getTime();
}

/** The parts of a find query, in order: { kind, value, start, end } each, `kind` the qualifier
 * (null for a word or number), `value` what it asks, trimmed (it may be empty while typed),
 * and [start, end) where the part is in `query`. A value in quotes keeps its spaces; an unknown
 * qualifier is a word. */
function paneFindTokens(query) {
  const tokens = [];
  for (const m of String(query ?? "").matchAll(/([a-z]+:)?"([^"]*)"?|(\S+)/gi)) {
    let kind = null;
    let value;
    if (m[3] !== undefined) {
      const colon = m[3].indexOf(":");
      const head = colon > 0 ? m[3].slice(0, colon).toLowerCase() : null;
      if (head && PANE_FIND_QUALIFIERS[head]) {
        kind = head;
        value = m[3].slice(colon + 1);
      } else {
        value = m[3];
      }
    } else {
      const head = m[1]?.slice(0, -1).toLowerCase() ?? null;
      if (head && PANE_FIND_QUALIFIERS[head]) kind = head;
      value = kind || !m[1] ? m[2] : `${m[1]}${m[2]}`;
    }
    tokens.push({ kind, value: value.trim(), start: m.index, end: m.index + m[0].length });
  }
  return tokens;
}

/** `query` without its part `token` (paneFindTokens'), the spaces around it closed up. */
function paneFindWithout(query, token) {
  const q = String(query ?? "");
  return `${q.slice(0, token.start).trimEnd()} ${q.slice(token.end).trimStart()}`.trim();
}

/** What a find query asks, by `now`'s clock: { words, numbers, quals, since, errors, empty }.
 * `words` must all be in a card; `numbers` (42 or #42) must each be one of its numbers; `quals`
 * by kind (several values of one kind match any of them, kinds must all match); `since` the
 * earliest time a since: gives (null for none); `errors` what is wrong, in words. A value in
 * quotes keeps its spaces (peer:"build box", "two words"); an unknown qualifier is a word; an
 * empty one (peer:) is ignored while it is typed. */
function paneFindParse(query, now = Date.now()) {
  const parsed = { words: [], numbers: [], quals: {}, since: null, errors: [], empty: true };
  for (const { kind, value } of paneFindTokens(query)) {
    if (!value) continue;
    parsed.empty = false;
    if (!kind) {
      if (/^#?\d+$/.test(value)) parsed.numbers.push(Number(value.replace("#", "")));
      else parsed.words.push(value.toLowerCase());
      continue;
    }
    const type = PANE_FIND_QUALIFIERS[kind];
    if (type === "number") {
      if (!/^#?\d+$/.test(value)) {
        parsed.errors.push(`${kind}: needs a number, such as ${kind}:42, not “${value}”.`);
        continue;
      }
      (parsed.quals[kind] ??= []).push(Number(value.replace("#", "")));
    } else if (type === "priority") {
      const p = value.toLowerCase();
      if (!PANE_FIND_PRIORITIES.includes(p)) {
        parsed.errors.push(`priority: is urgent, high, normal or low, not “${value}”.`);
        continue;
      }
      (parsed.quals.priority ??= []).push(p);
    } else if (type === "time") {
      const since = paneFindSince(value, now);
      if (since === null) {
        parsed.errors.push(`since: needs a day (2025-01-31), a time ago (30m, 3h, 2d, 1w), today or yesterday, not “${value}”.`);
        continue;
      }
      parsed.since = parsed.since === null ? since : Math.min(parsed.since, since);
    } else {
      (parsed.quals[kind] ??= []).push(value.toLowerCase());
    }
  }
  return parsed;
}

/** Whether `parsed` asks for anything a card can miss. */
function paneFindActive(parsed) {
  return Boolean(parsed.words.length || parsed.numbers.length || Object.keys(parsed.quals).length
    || parsed.since !== null);
}

/** Whether a card with the words `text` and the record `record` (null for none) matches
 * `parsed`. Its words are its text, the record's text, and its peers, repositories and models. */
function paneFindMatch(parsed, text, record) {
  const r = record ?? {};
  const list = (k) => (Array.isArray(r[k]) ? r[k] : []).filter((v) => v !== null && v !== undefined && v !== "");
  const hay = [String(text ?? ""), ...list("text")].join("\n").toLowerCase();
  const words = [hay, ...["peer", "repo", "model"].flatMap(list).map(String)].join("\n").toLowerCase();
  if (!parsed.words.every((w) => words.includes(w))) return false;
  const nums = new Set(["numbers", "plan", "pr", "issue"].flatMap((k) => list(k).map(Number)));
  const whole = (n) => new RegExp(`(^|[^\\d])${n}(?!\\d)`).test(hay);
  if (!parsed.numbers.every((n) => nums.has(n) || whole(n))) return false;
  for (const [kind, values] of Object.entries(parsed.quals)) {
    const have = list(kind).map((v) => (typeof v === "number" ? v : String(v).toLowerCase()));
    const type = PANE_FIND_QUALIFIERS[kind];
    const hit = type === "number" ? values.some((v) => have.map(Number).includes(v))
      : kind === "is" || kind === "priority" ? values.some((v) => have.includes(v))
        : values.some((v) => have.some((h) => String(h).includes(v)));
    if (!hit) return false;
  }
  if (parsed.since !== null && !list("at").some((at) => Number(at) >= parsed.since)) return false;
  return true;
}

/** Where `words` (lower case) are in `text`, to mark: [start, end) each, in order, those that
 * overlap or touch as one. */
function paneFindMarks(text, words) {
  const hay = String(text ?? "").toLowerCase();
  const found = [];
  for (const w of words) {
    if (!w) continue;
    for (let i = hay.indexOf(w); i >= 0; i = hay.indexOf(w, i + w.length)) found.push([i, i + w.length]);
  }
  found.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const marks = [];
  for (const [s, e] of found) {
    const last = marks.at(-1);
    if (last && s <= last[1]) last[1] = Math.max(last[1], e);
    else marks.push([s, e]);
  }
  return marks;
}

/** The repository a GitHub link `url` is in ("owner/name"), or an Azure Repos one
 * ("project/name"), else null. */
function paneFindRepoOf(url) {
  const m = /^https?:\/\/[^/]+\/[^/]+\/([^/]+)\/_git\/([^/?#]+)/.exec(url ?? "")
    ?? /^https?:\/\/[^/]+\/([^/]+)\/([^/]+)\/(?:pull|issues)\//.exec(url ?? "");
  return m ? `${m[1]}/${m[2]}` : null;
}

/** Whether the work whose newest run is `steps` is in Tasks' Needs you (ui/task-groups.js), and
 * whether one of them still going has its merge held: its is: needs-me and held. */
function paneFindNeeds(steps) {
  const needs = typeof taskGroupOf === "function" && taskGroupOf(steps) === "needs";
  const held = steps.some((s) => (s.status === "running" || s.status === "waiting") && s.paused?.merge);
  return [needs ? "needs-me" : null, held ? "held" : null];
}

/** Task `t`'s record (GET /api/state's tasks), as its card shows it. */
function paneFindTaskRecord(t) {
  const shown = typeof shownStatus === "function" ? shownStatus(t) : t.status;
  const peer = typeof peerShown === "function" ? peerShown(t.target) : t.target;
  const paused = t.paused?.plan || t.paused?.step;
  const pull = planStepPull(t);
  return {
    text: [t.prompt ?? t.title, t.step, t.plan_run?.title, t.folder],
    numbers: [t.id],
    is: [t.status, shown, paused ? "paused" : null, t.approval ? "approval" : null, ...paneFindNeeds([t])],
    peer: [t.target, peer, t.squad, t.for_peer],
    repo: [t.shape?.repo, t.shape?.project, paneFindRepoOf(pull?.url), paneFindRepoOf(t.issue?.url),
      paneFindRepoOf(t.plan_issue?.url)],
    plan: [t.plan],
    pr: [pull?.number],
    issue: [t.issue?.number, t.plan_issue?.number, t.plan_run?.p0_issue?.number],
    model: [t.model, t.shape?.model],
    priority: t.plan != null ? [t.plan_run?.priority ?? "normal"] : [],
    at: [t.started_ms, t.finished_ms],
  };
}

/** Several records as one: each field's values, together. */
function paneFindMerge(records) {
  const merged = {};
  for (const r of records) {
    for (const [k, values] of Object.entries(r)) merged[k] = [...(merged[k] ?? []), ...values];
  }
  return merged;
}

/** The record of the plan card of the family `root` starts (planFamilies' `plans`): all its
 * runs' steps, and the family's state as its newest run has it: running, waiting, failed,
 * cancelled, else done (skipped when it skipped every step), and needs-me and held by it. */
function paneFindPlanRecord(plans, root) {
  const members = planFamilyMembers(plans, root);
  const steps = members.flatMap((id) => plans.get(id).steps);
  const record = paneFindMerge(steps.map(paneFindTaskRecord));
  const newest = plans.get(members.at(-1)).steps;
  const states = newest.map((s) => (typeof shownStatus === "function" ? shownStatus(s) : s.status));
  const overall = ["running", "waiting", "failed", "cancelled"].find((s) => states.includes(s))
    ?? (states.length && states.every((s) => s === "skipped") ? "skipped" : "done");
  record.is = [overall, ...record.is.filter((s) => s === "paused" || s === "approval"), ...paneFindNeeds(newest).filter(Boolean)];
  return record;
}

/** Evidence run `r`'s record (GET /api/runs), with `status` its card's (done, failed, skipped). */
function paneFindRunRecord(r, status) {
  return {
    text: [r.id, r.title],
    is: [status, r.passed ? "passed" : r.claims ? "failed" : null],
    plan: [r.plan],
    at: [r.started_unix != null ? r.started_unix * 1000 : null],
  };
}

/** Schedule `s`'s record (GET /api/schedules). */
function paneFindScheduleRecord(s) {
  const at = s.last_skip?.due_unix ?? s.last_run_unix;
  return {
    text: [s.name, s.plan, s.last_skip?.reason],
    is: [s.running ? "running" : s.enabled ? "active" : "paused", s.last_skip ? "skipped" : s.last_status],
    at: [at != null ? at * 1000 : null],
  };
}

/** Monitor `m`'s record (GET /api/ops' monitors), with `look` its line's state (up, failing,
 * incident, unknown, misconfigured): missed while it misses its SLO, checked at its last check. */
function paneFindMonitorRecord(m, look) {
  return {
    text: [m.name, m.share, m.check, m.problem],
    is: [look, m.meets_slo === false ? "missed" : null],
    at: [m.last_ts != null ? m.last_ts * 1000 : null],
  };
}

/** Knowledge topic `k`'s record (GET /api/ops' knowledge): a TSG is tsg and its status (active,
 * draft); a topic the import cut is cut; changed when it was last written. */
function paneFindKnowledgeRecord(k) {
  return {
    text: [k.name],
    is: [k.tsg ? "tsg" : null, k.tsg?.status, k.cut ? "cut" : null],
    at: [k.modified_unix != null ? k.modified_unix * 1000 : null],
  };
}

/** Skill `s`'s record (GET /api/skills): its source (built-in, profile, plugin) and its plugin. */
function paneFindSkillRecord(s) {
  return {
    text: [s.name, s.description, s.plugin],
    is: [s.source],
  };
}

/** Inbox request `r`'s record (GET /api/inbox): with what its sender wrote and why triage said
 * what it did, which its reading pane shows only while it is selected (#2893). */
function paneFindInboxRecord(r) {
  return {
    text: [r.text, r.triage?.why],
    is: [r.state],
    peer: [r.from],
    repo: [r.triage?.repo],
    model: [r.triage?.model],
    at: [r.asked_ms, ...(r.places ?? []).map((p) => p.at_ms)],
  };
}

/** Approval request `a`'s record (GET /api/state's approvals): it waits for you, from its
 * requester, and a pull request's repository and number. It says no time it was asked. */
function paneFindApprovalRecord(a) {
  const pull = /\/pull(?:requests?)?\/(\d+)/.exec(a.pull_request ?? "");
  return {
    is: ["waiting"],
    peer: [a.from],
    repo: [paneFindRepoOf(a.pull_request)],
    pr: [pull ? Number(pull[1]) : null],
  };
}

/** Waiting to start's plan `w`'s record (GET /api/develop/waiting). */
function paneFindWaitingRecord(w) {
  return { is: ["waiting"], at: [w.created_ms] };
}

/** From an idea's flow `f`'s record (GET /api/ideas), with `status` its card's (running,
 * waiting, failed, done). */
function paneFindIdeaRecord(f, status) {
  return {
    is: [status, f.status === "paused" ? "paused" : null],
    peer: [f.peer],
    at: [f.created_unix != null ? f.created_unix * 1000 : null],
  };
}

/** Gives card `node` the record the find's qualifiers read: `node`, for the section to draw. */
function paneFindTag(node, record) {
  node.paneFind = record;
  return node;
}

/** The find's query as `hash` gives it: null unless `hash` is pane `pane`'s address with q
 * (#tasks?q=…, or the Inbox's page's #inbox?q=…); "" for an empty q. */
function paneFindFromHash(hash, pane = "tasks") {
  const route = paneFilterRoute(hash);
  return route && route.pane === pane && route.params.has("q") ? route.params.get("q") : null;
}

/** The address that shows `query` in pane `pane`, from `hash`: q set (none for an empty query),
 * every other parameter kept as it was; an in-page link's (#plan-41) is the main page's. Null
 * leaves the address as it is: it is another page's (#settings/…), or it would not change. ""
 * is the main page again. The Inbox's page (#3523) sets only its own address. */
function paneFindHash(hash, query, pane = "tasks") {
  const here = hash === "#" ? "" : hash ?? "";
  const route = paneFilterBase(here, pane);
  if (!route) return null;
  if (query.trim()) route.params.set("q", query);
  else route.params.delete("q");
  const params = route.params.toString();
  const next = params ? `#${pane}?${params}` : route.main ? "" : `#${pane}`;
  return next === here ? null : next;
}

/** Where the browser keeps the find's query for `profile`. */
function paneFindKey(profile) {
  return `proofkin-pane-find:${profile}`;
}

/** Where the browser keeps the Inbox's page's find query for `profile` (#3523). */
function inboxFindKey(profile) {
  return `proofkin-inbox-find:${profile}`;
}

/** The query kept in `storage` under `key`: "" when none is, or the browser refuses. */
function paneFindLoad(storage, key) {
  try {
    const text = storage?.getItem(key) ?? null;
    return typeof text === "string" ? text : "";
  } catch {
    return "";
  }
}

/** Keeps `query` in `storage` under `key`, or forgets it once empty. False when the browser
 * refuses: the address keeps it still. */
function paneFindSave(storage, key, query) {
  try {
    if (query.trim()) storage.setItem(key, query);
    else storage.removeItem(key);
    return true;
  } catch {
    return false;
  }
}

/** What a section's link says of its count: "3 of 41". */
function paneFindCount(shown, total) {
  return `${shown} of ${total}`;
}

/** What the status line says of a find: "4 matches in 2 sections", or that nothing matches
 * `query`. A find of one place (`place`, "the Inbox") says "4 matches in the Inbox". */
function paneFindStatus(query, matches, sections, place = null) {
  if (!matches) return `Nothing in ${place ?? "this pane"} matches “${query.trim()}”. Escape clears the find.`;
  const m = `${matches} ${matches === 1 ? "match" : "matches"}`;
  if (place) return `${m} in ${place}`;
  return `${m} in ${sections} ${sections === 1 ? "section" : "sections"}`;
}

/** The find bar on the page's #pane-find, or null without one: { query, set(query), refresh() }.
 * `options`: win (the window, or a stand-in in tests), storage (else win.localStorage), profile
 * (else the page's), now() (else Date.now), onChange(query), called after a person changes the
 * query (or the address does). refresh() finds again in every section, as a
 * section drawing its list makes it do by itself where the browser watches it
 * (MutationObserver). Another page's find bar (the Inbox's, #3523) names its own: `prefix` (its
 * elements' ids, "inbox-find"), `sections`, `pane` (its address, "inbox"), `keyOf(profile)`
 * (where the browser keeps its query) and `place` (what its status line names, "the Inbox"). */
function paneFind(options = {}) {
  const win = options.win ?? window;
  const doc = options.document ?? document;
  const prefix = options.prefix ?? "pane-find";
  const sections = options.sections ?? PANE_FIND_SECTIONS;
  const pane = options.pane ?? "tasks";
  const input = doc.getElementById(`${prefix}-input`);
  if (!input) return null;
  const now = options.now ?? (() => Date.now());
  let storage = options.storage;
  if (storage === undefined) {
    try {
      storage = win.localStorage;
    } catch {
      // The browser refuses storage to this page: the address alone keeps the query.
      storage = null;
    }
  }
  const key = (options.keyOf ?? paneFindKey)(options.profile ?? paneFilterProfile(doc));
  const error = doc.getElementById(`${prefix}-error`);
  const status = doc.getElementById(`${prefix}-status`);
  const nav = doc.getElementById(`${prefix}-sections`);
  const chips = doc.getElementById(`${prefix}-chips`);
  const linked = paneFindFromHash(win.location.hash, pane);
  let query = linked ?? paneFindLoad(storage, key);
  if (linked !== null) paneFindSave(storage, key, query);
  input.value = query;

  // One entry per section, made once and changed in place, so a focused link keeps its focus.
  const entries = sections.map((s) => {
    const count = doc.createElement("span");
    count.className = "count";
    const link = doc.createElement("a");
    link.setAttribute("href", `#${s.heading}`);
    link.append(`${s.label} `, count);
    link.addEventListener("click", (e) => {
      e.preventDefault();
      const heading = doc.getElementById(s.heading);
      if (!heading) return;
      // A heading that is a closed <details>' summary (Skills) opens it, to show what matched;
      // a summary takes the focus as it is.
      const box = heading.localName === "summary" ? heading.parentNode : null;
      if (box && !box.open) box.open = true;
      if (!box && !heading.hasAttribute("tabindex")) heading.setAttribute("tabindex", "-1");
      heading.scrollIntoView?.({ block: "start" });
      heading.focus();
    });
    const plain = doc.createElement("span");
    plain.className = "muted";
    const item = doc.createElement("li");
    item.setAttribute("data-section", s.id);
    item.hidden = true;
    return { s, item, link, count, plain };
  });
  nav?.querySelector("ul")?.replaceChildren(...entries.map((e) => e.item));

  /** What the last find found: { matches, sections }. */
  let last = null;
  let said = "";
  let force = false;
  let timer = null;

  /** The cards of list `node`: its items, and those of the lists inside an item that groups
   * them (data-find-group, as Tasks' status groups are), not the group itself. */
  function cardsIn(node) {
    return [...node.children].filter((c) => c.localName === "li").flatMap((c) => (c.hasAttribute("data-find-group")
      ? [...c.children].filter((n) => n.localName === "ol" || n.localName === "ul").flatMap(cardsIn)
      : [c]));
  }

  function cards(id) {
    const list = doc.getElementById(id);
    return list ? cardsIn(list) : [];
  }

  /** The cards a group of list `node` holds but doesn't draw (the Inbox's groups draw their rows
   * only while open, a page at a time, #3184): each group's paneFindRest(), if it has one. The
   * find counts them, but marks none. */
  function restIn(node) {
    return [...node.children].filter((c) => c.localName === "li" && c.hasAttribute("data-find-group"))
      .flatMap((c) => [
        ...(typeof c.paneFindRest === "function" ? c.paneFindRest() : []),
        ...[...c.children].filter((n) => n.localName === "ol" || n.localName === "ul").flatMap(restIn),
      ]);
  }

  function sectionShown(heading) {
    for (let n = heading?.parentNode; n && n.localName; n = n.parentNode) {
      if (n.hidden) return false;
      if (n.localName === "section") return true;
    }
    return Boolean(heading);
  }

  /** The marks of the words found in `root`, taken out again. */
  function unmark(root) {
    for (const m of root.querySelectorAll("mark.pane-find-mark")) {
      const parent = m.parentNode;
      m.replaceWith(m.textContent);
      parent?.normalize?.();
    }
  }

  /** Marks `words` where `node`'s text shows them, in <mark>; not in controls, nor drawings. */
  function mark(node, words) {
    for (const c of [...node.childNodes]) {
      if (c.nodeType === 1) {
        if (!["svg", "script", "style", "textarea", "input", "select", "mark"].includes(c.localName)) mark(c, words);
        continue;
      }
      if (c.nodeType !== 3) continue;
      const ranges = paneFindMarks(c.data, words);
      if (!ranges.length) continue;
      const parts = [];
      let at = 0;
      for (const [s, e] of ranges) {
        if (s > at) parts.push(c.data.slice(at, s));
        const m = doc.createElement("mark");
        m.className = "pane-find-mark";
        m.append(c.data.slice(s, e));
        parts.push(m);
        at = e;
      }
      if (at < c.data.length) parts.push(c.data.slice(at));
      c.replaceWith(...parts);
    }
  }

  /** The qualifiers the query asks, each a chip with × that takes it out of the query. */
  function drawChips() {
    if (!chips) return;
    const tokens = paneFindTokens(query).filter((t) => t.kind && t.value);
    chips.hidden = !tokens.length;
    chips.replaceChildren(...tokens.map((t) => {
      const words = query.slice(t.start, t.end).trim();
      const remove = doc.createElement("button");
      remove.setAttribute("type", "button");
      remove.setAttribute("aria-label", `Remove ${words}`);
      remove.setAttribute("title", `Remove ${words} from the find`);
      remove.append("×");
      remove.addEventListener("click", () => {
        change(paneFindWithout(query, t));
        input.focus();
      });
      const text = doc.createElement("span");
      text.append(words);
      const chip = doc.createElement("li");
      chip.className = "chip pane-find-chip";
      chip.append(text, remove);
      return chip;
    }));
  }

  function find() {
    const parsed = paneFindParse(query, now());
    const active = paneFindActive(parsed);
    let matches = 0;
    let sections = 0;
    /** What each section folds, and whether it has a match. */
    const folds = [];
    for (const e of entries) {
      let shown = 0;
      let total = 0;
      let hit = false;
      let matching = null;
      // A list marked data-found="server" holds what the agent found for the find (the Inbox
      // read by pages, #3182): it is counted as a server section's is.
      const server = e.s.server
        || e.s.lists.some((id) => doc.getElementById(id)?.getAttribute("data-found") === "server");
      for (const id of e.s.lists) {
        const list = doc.getElementById(id);
        if (list) unmark(list);
        if (!server && active && list?.inboxDoneMatches) {
          total += list.inboxDoneMatches;
          shown += list.inboxDoneMatches;
          hit = true;
        }
        const said = server ? list?.getAttribute("data-total") : null;
        if (said !== null && said !== undefined && said !== "") matching = (matching ?? 0) + Number(said);
        for (const card of cards(id)) {
          // A placeholder ("No tasks yet") is no card; one its section hides stays hidden.
          const empty = (card.getAttribute("class") ?? "").split(/\s+/).includes("empty");
          const miss = active && !empty && !server && !paneFindMatch(parsed, card.textContent, card.paneFind ?? null);
          card.classList.toggle("pane-find-miss", miss);
          if (empty || card.hidden) continue;
          // One marked uncounted (an Inbox request done elsewhere, #2892) is found and marked,
          // but counts in no count.
          const uncounted = card.getAttribute("data-find-uncounted");
          const counted = uncounted === null || uncounted === undefined;
          if (counted) total += 1;
          if (miss) continue;
          hit = true;
          if (counted) shown += 1;
          if (active && parsed.words.length) mark(card, parsed.words);
        }
        for (const card of active && list ? restIn(list) : []) {
          const empty = (card.getAttribute("class") ?? "").split(/\s+/).includes("empty");
          if (empty || card.hidden) continue;
          const uncounted = card.getAttribute("data-find-uncounted");
          const counted = uncounted === null || uncounted === undefined;
          if (counted) total += 1;
          if (!server && !paneFindMatch(parsed, card.textContent, card.paneFind ?? null)) continue;
          hit = true;
          if (counted) shown += 1;
        }
      }
      const heading = doc.getElementById(e.s.heading);
      // The Inbox has just one section and no section links. Its query total includes
      // closed folds and unread pages, even when the main list has no cards (#3563).
      if (e.s.id === "inbox" && server) {
        matches = matching;
        continue;
      }
      const fold = e.s.fold === false ? null : e.s.fold ? doc.getElementById(e.s.fold) : heading?.closest("section");
      if (fold) folds.push([fold, hit]);
      const visible = active && total > 0 && sectionShown(heading);
      e.item.hidden = !visible;
      if (!visible) continue;
      matches += shown;
      if (shown) sections += 1;
      const text = !server ? paneFindCount(shown, total)
        : matching !== null && shown < matching ? paneFindCount(shown, matching) : String(shown);
      if (e.count.textContent !== text) e.count.textContent = text;
      // A section without a match is named, not linked: there is nothing there to go to.
      const want = hit ? e.link : e.plain;
      if (!hit && e.plain.textContent !== `${e.s.label} ${text}`) e.plain.textContent = `${e.s.label} ${text}`;
      if (e.item.firstElementChild !== want) e.item.replaceChildren(want);
    }
    // A section without a match folds to its heading while the find is on, unless a part of it
    // the find counts apart has one (Skills, in Knowledge).
    for (const [node, found] of folds) {
      const inside = folds.some(([other, hit]) => hit && other !== node && node.contains(other));
      node.classList.toggle("pane-find-folded", active && !found && !inside);
    }
    if (nav) nav.hidden = !active;
    last = { active, matches, sections, errors: parsed.errors };
    schedule();
  }

  function speak() {
    timer = null;
    if (!last) return;
    const words = last.errors.join(" ");
    if (error.textContent !== words) error.textContent = words;
    if (last.errors.length) input.setAttribute("aria-invalid", "true");
    else input.removeAttribute("aria-invalid");
    const text = last.active && last.matches !== null
      ? paneFindStatus(query, last.matches, last.sections, options.place ?? null) : "";
    // A live update is said only once what it finds changed; a person's change always is.
    if (!force && text === said) return;
    force = false;
    said = text;
    status.textContent = text;
  }

  function schedule() {
    if (timer !== null) win.clearTimeout(timer);
    timer = win.setTimeout(speak, PANE_FIND_SAY_MS);
  }

  function show(next) {
    query = next;
    if (input.value !== query) input.value = query;
    force = true;
    drawChips();
    find();
    options.onChange?.(query);
  }

  function change(next) {
    paneFindSave(storage, key, next);
    const hash = paneFindHash(win.location.hash, next, pane);
    if (hash !== null) {
      win.history.replaceState(null, "", hash === "" ? `${win.location.pathname}${win.location.search}` : hash);
    }
    show(next);
  }

  input.addEventListener("input", () => change(input.value));
  input.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !input.value) return;
    e.preventDefault();
    change("");
  });
  // / comes to the field from anywhere on the page, but in a text field (the composer, a form)
  // or a dialog open over the page, where it is typed as it always is. Of the page's find bars,
  // it comes to the one that shows (the Inbox's page hides the panes, #3523).
  doc.documentElement?.addEventListener("keydown", (e) => {
    if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey || e.defaultPrevented) return;
    const t = e.target;
    if (t?.isContentEditable || ["input", "textarea", "select"].includes(t?.localName)) return;
    if (doc.querySelector("dialog[open]")) return;
    const field = doc.getElementById(`${prefix}-input`);
    if (!field || !paneFindShows(field)) return;
    e.preventDefault();
    field.focus();
    field.select?.();
  });
  // A link opened in this tab, or the address edited, sets the query.
  win.addEventListener("hashchange", () => {
    const given = paneFindFromHash(win.location.hash, pane);
    if (given === null || given === query) return;
    paneFindSave(storage, key, given);
    show(given);
  });
  // A section drawing its list again finds again, so its new cards follow the query.
  if (typeof win.MutationObserver === "function") {
    const watch = new win.MutationObserver(() => find());
    for (const s of sections) {
      for (const id of s.lists) {
        const list = doc.getElementById(id);
        if (list) watch.observe(list, { childList: true });
      }
    }
  }
  find();
  drawChips();
  return {
    get query() {
      return query;
    },
    set: (next) => change(next),
    refresh: find,
  };
}

/** Whether `node` shows: neither it nor an element it is in is hidden. */
function paneFindShows(node) {
  for (let n = node; n; n = n.parentElement ?? n.parentNode) {
    if (n.hidden === true) return false;
  }
  return true;
}

/** The page's find bar, once the page has loaded. */
let paneFindOnPage = null;

/** What the page's find bar finds now: "" before it loads, or on a page without one. */
function paneFindQuery() {
  return paneFindOnPage?.query ?? "";
}

/** Clears the page's find bar, as Escape does. */
function paneFindClear() {
  if (paneFindOnPage?.query) paneFindOnPage.set("");
}

/** Finds again with the page's find bar, while it finds something: a draw that kept a list's
 * own children (its groups) but changed the cards inside them, which its watch doesn't see. */
function paneFindRefresh() {
  if (paneFindOnPage?.query) paneFindOnPage.refresh();
}

/** The Inbox's page's find bar (#inbox-find, #3523), once the page has loaded. */
let inboxFindOnPage = null;

/** What the Inbox's find bar finds now: "" before it loads, or on a page without one. */
function inboxFindQuery() {
  return inboxFindOnPage?.query ?? "";
}

/** Finds again with the Inbox's find bar, while it finds something (as paneFindRefresh). */
function inboxFindRefresh() {
  if (inboxFindOnPage?.query) inboxFindOnPage.refresh();
}

/** Clears the Inbox's find bar, as Escape does. */
function inboxFindClear() {
  if (inboxFindOnPage?.query) inboxFindOnPage.set("");
}

if (typeof document === "object" && typeof window === "object" && document.addEventListener) {
  document.addEventListener("DOMContentLoaded", () => {
    // Tasks groups its cards by what the find matches too: they are drawn again as it changes.
    // (Tasks is first drawn once the agent's state comes, after this.) The sections the server
    // searches (ui/pane-pages.js) ask it again once the typing settles.
    paneFindOnPage = paneFind({
      onChange: () => {
        if (typeof renderTasks === "function") renderTasks();
        if (typeof panePagesFindChanged === "function") panePagesFindChanged();
      },
    });
    // The Inbox pages the rows its find keeps, and a find that hides a checked request unchecks
    // it (#2893).
    inboxFindOnPage = paneFind({
      prefix: "inbox-find", sections: INBOX_FIND_SECTIONS, pane: "inbox", keyOf: inboxFindKey,
      place: "the Inbox",
      onChange: () => {
        if (typeof renderInbox === "function") renderInbox();
      },
    });
  }, { once: true });
}
