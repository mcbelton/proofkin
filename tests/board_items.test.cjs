// Cases for Board items (openTrackerItems in ui/app.js, with ui/plan-tree.js and ui/menu.js),
// run by tests/ui.rs: the dialog as the page draws it (app.js's own $, el, api, externalLink
// and the Board items functions, on the small fake page of tests/fake-page.cjs) from a fake
// board that GET /api/tracker/items answers, and the plans in Tasks. Each item is one line
// (its toggle, title, progress, facts and actions) over its sub-issue tree as nested lists:
// its open sub-issues (and a closed one with an open one under it), unless Show closed
// sub-issues shows them all; a filter keeps the items and sub-issues that match; items with
// every sub-issue done go in a last group. Plan it and Draft with a model… stay on the item's
// own line, and each open sub-issue has its own Plan… menu; an issue is planned with its
// sub-issues only when they are one piece of work, and an issue a plan has says which.
// Loading: the list kept between opens shows at once with when it was read, a first load
// shows items as pages arrive, nothing blanks while it asks, the filter works on what is
// shown, a tree past its first level is read as it opens, and closed sub-issues are asked
// for only while the switch is on. Text flow (#2022): facts set apart with " · " and wrapping
// whole under the title, sub-issues in the order their needs set, each item listed once.
// Sections: shown, flow, subs, units, claims, pages, kept, blank, filter, trees, closed (none:
// all of them).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
// A menu item closes its menu (the Popover API) before it acts.
Element.prototype.hidePopover = function hidePopover() {};

// ---------- the page ----------
const toasts = [];
let answer = () => assert.fail("no request was expected");
// Every request's path, and the timers the page set (Board items asks again on one while more
// items are coming or a refresh runs), run by tick().
const asked = [];
const timers = new Map();
let timerId = 0;
let drafting = 0;
const stored = new Map();
const sandbox = {
  document, Node, HTMLElement: Element,
  Event: function Event(type) {
    return newEvent(type);
  },
  localStorage: {
    getItem: (k) => (stored.has(k) ? stored.get(k) : null),
    setItem: (k, v) => stored.set(k, String(v)),
  },
  setTimeout: (fn) => {
    timerId += 1;
    timers.set(timerId, fn);
    return timerId;
  },
  clearTimeout: (id) => timers.delete(id),
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    asked.push(p);
    const { status = 200, body } = await answer({ method: options.method ?? "GET", path: p, body: options.body });
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  state: { peers: [{ capabilities: ["copilot"], shares: [{ name: "data" }, { name: "app" }] }], playbook: "x", tasks: [] },
  planText: { KINDS: [{ label: "bug", value: "bug" }] },
  // Close… is a button that waits on its request (busyButton, limitedFetch).
  crypto: globalThis.crypto, AbortController,
  console,
};
loadApp(sandbox, ...["let draftTree", "const trackerKept", "let trackerBoard", "const trackerTreeOpen",
  "const trackerTrees", "let trackerDoneOpen", "let trackerLoad", "let trackerPoll", "const TRACKER_CLOSED_KEY",
  "const TRACKER_TREE_OPEN", "const TRACKER_POLL_MS", "const relative", "const dayWords"].map(statement));
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  openPlanDraft: () => { drafting += 1; },
  showPlanDraftIssueHint: () => {},
});
vm.runInContext(fs.readFileSync(path.join(ui, "plan-tree.js"), "utf8"), sandbox, { filename: "plan-tree.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "menu.js"), "utf8"), sandbox, { filename: "menu.js" });
// A plan's link shows its card in Tasks through taskGroupsReveal.
vm.runInContext(fs.readFileSync(path.join(ui, "task-groups.js"), "utf8"), sandbox, { filename: "task-groups.js" });
const page = vm.runInContext("({ openTrackerItems, wireTrackerItems })", sandbox);

mount(index, "dialog", 'id="tracker-items-dialog"');
const composer = new Element("textarea");
composer.id = "composer-input";
const draftIssue = new Element("input");
draftIssue.id = "plan-draft-issue";
// The rest of the page, behind the dialog.
const pageMain = new Element("main");
pageMain.id = "page-main";
pageMain.append("Tasks");
document.body.append(pageMain, composer, draftIssue);
const dialog = $("#tracker-items-dialog");
$("#tracker-items-close").addEventListener("click", () => dialog.close());
page.wireTrackerItems();

// ---------- the fake board: GET /api/tracker/items' shapes ----------
const url = (n) => `https://github.com/acme/app/issues/${n}`;
const sub = (number, title, extra = {}) => ({
  number, title, state: "open", status: null, url: url(number), repo: null, children: [], more_children: 0,
  more_closed: 0, ...extra,
});
const done = (number, title, extra = {}) => sub(number, title, { state: "closed", status: "Done", ...extra });
const need = (number, extra = {}) => ({ number, repo: null, source: "body", title: null, state: null, url: null, ...extra });
const item = (number, title, extra = {}) => ({
  kind: "issue", number, title, url: number ? url(number) : null, open: true, repo: null, status: "Todo", agent: null,
  assignees: [], parent: null, sub_issues: null, pull_requests: [], labels: [], children: [], more_children: 0,
  more_closed: 0, needs: [], ...extra,
});
const board = () => ({
  board: { title: "Roadmap" },
  repo: "acme/app",
  notes: [],
  items: [
    // Seven open sub-issues, three closed (one with an open one under it), and three not
    // read, two of them closed.
    item(830, "Ship the tracker", {
      status: "In progress", sub_issues: [5, 14], more_children: 3, more_closed: 2, labels: ["bug"],
      needs: [need(5, { repo: "acme/lib", source: "blocked_by", state: "open" }), need(12, { state: "closed" })],
      children: [
        sub(835, "Parser", { status: "In progress", children: [sub(836, "Parse needs", { status: "Todo" }),
          done(837, "Parse trees")] }),
        sub(838, "Run", { status: "Todo" }),
        sub(839, "Docs", { children: [sub(850, "Deep", { children: [sub(851, "Deeper", { more_children: 2 })] })] }),
        done(841, "Old work", { children: [sub(842, "Left over")] }),
        done(843, "Done thing", { children: [done(844, "Older")] }),
      ],
    }),
    item(835, "Parser", { status: "In progress", parent: 830, sub_issues: [1, 2],
      children: [sub(836, "Parse needs", { status: "Todo" }), done(837, "Parse trees")] }),
    item(838, "Run", { parent: 830, needs: [need(836, { source: "blocked_by", state: "open" }),
      need(834, { state: "closed" }), need(13, { state: "merged" })] }),
    item(839, "Docs", { parent: 830, needs: [need(838)] }),
    item(900, "Loop", { sub_issues: [0, 2], children: [sub(901, "One"), sub(902, "Two")] }),
    item(901, "One", { parent: 900, needs: [need(902)] }),
    item(902, "Two", { parent: 900, needs: [need(901)] }),
    item(12, "Fix the sign-in form", { kind: "pull_request", status: "In review" }),
    item(null, "An idea for draft-login-form", { kind: "draft", status: null }),
    item(840, "Gone", { open: false, status: "Done" }),
    item(860, "Finished epic", { sub_issues: [3, 3],
      children: [done(861, "First"), done(862, "Second"), done(863, "Third")] }),
  ],
});

const list = $("#tracker-items");
const filter = $("#tracker-items-filter");
const closedSwitch = $("#tracker-items-closed");
const row = (n) => list.querySelectorAll("li.tracker-item").find((r) => {
  const title = r.querySelector(".tracker-item-title").textContent;
  return title === n || title.startsWith(`${n} `);
});
const groups = () => list.querySelectorAll(".tracker-group h3").map((h) => h.textContent);
const treeOf = (n) => row(n).querySelector("ul.tracker-tree");
const toggleOf = (n) => row(n).querySelector("button.tracker-toggle");
/// A tree as lines: each issue indented by its level, "link | status · needs", and a group
/// of sub-issues that need one another as "[line | button]".
const outline = (ul, depth = 0) => ul.children.flatMap((li) => {
  const pad = "  ".repeat(depth);
  const nodeLine = li.querySelector(".tracker-node-line");
  const own = nodeLine && nodeLine.parentNode === li
    ? `${pad}${li.className === "tracker-unit" ? "[" : ""}${nodeLine.children[0].textContent} | ${nodeLine.children[1].textContent}${li.className === "tracker-unit" ? "]" : ""}`
    : `${pad}${li.textContent}`;
  const inner = li.children.find((c) => c.localName === "ul");
  return [own, ...(inner ? outline(inner, depth + 1) : [])];
});
/// The tree item of issue `ref` under `root` (not a line that says what isn't shown), and its
/// own line.
const nodeOf = (root, ref) => root.querySelectorAll("li.tracker-node")
  .find((li) => li.querySelector(".tracker-node-line")?.children[0].textContent.startsWith(`${ref} `));
const ownLine = (li) => li.children.find((c) => c.className === "tracker-node-line");
/// The menu that Plan… button `button` opens, and its items by their text.
const menuItem = (button, text) => {
  const menu = button.parentNode.querySelector("[role=menu]");
  assert.equal(menu.getAttribute("id"), button.getAttribute("aria-controls"));
  const found = menu.querySelectorAll("[role=menuitem]").find((b) => b.textContent.startsWith(text));
  assert.ok(found, `${button.getAttribute("aria-label")} offers ${text}`);
  return found;
};

async function open(make = board, tasks = []) {
  sandbox.state.tasks = tasks;
  answer = (r) => {
    if (r.path === "/api/plans/conventions") return conventionsAnswer(r);
    assert.match(r.path, /^\/api\/tracker\/items\?state=open&closed=(true|false)&depth=1$/);
    return { body: make() };
  };
  await page.openTrackerItems();
  assert.ok(dialog.open);
}

/// POST /api/plans/conventions as an agent whose folders keep no plan conventions answers
/// it: the plan Plan it sent, as it is.
function conventionsAnswer(r) {
  assert.equal(r.method, "POST");
  return { body: { text: JSON.parse(r.body).text, notes: [] } };
}

async function setFilter(text) {
  filter.value = text;
  await fire(filter, "input");
}

async function setClosed(on) {
  closedSwitch.checked = on;
  await fire(closedSwitch, "change");
}

async function treeCases() {
  await open();
  // One sentence with how many items are open; what Plan it does is in its tooltip. A
  // sub-issue whose parent is listed shows only in its tree (#2022), so #835, #838, #839,
  // #901 and #902 have no card.
  assert.equal($("#tracker-items-desc").textContent, "10 open items on Roadmap.");
  assert.deepEqual(groups(), ["In progress (1)", "Todo (1)", "In review (1)", "No status (1)", "All sub-issues done (1)"]);

  // The item's row: its toggle, then its number and title (whole, the same in its tooltip)
  // with its facts, set apart with " · ": how many sub-issues are closed with a bar, and its
  // open needs only; then Plan it and Draft with a model….
  const epic = row("#830");
  const top = epic.querySelector(".tracker-item-line");
  assert.deepEqual(top.children.map((c) => c.localName), ["button", "div", "span"]);
  const title = top.querySelector(".tracker-item-title");
  assert.equal(title.textContent, "#830 Ship the tracker");
  assert.equal(title.getAttribute("title"), "#830 Ship the tracker");
  assert.equal(top.querySelector(".tracker-item-done").textContent, "5 of 14 closed");
  const bar = top.querySelector("progress");
  assert.deepEqual([bar.getAttribute("max"), bar.getAttribute("value")], ["14", "5"]);
  assert.equal(top.querySelector(".tracker-item-facts").textContent, "5 of 14 closed · needs acme/lib#5", "a met need isn't listed");
  const actions = top.querySelectorAll(".tracker-item-actions button");
  assert.deepEqual(actions.map((b) => b.textContent), ["Plan it", "Draft with a model…"]);
  assert.match(actions[0].getAttribute("title"), /^A plan that works on it: a step per open sub-issue/);
  assert.equal(epic.querySelectorAll("p").length, 0);

  // Seven open sub-issues: the tree starts closed, and its toggle opens it.
  const tree = treeOf("#830");
  const toggle = toggleOf("#830");
  assert.equal(tree.getAttribute("aria-label"), "Sub-issues of #830");
  assert.ok(tree.hidden);
  assert.equal(toggle.getAttribute("type"), "button");
  assert.equal(toggle.getAttribute("aria-label"), "Sub-issues of #830");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(toggle.getAttribute("aria-controls"), tree.id);
  await fire(toggle, "click");
  assert.ok(!tree.hidden);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");

  // Only open sub-issues, three levels down, and a closed one with an open one under it
  // (dimmed); what isn't read or shown, and how many closed ones it hides.
  assert.deepEqual(outline(tree), [
    "#835 Parser | In progress",
    "  #836 Parse needs | Todo",
    "#838 Run | Todo · needs #836",
    "#839 Docs | open · needs #838",
    "  #850 Deep | open",
    "    #851 Deeper | open",
    "      2 more sub-issues below the third level, not shown",
    "#841 Old work | closed",
    "  #842 Left over | open",
    "1 more sub-issue not read from GitHub",
    "5 closed sub-issues hidden",
  ]);
  assert.deepEqual(tree.querySelectorAll("li.closed").map((li) => li.querySelector("a").textContent), ["#841 Old work"]);

  // Keyboard: the toggle, the title, the actions, then the tree's links in tree order, each
  // open one followed by its Plan… menu button, named for it (subCases); none taken out of
  // the tab order but the menus' own items, which arrow keys move between.
  const focusable = epic.querySelectorAll("a, button");
  assert.deepEqual(focusable.slice(0, 4).map((n) => n.getAttribute("aria-label")), [
    "Sub-issues of #830", "#830 Ship the tracker (opens a new tab)", "Plan it: #830", "Draft with a model: a plan for #830",
  ]);
  // Each is named with what it shows first (WCAG 2.5.3): Plan it and Draft with a model…, then
  // the item they are for.
  for (const n of focusable.filter((x) => x.textContent)) {
    const [name, words] = [n.getAttribute("aria-label") ?? n.textContent, n.textContent.replace(/…$/, "")];
    assert.ok(name.startsWith(words), `"${name}" starts with "${words}"`);
  }
  const links = tree.querySelectorAll("a");
  assert.deepEqual(links.map((a) => a.textContent),
    ["#835 Parser", "#836 Parse needs", "#838 Run", "#839 Docs", "#850 Deep", "#851 Deeper", "#841 Old work", "#842 Left over"]);
  for (const a of links) {
    assert.match(a.getAttribute("href"), /^https:\/\/github\.com\/acme\/app\/issues\/\d+$/);
    assert.equal(a.getAttribute("target"), "_blank");
    assert.equal(a.getAttribute("rel"), "noopener");
    assert.equal(a.getAttribute("aria-label"), `${a.textContent} (opens a new tab)`);
    assert.equal(a.getAttribute("title"), a.textContent);
  }
  assert.equal(list.querySelectorAll("[tabindex]:not([role=menuitem])").length, 0);
  assert.deepEqual(tree.querySelectorAll("button[aria-haspopup=menu]").map((b) => b.getAttribute("aria-label")),
    ["Plan #835", "Plan #836", "Plan #838", "Plan #839", "Plan #850", "Plan #851", "Plan #842"]);
  assert.equal(list.querySelectorAll("[role=tree]").length, 0, "nested lists, not a half-made ARIA tree");

  // A small tree starts open; a sub-issue's needs and facts leave out the met ones, and those
  // that need each other in a cycle show in number order; a sub-issue whose parent is listed
  // has no card of its own; a pull request and a draft have no tree, toggle or Plan it; a
  // closed item isn't listed.
  assert.ok(!treeOf("#900").hidden);
  assert.equal(toggleOf("#900").getAttribute("aria-expanded"), "true");
  assert.deepEqual(outline(treeOf("#900")), ["#901 One | open · needs #902", "#902 Two | open · needs #901"]);
  for (const name of ["#835", "#838", "#839", "#901", "#902"]) assert.equal(row(name), undefined, `${name} shows only in its parent's tree`);
  for (const name of ["#12", "An idea"]) {
    assert.equal(treeOf(name), null);
    assert.equal(row(name).querySelectorAll("button").length, 0);
  }
  assert.equal(row("#12").querySelector(".tracker-item-title").textContent, "#12 Fix the sign-in form");
  assert.equal(row("#12").querySelector(".tracker-item-facts").textContent, "pull request");
  // A title is whole: it wraps between its words, never inside a name with a hyphen, as a link
  // or as text (#1676: the UX check found titles cut with an ellipsis).
  assert.deepEqual(["#12", "An idea"].map((n) => row(n).querySelector(".tracker-item-title"))
    .map((t) => [t.localName, t.querySelectorAll(".whole-word").map((s) => s.textContent)]),
  [["a", ["sign-in"]], ["span", ["draft-login-form"]]]);
  assert.equal(row("#840"), undefined);

  // Every sub-issue done: in the last group, closed at first, that its toggle opens; the
  // item's tree only says what it hides.
  const doneToggle = list.querySelectorAll(".tracker-group h3 button")[0];
  const doneList = $("#tracker-items-done");
  assert.equal(doneToggle.textContent, "All sub-issues done (1)");
  assert.equal(doneToggle.getAttribute("aria-controls"), "tracker-items-done");
  assert.equal(doneToggle.getAttribute("aria-expanded"), "false");
  assert.ok(doneList.hidden);
  assert.ok(doneList.contains(row("#860")));
  await fire(doneToggle, "click");
  assert.ok(!doneList.hidden);
  assert.equal(doneToggle.getAttribute("aria-expanded"), "true");
  assert.deepEqual(outline(treeOf("#860")), ["3 closed sub-issues hidden"]);
  assert.ok(treeOf("#860").hidden, "a tree with nothing open starts closed");
}

async function closedCases() {
  await open();
  assert.equal(closedSwitch.checked, false);
  // The switch is labelled, and shows every closed sub-issue; the page remembers it, and the
  // trees the owner opened stay open.
  assert.equal(closedSwitch.closest("label").textContent.trim(), "Show closed sub-issues");
  await fire(toggleOf("#830"), "click");
  await setClosed(true);
  assert.equal(stored.get("p2pagents-board-closed"), "shown");
  assert.ok(!treeOf("#830").hidden);
  assert.deepEqual(outline(treeOf("#830")), [
    "#835 Parser | In progress",
    "  #836 Parse needs | Todo",
    "  #837 Parse trees | closed",
    "#838 Run | Todo · needs #836",
    "#839 Docs | open · needs #838",
    "  #850 Deep | open",
    "    #851 Deeper | open",
    "      2 more sub-issues below the third level, not shown",
    "#841 Old work | closed",
    "  #842 Left over | open",
    "#843 Done thing | closed",
    "  #844 Older | closed",
    "3 more sub-issues not read from GitHub",
  ]);
  assert.deepEqual(outline(treeOf("#860")), ["#861 First | closed", "#862 Second | closed", "#863 Third | closed"]);

  // Opened again, the switch is as it was left; off, closed ones hide again.
  await open();
  assert.equal(closedSwitch.checked, true);
  assert.ok(outline(treeOf("#830")).includes("  #837 Parse trees | closed"));
  await setClosed(false);
  assert.equal(stored.get("p2pagents-board-closed"), "hidden");
  assert.ok(!outline(treeOf("#830")).includes("  #837 Parse trees | closed"));
  assert.equal(outline(treeOf("#830")).at(-1), "5 closed sub-issues hidden");
}

async function filterCases() {
  await open();
  assert.equal($('label[for="tracker-items-filter"]').textContent, "Filter");
  assert.equal(filter.getAttribute("type"), "search");
  assert.equal($(`#${filter.getAttribute("aria-describedby")}`).textContent,
    "Keeps the items and open sub-issues whose number, title or label has what you type.");

  // By title: the items that match, with their whole tree, and those with a sub-issue that
  // matches, with only it and what is above it; the counts follow.
  await setFilter("parse");
  assert.deepEqual(groups(), ["In progress (1)"]);
  assert.equal($("#tracker-items-status").textContent, "1 item matches the filter.");
  assert.deepEqual(outline(treeOf("#830")), ["#835 Parser | In progress", "  #836 Parse needs | Todo"]);
  assert.ok(!treeOf("#830").hidden, "few enough matches show open");

  // A closed sub-issue doesn't match while closed ones are hidden.
  await setFilter("Parse trees");
  assert.deepEqual(groups(), []);
  assert.equal(list.textContent, "No item or open sub-issue matches the filter.");
  assert.equal($("#tracker-items-status").textContent, "0 items match the filter.");

  // By number.
  await setFilter("#901");
  assert.deepEqual(groups(), ["Todo (1)"]);
  assert.deepEqual(outline(treeOf("#900")), ["#901 One | open · needs #902"]);
  assert.equal(row("#901"), undefined, "a match whose parent is listed shows in its tree only");
  await setFilter("finished");
  assert.deepEqual(groups(), ["All sub-issues done (1)"]);
  assert.equal($("#tracker-items-status").textContent, "1 item matches the filter.");

  // Cleared, everything is back.
  await setFilter("");
  assert.deepEqual(groups(), ["In progress (1)", "Todo (1)", "In review (1)", "No status (1)", "All sub-issues done (1)"]);
  assert.equal($("#tracker-items-status").textContent, "");
  assert.ok(treeOf("#830").hidden);
}

async function actionCases() {
  await open();
  // Plan it on an item whose issues need each other says why in its row, and the dialog stays.
  const loop = row("#900");
  await fire(loop.querySelector('button[aria-label="Plan it: #900"]'), "click");
  const error = loop.querySelector(".form-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.match(error.textContent, /^Can't plan #900: its issues need each other in a cycle \(#901 needs #902 and #902 needs #901\)/);
  assert.ok(dialog.open);

  // Plan it on the tree's item puts its plan in the composer: a step per open leaf, after
  // what it needs, on #any:<folder>; closed sub-issues left unread aren't said.
  await fire(row("#830").querySelector('button[aria-label="Plan it: #830"]'), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, composer);
  assert.deepEqual(composer.value.split("\n"), [
    "// 3 waves: #836 → #838 → #851",
    "// Still open outside the plan: acme/lib#5, needed by #830",
    "// Left out: 1 sub-issue of #830 that wasn't read from GitHub; 2 sub-issues of #851, below the third level",
    "track: #830",
    "kind: bug",
    "i836 #any:app issue=#836 Parse needs",
    "i838 after i836 #any:app issue=#838 Run",
    "i851 after i838 #any:app issue=#851 Deeper",
  ]);
  assert.equal(asked.at(-1), "/api/plans/conventions");
  assert.match(toasts.at(-1), /^A plan for #830/);

  // A failed request to apply the folder's plan conventions shows in the row in the agent's
  // words, and Board items stays open.
  await open();
  answer = () => ({ status: 500, body: { error: "the agent can't read its linked repositories" } });
  await fire(row("#830").querySelector('button[aria-label="Plan it: #830"]'), "click");
  assert.ok(dialog.open);
  const failed = row("#830").querySelector(".form-error");
  assert.equal(failed.getAttribute("role"), "alert");
  assert.equal(failed.textContent, "the agent can't read its linked repositories");
  dialog.close();

  // Draft with a model… opens Describe on the issue, with the same tree as context.
  await open();
  await fire(row("#830").querySelector('button[aria-label="Draft with a model: a plan for #830"]'), "click");
  assert.ok(!dialog.open);
  assert.equal(drafting, 1);
  assert.equal(draftIssue.value, "#830");
  const sent = vm.runInContext("draftTree", sandbox);
  assert.equal(sent.issue, "#830");
  assert.ok(sent.text.includes("- #838 Run (open), needs #836 (open), #834 (closed) and #13 (merged)"), sent.text);

  // An error shows in the dialog in the agent's words, over the list read last, which stays.
  answer = () => ({ status: 502, body: { error: "gh isn't signed in" } });
  await page.openTrackerItems();
  const shown = $("#tracker-items-error");
  assert.equal(shown.getAttribute("role"), "alert");
  assert.equal(shown.textContent, "gh isn't signed in");
  assert.ok(row("#830"), "the list read last stays");
}

async function subCases() {
  // Each open sub-issue has its own Plan… menu, named for it, with Plan it and Draft with a
  // model…; a closed one has none.
  await open();
  const epic = row("#830");
  const run = nodeOf(epic, "#838");
  const menuButton = ownLine(run).querySelector("button[aria-haspopup=menu]");
  assert.equal(menuButton.textContent, "Plan…");
  assert.equal(menuButton.getAttribute("aria-label"), "Plan #838");
  assert.equal(menuButton.getAttribute("aria-expanded"), "false");
  assert.deepEqual(menuButton.parentNode.querySelectorAll("[role=menuitem]").map((b) => b.children[0].children[0].textContent),
    ["Plan it", "Draft with a model…"]);
  assert.equal(ownLine(nodeOf(epic, "#841")).querySelector("button"), null);

  // Its Plan it plans just it and what it needs, tracked under the issue above it.
  await fire(menuItem(menuButton, "Plan it"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, composer);
  assert.deepEqual(composer.value.split("\n"), [
    "// 1 wave: #838",
    "// Still open outside the plan: #836, needed by #838",
    "track: #830",
    "do #any:app issue=#838 Run",
  ]);
  assert.match(toasts.at(-1), /^A plan for #838:/);

  // A sub-issue with sub-issues: its own open tree, and what it needs, outside its tree.
  await open();
  await fire(menuItem(ownLine(nodeOf(row("#830"), "#839")).querySelector("button[aria-haspopup=menu]"), "Plan it"), "click");
  assert.deepEqual(composer.value.split("\n"), [
    "// 1 wave: #851",
    "// Still open outside the plan: #838, needed by #839",
    "// Left out: 2 sub-issues of #851 that weren't read from GitHub",
    "track: #839",
    "i851 #any:app issue=#851 Deeper",
  ]);

  // Its Draft with a model… opens Describe on it, with its own tree and needs.
  await open();
  await fire(menuItem(ownLine(nodeOf(row("#830"), "#835")).querySelector("button[aria-haspopup=menu]"), "Draft with a model…"), "click");
  assert.ok(!dialog.open);
  assert.equal(draftIssue.value, "#835");
  const sent = vm.runInContext("draftTree", sandbox);
  assert.equal(sent.issue, "#835");
  assert.deepEqual(sent.text.split("\n").slice(0, 3), ["#835 Parser (open)", "- #836 Parse needs (open)", "- #837 Parse trees (closed)"]);
  assert.ok(sent.text.endsWith("Plan it would make 1 step: 1 wave: #836."), sent.text);
}

// A board of parents: #1150's open sub-issues are two pieces of work (#1154 needs #1153;
// #1155 needs neither), #1203's three need nothing of each other, and #1300's are one
// through a third issue (#1303 needs #1302, which needs #1301).
const parents = () => ({
  board: { title: "Roadmap" },
  repo: "acme/app",
  notes: [],
  items: [
    item(1150, "Feature", { children: [sub(1153, "Model"), sub(1155, "Docs"), sub(1154, "View"), sub(1156, "Old", { state: "closed" })] }),
    item(1154, "View", { parent: 1150, needs: [need(1153, { source: "blocked_by", state: "open" })] }),
    item(1203, "Another feature", { children: [sub(1204, "One"), sub(1208, "Two"), sub(1210, "Three")] }),
    item(1300, "Chain", { children: [sub(1301, "First"), sub(1302, "Second"), sub(1303, "Third")] }),
    item(1302, "Second", { parent: 1300, needs: [need(1301)] }),
    item(1303, "Third", { parent: 1300, needs: [need(1302)] }),
  ],
});

async function unitCases() {
  // A parent whose open sub-issues need one another is one piece of work: it has Plan it,
  // and its line says nothing more.
  await open();
  assert.deepEqual(row("#830").querySelectorAll(".tracker-item-actions button").map((b) => b.textContent),
    ["Plan it", "Draft with a model…"]);
  assert.equal(row("#830").querySelector(".tracker-plan-note"), null);
  await open(parents);
  assert.ok(row("#1300").querySelector('button[aria-label="Plan it: #1300"]'), "a chain through a third issue is one unit");

  // Unconnected ones are separate pieces of work: no Plan it on the parent, and its line
  // says so; each has its own Plan….
  const apart = row("#1203");
  assert.equal(apart.querySelectorAll(".tracker-item-actions button").length, 0);
  const why = apart.querySelector("p.tracker-plan-note");
  assert.equal(why.textContent, "Its 3 open sub-issues are separate pieces of work: plan each one.");
  assert.equal(apart.querySelectorAll(".tracker-unit").length, 0);
  assert.deepEqual(apart.querySelector("ul.tracker-tree").querySelectorAll("button[aria-haspopup=menu]").map((b) => b.getAttribute("aria-label")),
    ["Plan #1204", "Plan #1208", "Plan #1210"]);

  // Those that need one another show next to each other as one group, with one Plan it for
  // the group, which plans just them under their parent.
  const feature = row("#1150");
  assert.equal(feature.querySelectorAll(".tracker-item-actions button").length, 0);
  assert.equal(feature.querySelector("p.tracker-plan-note").textContent,
    "Its 3 open sub-issues are 2 separate pieces of work: plan each one.");
  assert.deepEqual(outline(feature.querySelector("ul.tracker-tree")), [
    "[One piece of work: #1153 and #1154 need one another | Plan it]",
    "  #1153 Model | open",
    "  #1154 View | open · needs #1153",
    "#1155 Docs | open",
    "1 closed sub-issue hidden",
  ]);
  const group = feature.querySelector("li.tracker-unit");
  assert.equal(group.querySelector("ul.tracker-tree").getAttribute("aria-label"), "#1153 and #1154, one piece of work");
  await fire(group.querySelector('button[aria-label="Plan it: #1153 and #1154 together"]'), "click");
  assert.ok(!dialog.open);
  assert.deepEqual(composer.value.split("\n"), [
    "// 2 waves: #1153 → #1154",
    "track: #1150",
    "i1153 #any:app issue=#1153 Model",
    "i1154 after i1153 #any:app issue=#1154 View",
  ]);
  assert.match(toasts.at(-1), /^A plan for #1153 and #1154:/);
}

// Plans in Tasks: plan 443 runs a step on #1264; plan 440 made #1250 for its pull request
// step; plan 408 failed on #1270 and plan 409 was cancelled on #1272. #1251 is a run's
// sign-off step issue whose plan isn't in Tasks any more.
const issueUrl = (n) => ({ number: n, url: url(n) });
const tasks = () => [
  { id: "t1", plan: 443, step: "fix", status: "running", issue: issueUrl(1264), shape: { named_issue: true } },
  { id: "t2", plan: 440, step: "pr", status: "done", pull_request: true, issue: issueUrl(1250) },
  { id: "t3", plan: 408, step: "do", status: "failed", issue: issueUrl(1270), shape: { named_issue: true } },
  { id: "t4", plan: 409, step: "do", status: "cancelled", issue: issueUrl(1272), shape: { named_issue: true } },
  { id: "t5", plan: 445, step: "fix", status: "running", issue: issueUrl(1266), shape: { named_issue: true } },
];
const findings = () => ({
  board: { title: "Roadmap" },
  repo: "acme/app",
  notes: [],
  items: [
    item(1195, "Small findings", {
      children: [sub(1250, "Pull request: Fix the parser"), sub(1251, "Sign-off: Approve the change"),
        sub(1264, "Fix the docs"), sub(1270, "Retry the sync"), sub(1272, "Tidy the log")],
    }),
    item(1264, "Fix the docs", { parent: 1195 }),
    item(1266, "Fix the index", { parent: 1190 }),
    item(1280, "Feature", { children: [sub(1281, "Model"), sub(1264, "Fix the docs"), sub(1282, "View")] }),
    item(1282, "View", { parent: 1280, needs: [need(1281)] }),
  ],
});

async function claimCases() {
  await open(findings, tasks());
  // An issue a running plan works on, and a run's step issue, have no Plan…: each says which
  // plan has it, with a link to its card, or that a run made it.
  const container = row("#1195");
  const said = (ref) => ownLine(nodeOf(container, ref)).querySelector(".tracker-plan-note");
  const menu = (ref) => ownLine(nodeOf(container, ref)).querySelector("button[aria-haspopup=menu]");
  assert.equal(said("#1264").textContent, "plan 443 works on it");
  assert.equal(said("#1264").querySelector("a").getAttribute("href"), "#plan-443");
  assert.equal(said("#1250").textContent, "a step issue of plan 440");
  assert.equal(said("#1250").querySelector("a").getAttribute("href"), "#plan-440");
  assert.equal(said("#1251").textContent, "a step issue a run made");
  assert.equal(said("#1251").querySelector("a"), null);
  for (const ref of ["#1264", "#1250", "#1251"]) assert.equal(menu(ref), null, `${ref} isn't planned again`);
  // On the board, the item a plan has gets no Plan it either; one whose parent isn't listed
  // has a card of its own, which says what it is part of, with a link to it.
  assert.equal(row("#1264"), undefined, "#1264 shows only in its parents' trees");
  const index = row("#1266");
  assert.equal(index.querySelectorAll("button").length, 0);
  assert.equal(index.querySelector("p.tracker-plan-note").textContent, "plan 445 works on it");
  assert.equal(index.querySelector(".tracker-item-facts").textContent, "part of #1190");
  const parent = index.querySelector(".tracker-item-facts a");
  assert.equal(parent.getAttribute("href"), url(1190));
  assert.equal(parent.getAttribute("aria-label"), "#1190, the issue it is part of (opens a new tab)");

  // One whose plan failed or was cancelled can be planned again, and says so.
  assert.equal(said("#1270").textContent, "plan 408 failed on it");
  assert.equal(said("#1272").textContent, "plan 409 was cancelled on it");
  assert.ok(menu("#1270") && menu("#1272"));
  // The parent counts only what no plan has.
  assert.equal(container.querySelector("p.tracker-plan-note").textContent,
    "Its 2 open sub-issues that no plan has are separate pieces of work: plan each one.");

  // A parent's Plan it leaves out what a plan has, and says so.
  await fire(row("#1280").querySelector('button[aria-label="Plan it: #1280"]'), "click");
  assert.deepEqual(composer.value.split("\n"), [
    "// 2 waves: #1281 → #1282",
    "// Left out: #1264: plan 443 works on it",
    "track: #1280",
    "i1281 #any:app issue=#1281 Model",
    "i1282 after i1281 #any:app issue=#1282 View",
  ]);

  // The failed one's Plan it plans it again.
  await open(findings, tasks());
  await fire(menuItem(ownLine(nodeOf(row("#1195"), "#1270")).querySelector("button[aria-haspopup=menu]"), "Plan it"), "click");
  assert.equal(composer.value.split("\n").at(-1), "do #any:app issue=#1270 Retry the sync");

  // The plan's link closes Board items and shows its card in Tasks.
  const card = new Element("li");
  card.id = "plan-443";
  document.body.append(card);
  await open(findings, tasks());
  await fire(ownLine(nodeOf(row("#1195"), "#1264")).querySelector(".tracker-plan-note a"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, card);
  card.remove();
}

// ---------- loading: the list kept between opens, pages as they arrive ----------
const rtf = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const minutesAgo = (n) => new Date(Date.now() - n * 60_000).toISOString();
/// GET /api/tracker/items' answer from the items the agent keeps (src/tracker/cache.rs).
const cached = (items, readAt, extra = {}) => ({
  board: { title: "Roadmap" }, repo: "acme/app", notes: [], items, next: null, read_at: readAt, more: false,
  refreshing: false, refresh_error: null, ...extra,
});
const fresh = () => $("#tracker-items-fresh").textContent;
const errorLine = () => $("#tracker-items-error").textContent;
const titles = () => list.querySelectorAll(".tracker-item-title").map((t) => t.textContent);
/// An answer the test gives when it says (release), to see the dialog while it waits.
const held = () => {
  let release;
  const promise = new Promise((resolve) => {
    release = resolve;
  });
  return { promise, release };
};
const settle = () => new Promise((resolve) => setImmediate(resolve));
/// Runs the timers the page set, and waits for what they do.
async function tick() {
  const due = [...timers.values()];
  timers.clear();
  for (const fn of due) await fn();
}
/// Forgets every list Board items kept, closes it, and its switch is off.
function reset() {
  if (dialog.open) dialog.close();
  vm.runInContext("trackerKept.clear(); trackerBoard = null;", sandbox);
  timers.clear();
  asked.length = 0;
  stored.set("p2pagents-board-closed", "hidden");
  sandbox.state.tasks = [];
}
/// The dialog and the page behind it still show: the dialog is open with something in its
/// list, and the page's own content is there.
function notBlank(what) {
  assert.ok(dialog.open, `${what}: the dialog stays open`);
  assert.ok(list.children.length > 0 && list.textContent.trim(), `${what}: the list isn't blank`);
  assert.ok(document.body.children.includes(pageMain) && !pageMain.hidden && pageMain.textContent === "Tasks",
    `${what}: the page stays`);
}

async function pageCases() {
  // A first load with nothing kept: the agent answers with the first page and says more are
  // coming; the dialog shows those at once and asks again until the last page is read.
  reset();
  const readAt = minutesAgo(1);
  const first = cached([item(1401, "First page"), item(1402, "Also first")], readAt, { more: true });
  const last = cached([...first.items, item(1403, "Second page", { status: "Done" })], readAt);
  const answers = [first, last];
  answer = (r) => {
    assert.equal(r.path, "/api/tracker/items?state=open&closed=false&depth=1");
    return { body: answers.shift() };
  };
  await page.openTrackerItems();
  assert.deepEqual(titles(), ["#1401 First page", "#1402 Also first"]);
  assert.equal($("#tracker-items-desc").textContent, "2 open items on Roadmap.");
  assert.equal(fresh(), `Updated ${rtf.format(-1, "minute")} · more items coming…`);
  const time = $("#tracker-items-fresh time");
  assert.equal(time.getAttribute("datetime"), new Date(Date.parse(readAt)).toISOString());
  assert.equal(time.getAttribute("title"), vm.runInContext(`stamp(${Date.parse(readAt)})`, sandbox));
  assert.equal(list.getAttribute("aria-busy"), "true");
  assert.equal(timers.size, 1, "it asks again for the next pages");

  await tick();
  assert.deepEqual(titles(), ["#1401 First page", "#1402 Also first", "#1403 Second page"]);
  assert.equal($("#tracker-items-desc").textContent, "3 open items on Roadmap.");
  assert.equal(fresh(), `Updated ${rtf.format(-1, "minute")}`);
  assert.equal(list.getAttribute("aria-busy"), null);
  assert.equal(timers.size, 0, "it stops asking once the last page is read");
  assert.equal(asked.length, 2);

  // Closing the dialog stops asking: an answer that comes after isn't shown.
  answer = () => ({ body: cached([item(1401, "First page")], readAt, { more: true }) });
  vm.runInContext("loadTrackerItems()", sandbox);
  dialog.close();
  await settle();
  assert.equal(timers.size, 0);
}

async function keptCases() {
  // The first open reads the list; the second shows it at once, with when it was read and
  // that it is refreshing, then swaps in the new list when the agent has it.
  reset();
  answer = () => ({ body: cached([item(1501, "Old title"), item(1502, "Stays")], minutesAgo(3)) });
  await page.openTrackerItems();
  assert.equal(fresh(), `Updated ${rtf.format(-3, "minute")}`);
  dialog.close();

  let wait = held();
  answer = () => wait.promise;
  const opening = page.openTrackerItems();
  await settle();
  assert.deepEqual(titles(), ["#1501 Old title", "#1502 Stays"], "the last list shows at once");
  assert.equal(fresh(), `Updated ${rtf.format(-3, "minute")} · refreshing…`);
  assert.equal(asked.at(-1), "/api/tracker/items?state=open&closed=false&depth=1");
  notBlank("a second open");

  // The agent answers from what it keeps while its refresh runs: the dialog asks again.
  wait.release({ body: cached([item(1501, "Old title"), item(1502, "Stays")], minutesAgo(3), { refreshing: true }) });
  await opening;
  assert.deepEqual(titles(), ["#1501 Old title", "#1502 Stays"]);
  assert.equal(fresh(), `Updated ${rtf.format(-3, "minute")} · refreshing…`);
  assert.equal(timers.size, 1);

  // The refresh brings the change: the new list takes the old one's place.
  wait = held();
  answer = () => wait.promise;
  const asking = tick();
  await settle();
  assert.deepEqual(titles(), ["#1501 Old title", "#1502 Stays"], "the old list stays while it asks");
  wait.release({ body: cached([item(1501, "New title"), item(1502, "Stays"), item(1503, "Added")], minutesAgo(1)) });
  await asking;
  assert.deepEqual(titles(), ["#1501 New title", "#1502 Stays", "#1503 Added"]);
  assert.equal(fresh(), `Updated ${rtf.format(-1, "minute")}`);
  assert.equal(timers.size, 0);

  // What had focus in the list keeps it when a new list comes.
  const link = row("#1502").querySelector("a");
  link.focus();
  answer = () => ({ body: cached([item(1502, "Stays"), item(1504, "Another")], minutesAgo(0)) });
  await vm.runInContext("loadTrackerItems()", sandbox);
  assert.deepEqual(titles(), ["#1502 Stays", "#1504 Another"]);
  assert.notEqual(row("#1502").querySelector("a"), link);
  assert.equal(document.activeElement, row("#1502").querySelector("a"));
}

async function blankCases() {
  // A first load with nothing kept says it is loading, and the page behind stays.
  reset();
  let wait = held();
  answer = () => wait.promise;
  const opening = page.openTrackerItems();
  await settle();
  assert.equal(list.textContent, "Loading board items…");
  assert.equal(fresh(), "Reading the board…");
  notBlank("a first load");
  wait.release({ body: cached([item(1601, "Shown"), item(1602, "Parent", { children: [sub(1603, "Child")] })], minutesAgo(2)) });
  await opening;
  assert.deepEqual(titles(), ["#1601 Shown", "#1602 Parent"]);

  // Turning Show closed sub-issues on keeps the list while it asks for closed ones.
  wait = held();
  answer = () => wait.promise;
  closedSwitch.checked = true;
  const switching = fire(closedSwitch, "change");
  await settle();
  assert.deepEqual(titles(), ["#1601 Shown", "#1602 Parent"]);
  assert.equal(fresh(), `Updated ${rtf.format(-2, "minute")} · refreshing…`);
  notBlank("the switch");
  wait.release({ body: cached([item(1601, "Shown"), item(1602, "Parent", { children: [sub(1603, "Child"), done(1604, "Gone")] })], minutesAgo(0), { refreshing: true }) });
  await switching;
  assert.ok(outline(treeOf("#1602")).includes("#1604 Gone | closed"));

  // An error while refreshing shows over the list, which stays.
  answer = () => ({ status: 502, body: { error: "GitHub is down" } });
  await tick();
  assert.equal(errorLine(), "GitHub is down");
  assert.equal($("#tracker-items-error").getAttribute("role"), "alert");
  assert.deepEqual(titles(), ["#1601 Shown", "#1602 Parent"]);
  notBlank("an error");

  // So does a refresh the agent couldn't make, in its words.
  answer = () => ({ body: cached([item(1601, "Shown"), item(1602, "Parent")], minutesAgo(5), { refresh_error: "rate limited" }) });
  await vm.runInContext("loadTrackerItems()", sandbox);
  assert.equal(errorLine(), "Couldn't refresh the list: rate limited");
  notBlank("a refresh error");

  // A first load that fails says so in the dialog, which isn't blank.
  reset();
  answer = () => ({ status: 400, body: { error: "this agent has no tracker" } });
  await page.openTrackerItems();
  assert.equal(errorLine(), "this agent has no tracker");
  assert.equal(list.textContent, "No items read.");
  notBlank("a failed first load");
}

async function shownFilterCases() {
  // The filter works on the items shown, at once, asking nothing, while more pages come; the
  // items that come later are filtered the same.
  reset();
  const readAt = minutesAgo(1);
  answer = () => ({ body: cached([item(1701, "Alpha one"), item(1702, "Beta")], readAt, { more: true }) });
  await page.openTrackerItems();
  const before = asked.length;
  answer = () => assert.fail("filtering asks the agent nothing");
  await setFilter("alpha");
  assert.deepEqual(titles(), ["#1701 Alpha one"]);
  assert.equal($("#tracker-items-status").textContent, "1 item matches the filter.");
  await setFilter("#1702");
  assert.deepEqual(titles(), ["#1702 Beta"]);
  await setFilter("alpha");
  assert.equal(asked.length, before);

  answer = () => ({ body: cached([item(1701, "Alpha one"), item(1702, "Beta"), item(1703, "Alpha two"), item(1704, "Gamma")], readAt) });
  await tick();
  assert.equal(filter.value, "alpha");
  assert.deepEqual(titles(), ["#1701 Alpha one", "#1703 Alpha two"]);
  assert.equal($("#tracker-items-status").textContent, "2 items match the filter.");
  await setFilter("");
  assert.deepEqual(titles(), ["#1701 Alpha one", "#1702 Beta", "#1703 Alpha two", "#1704 Gamma"]);
}

// A board read one level deep: #1800's first-level sub-issues #1801 has sub-issues not read
// yet (one open, one closed), and #1850's tree is too big to start open.
const shallow = () => cached([
  item(1800, "Epic", {
    id: "I_1800", sub_issues: [0, 2],
    children: [sub(1801, "Parser", { id: "I_1801", status: "In progress", more_children: 2, more_closed: 1 }), sub(1802, "Run", { id: "I_1802" })],
  }),
  item(1801, "Parser", { id: "I_1801", status: "In progress", parent: 1800 }),
  item(1802, "Run", { id: "I_1802", parent: 1800, status: null, needs: [need(1801)] }),
  item(1803, "Parse needs", { id: "I_1803", status: "Todo", parent: 1801 }),
  item(1850, "Big", {
    id: "I_1850", sub_issues: [0, 6],
    children: [1851, 1852, 1853, 1854, 1855, 1856].map((n) => sub(n, `Part ${n}`, { id: `I_${n}`, more_children: n === 1851 ? 1 : 0 })),
  }),
], minutesAgo(0));
/// GET /api/tracker/items/tree's answer for issue `id`: three levels down, closed ones too
/// when asked.
const treeAnswer = (id, closed) => {
  if (id === "I_1800") {
    const kids = [sub(1803, "Parse needs", { id: "I_1803" }), ...(closed ? [done(1804, "Parse trees", { id: "I_1804", status: null })] : [])];
    return {
      children: [sub(1801, "Parser", { id: "I_1801", children: kids, more_closed: closed ? 0 : 1, more_children: closed ? 0 : 1 }), sub(1802, "Run", { id: "I_1802" })],
      more_children: 0, more_closed: 0, notes: [],
    };
  }
  return {
    children: [1851, 1852, 1853, 1854, 1855, 1856].map((n) => sub(n, `Part ${n}`, { id: `I_${n}`, children: n === 1851 ? [sub(1857, "Deep part")] : [] })),
    more_children: 0, more_closed: 0, notes: ["1 sub-issue's own were cut"],
  };
};
/// Answers the board (`shallow`) and its trees, as Show closed sub-issues asks.
function shallowBoard() {
  answer = (r) => {
    const at = new URL(r.path, "http://agent");
    if (at.pathname === "/api/plans/conventions") return conventionsAnswer(r);
    if (at.pathname === "/api/tracker/items/tree") {
      return { body: treeAnswer(at.searchParams.get("id"), at.searchParams.get("closed") === "true") };
    }
    assert.equal(at.pathname, "/api/tracker/items");
    return { body: shallow() };
  };
}
const treeAsks = () => asked.filter((p) => p.startsWith("/api/tracker/items/tree"));
/// The button in item `n`'s tree that reads the sub-issues not read yet.
const showMore = (n) => treeOf(n).querySelectorAll("button").find((b) => b.textContent.startsWith("Show "));

async function treeReadCases() {
  // One level is read: what is under a first-level sub-issue is read when its tree opens.
  reset();
  shallowBoard();
  await page.openTrackerItems();
  assert.deepEqual(asked, ["/api/tracker/items?state=open&closed=false&depth=1"]);
  assert.ok(!treeOf("#1800").hidden, "a small tree starts open, read one level deep");
  assert.deepEqual(outline(treeOf("#1800")), ["#1801 Parser | In progress", "  Show 1 more sub-issue", "#1802 Run | open · needs #1801",
    "1 closed sub-issue hidden"]);
  const more = treeOf("#1800").querySelector('button[aria-label="Show 1 more sub-issue of #1801"]');
  assert.equal(more.getAttribute("title"), "Reads them from GitHub");
  assert.ok(treeOf("#1850").hidden);
  assert.deepEqual(treeAsks(), [], "no tree is read before it opens");

  // Show 1 more sub-issue reads the item's tree three levels down; its sub-issues get their
  // board status from their own items.
  await fire(more, "click");
  assert.deepEqual(treeAsks(), ["/api/tracker/items/tree?id=I_1800&closed=false"]);
  assert.deepEqual(outline(treeOf("#1800")), ["#1801 Parser | In progress", "  #1803 Parse needs | Todo", "#1802 Run | open · needs #1801", "1 closed sub-issue hidden"]);

  // Opening a big tree reads it, saying so in its row; its notes show in the row too.
  let wait = held();
  answer = (r) => {
    assert.equal(r.path, "/api/tracker/items/tree?id=I_1850&closed=false");
    return wait.promise;
  };
  const opening = fire(toggleOf("#1850"), "click");
  await settle();
  assert.ok(!treeOf("#1850").hidden);
  assert.ok(row("#1850").querySelectorAll("p").some((p) => p.textContent === "Reading its sub-issues…"));
  wait.release({ body: treeAnswer("I_1850", false) });
  await opening;
  assert.ok(outline(treeOf("#1850")).includes("  #1857 Deep part | open"));
  assert.ok(row("#1850").querySelectorAll("p").some((p) => p.textContent === "1 sub-issue's own were cut"));
  assert.ok(!row("#1850").querySelectorAll("p").some((p) => p.textContent === "Reading its sub-issues…"));
  // Closing and opening it again reads nothing more.
  await fire(toggleOf("#1850"), "click");
  await fire(toggleOf("#1850"), "click");
  assert.equal(treeAsks().length, 2);

  // A tree that can't be read says why in its row, and its button stays to try again.
  reset();
  shallowBoard();
  await page.openTrackerItems();
  answer = () => ({ status: 502, body: { error: "GitHub is down" } });
  await fire(showMore("#1800"), "click");
  assert.equal(row("#1800").querySelector(".form-error").textContent, "GitHub is down");
  assert.ok(treeOf("#1800").querySelector('button[aria-label="Show 1 more sub-issue of #1801"]'));

  // Plan it on an item read one level deep reads its tree first, and plans the whole of it.
  shallowBoard();
  await fire(row("#1800").querySelector('button[aria-label="Plan it: #1800"]'), "click");
  assert.equal(treeAsks().at(-1), "/api/tracker/items/tree?id=I_1800&closed=false");
  assert.ok(!dialog.open);
  assert.deepEqual(composer.value.split("\n").filter((l) => !l.startsWith("//")), [
    "track: #1800",
    "i1803 #any:app issue=#1803 Parse needs",
    "i1802 after i1803 #any:app issue=#1802 Run",
  ]);
}

async function closedAskCases() {
  // Closed sub-issues are asked for only while Show closed sub-issues is on: the list and
  // the trees it reads say so, and nothing asks for them while it is off.
  reset();
  shallowBoard();
  await page.openTrackerItems();
  await fire(showMore("#1800"), "click");
  assert.deepEqual(asked, ["/api/tracker/items?state=open&closed=false&depth=1", "/api/tracker/items/tree?id=I_1800&closed=false"]);

  asked.length = 0;
  await setClosed(true);
  assert.deepEqual(asked, ["/api/tracker/items?state=open&closed=true&depth=1"]);
  // The tree read without closed ones is read again with them as it opens.
  assert.deepEqual(outline(treeOf("#1800")), ["#1801 Parser | In progress", "  #1803 Parse needs | Todo", "  Show 1 more sub-issue", "#1802 Run | open · needs #1801"]);
  await fire(showMore("#1800"), "click");
  assert.equal(asked.at(-1), "/api/tracker/items/tree?id=I_1800&closed=true");
  assert.ok(outline(treeOf("#1800")).includes("  #1804 Parse trees | closed"));

  // Off again: the list kept without closed ones shows, and what it asks leaves them out.
  asked.length = 0;
  await setClosed(false);
  await fire(toggleOf("#1850"), "click");
  assert.deepEqual(asked, ["/api/tracker/items?state=open&closed=false&depth=1", "/api/tracker/items/tree?id=I_1850&closed=false"]);

  // The switch is remembered: the next open asks for closed ones only if it was left on.
  await setClosed(true);
  dialog.close();
  asked.length = 0;
  await page.openTrackerItems();
  assert.deepEqual(asked, ["/api/tracker/items?state=open&closed=true&depth=1"]);
  assert.ok(asked.every((p) => p.includes("closed=true")));
  await setClosed(false);
  stored.set("p2pagents-board-closed", "hidden");
}

// ---------- the text flow (#2022) ----------
// #1863's sub-issues, as GitHub lists them: #1864 needs #1849, which GitHub lists last, and
// #1866 needs #1864. #1891's #1925 is a board item too, and #1920 needs #1926, under #1925.
// #1944 is a run's issue: plan 1396 runs 8 steps for it, 6 done, and none of its sub-issues is
// closed yet; GitHub lists #1940, added before the run, last. Plan 1166 works on #1864.
const flowBoard = () => cached([
  item(1863, "Board items text flow", {
    status: "In progress", sub_issues: [0, 3],
    children: [sub(1864, "Separators", { status: "Ready" }), sub(1866, "Order", { status: "Ready" }),
      sub(1849, "Plan the change", { status: "Ready" })],
  }),
  item(1864, "Separators", { parent: 1863, status: "Ready", needs: [need(1849, { state: "open" })] }),
  item(1866, "Order", { parent: 1863, status: "Ready", needs: [need(1864, { state: "open" })] }),
  item(1849, "Plan the change", { parent: 1863, status: "Ready" }),
  item(1891, "Azure Boards as a tracker with one pattern for every work item", {
    sub_issues: [16, 26], agent: "boss", assignees: ["mcbelton"],
    children: [sub(1920, "Docs"), sub(1925, "Work items", { children: [sub(1926, "Fields")] })],
  }),
  item(1920, "Docs", { parent: 1891, needs: [need(1926)] }),
  item(1925, "Work items", { parent: 1891, agent: "belton-devbox-ai", assignees: ["mcbelton"], children: [sub(1926, "Fields")] }),
  item(1944, "Plan run", {
    sub_issues: [0, 8],
    children: [1945, 1946, 1947, 1948, 1949, 1950, 1951, 1940].map((n) => sub(n, `Step ${n}`)),
  }),
], minutesAgo(0));
const runTasks = () => [
  ...[1, 2, 3, 4, 5, 6, 7, 8].map((n) => ({
    id: `r${n}`, plan: 1396, step: `s${n}`, status: n <= 6 ? "done" : n === 7 ? "running" : "waiting",
    plan_issue: issueUrl(1944),
  })),
  // An older run for the same issue, which the newest one's progress replaces.
  { id: "old", plan: 1390, step: "s1", status: "failed", plan_issue: issueUrl(1944) },
  { id: "w", plan: 1166, step: "fix", status: "running", issue: issueUrl(1864), shape: { named_issue: true } },
];
const factsOf = (n) => row(n).querySelector(".tracker-item-facts").textContent;

async function flowCases() {
  reset();
  answer = () => ({ body: flowBoard() });
  sandbox.state.tasks = runTasks();
  await page.openTrackerItems();

  // Each board item shows once: a sub-issue of a listed item only in its tree, at any level.
  assert.deepEqual(titles(), ["#1863 Board items text flow", "#1891 Azure Boards as a tracker with one pattern for every work item",
    "#1944 Plan run"]);

  // Every fact on a card is set apart with " · ": what its progress counts, then the rest.
  assert.equal(factsOf("#1891"), "16 of 26 closed · agent boss · assigned to mcbelton");
  assert.equal(row("#1891").querySelector(".tracker-item-done").textContent, "16 of 26 closed");
  // A run's issue: its closed sub-issues, and how far the newest plan whose run works on it is,
  // with a link to that plan's card.
  assert.equal(factsOf("#1944"), "0 of 8 closed · plan 1396: 6 of 8 steps done");
  assert.equal(row("#1944").querySelector(".tracker-item-facts a").getAttribute("href"), "#plan-1396");
  // The facts sit with the title, so they wrap under it, where it starts, and are whole: no
  // tooltip stands in for words cut off.
  for (const n of ["#1863", "#1891", "#1944"]) {
    const main = row(n).querySelector(".tracker-item-main");
    assert.deepEqual(main.children.map((c) => c.className), ["task-title tracker-item-title", "tracker-item-facts muted small"]);
    assert.equal(main.querySelector(".tracker-item-facts").getAttribute("title"), null);
  }

  // On a sub-issue's line too: its status, its open needs and the plan that works on it.
  const tree = treeOf("#1863");
  const line = ownLine(nodeOf(tree, "#1864"));
  assert.equal(line.children[1].textContent, "Ready · needs #1849 · plan 1166 works on it");
  assert.equal(line.children[1].querySelector(".tracker-plan-note a").getAttribute("href"), "#plan-1166");
  // Its title is whole, the same in its tooltip, and wraps between its words like a card's.
  const long = treeOf("#1891").querySelectorAll("a").find((a) => a.textContent.startsWith("#1925"));
  assert.equal(long.getAttribute("title"), "#1925 Work items");

  // Sub-issues show in the order their needs set: what is needed first, else by number.
  assert.deepEqual(outline(tree), [
    "#1849 Plan the change | Ready",
    "#1864 Separators | Ready · needs #1849 · plan 1166 works on it",
    "#1866 Order | Ready · needs #1864",
  ]);
  // A need on an issue under a sub-issue puts that sub-issue first.
  assert.deepEqual(outline(treeOf("#1891")), ["#1925 Work items | open", "  #1926 Fields | open", "#1920 Docs | open · needs #1926"]);
  // A sub-issue added before the run, which GitHub lists last, takes its place by number.
  assert.deepEqual(treeOf("#1944").querySelectorAll("a").map((a) => a.textContent.split(" ")[0]),
    ["#1940", "#1945", "#1946", "#1947", "#1948", "#1949", "#1950", "#1951"]);

  // Nothing in Board items' rules cuts a title or a fact: no ellipsis, no line kept from
  // wrapping but the progress's few words, and no width cap on the facts.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  const rules = [...css.matchAll(/^([^{}\n]*\.tracker-(?:item|node|unit)[^{}\n]*)\{([^}]*)\}/gm)];
  assert.ok(rules.length > 5);
  for (const [, selector, body] of rules) {
    assert.doesNotMatch(body, /text-overflow|overflow:\s*hidden|max-width:\s*\d+%/, selector);
    if (!/\.tracker-item-done\s*$/.test(selector.trim())) assert.doesNotMatch(body, /white-space:\s*nowrap/, selector);
  }
  sandbox.state.tasks = [];
}

// ---------- labels, their order, Close… (#2812) ----------
const labelled = (closed = []) => ({
  board: { title: "Roadmap" },
  repo: "acme/app",
  notes: [],
  items: [
    item(2760, "No labels", { status: "Ready" }),
    item(2770, "Old docs", { status: "Ready", labels: ["documentation"] }),
    item(2780, "Fix the login crash", { status: "Ready", labels: ["dogfood", "bug", "Sev2", "P1"] }),
    item(2785, "Crash on save", { status: "Ready", labels: ["Sev1", "P1"] }),
    item(2790, "Speed up builds", { status: "Ready", labels: ["enhancement", "P0"] }),
    item(2800, "Epic", { status: "Ready", sub_issues: [0, 3],
      children: [sub(2801, "Later"), sub(2802, "Urgent"), sub(2803, "Some day")] }),
    item(2801, "Later", { parent: 2800, labels: ["P2"] }),
    item(2802, "Urgent", { parent: 2800, labels: ["P0", "flaky"] }),
    item(2810, "Finished", { status: "Ready", sub_issues: [2, 2], children: [done(2811, "X"), done(2812, "Y")] }),
    item(2820, "Covered", { status: "Ready", sub_issues: [0, 2], children: [sub(2821, "P"), sub(2822, "Q")] }),
    // Unlabeled, and as old as GitHub says they are: a years-old #2700 before another
    // repository's new #1, whatever their numbers.
    item(2700, "Years old", { status: "Ready", created: "2020-01-01T00:00:00Z" }),
    item(1, "New elsewhere", { status: "Ready", repo: "acme/lib", created: "2026-12-01T00:00:00Z" }),
    // A sub-issue, not on the board, whose own sub-issues are all done.
    item(2830, "Phase", { status: "Ready", sub_issues: [0, 1],
      children: [sub(2831, "Step one", { sub_issues: [1, 1], more_children: 1, more_closed: 1 })] }),
  ].map((i) => (closed.includes(i.number) ? { ...i, open: false, status: "Done" } : i)),
});
const covering = () => [
  { id: "c1", plan: 77, step: "p", status: "running", issue: issueUrl(2821), shape: { named_issue: true } },
  { id: "c2", plan: 77, step: "q", status: "running", issue: issueUrl(2822), shape: { named_issue: true } },
];
const chipsOf = (n) => row(n).querySelector(".tracker-item-main .tracker-labels");

async function labelCases() {
  await open(labelled, covering());
  // Each item's labels, after its facts: priority, then severity, then kind, then the rest as
  // GitHub lists them; each shows its name and says what it is in words, not by color alone.
  const chips = chipsOf("#2780");
  assert.equal(row("#2780").querySelector(".tracker-item-main").children.at(-1), chips);
  assert.deepEqual(chips.children.map((c) => c.textContent),
    ["priority P1", "severity Sev2", "kind bug", "label dogfood"]);
  assert.deepEqual(chips.children.map((c) => [c.className, c.querySelector(".visually-hidden").textContent]), [
    ["tracker-label priority", "priority "], ["tracker-label severity", "severity "],
    ["tracker-label kind", "kind "], ["tracker-label label", "label "],
  ]);
  assert.deepEqual(chips.children.map((c) => c.lastChild.textContent), ["P1", "Sev2", "bug", "dogfood"]);
  assert.equal(chipsOf("#2760"), null, "no labels, no chips");

  // Ready: by priority (P0 first, none last), then severity, then kind, then the oldest: the
  // first opened, then, where GitHub didn't say when, the lowest number.
  assert.deepEqual(groups(), ["Ready (10)", "All sub-issues done (1)"]);
  const ready = list.querySelector(".tracker-group ul");
  assert.deepEqual(ready.children.map((r) => r.querySelector(".tracker-item-title").textContent.split(" ")[0]),
    ["#2790", "#2785", "#2780", "#2770", "#2700", "#1", "#2760", "#2800", "#2820", "#2830"]);
  // Sub-issues alike, each with its own labels from its item on the board.
  await fire(toggleOf("#2800"), "click");
  assert.deepEqual(outline(treeOf("#2800")), ["#2802 Urgent | open", "#2801 Later | open", "#2803 Some day | open"]);
  const subChips = ownLine(nodeOf(treeOf("#2800"), "#2802")).querySelector(".tracker-labels");
  assert.deepEqual(subChips.children.map((c) => c.textContent), ["priority P0", "label flaky"]);
  assert.equal(ownLine(nodeOf(treeOf("#2800"), "#2803")).querySelector(".tracker-labels"), null);

  // The filter matches labels too: an item's, and a sub-issue's, which keeps only it under its
  // parent.
  await setFilter("p1");
  assert.deepEqual(list.querySelectorAll(".tracker-item-title").map((t) => t.textContent.split(" ")[0]), ["#2785", "#2780"]);
  await setFilter("flaky");
  assert.deepEqual(list.querySelectorAll(".tracker-item-title").map((t) => t.textContent.split(" ")[0]), ["#2800"]);
  assert.deepEqual(outline(treeOf("#2800")), ["#2802 Urgent | open"]);
  await setFilter("");

  // An item whose sub-issues plans cover says which plan.
  assert.equal(row("#2820").querySelector("p.tracker-plan-note").textContent,
    "Plan 77 covers all its open sub-issues: nothing is left to plan.");

  // Every sub-issue done: Close…, not Plan it, named for its item.
  const finished = row("#2810");
  const actions = () => finished.querySelectorAll(".tracker-item-actions button");
  assert.deepEqual(actions().map((b) => b.textContent), ["Close…"]);
  const close = actions()[0];
  assert.equal(close.getAttribute("aria-label"), "Close: #2810");
  assert.equal(row("#2800").querySelectorAll(".tracker-item-actions button").find((b) => b.textContent === "Close…"), undefined);

  // A sub-issue in a tree whose own sub-issues are all done: Close…, not its Plan… menu.
  const step = ownLine(nodeOf(treeOf("#2830"), "#2831"));
  assert.deepEqual(step.querySelectorAll("button").map((b) => [b.textContent, b.getAttribute("aria-label")]),
    [["Close…", "Close: #2831"]]);

  // It asks first; Cancel sends nothing.
  const asks = [];
  let agree = false;
  const realConfirm = sandbox.confirmDialog;
  sandbox.confirmDialog = async (o) => {
    asks.push(o);
    return agree;
  };
  await fire(close, "click");
  assert.deepEqual(asks.map((o) => [o.title, o.confirm]), [["Close #2810?", "Close the issue"]]);
  await settle();
  assert.equal(finished.querySelector(".form-error"), null);

  // A refusal, such as a sub-issue still open, shows in the row in the agent's words; the
  // button says so while it asks, and the list stays.
  agree = true;
  const sent = [];
  let waiting = held();
  answer = async (r) => {
    sent.push(r);
    await waiting.promise;
    return { status: 409, body: { error: "#2811 is still open: close it first." } };
  };
  const clicked = fire(close, "click");
  await settle();
  assert.equal(close.textContent, "Closing…");
  assert.equal(close.getAttribute("aria-disabled"), "true");
  waiting.release();
  await clicked;
  await settle();
  assert.deepEqual(sent.map((r) => [r.method, r.path, r.body]), [["POST", "/api/tracker/close", '{"number":2810}']]);
  const refused = finished.querySelector("p.form-error");
  assert.equal(refused.getAttribute("role"), "alert");
  assert.equal(refused.textContent, "#2811 is still open: close it first.");
  assert.equal(close.textContent, "Close…");
  assert.ok(list.contains(finished));

  // Closed: it says so, and the list is read again, without it.
  sent.length = 0;
  answer = (r) => {
    sent.push(r);
    if (r.method === "POST") return { body: { closed: true, repo: "acme/app", number: 2810, url: issueUrl(2810) } };
    return { body: labelled([2810]) };
  };
  await fire(close, "click");
  await settle();
  await settle();
  assert.equal(sent[0].path, "/api/tracker/close");
  assert.ok(sent.slice(1).some((r) => r.path.startsWith("/api/tracker/items?")), "the list is read again");
  assert.equal(toasts.at(-1), "Closed #2810");
  assert.equal(row("#2810"), undefined);

  // A sub-issue's Close… asks and closes it by its number; a refusal shows in its tree item.
  sent.length = 0;
  answer = (r) => {
    sent.push(r);
    return { status: 409, body: { error: "#2832 is still open: close it first." } };
  };
  const nested = nodeOf(treeOf("#2830"), "#2831");
  await fire(ownLine(nested).querySelector("button"), "click");
  await settle();
  assert.equal(asks.at(-1).title, "Close #2831?");
  assert.deepEqual(sent.map((r) => [r.path, r.body]), [["/api/tracker/close", '{"number":2831}']]);
  assert.equal(nested.querySelector("p.form-error").textContent, "#2832 is still open: close it first.");
  assert.equal(row("#2830").children.find((c) => c.localName === "p" && c.className.includes("form-error")), undefined);
  sandbox.confirmDialog = realConfirm;
  sandbox.state.tasks = [];
}

// ---------- Plan it with the folder's plan conventions (#2890) ----------
/// Plan it on an issue, with the request that applies the folder's plan conventions sent to
/// a live agent (`node tests/board_items.test.cjs conventions <base URL> <token>`, run by
/// tests/ui.rs): it sends the plan as Plan it writes it today, and puts the agent's in the
/// composer, which it prints as JSON for the Rust test to check.
async function conventionCases() {
  const [base, token] = process.argv.slice(3);
  assert.ok(base && token, "give the agent's base URL and token");
  await open(() => ({ board: { title: "Roadmap" }, repo: "acme/app", notes: [],
    items: [item(2890, "Plan it ignores the conventions", { labels: ["bug"] })] }));
  const sent = [];
  answer = async (r) => {
    sent.push(r);
    const res = await fetch(`${base}${r.path}`, {
      method: r.method, body: r.body,
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
    });
    return { status: res.status, body: await res.json() };
  };
  await fire(row("#2890").querySelector('button[aria-label="Plan it: #2890"]'), "click");
  assert.deepEqual(sent.map((r) => [r.method, r.path, JSON.parse(r.body).text]), [["POST", "/api/plans/conventions",
    "// 1 wave: #2890\nkind: bug\ndo #any:app issue=#2890 Plan it ignores the conventions"]]);
  assert.ok(!dialog.open, row("#2890")?.querySelector("p.form-error")?.textContent);
  assert.equal(document.activeElement, composer);
  assert.equal(toasts.at(-1), "A plan for #2890: check who does each step and how it is checked, then run it");
  console.log(JSON.stringify({ plan: composer.value }));
}

const sections = {
  shown: async () => {
    await treeCases();
    await closedCases();
    await filterCases();
    await actionCases();
  },
  flow: flowCases,
  subs: subCases,
  units: unitCases,
  claims: claimCases,
  pages: pageCases,
  kept: keptCases,
  blank: blankCases,
  filter: shownFilterCases,
  trees: treeReadCases,
  closed: closedAskCases,
  labels: labelCases,
  conventions: conventionCases,
};
// The conventions section needs a live agent: it runs only when named.
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections).filter((s) => s !== "conventions");
(async () => {
  for (const name of chosen) {
    if (!sections[name]) throw new Error(`no section ${name}`);
    await sections[name]();
  }
  console.log(`ok: Board items cases (${chosen.join(", ")})`);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
