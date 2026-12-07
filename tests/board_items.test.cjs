// Cases for Board items (openTrackerItems in ui/app.js, with ui/plan-tree.js and ui/menu.js),
// run by tests/ui.rs: the dialog as the page draws it (app.js's own $, el, api, externalLink
// and the Board items functions, on the small fake page of tests/fake-page.cjs) from a fake
// board that GET /api/tracker/items answers, and the plans in Tasks. Each item shows its
// sub-issue tree as nested lists, each issue with its status and what it needs. Plan it and
// Draft with a model… are on the item's own line, and each open sub-issue has its own Plan…
// menu; an issue is planned with its sub-issues only when they are one piece of work, and an
// issue a plan has says which. Sections: shown, subs, units, claims (none: all of them).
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
  ...["el", "api", "externalLink", "openTrackerItems", "trackerItemNode", "trackerTreeNode", "trackerSubNode",
    "trackerUnitNode", "trackerPlanMenu", "trackerPlanNote", "trackerPlanLink", "kindOfLabels",
    "planFromItem", "draftFromItem"].map(take)];
// A menu item closes its menu (the Popover API) before it acts.
Element.prototype.hidePopover = function hidePopover() {};

// ---------- the page ----------
const toasts = [];
let answer = () => assert.fail("no request was expected");
let drafting = 0;
const sandbox = {
  document, Node, HTMLElement: Element,
  Event: function Event(type) {
    return newEvent(type);
  },
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const { status = 200, body } = answer({ method: options.method ?? "GET", path: p });
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { peers: [{ capabilities: ["copilot"], shares: [{ name: "data" }, { name: "app" }] }], playbook: "x", tasks: [] },
  planText: { KINDS: [{ label: "bug", value: "bug" }] },
  openPlanDraft: () => { drafting += 1; },
  showPlanDraftIssueHint: () => {},
  console,
};
vm.createContext(sandbox);
vm.runInContext(fs.readFileSync(path.join(ui, "plan-tree.js"), "utf8"), sandbox, { filename: "plan-tree.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "menu.js"), "utf8"), sandbox, { filename: "menu.js" });
vm.runInContext(`"use strict";\n${helpers.join("\n")}`, sandbox, { filename: "app.js" });
const page = vm.runInContext("({ openTrackerItems })", sandbox);

mount(index, "dialog", 'id="tracker-items-dialog"');
const composer = new Element("textarea");
composer.id = "composer-input";
const draftIssue = new Element("input");
draftIssue.id = "plan-draft-issue";
document.body.append(composer, draftIssue);
const dialog = $("#tracker-items-dialog");
$("#tracker-items-close").addEventListener("click", () => dialog.close());

// ---------- the fake board: GET /api/tracker/items' shapes ----------
const url = (n) => `https://github.com/acme/app/issues/${n}`;
const sub = (number, title, extra = {}) => ({
  number, title, state: "open", status: null, url: url(number), repo: null, children: [], more_children: 0, ...extra,
});
const need = (number, extra = {}) => ({ number, repo: null, source: "body", title: null, state: null, url: null, ...extra });
const item = (number, title, extra = {}) => ({
  kind: "issue", number, title, url: number ? url(number) : null, open: true, repo: null, status: "Todo", agent: null,
  assignees: [], parent: null, sub_issues: null, pull_requests: [], labels: [], children: [], more_children: 0, needs: [],
  ...extra,
});
const board = () => ({
  board: { title: "Roadmap" },
  repo: "acme/app",
  notes: [],
  items: [
    item(830, "Ship the tracker", {
      status: "In progress", sub_issues: [1, 6], more_children: 3, labels: ["bug"],
      needs: [need(5, { repo: "acme/lib", source: "blocked_by", state: "open" }), need(12, { state: "closed" })],
      children: [
        sub(835, "Parser", { status: "In progress", children: [sub(836, "Parse needs", { status: "Todo" }),
          sub(837, "Parse trees", { state: "closed", status: "Done" })] }),
        sub(838, "Run", { status: "Todo" }),
        sub(839, "Docs", { children: [sub(850, "Deep", { children: [sub(851, "Deeper", { more_children: 2 })] })] }),
      ],
    }),
    item(835, "Parser", { status: "In progress", parent: 830, sub_issues: [1, 2],
      children: [sub(836, "Parse needs", { status: "Todo" }), sub(837, "Parse trees", { state: "closed", status: "Done" })] }),
    item(838, "Run", { parent: 830, needs: [need(836, { source: "blocked_by", state: "open" })] }),
    item(839, "Docs", { parent: 830, needs: [need(838)] }),
    item(900, "Loop", { sub_issues: [0, 2], children: [sub(901, "One"), sub(902, "Two")] }),
    item(901, "One", { parent: 900, needs: [need(902)] }),
    item(902, "Two", { parent: 900, needs: [need(901)] }),
    item(12, "Fix it", { kind: "pull_request", status: "In review" }),
    item(null, "An idea", { kind: "draft", status: null }),
    item(840, "Gone", { open: false, status: "Done" }),
  ],
});

const list = $("#tracker-items");
const row = (n) => list.querySelectorAll("li.tracker-item")
  .find((r) => r.querySelector(".task-top").children[0].textContent.startsWith(n));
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
/// The tree item of issue `ref` under `root`, and its own line.
const nodeOf = (root, ref) => root.querySelectorAll("li.tracker-node")
  .find((li) => li.querySelector(".tracker-node-line").children[0].textContent.startsWith(`${ref} `));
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
    assert.equal(r.path, "/api/tracker/items");
    return { body: make() };
  };
  await page.openTrackerItems();
  assert.ok(dialog.open);
}

async function treeCases() {
  await open();
  assert.match($("#tracker-items-desc").textContent,
    /^9 open items on Roadmap\. Each issue shows its sub-issues, three levels down, with their status and what they need\./);
  assert.deepEqual(list.querySelectorAll(".tracker-group h3").map((h) => h.textContent),
    ["In progress (2)", "Todo (5)", "In review (1)", "No status (1)"]);

  // The item's own line keeps Plan it and Draft with a model…; its facts say what it needs,
  // the done ones with their state.
  const epic = row("#830");
  const top = epic.querySelector(".task-top");
  assert.deepEqual(top.querySelectorAll("button").map((b) => b.textContent), ["Plan it", "Draft with a model…"]);
  assert.equal(epic.querySelector("p.muted").textContent, "1 of 6 sub-issues done · needs acme/lib#5 and #12 (closed)");

  // Its tree: nested lists, three levels down, each issue a link with its status on the board
  // (or open or closed) and what it needs (from the board's item for it), and what isn't shown.
  const tree = epic.querySelector("ul.tracker-tree");
  assert.equal(tree.getAttribute("aria-label"), "Sub-issues of #830");
  assert.deepEqual(outline(tree), [
    "#835 Parser | In progress",
    "  #836 Parse needs | Todo",
    "  #837 Parse trees | closed",
    "#838 Run | Todo · needs #836",
    "#839 Docs | open · needs #838",
    "  #850 Deep | open",
    "    #851 Deeper | open",
    "      2 more sub-issues below the third level, not shown",
    "3 more sub-issues not read from GitHub",
  ]);
  assert.equal(tree.querySelectorAll("li.closed").length, 1, "a closed sub-issue looks done");
  assert.ok(tree.querySelectorAll("li.closed")[0].textContent.startsWith("#837"));

  // Keyboard: each issue is a link, reached by Tab in tree order, each open one followed by
  // its Plan… menu button, named for it (subCases); none taken out of the tab order but the
  // menus' own items, which arrow keys move between.
  const links = tree.querySelectorAll("a");
  assert.deepEqual(links.map((a) => a.textContent),
    ["#835 Parser", "#836 Parse needs", "#837 Parse trees", "#838 Run", "#839 Docs", "#850 Deep", "#851 Deeper"]);
  for (const a of links) {
    assert.match(a.getAttribute("href"), /^https:\/\/github\.com\/acme\/app\/issues\/\d+$/);
    assert.equal(a.getAttribute("target"), "_blank");
    assert.equal(a.getAttribute("rel"), "noopener");
    assert.equal(a.getAttribute("aria-label"), `${a.textContent} (opens a new tab)`);
  }
  assert.equal(list.querySelectorAll("[tabindex]:not([role=menuitem])").length, 0);
  assert.deepEqual(tree.querySelectorAll("button[aria-haspopup=menu]").map((b) => b.getAttribute("aria-label")),
    ["Plan #835", "Plan #836", "Plan #838", "Plan #839", "Plan #850", "Plan #851"]);
  assert.equal(list.querySelectorAll("[role=tree]").length, 0, "nested lists, not a half-made ARIA tree");

  // A sub-issue on the board shows its own tree too; a pull request and a draft have none, nor
  // Plan it; a closed item isn't listed.
  assert.deepEqual(outline(row("#835").querySelector("ul.tracker-tree")), ["#836 Parse needs | Todo", "#837 Parse trees | closed"]);
  assert.equal(row("#838").querySelector("ul.tracker-tree"), null);
  assert.equal(row("#838").querySelector("p.muted").textContent, "part of #830 · needs #836");
  for (const name of ["#12", "An idea"]) {
    assert.equal(row(name).querySelector("ul.tracker-tree"), null);
    assert.equal(row(name).querySelectorAll("button").length, 0);
  }
  assert.equal(row("#840"), undefined);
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
  // what it needs, on #any:<folder>.
  await fire(row("#830").querySelector('button[aria-label="Plan #830"]'), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, composer);
  assert.deepEqual(composer.value.split("\n"), [
    "// 3 waves: #836 → #838 → #851",
    "// Still open outside the plan: acme/lib#5, needed by #830",
    "// Left out: 3 sub-issues of #830 that weren't read from GitHub; 2 sub-issues of #851, below the third level",
    "track: #830",
    "kind: bug",
    "i836 #any:app issue=#836 Parse needs",
    "i838 after i836 #any:app issue=#838 Run",
    "i851 after i838 #any:app issue=#851 Deeper",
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
  assert.ok(sent.text.includes("- #838 Run (open), needs #836 (open)"), sent.text);

  // An error shows in the dialog in the agent's words.
  answer = () => ({ status: 502, body: { error: "gh isn't signed in" } });
  await page.openTrackerItems();
  const shown = list.querySelector(".form-error");
  assert.equal(shown.getAttribute("role"), "alert");
  assert.equal(shown.textContent, "gh isn't signed in");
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
  assert.equal(ownLine(nodeOf(epic, "#837")).querySelector("button"), null);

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
  assert.deepEqual(row("#830").querySelector(".task-top").querySelectorAll("button").map((b) => b.textContent),
    ["Plan it", "Draft with a model…"]);
  assert.equal(row("#830").querySelector(".tracker-plan-note"), null);
  await open(parents);
  assert.ok(row("#1300").querySelector('button[aria-label="Plan #1300"]'), "a chain through a third issue is one unit");

  // Unconnected ones are separate pieces of work: no Plan it on the parent, and its line
  // says so; each has its own Plan….
  const apart = row("#1203");
  assert.equal(apart.querySelector(".task-top").querySelectorAll("button").length, 0);
  const why = apart.querySelector("p.tracker-plan-note");
  assert.equal(why.textContent, "Its 3 open sub-issues are separate pieces of work: plan each one.");
  assert.equal(apart.querySelectorAll(".tracker-unit").length, 0);
  assert.deepEqual(apart.querySelector("ul.tracker-tree").querySelectorAll("button[aria-haspopup=menu]").map((b) => b.getAttribute("aria-label")),
    ["Plan #1204", "Plan #1208", "Plan #1210"]);

  // Those that need one another show next to each other as one group, with one Plan it for
  // the group, which plans just them under their parent.
  const feature = row("#1150");
  assert.equal(feature.querySelector(".task-top").querySelectorAll("button").length, 0);
  assert.equal(feature.querySelector("p.tracker-plan-note").textContent,
    "Its 3 open sub-issues are 2 separate pieces of work: plan each one.");
  assert.deepEqual(outline(feature.querySelector("ul.tracker-tree")), [
    "[One piece of work: #1153 and #1154 need one another | Plan it]",
    "  #1153 Model | open",
    "  #1154 View | open · needs #1153",
    "#1155 Docs | open",
    "#1156 Old | closed",
  ]);
  const group = feature.querySelector("li.tracker-unit");
  assert.equal(group.querySelector("ul.tracker-tree").getAttribute("aria-label"), "#1153 and #1154, one piece of work");
  await fire(group.querySelector('button[aria-label="Plan #1153 and #1154 together"]'), "click");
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
  // On the board, the item a plan has gets no Plan it either.
  assert.equal(row("#1264").querySelectorAll("button").length, 0);
  assert.equal(row("#1264").querySelector("p.tracker-plan-note").textContent, "plan 443 works on it");

  // One whose plan failed or was cancelled can be planned again, and says so.
  assert.equal(said("#1270").textContent, "plan 408 failed on it");
  assert.equal(said("#1272").textContent, "plan 409 was cancelled on it");
  assert.ok(menu("#1270") && menu("#1272"));
  // The parent counts only what no plan has.
  assert.equal(container.querySelector("p.tracker-plan-note").textContent,
    "Its 2 open sub-issues that no plan has are separate pieces of work: plan each one.");

  // A parent's Plan it leaves out what a plan has, and says so.
  await fire(row("#1280").querySelector('button[aria-label="Plan #1280"]'), "click");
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

const sections = {
  shown: async () => {
    await treeCases();
    await actionCases();
  },
  subs: subCases,
  units: unitCases,
  claims: claimCases,
};
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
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
