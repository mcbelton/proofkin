// Cases for the Develop tab's session list (ui/develop.js), run by tests/ui.rs: beside the
// conversation, or above it when it is narrow; each session's title, folder, last activity
// and whether its lead answers or waits for approval; rename in place, pin, archive and
// restore, delete with an undo, search over titles and messages, and how sessions are kept.
// The page is ui/index.html's markup and app.js's own helpers on the small fake page of
// tests/fake-page.cjs, with the agent played by a fake fetch over a few sessions, and timers
// the cases run themselves.
const assert = require("node:assert/strict");
// A button busy while its request runs (#2670): aria-disabled, never disabled.
const busyHeld = (b) => Boolean(b) && b.getAttribute("aria-disabled") === "true" && !b.disabled;
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");

// ---------- the agent ----------
const summary = (id, title, more = {}) => ({
  id, title, folder: "api", provider: "copilot", created_ms: 10, updated_ms: 20, messages: 2, mode: "ask_first",
  waiting: false, named_by: "lead", pinned: false, last_activity_ms: 300, running: false, state: "idle", ...more,
});
// The session as the agent answers with it: its messages, its running turn and its request.
const full = (s) => ({
  ...s, messages: [], usage: null, follow: null,
  turn: s.state === "answering" ? { id: 1, status: "Thinking", started_ms: 1 } : null,
  waiting: s.state === "waiting" ? { id: "r1" } : null,
});
const server = {
  atHand: [
    summary("s1", "Tabs in the parser", { last_activity_ms: 300 }),
    summary("s2", "Release notes", { folder: "web", peer: "worker", last_activity_ms: 500, state: "answering", running: true }),
    summary("s3", "Fix CI", { last_activity_ms: 100, pinned: true, state: "waiting", waiting: true }),
  ],
  archived: [
    summary("s4", "Old parser work", { last_activity_ms: 40, archived_ms: 60 }),
    summary("s5", "Older still", { last_activity_ms: 30, archived_ms: 50 }),
  ],
  deleted: [],
  find(id) {
    return [...this.atHand, ...this.archived].find((s) => s.id === id);
  },
  kept() {
    return {
      how: "archive", at_hand: this.atHand.length, most_at_hand: 20, archived: this.archived.length,
      most_archived: 1000, undo_ms: 600000,
    };
  },
};
const settings = { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 3 };
const toasts = [];
const requests = [];
let routes = {};
let gate = Promise.resolve();
const served = (request) => {
  const listed = {
    "GET /api/develop/sessions": () => ({ body: { sessions: server.atHand, kept: server.kept(), limits: { sessions: 20 } } }),
    "GET /api/develop/settings": () => ({ body: settings }),
    "GET /api/develop/archive": () => ({ body: { sessions: server.archived, kept: server.kept() } }),
  }[`${request.method} ${request.path}`];
  if (listed) return listed;
  const one = /^\/api\/develop\/sessions\/([\w-]+)\?limit=20$/.exec(request.path);
  const session = one && request.method === "GET" ? server.find(one[1]) : null;
  return session ? () => ({ body: full(session) }) : null;
};

// ---------- the page ----------
const boxes = new Map();
const timers = [];
const sandbox = {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    await gate;
    const route = routes[`${request.method} ${p}`] ?? served(request);
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: { me: { providers: ["copilot"], model_lists: { listing: [] } }, tasks: [] },
  github: { repos: [{ name: "api", slug: "acme/api" }] },
  tracker: { linked: true, tracker: { repo: "acme/api" } },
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
  modelPicker: () => ({ render() {}, selected: () => ({}) }),
  // Timers run when a case says: a search once typing pauses, an Undo that expires.
  setTimeout: (fn, ms) => {
    const timer = { fn, ms, cleared: false };
    timers.push(timer);
    return timer;
  },
  clearTimeout: (timer) => {
    if (timer) timer.cleared = true;
  },
  console,
};
loadApp(sandbox);
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  stamp: (ms) => `T${ms}`,
  providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  planSuggestions: () => ({ on() {} }),
  chatRefs: () => ({}),
  updateComposer() {},
  submitComposer() {},
});
vm.runInContext(fs.readFileSync(path.join(ui, "develop.js"), "utf8"), sandbox, { filename: "develop.js" });
const D = vm.runInContext("({ developState, developComposer, loadDevelop, initDevelop })", sandbox);

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();

/** Runs the timers due now, as the browser would once their time comes. */
async function runTimers() {
  for (const timer of timers.splice(0)) if (!timer.cleared) await timer.fn();
}
const row = (id) => document.querySelector(`[data-session="${id}"]`);
const titles = (list = "#develop-sessions") => $(list).querySelectorAll(".develop-item-title").map((t) => t.textContent);
const action = (id, text) => row(id).querySelectorAll(".develop-item-actions button").find((b) => b.textContent === text);
const actions = (id) => row(id).querySelectorAll(".develop-item-actions button").map((b) => b.textContent);
const badges = (id) => row(id).querySelectorAll(".badge").map((b) => b.textContent);
const focusKey = () => document.activeElement.getAttribute("data-focus");

// ---------- the cases ----------
function layoutCases() {
  // Beside the conversation: the list, then the feed, in one row; a narrow conversation puts
  // the list above it.
  const columns = index.slice(index.indexOf('class="develop-columns"'));
  assert.ok(columns.indexOf('id="develop-list"') < columns.indexOf('id="develop-feed"'), "the list, then the conversation");
  assert.match(css, /\.develop-columns \{[^}]*display: flex;/);
  assert.match(css, /\.develop-view \{[^}]*container-type: inline-size;/);
  assert.match(css, /@container \(max-width: 640px\) \{\s*\.develop-columns \{ flex-direction: column; \}/);
  // New session heads the list, aligned with it, and isn't an option of a select any more.
  const list = $("#develop-list");
  assert.deepEqual(list.children.slice(0, 2).map((c) => c.id), ["develop-list-h", "develop-new"]);
  assert.match(css, /\.develop-list \.develop-new \{ align-self: stretch; \}/);
  assert.equal($("#develop-session"), null);
  assert.equal(document.querySelectorAll("option").filter((o) => o.textContent === "New session").length, 0);
  // The search's label is above it, its hint below.
  const search = $("#develop-search-form");
  assert.deepEqual(search.children.map((c) => c.localName), ["label", "input", "p"]);
  assert.equal(search.getAttribute("role"), "search");
}

async function listCases() {
  routes = {};
  await D.loadDevelop();
  assert.equal(D.developComposer(true), "");
  assert.ok(!$("#develop-view").hidden && !$("#develop-feed").hidden);

  // Pinned first, then the latest active; each with its title, folder, last activity and
  // what its lead does now.
  assert.deepEqual(titles(), ["Fix CI", "Release notes", "Tabs in the parser"]);
  assert.equal(row("s1").querySelector(".develop-item-meta").textContent, "api · active T300");
  assert.equal(row("s2").querySelector(".develop-item-meta").textContent, "web on worker · active T500");
  assert.deepEqual(badges("s3"), ["Pinned", "Needs your approval"]);
  assert.deepEqual(badges("s2"), ["Answering"]);
  assert.deepEqual(badges("s1"), []);
  assert.ok(!$("#develop-waiting").hidden, "the tab says a session needs you");
  // The latest changed is open at first.
  assert.equal(row("s1").querySelector(".develop-item-open").getAttribute("aria-current"), "true");
  assert.ok(row("s1").hasAttribute("data-open"));
  assert.equal($("#develop-new").getAttribute("aria-current"), null);
  assert.deepEqual(actions("s1"), ["Pin", "Rename", "Archive", "Delete"]);
  assert.equal(action("s1", "Pin").getAttribute("aria-pressed"), "false");
  assert.equal(action("s1", "Rename").getAttribute("aria-describedby"), row("s1").querySelector(".develop-item-title").id);
  // A session whose lead answers or waits can't be archived, and says why.
  assert.ok(action("s2", "Archive").disabled);
  assert.match(action("s2", "Archive").getAttribute("title"), /answers or waits for your approval/);

  // How sessions are kept: the oldest are archived, not deleted.
  assert.equal($("#develop-kept").textContent,
    "Keeps 20 sessions here (3 now). Past that, the least recently active one that isn't pinned is archived, not deleted: 2 sessions archived so far.");
  assert.equal($("#develop-archived").textContent, "Show archived sessions (2)");
  assert.equal($("#develop-archived").getAttribute("aria-expanded"), "false");

  // Another session opens from the list.
  await fire(row("s3").querySelector(".develop-item-open"), "click");
  assert.equal(D.developState.open.id, "s3");
  assert.equal(row("s3").querySelector(".develop-item-open").getAttribute("aria-current"), "true");
  assert.equal(row("s1").querySelector(".develop-item-open").getAttribute("aria-current"), null);
  await fire(row("s1").querySelector(".develop-item-open"), "click");
}

async function renameCases() {
  // Rename edits the title in place; Escape leaves it as it was.
  await fire(action("s2", "Rename"), "click");
  const input = () => row("s2").querySelector("input");
  assert.equal(input().value, "Release notes");
  assert.equal(document.activeElement, input());
  assert.equal(row("s2").querySelector(`label[for="${input().id}"]`).textContent, "Title");
  assert.deepEqual(row("s2").querySelectorAll("button").map((b) => b.textContent), ["Cancel", "Save title"]);
  requests.length = 0;
  await fire(input(), "keydown", { key: "Escape" });
  assert.equal(requests.length, 0);
  assert.equal(row("s2").querySelector("input"), null);
  assert.equal(focusKey(), "s2:rename");

  // A refused title shows under it in the agent's words, keeping what was typed.
  await fire(action("s1", "Rename"), "click");
  input.s1 = () => row("s1").querySelector("input");
  input.s1().value = "   ";
  await fire(input.s1(), "input");
  routes = { "POST /api/develop/sessions/s1/title": () => ({ status: 400, body: { error: "the title is empty" } }) };
  await fire(row("s1").querySelectorAll("button").find((b) => b.textContent === "Save title"), "click");
  const error = row("s1").querySelector(".form-error");
  assert.equal(error.textContent, "the title is empty");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(input.s1().value, "   ");
  assert.equal(document.activeElement, input.s1());

  // Enter saves; the button says so while it runs; the open session takes the new title.
  input.s1().value = "Parser: tabs";
  await fire(input.s1(), "input");
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = {
    "POST /api/develop/sessions/s1/title": (r) => {
      assert.deepEqual(r.body, { title: "Parser: tabs" });
      Object.assign(server.find("s1"), { title: "Parser: tabs", named_by: "owner" });
      return { body: full(server.find("s1")) };
    },
  };
  const saving = fire(input.s1(), "keydown", { key: "Enter" });
  await new Promise((resolve) => setImmediate(resolve));
  const save = row("s1").querySelectorAll("button").find((b) => b.textContent === "Saving…");
  assert.ok(busyHeld(save), "Save title says Saving… while it runs, keeping its focus (#2670)");
  open();
  await saving;
  gate = Promise.resolve();
  assert.equal(row("s1").querySelector(".develop-item-title").textContent, "Parser: tabs");
  assert.equal(D.developState.open.title, "Parser: tabs");
  assert.equal(focusKey(), "s1:rename");
}

async function pinCases() {
  // Pin puts a session with the pinned ones at the top; the focus stays on its button.
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  routes = {
    "POST /api/develop/sessions/s1/pin": (r) => {
      assert.deepEqual(r.body, { pinned: true });
      server.find("s1").pinned = true;
      return { body: full(server.find("s1")) };
    },
  };
  action("s1", "Pin").focus();
  const pinning = fire(action("s1", "Pin"), "click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(busyHeld(action("s1", "Pinning…")));
  open();
  await pinning;
  gate = Promise.resolve();
  assert.deepEqual(titles(), ["Parser: tabs", "Fix CI", "Release notes"]);
  assert.deepEqual(badges("s1"), ["Pinned"]);
  assert.equal(action("s1", "Unpin").getAttribute("aria-pressed"), "true");
  assert.equal(focusKey(), "s1:pin");

  // Unpin; a refusal shows under the session.
  routes = { "POST /api/develop/sessions/s3/pin": () => ({ status: 400, body: { error: "the agent is busy" } }) };
  await fire(action("s3", "Unpin"), "click");
  assert.equal(row("s3").querySelector(".form-error").textContent, "the agent is busy");
  assert.deepEqual(badges("s3"), ["Pinned", "Needs your approval"]);
}

async function deleteCases() {
  // Delete removes the session at once and offers Undo, focused, for as long as the agent
  // keeps it.
  routes = {
    "DELETE /api/develop/sessions/s2": () => {
      server.deleted.push(server.find("s2"));
      server.atHand = server.atHand.filter((s) => s.id !== "s2");
      return { body: { deleted: "s2", undo_ms: 600000, undo_until_ms: 600500 } };
    },
  };
  await fire(action("s2", "Delete"), "click");
  assert.equal(row("s2"), null);
  assert.deepEqual(titles(), ["Parser: tabs", "Fix CI"]);
  const undo = $("#develop-undo");
  assert.equal(undo.getAttribute("role"), "status");
  assert.equal(undo.querySelector("span").textContent, "“Release notes” deleted: you can bring it back for 10 minutes.");
  assert.equal(document.activeElement, undo.querySelector("button"));
  assert.match($("#develop-kept").textContent, /\(2 now\)/);
  assert.equal(D.developState.open.id, "s1", "the open session stays open");

  // Undo brings it back where it was.
  routes = {
    "POST /api/develop/sessions/s2/undelete": () => {
      server.atHand.push(server.deleted.pop());
      return { body: { ...full(server.find("s2")), archived: null } };
    },
  };
  await fire(undo.querySelector("button"), "click");
  assert.equal(undo.textContent, "");
  assert.deepEqual(titles(), ["Parser: tabs", "Fix CI", "Release notes"]);
  assert.equal(toasts.at(-1), "Session brought back");
  assert.equal(focusKey(), "s2:open");
  assert.ok(timers.every((t) => t.cleared), "its Undo no longer expires");

  // Deleting the open session goes back to a new session; an Undo the agent refuses says so;
  // once its time is over, Undo goes.
  timers.length = 0;
  routes = {
    "DELETE /api/develop/sessions/s1": () => {
      server.atHand = server.atHand.filter((s) => s.id !== "s1");
      return { body: { deleted: "s1", undo_ms: 600000 } };
    },
  };
  await fire(action("s1", "Delete"), "click");
  assert.equal(D.developState.open, null);
  assert.equal($("#develop-new").getAttribute("aria-current"), "true");
  assert.equal($("#develop-feed").querySelector("h2").textContent, "A new lead session");
  // The Undo's timer (each request's limit ends with its answer).
  assert.deepEqual(timers.filter((t) => !t.cleared).map((t) => t.ms), [600000]);
  routes = {
    "POST /api/develop/sessions/s1/undelete": () => ({
      status: 404, body: { error: "this session can't be brought back: a deleted session can be for 10 minutes" },
    }),
  };
  await fire(undo.querySelector("button"), "click");
  assert.match(undo.querySelector(".form-error").textContent, /can't be brought back/);
  assert.equal(undo.querySelector("button").textContent, "Undo");
  assert.equal(document.activeElement, undo.querySelector("button"));
  await runTimers();
  assert.equal(undo.textContent, "");
  assert.equal(document.activeElement, $("#develop-new"));
}

async function searchCases() {
  // A search runs once typing pauses, over titles and messages, archived sessions too.
  const search = $("#develop-search");
  const found = {
    query: "parser",
    found: [
      { session: summary("s4", "Old parser work", { last_activity_ms: 40, archived_ms: 60 }), in_title: true, messages: 0 },
      { session: server.find("s3"), in_title: false, messages: 2, latest: { at_ms: 90, role: "lead", snippet: "…the parser fails on tabs…" } },
    ],
    more: false,
  };
  routes = { "GET /api/develop/search?q=parser": () => ({ body: found }) };
  requests.length = 0;
  search.value = "parser";
  await fire(search, "input");
  assert.equal(requests.length, 0, "not while typing");
  await runTimers();
  assert.deepEqual(requests.map((r) => r.path), ["/api/develop/search?q=parser"]);
  assert.equal($("#develop-found").textContent, "2 sessions have “parser”.");
  assert.deepEqual(titles(), ["Old parser work", "Fix CI"]);
  assert.equal(row("s4").querySelector(".develop-item-found").textContent, "In its title");
  assert.equal(row("s3").querySelector(".develop-item-found").textContent, "2 messages: …the parser fails on tabs…");
  assert.deepEqual(badges("s4"), ["Archived"]);
  assert.deepEqual(actions("s4"), ["Rename", "Restore", "Delete"]);
  assert.ok($("#develop-archived").hidden && $("#develop-shelf").hidden, "the search covers the archive");

  // Submitting searches at once; none found says so; the agent's refusal shows in its words.
  routes = { "GET /api/develop/search?q=nothing%20here": () => ({ body: { query: "nothing here", found: [], more: false } }) };
  search.value = "nothing here";
  await fire($("#develop-search-form"), "submit");
  assert.equal($("#develop-found").textContent, "No session has “nothing here”.");
  assert.deepEqual(titles(), []);
  routes = { "GET /api/develop/search?q=x": () => ({ status: 400, body: { error: "the search has 201 characters" } }) };
  search.value = "x";
  await fire($("#develop-search-form"), "submit");
  assert.equal($("#develop-list-error").textContent, "the search has 201 characters");

  // An empty box shows the sessions again.
  search.value = "";
  await fire(search, "input");
  assert.equal($("#develop-found").textContent, "");
  assert.equal($("#develop-list-error").textContent, "");
  assert.deepEqual(titles(), ["Fix CI", "Release notes"]);
}

async function archiveCases() {
  // Show archived lists the archived sessions, each with Restore.
  await fire($("#develop-archived"), "click");
  assert.equal($("#develop-archived").getAttribute("aria-expanded"), "true");
  assert.equal($("#develop-archived").textContent, "Hide archived sessions");
  assert.ok(!$("#develop-shelf").hidden);
  assert.deepEqual(titles("#develop-shelf-list"), ["Old parser work", "Older still"]);

  // An archived session opens to be read: its lead takes no turn until it is restored.
  await fire(row("s5").querySelector(".develop-item-open"), "click");
  assert.equal(D.developState.open.id, "s5");
  assert.match(D.developComposer(true), /archived: restore it/);

  // Restore brings it back at hand; one archived to make room is named.
  routes = {
    "POST /api/develop/sessions/s5/archive": (r) => {
      assert.deepEqual(r.body, { archived: false });
      const back = server.find("s5");
      delete back.archived_ms;
      server.archived = server.archived.filter((s) => s.id !== "s5");
      server.atHand.push(back);
      const room = server.find("s3");
      server.atHand = server.atHand.filter((s) => s.id !== "s3");
      server.archived.push({ ...room, archived_ms: 700 });
      return { body: { ...full(back), archived: "s3" } };
    },
  };
  await fire(action("s5", "Restore"), "click");
  assert.equal(toasts.at(-1), "Session restored; “Fix CI” was archived to make room");
  assert.deepEqual(titles(), ["Release notes", "Older still"]);
  assert.deepEqual(titles("#develop-shelf-list"), ["Fix CI", "Old parser work"]);
  assert.equal(D.developComposer(true), "", "the restored session's lead takes turns again");
  assert.equal(focusKey(), "s5:archive");

  // Hide archived hides them again.
  await fire($("#develop-archived"), "click");
  assert.ok($("#develop-shelf").hidden);
  assert.equal($("#develop-archived").textContent, "Show archived sessions (2)");
}

(async () => {
  layoutCases();
  await listCases();
  await renameCases();
  await pinCases();
  await deleteCases();
  await searchCases();
  await archiveCases();
  console.log("ok: the Develop tab's session list shows titles, folders, last activity and state, renames in place, pins, archives and restores, deletes with an undo, searches, and says how sessions are kept");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
