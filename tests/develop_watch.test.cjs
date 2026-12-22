// Cases for keeping watch in the Develop tab (ui/develop.js, #1814), run by tests/ui.rs: what a
// session wakes on (What it made or Everything the boss runs) under Change, where its turns run
// and its turns a day, with what keeping watch costs a day and a lighter model (#2332); the
// agent's refusal of a second session keeping watch, in its words, with
// a way to the one that does; while it keeps watch, Pause watch, Resume watch and Stop keeping
// watch, its turns today and when they go on once spent, and its sweeps; what it did, each with
// its link; and the asks of the tools that keep what the boss runs going. The page is
// ui/index.html's markup and app.js's own helpers on the small fake page of
// tests/fake-page.cjs, with the agent played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const toasts = [];
const requests = [];
const shownSteps = [];
const openedRuns = [];
const boxes = new Map();
let routes = {};
let gate = Promise.resolve();
const sandbox = {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    await gate;
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: { me: { providers: ["copilot"], model_lists: { listing: [] } }, peers: [], tasks: [] },
  github: { repos: [{ name: "api", slug: "acme/api" }] },
  tracker: { linked: false },
  composerBusy: false,
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }), note: (text) => sandbox.el("div", { class: "md", text }) },
  mdPreview: {
    attach() {},
    boxOf: (input) => {
      if (!boxes.has(input)) boxes.set(input, new Element("div"));
      return boxes.get(input);
    },
  },
  CHAT_SUGGEST_SOURCES: {},
  modelPicker: () => ({ render() {}, selected: () => ({ model: null, effort: null }), choose() {} }),
  setTimeout, clearTimeout, console,
};
loadApp(sandbox);
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`,
  providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  planSuggestions: () => ({ on() {} }),
  chatRefs: () => ({}),
  showStep: (id) => shownSteps.push(id),
  openRun: (id) => openedRuns.push(id),
  updateComposer() {},
  submitComposer: () => assert.fail("Enter in a watch field never sends a message"),
});
vm.runInContext(fs.readFileSync(path.join(ui, "develop.js"), "utf8"), sandbox, { filename: "develop.js" });
// A plan's link shows its card in Tasks through taskGroupsReveal.
vm.runInContext(fs.readFileSync(path.join(ui, "task-groups.js"), "utf8"), sandbox, { filename: "task-groups.js" });
const D = vm.runInContext("({ developState, developShow, developOpen, developComposer, loadDevelop, initDevelop })", sandbox);
const tick = () => new Promise((resolve) => setImmediate(resolve));

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();

// ---------- the agent's sessions ----------
const settings = { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 3 };
const follow = { paused: false, plans: 0, issues: 0, pending: 0, wake_ms: null, held: false };
const budget = {
  turns_per_day: 100, lead_turns_per_day: 200, most_today: 100, turns_today: 4, spent: false, lead_spent: false,
  goes_on_ms: null,
};
/** A session's watch as the agent shows it: one that follows what it made, unless `more` says. */
const made = (more = {}) => ({ scope: "made", keeping: false, paused: false, runs_on: "sign_in", peer: null, watching: null, did: [], ...more });
const keeping = (more = {}) => made({
  scope: "everything", keeping: true, since_ms: 1000, budget, swept_ms: 1500, next_sweep_ms: 3300, problems: {}, ...more,
});
const view = (id, title, watch, more = {}) => ({
  id, title, folder: "api", provider: "copilot", model: null, effort: null, created_ms: 10, updated_ms: 20,
  mode: "ask_first", messages: [], turn: null, usage: null, waiting: null, follow, watch, ...more,
});
const summary = (id, title, scope) => ({
  id, title, folder: "api", provider: "copilot", created_ms: 10, updated_ms: 20, messages: 0, mode: "ask_first",
  waiting: false, pinned: false, last_activity_ms: 20, scope,
});

const radios = () => document.querySelectorAll('input[name="develop-scope"]');
const shown = (node) => {
  for (let n = node; n instanceof Element; n = n.parentNode) if (n.hidden) return false;
  return true;
};
const badges = (id) => document.querySelector(`[data-session="${id}"]`).querySelectorAll(".badge").map((b) => b.textContent);

async function aSecondSessionIsRefusedWithTheAgentsWordsAndAWayToTheOne() {
  // The list says which session keeps watch.
  let watcher = view("w1", "Keep the boss going", keeping());
  routes = {
    "GET /api/develop/sessions": () => ({
      body: { sessions: [summary("s1", "Parser questions", "made"), summary("w1", "Keep the boss going", "everything")], watching: "w1" },
    }),
    "GET /api/develop/settings": () => ({ body: settings }),
    "GET /api/develop/sessions/s1?limit=20": () => ({ body: view("s1", "Parser questions", made({ watching: "w1" })) }),
    "GET /api/develop/sessions/w1?limit=20": () => ({ body: watcher }),
  };
  await D.loadDevelop();
  D.developComposer(true);
  assert.deepEqual(badges("w1"), ["Keeps watch"]);
  assert.deepEqual(badges("s1"), []);

  // s1 wakes on what it made, under Change: it says another keeps watch, with a way to it.
  assert.ok(!shown(radios()[0]), "folded under Change");
  await fire($("#develop-change"), "click");
  assert.ok(shown($("#develop-scope")));
  assert.deepEqual(radios().map((r) => [r.value, r.checked]), [["made", true], ["everything", false]]);
  assert.equal($("#develop-scope-now").textContent,
    "This session wakes on what it made: the plans it ran, their pull requests and the issues it filed. “Keep the boss going” keeps watch, and only one session does: stop it there to keep watch with this one.");
  assert.ok(shown($("#develop-watch-runs-on-field")));
  assert.equal($("#develop-watch-runs-on").value, "sign_in", "by default, this agent with the profile's own sign-in");
  assert.equal($("#develop-watch-turns").value, "100");
  assert.equal($("#develop-watch-turns").getAttribute("max"), "200");
  assert.equal($("#develop-watch-turns-hint").textContent, "Its own, a share of the lead's 200 turns a day.");
  assert.ok($("#develop-watch").hidden, "no watch to pause or stop");
  assert.ok(shown($("#develop-follow")), "it follows through on what it made");
  assert.ok($("#develop-watch-save").hidden, "nothing to save before it keeps watch");

  // Everything the boss runs, with 30 turns a day: refused in the agent's words, what was typed
  // kept, and Open for the session that keeps watch.
  $("#develop-watch-turns").value = "30";
  await fire($("#develop-watch-turns"), "input");
  const refusal = "lead session \"Keep the boss going\" keeps watch already, and only one session keeps watch: stop it there first";
  routes["POST /api/develop/sessions/s1/scope"] = () => ({ status: 409, body: { error: refusal, watching: "w1" } });
  radios()[1].checked = true;
  await fire(radios()[1], "change");
  assert.deepEqual(requests.at(-1).body, { scope: "everything", turns_per_day: 30, runs_on: "sign_in" });
  assert.equal($("#develop-scope-error").textContent, refusal);
  assert.equal($("#develop-scope-error").getAttribute("role"), "alert");
  assert.deepEqual(radios().map((r) => r.checked), [true, false], "it still wakes on what it made");
  assert.ok(radios().every((r) => !r.disabled));
  assert.equal($("#develop-watch-turns").value, "30", "what was typed stays");
  const open = $("#develop-scope-watching");
  assert.ok(shown(open));
  assert.equal(open.textContent, "Open “Keep the boss going”");

  // Open goes to it, on its Stop keeping watch.
  await fire(open, "click");
  assert.equal(D.developState.open.id, "w1");
  assert.equal(document.activeElement, $("#develop-watch-stop"));
  watcher = view("w1", "Keep the boss going", keeping());
}

async function keepingWatchShowsWhereItRunsItsTurnsAndItsSweeps() {
  // A session keeping watch: Follow-through gives way to Keeping watch.
  D.developShow(view("w1", "Keep the boss going", keeping({ problems: { issues: "GitHub answered 502" } })));
  assert.ok($("#develop-follow").hidden);
  assert.ok(shown($("#develop-watch")));
  assert.equal($("#develop-watch-pause").textContent, "Pause watch");
  assert.equal($("#develop-watch-pause").getAttribute("data-icon"), "pause");
  assert.equal($("#develop-watch-stop").textContent, "Stop keeping watch");
  assert.equal($("#develop-watch-now").textContent,
    "Keeps watch over everything the boss runs since T1000: its turns run on this agent with the profile's own sign-in, taking no worker's slot.");
  assert.equal($("#develop-watch-budget").textContent, "Turns today: 4 of 100 (a share of the lead's 200 a day).");
  assert.doesNotMatch($("#develop-watch-budget").className, /warn-text/);
  assert.equal($("#develop-watch-sweep").textContent,
    "Every 30 minutes it sweeps for what makes no event: last at T1500, the next at T3300.");
  assert.deepEqual($("#develop-watch-problems").children.map((li) => li.textContent),
    ["Couldn't read the step issues left open: GitHub answered 502"]);
  assert.match($("#develop-summary-text").textContent, / · Keeps watch$/);
  assert.deepEqual(badges("w1"), ["Keeps watch"]);

  // On this agent's executor, or on the peer it runs on (where it has no choice of runner).
  D.developShow(view("w1", "Keep the boss going", keeping({ runs_on: "executor" })));
  assert.match($("#develop-watch-now").textContent, /its turns run on this agent's executor\.$/);
  D.developShow(view("w1", "Keep the boss going", keeping({ runs_on: "peer", peer: "office" }), { peer: "office" }));
  assert.match($("#develop-watch-now").textContent, /its turns run on office, where this session's lead runs\.$/);
  assert.ok($("#develop-watch-runs-on-field").hidden);
}

async function itsSpentTurnsSayWhenItGoesOn() {
  // Its own turns spent: what happens waits, and it says when it goes on.
  const spent = { ...budget, turns_today: 100, spent: true, goes_on_ms: 86400000 };
  D.developShow(view("w1", "Keep the boss going", keeping({ budget: spent }), { follow: { ...follow, pending: 2, wake_ms: 5000 } }));
  assert.equal($("#develop-watch-budget").textContent,
    "Its 100 turns for today are spent: what happens waits, and it goes on at T86400000 with what happened meanwhile.");
  assert.match($("#develop-watch-budget").className, /\bwarn-text\b/);
  assert.match($("#develop-watch-now").textContent,
    /2 events wait: the lead wakes with them at T86400000, when its turns go on\.$/);

  // The lead's own turns spent first: it says whose.
  const lead = { ...budget, turns_today: 7, spent: true, lead_spent: true, goes_on_ms: 86400000 };
  D.developShow(view("w1", "Keep the boss going", keeping({ budget: lead })));
  assert.equal($("#develop-watch-budget").textContent,
    "The lead's 200 turns for today are spent: what happens waits, and it goes on at T86400000 with what happened meanwhile.");

  // Its own, held to the lead's.
  D.developShow(view("w1", "Keep the boss going", keeping({ budget: { ...budget, turns_per_day: 150, lead_turns_per_day: 120, most_today: 120 } })));
  assert.equal($("#develop-watch-budget").textContent, "Turns today: 4 of 120 (its 150 a day, held to the lead's 120).");
}

async function pauseResumeAndStop() {
  D.developShow(view("w1", "Keep the boss going", keeping({ did: [{ at_ms: 2000, text: "paused step build of plan 7", link: "#plan-7" }] })));
  // Pause watch says so while it is saved, then Resume watch.
  let release;
  gate = new Promise((resolve) => { release = resolve; });
  routes = {
    "POST /api/develop/sessions/w1/follow": (r) => {
      assert.deepEqual(r.body, { paused: true });
      return { body: view("w1", "Keep the boss going", keeping({ paused: true }), { follow: { ...follow, paused: true } }) };
    },
  };
  const pausing = fire($("#develop-watch-pause"), "click");
  await tick();
  assert.equal($("#develop-watch-pause").textContent, "Pausing…");
  assert.ok($("#develop-watch-pause").disabled && $("#develop-watch-stop").disabled);
  release();
  await pausing;
  gate = Promise.resolve();
  assert.equal($("#develop-watch-pause").textContent, "Resume watch");
  assert.equal($("#develop-watch-pause").getAttribute("data-icon"), "run");
  assert.equal($("#develop-watch-now").textContent,
    "Paused: nothing the boss runs wakes the lead, and what waited was dropped. Resume watch sweeps at once.");
  assert.equal($("#develop-watch-sweep").textContent, "");
  assert.equal(toasts.at(-1), "Watch paused: nothing the boss runs wakes the lead");
  assert.ok($("#develop-follow").hidden, "one pause, the watch's");

  routes = {
    "POST /api/develop/sessions/w1/follow": (r) => {
      assert.deepEqual(r.body, { paused: false });
      return { body: view("w1", "Keep the boss going", keeping()) };
    },
  };
  await fire($("#develop-watch-pause"), "click");
  assert.equal($("#develop-watch-pause").textContent, "Pause watch");
  assert.equal(toasts.at(-1), "Watch resumed: it sweeps now");

  // Stop keeping watch: it follows what it made again, Follow-through takes the focus, and what
  // it did stays listed.
  const did = [{ at_ms: 2000, text: "paused step build of plan 7", link: "#plan-7" }];
  gate = new Promise((resolve) => { release = resolve; });
  routes = {
    "POST /api/develop/sessions/w1/scope": (r) => {
      assert.deepEqual(r.body, { scope: "made" });
      return { body: view("w1", "Keep the boss going", made({ stopped_ms: 4000, did, budget })) };
    },
  };
  $("#develop-watch-stop").focus();
  const stopping = fire($("#develop-watch-stop"), "click");
  await tick();
  assert.equal($("#develop-watch-stop").textContent, "Stopping…");
  assert.ok($("#develop-watch-stop").disabled);
  release();
  await stopping;
  gate = Promise.resolve();
  assert.ok($("#develop-watch").hidden);
  assert.ok(shown($("#develop-follow")));
  assert.equal(document.activeElement, $("#develop-follow-toggle"));
  assert.equal(toasts.at(-1), "This session stopped keeping watch: it follows what it made again");
  assert.deepEqual(badges("w1"), []);
  assert.doesNotMatch($("#develop-summary-text").textContent, /Keeps watch/);
  assert.match($("#develop-scope-now").textContent, /It stopped keeping watch at T4000\.$/);
  assert.ok(shown($("#develop-did")));
}

async function startingAndSavingItsSettings() {
  // Everything the boss runs, on this agent's executor with 40 turns a day: it says so while it
  // starts, its choices held.
  D.developState.unfolded = "w1";
  D.developShow(view("w1", "Keep the boss going", made({ budget })));
  $("#develop-watch-runs-on").value = "executor";
  await fire($("#develop-watch-runs-on"), "change");
  $("#develop-watch-turns").value = "40";
  await fire($("#develop-watch-turns"), "input");
  let release;
  gate = new Promise((resolve) => { release = resolve; });
  const executor = { ...budget, turns_per_day: 40, most_today: 40, turns_today: 0 };
  routes = {
    "POST /api/develop/sessions/w1/scope": (r) => {
      assert.deepEqual(r.body, { scope: "everything", turns_per_day: 40, runs_on: "executor" });
      return { body: view("w1", "Keep the boss going", keeping({ runs_on: "executor", budget: executor })) };
    },
  };
  radios()[1].checked = true;
  const starting = fire(radios()[1], "change");
  await tick();
  assert.equal($("#develop-scope-now").textContent, "Starting to keep watch…");
  assert.ok(radios().every((r) => r.disabled));
  assert.ok(radios()[1].checked);
  release();
  await starting;
  gate = Promise.resolve();
  assert.equal(toasts.at(-1), "This session keeps watch over everything the boss runs");
  assert.ok(shown($("#develop-watch")));
  assert.equal($("#develop-scope-now").textContent, "This session keeps watch over everything the boss runs.");
  assert.equal($("#develop-watch-runs-on").value, "executor");
  assert.equal($("#develop-watch-turns").value, "40");
  assert.ok($("#develop-watch-save").hidden && $("#develop-watch-cancel").hidden, "nothing changed yet");

  // A change of its turns shows Save watch settings, Cancel to its left; Cancel puts them back.
  $("#develop-watch-turns").value = "250";
  await fire($("#develop-watch-turns"), "input");
  assert.ok(shown($("#develop-watch-save")) && shown($("#develop-watch-cancel")));
  const actions = $("#develop-watch-save").parentNode.children;
  assert.ok(actions.indexOf($("#develop-watch-cancel")) < actions.indexOf($("#develop-watch-save")));
  assert.match($("#develop-watch-save").className, /\bprimary\b/);
  await fire($("#develop-watch-cancel"), "click");
  assert.equal($("#develop-watch-turns").value, "40");
  assert.ok($("#develop-watch-save").hidden);

  // Escape does the same; a word isn't a number of turns.
  $("#develop-watch-turns").value = "lots";
  await fire($("#develop-watch-turns"), "input");
  const sent = requests.length;
  await fire($("#develop-watch-save"), "click");
  assert.equal(requests.length, sent, "nothing sent");
  assert.equal($("#develop-scope-error").textContent, "Give its turns a day as a whole number, 1 or more.");
  assert.equal($("#develop-watch-turns").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#develop-watch-turns"));
  const escape = await fire($("#develop-watch-turns"), "keydown", { key: "Escape" });
  assert.ok(escape.defaultPrevented);
  assert.equal($("#develop-watch-turns").value, "40");
  assert.equal($("#develop-scope-error").textContent, "");
  assert.ok(!$("#develop-watch-turns").hasAttribute("aria-invalid"));

  // Enter saves: past the lead's turns, refused in the agent's words, what was typed kept.
  const refusal = "a watch takes a share of the lead's 200 turns a day: give from 1 to 200, not 250";
  routes = { "POST /api/develop/sessions/w1/scope": () => ({ status: 400, body: { error: refusal } }) };
  $("#develop-watch-turns").value = "250";
  await fire($("#develop-watch-turns"), "input");
  const enter = await fire($("#develop-watch-turns"), "keydown", { key: "Enter" });
  assert.ok(enter.defaultPrevented, "the composer doesn't send it");
  assert.deepEqual(requests.at(-1).body, { scope: "everything", turns_per_day: 250, runs_on: "executor" });
  assert.equal($("#develop-scope-error").textContent, refusal);
  assert.equal($("#develop-watch-turns").value, "250");
  assert.ok($("#develop-scope-watching").hidden, "no other session to open");

  // Saved: Saving… while it runs, then as the agent answers.
  const twenty = { ...executor, turns_per_day: 20, most_today: 20 };
  gate = new Promise((resolve) => { release = resolve; });
  routes = {
    "POST /api/develop/sessions/w1/scope": () => ({ body: view("w1", "Keep the boss going", keeping({ runs_on: "executor", budget: twenty })) }),
  };
  $("#develop-watch-turns").value = "20";
  await fire($("#develop-watch-turns"), "input");
  const saving = fire($("#develop-watch-save"), "click");
  await tick();
  assert.equal($("#develop-watch-save").textContent, "Saving…");
  assert.ok($("#develop-watch-save").disabled);
  release();
  await saving;
  gate = Promise.resolve();
  assert.equal(toasts.at(-1), "Watch settings saved");
  assert.equal($("#develop-scope-error").textContent, "");
  assert.equal($("#develop-watch-budget").textContent, "Turns today: 0 of 20 (a share of the lead's 200 a day).");
  assert.ok($("#develop-watch-save").hidden);
}

async function whatItDidListsEachChangeWithItsLink() {
  const did = [
    { at_ms: 9000, text: "closed issue acme/api#50, its work merged in #51", link: "https://github.com/acme/api/issues/50" },
    { at_ms: 8000, text: "moved step build of plan 7 to @office", link: "#plan-7" },
    { at_ms: 7000, text: "cancelled task 12", link: "#task-12" },
    { at_ms: 6000, text: "resumed run 7", link: "#run-run-7" },
    { at_ms: 5000, text: "noted it", link: "#develop-w1" },
  ];
  D.developShow(view("w1", "Keep the boss going", keeping({ did })));
  assert.ok(shown($("#develop-did")));
  assert.equal($("#develop-did").localName, "details", "folded, so the composer stays short");
  assert.equal($("#develop-did-h").textContent, "What it did keeping watch (5)");
  const items = $("#develop-did-list").children;
  assert.deepEqual(items.map((li) => li.textContent), did.map((d) => `${d.text} · T${d.at_ms}`), "newest first");
  const github = items[0].querySelector("a");
  assert.equal(github.getAttribute("href"), "https://github.com/acme/api/issues/50");
  assert.equal(github.getAttribute("target"), "_blank");
  assert.equal(github.getAttribute("aria-label"), `${did[0].text}, on GitHub (opens a new tab)`);
  const plan = new Element("li");
  plan.id = "plan-7";
  plan.setAttribute("tabindex", "-1");
  document.body.append(plan);
  const planButton = items[1].querySelector("button");
  assert.equal(planButton.getAttribute("aria-label"), `${did[1].text}: show plan 7 in Tasks`);
  await fire(planButton, "click");
  assert.equal(document.activeElement, plan);
  await fire(items[2].querySelector("button"), "click");
  assert.deepEqual(shownSteps, [12]);
  await fire(items[3].querySelector("button"), "click");
  assert.deepEqual(openedRuns, ["run-7"]);
  assert.equal(items[4].querySelector("button"), null, "this session itself: no link");

  // A session that never kept watch lists none; an agent without the watch shows none of it.
  D.developShow(view("s1", "Parser questions", made()));
  assert.ok($("#develop-did").hidden);
  D.developShow(view("s1", "Parser questions", undefined));
  assert.ok($("#develop-scope").hidden && $("#develop-watch").hidden && $("#develop-did").hidden);
  assert.ok(shown($("#develop-follow")));
}

async function theUpkeepToolsAskAsTheOtherChangesDo() {
  sandbox.state.tasks = [{ id: 31, plan: 7, step: "build", status: "waiting" }];
  // Its card isn't drawn (a closed plan's steps, or past a group's page, #3184): Show it in
  // Tasks is offered all the same, and draws it.
  const asking = (id, tool, args, more = {}) => ({
    role: "lead", text: "", at_ms: 100, approval: { id, tool, arguments: args, summary: "", state: "waiting", ...more },
  });
  const move = asking("a1", "move_step", { plan: 7, step: "build", to: "@office", why: "worker is busy" },
    { why: "Moving a step to or from another person's peer always asks you first." });
  D.developShow(view("w1", "Keep the boss going", keeping(), { messages: [move], waiting: { id: "a1" } }));
  const cards = () => $("#develop-feed").querySelectorAll(".develop-approval");
  let shownCard = cards()[0];
  assert.equal(shownCard.querySelector("h3").textContent, "Waiting for your approval: Move a step");
  const facts = (node) => node.querySelector(".develop-facts").children.map((n) => n.textContent);
  assert.deepEqual(facts(shownCard), ["Plan", "Plan 7", "Step", "build · Show it in Tasks", "Move to", "@office", "Why", "worker is busy"]);
  assert.match(shownCard.textContent, /As Move to… does: it runs there, in its folder\./);
  assert.match(shownCard.textContent, /always asks you first/);
  await fire(shownCard.querySelector(".develop-facts button"), "click");
  assert.deepEqual(shownSteps.at(-1), 31);
  const buttons = shownCard.children.at(-1).querySelectorAll("button").map((b) => b.textContent);
  assert.deepEqual(buttons, ["Reject…", "Approve"]);

  // Approving it answers as the other asks do.
  routes = {
    "POST /api/develop/approvals/a1": (r) => {
      assert.deepEqual(r.body, { approve: true });
      return { body: { session: view("w1", "Keep the boss going", keeping(), { messages: [{ ...move, approval: { ...move.approval, state: "approved", decided_ms: 300 } }] }) } };
    },
  };
  await fire(shownCard.children.at(-1).querySelector(".primary"), "click");
  shownCard = cards()[0];
  assert.equal(shownCard.querySelector("h3").textContent, "Approved: Move a step");

  const messages = [
    asking("a2", "pause_step", { plan: 7, step: "build" }, { state: "approved" }),
    asking("a3", "resume_step", { plan: 7, step: "build" }, { state: "rejected" }),
    asking("a4", "rerun_check", { repo: "acme/api", number: 51, check: "test" }, { state: "approved" }),
    asking("a5", "close_issue", { repo: "acme/api", number: 50, pull_requests: [51, "acme/web#9"], note: "Signing in works." }, { state: "approved" }),
  ];
  D.developShow(view("w1", "Keep the boss going", keeping(), { messages }));
  const [close, rerun, resume, pause] = cards();
  assert.equal(pause.querySelector("h3").textContent, "Approved: Pause a step");
  assert.match(pause.textContent, /As Pause step does: it doesn't start until it is resumed/);
  assert.equal(resume.querySelector("h3").textContent, "Rejected: Resume a step");
  assert.equal(rerun.querySelector("h3").textContent, "Approved: Re-run a check");
  assert.deepEqual(facts(rerun), ["Pull request", "acme/api#51", "Check", "test"]);
  assert.match(rerun.textContent, /once per head commit/);
  assert.equal(close.querySelector("h3").textContent, "Approved: Close an issue whose work merged");
  assert.deepEqual(facts(close), ["Issue", "acme/api#50", "Its work merged in", "#51, acme/web#9"]);
  assert.equal(close.querySelector('[aria-label="How its Done when is met"]').textContent, "Signing in works.");
}

async function whatWokeTheWatchSaysItsKinds() {
  const woke = {
    role: "event", at_ms: 600, text: "- The boss restarted at …\n- Plan 9, step build was paused by the owner",
    events: [
      { kind: "restarted", text: "The boss restarted at 2026-12-01 09:00:00 UTC.", at_ms: 590 },
      { kind: "step_paused", text: "Plan 9, step build was paused by the owner", at_ms: 595 },
      { kind: "signoff_waits", text: "Plan 9, step ship waits for a sign-off", at_ms: 596 },
    ],
  };
  D.developShow(view("w1", "Keep the boss going", keeping(), { messages: [woke] }));
  const row = $("#develop-feed").querySelector(".develop-event");
  assert.equal(row.querySelector("ul").getAttribute("aria-label"), "What happened in what the boss runs");
  assert.deepEqual(row.querySelectorAll(".develop-event-kind").map((k) => k.textContent),
    ["Boss restarted", "Step paused", "Sign-off waits"]);
}

async function theWatchSettingsSayWhatKeepingWatchCostsAndALighterModel() {
  // Under Change, the watch's settings say what keeping watch costs a day on Copilot (#2332), as
  // the agent estimates it: at the turns a day in the field, as typed (within the lead's), and for
  // a model above one premium request a turn, a lighter one, which a new session takes.
  const lighter = { model: "claude-sonnet-5.5", multiplier: 1, premium_requests_per_day: 100 };
  const estimate = { model: "claude-opus-5.5", multiplier: 15, turns_per_day: 100, premium_requests_per_day: 1500, lighter };
  D.developState.unfolded = "c1";
  D.developShow(view("c1", "What it costs", made({ estimate })));
  const cost = $("#develop-watch-cost");
  const light = $("#develop-watch-lighter");
  assert.ok(shown(cost) && shown(light));
  assert.equal(cost.textContent,
    "Keeping watch would cost up to 1,500 premium requests a day: 100 turns on claude-opus-5.5, each counting as 15 premium requests.");
  assert.equal(light.textContent,
    "A lighter model, claude-sonnet-5.5, would cost up to 100 premium requests a day, each turn counting as 1 premium request. "
      + "A session keeps its model: to keep watch on claude-sonnet-5.5, start a new session with it.");
  assert.deepEqual($("#develop-watch-turns").getAttribute("aria-describedby").split(" "),
    ["develop-watch-turns-hint", "develop-watch-cost", "develop-scope-error"]);
  $("#develop-watch-turns").value = "40";
  await fire($("#develop-watch-turns"), "input");
  assert.match(cost.textContent, /^Keeping watch would cost up to 600 premium requests a day: 40 turns on claude-opus-5.5,/);
  assert.match(light.textContent, /would cost up to 40 premium requests a day,/);
  $("#develop-watch-turns").value = "250";
  await fire($("#develop-watch-turns"), "input");
  assert.match(cost.textContent, /up to 1,500 premium requests a day: 100 turns/, "past the lead's 200: the agent's estimate");

  // Keeping watch, at its own turns: what it costs; on a model at one premium request a turn or
  // less, no lighter one.
  const own = { ...estimate, turns_per_day: 40, premium_requests_per_day: 600, lighter: { ...lighter, premium_requests_per_day: 40 } };
  D.developShow(view("c2", "What it costs", keeping({ estimate: own, budget: { ...budget, turns_per_day: 40, most_today: 40 } })));
  assert.equal(cost.textContent,
    "Keeping watch costs up to 600 premium requests a day: 40 turns on claude-opus-5.5, each counting as 15 premium requests.");
  D.developShow(view("c3", "What it costs", keeping({
    estimate: { model: "claude-haiku-5", multiplier: 0.33, turns_per_day: 30, premium_requests_per_day: 9.9, lighter: null },
    budget: { ...budget, turns_per_day: 30, most_today: 30 },
  })));
  assert.equal(cost.textContent,
    "Keeping watch costs up to 9.9 premium requests a day: 30 turns on claude-haiku-5, each counting as 0.33 premium requests.");
  assert.ok(light.hidden);
  assert.equal(light.textContent, "");

  // A multiplier Proofkin doesn't know: neither is the cost. On Claude, which bills its own price
  // (no estimate), it says nothing.
  D.developShow(view("c4", "What it costs", made({
    estimate: { model: "o9", multiplier: null, turns_per_day: 100, premium_requests_per_day: null, lighter: null },
  })));
  assert.equal(cost.textContent,
    "What keeping watch costs a day isn't known: Proofkin doesn't know how many premium requests a turn on o9 counts as.");
  D.developShow(view("c5", "What it costs", made({ estimate: null }), { provider: "claude" }));
  assert.ok(cost.hidden && light.hidden);
  assert.equal(cost.textContent, "");
  D.developState.unfolded = null;
}

(async () => {
  await aSecondSessionIsRefusedWithTheAgentsWordsAndAWayToTheOne();
  await keepingWatchShowsWhereItRunsItsTurnsAndItsSweeps();
  await itsSpentTurnsSayWhenItGoesOn();
  await pauseResumeAndStop();
  await startingAndSavingItsSettings();
  await theWatchSettingsSayWhatKeepingWatchCostsAndALighterModel();
  await whatItDidListsEachChangeWithItsLink();
  await theUpkeepToolsAskAsTheOtherChangesDo();
  await whatWokeTheWatchSaysItsKinds();
  console.log("ok: a lead session keeps watch: its scope, where it runs, its turns and what they cost, Pause, Stop, what it did with links, the refusal of a second, and the upkeep tools' asks");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
