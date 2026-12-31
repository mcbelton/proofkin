// Proofkin web UI: the Tasks pane's sections the server searches and pages (#2499), Evidence
// runs and the Audit log. Each holds the newest page of what matches, and its Load older
// button pages back to the first, as far as GET /api/runs and GET /api/audit go. Its toolbar
// (ui/pane-filter.js, `server: true`) and the pane's find bar (ui/pane-find.js) are asked of
// the server, not matched in the page: the chips that are on and what the find asks become
// the request's parameters (q, verdict, schedule and plan; kind, by and from; since), and the list is
// asked for again as they change, once the typing settles. A live update asks again for as
// many as the list holds, so it keeps what Load older loaded. The section's count says how
// many it holds of how many match ("20 of 57"), where the server says. What the find asks
// that a section can't have (an evidence run has no peer:) matches nothing, as it did when
// the page matched it, and no request goes out. As the page's other helpers are, the query
// and the request are pure functions, tested in node (tests/pane_pages.test.cjs).
"use strict";

/** How long the find's typing must settle before these sections ask the server again. */
const PANE_PAGES_FIND_MS = 300;

/** What the find's is: asks of an evidence run, as GET /api/runs' verdicts: done is every
 * claim proven or its pull request's checks passed, failed a claim not proven, skipped no
 * claims. */
const PANE_PAGES_RUN_IS = { done: ["pass", "pr"], passed: ["pass"], failed: ["fail"], skipped: ["none"] };

/** The find's qualifiers the Audit log's search reads as words of its entries. */
const PANE_PAGES_AUDIT_WORDS = ["peer", "repo", "model", "plan", "pr", "issue"];

/** The words and numbers of the find `parsed` (paneFindParse's), as the server's q. */
function panePagesWords(parsed) {
  return [...parsed.words, ...parsed.numbers.map(String)];
}

/** The qualifiers of `parsed` (in its order) that aren't in `known`, as the find has them. */
function panePagesOthers(parsed, known) {
  return Object.keys(parsed.quals).filter((kind) => !known.includes(kind)).map((kind) => `${kind}:`);
}

/** What GET /api/runs is asked for the find `parsed` and the toolbar's chips `on`:
 * { params, none }, `none` why no run can match (then nothing is asked), else null. */
function panePagesRunsAsk(parsed, on) {
  const params = {};
  const none = (why) => ({ params, none: why });
  const others = panePagesOthers(parsed, ["is", "plan"]);
  if (others.length) return none(`An evidence run has no ${others.join(" or ")}, so none matches the find.`);
  const plans = [...new Set(parsed.quals.plan ?? [])];
  if (plans.length > 1) return none("Evidence runs are found by one plan: at a time.");
  if (plans.length) params.plan = String(plans[0]);
  let verdicts = on.verdict ?? [];
  if (parsed.quals.is) {
    const asked = [...new Set(parsed.quals.is.flatMap((v) => PANE_PAGES_RUN_IS[v] ?? []))];
    if (!asked.length) return none("An evidence run is only is:done, is:passed, is:failed or is:skipped.");
    verdicts = verdicts.length ? verdicts.filter((v) => asked.includes(v)) : asked;
    if (!verdicts.length) return none("No evidence run is both what the find's is: and the filters ask.");
  }
  if (verdicts.length) params.verdict = verdicts.join(",");
  if (on.schedule?.length) params.schedule = on.schedule.join(",");
  const words = panePagesWords(parsed);
  if (words.length) params.q = words.join(" ");
  if (parsed.since !== null) params.since = String(Math.floor(parsed.since));
  return { params, none: null };
}

/** What GET /api/audit is asked for the find `parsed` and the toolbar's chips `on` (kind, by,
 * from): { params, none }, as panePagesRunsAsk. The find's peer:, repo:, model:, plan:, pr: and
 * issue: are words the server looks for in an entry, one of each kind. */
function panePagesAuditAsk(parsed, on) {
  const params = {};
  for (const [param, values] of Object.entries(on)) if (values.length) params[param] = values.join(",");
  const none = (why) => ({ params, none: why });
  const others = panePagesOthers(parsed, PANE_PAGES_AUDIT_WORDS);
  if (others.length) return none(`The audit log has no ${others.join(" or ")}, so nothing in it matches the find.`);
  const words = panePagesWords(parsed);
  for (const kind of PANE_PAGES_AUDIT_WORDS) {
    const values = [...new Set(parsed.quals[kind] ?? [])];
    if (values.length > 1) return none(`The audit log is found by one ${kind}: at a time.`);
    if (values.length) words.push(String(values[0]));
  }
  if (words.length) params.q = words.join(" ");
  if (parsed.since !== null) params.since = String(Math.floor(parsed.since));
  return { params, none: null };
}

/** The request for `limit` of what `path` holds that `params` ask, older than `before` (a
 * page's `next`; null for the newest). */
function panePagesUrl(path, params, limit, before = null) {
  const query = new URLSearchParams(params);
  query.set("limit", String(limit));
  if (before !== null && before !== undefined) query.set(path === "/api/runs" ? "cursor" : "before", String(before));
  return `${path}?${query}`;
}

/** How many a live update asks for: as many as the list holds (`held`), a page at least, and
 * at most what the server gives at once. */
function panePagesLimit(held, page, most) {
  return Math.min(Math.max(held, page), most);
}

/** What the status line says once Load older loaded `added` more of `spec`'s, the list then
 * holding `held` of `total` (null: the server doesn't say), `more` whether older ones remain. */
function panePagesOlderStatus(spec, added, held, total, more) {
  const what = `${added} older ${added === 1 ? spec.one : spec.many} loaded`;
  if (!more) return `${what}: all ${held} shown, back to the first.`;
  return total !== null ? `${what}: ${held} of ${total} shown.` : `${what}: ${held} shown.`;
}

/** The sections, each with its toolbar, its request and how it draws what comes back. */
const PANE_PAGES_SPECS = {
  runs: {
    id: "runs", path: "/api/runs", page: 20, most: 200, one: "evidence run", many: "evidence runs",
    filter: {
      id: "runs", pane: "tasks", prefix: "runs-", label: "Evidence runs", server: true,
      groups: [
        { param: "verdict", label: "Show only" },
        {
          param: "schedule", label: "Schedule", any: "*",
          values: (items) => [
            { value: "*", label: "Started by a schedule" },
            ...[...new Set(items.map((r) => r.schedule).filter(Boolean))].sort().map((value) => ({ value })),
          ],
        },
      ],
      chips: [
        { param: "verdict", value: "pass", label: "Pass", title: "Runs whose every claim is proven" },
        { param: "verdict", value: "fail", label: "Fail", title: "Runs with a claim not proven" },
        { param: "verdict", value: "none", label: "No claims", title: "Runs with no claims" },
        { param: "verdict", value: "pr", label: "PR checks passed", title: "Runs whose pull request's checks passed" },
      ],
    },
    ask: (parsed, on) => panePagesRunsAsk(parsed, on),
    read: (res) => ({
      items: res.runs ?? [], next: res.next ?? null, total: res.total ?? null,
      offered: res.schedule_names?.map((schedule) => ({ schedule })),
    }),
    card: (r) => runCard(r),
    empty: () => el("li", { class: "empty" }, "No runs yet. Run a ", el("strong", { text: "Plan" }),
      " with claim: lines and verify= checks to collect evidence."),
    noMatch: "No evidence run matches the find and filters.",
  },
  audit: {
    id: "audit", path: "/api/audit", page: 50, most: 1000, one: "entry", many: "entries",
    filter: {
      id: "audit", pane: "tasks", prefix: "audit-", label: "the Audit log", server: true,
      groups: [
        { param: "by", label: "Done by" },
        { param: "from", label: "From", more: true },
        { param: "kind", label: "Kind", more: true },
      ],
      chips: [
        ["by", "you", "You"], ["by", "lead", "A lead session"], ["by", "boss", "This agent on its own"],
        ["by", "peer", "A peer"], ["by", "token", "A token"],
        ["from", "web_ui", "The web UI"], ["from", "cli", "The command line"], ["from", "lead", "A lead's tools"],
        ["from", "schedule", "Its timed work"], ["from", "api", "The API"], ["from", "idea", "An Idea"],
        ["kind", "task", "Peers' tasks"], ["kind", "merge", "Automatic merges"], ["kind", "merge_hold", "Merge holds"],
        ["kind", "pause", "Agent pauses"], ["kind", "control", "Online and offline"],
        ["kind", "limits", "Limits"], ["kind", "stand_in", "Stand-in decisions"],
        ["kind", "peer_review", "Reviews for peers"], ["kind", "peer_approval", "Approvals for peers"],
        ["kind", "peer_account", "Peers' accounts"], ["kind", "peer_name", "Peers' names"],
        ["kind", "knowledge_share", "Knowledge shared"], ["kind", "conversation", "Chat conversations"],
        ["kind", "chat_memory", "Chat memory"], ["kind", "chat_action", "Chat actions"],
        ["kind", "chat_tool_action", "Chat tool actions"], ["kind", "plan_priority", "Plan priorities"],
        ["kind", "plan_wait", "Plan waits"], ["kind", "plan_pause", "Plan pauses"],
        ["kind", "fix_main", "Fix main first"], ["kind", "owner_merge", "Merges as owner"],
        ["kind", "inbox_call", "Inbox looks"],
        ["kind", "inbox_run", "Inbox handler runs"], ["kind", "inbox_act", "Inbox changes"],
        ["kind", "inbox_delete", "Inbox deletes"],
        ["kind", "inbox_done", "Inbox requests marked done"],
        ["kind", "branch_removed", "Task branches removed"],
        ["kind", "worker_edit", "Digital worker changes"],
      ].map(([param, value, label]) => ({ param, value, label })),
    },
    ask: (parsed, on) => panePagesAuditAsk(parsed, on),
    read: (res) => ({ items: res.entries ?? [], next: res.next ?? null, total: null, enabled: res.enabled }),
    // The log is off: its section isn't shown.
    answered: (got, doc) => {
      const panel = doc.getElementById("audit-panel");
      if (panel) panel.hidden = !got.enabled;
    },
    card: (e) => auditItem(e),
    empty: () => el("li", { class: "empty", text: "No peer has run a task on this agent yet." }),
    noMatch: "Nothing in the audit log matches the find and filters.",
  },
};

/** Section `spec`'s list, its toolbar and its Load older button, on the page's elements named
 * by its id (#runs-list, #runs-filter-host, #runs-count, #runs-error, #runs-more,
 * #runs-older, #runs-older-error, #runs-older-status): { bar, items, reload({ fresh }),
 * older() }. `options`: document, win (the window, or a stand-in in tests), storage and
 * profile (the toolbar's), fetch(path) (else api), query() (the find's, else the page's
 * paneFindQuery) and now(). reload asks for the newest page again, as many as the list holds
 * unless `fresh` (the find or a filter changed); a failed one says why in #<id>-error and
 * keeps the list, and throws when the section is hidden, where nobody would see it. */
function panePages(spec, options = {}) {
  const doc = options.document ?? document;
  const win = options.win ?? window;
  const fetchJson = options.fetch ?? ((path) => api(path));
  const query = options.query ?? (() => (typeof paneFindQuery === "function" ? paneFindQuery() : ""));
  const now = options.now ?? (() => Date.now());
  const part = (name) => doc.getElementById(`${spec.id}-${name}`);
  const list = part("list");
  const count = part("count");
  const error = part("error");
  const more = part("more");
  const older = part("older");
  const olderLabel = older?.textContent;
  const olderError = part("older-error");
  const status = part("older-status");
  const host = part("filter-host");

  let items = [];
  let offered = [];
  let next = null;
  let total = null;
  /** The newest request the list waits on: an answer to an older one is dropped. */
  let asked = 0;
  let loadingOlder = false;

  const bar = paneFilterBar(spec.filter, {
    win, storage: options.storage, profile: options.profile,
    onChange: () => pages.reload({ fresh: true }).catch(() => {}),
  });
  host?.replaceChildren(bar.node);
  if (host) host.hidden = false;

  function ask() {
    return spec.ask(paneFindParse(query(), now()), bar.state.on);
  }

  /** Draws the list from what it holds; `why` says why nothing can match, else null. */
  function draw(why) {
    options.onItems?.(items);
    if (total === null) list.removeAttribute("data-total");
    else list.setAttribute("data-total", String(total));
    const cards = bar.apply(items, { total, server: true, offered }).map((item) => spec.card(item));
    if (!cards.length) {
      const filtered = paneFilterActive(bar.state) || paneFindActive(paneFindParse(query(), now()));
      cards.push(why ? el("li", { class: "empty", text: why })
        : filtered ? el("li", { class: "empty", text: spec.noMatch }) : spec.empty());
    }
    list.replaceChildren(...cards);
    if (count) count.textContent = paneFilterServerCount(items.length, total);
    if (more) more.hidden = next === null;
    return cards;
  }

  function busy(on) {
    if (on) list.setAttribute("aria-busy", "true");
    else list.removeAttribute("aria-busy");
  }

  async function reload({ fresh = false, hold = null, lists = false } = {}) {
    const turn = ++asked;
    const want = ask();
    if (want.none) {
      busy(false);
      items = [];
      next = null;
      total = 0;
      error.textContent = "";
      draw(want.none);
      return lists ? loadRunLists({ hold }) : undefined;
    }
    busy(true);
    let res;
    try {
      const path = panePagesUrl(spec.path, want.params, panePagesLimit(fresh ? 0 : items.length, spec.page, spec.most));
      res = lists ? await loadRunLists({ hold, path: `${path}&lists=true` }) : await fetchJson(path);
    } catch (err) {
      if (turn !== asked) return;
      busy(false);
      if (hold?.()) return;
      error.textContent = err.message;
      if (list.closest("[hidden]")) throw err;
      return;
    }
    if (turn !== asked) return;
    busy(false);
    if (lists ? !res : hold?.()) return;
    error.textContent = "";
    const got = spec.read(res);
    spec.answered?.(got, doc);
    ({ items, next, total } = got);
    offered = got.offered ?? [];
    draw(null);
  }

  async function loadOlder() {
    if (next === null || loadingOlder) return;
    const want = ask();
    if (want.none) return;
    const turn = asked;
    // What the list holds now: a live update that answers while this page loads replaces it,
    // and this page, asked past its old end, would then leave a gap after the new one.
    const held = items;
    // Busy, it is aria-disabled, which keeps the focus (#2670); a list drawn again may still
    // drop it: it comes back once the page is in, unless the person moved it meanwhile.
    const hadFocus = doc.activeElement === older;
    const focusHere = () => hadFocus && [older, doc.body, null, undefined].includes(doc.activeElement);
    loadingOlder = true;
    older.setAttribute("aria-disabled", "true");
    older.textContent = "Loading…";
    olderError.textContent = "";
    busy(true);
    let res = null;
    try {
      res = await fetchJson(panePagesUrl(spec.path, want.params, spec.page, next));
    } catch (err) {
      // What it holds stays; the button can try again.
      if (turn === asked) olderError.textContent = err.message;
    } finally {
      loadingOlder = false;
      older.removeAttribute("aria-disabled");
      older.textContent = olderLabel;
      if (turn === asked) busy(false);
    }
    // A live update or a new find while it loaded drew the list again: this page is stale.
    if (!res || turn !== asked || items !== held) {
      if (focusHere()) older.focus();
      return;
    }
    const got = spec.read(res);
    const before = items.length;
    items = [...items, ...got.items];
    next = got.next;
    if (got.total !== null) total = got.total;
    const cards = draw(null);
    status.textContent = panePagesOlderStatus(spec, items.length - before, items.length, total, next !== null);
    if (!focusHere()) return;
    // The button keeps the focus while there is more; once it goes, the first card it loaded
    // takes it.
    const first = next === null ? cards[before] ?? cards.at(-1) : null;
    if (first) {
      first.setAttribute("tabindex", "-1");
      first.focus();
    } else older.focus();
  }

  older?.addEventListener("click", () => loadOlder());

  const pages = {
    bar,
    get items() {
      return items;
    },
    reload,
    older: loadOlder,
  };
  return pages;
}

/** The page's sections, by id, made as they are first loaded. */
const panePagesOnPage = {};
let panePagesFindTimer = null;

/** Section `id`'s controller on the page, or null on a page (or a test) without its list. */
function panePagesSection(id) {
  if (panePagesOnPage[id]) return panePagesOnPage[id];
  if (typeof document !== "object" || !document.getElementById(`${id}-list`)
    || !document.getElementById(`${id}-filter-host`)) return null;
  panePagesOnPage[id] = panePages(PANE_PAGES_SPECS[id], id === "runs" ? { onItems: keepRunRows } : {});
  return panePagesOnPage[id];
}

/** The find changed: each section asks the server again, once the typing settles. */
function panePagesFindChanged() {
  if (panePagesFindTimer !== null) clearTimeout(panePagesFindTimer);
  panePagesFindTimer = setTimeout(() => {
    panePagesFindTimer = null;
    for (const pages of Object.values(panePagesOnPage)) pages.reload({ fresh: true }).catch(() => {});
  }, PANE_PAGES_FIND_MS);
}
