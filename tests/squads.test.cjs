// Cases for how the web UI lists squads with the built-in #any among them: the Squads card
// (renderSquads in ui/app.js) shows #any first, as every peer on your allowlist, counted but not
// listed, with no Edit… or Remove, and lists an open squad's members, each with its state and how
// long its checks typically take, by folder, once an evidence run says (its rows on the whole
// page: tests/squads_rows.test.cjs); Run task's Run on and the plan builder (ui/models.js) offer it,
// the plan builder in each folder a worker shares too. A squad of your own named any, saved
// before #any was built in, hides it: the card says so and offers only Remove. tests/ui.rs
// runs this with node.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const models = fs.readFileSync(path.join(ui, "models.js"), "utf8");

// The page as renderSquads sees it: the list it fills, elements as plain objects.
const list = {
  rows: [],
  replaceChildren() { this.rows = []; },
  append(...rows) { this.rows.push(...rows); },
};
const projectList = {
  rows: [],
  replaceChildren(...rows) { this.rows = rows; },
  append(...rows) { this.rows.push(...rows); },
};
const state = { peers: [], tasks: [], squads: [] };
const page = Object.assign(loadApp({}, slice("function availabilityNotice(", "function loadBadge(")), {
  state,
  document: { activeElement: null, getElementById: () => null },
  $: (selector) => ({ "#squad-list": list, "#project-list": projectList })[selector] ?? null,
  el: (tag, attrs = {}, ...children) => ({ tag, attrs, children: children.flat().filter((c) => c != null && c !== false) }),
  icon: () => ({ tag: "svg", attrs: {}, children: [] }),
  avatar: () => ({ tag: "span", attrs: { class: "avatar" }, children: [] }),
  ICONS: { trash: [] },
  providerLabel: (p) => p,
  openSquadDialog() {},
  removeSquad() {},
});
const { renderSquads, squadOnline, squadTargets } =
  vm.runInContext(`${models}\n;({ renderSquads, squadOnline, squadTargets })`, page);
// The page's arrays, as this script's, to compare them strictly.
const plain = (value) => JSON.parse(JSON.stringify(value));

// What a node reads as, and the buttons in a row's actions by what they say they do.
const text = (n) => (typeof n === "string" ? n : `${n.attrs.text ?? ""}${n.children.map(text).join("")}`);
const find = (n, f) => (typeof n === "string" ? [] : [...(f(n) ? [n] : []), ...n.children.flatMap((c) => find(c, f))]);
const actions = (row) => find(row, (n) => n.attrs.class === "row-actions")[0];
const buttons = (row) => find(actions(row), (n) => n.tag === "button").map((b) => b.attrs["aria-label"]);
const named = (row) => find(row, (n) => n.attrs.class === "name")[0].attrs.text;
const sub = (row) => find(row, (n) => n.attrs.class === "sub")[0].attrs.text;
// Opens or closes a squad's members, which draws the list again.
const members = (row) => find(actions(row), (n) => n.attrs["aria-expanded"])[0].attrs.onclick();

// As GET /api/state sends them: #any first, with every peer on the allowlist as members.
const any = { name: "any", built_in: true, members: [{ name: "w1", online: true }, { name: "w2", online: false }] };
const devs = { name: "devs", members: [{ name: "w1", online: true }, { name: "w2", online: false }] };
const w1 = { name: "w1", capabilities: ["copilot"], shares: [{ name: "data" }, { name: "web" }, { name: "app" }] };
const w3 = { name: "w3", capabilities: ["claude"], shares: [{ name: "app" }] };
state.peers = [w1];

// The Squads card: #any first, every peer on your allowlist, built in: nothing to change.
state.squads = [any, devs];
renderSquads();
assert.deepStrictEqual(list.rows.map(named), ["#any", "#devs"]);
assert.strictEqual(sub(list.rows[0]), "every peer on your allowlist · 2 peers · 1 online");
assert.deepStrictEqual(buttons(list.rows[0]), [], "#any has no Members, Edit… or Remove");
assert.strictEqual(text(actions(list.rows[0])), "Built in");
assert.doesNotMatch(text(list.rows[0]), /w1|w2/, "the allowlist above lists them");
assert.strictEqual(sub(list.rows[1]), "2 members · 1 online");
assert.deepStrictEqual(buttons(list.rows[1]), ["Members of squad devs", "Edit squad devs", "Remove squad devs"]);
assert.doesNotMatch(text(list.rows[1]), /w1|w2/, "closed");
members(list.rows[1]);
assert.match(text(list.rows[1]), /w1 · idle · copilot.*w2 · offline/);
const tips = (row) => find(row, (n) => n.attrs.role === "tooltip");
assert.deepStrictEqual(tips(list.rows[1]), [], "no run says yet");

// A step in a member's folder belongs to that member, both busy and off-slot.
state.tasks = [{ step: "ship", target: "w1:app", status: "running", progress: { text: "waiting for checks" } }];
w1.load = { running: 1, queued: 0, slots: 2 };
renderSquads();
assert.match(text(list.rows[1]), /w1 · 1 running · copilot/);
w1.load = { ...w1.load, running: 0, waiting: { github: 1 } };
renderSquads();
assert.match(text(list.rows[1]), /w1 · waiting on GitHub · copilot/);
const [status] = find(list.rows[1], (n) => n.attrs.text === " · waiting on GitHub · copilot");
assert(status.attrs.title.includes("step ship: waiting for checks"));
// With free slots and a queue its machine holds, it says what holds it, as the peer's badge does
// (#4247).
state.tasks = [{ step: "ship", target: "w1:app", status: "running", progress: {
  phase: "queued", text: "waiting for memory: 4.7 GiB available, the floor is 6.4 GiB (next in line)" } }];
w1.load = { running: 1, queued: 1, slots: 4 };
renderSquads();
assert.match(text(list.rows[1]), /w1 · 1 running · 1 queued: waiting for memory · copilot/);
w1.load = { ...w1.load, running: 4 };
renderSquads();
assert.match(text(list.rows[1]), /w1 · 4 running · 1 queued · copilot/);
delete w1.load;
state.tasks = [];

// A member's typical check times, by folder, as the evidence runs say, in its name's tooltip;
// one no run says anything about has none.
const timed = { name: "devs", members: [{ name: "w1", online: true, checks: "in app: test 12 s" }, { name: "w2", online: false }] };
state.squads = [timed];
renderSquads();
assert.deepStrictEqual(tips(list.rows[0]).map(text), ["Typical check times in app: test 12 s"]);

// No squad of your own yet: #any, and how to make one.
state.squads = [any];
renderSquads();
assert.deepStrictEqual(list.rows.map((r) => r.attrs.class), ["squad", "empty"]);
assert.strictEqual(text(list.rows[1]), "Group peers into squads of your own, then give a squad steps in a Plan.");

// A squad named any, saved before #any was built in, is sent instead of it: it says it hides
// #any, and can only be removed (any is no name a squad can be saved under now).
const old = { name: "any", members: [{ name: "w1", online: true }] };
state.squads = [old];
renderSquads();
assert.deepStrictEqual(list.rows.map(named), ["#any"]);
assert.match(text(list.rows[0]), /Saved before #any was built in: it hides the built-in #any/);
assert.deepStrictEqual(buttons(list.rows[0]), ["Members of squad any", "Remove squad any"]);

// Run task's Run on says how many members are online, and what #any is.
assert.strictEqual(squadOnline(any), "every peer on your allowlist · 1/2 online");
assert.strictEqual(squadOnline(devs), "1/2 online");

// The plan builder: a squad of yours as it is; #any in its data folder and in each other
// folder a worker shares with you, once each and in order.
assert.deepStrictEqual(plain(squadTargets([any, devs], [w1, w3])), [
  ["#any", "#any: any peer on your allowlist, in its data folder"],
  ["#any:app", "#any:app: any peer on your allowlist that shares app"],
  ["#any:web", "#any:web: any peer on your allowlist that shares web"],
  ["#devs", "#devs: any online member"],
]);
assert.deepStrictEqual(plain(squadTargets([any], [])), [["#any", "#any: any peer on your allowlist, in its data folder"]]);
assert.deepStrictEqual(plain(squadTargets([old], [w1])), [["#any", "#any: any online member"]]);

// Settings › Projects (#1815): each project's button to the composer's lead tab says Lead, named
// "Lead on project <name>"; no button of a project says Develop.
state.projects = [
  { name: "shop", tracker: "acme/shop", repos: [{ repo: "acme/api", folders: ["api"] }] },
  { name: "site", tracker: "acme/site", repos: [{ repo: "acme/web", folders: [] }] },
];
page.renderProjects();
const projectButtons = projectList.rows.map((row) => find(actions(row), (n) => n.tag === "button"));
assert.deepStrictEqual(projectButtons.map((bs) => [text(bs[0]), bs[0].attrs["aria-label"]]),
  [["Lead", "Lead on project shop"], ["Lead", "Lead on project site"]]);
for (const b of projectButtons.flat()) assert.doesNotMatch(`${text(b)} ${b.attrs["aria-label"]}`, /Develop/);

// #4183: a project of one repository has all its buttons, says no merge order, and lists the
// repository with its host in text and its folders.
const repoRows = (row) => find(row, (n) => n.tag === "li" && n !== row).map(text);
const listOf = (row) => find(row, (n) => n.attrs.class === "project-repos")[0].tag;
state.projects = [{
  name: "solo", tracker: "acme/web", names_tracker: false,
  repos: [{ repo: "acme/web", slug: "acme/web", host: "acme.ghe.com", folders: ["@dev:web"] }],
}];
page.renderProjects();
const [solo] = projectList.rows;
assert.strictEqual(sub(solo), "Tracked in acme/web");
assert.strictEqual(listOf(solo), "ul");
assert.deepStrictEqual(repoRows(solo), ["acme/web on acme.ghe.com · @dev:web"]);
assert.deepStrictEqual(buttons(solo),
  ["Lead on project solo", "Documents of project solo", "Change project solo", "Remove project solo"]);
let asked = [];
page.developOnProject = (name) => asked.push(["lead", name]);
page.docsView = { open: ({ project }) => asked.push(["documents", project]) };
for (const b of find(actions(solo), (n) => n.tag === "button").slice(0, 2)) b.attrs.onclick({ currentTarget: b });
assert.deepStrictEqual(asked, [["lead", "solo"], ["documents", "solo"]]);

// Several: a bare one no folder reports a host for says none; one on several hosts names them;
// an Azure Repos one reads as organization/project/repository, not as its URL.
const azure = "https://dev.azure.com/acme/Shop%20App/_git/api";
state.projects = [{
  name: "shop", tracker: "ado:acme/Shop App", names_tracker: false,
  repos: [
    { repo: azure, slug: "acme/Shop App/api", host: "dev.azure.com", folders: ["@dev:api"] },
    { repo: "acme/infra", slug: "acme/infra", host: null, folders: [] },
    { repo: "acme/web", slug: "acme/web", host: null, hosts: ["acme.ghe.com", "github.com"], folders: ["@dev:web", "@ops:web"] },
  ],
}];
page.renderProjects();
const [shop] = projectList.rows;
assert.strictEqual(sub(shop), "Tracked in ado:acme/Shop App · its pull requests merge in this order:");
assert.strictEqual(listOf(shop), "ol");
assert.deepStrictEqual(repoRows(shop), [
  "acme/Shop App/api on dev.azure.com · @dev:api",
  "acme/infra · no folder linked to it: share one that is, so steps can work in it",
  "acme/web · @dev:web, @ops:web · on several hosts, acme.ghe.com and github.com: name one in Change…, as host/acme/web",
]);

// #4576: a project none of whose repositories' documents can be read says why, as text, and its
// Documents button, still there, names that reason as its description. One that sends no
// documents_problem says nothing.
const why = "corp.ghe.com/acme/app: no account is connected to it on corp.ghe.com: connect one in "
  + "Settings › GitHub and the tracker; corp.ghe.com/acme/<b>api</b>: no account is connected to it";
const onCorp = (name, more) => ({
  name, tracker: "acme/app", repos: [{ repo: "corp.ghe.com/acme/app", slug: "acme/app", host: "corp.ghe.com", folders: ["app"] }], ...more,
});
state.projects = [onCorp("two words", { documents_problem: why }), onCorp("readable"), onCorp("other", { documents_problem: "no" })];
page.renderProjects();
const documentsOf = (row) => find(actions(row), (n) => n.attrs["aria-label"]?.startsWith("Documents of project"))[0];
const reasons = (row) => find(row, (n) => n.attrs.class?.includes("project-docs-problem"));
const described = (row) => documentsOf(row).attrs["aria-describedby"] ?? null;
const [unread, readable, other] = projectList.rows;
assert.deepStrictEqual(reasons(unread).map((n) => n.attrs.text), [`Its documents can't be read: ${why}`]);
for (const row of [unread, other]) {
  assert.strictEqual(described(row), reasons(row)[0].attrs.id);
  assert.match(described(row), /^\S+$/, "one id, whatever the project's name");
  assert.ok(!documentsOf(row).attrs.disabled, "Documents stays usable");
}
assert.notStrictEqual(described(unread), described(other));
assert.deepStrictEqual(reasons(readable), []);
assert.strictEqual(described(readable), null);
assert.doesNotMatch(text(readable), /can't be read/);

console.log("ok: squads and the built-in #any, and the projects' Lead buttons, repositories, hosts and unreadable documents");
