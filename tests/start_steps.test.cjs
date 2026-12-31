// Cases for Get started's steps 3 and 4 (ui/start.js; #1395), run by tests/ui.rs: the page as
// it loads them, on the small fake page of tests/fake-page.cjs (ui/index.html's #start), with
// app.js's own functions and state (tests/app-loader.cjs). The agent's steps (GET /api/start)
// know only this agent's folders and its allowlist; the page says them again with the peers it
// knows:
// - checks: step 3 counts the checks where they run, on the workers' folders of the same name or
//   repository too, so it is done and names them; a folder with no checks anywhere is missing
//   them, and says where to add them.
// - workers: step 4 lists only the connected coding peers as workers, names the offline ones
//   apart, and leaves the Microsoft 365 digital workers out.
// - approvals: Set up more's Peer approvals opens the Settings card its guided steps fill in, by
//   the card's own link (#4552).
//
//   node tests/start_steps.test.cjs <checks|workers|approvals>
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, mount, mountSettings } = require("./fake-page.cjs");

const SECTIONS = ["checks", "workers", "approvals"];
const [section] = process.argv.slice(2);
assert.ok(SECTIONS.includes(section), `usage: start_steps.test.cjs <${SECTIONS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const stored = new Map();
const sandbox = loadApp({
  document,
  Node,
  HTMLElement: Element,
  console,
  localStorage: {
    getItem: (k) => stored.get(k) ?? null,
    setItem: (k, v) => stored.set(k, String(v)),
    removeItem: (k) => stored.delete(k),
  },
}, statement("const state ="));
mount(index, "a", 'class="btn small" id="start-open"');
mount(index, "section", 'class="start-page" id="start"');
vm.runInContext(fs.readFileSync(path.join(ui, "start.js"), "utf8"), sandbox, { filename: "start.js" });
const S = vm.runInContext("({ state, startPage, startRender, startGuideOpen, START_MORE })", sandbox);

const LIMITS = "memory floor: the larger of 10% and 2 GiB; tasks at once: 4";
/** What GET /api/start answers for an agent with folder app (acme/app) and no checks of its
 * own, whose allowlist has every peer `trusted` names. */
function agentSteps({ checks = {}, here = false, trusted = [] } = {}) {
  const facts = {
    profile: "boss", providers: ["copilot"], github: { user: "alice", host: "github.com", scopes: ["repo", "workflow"] },
    folders: [{ name: "app", repo: "acme/app", checks }], here, limits: LIMITS,
    workers: trusted.map((t) => t.name), invites: 0, sessions: 1,
  };
  const step = (id, title, done, detail) => ({ id, title, why: `Why ${id}.`, done, detail });
  const names = Object.keys(checks);
  return {
    show: false,
    facts,
    accounts: [],
    scopes: ["repo", "workflow"],
    steps: [
      step("provider", "Sign in a model provider", true, "Signed in: copilot"),
      step("github", "Sign in to GitHub", true, "Signed in as alice on github.com, with the scopes repo and workflow"),
      step("repository", "Link a repository", true,
        names.length ? `acme/app as folder app, checked with ${names.join(", ")}` : "acme/app as folder app, with no checks yet"),
      step("machines", "Choose where work runs", here || trusted.length > 0,
        trusted.length ? `workers: ${facts.workers.join(", ")}` : "Not chosen yet: run the work on this machine, or invite a worker"),
      step("build", "What do you want to build?", true, "1 lead session started"),
    ],
  };
}

/** Draws Get started, open, with the agent's `data` and the page's `peers` and `trusted`. */
function show(data, peers, trusted) {
  S.state.peers = peers;
  S.state.trusted = trusted;
  S.startPage.data = data;
  S.startPage.open = true;
  S.startRender();
}

const clean = (text) => text.replace(/\s+/g, " ").trim();
const stepOf = (id) => $(`#start-steps li[aria-labelledby="start-${id}-h"]`);
const statusOf = (id) => clean(stepOf(id).querySelector(".start-status").textContent);
const wholeWordsOf = (node) => node.querySelectorAll(".whole-word").map((w) => w.textContent);

/** A coding peer: connected, with its folders. */
const coder = (name, shares) => ({ id: `id-${name}`, name, capabilities: ["copilot"], shares });
/** A Microsoft 365 digital worker: connected, with no folder. */
const digital = (name) => ({ id: `id-${name}`, name, capabilities: ["copilot"], owner: "boss", chat_workiq: true, shares: [] });
const allowed = (name, connected, more = {}) => ({ id: `id-${name}`, name, connected, ...more });

if (section === "checks") {
  // The workers' folders have checks: of the same name (builder-one) or of the same repository
  // under another name (builder-two); a folder of another repository's doesn't count.
  const peers = [
    coder("builder-one", [{ name: "app", repo: "acme/app", checks: ["test", "lint", "e2e"] }]),
    coder("builder-two", [
      { name: "web", repo: "acme/web", checks: ["build"] },
      { name: "acme-app", repo: "acme/app", checks: ["test", "lint"] },
    ]),
    coder("review-bot-3", [{ name: "app", repo: "acme/app" }]),
  ];
  const trusted = peers.map((p) => allowed(p.name, true));
  show(agentSteps({ trusted }), peers, trusted);
  assert.equal(stepOf("repository").getAttribute("data-done"), "true");
  assert.equal(stepOf("repository").querySelector(".step-mark").textContent, "✓");
  assert.equal(statusOf("repository"),
    "Done: acme/app as folder app, checked on builder-one (test, lint, e2e) and builder-two (test, lint)");
  // Its peers' names are whole words: a line never breaks at their hyphens.
  assert.deepEqual(wholeWordsOf(stepOf("repository").querySelector(".start-status")), ["acme/app", "builder-one", "builder-two"]);
  assert.equal(stepOf("repository").querySelector(".start-action"), null);
  assert.equal($("#start-summary").textContent, "All steps done: the lead drafts your plans on the Lead tab.");

  // Its own checks, which run on this machine, with a worker's.
  show(agentSteps({ checks: { test: "cargo test" }, trusted }), [peers[0]], trusted);
  assert.equal(statusOf("repository"),
    "Done: acme/app as folder app, checked on this machine (test) and builder-one (test, lint, e2e)");

  // No checks here nor on the workers' folders: missing, and its action says where to add them,
  // instead of linking another repository.
  const unchecked = [coder("builder-one", [{ name: "app", repo: "acme/app" }])];
  show(agentSteps({ trusted }), unchecked, trusted);
  assert.equal(stepOf("repository").getAttribute("data-done"), "false");
  assert.equal(stepOf("repository").querySelector(".step-mark").textContent, "3");
  assert.equal(statusOf("repository"),
    "Missing: acme/app as folder app, with no checks yet: add the checks that prove its work in Settings, or connect a worker whose folder has them");
  const add = stepOf("repository").querySelector(".start-action a.btn.primary");
  assert.equal(add?.getAttribute("href"), "#settings/folders");
  assert.equal(add.textContent, "Add checks in Settings");
  assert.equal($("#start-link"), null, "a linked folder without checks isn't offered another repository");
  assert.equal($("#start-summary").textContent, "4 of 5 steps done.");
  console.log("ok: step 3 counts the checks on the workers' folders, and a folder without checks anywhere is missing them");
}

if (section === "workers") {
  const peers = [
    coder("builder-one", [{ name: "app", repo: "acme/app", checks: ["test"] }]),
    digital("m365-mail-triage"),
  ];
  const trusted = [
    allowed("builder-one", true),
    allowed("old-laptop", false),
    allowed("m365-mail-triage", true, { m365: { labels: ["General"], tools: true } }),
    allowed("m365-meeting-notes", false, { m365: { labels: ["General"], tools: true } }),
  ];
  show(agentSteps({ trusted }), peers, trusted);
  assert.equal(stepOf("machines").getAttribute("data-done"), "true");
  assert.equal(statusOf("machines"), "Done: Workers: builder-one; offline, so running no work now: old-laptop");
  assert.deepEqual(wholeWordsOf(stepOf("machines").querySelector(".start-status")), ["builder-one;", "old-laptop"]);
  assert.equal(clean($("#start-workers").textContent), "Workers: builder-one");
  assert.equal(clean($("#start-offline").textContent), "Offline: old-laptop (it runs work once connected)");
  assert.ok(!clean(stepOf("machines").textContent).includes("m365"), "the Microsoft 365 digital workers aren't listed as workers");

  // Only the offline coding peer and a digital worker: nothing runs the work yet.
  show(agentSteps({ trusted }), [digital("m365-mail-triage")], trusted.map((t) => (t.name === "builder-one" ? { ...t, connected: false } : t)));
  assert.equal(stepOf("machines").getAttribute("data-done"), "false");
  assert.equal(statusOf("machines"),
    "Missing: Not chosen yet: run the work on this machine, or invite a worker; offline, so running no work now: builder-one, old-laptop");
  assert.equal($("#start-workers"), null);
  assert.equal(clean($("#start-offline").textContent), "Offline: builder-one, old-laptop (they run work once connected)");

  // This machine chosen, with a connected coding peer.
  show(agentSteps({ here: true, trusted }), peers, trusted);
  assert.equal(statusOf("machines"),
    `Done: This machine (${LIMITS}); workers: builder-one; offline, so running no work now: old-laptop`);
  mount(index, "dialog", 'id="invite-dialog"');
  assert.equal($("#invite-open"), null, "Settings hasn't opened yet");
  $("#start-invite").click();
  assert.ok($("#invite-dialog").open);
  assert.equal(document.activeElement, $("#invite-name"));
  console.log("ok: step 4 lists the connected coding peers as workers, the offline ones apart, and no Microsoft 365 digital worker");
}

if (section === "approvals") {
  mountSettings(index);
  const visited = [];
  S.startPage.win = {
    location: {
      get hash() {
        return visited.at(-1) ?? "#start";
      },
      set hash(value) {
        visited.push(value);
      },
    },
    addEventListener: (type, fn) => setImmediate(fn),
  };
  S.startGuideOpen("approvals").then(() => {
    assert.deepEqual(visited, ["#settings/agent/pull-request-reviews"], "one address, so one history entry");
    const [, settings, setting] = visited[0].split("/");
    const card = $(`#settings-${settings} [data-setting="${setting}"]`);
    assert.ok(card, "the link names a card of its section");
    const here = S.START_MORE.find((c) => c.id === "approvals").steps({ reviews: null }).filter((step) => !step.route);
    assert.ok(here.length > 0);
    for (const step of here) assert.ok(card.querySelector(step.control.split(" ")[0]), `${step.label} is in the card it opens`);
    console.log("ok: Peer approvals opens the Pull request reviews card, where its guided steps are");
  });
}
