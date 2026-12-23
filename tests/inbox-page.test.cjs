// The Inbox's setup controls on the whole page (#2563), run by tests/ui.rs. Unlike the other
// Inbox tests, which load inbox.js alone and call initInbox() themselves, this one loads the
// whole page as a browser does (tests/whole-page.cjs), opens the Inbox's page at #inbox (#3523),
// and then drives the Inbox's Ignored
// fold, Settings › Inbox (its handlers and Assigned work) and the GitHub tracker's Inbox
// settings with clicks as a browser makes them. Each save must send its one request to the
// agent, and Cancel none.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const {
  $, Event, EventSource, InputEvent, Versioned, answer, consts, context, document, intervals, load, location,
  navigate, navigations, pageErrors, requests, scripts, settle, toasts, version, win,
} = require("./whole-page.cjs");

const at = (src) => scripts.findIndex((s) => s.src === src);
// What broke the Inbox (#2563): scripts after app.js, which wires the page up.
assert.ok(at("/app.js") < at("/inbox.js") && at("/app.js") < at("/settings.js"));

/// The requests that change something (not GETs) sent while `work` ran. The handler dialog's
/// questions for its Rule of Two's legs (#2668) change nothing, and are left out.
async function writes(work) {
  const before = requests.length;
  await work();
  await settle();
  return requests.slice(before).filter((r) => r.method !== "GET" && r.path !== "/api/inbox/actions/rule-of-two");
}

// ---------- what the agent has ----------
const APP = "github.com/acme/app";
const review = {
  kind: "review", about: "Someone asks you to review a pull request", on: true, actions: { review: { policy: "practice" } }, auto: "away",
  budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 }, about_shown: "Someone asks you to review a pull request",
};
let handlerList = [review];
const handlersAnswer = () => ({
  handlers: handlerList,
  actions: [
    { action: "reply", about: "reply in the Teams thread it was asked in", policy: "practice" },
    { action: "review", about: "comment on or review a pull request, in its threads", policy: "practice" },
  ],
  policies: ["off", "practice", "ask", "auto"],
  places: [{ place: "one-on-one", about: "your 1:1 chats in Teams" }, { place: "github", about: "GitHub's notifications" }],
  builtins: [{
    name: "assigned-work", kind: "work-item", about: "An issue or a work item assigned to you",
    follow: { until: "pull-request-merged", every_mins: 30, for_hours: 168, max_runs: 10 },
  }],
  auto_approvals_forbidden_by: null,
});
const me = {
  name: "boss", short: "abc123", id: "abc123def456", ticket: "ticket0123456789abcdefghij", profile: "boss", version,
  network: "internet", relay: "relay.example", service: true, paused: false, standby: false,
  providers: ["copilot"], accounts: [{ provider: "copilot", account: "ada" }], models: {},
  access: "workspace-write", workspace: "C:/work", serving: true, can_invite: false,
  ui_hosts: [], ui_hosts_link_only: [], shares: [],
};
answer("GET /api/state", () => ({
  me, peers: [], trusted: [], squads: [], feed: [], tasks: [], ignored: [], projects: [], peer_names: {}, approvals: [], builtin_checks: [], seq: 1,
}));
answer("GET /api/inbox/actions", handlersAnswer);
answer("POST /api/inbox/actions", (sent) => {
  const handler = { ...review, ...sent, about_shown: sent.about };
  handlerList = [...handlerList, handler];
  return { handler, notice: null, handlers: handlersAnswer() };
});
answer("PUT /api/inbox/actions/review", (sent) => {
  const handler = { ...review, ...sent, about_shown: sent.about };
  handlerList = handlerList.map((h) => (h.kind === "review" ? handler : h));
  return { handler, notice: null, handlers: handlersAnswer() };
});
const inboxRepo = {
  name: APP, host: "github.com", slug: "acme/app", connected: true, on: false, description: "", channels: [], review_in: [],
};
answer("GET /api/inbox/repos", () => ({ repos: [inboxRepo] }));
answer("PUT /api/inbox/repos", (sent) => {
  Object.assign(inboxRepo, sent);
  return { repos: [inboxRepo] };
});
answer("GET /api/github", {
  account: { user: "ada", host: "github.com" }, serving: true,
  accounts: [{ login: "ada", host: "github.com", active: true, scopes: ["repo"] }],
  repos: [{ name: APP, slug: "acme/app", host: "github.com", branch: "main", branches: [] }],
});
answer("GET /api/standin", {
  enabled: false, active: false, inactive: [{ reason: "it is off" }], name: "boss",
  away: { setting: "auto", setting_shown: "Automatic", away: false }, label: { text: "Stand-in" },
  polls: { last_ms: null, service: true, read: [], gaps: [] },
  offer: {
    knowledge: [], mcp: [],
    skills: [{ name: "release-notes", description: "Writes a release's notes" }, { name: "bug-triage", description: "Sorts new bugs" }],
  },
  topics: [],
});
// The Inbox's requests: ignored ones, folded apart.
const ignoredRequest = (id, asked) => ({
  id, state: "ignored", revision: 1, asked_ms: asked, headline: "Weekly digest", from: "News", item_count: 1,
  places: [{ source: "mail", source_name: "mail", where: "Inbox", link: null, at_ms: asked }], link: null, refs: [], account: null,
  triage: {
    verdict: "none", kind: null, repo: null, missing: [], confidence: 80, summary: "", why: "A newsletter.", at_ms: asked, model: null,
    by: "rules", current: true,
  },
  graded: null, grades: [],
});
let ignoredRequests = [ignoredRequest("e5f6a7b8", 9500)];
// GET /api/inbox as the agent versions it (#3181): a full answer, or with ?since= what changed
// since that version; a 304 for an If-None-Match of the version it is at. `inboxChanged` holds
// the version each request was added at, last changed at and removed at.
let inboxVersion = 1_700_000_000_000;
const inboxChanged = new Map(ignoredRequests.map((r) => [r.id, { added: inboxVersion, changed: inboxVersion, removed: null }]));
/// The Inbox's requests are `next` from now on: the collection event that says so.
function setInbox(next) {
  inboxVersion += 1;
  const was = new Map(ignoredRequests.map((r) => [r.id, JSON.stringify(r)]));
  const changes = [];
  for (const r of next) {
    if (!was.has(r.id)) {
      inboxChanged.set(r.id, { added: inboxVersion, changed: inboxVersion, removed: null });
      changes.push({ id: r.id, kind: "added" });
    } else if (was.get(r.id) !== JSON.stringify(r)) {
      inboxChanged.get(r.id).changed = inboxVersion;
      changes.push({ id: r.id, kind: "changed" });
    }
  }
  for (const id of was.keys()) {
    if (next.some((r) => r.id === id)) continue;
    inboxChanged.get(id).removed = inboxVersion;
    changes.push({ id, kind: "removed" });
  }
  ignoredRequests = next;
  return { type: "collection", collection: "inbox", version: inboxVersion, changes, truncated: false };
}
answer("GET /api/inbox", (_, { path: asked, headers }) => {
  const etag = `W/"inbox-${inboxVersion}"`;
  if (headers["If-None-Match"] === etag) return new Versioned(304, null, etag);
  const own = { on: true, counts: { ignored: ignoredRequests.length }, tallies: {} };
  const since = new URL(asked, location.origin).searchParams.get("since");
  if (since === null) {
    return new Versioned(200, { collection: "inbox", version: inboxVersion, since: null, full: true, items: ignoredRequests, ...own }, etag);
  }
  const from = Number(since);
  const at = (id) => inboxChanged.get(id);
  return new Versioned(200, {
    collection: "inbox", version: inboxVersion, since: from, full: false,
    added: ignoredRequests.filter((r) => at(r.id).added > from),
    changed: ignoredRequests.filter((r) => at(r.id).added <= from && at(r.id).changed > from),
    removed: [...inboxChanged].filter(([, v]) => v.removed !== null && v.removed > from && v.added <= from).map(([id]) => id),
    ...own,
  }, etag);
});
answer("GET /api/inbox/runs", { runs: [] });
answer("GET /api/inbox/follows", { follows: [] });
let assigned = { settings: { work_repositories_only: false, me: {}, members: {} }, error: null, follows: [] };
answer("GET /api/inbox/assigned-work", () => assigned);
answer("PUT /api/inbox/assigned-work", (sent) => {
  assigned = { ...assigned, settings: sent };
  return assigned;
});
// What the page reads first, as it starts (startSession).
answer("GET /api/playbooks", { playbooks: [] });
answer("GET /api/skills", { skills: [], agents: [] });
answer("GET /api/workiq", { own: true, signed_in: false, profile: "boss", hint: "proofkin auth login workiq --profile boss" });
answer("GET /api/tracker", { linked: false, signed_in: true, other: [] });

// ---------- the cases ----------
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
async function click(node) {
  assert.ok(node, "the control is on the page");
  node.click();
  await settle();
}
async function type(input, text) {
  input.value = text;
  input.dispatchEvent(new InputEvent("input", { bubbles: true }));
  await settle();
}
/// Picks `value` in `select`, as the browser does once the owner picks its option.
async function choose(select, value) {
  assert.ok(select.querySelectorAll("option").some((o) => o.value === value), `${select.id} offers ${value}`);
  select.value = value;
  select.dispatchEvent(new InputEvent("input", { bubbles: true }));
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}
/// Opens Settings › `section` with clicks, as the owner does.
async function openSettings(section) {
  await click($("#settings-open"));
  await click($(`#settings-nav a[data-section="${section}"]`));
  assert.equal($(`#settings-${section}`).hidden, false, `Settings › ${section} shows`);
}

(async () => {
  // As parsed, before any script: the Inbox's dialogs can't be saved, and the repository's
  // form doesn't close its dialog on its own, so nothing is lost until inbox.js wires them.
  for (const name of ["handler", "repo", "assigned"]) {
    const content = $(`#inbox-${name}-dialog`).firstElementChild.content;
    assert.equal(content.querySelector(`#inbox-${name}-save`).disabled, true, `${name}'s Save waits for inbox.js`);
    if (name === "repo") assert.notEqual(content.querySelector("#inbox-repo-form").getAttribute("method"), "dialog");
  }
  await load();
  assert.deepEqual(pageErrors, [], "the page loads without an error it doesn't catch");
  // app.js looks for the functions and values of the scripts after it (inbox.js, standin.js,
  // settings.js, start.js…) and uses them only if they are there; once the page has loaded,
  // they all are.
  const app = consts.get("APP_JS");
  const guarded = new Set([...app.matchAll(/typeof (\w+) === "function"/g)].map(([, name]) => name));
  for (const name of ["initInbox", "loadInbox", "loadInboxHandlers", "loadInboxAssigned", "loadStandinInfo", "loadOwnerName", "startRender"]) {
    assert.ok(guarded.has(name), `app.js looks for ${name}`);
  }
  const missing = [...guarded].filter((name) => vm.runInContext(`typeof ${name}`, context) !== "function");
  assert.deepEqual(missing, [], "every function app.js looks for is on the page");
  const values = new Set([...app.matchAll(/typeof (\w+) [!=]== "undefined"/g)].map(([, name]) => name));
  assert.ok(values.has("settingsPage") && values.has("workerState"), "app.js looks for settings.js's and workers.js's state");
  const undefinedValues = [...values].filter((name) => vm.runInContext(`typeof ${name}`, context) === "undefined");
  assert.deepEqual(undefinedValues, [], "every value app.js looks for is on the page");
  // The page's first read ran only what Needs you lists of the Inbox (#3523); the settings it
  // guards (the Inbox's Assigned work, the stand-in's and the owner's name) wait until a page of
  // them shows (#3182).
  let read = new Set(requests.filter((r) => r.method === "GET").map((r) => r.path.split("?")[0]));
  assert.ok(read.has("/api/inbox/runs"), "the page read what waits on the owner as it started");
  for (const path of ["/api/inbox", "/api/inbox/actions"]) {
    assert.ok(!read.has(path), `the page waits for the Inbox's page to read ${path}`);
  }
  const SETTINGS_READS = ["/api/inbox/assigned-work", "/api/standin", "/api/profile/name"];
  for (const path of SETTINGS_READS) assert.ok(!read.has(path), `the page waits to read ${path}`);
  // The Inbox's page opens: it reads the Inbox and its handlers.
  navigate("#inbox");
  await settle();
  read = new Set(requests.filter((r) => r.method === "GET").map((r) => r.path.split("?")[0]));
  for (const path of ["/api/inbox", "/api/inbox/actions"]) {
    assert.ok(read.has(path), `the Inbox's page read ${path} as it opened`);
  }
  assert.equal($("#inbox-page").hidden, false, "the Inbox's page shows");
  assert.equal($(".layout").hidden, true, "in place of the panes");
  assert.equal($("#inbox-handler-add"), null, "reading the Inbox's handlers didn't build Settings");

  // The Inbox's Ignored fold: opened, it stays open when the Inbox is drawn again, and closed,
  // stays closed. The Inbox is read again on its collection events (#3181), never on a timer:
  // each event's read asks for what changed since the version the page has.
  const fold = $("#inbox-ignored");
  const summary = $("#inbox-ignored-summary");
  const timed = intervals.filter((t) => /loadInbox|loadStandinLog|readKept/.test(String(t.fn)));
  assert.deepEqual(timed, [], "no timer reads the Inbox or the stand-in's log, queue or digest");
  const slow = intervals.find((t) => t.fn.name === "refreshSlowPanels");
  assert.equal(slow?.ms, 5 * 60 * 1000, "the slow panels are read again every 5 minutes at most");
  const stream = EventSource.last;
  assert.ok(stream?.onmessage, "the page listens to the agent's events");
  const inboxReads = (from) => requests.slice(from).filter((r) => r.method === "GET" && r.path.split("?")[0] === "/api/inbox");
  const again = async (next) => {
    const from = requests.length;
    const had = inboxVersion;
    stream.onmessage({ data: JSON.stringify(setInbox(next)) });
    await settle();
    const reads = inboxReads(from);
    assert.deepEqual(reads.map((r) => r.path), [`/api/inbox?limit=50&since=${had}`], "one read of what changed since");
    assert.equal(reads[0].headers["If-None-Match"], `W/"inbox-${had}"`);
  };
  assert.equal($("#inbox-panel").hidden, false, "the Inbox shows");
  assert.equal(fold.hidden, false, "its Ignored fold shows");
  assert.equal(fold.open, false, "folded at first");
  await click(summary);
  assert.equal(fold.open, true);
  await again([...ignoredRequests, ignoredRequest("f6a7b8c9", 9600)]);
  // A new request waits for "N new – show" (#2893); shown, the Inbox is drawn again.
  assert.equal(words(summary), "Ignored (1)", "a new request waits to be shown");
  assert.equal(words($("#inbox-fresh-show")), "1 new – show");
  await click($("#inbox-fresh-show"));
  assert.equal(words(summary), "Ignored (2)", "the Inbox was drawn again");
  assert.equal(fold.open, true, "the fold remembers it was open");
  await click(summary);
  assert.equal(fold.open, false);
  // A changed request is merged in place of the one with its id; a removed one goes.
  await again([{ ...ignoredRequests[1], headline: "Monthly digest" }]);
  assert.equal(words(summary), "Ignored (1)");
  assert.equal(fold.open, false, "the fold remembers it was closed");
  assert.equal(words($("#inbox-ignored-list")), "", "closed, it draws none of its rows (#3184)");
  await click(summary);
  assert.ok(words($("#inbox-ignored-list")).includes("Monthly digest"), "the changed request shows as changed");
  assert.ok(!words($("#inbox-ignored-list")).includes("Weekly digest"), "the removed request is gone");
  await click(summary);
  assert.equal(fold.open, false);
  // An event for a version the page has already read sends nothing.
  let from = requests.length;
  stream.onmessage({ data: JSON.stringify({ type: "collection", collection: "inbox", version: inboxVersion, changes: [] }) });
  await settle();
  assert.deepEqual(inboxReads(from), [], "an event the page is up to date with reads nothing");
  // The stream opens again (a reconnect) after an event the page missed (#3182): the Inbox is
  // read once, with since; nothing changed, so the agent answers 304 and the list isn't drawn
  // again.
  const draw = win.renderInbox;
  let drawn = 0;
  win.renderInbox = (...args) => {
    drawn += 1;
    return draw(...args);
  };
  from = requests.length;
  stream.open();
  stream.send({ type: "opened", seq: 2 }, "opened");
  await settle();
  win.renderInbox = draw;
  const reconnect = inboxReads(from);
  assert.deepEqual(reconnect.map((r) => r.path), [`/api/inbox?limit=50&since=${inboxVersion}`], "a reconnect reads the Inbox once, with since");
  assert.equal(reconnect[0].headers["If-None-Match"], `W/"inbox-${inboxVersion}"`);
  assert.equal(drawn, 0, "a 304 draws nothing again");
  assert.equal(words(summary), "Ignored (1)");

  // The Settings link visits This agent, then Inbox; neither needs the stand-in.
  from = requests.length;
  await openSettings("inbox");
  const opened = new Set(requests.slice(from).filter((r) => r.method === "GET").map((r) => r.path.split("?")[0]));
  assert.ok(opened.has("/api/profile/name"));
  assert.ok(opened.has("/api/inbox/assigned-work"));
  assert.ok(!opened.has("/api/standin"));
  const add = $("#inbox-handler-add");
  assert.equal(add.hidden, false, "Add a handler… shows once the handlers are read");

  // Add a handler…: the dialog opens; its built-in picker, Follow, Until and skill search work;
  // and Save sends the handler, once.
  const dialog = $("#inbox-handler-dialog");
  assert.equal($("#inbox-handler-form"), null, "Settings did not build the dialog");
  let form;
  const skillRow = (name) => $("#inbox-handler-skills-list").querySelector(`input[value="${name}"]`).closest("label");
  let sent = await writes(async () => {
    await click(add);
    form = $("#inbox-handler-form");
    const followFields = $("#inbox-handler-follow-fields");
    assert.equal(dialog.open, true, "Add a handler… opens its dialog");
    assert.equal($("#inbox-handler-save").disabled, false, "its Save is ready");
    // Start from: a built-in brings its kind and its follow; a kind of your own is typed.
    assert.equal($("#inbox-handler-builtin-field").hidden, false, "it offers the built-in handlers");
    await choose($("#inbox-handler-builtin"), "assigned-work");
    assert.equal($("#inbox-handler-kind").value, "work-item");
    assert.equal($("#inbox-handler-kind").readOnly, true);
    assert.equal($("#inbox-handler-follow").checked, true, "the built-in's follow comes with it");
    assert.equal(followFields.hidden, false);
    assert.equal($("#inbox-handler-until").value, "pull-request-merged");
    await choose($("#inbox-handler-builtin"), "");
    assert.equal($("#inbox-handler-kind").readOnly, false, "a kind of your own is typed");
    await type($("#inbox-handler-kind"), "release-question");
    await type($("#inbox-handler-about"), "Someone asks when a release ships");
    // A kind of your own takes at least one action, ticked before it is sent (#2564).
    await click($("#inbox-handler-action-reply-take"));
    // Follow shows its fields only while ticked; Until's own condition shows its line.
    await click($("#inbox-handler-follow"));
    assert.equal($("#inbox-handler-follow").checked, false);
    assert.equal(followFields.hidden, true, "unticked, Follow hides its fields");
    await click($("#inbox-handler-follow"));
    assert.equal(followFields.hidden, false, "ticked, Follow shows its fields");
    assert.equal($("#inbox-handler-condition-field").hidden, true);
    await choose($("#inbox-handler-until"), "custom");
    assert.equal($("#inbox-handler-condition-field").hidden, false, "a condition of your own asks for it");
    await type($("#inbox-handler-condition"), "Ada says it shipped");
    // The skill search finds a skill the handler doesn't have yet, which is then ticked.
    assert.equal(skillRow("release-notes").hidden, true, "a skill it doesn't have waits for a search");
    await type($("#inbox-handler-skill-search"), "release");
    assert.equal(skillRow("release-notes").hidden, false, "the search finds it");
    assert.equal(skillRow("bug-triage").hidden, true, "and only it");
    assert.equal(words($("#inbox-handler-skill-status")), '1 skill matches "release".');
    await click(skillRow("release-notes").querySelector("input"));
    await click($("#inbox-handler-save"));
  });
  assert.deepEqual(navigations, [], "no form left the page");
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["POST /api/inbox/actions"]);
  assert.equal(sent[0].body.kind, "release-question");
  assert.equal(sent[0].body.about, "Someone asks when a release ships");
  assert.equal("builtin" in sent[0].body, false, "a kind of your own, not the built-in");
  assert.deepEqual(sent[0].body.follow, { until: { custom: "Ada says it shipped" }, every_mins: 30, for_hours: 168, max_runs: 10 });
  assert.deepEqual(sent[0].body.skills, ["release-notes"]);
  assert.deepEqual(sent[0].body.actions, { reply: "practice" });
  assert.equal(dialog.open, false, "the dialog closes once saved");

  // A handler's Change…: Save sends the change.
  sent = await writes(async () => {
    await click($('#inbox-handlers [data-handler="review"] [data-handler-change]'));
    assert.equal(dialog.open, true, "Change… opens the dialog");
    assert.equal($("#inbox-handler-form"), form, "reopening keeps the original form");
    await type($("#inbox-handler-about"), "Someone asks you to review their pull request");
    await click($("#inbox-handler-save"));
  });
  assert.deepEqual(navigations, []);
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["PUT /api/inbox/actions/review"]);
  assert.equal(sent[0].body.about, "Someone asks you to review their pull request");
  assert.equal(dialog.open, false);

  // Cancel closes it and sends nothing.
  sent = await writes(async () => {
    await click(add);
    assert.equal(dialog.open, true);
    await click($("#inbox-handler-cancel"));
  });
  assert.deepEqual(sent, []);
  assert.equal(dialog.open, false, "Cancel closes the dialog");

  // Assigned work › Change…: its dialog opens, Save sends the settings once, Cancel nothing.
  const assignedDialog = $("#inbox-assigned-dialog");
  const change = $("#inbox-assigned-change");
  assert.equal(change.hidden, false, "Assigned work › Change… shows once its settings are read");
  sent = await writes(async () => {
    await click(change);
    assert.equal(assignedDialog.open, true, "Assigned work › Change… opens its dialog");
    assert.equal($("#inbox-assigned-save").disabled, false, "its Save is ready");
    await type($("#inbox-assigned-me"), "github.com: ada");
    await click($("#inbox-assigned-save"));
  });
  assert.deepEqual(navigations, [], "no form left the page");
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["PUT /api/inbox/assigned-work"]);
  assert.deepEqual(sent[0].body.me, { "github.com": ["ada"] });
  assert.equal(assignedDialog.open, false, "the dialog closes once saved");
  sent = await writes(async () => {
    await click(change);
    assert.equal(assignedDialog.open, true);
    await click($("#inbox-assigned-cancel"));
  });
  assert.deepEqual(sent, []);
  assert.equal(assignedDialog.open, false, "Cancel closes the dialog");

  // The repositories' Inbox settings (Settings › GitHub and the tracker): Add a channel adds a
  // row, and Save sends it with the rest, once.
  await openSettings("github");
  const repoDialog = $("#inbox-repo-dialog");
  const settingsButton = () => document.querySelector(`#github [data-inbox-settings="${APP}"]`);
  sent = await writes(async () => {
    await click(settingsButton());
    assert.equal(repoDialog.open, true, "the repository's Inbox settings open");
    assert.equal($("#inbox-repo-save").disabled, false, "its Save is ready");
    await type($("#inbox-repo-description"), "The app's code");
    await click($("#inbox-repo-add-channel"));
    const rows = $("#inbox-repo-channels").querySelectorAll(".inbox-channel");
    assert.equal(rows.length, 1, "Add a channel adds a row");
    const [team, channel] = rows[0].querySelectorAll("input");
    assert.equal(document.activeElement, team, "and goes to its team");
    await type(team, "Platform");
    await type(channel, "General");
    await click($("#inbox-repo-save"));
  });
  assert.deepEqual(navigations, [], "no form left the page");
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["PUT /api/inbox/repos"]);
  assert.equal(sent[0].body.description, "The app's code");
  assert.deepEqual(sent[0].body.channels, [{ team: "Platform", channel: "General" }]);
  assert.equal(repoDialog.open, false, "the dialog closes once saved");
  sent = await writes(async () => {
    await click(settingsButton());
    assert.equal(repoDialog.open, true);
    await click($("#inbox-repo-cancel"));
  });
  assert.deepEqual(sent, []);
  assert.equal(repoDialog.open, false, "Cancel closes the dialog");

  assert.deepEqual(navigations, []);
  assert.deepEqual(pageErrors, []);
  // An error the page shows is a bug, unless it is the test's agent having nothing to answer
  // a read with, which the Inbox doesn't need.
  assert.deepEqual(toasts().filter((t) => t.startsWith("toast error") && !t.includes(": nothing at GET ")), [], "the page shows no error");
  console.log("ok: the Inbox's setup controls work on the whole page, its scripts in order");
})().catch((err) => {
  console.error(err);
  console.error("toasts:", toasts());
  process.exit(1);
});
