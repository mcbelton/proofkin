// Cases for Plan it on a board item (ui/plan-tree.js): the plan from an issue's open
// sub-issue tree and what its issues need, and the same tree and needs as text for Draft
// with a model…. tests/ui.rs runs each section with node: steps, notes, limits, draft
// (none: all of them).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

// Loaded the way the page loads it: a classic script, in a context of its own.
const code = fs.readFileSync(path.join(__dirname, "..", "ui", "plan-tree.js"), "utf8");
const planTree = vm.runInNewContext(`${code}\n;planTree`, {});

const repo = "acme/app";
const target = "#any:app";
// GET /api/tracker/items' shapes: a sub-issue, an item on the board, a need.
const sub = (number, title, children = [], more = 0, state = "open") =>
  ({ number, title, state, status: null, url: null, repo: null, children, more_children: more });
const need = (number, extra = {}) => ({ number, repo: null, source: "body", title: null, state: null, url: null, ...extra });
const item = (number, title, extra = {}) => ({
  kind: "issue", number, title, url: null, open: true, repo: null, status: "Todo", agent: null,
  assignees: [], parent: null, sub_issues: null, pull_requests: [], labels: [],
  children: [], more_children: 0, needs: [], ...extra,
});
// Plain values of this realm, for deepEqual.
const plan = (root, all = [root], opts = {}) => {
  const made = planTree.plan(root, all, { repo, target, ...opts });
  return { ...made, ...JSON.parse(JSON.stringify({ error: made.error, waves: made.waves?.map((w) => w.map((s) => s.number)), notes: made.notes })) };
};

function steps() {
  // A step per open issue at the bottom of the open tree: #835 is worked through its open
  // sub-issues, closed #834 and #841 (with its open sub-issue) are not.
  const epic = item(830, "Ship the tracker", {
    children: [
      sub(835, "Parser", [sub(836, "Parse needs"), sub(837, "Parse trees"), sub(834, "Old parser", [], 0, "closed")]),
      sub(840, "Docs"),
      sub(841, "Retired", [sub(842, "Never done")], 0, "closed"),
      { ...sub(5, "Library support"), repo: "acme/lib" },
    ],
  });
  assert.equal(plan(epic).text, [
    "// 1 wave: #836, #837, #840, acme/lib#5",
    "track: #830",
    "i836 #any:app issue=#836 Parse needs",
    "i837 #any:app issue=#837 Parse trees",
    "i840 #any:app issue=#840 Docs",
    "i5-lib #any:app issue=acme/lib#5 Library support",
  ].join("\n"));

  // `after` from what each issue needs: GitHub's blocked-by and "Needs #N" alike; what an
  // issue needs, the issues under it need too; needing an issue with open sub-issues waits
  // for all of them. Siblings that need nothing of each other run in the same wave.
  const tree = item(830, "Ship the tracker", {
    children: [sub(836, "Parse"), sub(837, "Check"), sub(838, "Run"), sub(835, "Show", [sub(839, "Docs"), sub(840, "UI")]),
      sub(843, "Release")],
  });
  const all = [tree,
    item(838, "Run", { parent: 830, needs: [need(836, { source: "blocked_by", state: "open" }), need(837)] }),
    item(835, "Show", { parent: 830, needs: [need(838)] }),
    item(843, "Release", { parent: 830, needs: [need(835)] })];
  let made = plan(tree, all);
  assert.equal(made.text, [
    "// 4 waves: #836, #837 → #838 → #839, #840 → #843",
    "track: #830",
    "i836 #any:app issue=#836 Parse",
    "i837 #any:app issue=#837 Check",
    "i838 after i836,i837 #any:app issue=#838 Run",
    "i839 after i838 #any:app issue=#839 Docs",
    "i840 after i838 #any:app issue=#840 UI",
    "i843 after i839,i840 #any:app issue=#843 Release",
  ].join("\n"));
  assert.deepEqual(made.waves, [[836, 837], [838], [839, 840], [843]]);

  // Needs that order nothing: a closed issue of the tree, the issue above it, an issue
  // under the one that needs it, and the item's own sub-issue.
  const quiet = item(830, "Ship", {
    children: [sub(835, "Show", [sub(839, "Docs"), sub(840, "UI")]), sub(836, "Parse"), sub(834, "Done", [], 0, "closed")],
    needs: [need(836)],
  });
  made = plan(quiet, [quiet,
    item(839, "Docs", { needs: [need(834), need(835), need(830)] }),
    item(835, "Show", { needs: [need(840)] })]);
  assert.ok(made.steps.every((s) => s.after.length === 0));
  assert.equal(made.notes[0], "1 wave: #839, #840, #836");

  // Without open sub-issues: one step on the item, tracked under its parent, of the kind
  // its labels say; a task plan names the main tracker.
  const one = item(7, "Crash on start", { parent: 3, children: [sub(8, "Record it", [], 0, "closed")] });
  assert.equal(plan(one, [one], { kind: "bug" }).text,
    "// 1 wave: #7\ntrack: #3\nkind: bug\ndo #any:app issue=#7 Crash on start");
  assert.equal(plan({ ...one, parent: null }, [], { kind: "task", target: "#any" }).text,
    "// 1 wave: #7\ntracker: acme/app\nkind: task\ndo #any issue=#7 Crash on start");
}

function notes() {
  // Needs outside the plan that are still open, with the issues that need them: on the
  // board (open), looked up (open, or not found), in the tracker's repository named in
  // full; closed and merged ones are done, and a needed issue's sub-issues answer for it.
  const epic = item(830, "Ship", {
    children: [sub(836, "Parse"), sub(837, "Check"), sub(845, "Retired", [sub(846, "Left open")], 0, "closed")],
    needs: [need(5, { repo: "acme/lib", state: "open" }), need(6, { repo: "acme/lib", state: "merged" })],
  });
  const all = [epic,
    item(836, "Parse", { needs: [need(12), need(13, { state: "closed" }), need(846)] }),
    item(837, "Check", { needs: [need(14, { repo: "acme/app" }), need(12), need(15)] }),
    item(12, "Upgrade gh"),
    item(15, "Done already", { open: false })];
  const made = plan(epic, all);
  assert.deepEqual(made.text.split("\n").slice(0, 3), [
    "// 1 wave: #836, #837",
    "// Still open outside the plan: #12, needed by #836 and #837; #846, needed by #836; acme/lib#5, needed by #830; #14, needed by #837",
    "track: #830",
  ]);
  // One step's open needs, said for a plan of one step.
  const one = item(7, "Crash", { needs: [need(12)] });
  assert.equal(plan(one, [one, item(12, "Upgrade gh")]).text,
    "// 1 wave: #7\n// Still open outside the plan: #12, needed by #7\ndo #any:app issue=#7 Crash");
}

function limits() {
  // A cycle is refused, naming the issues and what each needs, even through the issue above.
  const pair = item(830, "Ship", { children: [sub(836, "Parse"), sub(837, "Check")] });
  assert.deepEqual(plan(pair, [pair, item(836, "Parse", { needs: [need(837)] }), item(837, "Check", { needs: [need(836)] })]), {
    error: "Can't plan #830: its issues need each other in a cycle (#836 needs #837 and #837 needs #836). Change what one of them needs on GitHub, then plan it again.",
  });
  const around = item(830, "Ship", { children: [sub(838, "Run"), sub(835, "Show", [sub(839, "Docs")]), sub(850, "Bench")] });
  const loop = plan(around, [around, item(835, "Show", { needs: [need(838)] }), item(838, "Run", { needs: [need(850)] }),
    item(850, "Bench", { needs: [need(839)] })]);
  assert.match(loop.error, /^Can't plan #830: its issues need each other in a cycle \(/);
  for (const said of ["#835 needs #838", "#838 needs #850", "#850 needs #839"]) assert.ok(loop.error.includes(said), loop.error);

  // At most 20 steps, those that run first: a step whose need is left out is left out too.
  const kids = Array.from({ length: 25 }, (_, n) => sub(101 + n, `Part ${n + 1}`));
  const wide = item(100, "Many parts", { children: kids });
  const made = plan(wide, [wide, item(101, "Part 1", { needs: [need(125)] })]);
  assert.equal(made.steps.length, 20);
  assert.deepEqual([...made.steps.map((s) => s.node.number)], Array.from({ length: 20 }, (_, n) => 102 + n));
  const kept = new Set(made.steps.map((s) => s.id));
  assert.ok(made.steps.every((s) => s.after.every((id) => kept.has(id))));
  assert.equal(made.notes.at(-1), "Left out: #122, #123, #124, #125 and #101: a plan from an issue has at most 20 steps");
  // Many left out are counted past the first ten.
  const many = item(100, "Many", { children: Array.from({ length: 35 }, (_, n) => sub(201 + n, `P${n}`)) });
  assert.match(plan(many).notes.at(-1), /^Left out: #221, #222, .*, #230 and 5 more: a plan from an issue has at most 20 steps$/);

  // At most three levels: an issue on the third level with sub-issues is a step of its
  // own, and those below it and those GitHub wasn't asked for are said.
  const deep = item(830, "Ship", {
    more_children: 60,
    children: [sub(831, "One", [sub(832, "Two", [sub(833, "Three", [], 4)])]),
      sub(834, "Late", [], 7)],
  });
  const fourth = item(830, "Ship", { children: [sub(831, "One", [sub(832, "Two", [sub(833, "Three", [sub(899, "Four")])])])] });
  assert.equal(plan(deep).text, [
    "// 1 wave: #833, #834",
    "// Left out: 60 sub-issues of #830 that weren't read from GitHub; 4 sub-issues of #833, below the third level; 7 sub-issues of #834 that weren't read from GitHub",
    "track: #830",
    "i833 #any:app issue=#833 Three",
    "i834 #any:app issue=#834 Late",
  ].join("\n"));
  assert.deepEqual(plan(fourth).notes, ["1 wave: #833", "Left out: 1 sub-issue of #833, below the third level"]);
}

function draft() {
  // Draft with a model… gets the tree, what each issue needs and what Plan it would make.
  const epic = item(830, "Ship the tracker", {
    children: [sub(835, "Parser", [sub(836, "Parse needs"), sub(834, "Old", [], 0, "closed")], 2), sub(838, "Run")],
    needs: [need(5, { repo: "acme/lib", state: "open" })],
  });
  const all = [epic, item(838, "Run", { needs: [need(836), need(834), need(12)] }), item(12, "Upgrade gh", { open: false })];
  assert.equal(planTree.outline(epic, all, { repo }), [
    "#830 Ship the tracker (open), needs acme/lib#5 (open)",
    "- #835 Parser (open; 2 more sub-issues not listed)",
    "  - #836 Parse needs (open)",
    "  - #834 Old (closed)",
    "- #838 Run (open), needs #836 (open), #834 (closed) and #12 (closed)",
    "",
    "Plan it would make 2 steps: 2 waves: #836 → #838. Still open outside the plan: acme/lib#5, needed by #830. "
      + "Left out: 2 sub-issues of #835 that weren't read from GitHub.",
  ].join("\n"));
  // A cycle is said as Plan it says it; long trees and titles are cut.
  const pair = item(830, "Ship", { children: [sub(836, "Parse"), sub(837, "Check")] });
  const cycle = planTree.outline(pair, [pair, item(836, "Parse", { needs: [need(837)] }), item(837, "Check", { needs: [need(836)] })], { repo });
  assert.match(cycle, /\n\nCan't plan #830: its issues need each other in a cycle \(#836 needs #837 and #837 needs #836\)/);
  const big = item(1, "x".repeat(400), { children: Array.from({ length: 200 }, (_, n) => sub(2 + n, "Part")) });
  const lines = planTree.outline(big, [big], { repo }).split("\n");
  assert.equal(lines[0], `#1 ${"x".repeat(149)}… (open)`);
  assert.equal(lines[150], "… and 51 more issues");
}

function units() {
  // How an issue's open sub-issues split into units of work by what they need, as Board
  // items offers Plan it on the issue only when they are one.
  const of = (root, all = [root], claimed = null) =>
    JSON.parse(JSON.stringify(planTree.units(root, all, { repo, claimed })));
  // One open sub-issue (a closed one doesn't count) is one unit; none, no units.
  const single = item(1, "One", { children: [sub(2, "Only"), sub(3, "Done", [], 0, "closed")] });
  assert.deepEqual(of(single), [["#2"]]);
  assert.deepEqual(of(item(1, "Leaf")), []);
  // Unconnected ones are several, in tree order, and needing the same issue outside them
  // connects nothing.
  const apart = item(10, "Apart", { children: [sub(11, "A"), sub(12, "B"), sub(13, "C")] });
  assert.deepEqual(of(apart, [apart, item(11, "A", { needs: [need(99)] }), item(13, "C", { needs: [need(99)] })]),
    [["#11"], ["#12"], ["#13"]]);
  // Those that need one another are one, in either direction; the rest stay apart.
  const pair = item(10, "Pair", { children: [sub(11, "A"), sub(12, "B"), sub(13, "C")] });
  assert.deepEqual(of(pair, [pair, item(13, "C", { needs: [need(11, { source: "blocked_by" })] })]), [["#11", "#13"], ["#12"]]);
  // A chain through a third issue is one unit: #13 needs #12, which needs #11.
  const chain = item(10, "Chain", { children: [sub(11, "A"), sub(12, "B"), sub(13, "C")] });
  assert.deepEqual(of(chain, [chain, item(12, "B", { needs: [need(11)] }), item(13, "C", { needs: [need(12)] })]),
    [["#11", "#12", "#13"]]);
  // So is one through the sub-issues under them: #12's sub-issue #20 needs #11's #21.
  const deep = item(10, "Deep", { children: [sub(11, "A", [sub(21, "A1")]), sub(12, "B", [sub(20, "B1")])] });
  assert.deepEqual(of(deep, [deep, item(20, "B1", { needs: [need(21)] })]), [["#11", "#12"]]);

  // What plans have (planTree.claims, from the steps in Tasks) is left out: an issue a
  // running plan works on, and one a run made for its step, even if it connected others.
  const url = (n) => `https://github.com/acme/app/issues/${n}`;
  const claimed = planTree.claims([
    { plan: 408, status: "failed", issue: { number: 11, url: url(11) }, shape: { named_issue: true } },
    { plan: 443, status: "running", issue: { number: 11, url: url(11) }, shape: { named_issue: true } },
    { plan: 443, status: "done", issue: { number: 12, url: url(12) } },
    { plan: 450, status: "failed", issue: { number: 13, url: url(13) }, shape: { named_issue: true } },
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify([...claimed])), [
    ["acme/app#11", { plan: 443, state: "active", step: false }],
    ["acme/app#12", { plan: 443, state: "active", step: true }],
    ["acme/app#13", { plan: 450, state: "failed", step: false }],
  ]);
  const held = item(10, "Held", { children: [sub(11, "A"), sub(12, "B"), sub(13, "C"), sub(14, "D")] });
  const all = [held, item(13, "C", { needs: [need(12)] }), item(14, "D", { needs: [need(12)] })];
  assert.deepEqual(of(held, all), [["#11"], ["#12", "#13", "#14"]]);
  assert.deepEqual(of(held, all, claimed), [["#13"], ["#14"]], "a failed plan's issue is planned again");
  // As is a step issue by its title, though no plan in Tasks has it.
  const titled = item(10, "Titled", { children: [sub(11, "Pull request: Fix it"), sub(12, "Sign-off: Approve it"), sub(13, "C")] });
  assert.deepEqual(of(titled), [["#13"]]);
  // A plan of the parent says what it left out, and one with nothing left is refused.
  assert.equal(plan(held, all, { claimed }).notes.at(-1), "Left out: #11: plan 443 works on it; #12: plan 443 works on it");
  const taken = item(10, "Taken", { children: [sub(11, "A"), sub(12, "B")] });
  assert.deepEqual(plan(taken, [taken], { claimed }).error,
    "Nothing to plan in #10: plans have all its open sub-issues (#11 and #12).");
}

const sections = { steps, notes, limits, draft, units };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
for (const name of chosen) {
  if (!sections[name]) throw new Error(`no section ${name}`);
  sections[name]();
}
console.log(`ok: plan tree cases (${chosen.join(", ")})`);
