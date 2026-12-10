// A plan card (#1171): `node tests/plan_card.test.cjs overlaps` checks that several overlaps
// show as one warning line whose Details list each with Run after it; `issue` checks that the
// card names the plan's own issue and its plan record apart; `project` (#1158) checks that a
// project plan's card groups its pull requests by repository in the order they merge.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.on = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(type, handler) { this.on[type] = handler; }
}

const context = Object.assign(loadApp({}), {
  Node,
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  state: { projects: [] },
  taskStatusText: (s) => ({ running: "Running", waiting: "Waiting", done: "Done" })[s.status],
  showStep: (id) => context.shown.push(id),
  shown: [],
});
// The page loads ui/plan-text.js before app.js: a card's links tell a GitHub issue from a work
// item in Azure Boards with it.
vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "plan-text.js"), "utf8"), context, { filename: "plan-text.js" });
const card = vm.runInContext(
  ["const waitRequests = new Map();", "const openOverlaps = new Set();",
    "({ parts: planWaitParts, issues: planIssueLinks, pulls: planPullGroups, openOverlaps })"].join(eol), context);

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const all = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => all(c, test))];
const direct = (node) => node.text + node.children.filter((c) => c.tag === null).map((c) => c.text).join("");

const cases = {
  overlaps() {
    // Plan 290 (#1168): plan 241 names ui/app.css and the guidelines; plan 284's open pull
    // request #1167 changes ui/app.css for sure, so that file comes first.
    const overlaps = [
      { files: ["docs/ux-guidelines.md", "ui/app.css"], plan: 241, wait: "plan 241",
        message: "This plan changes docs/ux-guidelines.md, ui/app.css, like plan 241 (Guidelines)" },
      { files: ["ui/app.css"], plan: 284, pull: 1167, wait: "plan 284", sure: { "ui/app.css": 1 },
        message: "This plan changes ui/app.css, like plan 284 (open pull request #1167)" },
      { files: ["README.md"], pull: 1090,
        message: "This plan changes README.md, like open pull request #1090 (Docs)" },
    ];
    const parts = card.parts(290, [{ id: 1, plan: 290, status: "waiting", paused: { overlaps } }]);
    assert.equal(parts.length, 1, "one part, not a row per overlap");
    const [box] = parts;
    const line = box.children[0];
    assert.equal(line.tag, "p");
    assert.equal(find(line, (n) => n.className === "badge warn").textContent, "Warning");
    assert.equal(line.textContent,
      "WarningShares files with 2 plans and 1 pull request: ui/app.css (plan 284, #1167; plan 241), "
      + "docs/ux-guidelines.md (plan 241), README.md (#1090). Both run: their pull requests may conflict.");
    assert.equal(find(line, (n) => n.tag === "button"), undefined, "no Run after it on the line");

    // Details: what Run after it does, and each overlap with it (not for a pull request the
    // plan can't wait for).
    const details = box.children[1];
    assert.equal(details.tag, "details");
    assert.equal(details.attrs.open, undefined, "closed at first");
    assert.equal(details.children[0].tag, "summary");
    assert.equal(details.children[0].textContent, "Details");
    assert.ok(direct(details.children[1]).includes(
      "Run after it holds this plan's steps that haven't started until that plan or pull request has merged"));
    const rows = all(details, (n) => n.tag === "li");
    assert.equal(rows.length, 3);
    assert.ok(rows[1].textContent.startsWith("This plan changes ui/app.css, like plan 284 (open pull request #1167)."));
    const buttons = rows.map((row) => find(row, (n) => n.tag === "button"));
    assert.deepEqual(buttons.map((b) => b?.textContent), ["Run after it", "Run after it", undefined]);
    assert.equal(buttons[1].attrs["aria-label"], "Run after it: wait for plan 284");
    assert.equal(buttons[1].attrs.title, "No step that hasn't started starts until plan 284 has merged");

    // Opened, it stays open when the card is drawn again.
    details.open = true;
    details.on.toggle();
    const again = card.parts(290, [{ id: 1, plan: 290, status: "waiting", paused: { overlaps } }]);
    assert.equal(again[0].children[1].attrs.open, "");
    assert.ok(card.openOverlaps.has(290));

    // A single overlap reads as one too.
    const one = card.parts(7, [{ id: 2, plan: 7, status: "waiting", paused: { overlaps: [overlaps[2]] } }]);
    assert.ok(one[0].children[0].textContent.startsWith("WarningShares files with 1 pull request: README.md (#1090)."));
    return "several overlaps show as one line; Details lists each with Run after it";
  },

  issue() {
    const record = { number: 996, url: "https://github.com/acme/app/issues/996" };
    const own = { number: 1168, url: "https://github.com/acme/app/issues/1168" };
    const sub = { number: 1200, url: "https://github.com/acme/app/issues/1200" };
    // Plan 290: its step names #1168 (issue=); the boss keeps its record in #996 (track:).
    const links = card.issues([
      { step: "review", issue: sub, plan_issue: record },
      { step: "fix", issue: own, plan_issue: record, shape: { named_issue: true } },
    ]).filter(Boolean);
    assert.deepEqual(Array.from(links, (a) => a.textContent), ["Issue #1168", "Plan record #996"]);
    assert.equal(links[0].attrs.href, own.url);
    assert.equal(links[1].attrs.href, record.url);
    // Each named with what it says first, then what it is.
    assert.equal(links[0].attrs["aria-label"], "Issue #1168: the issue this plan is for, on GitHub (opens a new tab)");
    assert.equal(links[1].attrs["aria-label"], "Plan record #996: the issue where the boss keeps the plan's record, on GitHub (opens a new tab)");
    // A plan without an issue of its own: its run's issue is its Issue, as before.
    const plain = card.issues([{ step: "a", issue: sub, plan_issue: record }]).filter(Boolean);
    assert.deepEqual(Array.from(plain, (a) => a.textContent), ["Issue #996"]);
    assert.equal(plain[0].attrs["aria-label"], "Issue #996: the plan's issue, on GitHub (opens a new tab)");
    // Untracked: none.
    assert.equal(card.issues([{ step: "a" }]).length, 0);
    return "a plan card names its own issue and its plan record apart";
  },

  project() {
    // Project shop: its changes land in acme/infra, then acme/api, then acme/web.
    context.state.projects = [{
      name: "shop", tracker: "acme/api",
      repos: ["acme/infra", "acme/api", "acme/web"].map((repo) => ({ repo, folders: [] })),
    }];
    const shape = (repo) => ({ project: "shop", repo });
    const pull = (number, repo) => ({ number, url: `https://github.com/${repo}/pull/${number}` });
    // As the plan lists them: the web app's first, then the API's and the infrastructure's.
    const steps = [
      { id: 11, step: "web", status: "done", shape: shape("acme/web") },
      { id: 12, step: "web-pr", status: "waiting", pull_request: true, shape: shape("acme/web") },
      { id: 13, step: "api", status: "done", shape: shape("acme/api") },
      { id: 14, step: "api-pr", status: "running", pull_request: true, shape: shape("acme/api"),
        pull: pull(41, "acme/api"), progress: { merge_queue: "1st in the merge queue for acme/api" } },
      { id: 15, step: "infra-pr", status: "done", pull_request: true, shape: shape("acme/infra"),
        pull: pull(7, "acme/infra") },
    ];
    const box = card.pulls(steps);
    assert.equal(box.children[0].textContent, "Project shop: its pull requests by repository, in the order they merge");
    // Each repository's pull requests under it, in the order the project's changes land.
    const repos = box.children[1].children;
    assert.deepEqual(repos.map((li) => li.children[0].textContent), ["acme/infra", "acme/api", "acme/web"]);
    assert.deepEqual(repos.map((li) => li.children[1].children.map((row) => row.textContent)), [
      ["Step infra-pr · Done · #7"],
      ["Step api-pr · Running · #41 · 1st in the merge queue for acme/api"],
      ["Step web-pr · Waiting"],
    ]);
    const link = find(repos[1], (n) => n.attrs.target === "_blank");
    assert.equal(link.attrs.href, "https://github.com/acme/api/pull/41");
    // A step's name shows it on the card.
    const step = find(repos[2], (n) => n.tag === "a");
    step.on.click({ preventDefault() {} });
    assert.deepEqual(context.shown, [12]);

    // A repository the project doesn't list (it changed since) comes last; a plan outside a
    // project, or with no pull request step, has no such part.
    const moved = [{ ...steps[1], shape: shape("acme/old") }, steps[3]];
    assert.deepEqual(card.pulls(moved).children[1].children.map((li) => li.children[0].textContent), ["acme/api", "acme/old"]);
    assert.equal(card.pulls(steps.map(({ shape: _, ...s }) => s)), null);
    assert.equal(card.pulls([steps[0], steps[2]]), null);
    return "a project plan's card groups its pull requests by repository in the order they merge";
  },
};

const which = process.argv[2];
assert.ok(cases[which], `say which case to run: ${Object.keys(cases).join(" or ")}`);
console.log(`ok: ${cases[which]()}`);
