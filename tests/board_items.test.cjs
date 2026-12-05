// Cases for Board items (openTrackerItems in ui/app.js, with ui/plan-tree.js), run by
// tests/ui.rs: the dialog as the page draws it (app.js's own $, el, api, externalLink and
// the Board items functions, on the small fake page of tests/fake-page.cjs) from a fake
// board that GET /api/tracker/items answers. Each item shows its sub-issue tree as nested
// lists, each issue with its status and what it needs; Plan it and Draft with a model…
// stay on the item's own line.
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
  ...["el", "api", "externalLink", "openTrackerItems", "trackerItemNode", "trackerTreeNode", "kindOfLabels",
    "planFromItem", "draftFromItem"].map(take)];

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
  state: { peers: [{ capabilities: ["copilot"], shares: [{ name: "data" }, { name: "app" }] }], playbook: "x" },
  planText: { KINDS: [{ label: "bug", value: "bug" }] },
  openPlanDraft: () => { drafting += 1; },
  showPlanDraftIssueHint: () => {},
  console,
};
vm.createContext(sandbox);
vm.runInContext(fs.readFileSync(path.join(ui, "plan-tree.js"), "utf8"), sandbox, { filename: "plan-tree.js" });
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

async function treeCases() {
  await open();
  assert.match($("#tracker-items-desc").textContent,
    /^8 open items on Roadmap\. Each issue shows its sub-issues, three levels down, with their status and what they need\./);
  assert.deepEqual(list.querySelectorAll(".tracker-group h3").map((h) => h.textContent),
    ["In progress (2)", "Todo (4)", "In review (1)", "No status (1)"]);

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
    "#839 Docs | open",
    "  #850 Deep | open",
    "    #851 Deeper | open",
    "      2 more sub-issues below the third level, not shown",
    "3 more sub-issues not read from GitHub",
  ]);
  assert.equal(tree.querySelectorAll("li.closed").length, 1, "a closed sub-issue looks done");
  assert.ok(tree.querySelectorAll("li.closed")[0].textContent.startsWith("#837"));

  // Keyboard: each issue is a link, reached by Tab in tree order, none taken out of it; no
  // actions inside the tree (they stay on the item's line).
  const links = tree.querySelectorAll("a");
  assert.deepEqual(links.map((a) => a.textContent),
    ["#835 Parser", "#836 Parse needs", "#837 Parse trees", "#838 Run", "#839 Docs", "#850 Deep", "#851 Deeper"]);
  for (const a of links) {
    assert.match(a.getAttribute("href"), /^https:\/\/github\.com\/acme\/app\/issues\/\d+$/);
    assert.equal(a.getAttribute("target"), "_blank");
    assert.equal(a.getAttribute("rel"), "noopener");
    assert.equal(a.getAttribute("aria-label"), `${a.textContent} (opens a new tab)`);
  }
  assert.equal(list.querySelectorAll("[tabindex]").length, 0);
  assert.equal(list.querySelectorAll(".tracker-tree button").length, 0);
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
    "// 2 waves: #836, #851 → #838",
    "// Still open outside the plan: acme/lib#5, needed by #830",
    "// Left out: 3 sub-issues of #830 that weren't read from GitHub; 2 sub-issues of #851, below the third level",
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
  assert.ok(sent.text.includes("- #838 Run (open), needs #836 (open)"), sent.text);

  // An error shows in the dialog in the agent's words.
  answer = () => ({ status: 502, body: { error: "gh isn't signed in" } });
  await page.openTrackerItems();
  const shown = list.querySelector(".form-error");
  assert.equal(shown.getAttribute("role"), "alert");
  assert.equal(shown.textContent, "gh isn't signed in");
}

(async () => {
  await treeCases();
  await actionCases();
  console.log("ok: Board items shows each item's sub-issue tree with statuses and needs, and Plan it and Draft with a model… stay on the item");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
