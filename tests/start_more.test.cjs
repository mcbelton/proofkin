// Cases for Get started's Set up more (ui/start.js), run by tests/ui.rs: a capability per
// section, each on the small fake page of tests/fake-page.cjs with ui/index.html's Get started,
// Settings, main page and guided steps mounted, app.js's own functions and state
// (tests/app-loader.cjs), and the scripts of the capabilities' settings pages (tunnel.js,
// workers.js, settings.js, and standin.js's state). Each says the capability's state when it's set
// up and when it isn't, read from the agent's own settings as its settings page shows them, what
// it needs, and its button: the button opens its guided steps on its settings page, and a step
// acts on that page's own control (its card's button or field), never a copy of it.
//
//   node tests/start_more.test.cjs <workiq|standin|workers|mcp|access|approvals|schedules|conventions>
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");

const SECTIONS = ["workiq", "standin", "workers", "mcp", "access", "approvals", "schedules", "conventions"];
const [section] = process.argv.slice(2);
assert.ok(SECTIONS.includes(section), `usage: start_more.test.cjs <${SECTIONS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const stored = new Map();
const sandbox = loadApp({
  document,
  github: { repos: [] },
  Node,
  HTMLElement: Element,
  console,
  Event: function Event(type) {
    return newEvent(type);
  },
  localStorage: {
    getItem: (k) => stored.get(k) ?? null,
    setItem: (k, v) => stored.set(k, String(v)),
    removeItem: (k) => stored.delete(k),
  },
}, statement("const state ="), statement("let workiq ="), statement("let workiqChecking"), statement("let peerReviews ="),
statement("let savingPeerReviews"), statement("const PEER_REVIEW_HOW"), statement("const relative"),
statement("const andList"), statement("const DAY_KEYS"), statement("const LAST_STATUS"));
mount(index, "a", 'class="btn small" id="start-open"');
mount(index, "aside", 'class="setup-guide" id="setup-guide"');
mount(index, "div", 'class="layout"');
mount(index, "section", 'class="settings-page" id="settings"');
mount(index, "section", 'class="start-page" id="start"');
mount(index, "dialog", 'id="worker-dialog"', { ready: false });
mount(index, "dialog", 'id="worker-view-dialog"', { ready: false });
for (const file of ["tunnel.js", "workers.js", "settings.js", "start.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
// The Stand-in card's state, as standin.js declares it (the script wires its dialogs as it loads).
const standin = fs.readFileSync(path.join(ui, "standin.js"), "utf8");
const standinStart = standin.indexOf("const standinState = {");
vm.runInContext(standin.slice(standinStart, standin.indexOf("\n};", standinStart) + 3), sandbox, { filename: "standin.js" });

// The agent: what it answered (by path), and the requests it got.
const asked = [];
const answers = new Map();
const toasts = [];
const opened = [];
Object.assign(sandbox, {
  api: async (url, options = {}) => {
    asked.push(`${options.method ?? "GET"} ${url}`);
    const answer = answers.get(url);
    if (!answer) throw new Error(`the test agent doesn't answer ${url}`);
    return JSON.parse(JSON.stringify(answer));
  },
  toast: (text) => toasts.push(text),
  // These cases set each card's state directly before following its guide.
  settingReaders: () => ({}),
  // The dialogs the cards' own buttons open, as far as these tests follow them.
  openTools: (tab) => opened.push(`tools:${tab}`),
  openWorkiqSignIn: () => opened.push("workiq sign-in"),
  // No menu (ui/menu.js) is open in these tests.
  deferWhileMenuOpen: () => false,
});
const S = vm.runInContext("({ state, standinState, tunnelState, workerState, startPage, startGuide, startRender, startGuideRender, renderWorkiq, renderWorkers, renderTunnel, renderPeerReviews, renderSchedules, describeWhen, planConventionsLine, initSettings, initStart })", sandbox);
/** Sets one of app.js's own `let`s. */
const setLet = (name, value) => {
  sandbox.given = value;
  vm.runInContext(`${name} = given`, sandbox);
};

// The window: its address, and hashchange after it changes, as the browser does.
let hash = "#start";
const onHash = [];
const win = {
  location: {
    get hash() {
      return hash;
    },
    set hash(value) {
      const next = value === "" || value === "#" ? "" : value.startsWith("#") ? value : `#${value}`;
      if (next === hash) return;
      hash = next;
      setImmediate(() => {
        for (const listener of [...onHash]) {
          if (listener.once) onHash.splice(onHash.indexOf(listener), 1);
          listener.fn();
        }
      });
    },
  },
  addEventListener: (type, fn, options) => {
    if (type === "hashchange") onHash.push({ fn, once: options?.once });
  },
  setInterval: () => 0,
  clearInterval: () => {},
  setTimeout: () => 0,
};
const tick = () => new Promise((resolve) => setImmediate(resolve));
async function settle() {
  for (let i = 0; i < 5; i += 1) await tick();
}

/** GET /api/start for an agent whose five steps are done, with folder app (acme/app). */
const step = (id) => ({ id, title: `Step ${id}`, why: `Why ${id}.`, done: true, detail: "Done" });
answers.set("/api/start", {
  show: false,
  facts: {
    profile: "boss", providers: ["copilot"], github: { user: "alice", host: "github.com", scopes: ["repo", "workflow"] },
    folders: [{ name: "app", repo: "acme/app", checks: { test: "npm test" } }], here: true, limits: "tasks at once: 2",
    workers: [], invites: 0, sessions: 1,
  },
  accounts: [],
  scopes: ["repo", "workflow"],
  steps: ["provider", "github", "repository", "machines", "build"].map(step),
});

const clean = (text) => text.replace(/\s+/g, " ").trim();
const item = (id) => $(`#start-more li[aria-labelledby="start-more-${id}-h"]`);
const statusOf = (id) => clean($(`#start-more-${id}-status`).textContent);
const needsOf = (id) => {
  const needs = $(`#start-more-${id}-needs`);
  return needs && clean(needs.textContent);
};
const openOf = (id) => $(`#start-more-${id}-open`);
const guideSteps = () => $("#setup-guide-steps").children;
const stepGo = (id, n) => $(`#setup-guide-${id}-${n}-go`);
const listen = (selector, name) => $(selector).addEventListener("click", () => opened.push(name));

/** Redraws Get started as its poll does. */
function redraw() {
  S.startRender();
  S.startGuideRender();
}

/** Asserts capability `id`'s item: set up (with `detail`) or not (with `detail` and `needs`). */
function expectItem(id, name, done, detail, needs = null) {
  assert.equal(item(id).getAttribute("data-done"), String(done));
  assert.equal(item(id).querySelector(".step-mark").textContent, done ? "✓" : "•");
  assert.equal(clean($(`#start-more-${id}-h`).textContent), name);
  assert.equal(statusOf(id), `${done ? "Set up" : "Not set up"}: ${detail}`);
  assert.equal(needsOf(id), needs && `Needs: ${needs}`);
  const verb = done ? "Change" : "Set up";
  assert.equal(openOf(id).textContent, verb);
  assert.equal(openOf(id).getAttribute("aria-label"), `${verb} ${name}`);
  assert.equal(openOf(id).getAttribute("type"), "button");
}

/** Opens capability `id`'s guided steps with its button: its settings page shows them. */
async function openGuide(id, name, route) {
  await fire(openOf(id), "click");
  await settle();
  assert.equal(hash, route);
  assert.equal($("#start").hidden, true);
  assert.equal($("#setup-guide").hidden, false);
  assert.equal($("#setup-guide-h").textContent, `Set up ${name}`);
  assert.equal(document.activeElement, $("#setup-guide-h"), "focus goes to the guided steps");
  if (route.startsWith("#settings/")) {
    assert.equal($("#settings").hidden, false);
    assert.equal($(`#settings-${route.split("/")[1]}`).hidden, false, `${route}'s section shows under the steps`);
  } else {
    assert.equal($("#settings").hidden, true);
    assert.equal($(".layout").hidden, false);
  }
}

/** Does guided step `n` of `id`, and waits for the page to follow it. */
async function doStep(id, n) {
  const go = stepGo(id, n);
  assert.ok(go, `step ${n} of ${id} has its action`);
  assert.equal(go.disabled, false, `step ${n} of ${id} can act`);
  await fire(go, "click");
  await settle();
}

/** Back to Get started: the guided steps close, and focus goes back to the capability's button. */
async function back(id) {
  assert.equal($("#setup-guide-back").getAttribute("href"), "#start");
  win.location.hash = "#start";
  await settle();
  assert.equal($("#start").hidden, false);
  assert.equal($("#setup-guide").hidden, true);
  assert.equal(document.activeElement, openOf(id));
}

async function main() {
  S.initSettings(win);
  S.initStart(win);
  await settle();
  assert.equal($("#start").hidden, false);
  assert.equal(item(section).getAttribute("data-done"), "unknown", "it waits for its settings to load");
  assert.equal(statusOf(section), "Reading its settings…");

  if (section === "workiq") {
    const name = "Work IQ and Microsoft 365";
    setLet("workiq", { signed_in: false, own: true, holder: "boss", line: null, not_used: null });
    S.renderWorkiq();
    redraw();
    expectItem("workiq", name, false, "Not signed in to Microsoft 365",
      "a sign-in with your Microsoft 365 account, through Microsoft's Work IQ CLI or your organization's own app");
    await openGuide("workiq", name, "#settings/workiq");
    assert.equal(guideSteps().length, 3);
    assert.equal(clean($("#setup-guide-status").textContent).startsWith("Not set up: Not signed in to Microsoft 365"), true);
    // Check and Budget… are on the card only once it's signed in.
    assert.equal(stepGo("workiq", 2).disabled, true);
    assert.equal(stepGo("workiq", 3).disabled, true);
    await doStep("workiq", 1);
    assert.deepEqual(opened, ["workiq sign-in"], "step 1 clicks the Work IQ card's own Sign in…");

    setLet("workiq", { signed_in: true, own: true, holder: "boss", line: "alice@contoso.com, through the Work IQ CLI" });
    redraw();
    assert.equal(guideSteps()[0].getAttribute("data-done"), "true");
    assert.equal(stepGo("workiq", 1), null, "a done step has no action");
    assert.equal(clean(guideSteps()[0].textContent).startsWith("✓Done: Sign in"), true);
    await back("workiq");
    expectItem("workiq", name, true, "Signed in: alice@contoso.com, through the Work IQ CLI");
    // A digital worker that uses its owner's account, not signed in.
    setLet("workiq", { signed_in: false, own: false, holder: "boss", hint: "proofkin workiq login --profile boss" });
    redraw();
    expectItem("workiq", name, false, "Uses boss's Work IQ account, which isn't signed in", "boss's Work IQ sign-in");
  }

  if (section === "standin") {
    setLet("workiq", { signed_in: false, own: true, holder: "boss" });
    S.renderWorkiq();
    S.standinState.info = {
      enabled: false, active: false, topics: [],
      inactive: [{ id: "off", reason: "it's off" }, { id: "no-topics", reason: "it has no topics" }],
    };
    redraw();
    expectItem("standin", "Stand-in", false, "Off",
      "a Work IQ sign-in: it reads and answers your Teams chats through Work IQ, a topic to answer from and turning it on");
    await openGuide("standin", "Stand-in", "#settings/standin");
    assert.deepEqual(guideSteps().map((li) => li.querySelector(".btn")?.textContent),
      ["Sign in…", "Set up…", "Turn on", "Try a question…"]);
    // Turn on shows on the card once its state has loaded.
    assert.equal(stepGo("standin", 3).disabled, true);
    listen("#standin-open", "standin set up");
    await doStep("standin", 2);
    assert.deepEqual(opened, ["standin set up"], "step 2 clicks the Stand-in card's own Set up…");
    // Step 1 signs in on Work IQ's own page, then comes back.
    await doStep("standin", 1);
    assert.equal(hash, "#settings/workiq");
    assert.deepEqual(opened, ["standin set up", "workiq sign-in"]);

    setLet("workiq", { signed_in: true, own: true, holder: "boss", line: "alice@contoso.com" });
    S.standinState.info = { enabled: true, active: true, inactive: [], topics: [{ name: "billing" }, { name: "on-call" }] };
    $("#standin-toggle").hidden = false;
    redraw();
    assert.deepEqual(guideSteps().map((li) => li.getAttribute("data-done")), ["true", "true", "true", "false"]);
    await back("standin");
    expectItem("standin", "Stand-in", true, "On, with the topics billing and on-call; answering now");
    S.standinState.info = { enabled: true, active: false, inactive: [{ id: "no-topics", reason: "it has no topics" }], topics: [] };
    redraw();
    expectItem("standin", "Stand-in", false, "On, with no topic to answer from", "a topic to answer from");
  }

  if (section === "workers") {
    const name = "Digital workers";
    Object.assign(S.workerState, { loaded: true, canOwn: true, owner: null, list: [] });
    S.renderWorkers();
    redraw();
    expectItem("workers", name, false, "None yet", "a worker of yours: its name, the provider it runs on and the folders it may use");
    await openGuide("workers", name, "#settings/workers");
    answers.set("/api/workers?accounts=true", {
      profile: "boss", can_own: true, workers: [], folders: [], signed_in: [],
    });
    assert.equal($("#worker-form"), null);
    let resets = 0;
    sandbox.onDialogReady("#worker-dialog", () => { $("#worker-form").reset = () => { resets += 1; }; });
    listen("#add-worker-btn", "new worker");
    await doStep("workers", 1);
    assert.deepEqual(opened, ["new worker"]);
    assert.equal(resets, 1);
    assert.ok($("#worker-dialog").open, "the Digital workers card's own dialog opens");
    assert.equal(document.activeElement, $("#worker-name"));
    await fire($("#worker-cancel"), "click");
    assert.equal(document.activeElement, $("#add-worker-btn"));
    await doStep("workers", 2);
    assert.equal(document.activeElement, $("#worker-list"));

    S.workerState.list = [{ name: "mail-triage" }, { name: "notes" }];
    redraw();
    assert.equal(guideSteps()[0].getAttribute("data-done"), "true");
    await back("workers");
    expectItem("workers", name, true, "Yours: mail-triage and notes");
    Object.assign(S.workerState, { canOwn: false, owner: "carol", list: [] });
    redraw();
    expectItem("workers", name, false, "This agent is a digital worker of carol: only its owner creates workers");
  }

  if (section === "mcp") {
    const name = "MCP servers";
    S.state.me = { serving: true, shares: [{ name: "data", mcp: [] }, { name: "app", mcp: [] }] };
    redraw();
    expectItem("mcp", name, false, "None offered",
      "an MCP server offered in a shared folder: from a template, an MCP configuration file or by hand");
    await openGuide("mcp", name, "#settings/tools");
    await doStep("mcp", 1);
    assert.deepEqual(opened, ["tools:mcp"], "step 1 opens Plugins & tools at its own MCP servers tab");
    await doStep("mcp", 2);
    assert.equal(hash, "#settings/folders");
    assert.equal(document.activeElement, $("#facts-shares"));

    S.state.me = { serving: true, shares: [{ name: "data", mcp: [] }, { name: "app", mcp: [{ name: "workiq" }, { name: "azure" }] }] };
    redraw();
    assert.equal(guideSteps()[0].getAttribute("data-done"), "true");
    await back("mcp");
    expectItem("mcp", name, true, "Offered: workiq in app and azure in app");
    S.state.me = { serving: false, shares: [] };
    redraw();
    expectItem("mcp", name, false, "None offered",
      "this agent serving peers: start it with --serve and an MCP server offered in a shared folder");
  }

  if (section === "access") {
    const name = "Remote access";
    S.state.me = { ui_hosts: [] };
    S.tunnelState.info = { ready: "not-installed", install: "winget install Microsoft.devtunnel", sign_in: "devtunnel user login", docs: "https://example.com/devtunnel", port: 53817 };
    S.renderTunnel();
    redraw();
    expectItem("access", name, false, "devtunnel not installed",
      "the devtunnel CLI, installed and signed in and a private tunnel, set up and started");
    await openGuide("access", name, "#settings/access");
    await doStep("access", 1);
    assert.equal(document.activeElement, $("#tunnel"), "step 1 shows the card's own commands");
    assert.equal(stepGo("access", 2).disabled, true, "Set up shows on the card once the CLI is ready");

    S.tunnelState.info = { ready: "ready", login: "alice", port: 53817, fixed_port: true, missing: [] };
    S.renderTunnel();
    redraw();
    assert.equal(guideSteps()[0].getAttribute("data-done"), "true");
    const tunnel = { url: "https://abc-53817.devtunnels.ms", id: "abc", port: 53817, host: "abc-53817.devtunnels.ms", host_allowed: true };
    answers.set("/api/tunnel/setup", { ready: "ready", port: 53817, fixed_port: true, tunnel, hosted: false, log: "tunnel.log" });
    await doStep("access", 2);
    await settle();
    assert.ok(asked.includes("POST /api/tunnel/setup"), "step 2 clicks the card's own Set up");
    redraw();
    assert.equal(guideSteps()[1].getAttribute("data-done"), "true");
    assert.equal(stepGo("access", 3).textContent, "Start");
    assert.equal(stepGo("access", 3).disabled, false);
    assert.equal(clean($("#setup-guide-status").textContent), "Not set up: Stopped; it needs the tunnel started");

    S.tunnelState.info = { ...S.tunnelState.info, hosted: true, hosting: { running: true }, check: { ok: true } };
    redraw();
    await back("access");
    expectItem("access", name, true, "Running · healthy, at https://abc-53817.devtunnels.ms");
  }

  if (section === "approvals") {
    const name = "Peer approvals";
    const reviews = {
      serving: true, login: "alice", peers: [], offers: [], folders: ["app"], skills: [], agents: [],
      never_approve: [".github/**"], max_lines: 1000, per_hour: 10,
    };
    setLet("peerReviews", reviews);
    S.renderPeerReviews();
    redraw();
    expectItem("approvals", name, false, "Off", "a peer on the allowlist to review for and a repository it reviews, with Approve chosen");
    await openGuide("approvals", name, "#settings/agent/pull-request-reviews");
    assert.equal(stepGo("approvals", 3).disabled, true, "Review for lists the allowlist's peers");
    listen("#add-peer-btn", "add peer");
    await doStep("approvals", 1);
    assert.equal(hash, "#settings/peers");
    assert.deepEqual(opened, ["add peer"], "step 1 clicks the allowlist's own Add peer");

    S.state.trusted = [{ name: "carol", id: "c3" }];
    setLet("peerReviews", { ...reviews, peers: ["carol"] });
    S.renderPeerReviews();
    redraw();
    assert.equal(guideSteps()[0].getAttribute("data-done"), "true");
    await doStep("approvals", 2);
    assert.equal(hash, "#settings/agent/pull-request-reviews");
    assert.equal(document.activeElement, $("#peer-reviews-repo"));
    await doStep("approvals", 3);
    assert.equal(document.activeElement.getAttribute("value"), "carol");
    await doStep("approvals", 4);
    assert.equal(document.activeElement, $("#peer-reviews-approve"), "step 4 goes to the form's own Approve");
    await doStep("approvals", 5);
    assert.equal(document.activeElement, $("#peer-reviews-save"));

    const offer = { repo: "acme/app", requesters: ["carol"], engine_label: "code-review", approve: {} };
    setLet("peerReviews", { ...reviews, peers: ["carol"], offers: [offer] });
    redraw();
    await back("approvals");
    expectItem("approvals", name, false, "Reviews acme/app without approving", "a repository it reviews, with Approve chosen");
    setLet("peerReviews", { ...reviews, peers: ["carol"], offers: [{ ...offer, approve: { carol: { mode: "ask" } } }] });
    redraw();
    expectItem("approvals", name, true, "acme/app: asks you before approving for carol");
    setLet("peerReviews", { ...reviews, serving: false, login: null });
    redraw();
    expectItem("approvals", name, false, "Off",
      "this agent serving peers: start it with --serve, a GitHub sign-in, to post its reviews, a peer on the allowlist to review for and a repository it reviews, with Approve chosen");
  }

  if (section === "schedules") {
    const name = "Schedules";
    S.renderSchedules([]);
    redraw();
    expectItem("schedules", name, false, "None yet", "a plan, written or picked in Plan mode and when it runs");
    await openGuide("schedules", name, "");
    // Schedule… shows with Plan mode.
    assert.equal(stepGo("schedules", 2).disabled, true);
    listen('#composer [data-mode="plan"]', "plan mode");
    await doStep("schedules", 1);
    assert.deepEqual(opened, ["plan mode"], "step 1 clicks the composer's own Plan");
    assert.ok($(".composer-top").contains($("#schedule-open")), "Schedule is in the Plan toolbar");
    assert.ok(!$("#schedule-open").closest("[popover]"), "the guide needn't open a menu first");
    $("#playbook-opts").hidden = false;
    redraw();
    listen("#schedule-open", "schedule");
    await doStep("schedules", 2);
    assert.deepEqual(opened, ["plan mode", "schedule"], "step 2 clicks the plan's own Schedule…");
    await doStep("schedules", 3);
    assert.equal(document.activeElement, $("#schedules-h"));

    const parts = { days: ["mon", "tue", "wed", "thu", "fri"], time: "09:00" };
    const nightly = { name: "nightly-learn", enabled: true, when: "weekdays 09:00", when_parts: parts, steps: 2, plan: "learn @me Learn" };
    S.renderSchedules([nightly]);
    redraw();
    assert.equal(guideSteps()[1].getAttribute("data-done"), "true");
    await back("schedules");
    expectItem("schedules", name, true, `nightly-learn (${S.describeWhen(parts, "weekdays 09:00")})`);
    S.renderSchedules([{ ...nightly, enabled: false }]);
    redraw();
    expectItem("schedules", name, false, "All paused: nightly-learn", "one resumed, or a new one");
  }

  if (section === "conventions") {
    const name = "Plan conventions";
    S.state.me = { serving: true, shares: [{ name: "data" }, { name: "notes" }] };
    redraw();
    expectItem("conventions", name, false, "No linked repository", "a linked repository and .proofkin/plan-conventions.md in it");
    await openGuide("conventions", name, "#settings/folders");
    // Link repo… shows on Settings › GitHub once signed in to GitHub: until then the step says so.
    await doStep("conventions", 1);
    assert.equal(hash, "#settings/github");
    assert.equal($("#setup-guide-error").textContent, "Link repo… isn't on its page now: do the steps before it first.");
    $("#link-repo-btn").hidden = false;
    listen("#link-repo-btn", "link repo");
    redraw();
    await doStep("conventions", 1);
    assert.deepEqual(opened, ["link repo"], "step 1 clicks GitHub's own Link repo");
    assert.equal($("#setup-guide-error").textContent, "");

    S.state.me = { serving: true, shares: [{ name: "data" }, { name: "app", plan_conventions: { kept: false } }] };
    redraw();
    assert.equal(guideSteps()[0].getAttribute("data-done"), "true");
    const how = stepGo("conventions", 2);
    assert.equal(how.getAttribute("href"), "https://github.com/mcbelton/proofkin/blob/main/docs/plan-conventions.md");
    assert.equal(how.getAttribute("target"), "_blank");
    await doStep("conventions", 3);
    assert.equal(hash, "#settings/folders");
    assert.equal(document.activeElement, $("#facts-shares"));
    await back("conventions");
    expectItem("conventions", name, false, "None in app", ".proofkin/plan-conventions.md in the repository, by pull request");

    const error = "colour: isn't a plan convention (squad, checks, verify, wait, shared, steps)";
    S.state.me = { serving: true, shares: [{ name: "app", plan_conventions: { kept: false, error } }] };
    redraw();
    expectItem("conventions", name, false, `app's .proofkin/plan-conventions.md is left out: ${error}`, "the file fixed, by pull request");
    S.state.me = { serving: true, shares: [{ name: "app", plan_conventions: { kept: true } }] };
    redraw();
    expectItem("conventions", name, true, "Kept by app");
    const skipped = ["`colour:` isn't known to this agent (v1.2.3): it is left out", "squad: \"a b\" isn't a squad's name: it is left out"];
    S.state.me = { serving: true, shares: [{ name: "app", plan_conventions: { kept: true, skipped } }, { name: "web", plan_conventions: { kept: true } }] };
    redraw();
    expectItem("conventions", name, true, `Kept by app and web; in app's, ${skipped[0]}; in app's, ${skipped[1]}`);
    // Settings › Shared folders says it on the folder's line.
    assert.equal(S.planConventionsLine({ kept: true }), "Plan conventions: kept in .proofkin/plan-conventions.md");
    assert.equal(S.planConventionsLine({ kept: true, skipped }), `Plan conventions: kept in .proofkin/plan-conventions.md; ${skipped.join("; ")}`);
    assert.equal(S.planConventionsLine({ kept: false }), "Plan conventions: none (.proofkin/plan-conventions.md)");
    assert.equal(S.planConventionsLine({ kept: false, error }), `Plan conventions: .proofkin/plan-conventions.md is left out: ${error}`);
  }

  assert.match($("#start-more-summary").textContent, /^\d of 8 set up/);
  console.log(`ok: Set up more says whether ${section} is set up and what it needs, and its guided steps act on its settings page's own controls`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
