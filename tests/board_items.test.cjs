// Cases for Board items (openTrackerItems in ui/app.js, with ui/plan-tree.js), run by
// tests/ui.rs: the dialog as the page draws it (app.js's own $, el, api, externalLink and
// the Board items functions, on the small fake page of tests/fake-page.cjs) from a fake
// board that GET /api/tracker/items answers. Each item is one line (its toggle, title,
// progress, facts and actions) over its sub-issue tree as nested lists: its open sub-issues
// (and a closed one with an open one under it), unless Show closed sub-issues shows them
// all; a filter keeps the items and sub-issues that match; items with every sub-issue done
// go in a last group. Plan it and Draft with a model… stay on the item's own line.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const take = (name) => {
  const found = new RegExp(`^(?:async )?function ${name}\\([\\s\\S]*?\\r?\\n\\}\\r?\\n`, "m").exec(app);
  assert.ok(found, `app.js defines ${name}`);
  return found[0];
};
const line = (re, what) => {
  const found = re.exec(app);
  assert.ok(found, `app.js defines ${what}`);
  return found[0];
};
const helpers = [line(/^const \$ = .*$/m, "$"), line(/^const nOf = .*$/m, "nOf"), line(/^let draftTree = .*$/m, "draftTree"),
  ...["trackerBoard", "trackerTreeOpen", "trackerDoneOpen", "TRACKER_CLOSED_KEY", "TRACKER_TREE_OPEN"]
    .map((name) => line(new RegExp(`^(?:const|let) ${name} = .*$`, "m"), name)),
  ...["el", "api", "externalLink", "openTrackerItems", "wireTrackerItems", "renderTrackerItems", "trackerItemNode",
    "trackerTreeNode", "kindOfLabels", "planFromItem", "draftFromItem"].map(take)];

// ---------- the page ----------
const toasts = [];
let answer = () => assert.fail("no request was expected");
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
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const { status = 200, body } = answer({ method: options.method ?? "GET", path: p });
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { peers: [{ capabilities: ["copilot"], shares: [{ name: "data" }, { name: "app" }] }], playbook: "x" },
  planText: { KINDS: [{ label: "bug", value: "bug" }] },
  openPlanDraft: () => { drafting += 1; },
  showPlanDraftIssueHint: () => {},
  console,
};
vm.createContext(sandbox);
vm.runInContext(fs.readFileSync(path.join(ui, "plan-tree.js"), "utf8"), sandbox, { filename: "plan-tree.js" });
vm.runInContext(`"use strict";\n${helpers.join("\n")}`, sandbox, { filename: "app.js" });
const page = vm.runInContext("({ openTrackerItems, wireTrackerItems })", sandbox);

mount(index, "dialog", 'id="tracker-items-dialog"');
const composer = new Element("textarea");
composer.id = "composer-input";
const draftIssue = new Element("input");
draftIssue.id = "plan-draft-issue";
document.body.append(composer, draftIssue);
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
    item(900, "Loop", { sub_issues: [0, 2], children: [sub(901, "One"), sub(902, "Two")] }),
    item(901, "One", { parent: 900, needs: [need(902)] }),
    item(902, "Two", { parent: 900, needs: [need(901)] }),
    item(12, "Fix it", { kind: "pull_request", status: "In review" }),
    item(null, "An idea", { kind: "draft", status: null }),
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
/// A tree as lines: each issue indented by its level, "link | status · needs".
const outline = (ul, depth = 0) => ul.children.flatMap((li) => {
  const pad = "  ".repeat(depth);
  const nodeLine = li.querySelector(".tracker-node-line");
  const own = nodeLine && nodeLine.parentNode === li
    ? `${pad}${nodeLine.children[0].textContent} | ${nodeLine.children[1].textContent}`
    : `${pad}${li.textContent}`;
  const inner = li.children.find((c) => c.localName === "ul");
  return [own, ...(inner ? outline(inner, depth + 1) : [])];
});

async function open() {
  answer = (r) => {
    assert.equal(r.path, "/api/tracker/items");
    return { body: board() };
  };
  await page.openTrackerItems();
  assert.ok(dialog.open);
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
  // One sentence with how many items are open; what Plan it does is in its tooltip.
  assert.equal($("#tracker-items-desc").textContent, "9 open items on Roadmap.");
  assert.deepEqual(groups(), ["In progress (2)", "Todo (4)", "In review (1)", "No status (1)", "All sub-issues done (1)"]);

  // The item on one line: its toggle, its number and title (the whole in its tooltip), how
  // many sub-issues are done with a bar, its open needs only, then Plan it and Draft with a
  // model….
  const epic = row("#830");
  const top = epic.querySelector(".tracker-item-line");
  assert.deepEqual(top.children.map((c) => c.localName), ["button", "a", "span", "span", "span"]);
  const title = top.querySelector(".tracker-item-title");
  assert.equal(title.textContent, "#830 Ship the tracker");
  assert.equal(title.getAttribute("title"), "#830 Ship the tracker");
  assert.equal(top.querySelector(".tracker-item-done").textContent, "5 of 14 done");
  const bar = top.querySelector("progress");
  assert.deepEqual([bar.getAttribute("max"), bar.getAttribute("value")], ["14", "5"]);
  assert.equal(top.querySelector(".tracker-item-facts").textContent, "needs acme/lib#5", "a met need isn't listed");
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
    "#839 Docs | open",
    "  #850 Deep | open",
    "    #851 Deeper | open",
    "      2 more sub-issues below the third level, not shown",
    "#841 Old work | closed",
    "  #842 Left over | open",
    "1 more sub-issue not read from GitHub",
    "5 closed hidden",
  ]);
  assert.deepEqual(tree.querySelectorAll("li.closed").map((li) => li.querySelector("a").textContent), ["#841 Old work"]);

  // Keyboard: the toggle, the title, the actions, then the tree's links in tree order, none
  // taken out of it; nested lists, not a half-made ARIA tree.
  const focusable = epic.querySelectorAll("a, button");
  assert.deepEqual(focusable.slice(0, 4).map((n) => n.getAttribute("aria-label")), [
    "Sub-issues of #830", "#830 Ship the tracker (opens a new tab)", "Plan #830", "Draft a plan for #830 with a model",
  ]);
  const links = tree.querySelectorAll("a");
  assert.deepEqual(links.map((a) => a.textContent),
    ["#835 Parser", "#836 Parse needs", "#838 Run", "#839 Docs", "#850 Deep", "#851 Deeper", "#841 Old work", "#842 Left over"]);
  for (const a of links) {
    assert.match(a.getAttribute("href"), /^https:\/\/github\.com\/acme\/app\/issues\/\d+$/);
    assert.equal(a.getAttribute("target"), "_blank");
    assert.equal(a.getAttribute("aria-label"), `${a.textContent} (opens a new tab)`);
    assert.equal(a.getAttribute("title"), a.textContent);
  }
  assert.equal(list.querySelectorAll("[tabindex]").length, 0);
  assert.equal(list.querySelectorAll(".tracker-tree button").length, 0);
  assert.equal(list.querySelectorAll("[role=tree]").length, 0);

  // A small tree starts open; a sub-issue's needs and facts leave out the met ones; a pull
  // request and a draft have no tree, toggle or Plan it; a closed item isn't listed.
  assert.ok(!treeOf("#835").hidden);
  assert.equal(toggleOf("#835").getAttribute("aria-expanded"), "true");
  assert.deepEqual(outline(treeOf("#835")), ["#836 Parse needs | Todo", "1 closed hidden"]);
  assert.equal(treeOf("#838"), null);
  assert.equal(toggleOf("#838"), null);
  assert.equal(row("#838").querySelector(".tracker-item-facts").textContent, "part of #830 · needs #836");
  for (const name of ["#12", "An idea"]) {
    assert.equal(treeOf(name), null);
    assert.equal(row(name).querySelectorAll("button").length, 0);
  }
  assert.equal(row("#12").querySelector(".tracker-item-facts").textContent, "pull request");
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
  assert.deepEqual(outline(treeOf("#860")), ["3 closed hidden"]);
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
    "#839 Docs | open",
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
  assert.ok(outline(treeOf("#835")).includes("#837 Parse trees | closed"));
  await setClosed(false);
  assert.equal(stored.get("p2pagents-board-closed"), "hidden");
  assert.deepEqual(outline(treeOf("#835")), ["#836 Parse needs | Todo", "1 closed hidden"]);
}

async function filterCases() {
  await open();
  assert.equal($('label[for="tracker-items-filter"]').textContent, "Filter");
  assert.equal(filter.getAttribute("type"), "search");
  assert.equal($(`#${filter.getAttribute("aria-describedby")}`).textContent,
    "Keeps the items and open sub-issues whose number or title has what you type.");

  // By title: the items that match, with their whole tree, and those with a sub-issue that
  // matches, with only it and what is above it; the counts follow.
  await setFilter("parse");
  assert.deepEqual(groups(), ["In progress (2)"]);
  assert.equal($("#tracker-items-status").textContent, "2 items match the filter.");
  assert.deepEqual(outline(treeOf("#830")), ["#835 Parser | In progress", "  #836 Parse needs | Todo"]);
  assert.ok(!treeOf("#830").hidden, "few enough matches show open");
  assert.deepEqual(outline(treeOf("#835")), ["#836 Parse needs | Todo", "1 closed hidden"]);

  // A closed sub-issue doesn't match while closed ones are hidden.
  await setFilter("Parse trees");
  assert.deepEqual(groups(), []);
  assert.equal(list.textContent, "No item or open sub-issue matches the filter.");
  assert.equal($("#tracker-items-status").textContent, "0 items match the filter.");

  // By number.
  await setFilter("#901");
  assert.deepEqual(groups(), ["Todo (2)"]);
  assert.deepEqual(outline(treeOf("#900")), ["#901 One | open · needs #902"]);
  assert.ok(row("#901"));
  await setFilter("finished");
  assert.deepEqual(groups(), ["All sub-issues done (1)"]);
  assert.equal($("#tracker-items-status").textContent, "1 item matches the filter.");

  // Cleared, everything is back.
  await setFilter("");
  assert.deepEqual(groups(), ["In progress (2)", "Todo (4)", "In review (1)", "No status (1)", "All sub-issues done (1)"]);
  assert.equal($("#tracker-items-status").textContent, "");
  assert.ok(treeOf("#830").hidden);
}

async function actionCases() {
  await open();
  // Plan it on an item whose issues need each other says why in its row, and the dialog stays.
  const loop = row("#900");
  await fire(loop.querySelector('button[aria-label="Plan #900"]'), "click");
  const error = loop.querySelector(".form-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.match(error.textContent, /^Can't plan #900: its issues need each other in a cycle \(#901 needs #902 and #902 needs #901\)/);
  assert.ok(dialog.open);

  // Plan it on the tree's item puts its plan in the composer: a step per open leaf, after
  // what it needs, on #any:<folder>; closed sub-issues left unread aren't said.
  await fire(row("#830").querySelector('button[aria-label="Plan #830"]'), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, composer);
  assert.deepEqual(composer.value.split("\n"), [
    "// 2 waves: #836, #851 → #838",
    "// Still open outside the plan: acme/lib#5, needed by #830",
    "// Left out: 1 sub-issue of #830 that wasn't read from GitHub; 2 sub-issues of #851, below the third level",
    "track: #830",
    "kind: bug",
    "i836 #any:app issue=#836 Parse needs",
    "i851 #any:app issue=#851 Deeper",
    "i838 after i836 #any:app issue=#838 Run",
  ]);
  assert.match(toasts.at(-1), /^A plan for #830/);

  // Draft with a model… opens Describe on the issue, with the same tree as context.
  await open();
  await fire(row("#830").querySelector('button[aria-label="Draft a plan for #830 with a model"]'), "click");
  assert.ok(!dialog.open);
  assert.equal(drafting, 1);
  assert.equal(draftIssue.value, "#830");
  const sent = vm.runInContext("draftTree", sandbox);
  assert.equal(sent.issue, "#830");
  assert.ok(sent.text.includes("- #838 Run (open), needs #836 (open), #834 (closed) and #13 (merged)"), sent.text);

  // An error shows in the dialog in the agent's words.
  answer = () => ({ status: 502, body: { error: "gh isn't signed in" } });
  await page.openTrackerItems();
  const shown = list.querySelector(".form-error");
  assert.equal(shown.getAttribute("role"), "alert");
  assert.equal(shown.textContent, "gh isn't signed in");
}

(async () => {
  await treeCases();
  await closedCases();
  await filterCases();
  await actionCases();
  console.log("ok: Board items shows each item on one line with its open sub-issues, hides closed ones unless switched on, groups done items, filters, and Plan it and Draft with a model… stay on the item");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
