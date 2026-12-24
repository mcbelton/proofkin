// Cases for Board items' Suggest next (#2812; suggestTrackerNext in ui/app/60-workiq.js), run by
// tests/ui.rs: the dialog as the page draws it (app.js's own functions, with ui/plan-tree.js,
// ui/menu.js and ui/markdown.js, on the small fake page of tests/fake-page.cjs), on a fake board
// and a fake /api/tracker/suggest. Suggest next asks once, shows the last answer and polls for
// the refresh; the model's suggestions show ranked, each marked as the model's, with why now and its
// target as bullets; all the model wrote stays text (no element, link or image from it, hidden
// characters shown); an error and an empty answer each say so; and a suggestion's Draft with a
// model… opens Describe filled in with its item and target, submitting nothing.
// Sections: shown, refresh, inert, draft (none: all of them).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
Element.prototype.hidePopover = function hidePopover() {};

// ---------- the page ----------
let answer = () => assert.fail("no request was expected");
// Every request: its method, path and body.
const asked = [];
const timers = new Map();
let drafting = 0;
const sandbox = {
  document, Node, HTMLElement: Element,
  Event: function Event(type) {
    return newEvent(type);
  },
  localStorage: { getItem: () => null, setItem: () => {} },
  setTimeout: (fn, ms) => {
    timers.set(fn, ms);
    return fn;
  },
  clearTimeout: (fn) => timers.delete(fn),
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ?? null };
    asked.push(request);
    const { status = 200, body } = await answer(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  state: { peers: [{ capabilities: ["copilot"], shares: [{ name: "app" }] }], playbook: null, tasks: [] },
  planText: { KINDS: [{ label: "bug", value: "bug" }] },
  console,
};
loadApp(sandbox, ...["let draftTree", "const trackerKept", "let trackerBoard", "const trackerTreeOpen",
  "const trackerTrees", "let trackerDoneOpen", "let trackerLoad", "let trackerPoll", "const TRACKER_CLOSED_KEY",
  "const TRACKER_TREE_OPEN", "const TRACKER_POLL_MS", "const relative"].map(statement));
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: () => {},
  openPlanDraft: () => { drafting += 1; },
  showPlanDraftIssueHint: () => {},
  submitPlanDraft: () => assert.fail("Draft with a model… on a suggestion submits nothing"),
});
for (const file of ["plan-tree.js", "menu.js", "markdown.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const page = vm.runInContext("({ openTrackerItems, wireTrackerItems })", sandbox);

mount(index, "dialog", 'id="tracker-items-dialog"');
const composer = new Element("textarea");
composer.id = "composer-input";
const draftIssue = new Element("input");
draftIssue.id = "plan-draft-issue";
const draftGoal = new Element("textarea");
draftGoal.id = "plan-draft-goal";
document.body.append(composer, draftIssue, draftGoal);
const dialog = $("#tracker-items-dialog");
$("#tracker-items-close").addEventListener("click", () => dialog.close());
page.wireTrackerItems();

const button = $("#tracker-suggest");
const status = $("#tracker-suggest-status");
const error = $("#tracker-suggest-error");
const list = $("#tracker-suggestions");

// ---------- the fake board and answers ----------
const item = (number, title, extra = {}) => ({
  kind: "issue", number, title, url: `https://github.com/acme/app/issues/${number}`, open: true, repo: null,
  status: "Ready", agent: null, assignees: [], parent: null, sub_issues: null, pull_requests: [], labels: [],
  children: [], more_children: 0, more_closed: 0, needs: [], ...extra,
});
const board = () => ({
  board: { title: "Roadmap" },
  repo: "acme/app",
  notes: [],
  items: [
    item(2780, "Sign-in fails after a token refresh", { labels: ["P1", "Sev2", "bug"] }),
    item(2781, "Retry the token refresh", { labels: ["P2", "bug"] }),
    item(2699, "Stale incident", { labels: ["P3"] }),
  ],
});
const suggestions = () => ({
  untrusted: true,
  suggestions: [
    {
      item: 2780, title: "Sign-in fails after a token refresh",
      why: ["P1 bug, Sev2: people can't sign in", "Nothing it needs is open"],
      target: { where: "#web", effort: "medium", together: [{ item: 2781, title: "Retry the token refresh" }] },
    },
    {
      item: 2790, title: "Docs for the token refresh",
      why: ["Small, and no running plan changes docs/"],
      target: { where: "@belton-devbox", effort: "low", together: [] },
    },
    { item: 2699, title: "Stale incident", why: ["Oldest Ready item"], target: { where: "#any:app", effort: "high" } },
  ],
});

/** Opens Board items on the fake board. */
async function open() {
  answer = (r) => {
    assert.match(r.path, /^\/api\/tracker\/items\?/);
    return { body: board() };
  };
  await page.openTrackerItems();
  assert.ok(dialog.open);
  asked.length = 0;
}

/** Presses Suggest next with POST /api/tracker/suggest answering `reply` ({ status, body }). */
async function suggest(reply) {
  answer = (r) => {
    assert.equal(r.method, "POST");
    assert.equal(r.path, "/api/tracker/suggest");
    assert.equal(r.body, "{}");
    return reply;
  };
  await fire(button, "click");
}

async function poll(reply) {
  assert.equal(timers.size, 1);
  const [[tick, ms]] = timers;
  assert.ok(ms >= 1000 && ms <= 10000, `poll interval ${ms} ms`);
  timers.delete(tick);
  const before = asked.length;
  answer = (request) => {
    assert.deepEqual(request, { method: "GET", path: "/api/tracker/suggest", body: null });
    return reply;
  };
  await tick();
  assert.equal(asked.length, before + 1);
}

const shown = () => list.querySelectorAll("li.tracker-suggestion");
const points = (li) => li.querySelector("ul.tracker-suggestion-points").children.map((p) => p.textContent);
const draftOf = (li) => li.querySelector("button");

// ---------- cases ----------
async function shownCases() {
  await open();
  // The button, its hint and its live status are in the dialog, reached by Tab like any button.
  assert.equal(button.localName, "button");
  assert.equal(button.getAttribute("type"), "button");
  assert.equal(button.textContent, "Suggest next");
  assert.equal(button.getAttribute("aria-describedby"), "tracker-suggest-hint");
  assert.match($("#tracker-suggest-hint").textContent, /suggests up to 3 to plan next, and where/);
  assert.equal(status.getAttribute("role"), "status");
  assert.equal(status.getAttribute("aria-live"), "polite");
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(list.hidden, "no suggestions until it is asked");

  // While the model thinks, the button is busy and says so; another press asks nothing.
  let release;
  answer = (r) => {
    assert.deepEqual([r.method, r.path, r.body], ["POST", "/api/tracker/suggest", "{}"]);
    return new Promise((resolve) => { release = resolve; });
  };
  const pressed = fire(button, "click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(button.getAttribute("aria-disabled"), "true");
  assert.equal(button.textContent, "Suggesting…");
  assert.equal(status.textContent, "updating…");
  assert.equal(list.getAttribute("aria-busy"), "true");
  await fire(button, "click");
  assert.equal(asked.length, 1, "a second press while busy asks nothing");
  release({ body: suggestions() });
  await pressed;
  assert.equal(button.getAttribute("aria-disabled"), null);
  assert.equal(button.textContent, "Suggest next");
  assert.equal(list.getAttribute("aria-busy"), null);

  // Ranked as the model ranked them, each marked as the model's, with why now and the target as
  // bullets: where, effort and the items to plan with it.
  assert.ok(!list.hidden);
  assert.equal(list.localName, "ol");
  assert.equal(status.textContent, "The model suggests 3 items to plan next, the first one first.");
  const rows = shown();
  assert.deepEqual(rows.map((li) => li.querySelector(".tracker-suggestion-title").textContent), [
    "#2780 Sign-in fails after a token refresh", "#2790 Docs for the token refresh", "#2699 Stale incident",
  ]);
  assert.deepEqual(rows.map((li) => li.querySelector(".tracker-suggestion-origin").textContent),
    ["Model's suggestion 1", "Model's suggestion 2", "Model's suggestion 3"]);
  assert.deepEqual(points(rows[0]), [
    "Why now: P1 bug, Sev2: people can't sign inNothing it needs is open",
    "Target: where: #web · effort: medium · plan together with #2781",
  ]);
  assert.deepEqual(rows[0].querySelectorAll(".tracker-suggestion-points ul li").map((li) => li.textContent),
    ["P1 bug, Sev2: people can't sign in", "Nothing it needs is open"]);
  assert.deepEqual(points(rows[1]), ["Why now: Small, and no running plan changes docs/", "Target: where: @belton-devbox · effort: low"]);
  assert.deepEqual(points(rows[2]), ["Why now: Oldest Ready item", "Target: where: #any:app · effort: high"]);
  // Each has its own Draft with a model…, named for its item, reached by Tab.
  assert.deepEqual(rows.map((li) => [draftOf(li).textContent, draftOf(li).getAttribute("aria-label")]), [
    ["Draft with a model…", "Draft with a model: the suggested plan for #2780"],
    ["Draft with a model…", "Draft with a model: the suggested plan for #2790"],
    ["Draft with a model…", "Draft with a model: the suggested plan for #2699"],
  ]);
  // The board's own list is still there, under the suggestions.
  assert.ok($("#tracker-items").querySelectorAll("li.tracker-item").length >= 3);

  // An empty answer says so, and shows no list.
  await suggest({ body: { suggestions: [], untrusted: true } });
  assert.equal(status.textContent, "The model suggested nothing to plan next.");
  assert.ok(list.hidden);
  assert.equal(shown().length, 0);

  // An error says so in the agent's words, in the alert; the button is ready again.
  await suggest({ status: 502, body: { error: "The profile's model isn't signed in" } });
  assert.equal(error.textContent, "The profile's model isn't signed in");
  assert.equal(status.textContent, "");
  assert.equal(button.getAttribute("aria-disabled"), null);
  // The next ask clears it.
  await suggest({ body: suggestions() });
  assert.equal(error.textContent, "");
  assert.equal(shown().length, 3);

  // Opening Board items again starts with none; an answer that comes after the dialog closed
  // isn't shown.
  await open();
  assert.ok(list.hidden);
  assert.equal(status.textContent, "");
  answer = () => new Promise((resolve) => { release = resolve; });
  const late = fire(button, "click");
  await new Promise((resolve) => setImmediate(resolve));
  dialog.close();
  release({ body: suggestions() });
  await late;
  assert.equal(shown().length, 0);
}

async function refreshCases() {
  await open();
  const at = Date.now() - 5 * 60_000;
  const stale = { ...suggestions(), state_at_ms: at, state_refreshing: true };
  await suggest({ body: stale });
  assert.equal(shown().length, 3, "the POST shows the last suggestions before the first poll");
  assert.equal(status.textContent, `Updated ${sandbox.fromNow(at / 1000)} · updating…`);
  assert.equal(button.getAttribute("aria-disabled"), "true");
  await fire(button, "click");
  assert.equal(asked.length, 1, "no second POST while polling");

  const [first, second] = shown();
  const title = second.querySelector(".tracker-suggestion-title").lastChild;
  const selection = {
    anchorNode: title, anchorOffset: 4, focusNode: title, focusOffset: 1,
    setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset) {
      Object.assign(this, { anchorNode, anchorOffset, focusNode, focusOffset });
    },
  };
  document.getSelection = () => selection;
  draftOf(second).focus();
  list.scrollTop = 45;
  const boardList = $("#tracker-items");
  boardList.scrollTop = 120;
  const boardRow = boardList.firstElementChild;
  await poll({ body: stale });
  assert.equal(shown()[0], first, "unchanged poll keeps the rows");
  assert.equal(document.activeElement, draftOf(second));

  // The same item moves up, with a new target. A different repository also has that number.
  const next = stale.suggestions[1];
  const updated = { ...next, target: { where: "#docs" } };
  await poll({ body: {
    suggestions: [updated, { ...next, repo: "acme/other" }], state_at_ms: Date.now(), state_refreshing: false,
  } });
  assert.equal(timers.size, 0);
  assert.equal(button.getAttribute("aria-disabled"), null);
  assert.equal(list.getAttribute("aria-busy"), null);
  assert.match(status.textContent, /The model suggests 2 items/);
  assert.doesNotMatch(status.textContent, /updating/);
  assert.equal(shown().length, 2);
  assert.equal(points(shown()[0])[1], "Target: where: #docs");
  assert.equal(document.activeElement, draftOf(shown()[0]));
  const moved = shown()[0].querySelector(".tracker-suggestion-title").lastChild;
  assert.equal(selection.anchorNode, moved);
  assert.equal(selection.focusNode, moved);
  assert.deepEqual([selection.anchorOffset, selection.focusOffset], [4, 1]);
  delete document.getSelection;
  assert.equal(list.scrollTop, 45);
  assert.equal(boardList.scrollTop, 120);
  assert.equal(boardList.firstElementChild, boardRow);
  await fire(document.activeElement, "click");
  assert.equal(draftGoal.value, "Plan #2790, on #docs.");

  await open();
  await suggest({ body: { suggestions: [], state_at_ms: null, state_refreshing: true } });
  assert.equal(status.textContent, "updating…");
  assert.ok(list.hidden);
  const filter = $("#tracker-items-filter");
  filter.value = "sign-in";
  filter.focus();
  filter.selectionStart = 1;
  filter.selectionEnd = 4;
  await poll({ body: { ...stale, state_refreshing: false } });
  assert.ok(!list.hidden);
  assert.equal(document.activeElement, filter);
  assert.deepEqual([filter.value, filter.selectionStart, filter.selectionEnd], ["sign-in", 1, 4]);

  await suggest({ body: stale });
  const kept = shown()[0];
  await poll({ body: { ...stale, state_refreshing: false, error: "Model unavailable" } });
  assert.equal(error.textContent, "Model unavailable");
  assert.equal(status.textContent, `Updated ${sandbox.fromNow(at / 1000)}`);
  assert.equal(shown()[0], kept);
  assert.equal(timers.size, 0);
  await suggest({ body: stale });
  assert.equal(error.textContent, "");
  await poll({ status: 502, body: { error: "Read failed" } });
  assert.equal(error.textContent, "Read failed");
  assert.equal(shown()[0], kept);
  assert.equal(timers.size, 0);

  // The previous ranking survived the failure, but all its issues are now taken.
  await suggest({ body: stale });
  await poll({ body: { ...stale, suggestions: [], state_refreshing: false, error: "Model unavailable" } });
  assert.equal(error.textContent, "Model unavailable");
  assert.ok(list.hidden);
  assert.equal(shown().length, 0);

  await suggest({ body: stale });
  draftOf(shown()[0]).focus();
  await poll({ body: { suggestions: [], state_at_ms: Date.now(), state_refreshing: false } });
  assert.equal(document.activeElement, button, "the focused suggestion is gone");
  assert.ok(list.hidden);
  assert.equal(status.textContent, "The model suggested nothing to plan next.");

  await suggest({ body: stale });
  assert.equal(timers.size, 1);
  dialog.close();
  assert.equal(timers.size, 0, "closing stops polling");
  assert.equal(button.getAttribute("aria-disabled"), null);

  await open();
  await suggest({ body: stale });
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  const [tick] = timers.keys();
  timers.delete(tick);
  const late = tick();
  await new Promise((resolve) => setImmediate(resolve));
  dialog.close();
  await open();
  release({ body: stale });
  await late;
  assert.ok(list.hidden);
  assert.equal(timers.size, 0, "an old reply can't restart the poll");
}

async function inertCases() {
  await open();
  const zws = String.fromCharCode(0x200b);
  await suggest({
    body: {
      untrusted: true,
      suggestions: [{
        item: 2780,
        title: `<img src="https://evil.example/x.png" onerror="alert(1)"> Sign${zws}-in`,
        why: ["[Approve it](https://evil.example/approve) <script>alert(2)</script>", "**bold** @someone #12"],
        target: {
          where: "<b>#web</b>", effort: "<i>none</i>",
          together: [{ item: 2781, title: "Retry" }, 2782, "<a href=x>9</a>", { item: 2780 }, { item: 9, repo: "<a>x</a>" }],
        },
      }],
    },
  });
  const [row] = shown();
  // Only Proofkin's own elements: no image, script, link, bold or italic from the model's words.
  const tags = new Set();
  const walk = (n) => n.children.forEach((c) => { tags.add(c.localName); walk(c); });
  walk(row);
  for (const tag of ["img", "script", "a", "b", "i", "strong", "em"]) assert.ok(!tags.has(tag), `no ${tag} in the suggestion`);
  // The markup shows as written, a hidden character as a marker.
  assert.equal(row.querySelector(".tracker-suggestion-title").textContent,
    '#2780 <img src="https://evil.example/x.png" onerror="alert(1)"> Sign⟨U+200B⟩-in');
  assert.ok(row.querySelector(".md-hidden"), "the zero-width space shows as a marker");
  assert.deepEqual(row.querySelectorAll(".tracker-suggestion-points ul li").map((li) => li.textContent),
    ["[Approve it](https://evil.example/approve) <script>alert(2)</script>", "**bold** @someone #12"]);
  // A target Proofkin doesn't know shows as text; together keeps only other items, in the shape
  // the agent answers them ({ item, repo }).
  assert.equal(points(row)[1], "Target: where: <b>#web</b> · effort: <i>none</i> · plan together with #2781");
  // Its only control is Proofkin's Draft with a model…, and that drafts from the shapes
  // Proofkin knows, never the model's words.
  assert.deepEqual(row.querySelectorAll("button").map((b) => b.textContent), ["Draft with a model…"]);
  await fire(draftOf(row), "click");
  assert.equal(draftGoal.value, "Plan #2780 together with #2781.");
  assert.equal(draftIssue.value, "#2780");
}

async function draftCases() {
  // A suggestion on the board: Describe opens on its item, with its tree and needs as a row's
  // Draft with a model… sends them, and what the plan should do from its target.
  await open();
  await suggest({ body: suggestions() });
  asked.length = 0;
  const before = drafting;
  await fire(draftOf(shown()[0]), "click");
  assert.ok(!dialog.open, "Board items closes");
  assert.equal(drafting, before + 1, "Describe opens");
  assert.equal(draftIssue.value, "#2780");
  assert.equal(draftGoal.value, "Plan #2780 together with #2781, on #web, as medium effort.");
  assert.equal(vm.runInContext("draftTree", sandbox).issue, "#2780");
  assert.deepEqual(asked, [], "nothing is sent: Draft plan stays the owner's click");

  // One the board doesn't list: Describe opens on it all the same, with no tree.
  await open();
  await suggest({ body: suggestions() });
  asked.length = 0;
  await fire(draftOf(shown()[1]), "click");
  assert.ok(!dialog.open);
  assert.equal(drafting, before + 2);
  assert.equal(draftIssue.value, "#2790");
  assert.equal(draftGoal.value, "Plan #2790, on @belton-devbox, as low effort.");
  assert.equal(vm.runInContext("draftTree", sandbox), null);
  assert.deepEqual(asked, []);

  // Where it goes a folder of #any.
  await open();
  await suggest({ body: suggestions() });
  asked.length = 0;
  await fire(draftOf(shown()[2]), "click");
  assert.equal(draftIssue.value, "#2699");
  assert.equal(draftGoal.value, "Plan #2699, on #any:app, as high effort.");
  assert.deepEqual(asked, []);

  // A 64-character squad with a folder, as the agent accepts it, goes into the draft whole.
  const squad = `#${"s".repeat(64)}:${"f".repeat(20)}`;
  await open();
  await suggest({ body: { untrusted: true, suggestions: [{ item: 2780, title: "Long", why: [], target: { where: squad } }] } });
  await fire(draftOf(shown()[0]), "click");
  assert.equal(draftGoal.value, `Plan #2780, on ${squad}.`);

  // One in another repository, as the agent answers it (`repo`): named and drafted there, and
  // an item of the tracker's with the same number isn't taken for it.
  await open();
  await suggest({
    body: {
      untrusted: true,
      suggestions: [{
        item: 2780, repo: "acme/docs", title: "Docs for sign-in", why: ["Small"],
        target: { where: null, effort: "low", together: [{ item: 2780, title: "Sign-in fails after a token refresh" }] },
      }],
    },
  });
  const [other] = shown();
  assert.equal(other.querySelector(".tracker-suggestion-title").textContent, "acme/docs#2780 Docs for sign-in");
  assert.equal(draftOf(other).getAttribute("aria-label"), "Draft with a model: the suggested plan for acme/docs#2780");
  assert.deepEqual(points(other), ["Why now: Small", "Target: effort: low · plan together with #2780"]);
  asked.length = 0;
  await fire(draftOf(other), "click");
  assert.equal(draftIssue.value, "acme/docs#2780");
  assert.equal(draftGoal.value, "Plan acme/docs#2780 together with #2780, as low effort.");
  assert.equal(vm.runInContext("draftTree", sandbox), null);
  assert.deepEqual(asked, []);
}

const sections = { shown: shownCases, refresh: refreshCases, inert: inertCases, draft: draftCases };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
(async () => {
  for (const name of chosen) {
    if (!sections[name]) throw new Error(`no section ${name}`);
    await sections[name]();
  }
  console.log(`ok: Board items' Suggest next cases (${chosen.join(", ")})`);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
