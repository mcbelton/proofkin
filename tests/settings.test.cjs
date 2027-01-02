// Cases for the web UI's Settings page (ui/settings.js, #1037), run by tests/ui.rs. The header,
// the main page, the Settings page and the dialogs its sections open load as the browser parses
// ui/index.html, on a small fake page (tests/fake-page.cjs), with the page's own scripts: the
// parts of ui/app.js these controls use (with app.js's own wiring of them), ui/standin.js,
// ui/workers.js, ui/connect.js, ui/devices.js, ui/inbox.js, ui/settings-history.js,
// ui/approval-messages.js and ui/settings.js. The API is a fake that records each request,
// so a case sees the method, path and body each control sends, as the agent would get them.
//
//   node tests/settings.test.cjs <sections|routes|main|…|events>
//
// sections: every section shows each of its settings with its name, what it does and its value
//   now, and a control of each section saves through the API it used before the move; the
//   commands in its text keep each word whole on one line, the profile's name too (#1676);
//   Repository accounts and Repository trackers are read when GitHub shows (#2197).
// routes:   #settings and #settings/<section> open the page at that section (an unknown one at
//   the first), the search box finds settings by name and says how many, Escape clears it, and
//   leaving the page brings focus back to the Settings link.
// setting-links: #settings/<section>/<setting> (#4552) opens that setting's card: it scrolls into
//   view, its heading takes the focus and it is marked for a moment, once per navigation, also
//   for a link opened as the page loads whose card shows later; an unknown setting and the
//   section's own link open the section's top, a peer's and a message's address stay theirs;
//   #settings/merging/approval-messages opens Ask code owners for approval (#4783).
// main:     the main page keeps the peers, the conversation and the tasks and no configuration
//   card, and each of its links to a setting opens a section that exists.
// link:     Link repo and Get started offer Connect with the URL filled in for another host (#4046).
// limits:   This agent › Limits (#1107) shows the owner's limits and ranges, the boss's changes
//   in effect ("Set by release-boss: tasks at once: 3 (within your range 1 to 4)") with Reset
//   to my values, saves only what changed, and shows a wrong value inline in the agent's words.
// reviews:  This agent › Pull request reviews (#1127) lists what it reviews for whom and the
//   account it posts with, opts in per repository and peers with an engine (off by default),
//   says what's missing inline, shows Saving…, and Stop asks before it turns one off.
// proposals: This agent › Limits (#1114) lists a boss's capacity proposals with their evidence;
//   Apply makes one the owner's limits (Applying…, a refusal inline), Dismiss drops it.
// approve:  Pull request reviews (#1128) adds approving per repository and peer, off by default:
//   ask or auto, with never-approve paths and limits shown only then, wrong limits named inline;
//   the list says how it approves for whom, and Stop approving asks, then turns it off. Its hint
//   keeps never-approve whole on one line (#1676).
// approve-policy: the same form (#1209): while automatic approvals are forbidden, auto can't be
//   chosen and the form says by what (a refusal shows inline); comment-only shows only with auto
//   and is sent; auto for another person's agent asks first, naming that person, and sends the
//   confirmation (Cancel sends nothing); the list says it comments, never approving.
// merging:  GitHub and the tracker › Merging (#1198): its three switches (role="switch") show
//   their state and set it; the merge queue's is disabled, saying why, while automatic merges are
//   off; Hold all merges says who held them, since when and how many pull requests are ready and
//   waiting, and turning it off asks first.
// held:     the same card's held pull requests: each with its link, plan, step, who held it and
//   when; Release… asks first, then releases only that one; the empty list says how to hold one.
// knowledge: This agent › Delegated knowledge approvals (#1551), beside Delegated sign-offs: off by
//   default, it says it covers only a topic without labels that isn't marked personal, never a
//   topic with labels, one marked personal or a skill, and turns on and off through its own API,
//   saying "Saving…" and showing a refusal inline.
// name:     This agent › Your name (#1889), after Name and identity: empty, it shows the name the
//   stand-in falls back to (the Work IQ display name) and says where it comes from; it saves
//   through /api/profile/name only once changed, saying "Saving…", shows a refusal inline keeping
//   what was typed, Cancel puts the name back, clearing it goes back to the fallback, and the
//   stand-in's General tab shows and changes the same name.
// fix-main: GitHub and the tracker › Fix main first (#1879), after Cancel CI on conflicts: on by
//   default for an agent that runs plans and off for a worker (#2347), it says a revert asks
//   first and how to change its limit, and turns off and on through its own API, saying
//   "Saving…" and showing a refusal inline.
// lessons:  the Merging card's lessons pull requests (#2462): each linked repository's open one,
//   linked, with who merges it and why it waits; Approve merge… shows only where the boss asks,
//   asks first, says "Approving…" meanwhile, and shows a refusal under the list in the agent's
//   words; Hold holds one at once and Release… asks first; the empty list says none is open.
//   Check now (#3448) refreshes the reason and next look, with a refusal on that row.
// lessons-repair: a lessons pull request's Address now… (#2854, #2889), shown only while the boss
//   found it needs a repair, nothing holds it, no round is sent or running and the boss hasn't
//   stopped after its most rounds; it opens a worker picker: the workers that may repair it
//   first, the first picked, then each other peer with what it misses, those that miss more
//   than being yours disabled. A picked worker of yours starts a round at once, "Starting…"
//   meanwhile, and the row follows it; a peer that isn't yours asks first, saying it pushes with
//   its own GitHub account under the lessons-only scope checks and the merge gate, and Mark
//   yours… opens its allowlist entry on the "my own" box instead; a refusal shows in the picker
//   in the agent's words, and one that asks to confirm the peer opens the confirmation.
// releases: per-repository triggers, enabling, disabling, refusing a change and retrying (#3615).
//   A protected repository's form alone has the choice to let the boss release it (#4742), off by
//   default: ticking it ticks automatic releases too and asks first, on Cancel, naming the
//   repository; Cancel sends nothing; on, it says who allowed it and when; unticking either one
//   unticks both, asks nothing and turns releases off; a refusal shows right under it in the
//   server's words. A release its owner stopped isn't listed as on.
// deps:     the Merging card's Dependabot and Renovate pull requests (#2529): a switch for each
//   linked GitHub repository (none for Azure Repos), off unless the agent says it is on, that
//   turns it on or off through PUT /api/repos/{name}/deps, busy while it saves and keeping the
//   focus; the bot pull requests the boss handled, linked, with what it did; Take over… on one
//   that waits for its owner (a major version update) or couldn't be taken over asks first,
//   then takes it over, busy meanwhile; a refusal shows under the list in the agent's words.
// dialogs:  the confirm dialog (#2565) is an alertdialog with no title or button words of its
//   own, and a confirmation without its own title or action label throws; an irreversible one
//   starts on Cancel, any other on its action. A form dialog changed since it opened asks
//   "Discard …?" before Escape, Cancel or Close, including for forms in tab panels (#3564):
//   Keep editing (focused) goes back to the field, Discard closes it; unchanged, or with no
//   form, it closes at once. The tiers (#2672): what can be undone asks nothing; what can't,
//   or leads to a merge, asks.
// standin-try: Try a question (#3569) offers the saved allow list, marks both empty fields
//   locally, and shows the agent's field errors and never-answer explanation.
// devices:  Remote access › Signed-in devices (#2622), read as Remote access opens: each device the
//   agent lists, with its name, how it signed in and when it was first and last seen, "This
//   device" marked and without a Revoke; Revoke on another asks first (on Cancel, naming it),
//   is busy while it sends, and the list then shows what the agent says is left, a refusal
//   under it in the agent's words; Revoke all others asks, naming how many, and leaves this
//   device; a tab signed in with the link says it isn't one of them.
// busy:     a setting's button while it saves (#2670): aria-disabled, not disabled, it keeps its
//   focus (Pause and the CI's checks menu in the button drawn again), says "Saving…" (the menu
//   named so too), ignores a second click, and is as it was once saved or refused.
// workers:  a digital worker's Delete asks first, the owner typing its name to confirm (#2672),
//   and is busy while it deletes (#2670): aria-disabled, keeping the focus, its words and name
//   "Deleting helper…", another click doing nothing; Cancel deletes nothing.
// events:   GitHub and the tracker › GitHub events (#2522), after Repository trackers: each
//   repository's event subscription as /api/repo-accounts gives it, Listening since when with
//   the events heard, or Looking with why, gh's words and gh extension install cli/gh-webhook
//   where the extension is missing; none now and an agent that doesn't report them each say so
//   in the card, and a failed read keeps what loaded, with no toast.
// origins:  where an overridable setting's value comes from (#2622): Where CI's checks run and
//   each folder's, each allowlist grant and each Inbox handler's policy, in each repository,
//   says its default, "Set for this …" with what Reset gives it and a Modified badge, or
//   "Inherited from …"; each set one has its own Reset, which applies at once when it lowers
//   what is allowed and asks first, naming the effect, when it raises it, then keeps the focus
//   on that setting's line; Modified only shows the modified settings, with a search too, and
//   says how many or that none is.
// history:  the settings history (#2622): an Inbox handler's policies, the stand-in's settings
//   and an allowlisted peer each show their last change in words ("Changed by you yesterday,
//   09:00 · web UI"), read as the page opens and again once a card draws a change; History…
//   lists the changes newest first, naming actions, repositories, nested fields and list edits,
//   with Show all for more than five lines (#3790), and Restore previous value only on
//   the one that still holds ("Restoring…" meanwhile, the cards updated after), the others
//   saying why not; a refusal shows in the dialog in the agent's words, a peer's restore asks
//   first where it lets another person's peer act as you, and Close and Escape close it, the
//   focus back on History….
// upgrades: Settings › Peers says, for each connected peer that waits to upgrade, how long it
//   has waited and what holds it (#2898): each step by its plan, each round by its pull request,
//   all of them in words, a draining one marked; an offline peer, or one whose wait ended, has
//   no such line.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { app, functions, loadApp, parts, slice, statement } = require("./app-loader.cjs");

const PARTS = ["sections", "routes", "setting-links", "main", "link", "limits", "reviews", "proposals", "approve", "approve-policy", "merging", "held", "rules", "knowledge", "name", "fix-main", "cancel-plan", "lessons", "lessons-repair", "deps", "releases", "dialogs", "standin-try", "devices", "busy", "workers", "events", "origins", "history", "upgrades"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: settings.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");
const eol = String.fromCharCode(10);

// What the fake page lacks that these controls use.
Object.assign(Element.prototype, {
  reset() {
    for (const n of this.querySelectorAll("input, select, textarea")) {
      if (n.localName === "select") {
        for (const o of n.querySelectorAll("option")) o.selected = o.hasAttribute("selected");
      } else if (["checkbox", "radio"].includes(n.getAttribute("type"))) {
        n.checked = n.hasAttribute("checked");
      } else {
        n.value = n.getAttribute("value") ?? "";
      }
    }
  },
  select() {},
  hidePopover() {},
});
Object.defineProperty(Element.prototype, "validity", { get: () => ({ typeMismatch: false }) });
// As in a browser: once the focused element leaves the page, the body has focus.
let focused = document.activeElement;
Object.defineProperty(document, "activeElement", {
  get: () => (focused?.isConnected ? focused : document.body),
  set: (node) => {
    focused = node;
  },
  configurable: true,
});

// ---------- the page ----------
mount(index, "header", 'class="topbar"');
mount(index, "div", 'class="layout"');
mount(index.replaceAll("{{profile}}", "work-laptop"), "section", 'class="settings-page"');
const DIALOGS = [...index.matchAll(/<dialog id="([^"]+)"/g)].map(([, id]) => id);
for (const id of DIALOGS) mount(index, "dialog", `id="${id}"`, { ready: false });

/// app.js's own wiring (in init) of the controls whose ids start with one of `prefixes`: each
/// statement `$("#id…")…;`, whole, however many lines it takes.
function wiring(prefixes) {
  const lines = slice("function init() {", "  startSession();").split(eol);
  const out = [];
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i].trim();
    if (!prefixes.some((p) => line.startsWith(`$("#${p}`) || line.startsWith(`onDialogReady("#${p}`))) continue;
    let depth = 0;
    let j = i;
    for (; j < lines.length; j += 1) {
      for (const ch of lines[j]) {
        if (ch === "(" || ch === "{" || ch === "[") depth += 1;
        if (ch === ")" || ch === "}" || ch === "]") depth -= 1;
      }
      if (depth === 0) break;
    }
    out.push(lines.slice(i, j + 1).join(eol));
    i = j;
  }
  return out;
}

// ---------- the API ----------
const requests = [];
const answers = new Map();
/// Answers `METHOD path` with `value` (or what `value(body)` returns).
const answer = (key, value) => answers.set(key, value);
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  const body = options.body === undefined ? undefined : JSON.parse(options.body);
  requests.push({ method, path: p, body });
  const key = `${method} ${p}`;
  if (!answers.has(key)) throw new Error(`the agent has no answer for ${key} here`);
  const value = answers.get(key);
  return JSON.parse(JSON.stringify(typeof value === "function" ? value(body) : value));
}
/// The requests that change something (not GETs) made while `work` ran.
async function writes(work) {
  const before = requests.length;
  await work();
  return requests.slice(before).filter((r) => r.method !== "GET").map(({ method, path: p, body }) => ({ method, path: p, body }));
}

const me = {
  name: "boss", short: "abc123", id: "abc123def456", ticket: "ticket0123456789abcdefghij", profile: "boss",
  network: "internet", relay: "relay.example", service: true, paused: false, standby: false,
  providers: ["copilot"], accounts: [{ provider: "copilot", account: "ada" }], models: {},
  access: "workspace-write", workspace: "C:/work", serving: true, can_invite: false,
  ui_hosts: ["tunnel.example"], ui_hosts_link_only: [], ui_github_app: true,
  shares: [
    { name: "data", path: "C:/data", max_access: "read-only", checks: {} },
    {
      name: "app", path: "C:/app", max_access: "workspace-write", task_limit: 2, worktrees: true,
      checks: { fmt: "cargo fmt --check", clippy: "cargo clippy" }, pull_requests: true, pull_request_checks: ["fmt", "clippy"],
      review_from: ["carol"],
    },
  ],
};
// Your name (#1889): none of the owner's own, so the stand-in calls them by their Work IQ name.
const nameInfo = { name: "Ada Lovelace", set: null, default: "Ada Lovelace", default_from: "workiq", profile: "boss", max_chars: 100 };
/// Sets your name as the agent does: trimmed, empty clears it; the stand-in's label follows.
function setName(name) {
  const set = String(name ?? "").trim() || null;
  Object.assign(nameInfo, { set, name: set ?? nameInfo.default });
  standinInfo.label = { ...standinInfo.label, text: `${nameInfo.name}'s stand-in (AI)`, default_text: `${nameInfo.name}'s stand-in (AI)` };
  return nameInfo;
}
const standinInfo = {
  enabled: false, active: false, inactive: [{ reason: "it is off" }],
  away: { setting: "auto", setting_shown: "auto", now: false },
  polls: { last_ms: 0, gaps: [] },
  label: { text: "Ada Lovelace's stand-in (AI)", set: null, default_text: "Ada Lovelace's stand-in (AI)" },
  name: nameInfo,
  away_message: {
    set: null, max_chars: 300, placeholders: ["{name}", "{until}"], owner: "Ada Lovelace", until: null,
    until_unknown: "further notice", default_line: "Ada Lovelace is out. I've saved your question for them.",
    line: "Ada Lovelace is out. I've saved your question for them.",
  },
  topics: [], never: { subjects: [] },
  model: { set: null, uses: null, problem: null },
  agent: { set: null, shown: "the built-in one" },
  retention: { days: 30 }, digest: { daily: false },
  confidence: { label: true, post_at: 80, draft_at: 50, fresh_days: 180, max_fresh_days: 3650, shown: "label on" },
  audience: { everyone: true, allow: [], deny: [] }, labels: { labels: [] },
  escalation: null, limits: { per_asker_per_day: 5, chat_cooldown: "10m" },
  go_live: { least_graded: 10, share_passed: 80, least_graded_default: true, share_passed_default: true },
  offer: { knowledge: [], skills: [], mcp: [] },
  listening: {
    unlisted_chats: "one-on-one-and-mentions", mention_names: [], display_name: "boss",
    chats: [], teams: [], channels: [], teams_replies: { on: false, shown: "off: a dry run" },
  },
};
const workiqInfo = {
  own: true, signed_in: true, holder: "boss", profile: "boss", hint: "proofkin auth login workiq --profile boss",
  line: "ada@contoso.com", changes: false, notices_line: null, usage: { today: 3, per_day: 100, per_run: 10 },
};
answer("GET /api/plans/auto-resume", { enabled: false });
answer("GET /api/plans/draft/defaults", { model: null, effort: "high", usual: [] });
answer("PUT /api/plans/auto-resume", (body) => body);
answer("GET /api/plans/delegate", { enabled: false });
answer("GET /api/plans/delegate-knowledge", { enabled: false });
answer("PUT /api/plans/delegate-knowledge", (body) => body);
answer("GET /api/plans/merge", { mode: "owner" });
answer("PUT /api/plans/merge", (body) => body);
answer("GET /api/plans/merge-queue", { mode: "strict" });
answer("PUT /api/plans/merge-queue", (body) => body);
answer("GET /api/plans/merge-freeze", { freeze: null });
answer("PUT /api/plans/merge-freeze", (body) => ({ freeze: body.frozen ? { by: "you", at_ms: Date.UTC(2026, 11, 6, 9) } : null }));
answer("GET /api/plans/cancel-ci-on-conflict", { enabled: true });
answer("PUT /api/plans/cancel-ci-on-conflict", (body) => body);
// Fix main first (#1879): on by default.
answer("GET /api/plans/fix-main-first", { enabled: true, revert_after_mins: 120 });
answer("PUT /api/plans/fix-main-first", (body) => ({ revert_after_mins: 120, ...body }));
answer("GET /api/plans/checks", { mode: "local" });
answer("PUT /api/plans/checks", (body) => body);
answer("GET /api/plans/upgrade-peers", { enabled: true });
answer("GET /api/plans/install-releases", { enabled: false });
answer("PUT /api/plans/install-releases", (body) => body);
answer("GET /api/plans/work-off", { enabled: false });
answer("PUT /api/plans/work-off", (body) => body);
answer("GET /api/plans/install-ci-rust", { enabled: false });
answer("PUT /api/plans/install-ci-rust", (body) => body);
answer("GET /api/plans/bring-tools", { enabled: true });
answer("PUT /api/plans/bring-tools", (body) => body);
answer("GET /api/plans/auto-limits", { enabled: false });
answer("PUT /api/plans/auto-limits", (body) => body);
answer("GET /api/plans/keep-awake", { mode: "plugged-in", status: "idle" });
answer("PUT /api/plans/keep-awake", (body) => ({ mode: body.mode, status: "idle" }));
answer("PUT /api/pause", (body) => ({ paused: body.paused, standby: false }));
answer("POST /api/trust", (body) => ({ name: body.name ?? "carol" }));
answer("PUT /api/shares/app/tasks", (body) => ({ task_limit: Number(body.tasks) }));
answer("PUT /api/shares/app/pull-requests", {});
answer("GET /api/workiq", workiqInfo);
answer("PUT /api/workiq/budget", (body) => {
  workiqInfo.usage = { ...workiqInfo.usage, ...body };
  return body;
});
answer("GET /api/standin", () => standinInfo);
answer("GET /api/standin/evals", { runs: [] });
answer("PUT /api/standin", (body) => {
  if (body.retention) standinInfo.retention = { days: parseInt(body.retention, 10) };
  if ("enabled" in body) standinInfo.enabled = body.enabled;
  if ("name" in body) setName(body.name);
  return standinInfo;
});
answer("GET /api/profile/name", () => nameInfo);
answer("PUT /api/profile/name", (body) => setName(body.name));
// The Inbox's handlers (#2188): one of the owner's own kind.
answer("GET /api/inbox/actions", {
  handlers: [{ kind: "review", about: "Someone asks you to review a pull request", on: true, actions: { review: { policy: "practice" } }, auto: "away",
    budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 }, about_shown: "Someone asks you to review a pull request" }],
  actions: [{ action: "review", about: "comment on or review a pull request, in its threads", policy: "practice" }],
  policies: ["off", "practice", "ask", "auto"], builtins: [], auto_approvals_forbidden_by: null,
});
// The assigned-work handler's settings (#2193): as they come, following nothing.
answer("GET /api/inbox/assigned-work", { settings: { work_repositories_only: false, me: {}, members: {} }, error: null, follows: [] });
answer("GET /api/inbox/standing-approvals", { standing: [], days: 30 });
// The settings history (#2622): no change kept yet.
answer("GET /api/settings/history", { keep: 20, settings: [] });
const workers = { can_own: true, profile: "boss", owner: null, workers: [], signed_in: [{ provider: "copilot", account: "ada" }], folders: [] };
answer("GET /api/workers", workers);
answer("GET /api/workers?accounts=true", { ...workers, gh_accounts: [] });
answer("POST /api/workers", { started: true });
answer("DELETE /api/ui-hosts/tunnel.example", { ui_hosts: [], ui_hosts_link_only: [] });
answer("GET /api/connect", { on: false, worker: false, mcp: "http://127.0.0.1:7420/mcp", card: "http://127.0.0.1:7420/a2a", port: 7420, fixed_port: true });
answer("GET /api/tunnel", {
  profile: "boss", ready: "ready", login: "ada", why: null, install: "winget install Microsoft.devtunnel",
  sign_in: "devtunnel user login -g", docs: "https://learn.microsoft.com/azure/developer/dev-tunnels/", missing: [],
  port: 7420, fixed_port: true, tunnel: null, hosted: false, hosting: { running: false, restarts: 0 }, check: null,
  log: "C:/boss/devtunnel-host.log",
});
// The devices signed in to the web UI (#2622), the most recently seen first, as
// src/ui/sessions.rs lists them: this tab's, a phone signed in with GitHub at a tunnel's host,
// and a laptop with the link.
const DEVICES = [
  { id: "aaaa000000000001", name: "Edge on Windows", first_seen_ms: Date.UTC(2026, 11, 1, 9), last_seen_ms: Date.UTC(2026, 11, 18, 9),
    signed_in: { with: "link" }, this_device: true },
  { id: "bbbb000000000002", name: "Safari on iPhone", first_seen_ms: Date.UTC(2026, 11, 17, 20), last_seen_ms: Date.UTC(2026, 11, 18, 7),
    signed_in: { with: "github", login: "ada", host: "tunnel.example" }, this_device: false },
  { id: "cccc000000000003", name: "Firefox on Linux", first_seen_ms: Date.UTC(2026, 10, 30, 8), last_seen_ms: Date.UTC(2026, 11, 12, 17),
    signed_in: { with: "link" }, this_device: false },
];
answer("GET /api/devices", { devices: DEVICES });
answer("POST /api/connect", { on: true, worker: false, token: "t0k", mcp: "http://127.0.0.1:7420/mcp", card: "http://127.0.0.1:7420/a2a", port: 7420, fixed_port: true });
// This agent's limits: the owner's, a boss's change within the owner's range in effect.
const GIB = 2 ** 30;
const limitsBounds = { tasks_max: 4, queue_max: 10, cpu_ceiling_max: 90, memory_floor_min: 2 * GIB, disk_floor_min: 10 * GIB };
const limitsSummary = (tasks, queue) => `memory floor: the larger of 10% and 2 GiB; disk floor: the larger of 10% and 10 GiB; processor ceiling: 90%; tasks on this machine: the agents' own slots; tasks at once: ${tasks}; queue: ${queue}`;
const limitsInfo = {
  limits: { tasks: 2 }, ranges: { tasks_max: 4 }, effective: { tasks: 3 }, summary: limitsSummary(3, 10),
  ranges_summary: "a controlling boss may set tasks at once up to 4, and only lower the rest", bounds: limitsBounds,
  boss: { name: "release-boss", limits: { tasks: 3 }, described: ["tasks at once: 3 (within your range 1 to 4)"] },
};
answer("GET /api/limits", () => limitsInfo);
answer("GET /api/plans/settings", () => {
  const flags = ["auto-limits", "delegate-knowledge", "fix-main-first", "keep-awake", "work-off", "install-ci-rust",
    "bring-tools", "upgrade-peers", "install-releases", "cancel-ci-on-conflict", "checks", "merge-queue", "merge",
    "delegate", "auto-resume", "limits"];
  return Object.fromEntries(flags.map((key) => {
    const value = answers.get(key === "limits" ? "GET /api/limits" : `GET /api/plans/${key}`);
    return [key, typeof value === "function" ? value() : value];
  }));
});
// The reviews this agent does for peers (#1127): one repository, for one peer.
const reviewsInfo = {
  offers: [{ repo: "ada/site", folder: false, requesters: ["alice"], engine: "skill:code-review", engine_label: "code-review", model: null }],
  folders: ["app"], folder_access: { app: "read-only" }, peers: ["alice", "carol"], login: "ada-bot", skills: ["code-review", "security-review"],
  agents: ["security"], serving: true,
  never_approve: [".github/**", "CODEOWNERS", "**/CODEOWNERS"], max_lines: 1000, per_hour: 10,
};
answer("GET /api/reviews", () => reviewsInfo);
// The chat's conversations are kept until the owner deletes them: no retention (#1744).
answer("GET /api/chat/settings", {
  settings: { retention_days: null, memory_model: null, memory_chars: 2000 }, due: 0,
  limits: { at_hand: 50, archived: 1000, messages: 200, message_chars: 40000, retention_days: 3650,
    memory_chars: 20000, memory_chars_min: 500, memory_chars_default: 2000 },
});
// Ask code owners for approval (#4783): on in one repository.
answer("GET /api/approval-messages", {
  can_change: true, why_not: null,
  repos: [{
    repo: "github.com/octo/app", on: true, channel: { team: "Payments", channel: "Releases" },
    channel_shown: "Payments/Releases", mention_channel: false, agents: ["boss"], offline: [],
    sends: true, limits: [], shown: "On, in Payments/Releases", mail: false,
    remind: "off", working_hours: "mon-fri 09:00-17:00", working_hours_shown: "mon-fri 09:00-17:00",
    working_hours_parts: { days: ["mon", "tue", "wed", "thu", "fri"], from: "09:00", to: "17:00", zone: null },
    origins: {
      on: { value: true, source: "set", level: "repository", fallback: false, modified: true, shown: "Set for this repository" },
      channel: { value: "Payments/Releases", source: "set", level: "repository", fallback: null, modified: true, shown: "Set for this repository" },
      mention_channel: { value: false, source: "default", fallback: false, modified: false, shown: "Default: off" },
      remind: { value: "off", source: "default", fallback: "off", modified: false },
      working_hours: { value: "mon-fri 09:00-17:00", source: "default", fallback: "mon-fri 09:00-17:00", modified: false },
    },
  }],
});
// Settings' repositories (#2197): ada's account is the default on github.com, and bob's account
// is octo/app's; the profile's tracker isn't linked, and octo/app tracks its runs in its own issues.
answer("GET /api/repo-accounts", {
  default: { host: "github.com", user: "ada" },
  hosts: [{ host: "github.com", service: "GitHub", accounts: [
    { kind: "gh-auth", login: "ada", label: "gh auth account ada on github.com", signed_in: true, default: true, repos: [] },
    { kind: "gh-auth", login: "bob", label: "gh auth account bob on github.com", signed_in: true, default: false, repos: ["github.com/octo/app"] },
  ] }],
  repos: [
    { repo: "github.com/octo/app", host: "github.com", slug: "octo/app", account: { kind: "gh-auth", user: "bob" }, account_label: "gh auth account bob on github.com", by_default: false, tracker: "own", tracker_mapped: true },
    { repo: "github.com/ada/app", host: "github.com", slug: "ada/app", folder: "app", account: null, by_default: true, tracker: "none", tracker_mapped: false },
  ],
  trackers: [],
  // Each repository's GitHub event subscription (#2522), as the hub's statuses serialize
  // (src/github_events.rs): octo/app listens; ada/app looks, as gh has no webhook extension.
  events: [
    { repo: "github.com/ada/app", state: "looking", why: "no_extension", says: "gh has no webhook extension",
      fix: "gh extension install cli/gh-webhook", holders: 1, reconnects: 0 },
    { repo: "github.com/octo/app", state: "listening", since: Date.UTC(2026, 11, 15, 9) / 1000,
      heard: { check_suite: 3, pull_request: 1 }, holders: 2, reconnects: 1 },
  ],
});

// ---------- the scripts ----------
const toasts = [];
const modelsOpened = [];
const listeners = {};
// The window as settings.js uses it: its address, hashchange, and the values' refresh timer.
const win = {
  location: { hash: "" },
  addEventListener: (type, fn) => (listeners[type] ??= []).push(fn),
  setInterval: () => 1,
  clearInterval() {},
};
/// The browser follows a link to `hash` (or the address changes to it).
function go(hash) {
  win.location.hash = hash;
  for (const fn of listeners.hashchange ?? []) fn();
}
const sandbox = {
  document, Node, HTMLElement: Element, CSS: { escape: (s) => String(s) }, console, setTimeout, clearTimeout,
  // Busy buttons (busyButton) take an idempotency key from the browser's random numbers.
  crypto: require("node:crypto").webcrypto,
  authLost: false,
  state: { me, trusted: [{ name: "alice", id: "a1" }], squads: [{ name: "any", built_in: true }], projects: [], peers: [], tasks: [] },
  deferWhileMenuOpen: () => false, ICONS: {},
  // The parts of the page whose scripts these cases don't load: their values as they would know them.
  github: { account: { user: "ada", host: "github.com" }, repos: [{ repo: "ada/app" }] },
  tracker: { linked: false },
  factoryState: { loaded: true, agents: [] },
  tools: { loaded: true, plugins: [], mcp: { shares: [] }, skills: [] },
};
loadApp(sandbox);
vm.runInContext(read("models.js"), sandbox, { filename: "models.js" });
// The page's functions these cases replace: the API, and what draws outside the settings.
Object.assign(sandbox, {
  api,
  modelsSummary: () => "the defaults",
  openModelsDialog: (worker, opener) => modelsOpened.push({ worker, opener }),
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => new Date(ms).toISOString(),
  copy: async () => {},
  nOf: (n, what) => `${n} ${what}${n === 1 ? "" : "s"}`,
  providerLabel: (p) => ({ copilot: "Copilot", claude: "Claude", codex: "Codex" })[p] ?? p,
  renderMeAvatar() {}, renderTasks() {}, renderPeers() {}, renderSquads() {}, loadState: async () => {},
  syncChatWorkiq() {}, openPreview() {}, teamStepCount: () => 1,
  availabilityNotice: () => null, avatar: () => document.createElement("span"), icon: () => document.createElement("svg"),
});
const run = (source, filename) => vm.runInContext(source, sandbox, { filename });
// The menu buttons (the CI's checks setting); lists the cases don't draw never defer.
run(read("menu.js"), "menu.js");
sandbox.deferWhileMenuOpen = () => false;
run(slice("// ---------- allowlist ----------", "async function removePeer("), "app.js");
run(slice("let savingPause = false;", "function availabilityNotice("), "app.js");
run(slice("let taskLimitFolder = null;", "/// Runs a team plan request"), "app.js");
// The sizes the Limits form shows, as the peers' machine limits dialog shows them.
run(slice("function limitSize(", "/** The limits form's fields"), "app.js");
run(slice("// ---------- plan settings ----------", "// ---------- schedules ----------"), "app.js");
run(slice("// ---------- Work IQ ----------", "// ---------- tracker ----------"), "app.js");
// Chat memory and Data and retention share the chat settings.
run(statement("const chat ="), "app.js");
run(statement("const chatList ="), "app.js");
// Repository accounts and Repository trackers (#2197).
run(statement("const repoSettings ="), "app.js");
sandbox.whenSettingsReady(sandbox.initSettingsControls);
run(wiring(["plan-auto-resume", "plan-keep-awake", "plan-delegate", "plan-merge", "plan-cancel-ci", "plan-upgrade-peers", "plan-install-releases",
  "plan-work-off", "plan-install-ci-rust", "plan-bring-tools", "plan-auto-limits", "plan-fix-main-first", "agent-limits-",
  "add-peer-btn", "add-cancel", "add-dialog", "add-form", "add-delegate", "add-access", "add-m365",
  "share-tasks-", "workiq-budget-", "confirm-dialog", "confirm-cancel", "cancel-plan-dialog", "cancel-plan-"]).join(eol), "app.js");
const guarded = slice("for (const id of [\"#add-dialog\"", "]) guardDialog($(id));");
for (const id of DIALOGS) assert.ok(guarded.includes(`"#${id}"`), `app.js guards #${id}`);
for (const id of DIALOGS) sandbox.guardDialog($(`#${id}`));
for (const file of ["standin.js", "workers.js", "connect.js", "tunnel.js", "devices.js", "inbox.js", "settings-history.js", "approval-messages.js", "settings.js"]) run(read(file), file);
sandbox.initSettingsHistory();
sandbox.initChatMemorySettings();
const S = run("({ SETTINGS, SETTINGS_SECTIONS, settingsRoute, settingsFind, settingsValue, settingsSnapshot, settingsRefresh, initSettings, renderMe, loadAutoResume, loadDelegateSetting, loadMergeSetting, loadMergeQueueSetting, loadMergeFreezeSetting, loadLessonsPulls, loadDepsPulls, loadCancelCiSetting, loadChecksSetting, loadUpgradeSettings, loadKeepAwake, loadAgentLimits, loadPeerReviews, initPeerReviews, loadWorkiq, loadStandin, loadOwnerName, loadWorkers, loadConnect, loadTunnel, loadChatSettings, loadInboxHandlers })", "test");

// ---------- helpers ----------
const clean = (text) => text.replace(/\s+/g, " ").trim();
/// A value from the page's scripts as a plain one of this test's (they run in another realm).
const plain = (value) => JSON.parse(JSON.stringify(value));
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const decode = (text) => text.replace(/&amp;/g, "&");
const tick = () => new Promise((resolve) => setImmediate(resolve));
const shown = (n) => {
  for (let x = n; x instanceof Element; x = x.parentNode) if (x.hidden) return false;
  return true;
};
const sectionOf = (id) => S.SETTINGS.find((s) => s.id === id).section;
const nowValue = (id) => words($(`#setting-${id}-value .setting-now-value`));
/// Whether `button` is busy as #2670 has it: aria-disabled, not disabled, so it keeps its focus.
const busy = (button) => button.getAttribute("aria-disabled") === "true" && !button.disabled;
/// Answers the confirmation dialog open now: `yes` confirms.
function confirmWith(yes) {
  const dialog = $("#confirm-dialog");
  assert.ok(dialog.open, "a confirmation is asked");
  if (yes) dialog.returnValue = "ok";
  dialog.close();
}

async function loadAll() {
  go("#settings");
  S.renderMe();
  const keys = ["plans", "merge-freeze", "reviews", "standin", "owner-name", "connect", "tunnel", "chat-settings", "handlers", "draft-defaults", "approval-messages"];
  await Promise.all([S.loadWorkiq(), S.loadWorkers(), ...keys.map(sandbox.settingsRead)]);
  S.settingsRefresh();
}

// ---------- sections ----------
async function sectionsCases() {
  // The agent serves the page with its profile's name in the commands: here, one with a hyphen.
  win.location.hash = "#settings/folders";
  S.initSettings(win);
  assert.equal($("#settings-folders").hidden, false, "a direct link builds and shows its section");
  // Each word of a command with a hyphen or a slash, the profile's name too, is a .whole-word
  // span of its own (#1676): a line breaks only between words, never pull- / requests, and the
  // command reads, and copies, as typed.
  const commands = document.querySelectorAll("#settings code").filter((c) => c.textContent);
  for (const code of commands) {
    for (const node of code.childNodes) {
      if (node instanceof Element) assert.equal(node.className, "whole-word", code.textContent);
      else assert.doesNotMatch(node.textContent, /\S[-/]\S/, `"${code.textContent}" may break inside a word`);
    }
  }
  const wholeIn = (text) => commands.find((c) => c.textContent === text)?.children.map((w) => w.textContent);
  assert.deepEqual(wholeIn("proofkin share pull-requests NAME --checks fmt,clippy,claims --profile work-laptop"),
    ["pull-requests", "--checks", "--profile", "work-laptop"]);
  assert.deepEqual(wholeIn("proofkin ui github-users add LOGIN --profile work-laptop"), ["github-users", "--profile", "work-laptop"]);
  await loadAll();
  go("#settings");
  assert.ok(!requests.some((r) => r.path === "/api/repo-accounts"));
  go("#settings/github");
  go("#settings/access");
  await tick();
  await tick();
  assert.ok(requests.some((r) => r.method === "GET" && r.path === "/api/repo-accounts"));

  // Each section, in the order the issue lists them, with its heading and its link.
  const names = plain(S.SETTINGS_SECTIONS.map((s) => s.name));
  assert.deepEqual(names, ["This agent", "Peers and allowlist", "Shared folders and checks", "Models and providers",
    "GitHub and the tracker", "Work IQ and notices", "Inbox", "Stand-in", "Digital workers and the factory", "Remote access",
    "Tools and MCP servers", "Chat", "Data and retention"]);
  const links = document.querySelectorAll("#settings-nav a");
  assert.deepEqual(links.map((a) => a.textContent), names);
  for (const section of S.SETTINGS_SECTIONS) {
    const node = $(`#settings-${section.id}`);
    assert.ok(node, `the page has the section ${section.id}`);
    assert.equal(node.getAttribute("aria-labelledby"), `settings-${section.id}-h`);
    assert.equal(words($(`#settings-${section.id}-h`)), section.name);
    assert.ok(S.SETTINGS.some((s) => s.section === section.id), `${section.id} holds settings`);
  }

  // Each setting in its section: its name, what it does and its value now, all read out with it.
  const boxes = document.querySelectorAll("[data-setting]");
  assert.deepEqual(boxes.map((b) => b.getAttribute("data-setting")).sort(), plain(S.SETTINGS.map((s) => s.id)).sort(),
    "one box for each setting, none without one");
  for (const setting of S.SETTINGS) {
    const box = $(`[data-setting="${setting.id}"]`);
    assert.ok($(`#settings-${setting.section}`).contains(box), `${setting.id} is under ${setting.section}`);
    const heading = document.getElementById(box.getAttribute("aria-labelledby"));
    assert.ok(heading && box.contains(heading) && heading.localName === "h3", `${setting.id} is named by its h3`);
    assert.equal(decode(words(heading)), setting.name);
    const what = box.querySelector(".setting-what");
    assert.ok(what && words(what).length > 20, `${setting.id} says what it does`);
    const value = $(`#setting-${setting.id}-value`);
    assert.ok(box.contains(value), `${setting.id} shows its value`);
    assert.notEqual(nowValue(setting.id), "Loading…", `${setting.id} shows its value once the page knows it`);
  }
  const expected = {
    identity: "boss · profile boss · internet", "your-name": "Ada Lovelace (your Work IQ display name)",
    "keep-awake": "Only when plugged in", limits: "3 at once · queue of 10 · set by release-boss",
    "install-releases": "Off", "install-ci-rust": "Off", "bring-tools": "On",
    "upgrade-peers": "On", "auto-resume": "Off", "work-off": "Off", "auto-limits": "Off", delegate: "Off", "delegate-knowledge": "Off", "pull-request-reviews": "ada/site for alice",
    allowlist: "1 peer", squads: "None of your own",
    "shared-folders": "data, app", "pull-request-checks": "app: fmt, clippy", "ci-checks": "On the worker",
    "without-ci": "No shared repository without CI", models: "Copilot", "draft-plans": "This agent's default model · high reasoning",
    github: "Default for new repositories: ada@github.com · 1 linked repository", tracker: "Not linked", projects: "None yet", merge: "Off", "cancel-ci": "On",
    "repo-accounts": "2 accounts on 1 host · 2 repositories", "repo-trackers": "No trackers · 1 repository mapped",
    "github-events": "1 of 2 repositories listening",
    "approval-messages": "On for github.com/octo/app",
    "fix-main-first": "On",
    workiq: "Signed in · notices off", "inbox-actions": "1 handler: review", standin: "Off", workers: "None yet", factory: "None yet", "ui-hosts": "tunnel.example",
    "github-signin": "Set", tunnel: "Not set up", devices: "3 devices signed in: this one and 2 others", connect: "Off", "standin-retention": "30 days", "chat-retention": "Off",
    "chat-context": "32,000 tokens (the default)",
    "chat-memory-model": "Off", "chat-memory-chars": "2,000 characters (the default)",
  };
  for (const [id, value] of Object.entries(expected)) assert.equal(nowValue(id), value, id);
  go("#settings/chat");
  assert.ok($("#chat-memory-off").hidden);
  assert.ok(!$("#chat-memory-model-change").disabled);
  await fire($("#chat-memory-chars-change"), "click");
  assert.ok($("#chat-memory-chars-dialog").open);
  await fire($("#chat-memory-chars-dialog"), "keydown", { key: "Escape" });
  assert.equal(document.activeElement, $("#chat-memory-chars-change"));
  go("#settings/access");
  assert.match(nowValue("data-folder"), /^Profile boss · data in C:\/data · your tasks in C:\/work$/);
  // A value the page doesn't know yet says so.
  assert.equal(S.settingsValue("merge", {}), "Loading…");

  // This agent: keep awake, installing releases and pausing save as on the Plans card and the
  // agent card before.
  const keep = $("#plan-keep-awake");
  keep.value = "always";
  await fire(keep, "change");
  assert.equal($("#plan-keep-awake-save").disabled, false);
  assert.deepEqual(await writes(() => fire($("#plan-keep-awake-form"), "submit")),
    [{ method: "PUT", path: "/api/plans/keep-awake", body: { mode: "always" } }]);
  S.settingsRefresh();
  assert.equal(nowValue("keep-awake"), "Even on battery");
  assert.deepEqual(await writes(() => fire($("#plan-install-releases"), "click")),
    [{ method: "PUT", path: "/api/plans/install-releases", body: { enabled: true } }]);
  assert.equal($("#plan-install-releases").textContent, "Stop installing new releases when idle");
  assert.deepEqual(await writes(() => fire($("#plan-work-off"), "click")),
    [{ method: "PUT", path: "/api/plans/work-off", body: { enabled: true } }]);
  assert.equal($("#plan-work-off").textContent, "Let work run on this machine");
  S.settingsRefresh();
  assert.equal(nowValue("work-off"), "On");
  const rust = $("#plan-install-ci-rust");
  assert.equal(rust.getAttribute("role"), "switch");
  assert.match(rust.textContent, /CI fixes install CI's Rust toolchain on this worker/);
  assert.match(document.getElementById(rust.getAttribute("aria-describedby")).textContent, /leaves that check to CI/);
  assert.equal(rust.getAttribute("aria-checked"), "false");
  for (const enabled of [true, false]) {
    const saving = writes(() => fire(rust, "click"));
    assert.equal(rust.getAttribute("aria-disabled"), "true");
    assert.equal(rust.textContent, "Saving…");
    assert.deepEqual(await saving, [{ method: "PUT", path: "/api/plans/install-ci-rust", body: { enabled } }]);
    S.settingsRefresh();
    assert.equal(rust.getAttribute("aria-checked"), String(enabled));
    assert.equal(nowValue("install-ci-rust"), enabled ? "On" : "Off");
  }
  // The tools Proofkin brings for a model's shell (#4895): on until the owner turns it off.
  const bring = $("#plan-bring-tools");
  assert.equal(bring.getAttribute("role"), "switch");
  assert.equal(bring.getAttribute("aria-checked"), "true");
  assert.match(document.getElementById(bring.getAttribute("aria-describedby")).textContent, /^On by default\. .*PowerShell 7, Node\.js or a Python/);
  for (const enabled of [false, true]) {
    assert.deepEqual(await writes(() => fire(bring, "click")),
      [{ method: "PUT", path: "/api/plans/bring-tools", body: { enabled } }]);
    S.settingsRefresh();
    assert.equal(bring.getAttribute("aria-checked"), String(enabled));
    assert.equal(nowValue("bring-tools"), enabled ? "On" : "Off");
  }
  // A change the agent refuses says why, and the switch stays as it was.
  answer("PUT /api/plans/bring-tools", () => {
    throw new Error("profile.json can't be written");
  });
  await fire(bring, "click");
  assert.equal(words($("#plan-bring-tools-error")), "profile.json can't be written");
  assert.equal(bring.getAttribute("aria-checked"), "true");
  // Automatic limits (#1114): off by default; on, the boss applies proposals within ranges.
  assert.equal($("#plan-auto-limits").textContent, "Apply limits within the owners' ranges");
  assert.deepEqual(await writes(() => fire($("#plan-auto-limits"), "click")),
    [{ method: "PUT", path: "/api/plans/auto-limits", body: { enabled: true } }]);
  assert.equal($("#plan-auto-limits").textContent, "Only propose limits");
  S.settingsRefresh();
  assert.equal(nowValue("auto-limits"), "On");
  // The header's endpoint id is named with what it shows first (WCAG 2.5.3).
  assert.deepEqual([$("#me-id").textContent, $("#me-id").getAttribute("aria-label")], ["abc123", "abc123: copy endpoint id"]);
  // Pause: while it saves, it says so, and is named as it says.
  const pausing = writes(() => fire($("#pause-agent"), "click"));
  assert.deepEqual([$("#pause-agent").textContent, $("#pause-agent").getAttribute("aria-label")], ["Saving…", null]);
  assert.deepEqual(await pausing, [{ method: "PUT", path: "/api/pause", body: { paused: true } }]);
  assert.deepEqual([$("#pause-agent").textContent, $("#pause-agent").getAttribute("aria-label")], ["Resume", "Resume this agent"]);
  S.settingsRefresh();
  assert.match(nowValue("identity"), / · paused$/);

  // Peers and allowlist: Add peer opens the same dialog, which adds through /api/trust, and
  // focus goes back to Add peer.
  $("#add-peer-btn").focus();
  await fire($("#add-peer-btn"), "click");
  assert.ok($("#add-dialog").open);
  $("#add-ticket").value = "endpoint-of-carol";
  $("#add-name").value = "carol";
  const added = await writes(() => fire($("#add-form"), "submit"));
  assert.equal(added.length, 1);
  assert.equal(added[0].method, "POST");
  assert.equal(added[0].path, "/api/trust");
  assert.equal(added[0].body.ticket, "endpoint-of-carol");
  assert.equal(added[0].body.name, "carol");
  assert.ok(!$("#add-dialog").open);
  assert.equal(document.activeElement, $("#add-peer-btn"));

  // Shared folders and checks: each folder's checks and its pull request checks show; its task
  // limit and pull request steps save as on the agent card before.
  const folders = words($("#facts-shares"));
  assert.match(folders, /app · at most Edit files/);
  assert.match(folders, /Checks: fmt , clippy/);
  assert.match(folders, /Pull request rounds also run: fmt , clippy/);
  // Whose review comments its rounds act on (#1213): the defaults, then those the owner named.
  assert.match(folders, /Review rounds act on comments from: Copilot, you, the person who asked, the step's reviewers, @carol/);
  const limit = $("#facts-shares").querySelectorAll("button").find((b) => b.getAttribute("aria-label") === "Editing task limit for app");
  await fire(limit, "click");
  assert.ok($("#share-tasks-dialog").open);
  $("#share-tasks").value = "3";
  assert.deepEqual(await writes(() => fire($("#share-tasks-form"), "submit")),
    [{ method: "PUT", path: "/api/shares/app/tasks", body: { tasks: "3" } }]);
  assert.ok(!$("#share-tasks-dialog").open);
  assert.match(words($("#facts-shares")), /Editing tasks at once: 3/);
  const takesPrs = $("#facts-shares .pr-toggles input");
  takesPrs.checked = false;
  assert.deepEqual(await writes(() => fire(takesPrs, "change")),
    [{ method: "PUT", path: "/api/shares/app/pull-requests", body: { on: false } }]);
  // Where CI's checks run: its menu saves through /api/plans/checks as next to Tasks before,
  // and focus goes back to its button.
  const checks = $("#plan-checks");
  assert.ok($("#settings-folders").contains(checks));
  assert.equal(checks.textContent, "CI's checks: on the worker");
  const toCi = $("#plan-checks-menu").querySelectorAll("button").find((b) => words(b).startsWith("Left to the pull request's CI"));
  assert.deepEqual(await writes(() => fire(toCi, "click")),
    [{ method: "PUT", path: "/api/plans/checks", body: { mode: "ci" } }]);
  assert.equal($("#plan-checks").textContent, "CI's checks: left to CI");
  assert.equal(document.activeElement, $("#plan-checks"));
  S.settingsRefresh();
  assert.equal(nowValue("ci-checks"), "Left to the pull request's CI");

  // Models and providers: Models… opens the same dialog (ui/models.js) for this agent.
  const models = $("#facts-models").querySelector("button");
  await fire(models, "click");
  assert.equal(modelsOpened.length, 1);
  assert.equal(modelsOpened[0].worker, null);
  assert.equal(modelsOpened[0].opener, models);

  // GitHub and the tracker: automatic merges save as on the Plans card before.
  assert.deepEqual(await writes(() => fire($("#plan-merge"), "click")),
    [{ method: "PUT", path: "/api/plans/merge", body: { mode: "auto" } }]);
  S.settingsRefresh();
  assert.equal(nowValue("merge"), "On, one at a time");
  // The merge queue (#1093) saves through /api/plans/merge-queue.
  assert.deepEqual(await writes(() => fire($("#plan-merge-queue"), "click")),
    [{ method: "PUT", path: "/api/plans/merge-queue", body: { mode: "off" } }]);
  S.settingsRefresh();
  assert.equal(nowValue("merge"), "On, as soon as CI passes");
  // Cancelling CI on conflicts (#1145) saves through /api/plans/cancel-ci-on-conflict.
  assert.equal($("#plan-cancel-ci").textContent, "Leave CI running on conflicts");
  assert.deepEqual(await writes(() => fire($("#plan-cancel-ci"), "click")),
    [{ method: "PUT", path: "/api/plans/cancel-ci-on-conflict", body: { enabled: false } }]);
  S.settingsRefresh();
  assert.equal(nowValue("cancel-ci"), "Off");
  assert.equal($("#plan-cancel-ci").textContent, "Cancel CI on conflicts");

  // Work IQ and notices: Budget… opens the same dialog, which saves through /api/workiq/budget,
  // and focus goes back to Budget….
  const budget = $('#workiq button[data-action="budget"]');
  budget.focus();
  await fire(budget, "click");
  assert.ok($("#workiq-budget-dialog").open);
  $("#workiq-per-day").value = "50";
  $("#workiq-per-run").value = "5";
  assert.deepEqual(await writes(() => fire($("#workiq-budget-form"), "submit")),
    [{ method: "PUT", path: "/api/workiq/budget", body: { per_day: 50, per_run: 5 } }]);
  assert.ok(!$("#workiq-budget-dialog").open);
  assert.equal(document.activeElement.getAttribute("data-action"), "budget");
  assert.match(words($("#workiq")), /Today: 3 of 50 Work IQ calls \(at most 5 per run\)/);

  // Stand-in: Turn on saves through /api/standin.
  assert.deepEqual(await writes(() => fire($("#standin-toggle"), "click")),
    [{ method: "PUT", path: "/api/standin", body: { enabled: true } }]);
  S.settingsRefresh();
  assert.equal(nowValue("standin"), "On");

  // Digital workers and the factory: New worker opens the same dialog, which creates the worker
  // through /api/workers, and focus goes back to New worker.
  const newWorker = $("#add-worker-btn");
  assert.ok(!newWorker.hidden);
  newWorker.focus();
  await fire(newWorker, "click");
  assert.ok($("#worker-dialog").open);
  $("#worker-name").value = "helper";
  const made = await writes(() => fire($("#worker-form"), "submit"));
  assert.equal(made.length, 1);
  assert.equal(made[0].path, "/api/workers");
  assert.equal(made[0].body.name, "helper");
  assert.deepEqual(made[0].body.providers, ["copilot"]);
  assert.ok(!$("#worker-dialog").open);
  assert.equal(document.activeElement, newWorker);

  // Remote access: a host's Remove asks first, then removes it through /api/ui-hosts.
  const remove = $("#facts-access").querySelectorAll("button").find((b) => b.getAttribute("aria-label") === "Remove host tunnel.example");
  remove.focus();
  const removing = writes(() => fire(remove, "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(await removing, [{ method: "DELETE", path: "/api/ui-hosts/tunnel.example", body: undefined }]);
  S.settingsRefresh();
  assert.equal(nowValue("ui-hosts"), "Only this computer");
  assert.equal(document.activeElement, $("#settings-access-h"), "focus stays in the section once the host is gone");

  // Tools and MCP servers: Connect other agents turns on through /api/connect.
  assert.deepEqual(await writes(() => fire($("#connect-toggle"), "click")),
    [{ method: "POST", path: "/api/connect", body: undefined }]);
  S.settingsRefresh();
  assert.equal(nowValue("connect"), "On");

  // Data and retention: Change… opens the stand-in's settings at the log's retention, which saves
  // through /api/standin, and focus goes back to Change….
  const retention = $("#settings-retention-open");
  retention.focus();
  await fire(retention, "click");
  assert.ok($("#standin-dialog").open);
  assert.equal(document.activeElement, $("#standin-retention"));
  assert.equal($("#standin-retention").value, "30d");
  $("#standin-retention").value = "7d";
  assert.deepEqual(await writes(() => fire($("#standin-general-form"), "submit")),
    [{ method: "PUT", path: "/api/standin", body: { retention: "7d" } }]);
  $("#standin-dialog").close();
  assert.equal(document.activeElement, retention);
  S.settingsRefresh();
  assert.equal(nowValue("standin-retention"), "7 days");

  assert.deepEqual(toasts.filter((t) => t.kind === "error"), [], "no request failed");
}

// ---------- routes ----------
async function routesCases() {
  const page = $("#settings");
  const main = $(".layout");
  const opener = $("#settings-open");
  S.initSettings(win);
  S.renderMe();
  await S.loadWorkiq();
  await sandbox.loadPlanSettings();
  sandbox.showKeepAwake({ mode: "always", status: "holding" });
  assert.equal($(".settings-section"), null, "shared reads do not build Settings");
  assert.ok(page.hidden && !main.hidden, "the main page shows first");
  assert.equal(opener.hasAttribute("aria-current"), false);

  // The gear opens the page at its first section; its link says it is the page shown.
  assert.equal(opener.getAttribute("href"), "#settings");
  opener.focus();
  go(opener.getAttribute("href"));
  assert.ok(!page.hidden && main.hidden);
  assert.equal(opener.getAttribute("aria-current"), "page");
  assert.equal(document.activeElement, $("#settings-agent-h"), "focus moves to the section's heading");
  assert.equal($("#ticket").textContent, me.ticket);
  assert.equal($("#plan-keep-awake").value, "always", "a newer live value wins before the first visit");
  assert.match(words($("#workiq")), /ada@contoso.com/);
  const field = $("#peer-reviews-other");
  field.value = "my unfinished edit";
  go("#");
  go("#settings");
  assert.equal($("#peer-reviews-other"), field);
  assert.equal(field.value, "my unfinished edit");
  await loadAll();

  // A deep link opens its section, and only it; its link in the list is the current one.
  for (const section of S.SETTINGS_SECTIONS) {
    go(`#settings/${section.id}`);
    assert.ok(!page.hidden);
    for (const other of S.SETTINGS_SECTIONS) {
      assert.equal($(`#settings-${other.id}`).hidden, other.id !== section.id, `#settings/${section.id} shows ${other.id}?`);
    }
    assert.equal(document.activeElement, $(`#settings-${section.id}-h`));
    const current = document.querySelectorAll('#settings-nav a[aria-current="page"]');
    assert.deepEqual(current.map((a) => a.getAttribute("href")), [`#settings/${section.id}`]);
  }
  assert.deepEqual(plain(S.settingsRoute("#settings/github")), { open: true, section: "github" });
  assert.deepEqual(plain(S.settingsRoute("#settings/nothing-here")), { open: true, section: "agent" }, "an unknown section opens the first");
  assert.deepEqual(plain(S.settingsRoute("#t=abc")), { open: false, section: null }, "a sign-in link isn't a setting");

  // The stand-in's address may name the message it shows (#3801): its section opens, the
  // message follows, and moving between messages leaves focus where it is.
  assert.deepEqual(plain(S.settingsRoute("#settings/standin/message/a1")), { open: true, section: "standin" });
  assert.deepEqual(plain(S.settingsRoute("#settings/github/message/a1")), { open: false, section: null });
  const followed = [];
  const standinFollow = sandbox.standinFollow;
  sandbox.standinFollow = (hash) => followed.push(hash);
  go("#settings/github");
  go("#settings/standin/message/a1");
  assert.ok(!$("#settings-standin").hidden && $("#settings-github").hidden);
  assert.equal(document.activeElement, $("#settings-standin-h"));
  $("#standin-messages-search").focus();
  go("#settings/standin");
  assert.equal(document.activeElement, $("#standin-messages-search"));
  assert.deepEqual(followed, ["#settings/github", "#settings/standin/message/a1", "#settings/standin"]);
  sandbox.standinFollow = standinFollow;
  go("#settings/nothing-here");
  assert.ok(!$("#settings-agent").hidden);

  // Search finds a setting by its name or what it does, in every section, and says how many.
  go("#settings/github");
  const search = $("#settings-search");
  const status = $("#settings-search-status");
  assert.equal(status.getAttribute("role"), "status");
  const find = async (query) => {
    search.value = query;
    await fire(search, "input");
  };
  await find("budget");
  assert.deepEqual(plain(S.settingsFind("budget")), ["workiq"]);
  assert.ok(!$("#settings-workiq").hidden && !$('[data-setting="workiq"]').hidden);
  for (const section of S.SETTINGS_SECTIONS.filter((s) => s.id !== "workiq")) assert.ok($(`#settings-${section.id}`).hidden, section.id);
  assert.equal(status.textContent, "1 setting matches “budget”");
  assert.equal(document.querySelectorAll('#settings-nav a[aria-current="page"]').length, 0, "no section is current while searching");

  await find("Keep awake");
  assert.deepEqual(plain(S.settingsFind("Keep awake")), ["keep-awake"]);
  await find("stand-in retention");
  assert.deepEqual(plain(S.settingsFind("stand-in retention")), ["standin-retention"]);
  assert.ok(!$("#settings-data").hidden && !$('[data-setting="standin-retention"]').hidden);
  assert.ok($('[data-setting="data-folder"]').hidden, "a setting it doesn't find hides");
  await find("pull request checks");
  assert.ok(S.settingsFind("pull request checks").includes("pull-request-checks"));
  assert.ok(!$('[data-setting="pull-request-checks"]').hidden);
  await find("CI's checks");
  assert.deepEqual(plain(S.settingsFind("CI's checks")), ["ci-checks"]);
  assert.ok(!$("#settings-folders").hidden && !$('[data-setting="ci-checks"]').hidden);
  await find("github");
  const github = S.settingsFind("github");
  for (const id of ["github", "tracker", "github-signin"]) assert.ok(github.includes(id), id);
  assert.equal(status.textContent, `${github.length} settings match “github”`);
  for (const id of github) assert.ok(shown($(`[data-setting="${id}"]`)), id);
  await find("zzz-nothing");
  assert.equal(status.textContent, "No setting matches “zzz-nothing”. Try another word, or clear the search.");
  for (const section of S.SETTINGS_SECTIONS) assert.ok($(`#settings-${section.id}`).hidden);

  // Escape clears the search, and the section shows again.
  search.focus();
  const esc = await fire(search, "keydown", { key: "Escape" });
  assert.ok(esc.defaultPrevented, "Escape is handled");
  assert.equal(search.value, "");
  assert.equal(status.textContent, "");
  assert.ok(!$("#settings-github").hidden && $("#settings-agent").hidden);
  for (const box of $("#settings-github").querySelectorAll("[data-setting]")) assert.ok(!box.hidden);

  // A section's link while searching clears the search, even for the section shown.
  await find("budget");
  const githubLink = document.querySelectorAll("#settings-nav a").find((a) => a.getAttribute("data-section") === "github");
  await fire(githubLink, "click");
  assert.equal(search.value, "");
  assert.ok(!$("#settings-github").hidden);
  assert.equal(document.activeElement, $("#settings-github-h"));

  // Each setting's value shows as the page learns it.
  const before = $("#setting-merge-value .setting-now-value").textContent;
  assert.equal(before, "Off");
  answer("GET /api/plans/merge", { mode: "auto" });
  await sandbox.loadPlanSettings();
  S.settingsRefresh();
  assert.equal($("#setting-merge-value .setting-now-value").textContent, "On, one at a time");

  // Leaving the page (Back to the conversation, or the browser's Back) shows the main page and
  // brings focus back to the Settings link.
  assert.equal($("#settings-close").getAttribute("href"), "#");
  $("#settings-search").focus();
  go("#");
  assert.ok(page.hidden && !main.hidden);
  assert.equal(opener.hasAttribute("aria-current"), false);
  assert.equal(document.activeElement, opener);
}

// ---------- links to one setting ----------
async function settingLinksCases() {
  const scrolled = [];
  Element.prototype.scrollIntoView = function scrollIntoView() {
    scrolled.push(this.getAttribute("data-setting") ?? this.id);
  };
  // The mark's timer, which this case ends itself, and the history, which the page leaves alone.
  const timers = new Map();
  win.setTimeout = (fn) => {
    timers.set(timers.size + 1, fn);
    return timers.size;
  };
  win.clearTimeout = (id) => timers.set(id, () => assert.fail("a cleared timer doesn't run"));
  const wrote = [];
  win.history = { pushState: (...entry) => wrote.push(entry), replaceState: (...entry) => wrote.push(entry) };
  sandbox.history = win.history;
  const cardOf = (id) => $(`[data-setting="${id}"]`);
  const heading = (id) => document.getElementById(cardOf(id).getAttribute("aria-labelledby"));
  const marked = () => document.querySelectorAll("[data-linked]").map((n) => n.getAttribute("data-setting"));
  const search = $("#settings-search") ?? $("#settings-template").content.querySelector("#settings-search");
  /// What the page does on its own while it is open: none of it moves the reader again.
  const redraw = async () => {
    S.settingsRefresh();
    sandbox.settingsLoaded();
    sandbox.settingsShow();
    sandbox.settingsTick();
    S.renderMe();
    await tick();
  };
  /// Asserts the page arrived at `id`'s card, once: moved elsewhere, the reader stays there.
  const arrived = async (id, section) => {
    assert.ok(shown(cardOf(id)) && !$(`#settings-${section}`).hidden, `${id} shows in ${section}`);
    assert.deepEqual(scrolled.splice(0), [id], `the page scrolls to ${id} once`);
    assert.equal(document.activeElement, heading(id), `${id}'s heading has the focus`);
    assert.equal(heading(id).getAttribute("tabindex"), "-1", "it takes the focus without joining the tab order");
    assert.deepEqual(marked(), [id], `only ${id} is marked`);
    $("#settings-close").focus();
    await redraw();
    assert.deepEqual(scrolled, [], "a refresh doesn't scroll");
    assert.equal(document.activeElement, $("#settings-close"), "a refresh doesn't take the focus");
  };
  /// Asserts the page is at `section`'s top, with no setting picked out.
  const atTop = async (section) => {
    assert.ok(!$(`#settings-${section}`).hidden, `${section} shows`);
    assert.equal(document.activeElement, $(`#settings-${section}-h`), `${section}'s heading has the focus`);
    assert.deepEqual([scrolled, marked()], [[], []]);
    await redraw();
    assert.deepEqual([scrolled, marked()], [[], []]);
  };

  // A link opened as the page loads, whose card shows only later: the reader gets there once it
  // does, and only then.
  const late = $("#settings-template").content.querySelector('[data-setting="auto-resume"]');
  const box = document.createElement("div");
  box.hidden = true;
  late.replaceWith(box);
  box.append(late);
  win.location.hash = "#settings/agent/auto-resume";
  S.initSettings(win);
  assert.ok(!$("#settings-agent").hidden, "its section shows meanwhile");
  assert.deepEqual([scrolled, marked()], [[], []]);
  box.hidden = false;
  sandbox.settingsShow();
  await arrived("auto-resume", "agent");
  await loadAll();
  scrolled.length = 0;

  // The mark goes after a moment, and the next link's takes its place.
  go("#settings/agent/auto-resume");
  await arrived("auto-resume", "agent");
  timers.get(timers.size)();
  assert.deepEqual(marked(), [], "the mark is brief");
  go("#settings/agent/delegate");
  await arrived("delegate", "agent");
  go("#settings/agent/auto-resume");
  await arrived("auto-resume", "agent");

  // A search that hides the card is cleared.
  search.value = "budget";
  await fire(search, "input");
  assert.ok(!shown(cardOf("delegate")));
  go("#settings/agent/delegate");
  assert.equal(search.value, "");
  await arrived("delegate", "agent");

  // Every setting has its link, and one under another section's name is unknown there.
  for (const { id, section } of S.SETTINGS) {
    assert.deepEqual(plain(S.settingsRoute(`#settings/${section}/${id}`)), { open: true, section, setting: id });
  }
  assert.deepEqual(plain(S.settingsRoute("#settings/github/delegate")), { open: true, section: "github" });
  // Merging's own address names its cards, which are in GitHub and the tracker (#4783).
  go("#settings/merging/approval-messages");
  await arrived("approval-messages", "github");
  // Its Ask for approval… opens at the links, and has the focus again once closed.
  const asks = $("#approval-ask-open");
  await fire(asks, "click");
  assert.ok($("#approval-ask-dialog").open);
  assert.equal(document.activeElement, $("#approval-ask-links"));
  $("#approval-ask-dialog").close();
  await tick();
  assert.equal(document.activeElement, asks);
  assert.deepEqual(plain(S.settingsRoute("#settings/merging/delegate")), { open: true, section: "agent" });

  // An unknown setting, and the section's own link, open the section's top.
  go("#settings/agent/nonsense");
  await atTop("agent");
  go("#settings/agent/delegate");
  await arrived("delegate", "agent");
  go("#settings/agent");
  await atTop("agent");

  // A peer's address goes to its entry, as before, and the allowlist's own card has a link.
  run(statement("const peerPausePending ="), "app.js");
  sandbox.drawTrustList();
  assert.deepEqual(plain(S.settingsRoute("#settings/peers/a1")), { open: true, section: "peers", peer: "a1" });
  go("#settings/peers/a1");
  assert.equal(document.activeElement, $("#trust-peer-a1"));
  assert.deepEqual([scrolled, marked()], [[], []]);
  go("#settings/peers/allowlist");
  await arrived("allowlist", "peers");

  // So does a stand-in message's: its section opens, and no setting is picked out.
  const standinFollow = sandbox.standinFollow;
  const followed = [];
  sandbox.standinFollow = (hash) => followed.push(hash);
  assert.deepEqual(plain(S.settingsRoute("#settings/standin/message/a1")), { open: true, section: "standin" });
  go("#settings/standin/message/a1");
  await atTop("standin");
  assert.deepEqual(followed, ["#settings/standin/message/a1"]);
  // Moving between messages keeps the focus, but its settings' links and its top take it.
  $("#settings-close").focus();
  go("#settings/standin/nonsense");
  await atTop("standin");
  go("#settings/standin/standin");
  await arrived("standin", "standin");
  go("#settings/standin");
  await atTop("standin");
  sandbox.standinFollow = standinFollow;

  // The browser's own entry for the link is the only one, so Back leaves for the page before.
  go("#");
  go("#settings/agent/delegate");
  await arrived("delegate", "agent");
  assert.equal(win.location.hash, "#settings/agent/delegate");
  assert.deepEqual(wrote, [], "the page adds and replaces no history entry");
  go("#");
  assert.ok($("#settings").hidden && !$(".layout").hidden);
  assert.deepEqual(marked(), [], "the mark goes with the page");
}

// ---------- main ----------
async function mainCases() {
  S.initSettings(win);
  const main = $(".layout");
  // The peers, the conversation and the tasks stay; no configuration card does.
  assert.ok($("#peers-pane") && $("#main") && $("#tasks-pane") && $("#composer") && $("#feed"));
  const help = $("#chat-help");
  assert.ok($("#chat-card").contains(help) && help.hasAttribute("popover"));
  assert.equal(help.getAttribute("role"), "region", "message help opens on the main page, not as a settings dialog");
  assert.equal($("#chat-card .composer-help").getAttribute("popovertarget"), help.id);
  const cards = main.querySelectorAll("section.card");
  assert.deepEqual(cards.map((c) => c.getAttribute("aria-labelledby")), ["peers-h"], "the peers card is the main page's only card");
  assert.equal(main.querySelectorAll("[data-setting]").length, 0);
  const moved = ["facts", "ticket", "copy-ticket", "trust-list", "add-peer-btn", "squad-list", "github", "link-repo-btn",
    "tracker", "tracker-btn", "workiq", "standin", "standin-toggle", "worker-list", "add-worker-btn", "factory-list",
    "tools-summary", "tools-open", "connect", "connect-toggle", "plan-keep-awake", "plan-auto-resume", "plan-delegate",
    "plan-merge", "plan-merge-queue", "plan-cancel-ci", "plan-upgrade-peers", "plan-install-releases", "plan-work-off",
    "plan-install-ci-rust", "plan-bring-tools", "plan-auto-limits", "plan-delegate-knowledge", "plan-fix-main-first",
    "plan-checks-control"];
  for (const id of moved) assert.equal(document.getElementById(id), null, `#${id} waits for Settings`);
  go("#settings/peers");
  for (const id of moved) {
    const node = document.getElementById(id);
    assert.ok(node, `#${id} is on the page`);
    assert.ok(!main.contains(node) && $("#settings").contains(node), `#${id} is in Settings, not on the main page`);
  }
  assert.equal(index.split('id="facts"').length, 2, "each moved control is on the page once");

  // Each of the main page's links to a setting opens a section that exists, the one it names.
  const named = (href) => /^#settings(?:\/([\w-]+)(?:\/([\w-]+))?)?$/.exec(href);
  const links = main.querySelectorAll("a[href]").filter((a) => a.getAttribute("href").startsWith("#settings"));
  const targets = links.map((a) => {
    const href = a.getAttribute("href");
    const m = named(href);
    assert.ok(m && m[1], `${href} names a section`);
    assert.ok(S.SETTINGS_SECTIONS.some((s) => s.id === m[1]), `${href} names a section that exists`);
    if (m[2]) assert.ok(S.SETTINGS.some((s) => s.id === m[2] && s.section === m[1]), `${href} names a setting of that section`);
    assert.ok(words(a).length > 3, `${href} says where it goes`);
    return m[1];
  });
  for (const section of ["peers", "tools", "agent", "github"]) assert.ok(targets.includes(section), `the main page links to #settings/${section}`);
  // A link to one setting opens its card, not its section's heading.
  for (const a of links.filter((link) => !named(link.getAttribute("href"))[2])) {
    go(a.getAttribute("href"));
    const section = named(a.getAttribute("href"))[1];
    assert.ok(!$("#settings").hidden && !$(`#settings-${section}`).hidden, `${a.getAttribute("href")} opens its section`);
    assert.equal(document.activeElement, $(`#settings-${section}-h`));
    go("#");
  }
  // Develop's "Set up GitHub", for a session that needs a linked repository.
  const setup = $("#develop-setup a");
  assert.equal(setup.getAttribute("href"), "#settings/github");
  assert.equal(words(setup), "Set up GitHub");
  // The links the page's scripts draw (the empty peers list's Add a peer, and others) too.
  const scripts = fs.readdirSync(ui).filter((f) => f.endsWith(".js")).map((file) => [file, read(file)]);
  for (const { name, source } of parts) scripts.push([`app/${name}`, source]);
  for (const [file, source] of scripts) {
    for (const [, section] of source.matchAll(/"#settings\/([\w-]+)"/g)) {
      assert.ok(S.SETTINGS_SECTIONS.some((s) => s.id === section), `${file} links to #settings/${section}, a section that exists`);
    }
  }
  assert.match(app, /el\("a", \{ href: "#settings\/peers", text: "Add a peer" \}\)/, "an empty peers list links to Add a peer");
  // The header's Settings link opens the page.
  assert.equal($("#settings-open").getAttribute("href"), "#settings");
  assert.ok(!$("header").contains($("#settings")) && $("header").contains($("#settings-open")));
}

// ---------- limits ----------
async function limitsCases() {
  S.initSettings(win);
  go("#settings/agent");
  await tick();
  const card = $('[data-setting="limits"]');
  assert.ok($("#settings-agent").contains(card));
  const field = (id) => $(`#agent-limits-${id}`);
  const save = $("#agent-limits-save");

  // The owner's own values and ranges in the fields; the boss's change in effect, with the range
  // it is within, and Reset to my values.
  assert.equal(field("tasks").value, "2");
  assert.equal(field("queue").value, "");
  assert.equal(field("tasks-max").value, "4");
  assert.equal(field("queue-max").value, "");
  assert.equal(words($("#agent-limits-summary")), `In effect: ${limitsSummary(3, 10)}.`);
  assert.equal(words($("#agent-limits-ranges-summary")), "A controlling boss may set tasks at once up to 4, and only lower the rest.");
  assert.ok(shown($("#agent-limits-boss")));
  assert.deepEqual($("#agent-limits-boss-list").querySelectorAll("li").map(words),
    ["Set by release-boss: tasks at once: 3 (within your range 1 to 4)"]);
  assert.equal(words($("#agent-limits-reset-boss")), "Reset to my values");
  assert.equal(nowValue("limits"), "3 at once · queue of 10 · set by release-boss");
  assert.equal(save.disabled, false);
  assert.equal(save.textContent, "Save limits");

  // A wrong number is named inline and nothing is sent; what was typed stays.
  field("tasks").value = "0";
  assert.deepEqual(await writes(() => fire($("#agent-limits-form"), "submit")), []);
  assert.equal(words($("#agent-limits-error")), "Tasks at once: enter a whole number, at least 1.");
  assert.equal($("#agent-limits-error").getAttribute("role"), "alert");
  assert.equal(field("tasks").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, field("tasks"));
  assert.equal(field("tasks").value, "0");
  field("cpu-ceiling-max").value = "101";
  field("tasks").value = "2";
  assert.deepEqual(await writes(() => fire($("#agent-limits-form"), "submit")), []);
  assert.equal(words($("#agent-limits-error")), "Highest processor ceiling: enter a whole number from 1 to 100.");

  // Changing only a range sends the ranges, whole, and not the limits: the boss's change stays.
  // While it saves, its button is busy (aria-disabled, keeping its focus) and says so.
  field("cpu-ceiling-max").value = "";
  field("queue-max").value = "30";
  let during;
  answer("POST /api/limits", (body) => {
    during = { busy: busy(save), text: save.textContent };
    limitsInfo.ranges = { tasks_max: 4, queue_max: 30 };
    limitsInfo.ranges_summary = "a controlling boss may set tasks at once up to 4, queue up to 30, and only lower the rest";
    return limitsInfo;
  });
  assert.deepEqual(await writes(() => fire($("#agent-limits-form"), "submit")),
    [{ method: "POST", path: "/api/limits", body: { tasks_max: 4, queue_max: 30, reset_ranges: true } }]);
  assert.deepEqual(during, { busy: true, text: "Saving…" });
  assert.ok(!busy(save), "it is as it was once saved");
  assert.equal(save.textContent, "Save limits");
  assert.equal(words($("#agent-limits-error")), "");
  assert.equal(field("queue-max").value, "30");
  assert.ok(shown($("#agent-limits-boss")), "a change to the ranges alone keeps the boss's change");

  // The agent's refusal shows inline, in its words, keeping what was typed.
  field("disk-floor-min").value = "lots";
  answer("POST /api/limits", () => {
    throw new Error("lowest disk floor: 'lots' is not a size, such as 4GiB");
  });
  await fire($("#agent-limits-form"), "submit");
  assert.equal(words($("#agent-limits-error")), "lowest disk floor: 'lots' is not a size, such as 4GiB");
  assert.equal(field("disk-floor-min").value, "lots");
  assert.equal(save.disabled, false);
  await fire($("#agent-limits-cancel"), "click");
  assert.equal(field("disk-floor-min").value, "");
  assert.equal(words($("#agent-limits-error")), "");

  // The owner's change to a limit goes whole and replaces the boss's.
  field("tasks").value = "3";
  field("queue").value = "5";
  answer("POST /api/limits", (body) => {
    Object.assign(limitsInfo, { limits: { tasks: 3, queue: 5 }, effective: { tasks: 3, queue: 5 }, summary: limitsSummary(3, 5), boss: null });
    return limitsInfo;
  });
  assert.deepEqual(await writes(() => fire($("#agent-limits-form"), "submit")),
    [{ method: "POST", path: "/api/limits", body: { limits: { tasks: 3, queue: 5, reset: true } } }]);
  assert.ok(!shown($("#agent-limits-boss")));
  S.settingsRefresh();
  assert.equal(nowValue("limits"), "3 at once · queue of 5");
  // Nothing changed: nothing is sent.
  assert.deepEqual(await writes(() => fire($("#agent-limits-form"), "submit")), []);

  // A boss changes them again; Reset to my values undoes its change.
  Object.assign(limitsInfo, {
    effective: { tasks: 1, queue: 5 }, summary: limitsSummary(1, 5),
    boss: { name: "release-boss", limits: { tasks: 1 }, described: ["tasks at once: 1 (within your range 1 to 4)"] },
  });
  await sandbox.loadPlanSettings();
  assert.deepEqual($("#agent-limits-boss-list").querySelectorAll("li").map(words),
    ["Set by release-boss: tasks at once: 1 (within your range 1 to 4)"]);
  answer("POST /api/limits/reset-boss", () => {
    Object.assign(limitsInfo, { effective: { tasks: 3, queue: 5 }, summary: limitsSummary(3, 5), boss: null });
    return limitsInfo;
  });
  $("#agent-limits-reset-boss").focus();
  assert.deepEqual(await writes(() => fire($("#agent-limits-reset-boss"), "click")),
    [{ method: "POST", path: "/api/limits/reset-boss", body: undefined }]);
  assert.ok(!shown($("#agent-limits-boss")));
  assert.equal(words($("#agent-limits-summary")), `In effect: ${limitsSummary(3, 5)}.`);
  assert.equal(document.activeElement, save, "focus moves on from the hidden button");
}

// ---------- reviews ----------
async function reviewsCases() {
  me.offers = { copilot: [{ id: "claude-opus-5.5" }] };
  sandbox.github.repos = [{ name: "app", host: "github.com", slug: "ada/app" }];
  sandbox.state.trusted.push({ name: "carol", id: "c3" });
  S.initSettings(win);
  go("#settings/agent");
  await tick();
  const card = $('[data-setting="pull-request-reviews"]');
  assert.ok($("#settings-agent").contains(card), "This agent › Pull request reviews");
  const field = (id) => $(`#peer-reviews-${id}`);
  const save = field("save");
  const peer = (name) => field("peers").querySelectorAll("input").find((i) => i.value === name);

  // What it reviews now, for whom and how, and the account it posts with; never approvals.
  assert.equal(words(field("account")), "Posts reviews as @ada-bot, its own GitHub account, with comments or requested changes; never approvals.");
  assert.deepEqual(field("list").querySelectorAll("li").map(words), ["ada/site for alice · code-review Edit Stop"]);
  assert.equal(nowValue("pull-request-reviews"), "ada/site for alice");
  // The form: linked folders to pick, the allowlisted peers unchecked (off by default), the
  // code-review skill with a model by default.
  assert.deepEqual(field("folders").querySelectorAll('input[type="checkbox"]').map((o) => o.value), ["app"]);
  assert.deepEqual(field("peers").querySelectorAll("input").map((i) => [i.value, i.checked]), [["alice", false], ["carol", false]]);
  assert.equal(field("engine").value, "code-review");
  assert.ok(field("name-field").hidden, "the built-in skill needs no name");
  assert.ok(!field("model-field").hidden);
  for (const id of ["other", "engine", "model"]) {
    const label = field(id).parentNode;
    assert.equal(label.localName, "label", `${id} has its label`);
    assert.equal(label.childNodes.find((n) => n.localName).localName, "span", `${id}'s label is above it`);
  }
  assert.equal(field("error").getAttribute("role"), "alert");
  const actions = save.parentNode.querySelectorAll("button");
  assert.deepEqual(actions.map((b) => b.id), ["peer-reviews-cancel", "peer-reviews-save"], "Cancel, then the primary button on the right");

  // Missing parts are named inline, nothing is sent, and what was typed stays.
  field("folders").querySelector("input").checked = true;
  assert.deepEqual(await writes(() => fire(field("form"), "submit")), []);
  assert.equal(words(field("error")), "Choose at least one peer to review for.");
  assert.equal(document.activeElement, peer("alice"));
  assert.ok(field("folders").querySelector("input").checked);
  peer("carol").checked = true;
  field("engine").value = "agent";
  await fire(field("engine"), "change");
  assert.ok(!field("name-field").hidden);
  assert.equal(words(field("name-label")), "Agent role");
  assert.deepEqual(field("names").querySelectorAll("option").map((o) => o.getAttribute("value")), ["security"]);
  assert.deepEqual(await writes(() => fire(field("form"), "submit")), []);
  assert.equal(words(field("error")), "Name the agent role that reviews.");

  // Opting in sends the folder, the peers and the engine; while it saves, its button is busy
  // (aria-disabled, keeping its focus) and says so.
  field("name").value = "security";
  assert.equal(field("model").localName, "select");
  field("model").value = "claude-opus-5.5";
  await fire(field("model"), "change");
  let during;
  answer("POST /api/reviews", (body) => {
    during = { busy: busy(save), text: save.textContent };
    reviewsInfo.offers.push({ repo: body.repo, folder: true, requesters: body.requesters, engine: body.engine,
      engine_label: "security agent", model: body.model });
    return reviewsInfo;
  });
  assert.deepEqual(await writes(() => fire(field("form"), "submit")), [{
    method: "POST", path: "/api/reviews",
    body: { repo: "app", on: true, requesters: ["carol"], engine: "agent:security", model: "claude-opus-5.5" },
  }]);
  assert.deepEqual(during, { busy: true, text: "Saving…" });
  assert.equal(save.textContent, "Review pull requests");
  assert.equal(words(field("error")), "");
  assert.deepEqual(field("list").querySelectorAll("li").map(words), [
    "ada/site for alice · code-review Edit Stop",
    "app for carol · security agent (claude-opus-5.5) · runs the folder's checks Edit Stop",
  ]);
  assert.equal(field("folders").querySelector("input").checked, false, "the form clears once it is saved");
  assert.equal(peer("carol").checked, false);
  S.settingsRefresh();
  assert.equal(nowValue("pull-request-reviews"), "ada/site for alice · app for carol");

  // Copilot code review needs no model; the agent's refusal shows inline, in its words,
  // keeping what was typed.
  field("other").value = "ada/other";
  peer("alice").checked = true;
  field("engine").value = "copilot-review";
  await fire(field("engine"), "change");
  assert.ok(field("model-field").hidden);
  assert.ok(field("name-field").hidden);
  answer("POST /api/reviews", () => {
    throw new Error("\"ada/other\" isn't a GitHub owner/repo");
  });
  assert.deepEqual((await writes(() => fire(field("form"), "submit"))).map((r) => r.body),
    [{ repo: "ada/other", on: true, requesters: ["alice"], engine: "copilot-review" }]);
  assert.equal(words(field("error")), "\"ada/other\" isn't a GitHub owner/repo");
  assert.equal(field("other").value, "ada/other");
  assert.equal(peer("alice").checked, true);
  await fire(field("cancel"), "click");
  assert.equal(field("other").value, "");
  assert.equal(words(field("error")), "");

  // Stop asks first, then turns it off for the peers it reviewed for.
  const stop = field("list").querySelector('button[aria-label^="Stop reviewing"]');
  assert.equal(stop.getAttribute("aria-label"), "Stop reviewing ada/site's pull requests");
  answer("POST /api/reviews", (body) => {
    reviewsInfo.offers = reviewsInfo.offers.filter((o) => o.repo !== body.repo);
    return reviewsInfo;
  });
  stop.focus();
  let sent = writes(() => fire(stop, "click"));
  await tick();
  confirmWith(false);
  assert.deepEqual(await sent, [], "Cancel keeps it");
  sent = writes(async () => {
    const clicked = fire(field("list").querySelector('button[aria-label^="Stop reviewing"]'), "click");
    await tick();
    confirmWith(true);
    await clicked;
  });
  assert.deepEqual(await sent, [{ method: "POST", path: "/api/reviews", body: { repo: "ada/site", on: false, requesters: ["alice"] } }]);
  assert.deepEqual(field("list").querySelectorAll("li").map(words),
    ["app for carol · security agent (claude-opus-5.5) · runs the folder's checks Edit Stop"]);

  // Signed out of GitHub: it says peers' reviews can't be posted.
  reviewsInfo.login = null;
  await S.loadPeerReviews();
  assert.equal(words(field("account")), "Sign in to GitHub (GitHub and the tracker) so peers' reviews can be posted.");
}

// ---------- proposals ----------
async function proposalsCases() {
  S.initSettings(win);
  const proposal = {
    from: "release-boss", at_ms: Date.UTC(2025, 0, 2, 3, 4), text: "suggest a machine task budget of 3",
    evidence: ["memory went under 2 GiB 4 times in the last hour", "2 cargo builds overlapped"],
    changed: ["tasks on this machine 3"], limits: { tasks: 2, machine_tasks: 3 },
  };
  limitsInfo.proposals = [proposal];
  go("#settings/agent");
  await tick();
  const box = $("#agent-limits-proposals");
  assert.ok(shown(box));
  const [item] = $("#agent-limits-proposal-list").querySelectorAll("li.limit-proposal");
  assert.ok(item, "the proposal is listed");
  assert.equal(words(item.querySelector("p")), "release-boss proposes: suggest a machine task budget of 3");
  assert.deepEqual(item.querySelector(".limit-evidence").querySelectorAll("li").map(words), proposal.evidence);
  assert.ok(words(item).includes(`Apply sets tasks on this machine 3 · proposed ${new Date(proposal.at_ms).toISOString()}`), words(item));
  const button = (text) => item.querySelectorAll("button").find((b) => b.textContent === text);
  assert.ok(button("Dismiss") && button("Apply"), "Dismiss and Apply");
  assert.ok(button("Apply").className.includes("primary"));

  // The agent's refusal shows inline, in its words, and the proposal stays to try again.
  let during;
  answer("POST /api/limits/proposals/apply", () => {
    during = { busy: busy(button("Applying…")), other: button("Dismiss").getAttribute("aria-disabled") };
    throw new Error("tasks on this machine 3 is outside your range");
  });
  await fire(button("Apply"), "click");
  assert.deepEqual(during, { busy: true, other: "true" }, "Apply is busy saying Applying…, and Dismiss does nothing meanwhile");
  const error = item.querySelector(".form-error");
  assert.equal(words(error), "tasks on this machine 3 is outside your range");
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(!busy(button("Apply")) && !button("Dismiss").hasAttribute("aria-disabled"), "both can be tried again");

  // Apply sends who proposed it; the owner's limits come back and the proposal is gone.
  answer("POST /api/limits/proposals/apply", () => {
    Object.assign(limitsInfo, { limits: { tasks: 2, machine_tasks: 3 }, proposals: [] });
    return limitsInfo;
  });
  assert.deepEqual(await writes(() => fire(button("Apply"), "click")),
    [{ method: "POST", path: "/api/limits/proposals/apply", body: { from: "release-boss" } }]);
  assert.ok(!shown(box));
  assert.equal($("#agent-limits-machine-tasks").value, "3");
  assert.ok(toasts.some((t) => t.text === "Applied release-boss's proposal: tasks on this machine 3"));

  // Dismiss drops another one without changing the limits.
  limitsInfo.proposals = [{ ...proposal, from: "night-boss" }];
  await sandbox.loadPlanSettings();
  assert.ok(shown(box));
  answer("POST /api/limits/proposals/dismiss", () => {
    limitsInfo.proposals = [];
    return limitsInfo;
  });
  const [other] = $("#agent-limits-proposal-list").querySelectorAll("li.limit-proposal");
  const dismiss = other.querySelectorAll("button").find((b) => b.textContent === "Dismiss");
  assert.deepEqual(await writes(() => fire(dismiss, "click")),
    [{ method: "POST", path: "/api/limits/proposals/dismiss", body: { from: "night-boss" } }]);
  assert.ok(!shown(box));
}

// ---------- approve ----------
async function approveCases() {
  sandbox.state.trusted.push({ name: "carol", id: "c3" });
  S.initSettings(win);
  go("#settings/agent");
  await tick();
  const field = (id) => $(`#peer-reviews-${id}`);
  const peer = (name) => field("peers").querySelectorAll("input").find((i) => i.value === name);

  // Off by default: no limits to fill, and the account never approves.
  await fire(field("list").querySelector('button[aria-label="Edit reviews for ada/site"]'), "click");
  assert.equal(field("approve").value, "off");
  assert.ok(!shown(field("approve-limits")), "the limits show only once it approves");
  const label = field("approve").parentNode;
  assert.equal(label.localName, "label");
  assert.equal(label.childNodes.find((n) => n.localName).localName, "span", "its label is above it");
  assert.match(words($("#peer-reviews-approve-hint")), /Some organizations forbid automated approvals\.$/);
  // Never at never- / approve: the hint breaks only between words (#1676).
  assert.deepEqual($("#peer-reviews-approve-hint").children.map((w) => [w.className, w.textContent]),
    [["whole-word", "never-approve"]]);

  // Choosing auto shows the never-approve paths and limits, with the agent's defaults below them.
  field("approve").value = "auto";
  await fire(field("approve"), "change");
  assert.ok(shown(field("approve-limits")));
  assert.equal(words(field("never-hint")), "Comma-separated, like CODEOWNERS patterns, added to .github/**, CODEOWNERS, **/CODEOWNERS.");
  assert.equal(words(field("max-lines-hint")), "Empty: 1000. Larger changes are declined.");
  assert.equal(words(field("per-hour-hint")), "Empty: 10. Once reached, it declines until an hour has passed.");

  // A wrong limit is named inline; nothing is sent and what was typed stays.
  peer("carol").checked = true;
  field("max-lines").value = "0";
  assert.deepEqual(await writes(() => fire(field("form"), "submit")), []);
  assert.equal(words(field("error")), "Most changed lines is a whole number of at least 1.");
  assert.equal(field("max-lines").value, "0");

  // Saving sends the mode, the extra paths and the limits typed; empty ones keep the defaults.
  field("max-lines").value = "400";
  field("never").value = " db/migrations/**, , infra/** ";
  answer("POST /api/reviews", (body) => {
    const offer = reviewsInfo.offers.find((o) => o.repo === body.repo);
    offer.requesters.push(...body.requesters);
    offer.approve = { carol: { mode: body.approve, never: body.never_approve, max_lines: body.max_lines, per_hour: 10 } };
    return reviewsInfo;
  });
  assert.deepEqual(await writes(() => fire(field("form"), "submit")), [{
    method: "POST", path: "/api/reviews",
    body: { repo: "ada/site", on: true, requesters: ["carol"], engine: "skill:code-review", approve: "auto",
      never_approve: ["db/migrations/**", "infra/**"], max_lines: 400 },
  }]);
  assert.equal(words(field("error")), "");
  assert.equal(field("approve").value, "off", "the form clears once it is saved");
  assert.ok(!shown(field("approve-limits")));
  assert.equal(toasts.at(-1).text, "Reviews ada/site's pull requests for carol; approves them automatically");
  // The list says how it approves for whom; the account says it approves where listed.
  assert.deepEqual(field("list").querySelectorAll("li").map(words),
    ["ada/site for alice, carol · code-review · approves automatically for carol Edit Stop approving Stop"]);
  assert.equal(words(field("account")),
    "Posts reviews as @ada-bot, its own GitHub account, with comments or requested changes, and approvals where a repository below says so.");

  // Ask mode sends just the mode.
  await fire(field("list").querySelector('button[aria-label="Edit reviews for ada/site"]'), "click");
  peer("alice").checked = true;
  field("approve").value = "ask";
  await fire(field("approve"), "change");
  answer("POST /api/reviews", (body) => {
    reviewsInfo.offers[0].approve.alice = { mode: body.approve, never: [], max_lines: 1000, per_hour: 10 };
    return reviewsInfo;
  });
  assert.deepEqual((await writes(() => fire(field("form"), "submit"))).map((r) => r.body),
    [{ repo: "ada/site", on: true, requesters: ["alice"], engine: "skill:code-review", approve: "ask" }]);
  assert.deepEqual(field("list").querySelectorAll("li").map(words),
    ["ada/site for alice, carol · code-review · approves automatically for carol; asks you before approving for alice Edit Stop approving Stop"]);

  // Stop approving asks first, then turns approving off (declining what waits) and keeps reviewing.
  const stop = field("list").querySelector('button[aria-label^="Stop approving"]');
  assert.equal(stop.getAttribute("aria-label"), "Stop approving ada/site's pull requests");
  answer("POST /api/reviews", () => {
    delete reviewsInfo.offers[0].approve;
    return reviewsInfo;
  });
  let sent = writes(async () => {
    const clicked = fire(stop, "click");
    await tick();
    confirmWith(false);
    await clicked;
  });
  assert.deepEqual(await sent, [], "Cancel keeps it");
  sent = writes(async () => {
    const clicked = fire(field("list").querySelector('button[aria-label^="Stop approving"]'), "click");
    await tick();
    assert.match(words($("#confirm-dialog")), /Approval requests waiting for you are declined now\./);
    confirmWith(true);
    await clicked;
  });
  assert.deepEqual(await sent, [{ method: "POST", path: "/api/reviews",
    body: { repo: "ada/site", on: true, requesters: ["carol", "alice"], approve: "off" } }]);
  assert.deepEqual(field("list").querySelectorAll("li").map(words), ["ada/site for alice, carol · code-review Edit Stop"]);
  assert.equal(words(field("account")), "Posts reviews as @ada-bot, its own GitHub account, with comments or requested changes; never approvals.");
}

// ---------- approve-policy ----------
async function approvePolicyCases() {
  sandbox.state.trusted.push({ name: "carol", id: "c3" });
  // The enterprise forbids automatic approvals (#1209); carol is another person's agent.
  reviewsInfo.auto_forbidden_by = "PROOFKIN_APPROVE_AUTO";
  reviewsInfo.people = { carol: "carol-gh" };
  S.initSettings(win);
  go("#settings/agent");
  await tick();
  const field = (id) => $(`#peer-reviews-${id}`);
  const peer = (name) => field("peers").querySelectorAll("input").find((i) => i.value === name);
  const auto = field("approve").querySelector('option[value="auto"]');

  // Forbidden: auto can't be chosen, and the form says by what, next to the choice.
  assert.equal(auto.disabled, true);
  assert.ok(shown(field("approve-forbidden")));
  assert.equal(words(field("approve-forbidden")),
    "Approving automatically is forbidden by PROOFKIN_APPROVE_AUTO: choose Ask me or Don't approve. Where it was on, this agent asks you instead.");
  assert.ok(field("approve").getAttribute("aria-describedby").split(" ").includes("peer-reviews-approve-forbidden"));
  // The agent refuses it too: its words show inline, keeping what was typed.
  await fire(field("list").querySelector('button[aria-label="Edit reviews for ada/site"]'), "click");
  peer("alice").checked = true;
  field("approve").value = "auto";
  await fire(field("approve"), "change");
  answer("POST /api/reviews", () => {
    throw new Error("automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: choose ask or off");
  });
  assert.deepEqual((await writes(() => fire(field("form"), "submit"))).map((r) => r.body.approve), ["auto"]);
  assert.equal(words(field("error")), "automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: choose ask or off");
  assert.match(words(field("editing")), /ada\/site/);
  await fire(field("cancel"), "click");

  // Allowed again: auto can be chosen, and only with auto may its decisions be comments.
  reviewsInfo.auto_forbidden_by = null;
  await S.loadPeerReviews();
  assert.equal(auto.disabled, false);
  assert.ok(!shown(field("approve-forbidden")));
  await fire(field("list").querySelector('button[aria-label="Edit reviews for ada/site"]'), "click");
  assert.ok(!shown(field("comment-only-field")));
  field("approve").value = "ask";
  await fire(field("approve"), "change");
  assert.ok(!shown(field("comment-only-field")), "comment-only goes with auto");
  field("approve").value = "auto";
  await fire(field("approve"), "change");
  assert.ok(shown(field("comment-only-field")));
  const commentOnly = field("comment-only");
  assert.equal(commentOnly.parentNode.localName, "label");
  assert.equal(words(commentOnly.parentNode), "Post a comment, not an approval");
  assert.match(words(field("comment-only-hint")), /counts toward no required review: a person still approves\.$/);

  // Carol is @carol-gh's agent: turning auto on for her asks first, naming that person and
  // what such approvals can meet. Cancel sends nothing and keeps what was typed.
  peer("carol").checked = true;
  answer("POST /api/reviews", (body) => {
    const offer = reviewsInfo.offers[0];
    offer.requesters.push(...body.requesters);
    offer.approve = { carol: { mode: body.approve, never: [], max_lines: 1000, per_hour: 10, comment_only: body.comment_only } };
    return reviewsInfo;
  });
  let sent = writes(async () => {
    const submitted = fire(field("form"), "submit");
    await tick();
    assert.equal(words($("#confirm-h")), "Approve automatically for @carol-gh's agent?");
    assert.equal(words($("#confirm-body")),
      "carol is @carol-gh's agent. Approving its pull requests automatically posts approvals of @carol-gh's changes with this agent's GitHub account, which can meet a two-person review rule though no person read the change.");
    assert.equal(words($("#confirm-ok")), "Approve its pull requests automatically");
    confirmWith(false);
    await submitted;
  });
  assert.deepEqual(await sent, [], "Cancel sends nothing");
  assert.match(words(field("editing")), /ada\/site/);
  assert.equal(peer("carol").checked, true);

  // As comments, the question says they count toward no required review. Confirmed, the
  // request names that person, and its decisions are comments, never approvals.
  commentOnly.checked = true;
  sent = writes(async () => {
    const submitted = fire(field("form"), "submit");
    await tick();
    assert.equal(words($("#confirm-body")),
      "carol is @carol-gh's agent. With comment-only, this agent posts its automatic decisions on @carol-gh's changes as comments with its GitHub account; they count toward no required review.");
    confirmWith(true);
    await submitted;
  });
  assert.deepEqual(await sent, [{
    method: "POST", path: "/api/reviews",
    body: { repo: "ada/site", on: true, requesters: ["carol"], engine: "skill:code-review", approve: "auto",
      comment_only: true, confirm_person: ["carol-gh"] },
  }]);
  assert.equal(toasts.at(-1).text, "Reviews ada/site's pull requests for carol; comments automatically, never approving");
  assert.deepEqual(field("list").querySelectorAll("li").map(words),
    ["ada/site for alice, carol · code-review · comments automatically for carol, never approving Edit Stop approving Stop"]);
  assert.equal(words(field("account")),
    "Posts reviews as @ada-bot, its own GitHub account, with comments or requested changes; never approvals.");

  // Already approving automatically for her, changing its limits asks no more; without
  // comment-only it sends none.
  await fire(field("list").querySelector('button[aria-label="Edit reviews for ada/site"]'), "click");
  peer("carol").checked = true;
  field("approve").value = "auto";
  await fire(field("approve"), "change");
  assert.equal(commentOnly.checked, false, "the form cleared once it was saved");
  field("max-lines").value = "300";
  answer("POST /api/reviews", (body) => {
    Object.assign(reviewsInfo.offers[0].approve.carol, { comment_only: false, max_lines: body.max_lines });
    return reviewsInfo;
  });
  assert.deepEqual((await writes(() => fire(field("form"), "submit"))).map((r) => r.body), [{
    repo: "ada/site", on: true, requesters: ["carol"], engine: "skill:code-review", approve: "auto", max_lines: 300,
  }]);
  assert.ok(!$("#confirm-dialog").open);
  assert.deepEqual(field("list").querySelectorAll("li").map(words),
    ["ada/site for alice, carol · code-review · approves automatically for carol Edit Stop approving Stop"]);
}

// ---------- link ----------
async function linkCases() {
  run(wiring(["repo-dialog"]).join(eol), "app.js");
  for (const file of ["repo-connect.js", "start.js"]) run(read(file), file);
  sandbox.initRepoConnect();
  const corp = {
    reason: "acme/app is on corp.ghe.com. Link repo uses the profile's own GitHub account, and profile 'ada' is signed in on github.com.",
    host: "corp.ghe.com", url: "https://corp.ghe.com/acme/app", account: "alice-corp", login_command: null,
    work: true, work_note: "This work repository goes only to company-managed members. For its runs, choose its own tracker on corp.ghe.com (own) or disable tracking (off).",
  };
  let connect = corp;
  let whilePending = null;
  answer("POST /api/repos", () => {
    const meanwhile = whilePending;
    whilePending = null;
    meanwhile?.();
    throw Object.assign(new Error("Link refused"), { status: 400, body: { error: "Link refused", connect } });
  });
  answer("POST /api/repo-connect/accounts", { choices: [
    { kind: "gh-auth", label: "An account the GitHub CLI signed in",
      fields: [{ name: "user", label: "GitHub login", options: ["other", "alice-corp"] }] },
  ] });
  async function openConnect(error, escape) {
    assert.equal(error.getAttribute("role"), "alert");
    assert.ok(error.textContent.includes(corp.reason));
    assert.match(error.textContent, /alice-corp on corp\.ghe\.com/);
    assert.ok(error.textContent.includes(corp.work_note));
    assert.doesNotMatch(error.textContent, /gh auth login/);
    const button = error.parentNode.querySelector("button.repo-connect-instead");
    assert.equal(button.textContent, "Connect a repository…");
    assert.equal(button.getAttribute("type"), "button");
    assert.equal(document.activeElement, button);
    assert.deepEqual(await writes(() => fire(button, "click")), [
      { method: "POST", path: "/api/repo-connect/accounts", body: { url: corp.url } },
    ]);
    assert.ok($("#repo-connect-dialog").open);
    assert.equal($("#repo-connect-url").value, corp.url);
    assert.equal($("#repo-connect-gh-auth-user").value, corp.account);
    assert.equal(document.activeElement, $("#repo-connect-url"));
    if (escape) await fire($("#repo-connect-url"), "keydown", { key: "Escape" });
    else await fire($("#repo-connect-cancel"), "click");
    assert.ok(!$("#repo-connect-dialog").open);
    assert.equal(document.activeElement, button);
  }

  // Get started can open Connect before Settings has ever been built.
  mount(index, "section", 'class="start-page" id="start"');
  $("#start").hidden = false;
  $("#start-steps").append(sandbox.startStepNode({ id: "repository", title: "Link a repository", done: false },
    3, { facts: { github: sandbox.github.account, folders: [] } }));
  $("#start-repo").value = "corp.ghe.com/acme/app";
  $("#start-link").focus();
  await fire($("#start-link"), "click");
  await openConnect($("#start-repo-error"), true);

  // A live update that draws the steps again while Connect is open removes the button that
  // opened it: closing Connect then focuses the next step.
  const startPage = vm.runInContext("startPage", sandbox);
  const gone = $("#start-steps .repo-connect-instead");
  await fire(gone, "click");
  startPage.data = {
    show: true, accounts: [], scopes: [], facts: { github: sandbox.github.account, folders: [] },
    steps: [{ id: "repository", title: "Link a repository", why: "", detail: "None yet", done: false }],
  };
  startPage.open = true;
  sandbox.localStorage ??= { getItem: () => null, setItem() {}, removeItem() {} };
  sandbox.startRender();
  assert.ok(!gone.isConnected);
  await fire($("#repo-connect-cancel"), "click");
  assert.ok(!$("#repo-connect-dialog").open);
  assert.equal(document.activeElement, $("#start-repository-h"));

  // Drawn again while a link is pending, the step shown gets the refusal, and one Connect
  // button though the new Link button was pressed too.
  const replaced = $("#start-repo-error");
  let again;
  whilePending = () => {
    startPage.key = "";
    sandbox.startRender();
    again = fire($("#start-link"), "click");
  };
  $("#start-link").focus();
  await fire($("#start-link"), "click");
  await again;
  assert.ok(!replaced.isConnected);
  assert.equal($("#start-steps").querySelectorAll(".repo-connect-instead").length, 1);
  await openConnect($("#start-repo-error"), true);
  startPage.open = false;

  const signedOut = { ...corp, account: null, login_command: "gh auth login --hostname corp.ghe.com" };
  connect = signedOut;
  await fire($("#start-link"), "click");
  const startGuidance = $("#start-repo-error").textContent;
  assert.equal($("#start-repo-error code").textContent, signedOut.login_command);
  const personal = {
    reason: "acme/app is on github.com. Link repo uses the profile's own GitHub account, and profile 'ada' is signed in on corp.ghe.com.",
    host: "github.com", url: "https://github.com/acme/app", account: "alice", login_command: null, work: false,
  };
  connect = personal;
  $("#start-repo").value = "github.com/acme/app";
  await fire($("#start-repo"), "input");
  assert.equal($("#start-steps .repo-connect-instead"), null);
  await fire($("#start-link"), "click");
  const personalGuidance = $("#start-repo-error").textContent;
  await fire($("#start-kind-folder"), "change");
  assert.equal($("#start-steps .repo-connect-instead"), null);
  $("#start").hidden = true;

  connect = corp;
  win.location.hash = "#settings/github";
  S.initSettings(win);
  assert.match(words($("#setting-github-what")), /Link repo .*own host only.*Connect a repository .*any GitHub host.*account/);
  $("#link-repo-btn").hidden = false;
  await fire($("#link-repo-btn"), "click");
  const input = $("#repo-slug");
  input.value = "corp.ghe.com/acme/app";
  await fire(input, "input");
  $("#repo-checks").value = "test=cargo test";
  $("#repo-submit").focus();
  const submit = () => fire($("#repo-form"), "submit");
  await submit();
  const error = $("#repo-error");
  await openConnect(error, false);
  assert.ok($("#repo-dialog").open);
  assert.equal($("#repo-checks").value, "test=cargo test");

  connect = signedOut;
  await submit();
  assert.equal(error.textContent, startGuidance);
  assert.ok(error.textContent.includes(corp.reason));
  assert.equal(error.querySelector("code").textContent, connect.login_command);
  assert.ok(error.textContent.includes(corp.work_note));
  assert.doesNotMatch(error.textContent, /alice-corp/);
  assert.equal($("#repo-form").querySelectorAll(".repo-connect-instead").length, 1);

  input.value = "github.com/acme/app";
  await fire(input, "input");
  assert.equal($("#repo-form .repo-connect-instead"), null);
  connect = personal;
  await submit();
  assert.equal(error.textContent, personalGuidance);
  assert.ok(error.textContent.includes(connect.reason));
  assert.match(error.textContent, /alice on github\.com/);
  assert.doesNotMatch(error.textContent, /work repository|company-managed|tracker|gh auth login/);
  assert.ok($("#repo-form .repo-connect-instead"));
  connect = undefined;
  await submit();
  assert.equal(error.textContent, "Link refused");
  assert.equal($("#repo-form .repo-connect-instead"), null);
}

// ---------- merging ----------
const iso = (ms) => new Date(ms).toISOString();
/// A running pull request step of plan `plan`: `pull` its pull request's number, `held` its
/// merge hold, `ready` whether its pull request is ready to merge.
const pullStep = ({ id, plan, step, pull = null, held = null, ready = true, ...more }) => ({
  id, plan, step, pull_request: true, status: "running", target: "belton:app", provider: "copilot", started_ms: 1,
  progress: {
    phase: "pull_request", text: ready ? "ready to merge" : "fixing CI",
    ...(ready ? { ready_pull_request: { head: "abc" } } : {}),
    ...(pull ? { pull: { number: pull, url: `https://github.com/ada/app/pull/${pull}` } } : {}),
  },
  ...(held ? { paused: { merge: held } } : {}),
  ...more,
});

async function mergingCases() {
  // The Merging card draws again with the tasks, as renderTasks does on the page.
  let drawn = 0;
  sandbox.renderTasks = () => { drawn++; sandbox.renderMergeCard(); };
  sandbox.state.tasks = [pullStep({ id: 4, plan: 5, step: "old", status: "done", finished_ms: 9 })];
  S.initSettings(win);
  await loadAll();
  assert.equal(drawn, 0, "loading auto-resume and merge holds doesn't redraw tasks with no saved run or open pull request");
  go("#settings/github");
  const box = $('[data-setting="merge"]');
  assert.equal(words($("#setting-merge-h")), "Merging");
  const auto = $("#plan-merge");
  const queue = $("#plan-merge-queue");
  const freeze = $("#plan-merge-freeze");
  assert.deepEqual(box.querySelectorAll('[role="switch"]'), [auto, queue, freeze], "one card, three switches");
  assert.equal($('[data-setting="merge-queue"]'), null, "the merge queue isn't a card of its own");

  // Each switch is named by its setting, not by an action, and reads out its state and what it does.
  const named = [[auto, "Merge pull requests automatically"], [queue, "One at a time (merge queue)"], [freeze, "Hold all merges"]];
  for (const [control, name] of named) {
    assert.equal(control.localName, "button");
    assert.equal(words(control), name);
    const described = control.getAttribute("aria-describedby").split(" ");
    const id = control.getAttribute("id");
    assert.ok(described.includes(`${id}-state`) && described.includes(`${id}-hint`), `${id} reads its state and hint`);
    for (const ref of described) assert.ok(box.contains(document.getElementById(ref)), `${id} describes with #${ref}`);
  }
  assert.equal(words($("#plan-merge-hint")),
    "On: the boss merges a plan's pull request with your GitHub account once its CI passes and its sign-offs are approved. Off: you merge them on GitHub.");
  const costs = words($("#plan-merge-queue-hint"));
  assert.match(costs, /^On: each pull request is brought up to date with main and merges only after its CI passes again\. This is slower, but two pull requests can't break main together\./);
  assert.match(costs, /Off: each merges as soon as its CI passes\. This is faster, but pull requests that pass at the same time can conflict or break main\. /);
  // GitHub's merge API pins only the head: the hint recommends the branch protection that makes
  // the base check atomic (#3115).
  assert.match(costs, /pins only a pull request's head, not main.*turn on "Require branches to be up to date before merging" in the base branch's protection rules/);
  assert.match(words($("#plan-merge-freeze-hint")), /^For a release\. Pull requests stay ready, and none merges until you turn this off\./);

  // Now: automatic merges off, so the merge queue (on) is aria-disabled, never disabled, so it
  // keeps the focus (#2670), and says why.
  const state = (control) => words($(`#${control.getAttribute("id")}-state`));
  const blocked = (control) => {
    assert.ok(!control.disabled, `${control.getAttribute("id")} is never disabled`);
    return control.getAttribute("aria-disabled") === "true";
  };
  assert.equal(auto.getAttribute("aria-checked"), "false");
  assert.equal(state(auto), "Off");
  assert.ok(!blocked(auto));
  assert.equal(queue.getAttribute("aria-checked"), "true");
  assert.equal(state(queue), "On");
  assert.ok(blocked(queue), "the merge queue does nothing while automatic merges are off");
  assert.equal(words($("#plan-merge-queue-why")),
    "Not used while automatic merges are off: you merge pull requests on GitHub. Turn on Merge pull requests automatically to change it.");
  assert.ok(queue.getAttribute("aria-describedby").split(" ").includes("plan-merge-queue-why"), "its reason is read with it");
  assert.deepEqual(await writes(() => fire(queue, "click")), [], "it changes nothing then");
  assert.equal(freeze.getAttribute("aria-checked"), "false");
  assert.equal(state(freeze), "Off");
  assert.ok(!blocked(freeze));

  // Automatic merges on: the switch says so, and the merge queue can change.
  assert.deepEqual(await writes(() => fire(auto, "click")),
    [{ method: "PUT", path: "/api/plans/merge", body: { mode: "auto" } }]);
  assert.equal(auto.getAttribute("aria-checked"), "true");
  assert.equal(state(auto), "On");
  assert.ok(!blocked(queue));
  assert.equal(words($("#plan-merge-queue-why")), "");
  assert.deepEqual(await writes(() => fire(queue, "click")),
    [{ method: "PUT", path: "/api/plans/merge-queue", body: { mode: "off" } }]);
  assert.equal(queue.getAttribute("aria-checked"), "false");
  assert.equal(state(queue), "Off");
  S.settingsRefresh();
  assert.equal(nowValue("merge"), "On, as soon as CI passes");
  assert.deepEqual(await writes(() => fire(queue, "click")),
    [{ method: "PUT", path: "/api/plans/merge-queue", body: { mode: "strict" } }]);
  assert.equal(queue.getAttribute("aria-checked"), "true");

  // Hold all merges: who held them, since when, and how many pull requests are ready and waiting.
  sandbox.state.tasks = [
    pullStep({ id: 1, plan: 3, step: "ship", pull: 1190 }),
    pullStep({ id: 2, plan: 4, step: "docs", pull: 1191 }),
    pullStep({ id: 3, plan: 4, step: "api", pull: 1192, ready: false }),
    pullStep({ id: 4, plan: 5, step: "old", pull: 1180, status: "done", finished_ms: 9 }),
  ];
  assert.deepEqual(await writes(() => fire(freeze, "click")),
    [{ method: "PUT", path: "/api/plans/merge-freeze", body: { frozen: true, from: "web_ui" } }]);
  assert.equal(freeze.getAttribute("aria-checked"), "true");
  const since = iso(Date.UTC(2026, 11, 6, 9));
  assert.equal(state(freeze), `On: held by you since ${since} · 2 ready and waiting`);
  S.settingsRefresh();
  assert.equal(nowValue("merge"), "On, one at a time · all held");
  // Another becomes ready: the count follows the tasks.
  sandbox.state.tasks[2] = pullStep({ id: 3, plan: 4, step: "api", pull: 1192 });
  sandbox.renderTasks();
  assert.equal(state(freeze), `On: held by you since ${since} · 3 ready and waiting`);

  // Turning it off asks first; Cancel keeps every merge held.
  freeze.focus();
  const cancelled = writes(() => fire(freeze, "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Release all merges?");
  assert.equal(words($("#confirm-body")),
    "The boss merges each pull request as soon as it's ready: CI passed and sign-offs approved. 3 are ready now. Pull requests held one by one stay held.");
  assert.equal(words($("#confirm-ok")), "Release all merges");
  confirmWith(false);
  assert.deepEqual(await cancelled, [], "Cancel releases nothing");
  assert.equal(freeze.getAttribute("aria-checked"), "true");
  assert.equal(document.activeElement, freeze);
  const released = writes(() => fire(freeze, "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(await released,
    [{ method: "PUT", path: "/api/plans/merge-freeze", body: { frozen: false, from: "web_ui" } }]);
  assert.equal(freeze.getAttribute("aria-checked"), "false");
  assert.equal(state(freeze), "Off");

  // With live updates paused (#2619), reading the setting draws Tasks on Resume, not now.
  answer("GET /api/plans/merge-freeze", { freeze: { by: "you", at_ms: Date.UTC(2026, 11, 6, 9) } });
  drawn = 0;
  let waits = null;
  sandbox.liveHold = (op) => { waits = op; return true; };
  await S.loadMergeFreezeSetting();
  assert.equal(drawn, 0);
  assert.deepEqual(plain(waits), { part: "tasks", count: 0 });
  delete sandbox.liveHold;
  await S.loadMergeFreezeSetting();
  assert.equal(drawn, 0, "unchanged, it draws nothing (#5173)");
  answer("GET /api/plans/merge-freeze", { freeze: null });
  await S.loadMergeFreezeSetting();
  assert.equal(drawn, 1, "live, it draws Tasks at once");

  // A refusal shows inline in the server's words; the switch stays as it was.
  answer("PUT /api/plans/merge", () => {
    throw new Error("profile 'boss' is busy");
  });
  await fire(auto, "click");
  assert.equal(words($("#plan-merge-error")), "profile 'boss' is busy");
  assert.equal(auto.getAttribute("aria-checked"), "true");
  assert.equal($("#plan-merge-error").getAttribute("role"), "alert");
  assert.deepEqual(toasts.filter((t) => t.kind === "error"), []);
}

// ---------- held ----------
async function cancelPlanCases() {
  const steps = [
    { plan: 7, id: 8, step: "build", target: "builder:app", status: "running" },
    { plan: 7, id: 9, step: "review", target: "reader", status: "running", pull_request: true,
      pull: { number: 12, url: "https://github.com/acme/app/pull/12" }, card: { pull: { state: "open" } } },
    { plan: 8, id: 10, step: "unrelated", target: "other", status: "running" },
    { plan: 7, id: 11, step: "merged", status: "done", pull: { number: 11 }, card: { pull: { state: "merged" } } },
    { plan: 7, id: 13, step: "docs", target: "writer:app", status: "waiting" },
    { plan: 7, id: 14, step: "ship", target: "shipper:app", status: "waiting", pull_request: true,
      pull: { number: 15, url: "https://github.com/acme/app/pull/15" }, card: { pull: { state: "open" } } },
  ];
  sandbox.state.tasks = steps;
  const opener = document.createElement("button");
  const open = () => sandbox.cancelTask(steps[0], opener);
  const dialog = $("#cancel-plan-dialog");
  await open();
  assert.ok(dialog.open);
  assert.match(words(dialog), /build.*builder:app/);
  assert.match(words(dialog), /review.*reader/);
  assert.match(words(dialog), /#12/);
  assert.doesNotMatch(words(dialog), /unrelated|#11\b/);
  // The waiting steps that won't run, each with its pull request (#2424).
  assert.equal(words($("#cancel-plan-waiting")),
    "These waiting steps won't run: docs on writer:app, ship on shipper:app (pull request #15).");
  assert.match(words($("#cancel-plan-pulls")), /#15 \(ship\)/);
  $("#cancel-plan-why").value = "not sure";
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.ok(!requests.some((r) => r.method === "DELETE"));
  await open();
  assert.equal($("#cancel-plan-why").value, "");
  const why = "replaced by plan 1942";
  $("#cancel-plan-why").value = why;
  const path = "/api/tasks/8";
  // It answers once its peers confirm the stop, up to 20 s: past the 15 s of a change (#2620).
  assert.equal(sandbox.requestLimit(path), 10 * 60 * 1000);
  answer(`DELETE ${path}`, () => { throw new Error("could not save the run"); });
  await fire($("#cancel-plan-form"), "submit");
  assert.ok(dialog.open);
  assert.equal($("#cancel-plan-why").value, why);
  assert.equal(words($("#cancel-plan-error")), "could not save the run");
  answer(`DELETE ${path}`, {});
  assert.deepEqual(await writes(() => fire($("#cancel-plan-form"), "submit")),
    [{ method: "DELETE", path, body: { why } }]);
  assert.ok(!dialog.open);
}

async function heldCases() {
  sandbox.renderTasks = () => sandbox.renderMergeCard();
  S.initSettings(win);
  await loadAll();
  go("#settings/github");
  const list = $("#plan-merge-holds");
  assert.ok($('[data-setting="merge"]').contains(list), "the list is on the Merging card");
  assert.equal(list.getAttribute("aria-labelledby"), "plan-merge-holds-h");
  assert.equal(words($("#plan-merge-holds-h")), "Held pull requests");

  // None held: it says how to hold one.
  sandbox.state.tasks = [pullStep({ id: 1, plan: 3, step: "ship", pull: 1190 })];
  sandbox.renderTasks();
  assert.equal(words(list), "None held. To hold one, use Hold merge on its step's card in Tasks.");

  // Each held pull request: linked, its plan and step, who held it and when, and Release….
  const at = Date.UTC(2026, 11, 6, 8, 58, 7);
  sandbox.state.tasks = [
    pullStep({ id: 1, plan: 3, step: "ship", pull: 1190, held: { by: "you", at_ms: at } }),
    pullStep({ id: 2, plan: 4, step: "docs", held: { by: "you (merge=hold)", at_ms: at + 1000 }, ready: false }),
    pullStep({ id: 3, plan: 4, step: "api", pull: 1192 }),
    pullStep({ id: 4, plan: 5, step: "old", pull: 1180, held: { by: "you", at_ms: at }, status: "done", finished_ms: 9 }),
    pullStep({ id: 5, plan: 6, step: "theirs", pull: 1170, held: { by: "you", at_ms: at }, for_peer: "alice" }),
  ];
  sandbox.renderTasks();
  const rows = () => list.querySelectorAll("li.merge-hold");
  assert.deepEqual(rows().map(words), [
    `#1190 · plan 3, step ship Held by you · ${iso(at)} Release…`,
    `Step docs's pull request · plan 4, step docs Held by you (merge=hold) · ${iso(at + 1000)} Release…`,
  ]);
  const link = rows()[0].querySelector("a");
  assert.equal(link.getAttribute("href"), "https://github.com/ada/app/pull/1190");
  assert.equal(link.getAttribute("target"), "_blank");
  assert.equal(link.getAttribute("aria-label"), "Pull request #1190 (opens a new tab)");
  assert.deepEqual(rows().map((r) => r.querySelector("button").getAttribute("aria-label")),
    ["Release the hold on #1190", "Release the hold on step docs's pull request"]);

  // Release… asks first; Cancel releases nothing.
  answer("POST /api/plans/3/steps/ship/release", { message: "Released the merge hold of step ship of plan 3" });
  const release = () => rows()[0].querySelector("button");
  release().focus();
  const cancelled = writes(() => fire(release(), "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Release the hold on #1190?");
  assert.equal(words($("#confirm-body")), "The boss merges it as soon as it's ready: CI passed and "
    + "sign-offs approved. Once it is merged it can't be held again; the step and its plan go on as they are.");
  assert.equal(words($("#confirm-ok")), "Release hold on #1190");
  assert.equal(document.activeElement, $("#confirm-cancel"), "it can't be undone, so Cancel has the focus");
  confirmWith(false);
  assert.deepEqual(await cancelled, [], "Cancel releases nothing");
  assert.equal(rows().length, 2);

  // Confirmed, it releases that one only, and focus stays on its button.
  const released = writes(() => fire(release(), "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(await released, [{ method: "POST", path: "/api/plans/3/steps/ship/release", body: undefined }]);
  assert.equal(toasts.at(-1).text, "Released the merge hold of step ship of plan 3");
  assert.equal(document.activeElement, release());
  // Once the agent's state says so, the row goes, and the other stays.
  sandbox.state.tasks[0] = pullStep({ id: 1, plan: 3, step: "ship", pull: 1190 });
  sandbox.renderTasks();
  assert.deepEqual(rows().map((r) => r.querySelector("button").getAttribute("aria-label")),
    ["Release the hold on step docs's pull request"]);

  // With every merge held, the question says it waits for that release too; a refusal shows
  // inline in the server's words.
  sandbox.state.mergeFreeze = { by: "you", at_ms: at };
  answer("POST /api/plans/4/steps/docs/release", () => {
    throw new Error("step docs's merge isn't held");
  });
  const refused = writes(() => fire(release(), "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Release the hold on step docs's pull request?");
  assert.match(words($("#confirm-body")), /All merges are held now too: it waits until you release them\. Once it is merged/);
  confirmWith(true);
  assert.deepEqual(await refused, [{ method: "POST", path: "/api/plans/4/steps/docs/release", body: undefined }]);
  assert.equal(words($("#plan-merge-holds-error")), "step docs's merge isn't held");
  assert.equal(rows().length, 1);
}

// ---------- the base branch's rules in the Merging card (#2496) ----------
async function rulesCases() {
  sandbox.renderTasks = () => sandbox.renderMergeCard();
  S.initSettings(win);
  await loadAll();
  go("#settings/github");
  const list = $("#plan-merge-rules");
  assert.ok($('[data-setting="merge"]').contains(list), "the list is on the Merging card");
  assert.equal(list.getAttribute("aria-labelledby"), "plan-merge-rules-h");
  assert.equal(words($("#plan-merge-rules-h")), "Waiting for the base branch's rules");
  assert.equal(list.getAttribute("aria-describedby"), "plan-merge-rules-hint");
  assert.match(words($("#plan-merge-rules-hint")), /The boss never bypasses the rules: to merge one anyway, bypass them on GitHub or Azure DevOps yourself\.$/);
  assert.equal($('[data-setting="merge"]').querySelectorAll("button").filter((b) => /bypass/i.test(words(b))).length, 0,
    "no bypass button: the boss never bypasses");

  // None waiting.
  sandbox.state.tasks = [pullStep({ id: 1, plan: 3, step: "ship", pull: 1190 })];
  sandbox.renderTasks();
  assert.equal(words(list), "None waiting.");

  // Each waiting step: its pull request, plan and step, the rules it doesn't meet (conversations
  // linked), the approvals and code owners still needed, GitHub's merge queue, and the method.
  const at = Date.UTC(2026, 11, 6, 8, 58, 7);
  const conversation = (path) => ({ url: `https://github.com/ada/app/pull/1190#${path}`, label: path });
  sandbox.state.tasks = [
    pullStep({ id: 1, plan: 3, step: "ship", pull: 1190, ready: false }),
    pullStep({ id: 2, plan: 4, step: "docs", pull: 1191, ready: false }),
    pullStep({ id: 3, plan: 5, step: "api", pull: 1192 }),
    pullStep({ id: 4, plan: 6, step: "azure", ready: false }),
    pullStep({ id: 5, plan: 7, step: "old", pull: 1180, status: "done", finished_ms: 9 }),
    pullStep({ id: 6, plan: 8, step: "theirs", pull: 1170, for_peer: "alice" }),
  ];
  const [ship, docs, api, azure, old, theirs] = sandbox.state.tasks;
  Object.assign(ship.progress, {
    merge_rules: [
      { text: "2 unresolved conversations", links: [conversation("README.md:1"), conversation("src/lib.rs:4")] },
      { text: "writer to resolve 1 conversation", links: [conversation("src/a.rs:9")] },
      { text: "required check `test-windows` hasn't started: `.github/workflows/windows.yml` runs it when the pull request has the `windows` label (add it to the folder's `pr_labels:`)" },
      { text: "needs signed commits" },
    ],
    merge_method: "squash",
  });
  docs.progress.approvals = {
    required: 2, approved: ["carol"], decision: "REVIEW_REQUIRED", ready: false,
    paths: [{ pattern: "src/", owners: ["alice", "acme/web"] }],
  };
  Object.assign(api.progress, {
    merge_queue: "in GitHub's merge queue", merge_queue_since_ms: at, merge_method: "GitHub's merge queue",
    approvals: { required: 1, approved: ["carol"], ready: true },
  });
  azure.progress.merge_rules = [{ text: "build validation `CI` is still running" }];
  azure.progress.merge_method = "semi-linear merge";
  for (const t of [old, theirs]) t.progress.merge_rules = [{ text: "needs signed commits" }];
  sandbox.renderTasks();
  const rows = () => list.querySelectorAll("li.merge-hold");
  assert.deepEqual(rows().map(words), [
    "#1190 · plan 3, step ship Merge rules: 2 unresolved conversations ( README.md:1 , src/lib.rs:4 ) · " +
      "writer to resolve 1 conversation ( src/a.rs:9 ) · required check `test-windows` hasn't started: " +
      "`.github/workflows/windows.yml` runs it when the pull request has the `windows` label (add it to " +
      "the folder's `pr_labels:`) · needs signed commits Merge method: squash",
    "#1191 · plan 4, step docs Approvals: 1 of 2 · src/: needs @alice or @acme/web",
    `#1192 · plan 5, step api in GitHub's merge queue since ${iso(at)} Merge method: GitHub's merge queue`,
    "Task #4's pull request · plan 6, step azure Merge rules: build validation `CI` is still running Merge method: semi-linear merge",
  ]);
  const links = rows()[0].querySelectorAll(".merge-rules a");
  assert.deepEqual(links.map((a) => a.getAttribute("href")), [
    "https://github.com/ada/app/pull/1190#README.md:1",
    "https://github.com/ada/app/pull/1190#src/lib.rs:4",
    "https://github.com/ada/app/pull/1190#src/a.rs:9",
  ]);
  assert.equal(links[0].getAttribute("target"), "_blank");
  assert.equal(links[0].getAttribute("aria-label"), "README.md:1 on github.com (opens a new tab)");

  // An Azure Repos conversation's link names its host, not GitHub.
  azure.progress.merge_rules = [{ text: "1 unresolved conversation", links: [
    { url: "https://dev.azure.com/acme/app/_git/app/pullrequest/7?discussionId=3", label: "README.md:1" }] }];
  sandbox.renderTasks();
  assert.equal(rows()[3].querySelector(".merge-rules a").getAttribute("aria-label"),
    "README.md:1 on dev.azure.com (opens a new tab)");

  // Once its rules are met, its row goes.
  ship.progress.merge_rules = [];
  docs.progress.approvals.ready = true;
  sandbox.renderTasks();
  assert.deepEqual(rows().map((r) => words(r.querySelector("p"))), ["#1192 · plan 5, step api", "Task #4's pull request · plan 6, step azure"]);
}

// ---------- delegated knowledge approvals ----------
async function knowledgeCases() {
  S.initSettings(win);
  await loadAll();
  go("#settings/agent");
  // Beside Delegated sign-offs, in This agent: off by default, and it says what it never covers.
  const box = $('[data-setting="delegate-knowledge"]');
  assert.ok($("#settings-agent").contains(box));
  assert.equal(box.previousElementSibling, $('[data-setting="delegate"]'), "beside delegated sign-offs");
  assert.equal(words($("#setting-delegate-knowledge-h")), "Delegated knowledge approvals");
  const button = $("#plan-delegate-knowledge");
  const hint = words($("#plan-delegate-knowledge-hint"));
  assert.ok(hint.startsWith("Off by default."), hint);
  assert.ok(hint.includes("only a topic that holds no Microsoft 365 content and isn't marked personal"), hint);
  assert.ok(hint.includes("It never covers a topic from Microsoft 365, with labels or without, a topic marked personal or a skill: those always wait for you."), hint);
  assert.ok(hint.endsWith("The peer a topic would go to can never approve it."), hint);
  assert.equal(button.getAttribute("aria-describedby"), "plan-delegate-knowledge-hint");
  assert.equal($("#plan-delegate-knowledge-error").getAttribute("role"), "alert");
  assert.equal(nowValue("delegate-knowledge"), "Off");
  assert.equal(button.textContent, "Turn on delegated knowledge approvals");
  assert.deepEqual(plain(S.settingsFind("knowledge approvals")), ["delegate-knowledge"]);

  // It turns on and off through its own API, saying so while it saves; a refusal shows inline.
  answer("PUT /api/plans/delegate-knowledge", (body) => body);
  const on = writes(() => fire(button, "click"));
  assert.ok(busy(button) && button.textContent === "Saving…", "it says so while it saves");
  assert.deepEqual(await on, [{ method: "PUT", path: "/api/plans/delegate-knowledge", body: { enabled: true } }]);
  assert.equal(button.textContent, "Turn off delegated knowledge approvals");
  S.settingsRefresh();
  assert.equal(nowValue("delegate-knowledge"), "On");
  assert.equal(nowValue("delegate"), "Off", "delegated sign-offs stay as they were");
  answer("PUT /api/plans/delegate-knowledge", () => {
    throw new Error("profile.json can't be written");
  });
  await fire(button, "click");
  assert.equal(words($("#plan-delegate-knowledge-error")), "profile.json can't be written");
  assert.equal(button.textContent, "Turn off delegated knowledge approvals", "still on");
  answer("PUT /api/plans/delegate-knowledge", (body) => body);
  assert.deepEqual(await writes(() => fire(button, "click")),
    [{ method: "PUT", path: "/api/plans/delegate-knowledge", body: { enabled: false } }]);
  assert.equal(words($("#plan-delegate-knowledge-error")), "");
  S.settingsRefresh();
  assert.equal(nowValue("delegate-knowledge"), "Off");
}

// ---------- your name ----------
async function nameCases() {
  S.initSettings(win);
  await loadAll();
  go("#settings/agent");
  const box = $('[data-setting="your-name"]');
  assert.ok($("#settings-agent").contains(box));
  assert.equal(box.previousElementSibling, $('[data-setting="identity"]'), "after Name and identity");
  assert.equal(words($("#setting-your-name-h")), "Your name");
  const input = $("#owner-name");
  const save = $("#owner-name-save");
  const cancel = $("#owner-name-cancel");
  const error = $("#owner-name-error");
  const hint = () => words($("#owner-name-hint"));
  assert.equal(words(document.querySelector('label[for="owner-name"]')), "Your name");
  assert.deepEqual(input.getAttribute("aria-describedby").split(/\s+/), ["owner-name-hint", "owner-name-error"]);
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(words($("#setting-your-name-what")).includes("It doesn't rename the profile."));

  // Empty, it shows the name the stand-in falls back to, and where that comes from.
  assert.equal(input.value, "");
  assert.ok(!input.disabled);
  assert.equal(input.getAttribute("placeholder"), "Ada Lovelace");
  assert.equal(hint(), "Empty: the stand-in calls you Ada Lovelace, your Work IQ display name. Clearing it goes back to that name. It doesn't rename the profile boss.");
  assert.equal(nowValue("your-name"), "Ada Lovelace (your Work IQ display name)");
  assert.ok(save.disabled && cancel.disabled, "nothing to save yet");
  assert.deepEqual(plain(S.settingsFind("your name")), ["your-name"]);

  // Typed, it saves through its own API, saying so while it saves; the stand-in's card then
  // shows its label with the name.
  input.value = " Belton Albert ";
  await fire(input, "input");
  assert.ok(!save.disabled && !cancel.disabled);
  const saving = writes(() => fire($("#owner-name-form"), "submit"));
  assert.ok(save.disabled && save.textContent === "Saving…" && input.disabled, "it says so while it saves");
  assert.deepEqual(await saving, [{ method: "PUT", path: "/api/profile/name", body: { name: " Belton Albert " } }]);
  assert.equal(save.textContent, "Save name");
  assert.equal(input.value, "Belton Albert");
  assert.ok(save.disabled && cancel.disabled && !input.disabled);
  assert.equal(toasts.at(-1).text, "Your name is saved: Belton Albert");
  assert.ok(words($("#standin")).includes("Label Belton Albert's stand-in (AI)"), words($("#standin")));
  S.settingsRefresh();
  assert.equal(nowValue("your-name"), "Belton Albert");

  // A refusal shows inline in the agent's words, keeping what was typed; Cancel puts the name
  // back.
  answer("PUT /api/profile/name", () => {
    throw new Error("your name has at most 100 characters, not 101");
  });
  input.value = "B".repeat(101);
  await fire(input, "input");
  await fire($("#owner-name-form"), "submit");
  assert.equal(words(error), "your name has at most 100 characters, not 101");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(input.value, "B".repeat(101));
  assert.equal(document.activeElement, input);
  assert.ok(!save.disabled, "it can be tried again");
  await fire(cancel, "click");
  assert.equal(input.value, "Belton Albert");
  assert.equal(words(error), "");
  assert.equal(input.getAttribute("aria-invalid"), null);
  assert.ok(save.disabled && cancel.disabled);

  // Cleared, it goes back to the name it falls back to.
  answer("PUT /api/profile/name", (body) => setName(body.name));
  input.value = "";
  await fire(input, "input");
  assert.deepEqual(await writes(() => fire($("#owner-name-form"), "submit")),
    [{ method: "PUT", path: "/api/profile/name", body: { name: "" } }]);
  assert.equal(input.value, "");
  assert.equal(input.getAttribute("placeholder"), "Ada Lovelace");
  assert.equal(toasts.at(-1).text, "Your name is cleared: the stand-in calls you Ada Lovelace");
  S.settingsRefresh();
  assert.equal(nowValue("your-name"), "Ada Lovelace (your Work IQ display name)");

  // The stand-in's General tab shows the same name and changes it, and this field follows.
  await fire($("#standin-open"), "click");
  assert.ok($("#standin-dialog").open);
  assert.equal($("#standin-owner-name").value, "");
  assert.equal($("#standin-owner-name").getAttribute("placeholder"), "Ada Lovelace");
  $("#standin-owner-name").value = "Belton A.";
  assert.deepEqual(await writes(() => fire($("#standin-general-form"), "submit")),
    [{ method: "PUT", path: "/api/standin", body: { name: "Belton A." } }]);
  $("#standin-dialog").close();
  assert.equal(input.value, "Belton A.");
  S.settingsRefresh();
  assert.equal(nowValue("your-name"), "Belton A.");
}

// ---------- Fix main first ----------
async function fixMainCases() {
  S.initSettings(win);
  await loadAll();
  go("#settings/github");
  // In GitHub and the tracker, after Cancel CI on conflicts: on by default for a boss, off for a
  // worker, with the rule Fix main first applies (#2435), and it says what it does, that a
  // revert asks first, and how to change the revert's limit.
  const box = $('[data-setting="fix-main-first"]');
  assert.ok($("#settings-github").contains(box));
  assert.equal(box.previousElementSibling, $('[data-setting="cancel-ci"]'), "after Cancel CI on conflicts");
  assert.equal(words($("#setting-fix-main-first-h")), "Fix main first");
  const button = $("#plan-fix-main-first");
  const hint = words($("#plan-fix-main-first-hint"));
  assert.ok(hint.startsWith("On by default for a boss, off for a worker. The agent counts as a boss when it has squads, when it has peers on its allowlist and none of them can delegate to it, or when it has plan runs of its own; runs that Fix main first started don't count."), hint);
  assert.ok(!hint.includes("workers or plan runs of its own"), hint);
  assert.ok(hint.includes("you can still choose Merge anyway on a held pull request's card"), hint);
  assert.ok(hint.includes("it asks you before reverting the pull request that broke main"), hint);
  assert.ok(hint.includes("proofkin plans fix-main-first on --revert-after MINUTES --profile"), hint);
  assert.equal(button.getAttribute("aria-describedby"), "plan-fix-main-first-hint");
  assert.equal($("#plan-fix-main-first-error").getAttribute("role"), "alert");
  assert.equal(nowValue("fix-main-first"), "On");
  assert.equal(button.textContent, "Turn off Fix main first");
  assert.deepEqual(plain(S.settingsFind("p0 merge anyway")), ["fix-main-first"]);

  // It turns off and on through its own API, saying so while it saves; a refusal shows inline.
  const off = writes(() => fire(button, "click"));
  assert.ok(busy(button) && button.textContent === "Saving…", "it says so while it saves");
  assert.deepEqual(await off, [{ method: "PUT", path: "/api/plans/fix-main-first", body: { enabled: false } }]);
  assert.equal(button.textContent, "Turn on Fix main first");
  S.settingsRefresh();
  assert.equal(nowValue("fix-main-first"), "Off");
  answer("PUT /api/plans/fix-main-first", () => {
    throw new Error("profile.json can't be written");
  });
  await fire(button, "click");
  assert.equal(words($("#plan-fix-main-first-error")), "profile.json can't be written");
  assert.equal(button.textContent, "Turn on Fix main first", "still off");
  answer("PUT /api/plans/fix-main-first", (body) => ({ revert_after_mins: 120, ...body }));
  assert.deepEqual(await writes(() => fire(button, "click")),
    [{ method: "PUT", path: "/api/plans/fix-main-first", body: { enabled: true } }]);
  assert.equal(words($("#plan-fix-main-first-error")), "");
  S.settingsRefresh();
  assert.equal(nowValue("fix-main-first"), "On");
}

// ---------- lessons pull requests ----------
async function lessonsCases() {
  S.initSettings(win);
  await loadAll();
  go("#settings/github");
  const list = $("#lessons-pulls");
  assert.ok($('[data-setting="merge"]').contains(list), "the list is on the Merging card");
  assert.equal(list.getAttribute("aria-labelledby"), "lessons-pulls-h");
  assert.equal(words($("#lessons-pulls-h")), "Lessons pull requests");
  assert.match($("#lessons-pulls-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.equal($("#lessons-pulls-error").getAttribute("role"), "alert");
  // The page loads them with the card's settings, once a page of them shows (#3182), and again
  // when the agent says they changed.
  assert.ok(app.includes('"merge-freeze": loadMergeFreezeSetting, lessons: loadLessonsPulls,'), "app.js loads them");
  assert.ok(app.includes('msg.type === "lessons") settingRead("lessons", loadLessonsPulls);'), "and again when they change");

  // None open.
  answer("GET /api/lessons/pulls", { pulls: [] });
  await S.loadLessonsPulls();
  assert.equal(words(list), "None open.");

  // Each: linked, its repository, who merges it and why it waits; Approve merge… only where the
  // boss asks for it.
  const open = (number, repository, more) => ({
    number, url: `https://github.com/${repository}/pull/${number}`, branch: `proofkin/lessons-${number}`,
    file: ".proofkin/skills/dev.md", at_unix: 1000, asking: false, ...more,
  });
  let pulls = [
    { name: "app", repository: "ada/app", merge: "ask", pull_request: open(40, "ada/app", { asking: true, asked: "a1".repeat(20), waiting: "ready: waiting for your approval" }) },
    { name: "site", repository: "ada/site", merge: "auto", pull_request: open(7, "ada/site", { held: "you" }) },
    { name: "docs", repository: "ada/docs", merge: "off", pull_request: open(3, "ada/docs", { waiting: "left to you: the boss doesn't merge this repository's lessons pull requests (merge off)" }) },
  ];
  answer("GET /api/lessons/pulls", () => ({ pulls }));
  await S.loadLessonsPulls();
  const rows = () => list.querySelectorAll("li.merge-hold");
  assert.deepEqual(rows().map(words), [
    "#40 · ada/app Merged by the boss, once you approve · at commit a1a1a1a1a1a1 ready: waiting for your approval Approve merge… Hold Check now",
    "#7 · ada/site Merged by the boss, after an hour ready held by you Release… Check now",
    "#3 · ada/docs Merged by you, on GitHub left to you: the boss doesn't merge this repository's lessons pull requests (merge off) Check now",
  ]);
  const link = rows()[0].querySelector("a");
  assert.equal(link.getAttribute("href"), "https://github.com/ada/app/pull/40");
  assert.equal(link.getAttribute("aria-label"), "Lessons pull request #40 of ada/app (opens a new tab)");
  const approve = () => list.querySelector('[data-approve-lessons="app"]');
  assert.equal(approve().getAttribute("aria-label"), "Approve merge of #40 of ada/app");

  // A newly opened pull shows the reason on its own line, with the local time of the next look
  // only when supplied. Check now uses the repository, not its folder name.
  const saved = pulls;
  const waiting = "waiting for GitHub checks to finish";
  pulls = [{ ...saved[0], pull_request: open(40, "ada/app", { waiting, next_look: "2026-12-20T14:05:00-05:00" }) }, saved[1]];
  await S.loadLessonsPulls();
  const check = () => list.querySelector('[data-check-lessons="app"]');
  const line = () => rows()[0].querySelector(".lessons-wait");
  assert.equal(words(line()), `${waiting} · Looks again 2026-12-20T19:05:00.000Z`);
  assert.doesNotMatch(words(rows()[1]), /Looks again/);
  assert.equal(approve(), null);
  assert.equal(check().getAttribute("aria-label"), "Check now lessons pull request #40 of ada/app");
  const checkPath = "/api/lessons/pulls/check";
  answer(`POST ${checkPath}`, () => { throw new Error("GitHub is unavailable"); });
  check().focus();
  await fire(check(), "click");
  const error = rows()[0].querySelector(".form-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(words(error), "GitHub is unavailable");
  assert.equal(rows()[1].querySelector(".form-error"), null);
  assert.equal(words($("#lessons-pulls-error")), "");
  assert.equal(document.activeElement, check());
  assert.equal(words(check()), "Check now");

  // While the retry waits, even a live redraw keeps the focus and blocks a second click.
  let finish;
  const checkingGate = new Promise((resolve) => { finish = resolve; });
  sandbox.api = async (p, options) => {
    if (p === checkPath) await checkingGate;
    return api(p, options);
  };
  answer(`POST ${checkPath}`, { started: true });
  const checking = writes(() => fire(check(), "click"));
  await S.loadLessonsPulls();
  assert.equal(words(check()), "Checking…");
  assert.equal(check().getAttribute("aria-disabled"), "true");
  assert.ok(!check().disabled);
  assert.equal(document.activeElement, check());
  assert.ok(!list.querySelector('[data-check-lessons="site"]').hasAttribute("aria-disabled"));
  const repeat = fire(check(), "click");
  finish();
  assert.deepEqual(await checking, [{ method: "POST", path: checkPath, body: { repo: "ada/app" } }]);
  await repeat;
  assert.equal(toasts.at(-1).text, "Checking lessons pull request #40 of ada/app");
  assert.equal(approve(), null, "202 does not mean the check is finished");

  // A slow GET from joining the current check must not hide the later live approval ask.
  answer(`POST ${checkPath}`, { started: false });
  let reply;
  const stale = new Promise((resolve) => { reply = resolve; });
  sandbox.api = (p, options) => p === "/api/lessons/pulls" ? stale : api(p, options);
  const pending = pulls;
  const joined = fire(check(), "click");
  await tick();
  assert.equal(toasts.at(-1).text, "Already checking lessons pull request #40 of ada/app");
  sandbox.api = api;
  pulls = saved;
  await S.loadLessonsPulls();
  reply({ pulls: pending });
  await joined;
  assert.equal(words(line()), "ready: waiting for your approval");
  assert.ok(approve(), "the refreshed row now asks for approval");
  assert.equal(rows()[0].querySelector(".form-error"), null);
  assert.equal(words(check()), "Check now");
  assert.ok(!check().hasAttribute("aria-disabled"));
  assert.equal(document.activeElement, check());
  pulls = saved.slice(1);
  await fire(check(), "click");
  assert.equal(check(), null);
  assert.equal(document.activeElement, $("#lessons-pulls-h"), "the checked pull is no longer open");

  // A repair (#2816) shows under its row: its worker, round and what the worker last said, the
  // head the boss verified (whole in its tooltip), and its retries and next round.
  const head = "b2".repeat(20);
  const at = Date.UTC(2026, 11, 15, 9, 30) / 1000;
  const repaired = (i, repair, more = {}) => [{ ...saved[i], pull_request: { ...saved[i].pull_request, ...more, repair: { worker: "bob", worker_id: "e1", task: 9, head, round: 1, tries: 0, retry_unix: 0, at_unix: at, ...repair } } }];
  const repairOf = (name) => ["", "-head", "-approval"].map((part) => list.querySelector(`[data-lessons-repair${part}="${name}"]`));
  answer("GET /api/lessons/pulls", () => ({ pulls, repair: { rounds: 5, tries: 2 } }));
  pulls = repaired(1, { round: 2, state: "running", progress: "fixing the failing check" });
  await S.loadLessonsPulls();
  let [status, verified, approval] = repairOf("site");
  assert.equal(words(status), "Repair round 2 of 5: bob repairing it: fixing the failing check");
  assert.equal(status.getAttribute("title"), `Since ${new Date(at * 1000).toISOString()}`);
  assert.doesNotMatch(status.className, /warn-text/);
  assert.equal(words(verified), "Verified head b2b2b2b2b2b2");
  assert.equal(verified.querySelector(".mono").getAttribute("title"), head);
  assert.equal(approval, null, "the boss merges it itself (auto): no approval");
  pulls = repaired(1, { state: "assigned" });
  await S.loadLessonsPulls();
  assert.equal(words(repairOf("site")[0]), `Repair round 1 of 5: sent to bob, since ${new Date(at * 1000).toISOString()}`);

  // After the boss restarted (#2848): its worker keeps the round running while the boss waits
  // for it to connect, then the boss rejoins it there.
  const away = at + 60;
  pulls = repaired(1, { state: "running", progress: "fixing the failing check", away_unix: away });
  await S.loadLessonsPulls();
  assert.equal(words(repairOf("site")[0]), `Repair round 1 of 5: bob repairing it: fixing the failing check · bob keeps it running, waiting for the boss to come back (since ${new Date(away * 1000).toISOString()})`);
  pulls = repaired(1, { state: "running", progress: "fixing the failing check", rejoined_unix: away + 60 });
  await S.loadLessonsPulls();
  assert.equal(words(repairOf("site")[0]), `Repair round 1 of 5: bob repairing it: fixing the failing check · rejoined after the boss restarted, ${new Date((away + 60) * 1000).toISOString()}`);
  pulls = repaired(1, { state: "waiting", progress: "fixed it", rejoined_unix: away + 60 });
  await S.loadLessonsPulls();
  assert.equal(words(repairOf("site")[0]), "Repair round 1 of 5 by bob ended: fixed it", "an ended round says no restart");

  // A round that left the head as it was waits before the next, which its row says; under ask
  // the repaired head still needs its owner's approval.
  const retry = Math.ceil(Date.now() / 1000) + 1800;
  pulls = repaired(0, { round: 2, tries: 1, state: "waiting", progress: "it failed: the build broke", retry_unix: retry }, { asking: false, asked: undefined, waiting: "failed GitHub checks need to be fixed" });
  await S.loadLessonsPulls();
  [status, verified, approval] = repairOf("app");
  assert.equal(words(status), "Repair round 2 of 5 by bob ended: it failed: the build broke");
  assert.equal(words(verified), `Verified head b2b2b2b2b2b2 · 1 of 2 rounds in a row left it as it was · next round not before ${new Date(retry * 1000).toISOString()}`);
  assert.equal(words(approval), "Its merge still needs your approval: the boss asks once the repaired head is ready, and merges only that head");
  assert.equal(list.querySelector('[data-approve-lessons="app"]'), null, "nothing to approve yet");

  // Repaired and ready, it asks for the approval of that head, and Approve merge… shows.
  pulls = repaired(0, { round: 2, state: "waiting", progress: "fixed the skill link" }, { asking: true, asked: "c3".repeat(20) });
  await S.loadLessonsPulls();
  [status, verified, approval] = repairOf("app");
  assert.equal(words(verified), "Verified head b2b2b2b2b2b2");
  assert.equal(words(approval), "Repaired: its merge waits for your approval at commit c3c3c3c3c3c3");
  assert.equal(approval.querySelector(".mono").getAttribute("title"), "c3".repeat(20));
  assert.equal(words(list.querySelector('[data-approve-lessons="app"]')), "Approve merge…");

  // Stopped, it is a warning, in words, with why and what to do.
  pulls = repaired(0, { round: 5, tries: 1, state: "blocked", progress: "it failed", blocker: "the boss stopped repairing it after 5 rounds (failed GitHub checks need to be fixed): fix it yourself" });
  await S.loadLessonsPulls();
  [status, verified, approval] = repairOf("app");
  assert.equal(words(status), "Warning: left to you after repair round 5 of 5 by bob: the boss stopped repairing it after 5 rounds (failed GitHub checks need to be fixed): fix it yourself");
  assert.equal(words(status.querySelector("strong")), "Warning:");
  assert.match(status.className, /\bwarn-text\b/);
  assert.equal(words(verified), "Verified head b2b2b2b2b2b2 · 1 of 2 rounds in a row left it as it was");
  assert.equal(approval, null, "left to its owner: no approval to say");

  // A round that acted on nothing used up no round (#3188): its row doesn't name one.
  const blocker = "bob's round acted on nothing and changed nothing, so it used up none of the repair's rounds (0 of 5 used); it waits for you: waiting for 1 unresolved conversation; another round would act on nothing: it has no open review thread, failed check or conflict left that its rounds act on";
  pulls = repaired(0, { round: 0, state: "blocked", idle: true, blocker });
  await S.loadLessonsPulls();
  [status] = repairOf("app");
  assert.equal(words(status), `Warning: left to you by bob: ${blocker}`);
  assert.doesNotMatch(words(status), /you can ask for another round/);
  // One that ended ready names none either.
  pulls = repaired(0, { round: 0, state: "ended", idle: true, progress: "its head is ready to merge" });
  await S.loadLessonsPulls();
  [status] = repairOf("app");
  assert.equal(words(status), "bob's round ended: its head is ready to merge");
  pulls = saved;
  await S.loadLessonsPulls();
  assert.equal(list.querySelector("[data-lessons-repair]"), null, "none without an assignment");
  assert.equal(list.querySelector("[data-lessons-repair-head]"), null);

  // Approve merge… asks first; Cancel approves nothing.
  approve().focus();
  const cancelled = writes(() => fire(approve(), "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Approve the merge of lessons pull request #40 of ada/app?");
  assert.match(words($("#confirm-body")), /^The boss merges it at commit a1a1a1a1a1a1 if it is still ready there/);
  assert.equal(words($("#confirm-ok")), "Approve merge");
  confirmWith(false);
  assert.deepEqual(await cancelled, [], "Cancel approves nothing");

  // Confirmed, it approves that one, saying "Approving…" meanwhile, with an idempotency key so
  // that a retry can't approve twice (#2670); then the list shows it approved, without the button.
  let release;
  let sent;
  const gate = new Promise((resolve) => { release = resolve; });
  sandbox.api = async (p, options) => {
    sent = options?.headers?.["Idempotency-Key"];
    await gate;
    return api(p, options);
  };
  answer("POST /api/repos/app/lessons/approve", {});
  const approving = writes(() => fire(approve(), "click"));
  await tick();
  confirmWith(true);
  await tick();
  assert.equal(words(approve()), "Approving…");
  // Busy, it is aria-disabled, never disabled (#2670).
  assert.equal(approve().getAttribute("aria-disabled"), "true");
  assert.ok(!approve().disabled);
  assert.match(sent, /^[0-9a-f]{32}$/);
  assert.equal(approve().getAttribute("aria-label"), "Approving the merge of #40 of ada/app");
  pulls = [{ ...pulls[0], pull_request: { ...pulls[0].pull_request, asking: false } }, ...pulls.slice(1)];
  sandbox.api = api;
  release();
  assert.deepEqual(await approving, [{ method: "POST", path: "/api/repos/app/lessons/approve", body: { head: "a1".repeat(20) } }]);
  assert.equal(toasts.at(-1).text, "Approved: the boss merges lessons pull request #40 of ada/app once it is still ready");
  assert.equal(approve(), null);
  assert.equal(document.activeElement, $("#lessons-pulls-h"));

  // A refusal shows under the list in the agent's words.
  pulls = [{ ...pulls[0], pull_request: { ...pulls[0].pull_request, asking: true } }];
  await S.loadLessonsPulls();
  answer("POST /api/repos/app/lessons/approve", () => {
    throw new Error("no lessons pull request of ada/app asks for its merge to be approved");
  });
  const refused = writes(() => fire(approve(), "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(await refused, [{ method: "POST", path: "/api/repos/app/lessons/approve", body: { head: "a1".repeat(20) } }]);
  assert.equal(words($("#lessons-pulls-error")), "no lessons pull request of ada/app asks for its merge to be approved");

  // An adopted compaction asks for approval of its checked head just like a recorded one.
  const decline = () => list.querySelector('[data-decline-lessons="app"]');
  pulls = [{ ...saved[0], pull_request: open(41, "ada/app", {
    compaction: true, asking: true, asked: head, waiting: "Compaction: ready: waiting for your approval",
  }) }];
  await S.loadLessonsPulls();
  assert.match(words(rows()[0]), /at commit b2b2b2b2b2b2 .*Approve merge… Hold Check now$/);
  assert.equal(decline(), null);
  answer("POST /api/repos/app/lessons/approve", {});
  const adopted = writes(() => fire(approve(), "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(await adopted, [{ method: "POST", path: "/api/repos/app/lessons/approve", body: { head } }]);

  // A foreign compaction can be closed, not approved or held. Confirm the exact pull shown.
  const foreign = "A compaction from another boss, or one this boss lost track of: review it on GitHub, or decline it here";
  pulls = [{ ...saved[0], pull_request: open(42, "ada/app", { compaction: true, can_decline: true, waiting: foreign }) }];
  await S.loadLessonsPulls();
  assert.equal(words(line()), foreign);
  assert.ok(words(rows()[0]).startsWith(`#42 · ada/app ${foreign}`));
  assert.equal(approve(), null);
  assert.equal(list.querySelector("[data-hold-lessons]"), null);
  assert.equal(words(decline()), "Decline…");
  assert.equal(words(check()), "Check now");
  decline().focus();
  const cancelDecline = writes(() => fire(decline(), "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Decline lessons compaction #42 of ada/app?");
  assert.match(words($("#confirm-body")), /closes it on GitHub without merging/);
  assert.equal(document.activeElement, $("#confirm-cancel"));
  const holding = `${foreign}. New lessons wait until it is merged, closed or declined`;
  pulls[0].pull_request.waiting = holding;
  await S.loadLessonsPulls();
  confirmWith(false);
  assert.deepEqual(await cancelDecline, []);
  assert.equal(words(line()), holding);
  assert.equal(document.activeElement, decline(), "Cancel finds Decline on the updated row");

  // A slow refusal must not take focus back after the owner tabs away.
  let finishDecline;
  const declineGate = new Promise((resolve) => { finishDecline = resolve; });
  sandbox.api = async (p, options) => {
    if (p === "/api/repos/app/lessons/decline") await declineGate;
    return api(p, options);
  };
  answer("POST /api/repos/app/lessons/decline", () => { throw new Error("GitHub is unavailable"); });
  const failed = fire(decline(), "click");
  await tick();
  confirmWith(true);
  await tick();
  assert.equal(words(decline()), "Declining…");
  assert.ok(busy(decline()) && busy(check()));
  assert.equal(document.activeElement, decline());
  check().focus();
  finishDecline();
  await failed;
  sandbox.api = api;
  assert.equal(words($("#lessons-pulls-error")), "GitHub is unavailable");
  assert.equal(document.activeElement, check());

  answer("POST /api/repos/app/lessons/decline", () => {
    pulls = [];
    return { notice: "Lessons compaction #42 no longer merges into main: left on GitHub" };
  });
  decline().focus();
  const declining = writes(() => fire(decline(), "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(await declining, [{ method: "POST", path: "/api/repos/app/lessons/decline",
    body: { url: "https://github.com/ada/app/pull/42" } }]);
  assert.equal(toasts.at(-1).text, "Lessons compaction #42 no longer merges into main: left on GitHub");
  assert.equal(words(list), "None open.");
  assert.equal(document.activeElement, $("#lessons-pulls-h"));

  // Hold holds it at once; Release… asks first, saying how it then merges.
  pulls = [{ name: "site", repository: "ada/site", merge: "auto", pull_request: open(7, "ada/site") }];
  await S.loadLessonsPulls();
  const hold = () => list.querySelector('[data-hold-lessons="site"]');
  assert.equal(hold().getAttribute("aria-label"), "Hold #7 of ada/site");
  answer("PUT /api/repos/site/lessons/hold", (body) => {
    pulls = [{ ...pulls[0], pull_request: { ...pulls[0].pull_request, held: body.held ? "you" : undefined } }];
    return {};
  });
  hold().focus();
  assert.deepEqual(await writes(() => fire(hold(), "click")),
    [{ method: "PUT", path: "/api/repos/site/lessons/hold", body: { held: true } }]);
  assert.equal(toasts.at(-1).text, "Held lessons pull request #7 of ada/site: the boss doesn't merge it until you release it");
  assert.equal(words(hold()), "Release…");
  assert.equal(hold().getAttribute("aria-label"), "Release #7 of ada/site");
  assert.equal(document.activeElement, hold(), "focus stays on its button");
  const kept = writes(() => fire(hold(), "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Release lessons pull request #7 of ada/site?");
  assert.equal(words($("#confirm-body")), "The boss merges it once it's ready, as its repository's merge setting says: the boss, after an hour ready.");
  confirmWith(false);
  assert.deepEqual(await kept, [], "Cancel releases nothing");
  const released = writes(() => fire(hold(), "click"));
  await tick();
  confirmWith(true);
}

// ---------- lessons pull requests' repairs ----------
async function lessonsRepairCases() {
  S.initSettings(win);
  await loadAll();
  sandbox.initLessonsRepair();
  go("#settings/github");
  const list = $("#lessons-pulls");
  const picker = $("#lessons-repair-dialog");
  const confirm = $("#lessons-repair-confirm-dialog");
  // The page sets the dialogs up as it starts.
  assert.match(app, /onDialogReady\("#repo-lessons-dialog", initRepoLessons\);\s+initLessonsRepair\(\);/, "app.js sets the dialogs up");

  const workers = [
    { name: "laptop", id: "l1", folder: "app", eligible: true, said: "may repair it, sharing app" },
    { name: "devbox", id: "d1", folder: "app", eligible: true, said: "may repair it, sharing app" },
    { name: "alice", id: "a1", folder: "app", eligible: false, misses: "not_yours", confirm: true, said: "shares app but isn't yours: mark it yours in Settings › Peers and allowlist" },
    { name: "old", id: "o1", folder: "app", eligible: false, misses: "older", confirm: false, said: "runs a release older than 0.9.0" },
  ];
  const base = {
    number: 31, url: "https://github.com/ada/app/pull/31", branch: "proofkin/lessons-31", file: ".proofkin/skills/dev.md",
    at_unix: 1000, asking: false, repair_needed: true,
    waiting: "failed GitHub checks need to be fixed: the boss repairs it only when you ask (repairs: ask): Address now on its row runs a round",
  };
  const at = Date.UTC(2026, 11, 15, 9, 30) / 1000;
  const repair = (more) => ({ worker: "laptop", worker_id: "l1", task: 9, head: "b2".repeat(20), round: 1, tries: 0, retry_unix: 0, at_unix: at, ...more });
  let pull = base;
  answer("GET /api/lessons/pulls", () => ({
    pulls: [{ name: "app", repository: "ada/app", merge: "ask", repairs: "ask", pull_request: pull, workers }],
    repair: { rounds: 5, tries: 2 },
  }));
  await S.loadLessonsPulls();
  const address = () => list.querySelector('[data-repair-lessons="app"]');
  assert.equal(words(address()), "Address now…");
  // Its name holds what it shows (axe's label-content-name-mismatch).
  assert.equal(address().getAttribute("aria-label"), "Address now… lessons pull request #31 of ada/app");

  // Only while the boss found it needs a repair, nothing holds it, no round is sent or running,
  // and the boss hasn't stopped after its most rounds.
  const offered = async (more, repaired) => {
    pull = { ...base, ...more, repair: repaired };
    await S.loadLessonsPulls();
    return Boolean(address());
  };
  assert.equal(await offered({ repair_needed: false }), false, "it needs no repair");
  assert.equal(await offered({ held: "you" }), false, "held");
  for (const state of ["assigned", "running"]) assert.equal(await offered({}, repair({ state })), false, state);
  assert.equal(await offered({}, repair({ state: "blocked", round: 5, blocker: "the boss stopped repairing it after 5 rounds" })), false, "after its most rounds");
  assert.equal(await offered({}, repair({ state: "blocked", round: 2, tries: 2, blocker: "2 repair rounds in a row left its head as it was" })), true, "stopped after its tries");
  for (const state of ["ended", "waiting"]) assert.equal(await offered({}, repair({ state })), true, state);
  // Its last round ended or counted: none other may start, whatever state it is in.
  for (const state of ["ended", "waiting"]) assert.equal(await offered({}, repair({ state, round: 5 })), false, `${state} after its most rounds`);
  pull = base;
  await S.loadLessonsPulls();

  // It opens the picker: why it waits, the workers that may repair it first, the first picked,
  // then the peer that isn't yours, which you confirm, and one that misses more, disabled.
  address().focus();
  await fire(address(), "click");
  assert.ok(picker.open, "the picker opens");
  const submit = $("#lessons-repair-submit");
  assert.equal(words($("#lessons-repair-h")), "Address lessons pull request #31 of ada/app now");
  assert.equal(words($("#lessons-repair-why")), `It waits: ${base.waiting}`);
  const choices = () => $("#lessons-repair-workers").querySelectorAll("label.check");
  const radios = () => $("#lessons-repair-workers").querySelectorAll('input[type="radio"]');
  assert.deepEqual(choices().map(words), [
    "laptop may repair it, sharing app",
    "devbox may repair it, sharing app",
    "alice shares app but isn't yours: you confirm it for this round first",
    "old runs a release older than 0.9.0",
  ]);
  assert.deepEqual(radios().map((r) => [r.value, r.checked, r.disabled]),
    [["laptop", true, false], ["devbox", false, false], ["alice", false, false], ["old", false, true]]);
  assert.ok(radios().every((r) => r.getAttribute("name") === "lessons-repair-worker"));
  assert.equal(document.activeElement, radios()[0]);
  assert.equal(words(picker.querySelector("legend")), "Worker that repairs it");
  assert.match($("#lessons-repair-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.equal($("#lessons-repair-error").getAttribute("role"), "alert");
  assert.deepEqual(picker.querySelectorAll(".dialog-actions button").map(words), ["Cancel", "Address now"]);
  // Cancel starts nothing, and goes back to Address now….
  assert.deepEqual(await writes(() => fire($("#lessons-repair-cancel"), "click")), []);
  assert.ok(!picker.open);
  assert.equal(document.activeElement, address());
  // So does Escape.
  await fire(address(), "click");
  await fire(picker, "keydown", { key: "Escape" });
  assert.ok(!picker.open, "Escape closes it");
  assert.equal(document.activeElement, address());
  // Picking another worker isn't an edit to discard: both still close it at once.
  for (const dismiss of [
    () => fire($("#lessons-repair-cancel"), "click"),
    () => fire(document.activeElement, "keydown", { key: "Escape" }),
  ]) {
    await fire(address(), "click");
    for (const r of radios()) r.checked = r.value === "devbox";
    radios()[1].focus();
    await fire(radios()[1], "input");
    await dismiss();
    assert.ok(!picker.open && !$("#confirm-dialog").open, "a picked worker closes without asking");
    assert.equal(document.activeElement, address());
  }

  // A worker of yours starts a round at once, "Starting…" meanwhile; started, the picker closes
  // and the row follows the round as an automatic one, without Address now….
  const pick = (name) => {
    for (const r of radios()) r.checked = r.value === name;
  };
  await fire(address(), "click");
  pick("devbox");
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  sandbox.api = async (p, options) => {
    if (options?.method === "POST") await gate;
    return api(p, options);
  };
  answer("POST /api/lessons/pulls/31/repair", (body) => {
    pull = { ...base, waiting: undefined, repair: repair({ worker: body.worker, worker_id: "d1", state: "running", progress: "reading the failed checks" }) };
    return { name: "app", started: { worker: body.worker, round: 1 } };
  });
  const started = writes(() => fire($("#lessons-repair-form"), "submit"));
  await tick();
  assert.equal(words(submit), "Starting…");
  assert.ok(busy(submit), "busy: aria-disabled, not disabled");
  release();
  assert.deepEqual(await started, [{ method: "POST", path: "/api/lessons/pulls/31/repair", body: { repository: "app", worker: "devbox" } }]);
  sandbox.api = api;
  assert.equal(words(submit), "Address now");
  assert.ok(!picker.open, "started, the picker closes");
  assert.equal(toasts.at(-1).text, "Repair round 1 of lessons pull request #31 of ada/app started on devbox");
  assert.equal(address(), null, "a round runs: nothing to address");
  assert.equal(words(list.querySelector('[data-lessons-repair="app"]')), "Repair round 1 of 5: devbox repairing it: reading the failed checks");
  assert.equal(document.activeElement, $("#lessons-pulls-h"));

  // A refusal shows in the picker in the agent's words, which stays open on what was picked.
  pull = base;
  await S.loadLessonsPulls();
  await fire(address(), "click");
  answer("POST /api/lessons/pulls/31/repair", () => {
    throw Object.assign(new Error("old runs a release older than 0.9.0"), { status: 409, body: { error: "old runs a release older than 0.9.0", confirm: false } });
  });
  assert.equal((await writes(() => fire($("#lessons-repair-form"), "submit"))).length, 1);
  assert.ok(picker.open);
  assert.equal(words($("#lessons-repair-error")), "old runs a release older than 0.9.0");
  assert.equal(radios()[0].checked, true, "what was picked stays");
  assert.equal(document.activeElement, submit);
  assert.ok(!confirm.open, "nothing to confirm");

  // A peer that isn't yours asks first, sending nothing: what it does with the round, and what
  // marking it yours would grant instead. It starts on Cancel, which goes back to the picker.
  pick("alice");
  assert.deepEqual(await writes(() => fire($("#lessons-repair-form"), "submit")), []);
  assert.ok(confirm.open, "the confirmation opens");
  assert.equal(confirm.getAttribute("role"), "alertdialog");
  assert.equal(words($("#lessons-repair-confirm-h")), "Let alice repair #31 of ada/app though it isn't yours?");
  assert.equal(words($("#lessons-repair-confirm-body")), "alice isn't yours. For this round only, it pushes to the lessons pull request's branch with its own GitHub account, under the lessons-only scope checks and the merge gate. It gets no other round by itself.");
  assert.match(words($("#lessons-repair-confirm-own")), /^Or mark it yours, on its allowlist entry: .* gets Microsoft 365 as you and knowledge topics, may use account-backed MCP offers without being named on each one, and gets your linked repositories' folders without a GitHub check\.$/);
  assert.deepEqual(confirm.querySelectorAll(".dialog-actions button").map(words), ["Cancel", "Mark yours…", "Run this round on alice"]);
  assert.equal(confirm.querySelector(".dialog-actions .primary"), $("#lessons-repair-confirm-ok"));
  assert.equal(document.activeElement, $("#lessons-repair-confirm-cancel"));
  assert.deepEqual(await writes(() => fire($("#lessons-repair-confirm-cancel"), "click")), []);
  assert.ok(!confirm.open && picker.open, "Cancel goes back to the picker");
  assert.equal(document.activeElement, submit);

  // Confirmed, it runs the round on it, saying "Starting…" meanwhile, and both close.
  await fire($("#lessons-repair-form"), "submit");
  const ok = $("#lessons-repair-confirm-ok");
  const gate2 = new Promise((resolve) => { release = resolve; });
  sandbox.api = async (p, options) => {
    if (options?.method === "POST") await gate2;
    return api(p, options);
  };
  answer("POST /api/lessons/pulls/31/repair", (body) => {
    pull = { ...base, waiting: undefined, repair: repair({ worker: body.worker, worker_id: "a1", round: 2, state: "assigned", confirmed: true }) };
    return { name: "app", started: { worker: body.worker, round: 2 } };
  });
  const confirmed = writes(() => fire(ok, "click"));
  await tick();
  assert.equal(words(ok), "Starting…");
  assert.ok(busy(ok));
  release();
  assert.deepEqual(await confirmed, [{ method: "POST", path: "/api/lessons/pulls/31/repair", body: { repository: "app", worker: "alice", confirm: true } }]);
  sandbox.api = api;
  assert.ok(!confirm.open && !picker.open, "started, both close");
  assert.equal(toasts.at(-1).text, "Repair round 2 of lessons pull request #31 of ada/app started on alice");
  assert.equal(words(list.querySelector('[data-lessons-repair="app"]')), `Repair round 2 of 5: sent to alice, since ${new Date(at * 1000).toISOString()}`);

  // An answer to a picker since closed and opened again leaves the dialogs alone: started, its
  // row follows the round, and a refusal shows as a toast, not a confirmation.
  const later = () => {
    const gated = new Promise((resolve) => { release = resolve; });
    sandbox.api = async (p, options) => {
      if (options?.method === "POST") await gated;
      return api(p, options);
    };
  };
  const reopened = async (work) => {
    pull = base;
    await S.loadLessonsPulls();
    await fire(address(), "click");
    later();
    const sent = writes(() => fire($("#lessons-repair-form"), "submit"));
    await tick();
    await fire($("#lessons-repair-cancel"), "click");
    await fire(address(), "click");
    assert.ok(picker.open, "the picker opened again");
    release();
    await work(await sent);
    sandbox.api = api;
  };
  answer("POST /api/lessons/pulls/31/repair", (body) => {
    pull = { ...base, waiting: undefined, repair: repair({ worker: body.worker, state: "running", progress: "reading the failed checks" }) };
    return { name: "app", started: { worker: body.worker, round: 1 } };
  });
  await reopened((sent) => {
    assert.deepEqual(sent, [{ method: "POST", path: "/api/lessons/pulls/31/repair", body: { repository: "app", worker: "laptop" } }]);
    assert.ok(picker.open, "the picker opened again stays open");
    assert.equal(toasts.at(-1).text, "Repair round 1 of lessons pull request #31 of ada/app started on laptop");
    assert.equal(words(list.querySelector('[data-lessons-repair="app"]')), "Repair round 1 of 5: laptop repairing it: reading the failed checks");
  });
  await fire($("#lessons-repair-cancel"), "click");
  answer("POST /api/lessons/pulls/31/repair", () => {
    throw Object.assign(new Error("laptop isn't yours: confirm it for this round"), { status: 409, body: { error: "laptop isn't yours: confirm it for this round", confirm: true } });
  });
  await reopened(() => {
    assert.ok(picker.open && !confirm.open, "no confirmation over the picker opened again");
    assert.equal(words($("#lessons-repair-error")), "");
    assert.deepEqual(toasts.at(-1), { text: "laptop isn't yours: confirm it for this round", kind: "error" });
  });
  await fire($("#lessons-repair-cancel"), "click");

  // When the agent asks to confirm a worker the list had as yours, the confirmation opens.
  pull = base;
  await S.loadLessonsPulls();
  await fire(address(), "click");
  answer("POST /api/lessons/pulls/31/repair", () => {
    throw Object.assign(new Error("laptop isn't yours: confirm it for this round"), { status: 409, body: { error: "laptop isn't yours: confirm it for this round", confirm: true } });
  });
  assert.deepEqual(await writes(() => fire($("#lessons-repair-form"), "submit")),
    [{ method: "POST", path: "/api/lessons/pulls/31/repair", body: { repository: "app", worker: "laptop" } }]);
  assert.ok(confirm.open);
  assert.equal(words($("#lessons-repair-confirm-h")), "Let laptop repair #31 of ada/app though it isn't yours?");
  // A refusal of the confirmed round shows in the picker, the confirmation closed.
  answer("POST /api/lessons/pulls/31/repair", () => {
    throw Object.assign(new Error("laptop isn't connected"), { status: 409, body: { error: "laptop isn't connected", confirm: false } });
  });
  assert.deepEqual(await writes(() => fire($("#lessons-repair-confirm-ok"), "click")),
    [{ method: "POST", path: "/api/lessons/pulls/31/repair", body: { repository: "app", worker: "laptop", confirm: true } }]);
  assert.ok(!confirm.open && picker.open);
  assert.equal(words($("#lessons-repair-error")), "laptop isn't connected");

  // Mark yours… runs nothing: it opens the peer's allowlist entry on "This is one of my own
  // machines or agents", and back to Address now… once that closes.
  pick("alice");
  await fire($("#lessons-repair-form"), "submit");
  assert.deepEqual(await writes(() => fire($("#lessons-repair-confirm-mark"), "click")), []);
  assert.ok(!confirm.open && !picker.open, "both close");
  assert.ok($("#add-dialog").open, "the allowlist entry opens");
  assert.equal(words($("#add-h")), "Change what alice may do");
  assert.equal(document.activeElement, $("#add-own"));
  assert.equal($("#add-own").checked, false, "the boss never marks it by itself");
  await fire($("#add-cancel"), "click");
  assert.ok(!$("#add-dialog").open);
  assert.equal(document.activeElement, address());
}

// ---------- automatic releases ----------
async function releasesCases() {
  S.initSettings(win);
  go("#settings/github");
  assert.deepEqual(plain(S.settingsFind("release trigger")), ["release-auto"]);
  const list = $("#release-auto-repos");
  assert.ok($("#settings-github").contains(list));
  sandbox.github = { repos: [
    { name: "app", slug: "ada/app", host: "github.com" },
    { name: "other", slug: "ada/other", host: "github.com" },
    { name: "infra", slug: "contoso/ops/infra", host: "dev.azure.com" },
  ] };
  sandbox.renderGithubCard();
  assert.match(words(list), /ada\/other/);
  assert.doesNotMatch(words(list), /infra/);
  const stopped = { folder: "other", repo: "ada/other", enabled: false, hold: "Its owner stopped it" };
  sandbox.state.releases = [stopped];
  S.settingsRefresh();
  assert.equal(nowValue("release-auto"), "No active releases");
  sandbox.state.releases = [{ folder: "app", repo: "ada/app", enabled: true }, stopped];
  S.settingsRefresh();
  assert.equal(nowValue("release-auto"), "On for ada/app");
  assert.ok(!requests.some((r) => r.path.endsWith("/release-auto")), "no per-repository reads until Edit");
  const path = "/api/repos/app/release-auto";
  let saved = { enabled: false, trigger: "after-set", workflows: ["ci", "Windows CI"] };
  answer(`GET ${path}`, () => saved);
  answer(`PUT ${path}`, (body) => (saved = { ...saved, ...body }));
  const row = list.querySelector('[data-repo="app"]');
  const edit = row.querySelector("button");
  const open = async () => {
    edit.focus();
    await fire(edit, "click");
    const form = row.querySelector("form");
    const enabled = form.querySelector('input[type="checkbox"]');
    const trigger = form.querySelector("select");
    const count = form.querySelector('input[type="number"]');
    const schedule = form.querySelector('input[type="text"]');
    assert.equal(document.activeElement, enabled);
    for (const field of [enabled, trigger, count, schedule]) {
      assert.ok(field.closest("label") || form.querySelector(`label[for="${field.id}"]`));
    }
    return { form, enabled, trigger, count, schedule };
  };
  const save = async (form, body) => {
    const button = form.querySelector('button[type="submit"]');
    button.focus();
    const sending = writes(() => fire(form, "submit"));
    if (body.enabled) {
      assert.match(words($("#confirm-h")), /ada\/app/);
      assert.match(words($("#confirm-h").closest("dialog")), /tag the commit, publish the release and upgrade the boss/);
      assert.equal(document.activeElement, $("#confirm-cancel"));
      confirmWith(true);
    }
    assert.deepEqual(await sending, [{ method: "PUT", path, body }], "only this repository, leaving workflows alone");
    assert.equal(document.activeElement, edit);
  };
  const first = await open();
  assert.equal(first.enabled.checked, false);
  assert.equal(first.trigger.value, "after-set");
  assert.ok(!shown(first.count) && !shown(first.schedule));
  first.trigger.value = "after";
  await fire(first.trigger, "change");
  assert.ok(shown(first.count) && !shown(first.schedule));
  first.count.value = "0";
  assert.deepEqual(await writes(() => fire(first.form, "submit")), []);
  assert.equal(document.activeElement, first.count);
  first.count.value = "5";
  first.enabled.checked = true;
  const cancelled = writes(() => fire(first.form, "submit"));
  confirmWith(false);
  assert.deepEqual(await cancelled, []);
  await save(first.form, { enabled: true, trigger: { after: 5 } });
  const second = await open();
  assert.equal(second.enabled.checked, true);
  assert.equal(second.count.value, "5");
  second.enabled.checked = false;
  await save(second.form, { enabled: false, trigger: { after: 5 } });
  for (const trigger of ["urgent", "after-set"]) {
    const next = await open();
    next.trigger.value = trigger;
    await fire(next.trigger, "change");
    await save(next.form, { enabled: false, trigger });
  }
  const last = await open();
  last.trigger.value = "schedule";
  await fire(last.trigger, "change");
  assert.ok(!shown(last.count) && shown(last.schedule));
  assert.deepEqual(await writes(() => fire(last.form, "submit")), []);
  assert.equal(document.activeElement, last.schedule);
  last.schedule.value = "bad time";
  sandbox.renderGithubCard();
  assert.ok(last.form.isConnected, "a refresh leaves the open editor alone");
  answer(`PUT ${path}`, () => { throw new Error("Not a plan schedule"); });
  const sending = fire(last.form, "submit");
  assert.ok(busy(last.form.querySelector('button[type="submit"]')));
  await sending;
  assert.equal(words(row.querySelector('[role="alert"]')), "Not a plan schedule");
  assert.equal(last.schedule.value, "bad time");
  answer(`PUT ${path}`, (body) => (saved = { ...saved, ...body }));
  last.schedule.value = "weekdays 08:30";
  await save(last.form, { enabled: false, trigger: { schedule: "weekdays 08:30" } });
  const reopened = await open();
  assert.equal(reopened.schedule.value, "weekdays 08:30");
  assert.deepEqual(await writes(() => fire(reopened.form.querySelector('button[type="button"]'), "click")), []);
  assert.equal(document.activeElement, edit);
  answer(`GET ${path}`, () => { throw new Error("Store unavailable"); });
  await fire(edit, "click");
  assert.equal(words(row.querySelector('[role="alert"]')), "Store unavailable");
  assert.equal(row.querySelector("form"), null, "no defaults to overwrite unread settings");
  await protectedReleasesCases(list);
}

/// The permission to release a protected repository (#4742), with a server that keeps it as the
/// agent does (src/repo_lessons/release_auto.rs): it is given only while turning releases on, to
/// an account with the role, releases are refused without it, and either one off turns both off.
async function protectedReleasesCases(list) {
  sandbox.github = { repos: [
    { name: "proofkin", slug: "mcbelton/proofkin", host: "github.com" },
    { name: "other", slug: "ada/other", host: "github.com" },
  ] };
  sandbox.renderGithubCard();
  const path = "/api/repos/proofkin/release-auto";
  const at = Date.UTC(2026, 10, 3, 9);
  const needsRole = "ada needs the admin or maintain role in mcbelton/proofkin";
  let role = "write";
  let saved = {
    enabled: false, trigger: "after-set", workflows: [],
    protected: true, protected_allowed: false, protected_by: null, protected_at: null,
  };
  answer("GET /api/repos/other/release-auto", { enabled: false, trigger: "after-set", workflows: [], protected: false, protected_allowed: false });
  answer(`GET ${path}`, () => saved);
  answer(`PUT ${path}`, ({ allow_protected: allow, ...change }) => {
    if (allow && !change.enabled) throw new Error("a protected repository is allowed only while turning its automatic releases on");
    if (allow && role === "write") throw new Error(needsRole);
    const off = change.enabled === false || allow === false;
    if (change.enabled && !allow && (off || !saved.protected_allowed)) throw new Error("releases of mcbelton/proofkin are protected");
    saved = { ...saved, ...change };
    if (off) Object.assign(saved, { enabled: false, protected_allowed: false, protected_by: null, protected_at: null });
    else if (allow) Object.assign(saved, { protected_allowed: true, protected_by: "ada", protected_at: at });
    return saved;
  });
  const open = async (name) => {
    const row = list.querySelector(`[data-repo="${name}"]`);
    const edit = row.querySelector("button");
    edit.focus();
    await fire(edit, "click");
    const form = row.querySelector("form");
    const [enabled, allow] = form.querySelectorAll('input[type="checkbox"]');
    return { edit, form, enabled, allow, submit: form.querySelector('button[type="submit"]') };
  };
  const said = (allow) => allow.getAttribute("aria-describedby").split(" ")
    .map((id) => words($(`#${id}`))).join(" ").trim();
  const dialog = $("#confirm-dialog");
  const send = (f, confirmed) => writes(async () => {
    f.submit.focus();
    const sending = fire(f.form, "submit");
    assert.equal(Boolean(dialog.open), confirmed !== undefined, "asks only to raise what the boss may do");
    if (confirmed !== undefined) confirmWith(confirmed);
    await sending;
  });
  const tick = (box, checked) => {
    box.checked = checked;
    return fire(box, "change");
  };

  // Hidden: a repository that isn't protected has no such choice.
  const other = await open("other");
  assert.equal(other.allow, undefined);
  assert.doesNotMatch(words(other.form), /protected/i);

  // Off: unticked, named by its label, and described as refused.
  let f = await open("proofkin");
  assert.equal(f.allow.checked, false);
  assert.equal(words(f.allow.closest("label")), "Let the boss release this protected repository");
  assert.match(said(f.allow), /refused until its owner allows/);
  assert.doesNotMatch(said(f.allow), /Allowed by/);

  // Refused: enabling releases without it, which doesn't tick it.
  await tick(f.enabled, true);
  assert.equal(f.allow.checked, false);
  assert.deepEqual(await send(f, true), [{ method: "PUT", path, body: { enabled: true, trigger: "after-set" } }]);
  assert.match(said(f.allow), /releases of mcbelton\/proofkin are protected$/);

  // Cancelled: nothing is sent or saved, and the form stays as it was. Ticking it alone is enough.
  await tick(f.enabled, false);
  await tick(f.allow, true);
  assert.equal(f.enabled.checked, true);
  f.submit.focus();
  const cancelled = writes(() => fire(f.form, "submit"));
  assert.match(words($("#confirm-h")), /mcbelton\/proofkin/);
  assert.match(words($("#confirm-body")), /tag, publish and deploy mcbelton\/proofkin by itself/);
  assert.match(words($("#confirm-body")), /signs off only matching version changes/, "one dialog covers both choices");
  assert.equal(document.activeElement, $("#confirm-cancel"));
  confirmWith(false);
  assert.deepEqual(await cancelled, []);
  assert.equal(saved.protected_allowed, false);
  assert.ok(f.form.isConnected);
  assert.equal(document.activeElement, f.submit);

  // Refused: the account has no such role. The server's words are in the alert right under the
  // choice, which they describe too, and nothing shows as allowed.
  const both = [{ method: "PUT", path, body: { enabled: true, allow_protected: true } }];
  assert.deepEqual(await send(f, true), both);
  const alert = f.form.querySelector('[role="alert"]');
  assert.equal(words(alert), needsRole);
  assert.ok(said(f.allow).endsWith(needsRole));
  const fields = f.allow.closest("fieldset");
  assert.equal(fields.children.at(-1), f.allow.closest(".field"), "the choice is the last field");
  assert.equal([...f.form.children].indexOf(alert), [...f.form.children].indexOf(fields) + 1, "the alert is right under it");
  assert.doesNotMatch(said(f.allow), /Allowed by/);
  assert.equal(f.allow.checked, true, "what was chosen stays");

  // Confirmed: both choices go in one save.
  role = "admin";
  assert.deepEqual(await send(f, true), both);
  assert.equal(f.form.isConnected, false);
  assert.equal(document.activeElement, f.edit);
  assert.match(toasts.at(-1).text, /mcbelton\/proofkin: on; releasing this protected repository: allowed$/);

  // Either one unticked takes it back with no question, and both show as off.
  for (const box of ["allow", "enabled"]) {
    // On: who allowed it and when, and what turning it off does.
    f = await open("proofkin");
    assert.ok(f.allow.checked && f.enabled.checked);
    assert.ok(said(f.allow).startsWith(`Allowed by ada, ${sandbox.stamp(at)}.`), said(f.allow));
    assert.match(said(f.allow), /takes it back before the boss's next write/);
    await tick(f[box], false);
    assert.ok(!f.allow.checked && !f.enabled.checked, box);
    const [{ body }] = await send(f);
    assert.equal(body.enabled, false);
    assert.equal(body.allow_protected, undefined, "turning it off needs no session of the owner's own");
    assert.match(toasts.at(-1).text, /mcbelton\/proofkin: off; releasing this protected repository: refused$/);
    f = await open("proofkin");
    assert.ok(!f.allow.checked && !f.enabled.checked);
    assert.match(said(f.allow), /refused until its owner allows/);

    // Turned on again, it still asks.
    await tick(f.allow, true);
    assert.deepEqual(await send(f, true), both);
  }

  // Unticked, then releases ticked again: the server refuses that, and both stay on.
  f = await open("proofkin");
  await tick(f.allow, false);
  await tick(f.enabled, true);
  assert.deepEqual(await send(f, true), [{ method: "PUT", path, body: { enabled: true, allow_protected: false } }]);
  assert.match(said(f.allow), /releases of mcbelton\/proofkin are protected$/);
  assert.ok(saved.enabled && saved.protected_allowed);
}

// ---------- dependency bots' pull requests ----------
async function depsCases() {
  S.initSettings(win);
  await loadAll();
  go("#settings/github");
  const list = $("#deps-repos");
  assert.ok($('[data-setting="merge"]').contains(list), "the list is on the Merging card");
  assert.equal(list.getAttribute("aria-labelledby"), "deps-repos-h");
  assert.equal(words($("#deps-repos-h")), "Dependabot and Renovate pull requests");
  assert.equal(list.getAttribute("aria-describedby"), "deps-repos-hint");
  assert.match($("#deps-repos-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.match(words($("#deps-repos-hint")), /^Off by default, for each linked GitHub repository\./);
  assert.match(words($("#deps-repos-hint")), /A major version update waits for you: Take over… starts its plan now\.$/);
  assert.equal($("#deps-repos-error").getAttribute("role"), "alert");
  // The page loads them with the card's settings, once a page of them shows (#3182), again when
  // the agent says they changed, and draws them again when the linked repositories change.
  assert.match(app, /lessons: loadLessonsPulls,\s*deps: loadDepsPulls,/, "app.js loads them");
  assert.ok(app.includes('msg.type === "deps") settingRead("deps", loadDepsPulls);'), "and again when they change");
  assert.match(functions.get("loadGithub"), /whenSettingsReady\(renderGithubCard\)/);
  assert.match(functions.get("renderGithubCard"), /renderDepsRepos\(\);/);
  // Settings' search finds the card by the bots' names.
  assert.deepEqual(plain(S.settingsFind("dependabot")), ["merge"]);
  assert.deepEqual(plain(S.settingsFind("renovate")), ["merge"]);

  // Two linked GitHub repositories and one on Azure Repos, whose bots the boss doesn't take over;
  // the agent names site, which is on, with three bot pull requests it handled. app is off.
  sandbox.github = {
    account: { user: "ada", host: "github.com" },
    repos: [
      { name: "app", slug: "ada/app", host: "github.com" },
      { name: "infra", slug: "contoso/ops/infra", host: "dev.azure.com" },
      { name: "site", slug: "ada/site", host: "github.com" },
    ],
  };
  const at = Date.UTC(2026, 11, 14, 9);
  const bump = (number, bot, more) => ({ number, bot, url: `https://github.com/ada/site/pull/${number}`, ...more });
  const site = {
    name: "site", repository: "ada/site", on: true, pulls: [
      bump(5, "Dependabot", { title: "Bump serde from 1.0.1 to 1.0.2", state: "failed", why: "the drafted plan doesn't check out", at_ms: at }),
      bump(9, "Renovate", { title: "Update rust crate tokio to v1.41", state: "taken", plan: 31, run: "run-31", at_ms: at }),
      bump(12, "Dependabot", { title: "Bump tokio from 1.40.0 to 2.0.0", state: "waiting", why: "it updates tokio from 1.40.0 to 2.0.0, a major version" }),
      bump(14, "Dependabot", { title: "Bump log from 0.4.1 to 0.4.2", state: "held", head: "b".repeat(40), why: "the boss's review of its diff holds it: it has commits by `mallory`, beyond Dependabot's" }),
      bump(15, "Dependabot", { title: "Bump rand from 0.8.0 to 0.8.1", state: "merged", head: "a".repeat(40), at_ms: at }),
    ],
  };
  let repos = [site];
  answer("GET /api/deps/pulls", () => ({ repos }));
  await S.loadDepsPulls();
  const rows = () => list.querySelectorAll("li.deps-repo");
  const switchOf = (name) => list.querySelector(`[data-deps-switch="${name}"]`);
  assert.deepEqual(rows().map((r) => words(r.querySelector(".merge-switch"))),
    ["Take over ada/app's bot pull requests", "Take over ada/site's bot pull requests"], "none for Azure Repos");
  for (const [name, on, said] of [["app", false, "Off"], ["site", true, "On: failing ones are taken over and passing ones merged after a review; major version updates wait for you"]]) {
    const button = switchOf(name);
    assert.equal(button.getAttribute("role"), "switch");
    assert.equal(button.getAttribute("aria-checked"), String(on));
    const [state, hint] = button.getAttribute("aria-describedby").split(" ");
    assert.equal(hint, "deps-repos-hint");
    assert.equal(words($(`#${state}`)), said, `${name}'s switch says what it is`);
  }
  // site's bot pull requests: each linked, with its bot, its title and what the boss did, and
  // Take over… on the one that waits for its owner and the one it couldn't take over.
  const pulls = () => rows()[1].querySelectorAll("li.merge-hold");
  assert.equal(rows()[1].querySelector("ul").getAttribute("aria-label"), "Bot pull requests of ada/site");
  assert.deepEqual(pulls().map(words), [
    `#5 · Dependabot · Bump serde from 1.0.1 to 1.0.2 Couldn't take it over: the drafted plan doesn't check out · ${new Date(at).toISOString()} · the boss tries again 6 hours later Take over…`,
    `#9 · Renovate · Update rust crate tokio to v1.41 Taken over by plan 31 (run run-31) · ${new Date(at).toISOString()}`,
    "#12 · Dependabot · Bump tokio from 1.40.0 to 2.0.0 Waits for you: it updates tokio from 1.40.0 to 2.0.0, a major version Take over…",
    "#14 · Dependabot · Bump log from 0.4.1 to 0.4.2 Waits for you: the boss's review of its diff holds it: it has commits by `mallory`, beyond Dependabot's Take over…",
    `#15 · Dependabot · Bump rand from 0.8.0 to 0.8.1 Merged by the boss at aaaaaaaaaaaa · ${new Date(at).toISOString()}`,
  ]);
  const link = pulls()[2].querySelector("a");
  assert.equal(link.getAttribute("href"), "https://github.com/ada/site/pull/12");
  assert.equal(link.getAttribute("aria-label"), "Dependabot's pull request #12 of ada/site (opens a new tab)");
  const take = (number) => list.querySelector(`[data-take-deps="site:${number}"]`);
  assert.equal(take(9), null, "one taken over isn't taken again");
  assert.equal(take(15), null, "nor one the boss merged");
  assert.equal(take(12).getAttribute("aria-label"), "Take over #12 of ada/site");

  // The switch turns app on, saying "Saving…" meanwhile: aria-disabled, never disabled, it keeps
  // the focus (#2670) and another click sends nothing.
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  sandbox.api = async (p, options) => {
    if (options?.method === "PUT") await gate;
    return api(p, options);
  };
  answer("PUT /api/repos/app/deps", (body) => ({ name: "app", repository: "ada/app", on: body.on, pulls: [] }));
  switchOf("app").focus();
  const turning = writes(() => fire(switchOf("app"), "click"));
  await tick();
  assert.ok(busy(switchOf("app")));
  assert.equal(document.activeElement, switchOf("app"), "it keeps the focus while it saves");
  assert.equal(words($("#deps-state-app")), "Saving…");
  await fire(switchOf("app"), "click");
  release();
  assert.deepEqual(await turning, [{ method: "PUT", path: "/api/repos/app/deps", body: { on: true } }], "one request");
  sandbox.api = api;
  assert.equal(switchOf("app").getAttribute("aria-checked"), "true");
  assert.ok(!busy(switchOf("app")));
  assert.equal(words($("#deps-state-app")), "On: failing ones are taken over and passing ones merged after a review; major version updates wait for you");
  assert.equal(document.activeElement, switchOf("app"));
  // Turned off again, it says so.
  assert.deepEqual(await writes(() => fire(switchOf("app"), "click")),
    [{ method: "PUT", path: "/api/repos/app/deps", body: { on: false } }]);
  assert.equal(switchOf("app").getAttribute("aria-checked"), "false");
  assert.equal(words($("#deps-state-app")), "Off");
  // A refusal shows under the list in the agent's words, and the switch stays as it was.
  answer("PUT /api/repos/app/deps", () => {
    throw new Error("profile 'boss' is busy");
  });
  await fire(switchOf("app"), "click");
  assert.equal(words($("#deps-repos-error")), "profile 'boss' is busy");
  assert.equal(switchOf("app").getAttribute("aria-checked"), "false");

  // Take over… asks first, saying the major version it updates; Cancel takes nothing over.
  take(12).focus();
  const cancelled = writes(() => fire(take(12), "click"));
  await tick();
  assert.equal(words($("#confirm-h")), "Take over Dependabot's pull request #12 of ada/site?");
  assert.match(words($("#confirm-body")), /^Your model drafts a plan that redoes its update in a pull request of its own and fixes what it breaks, and the boss starts it\./);
  assert.match(words($("#confirm-body")), /once it merges, Dependabot closes its own\. It waits for you: it updates tokio from 1\.40\.0 to 2\.0\.0, a major version\.$/);
  assert.equal(words($("#confirm-ok")), "Take over #12");
  confirmWith(false);
  assert.deepEqual(await cancelled, [], "Cancel takes nothing over");
  assert.equal(document.activeElement, take(12));

  // Confirmed, it takes that one over, saying "Taking over…" meanwhile; the boss's words go in
  // a toast and the list shows it taken over, without the button.
  let done;
  const drafting = new Promise((resolve) => { done = resolve; });
  sandbox.api = async (p, options) => {
    if (options?.method === "POST") await drafting;
    return api(p, options);
  };
  answer("POST /api/repos/site/deps/take", (body) => {
    repos = [{ ...site, pulls: site.pulls.map((p) => (p.number === body.pull ? { ...p, state: "taken", plan: 32, run: "run-32", at_ms: at } : p)) }];
    return { message: "Took over Dependabot's pull request ada/site#12: plan 32 (run run-32) redoes its update in its own pull request, which supersedes it", plan: 32, run: "run-32" };
  });
  const taking = writes(() => fire(take(12), "click"));
  await tick();
  confirmWith(true);
  await tick();
  assert.equal(words(take(12)), "Taking over…");
  assert.ok(busy(take(12)));
  assert.equal(take(12).getAttribute("aria-label"), "Taking over #12 of ada/site");
  assert.equal(document.activeElement, take(12), "it keeps the focus while it takes it over");
  assert.equal(words($("#deps-repos-error")), "", "the last refusal is gone");
  await fire(take(12), "click");
  assert.ok(!$("#confirm-dialog").open, "a click while busy asks nothing");
  done();
  assert.deepEqual(await taking, [{ method: "POST", path: "/api/repos/site/deps/take", body: { pull: 12 } }]);
  sandbox.api = api;
  assert.equal(toasts.at(-1).text, "Took over Dependabot's pull request ada/site#12: plan 32 (run run-32) redoes its update in its own pull request, which supersedes it");
  assert.equal(take(12), null);
  assert.match(words(pulls()[2]), /Taken over by plan 32 \(run run-32\)/);
  assert.equal(document.activeElement, $("#deps-repos-h"));

  // A refusal shows under the list in the agent's words, and the button is back.
  answer("POST /api/repos/site/deps/take", () => {
    throw new Error("ada/site#5 isn't open");
  });
  const refused = writes(() => fire(take(5), "click"));
  await tick();
  assert.doesNotMatch(words($("#confirm-body")), /It waits for you/);
  confirmWith(true);
  assert.deepEqual(await refused, [{ method: "POST", path: "/api/repos/site/deps/take", body: { pull: 5 } }]);
  assert.equal(words($("#deps-repos-error")), "ada/site#5 isn't open");
  assert.equal(words(take(5)), "Take over…");
  assert.equal(document.activeElement, take(5));

  // With no linked GitHub repository, it says where to link one.
  sandbox.github = { account: { user: "ada", host: "github.com" }, repos: [{ name: "infra", slug: "contoso/ops/infra", host: "dev.azure.com" }] };
  repos = [];
  await S.loadDepsPulls();
  assert.equal(words(list), "No linked GitHub repository yet: link one on the GitHub card.");
}

// ---------- digital workers ----------
async function workersCases() {
  S.initSettings(win);
  go("#settings/workers");
  // A worker, running: its Delete asks first, as deleting it can't be undone and reaches its key,
  // allowlist entry, squads and profile (#2672), and the owner types its name to confirm.
  const helper = { name: "helper", id: null, role: "", providers: ["copilot"], folders: [], data_folder: "/data/helper",
    process: { state: "running" }, start_with_owner: false };
  answer("GET /api/workers", { ...workers, workers: [helper] });
  // Its availability menu isn't what these cases look at.
  sandbox.availabilityMenu = () => document.createElement("span");
  await S.loadWorkers();
  // The tools it reports for its models' shell (#4895), on the page's own elements: why it takes
  // no steps with a shell, then a line a tool, its words as text. No report shows neither.
  const row = () => $("#worker-list").querySelector('[data-worker="helper"]');
  assert.equal(row().querySelector(".peer-tools"), null);
  const before = sandbox.state.peers;
  helper.id = "h1";
  await S.loadWorkers();
  sandbox.state.peers = [{ id: "h1", name: "helper", tools: [
    { name: "PowerShell 7", ok: false, help: "install <b>PowerShell 7</b>" }, { name: "Git", ok: true, version: "2.54.0" },
  ] }];
  run("renderWorkers")();
  assert.deepEqual(row().querySelectorAll(".peer-tools li").map(words),
    ["MISS PowerShell 7 · On its machine: install <b>PowerShell 7</b>", "OK Git 2.54.0"]);
  assert.equal(row().querySelector("b"), null);
  assert.match(words(row()), /Takes no Copilot steps with a shell: PowerShell 7 is missing there/);
  sandbox.state.peers = [{ id: "h1", name: "helper" }];
  run("renderWorkers")();
  assert.equal(row().querySelector(".peer-tools"), null);
  assert.doesNotMatch(words(row()), /Takes no Copilot steps/);
  sandbox.state.peers = before;
  helper.id = null;
  await S.loadWorkers();
  // Delete is in its More… menu; that button has the focus and is busy meanwhile.
  const remove = $("#worker-more-helper");
  const choose = () => fire($("#worker-more-helper-menu").querySelectorAll("[role=menuitem]").find((i) => words(i).startsWith("Delete…")), "click");
  const deleting = writes(choose);
  await tick();
  assert.ok($("#confirm-dialog").open);
  assert.equal(words($("#confirm-h")), "Delete digital worker helper?");
  assert.equal(words($("#confirm-typed-label")), "To confirm, type helper");
  assert.equal(document.activeElement, $("#confirm-typed-input"), "the first focus is on the name to type");
  // Another name doesn't confirm it: the error says so under the field, and the dialog stays.
  $("#confirm-typed-input").value = "help";
  const wrong = await fire($("#confirm-form"), "submit");
  assert.ok(wrong.defaultPrevented);
  assert.equal(words($("#confirm-typed-error")), "Type helper exactly as shown, or press Cancel.");
  $("#confirm-typed-input").value = "helper";
  assert.ok(!(await fire($("#confirm-form"), "submit")).defaultPrevented);
  // While it is deleted, Delete is busy (#2670): aria-disabled, never disabled, it keeps the
  // focus, says so in its words and its name alike, and another click does nothing.
  let during = null;
  answer("DELETE /api/workers/helper", () => {
    during = {
      aria: remove.getAttribute("aria-disabled"), disabled: Boolean(remove.disabled), focused: document.activeElement === remove,
      text: words(remove), name: remove.getAttribute("aria-label"),
    };
    choose();
    return { squads: ["qa"] };
  });
  confirmWith(true);
  assert.deepEqual(await deleting, [{ method: "DELETE", path: "/api/workers/helper", body: undefined }]);
  assert.deepEqual(during, { aria: "true", disabled: false, focused: true, text: "Deleting helper…", name: "Deleting helper…" });
  assert.ok(!$("#confirm-dialog").open, "a click while busy asks nothing");
  assert.equal(requests.filter((r) => r.method === "DELETE").length, 1, "and deletes nothing");
  assert.equal(remove.getAttribute("aria-disabled"), null);
  assert.equal(remove.getAttribute("aria-label"), "More… helper");
  assert.equal(words(remove), "More…");
  assert.equal(toasts.at(-1).text, "Deleted helper; it left #qa");

  // Cancel deletes nothing.
  const asked = writes(choose);
  await tick();
  confirmWith(false);
  assert.deepEqual(await asked, []);

  // Two account lookups at once, with a worker read between: the older lookup, answering last,
  // replaces neither the newer one's accounts nor its workers.
  const lookups = [];
  sandbox.api = (p, options) => p.endsWith("?accounts=true")
    ? new Promise((resolve) => lookups.push(resolve)) : api(p, options);
  const accounts = () => Array.from(run("workerState").ghAccounts, (a) => a.login);
  const lookup = (login) => ({ ...workers, workers: [], gh_accounts: [{ login, host: "github.com", active: true }] });
  const older = S.loadWorkers(true);
  const newer = S.loadWorkers(true);
  await tick();
  await S.loadWorkers();
  lookups[1](lookup("new"));
  await newer;
  assert.deepEqual(accounts(), ["new"], "a lookup a worker read overtook still brings its accounts");
  lookups[0](lookup("old"));
  await older;
  assert.deepEqual(accounts(), ["new"]);
  assert.deepEqual(Array.from(run("workerState").list, (w) => w.name), ["helper"]);
  sandbox.api = api;
}

// ---------- Stand-in: Try a question ----------
async function standinTryCases() {
  S.initSettings(win);
  go("#settings/standin");
  const dialog = sandbox.prepareDialog("#standin-dialog");
  const asker = $("#standin-try-asker");
  const question = $("#standin-try-question");
  const list = $("#standin-try-askers");
  const hint = $("#standin-try-asker-hint");
  const original = hint.textContent;
  const result = $("#standin-try-result");
  const submit = () => fire($("#standin-try-form"), "submit");
  const open = async (...people) => {
    if (dialog.open) dialog.close();
    standinInfo.audience = {
      everyone: !people.length, allow: people.map((p) => p.id), deny: [],
      allow_people: people, allow_count: people.length,
    };
    await fire($("#standin-try-open"), "click");
    assert.ok(dialog.open && shown(asker));
  };
  const megan = { id: "megan@contoso.com", name: "Megan Bowen", email: "megan@contoso.com" };
  const adele = { id: "adele@contoso.com", name: "adele@contoso.com", email: "adele@contoso.com" };
  await open({ id: "teams-id", name: "teams-id", email: null });
  assert.equal(hint.textContent, `Your stand-in answers only the 1 person on your allow list. Try it needs an email address, not a Teams ID. ${original}`);
  assert.ok(!shown(list), "a Teams ID alone can't be tried");
  await open(megan, adele);
  assert.equal(hint.textContent, `Your stand-in answers only the 2 people on your allow list. ${original}`);
  assert.equal(document.activeElement, asker);
  assert.equal(words($(`label[for="${asker.id}"]`)), "Who asks");
  assert.ok(asker.getAttribute("aria-describedby").split(" ").includes(hint.id));
  assert.ok(shown(list));
  assert.equal(words($(`label[for="${list.id}"]`)), "Pick from your allow list");
  const choices = list.querySelectorAll("option").filter((o) => !o.disabled).map((o) => o.value);
  assert.deepEqual(choices, ["Megan Bowen <megan@contoso.com>", "adele@contoso.com"]);

  const checkError = (field, message) => {
    const error = $(`#${field.id}-error`);
    assert.equal(error.textContent, message);
    assert.equal(error.getAttribute("role"), "alert");
    assert.ok(field.getAttribute("aria-describedby").split(" ").includes(error.id));
    assert.equal(field.getAttribute("aria-invalid"), "true");
  };
  question.value = " \n";
  const before = requests.length;
  await submit();
  checkError(asker, "Enter who asks, as Name <email>");
  checkError(question, "Enter a question");
  assert.equal(document.activeElement, asker);
  list.value = choices[0];
  await fire(list, "change");
  assert.equal(asker.value, choices[0]);
  await submit();
  assert.equal($("#standin-try-asker-error").textContent, "");
  assert.ok(!asker.hasAttribute("aria-invalid"));
  checkError(question, "Enter a question");
  assert.equal(document.activeElement, question);
  assert.equal(requests.length, before, "empty fields need no round trip");

  question.value = "Who sets pay and compensation?";
  const warning = 'This question may be about "compensation and pay", a subject the stand-in never answers even with a topic.';
  answer("POST /api/standin/try", {
    asker: megan, question: question.value, decision: "take-message", rule: 7, reasons: [],
    reason: "There are no topics.", note: "nothing is kept",
    missing: { what: "topics", subject: "sets pay compensation", shown: warning, links: [] },
  });
  assert.deepEqual(await writes(submit), [{ method: "POST", path: "/api/standin/try",
    body: { asker: choices[0], question: question.value } }]);
  assert.ok(!question.hasAttribute("aria-invalid"));
  assert.equal($("#standin-try-question-error").textContent, "");
  assert.match(words(result), /by rule 7 Why/);
  assert.equal(words(result.querySelector(".standin-missing p")), warning);
  assert.doesNotMatch(words(result), /Add a topic/);

  // Picking doesn't constrain typing. Show both fields in the agent's words if it refuses.
  asker.value = "Someone Else <else@example.com>";
  await fire(asker, "input");
  assert.equal(list.value, "");
  const errors = { asker: "The asker was refused", question: "The question was refused" };
  answer("POST /api/standin/try", () => {
    throw Object.assign(new Error(errors.asker), { body: { field: "asker", error: errors.asker, errors } });
  });
  assert.deepEqual(await writes(submit), [{ method: "POST", path: "/api/standin/try",
    body: { asker: asker.value, question: question.value } }]);
  checkError(asker, errors.asker);
  checkError(question, errors.question);
  assert.equal(result.textContent, "");

  await open();
  assert.equal(hint.textContent, original);
  assert.ok(!shown(list));
  assert.ok(!list.querySelectorAll("option").some((o) => o.value));
}

// ---------- dialogs ----------
async function dialogsCases() {
  S.initSettings(win);
  go("#settings/standin");
  for (const id of ["chat-memory-model-dialog", "chat-memory-chars-dialog", "mark-handled-dialog",
    "reply-address-dialog", "backlog-dialog", "backlog-settings-dialog", "backlog-item-dialog", "kb-new-dialog", "kb-edit-dialog",
    "capacity-apply-dialog"]) {
    assert.ok(DIALOGS.includes(id), `${id} is among the guarded dialogs`);
    assert.equal($(`#${id}`).firstElementChild.localName, "template", `${id} waits for first use`);
  }
  const confirm = sandbox.prepareDialog("#confirm-dialog");
  const ok = $("#confirm-ok");
  const no = $("#confirm-cancel");
  // An alertdialog, with no words of its own to fall back on: a caller without its own title or
  // action label throws, and nothing opens.
  assert.equal(confirm.getAttribute("role"), "alertdialog");
  assert.equal(words($("#confirm-h")), "");
  assert.equal(words(ok), "");
  assert.doesNotMatch(index, /Are you sure\?/);
  for (const missing of [{ title: "Delete schedule nightly?" }, { confirm: "Delete schedule" }, {}]) {
    assert.throws(() => sandbox.confirmDialog({ body: "It stops running.", ...missing }),
      /needs its own title and action label/);
    assert.ok(!confirm.open);
  }

  // The tiers (#2672): what can be undone (Remove handler, with its Undo) asks nothing; what
  // can't be undone, or leads to a merge, asks. Irreversible, it starts on Cancel; danger alone
  // only colors the action, which has the focus.
  const opener = document.createElement("button");
  document.body.append(opener);
  opener.focus();
  let asked = sandbox.confirmDialog({ title: "Delete schedule nightly?", body: "It stops running.",
    confirm: "Delete schedule", danger: true, irreversible: true });
  assert.ok(confirm.open);
  assert.equal(words(ok), "Delete schedule");
  assert.equal(words(no), "Cancel");
  assert.equal(document.activeElement, no, "an irreversible action starts on Cancel");
  confirmWith(false);
  assert.equal(await asked, false);
  assert.equal(document.activeElement, opener);
  asked = sandbox.confirmDialog({ title: "Remove host office?", body: "Its peers stay.", confirm: "Remove host", danger: true });
  assert.equal(document.activeElement, ok, "an action that isn't irreversible starts on itself");
  confirmWith(true);
  assert.equal(await asked, true);
  opener.remove();

  // A form dialog, unchanged: Escape and its Cancel close it at once.
  const add = sandbox.prepareDialog("#add-dialog");
  const name = $("#add-name");
  const cancel = $("#add-cancel");
  add.showModal();
  await fire(add, "keydown", { key: "Escape" });
  assert.ok(!add.open && !confirm.open, "unchanged, Escape closes it");
  add.showModal();
  await fire(cancel, "click");
  assert.ok(!add.open && !confirm.open, "unchanged, Cancel closes it");

  // Changed, Escape asks first, with Keep editing focused; Keep editing keeps what was typed and
  // goes back to the field.
  add.showModal();
  name.focus();
  name.value = "office";
  await fire(name, "input");
  await fire(name, "keydown", { key: "Escape" });
  assert.ok(add.open && confirm.open, "changed, Escape asks first");
  assert.equal(words($("#confirm-h")), "Discard your changes?");
  assert.equal(words(ok), "Discard");
  assert.equal(words(no), "Keep editing");
  assert.equal(document.activeElement, no, "Keep editing has the focus");
  await fire(name, "keydown", { key: "Escape" });
  confirmWith(false);
  await tick();
  assert.ok(add.open && !confirm.open, "a second Escape doesn't ask again, and Keep editing keeps it open");
  assert.equal(name.value, "office");
  assert.equal(document.activeElement, name);

  const ticket = $("#add-ticket");
  ticket.focus();
  await fire(ticket, "keydown", { key: "Escape" });
  await fire(no, "keydown", { key: "Escape" });
  assert.ok(add.open && !confirm.open, "Escape cancels only the confirmation");
  assert.equal(document.activeElement, ticket, "Escape returns to the field the owner left");

  // Its Cancel asks too, naming what the dialog's data-discard says; Keep editing goes back to
  // the field last changed.
  add.dataset.discard = "the new peer";
  cancel.focus();
  await fire(cancel, "click");
  assert.ok(add.open && confirm.open, "changed, Cancel asks first");
  assert.equal(words($("#confirm-h")), "Discard the new peer?");
  confirmWith(false);
  await tick();
  assert.ok(add.open);
  assert.equal(document.activeElement, name);
  // A backdrop click never closes it once something was typed.
  await fire(add, "click");
  assert.ok(add.open && !confirm.open);

  // Discard closes it, and the next opening starts unchanged.
  await fire(cancel, "click");
  confirmWith(true);
  await tick();
  assert.ok(!add.open && !confirm.open, "Discard closes it");
  add.showModal();
  await fire(add, "keydown", { key: "Escape" });
  assert.ok(!add.open && !confirm.open, "what was discarded doesn't make the next opening ask");
  add.showModal();
  await fire(name, "input");
  await fire(name, "keydown", { key: "Escape" });
  confirmWith(true);
  await tick();
  assert.ok(!add.open, "Discard after Escape closes it too");
  add.removeAttribute("data-discard");

  // Sent, it closes at once; unless its send failed, saying why in a .form-error: what was typed
  // is still only here, so it asks.
  const note = document.createElement("dialog");
  note.id = "note-dialog";
  const form = document.createElement("form");
  const text = document.createElement("textarea");
  const error = document.createElement("p");
  error.className = "form-error";
  const close = document.createElement("button");
  close.id = "note-cancel";
  close.addEventListener("click", () => note.close());
  form.append(text, error, close);
  note.append(form);
  document.body.append(note);
  sandbox.guardDialog(note);
  note.showModal();
  await fire(text, "input");
  await fire(form, "submit");
  error.textContent = "could not save the note";
  await fire(note, "keydown", { key: "Escape" });
  assert.ok(note.open && confirm.open, "a failed send asks before it closes");
  confirmWith(false);
  await tick();
  error.textContent = "";
  await fire(form, "submit");
  // Sent, a backdrop click still doesn't close it: something was typed (its request may still run).
  await fire(note, "click");
  assert.ok(note.open && !confirm.open, "sent, a backdrop click keeps it open");
  await fire(close, "click");
  assert.ok(!note.open && !confirm.open, "sent, it closes at once");
  // Like Connect a repository: the second stage shows its error outside the original form.
  note.showModal();
  await fire(text, "input");
  await fire(form, "submit");
  form.hidden = true;
  note.append(error);
  error.textContent = "the next stage failed";
  await fire(note, "keydown", { key: "Escape" });
  assert.ok(note.open && confirm.open, "a later stage's error is still guarded");
  confirmWith(true);
  await tick();
  assert.ok(!note.open && !confirm.open);
  note.remove();

  // Without a form, input doesn't make Escape ask.
  const history = sandbox.prepareDialog("#settings-history-dialog");
  history.showModal();
  await fire(history, "input");
  await fire(history, "keydown", { key: "Escape" });
  assert.ok(!history.open && !confirm.open);

  // Stand-in saves its tab panels independently. Close is outside all the forms.
  const standin = sandbox.prepareDialog("#standin-dialog");
  const message = $("#standin-away-message");
  const topic = $("#standin-topic-name");
  const escape = () => fire(document.activeElement, "keydown", { key: "Escape" });
  const clickClose = () => {
    $("#standin-close").focus();
    return fire($("#standin-close"), "click");
  };
  history.showModal();
  for (const [tab, field, dismiss] of [
    ["general", message, escape], ["general", message, clickClose],
    ["topics", topic, escape], ["topics", topic, clickClose],
  ]) {
    const open = async () => {
      await fire($("#standin-open"), "click");
      await fire($(`#standin-tab-${tab}`), "click");
      assert.ok(standin.open && shown(field));
      field.focus();
    };
    await open();
    await dismiss();
    assert.ok(!standin.open && !confirm.open, `${tab}: unchanged, closes at once`);

    await open();
    field.value = "away";
    await fire(field, "input");
    await dismiss();
    assert.ok(standin.open && confirm.open, `${tab}: asks first`);
    assert.equal(words($("#confirm-h")), "Discard your changes?");
    assert.equal(words(ok), "Discard");
    assert.equal(words(no), "Keep editing");
    assert.equal(document.activeElement, no);
    await fire(no, "click");
    assert.ok(standin.open && !confirm.open);
    assert.equal(document.activeElement, field);
    assert.equal(field.value, "away");
    await dismiss();
    confirmWith(true);
    await tick();
    assert.ok(!standin.open && !confirm.open, `${tab}: Discard closes`);
    assert.ok(history.open, "Discard leaves the underlying dialog open");
  }
  history.close();

  await fire($("#standin-open"), "click");
  const original = message.value;
  message.value = "away";
  await fire(message, "input");
  await fire($("#standin-tab-topics"), "click");
  await fire($("#standin-topic-cancel"), "click");
  assert.ok(standin.open && !confirm.open, "an unchanged topic's Cancel leaves General alone");
  await fire(standin, "cancel", { target: $("#standin-source-file") });
  assert.ok(standin.open && !confirm.open, "cancelling a file picker isn't a dialog dismissal");
  await fire(standin, "cancel");
  assert.ok(standin.open && confirm.open, "the browser's close request asks about General");
  await escape();
  assert.ok(standin.open && !confirm.open && shown(message));
  assert.equal(document.activeElement, message);
  message.value = original;
  await fire(message, "input");
  await clickClose();
  assert.ok(!standin.open && !confirm.open, "reverting to the saved value leaves nothing to discard");

  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-topics"), "click");
  topic.value = "payments";
  await fire(topic, "input");
  await fire($("#standin-tab-general"), "click");
  $("#standin-retention").value = "7d";
  await fire($("#standin-retention"), "input");
  await fire($("#standin-general-form"), "submit");
  await clickClose();
  confirmWith(false);
  await tick();
  assert.ok(shown(topic), "Keep editing returns to the unsaved tab");
  assert.equal(document.activeElement, topic);
  await fire($("#standin-topic-cancel"), "click");
  confirmWith(true);
  await tick();
  assert.ok(standin.open && !topic.value, "the topic's Cancel resets only its form");
  await clickClose();
  assert.ok(!standin.open && !confirm.open, "nothing is left to discard");

  await fire($("#standin-open"), "click");
  message.value = "away";
  await fire(message, "input");
  await clickClose();
  standin.close();
  await fire($("#standin-open"), "click");
  confirmWith(true);
  await tick();
  assert.ok(standin.open && !confirm.open, "a late Discard cannot close a new opening");
  await clickClose();
  assert.ok(!standin.open && !confirm.open);
}

// ---------- devices (#2622) ----------
async function devicesCases() {
  S.initSettings(win);
  go("#settings/models");
  const card = $('[data-setting="devices"]');
  const box = $("#devices");
  const error = $("#devices-error");
  const rows = () => box.querySelectorAll("li[data-device]");
  const named = (b) => words(b);
  const revokeOf = (id) => box.querySelector(`button[data-device-revoke="${id}"]`);
  const others = () => $("#devices-revoke-others");
  const deviceRequests = () => requests.splice(0).filter((r) => r.path.startsWith("/api/devices"))
    .map((r) => `${r.method} ${r.path}`);
  // Holds back the agent's answer to `key` until `release()`, so a case sees the card meanwhile.
  function held(key) {
    let release;
    const gate = new Promise((resolve) => { release = resolve; });
    const real = sandbox.api;
    sandbox.api = async (p, options = {}) => {
      if (`${options.method ?? "GET"} ${p}` === key) await gate;
      return real(p, options);
    };
    return () => {
      release();
      sandbox.api = real;
    };
  }

  // The card, in Remote access, named by its heading, with a place for refusals read out.
  assert.ok($("#settings-access").contains(card));
  assert.equal(card.getAttribute("aria-labelledby"), "setting-devices-h");
  assert.equal(words($("#setting-devices-h")), "Signed-in devices");
  assert.equal(error.getAttribute("role"), "alert");
  assert.match(error.className, /\bform-error\b/);

  // Read as Remote access opens, not before: each device the agent lists, in its order.
  assert.deepEqual(deviceRequests(), []);
  assert.equal(words(box), "Loading…");
  go("#settings/access");
  await tick();
  await tick();
  assert.deepEqual(deviceRequests(), ["GET /api/devices"]);
  S.settingsRefresh();
  assert.equal(nowValue("devices"), "3 devices signed in: this one and 2 others");
  assert.deepEqual(rows().map((li) => li.getAttribute("data-device")), DEVICES.map((d) => d.id));
  assert.equal(box.querySelector("ul").getAttribute("aria-label"), "Signed-in devices");
  // Each with its name, how it signed in, and when it was first and last seen.
  const [mine, phone, laptop] = rows();
  assert.equal(words(phone), "Safari on iPhone Signed in with GitHub as ada at tunnel.example · first seen 2026-12-17T20:00:00.000Z · last seen 2026-12-18T07:00:00.000Z Revoke Safari on iPhone");
  assert.match(words(laptop), /^Firefox on Linux Signed in with the agent's link · first seen 2026-11-30T08:00:00\.000Z · last seen 2026-12-12T17:00:00\.000Z/);

  // "This device" marks the one asking, and only it; it has no Revoke: Revoke all others is
  // what keeps it.
  assert.deepEqual(box.querySelectorAll(".badge").map(words), ["This device"]);
  assert.ok(mine.querySelector(".badge"));
  assert.equal(mine.getAttribute("data-this-device"), "");
  assert.equal(mine.querySelector("button"), null);
  assert.match(words(mine), /^Edge on Windows This device Signed in with the agent's link/);
  // The other rows' Revoke is named for its device, and described by its facts.
  const revoke = revokeOf(phone.getAttribute("data-device"));
  assert.equal(named(revoke), "Revoke Safari on iPhone");
  assert.equal(revoke.querySelector(".visually-hidden").textContent, " Safari on iPhone");
  assert.match(revoke.className, /\bdanger\b/);
  assert.equal(revoke.getAttribute("aria-describedby"), `device-${DEVICES[1].id}-facts`);
  assert.ok(document.getElementById(`device-${DEVICES[1].id}-facts`));
  assert.equal(named(others()), "Revoke all others");

  // Revoke asks first, naming the device and what happens to it, on Cancel as it can't be
  // undone; Cancel sends nothing and keeps the row.
  revoke.focus();
  let clicked = fire(revoke, "click");
  await tick();
  assert.equal(words($("#confirm-h")), "Revoke Safari on iPhone?");
  assert.match(words($("#confirm-body")), /^Safari on iPhone \(signed in with GitHub as ada at tunnel\.example, last seen 2026-12-18T07:00:00\.000Z\) is signed out at once: its next request is refused/);
  assert.match(words($("#confirm-body")), /This device and the others stay signed in\.$/);
  assert.equal(words($("#confirm-ok")), "Revoke Safari on iPhone");
  assert.match($("#confirm-ok").className, /\bdanger-fill\b/);
  assert.equal(document.activeElement, $("#confirm-cancel"), "it starts on Cancel");
  confirmWith(false);
  await clicked;
  assert.deepEqual(deviceRequests(), []);
  assert.equal(rows().length, 3);
  assert.equal(document.activeElement, revoke);

  // Confirmed: busy while it sends, the card's other buttons held, then the list is the agent's,
  // read again: the phone is gone, and the laptop, signed out meanwhile elsewhere, too.
  answer(`DELETE /api/devices/${DEVICES[1].id}`, { revoked: 1 });
  answer("GET /api/devices", { devices: [DEVICES[0], { ...DEVICES[2], last_seen_ms: Date.UTC(2026, 11, 18, 8) }] });
  let release = held(`DELETE /api/devices/${DEVICES[1].id}`);
  clicked = fire(revoke, "click");
  await tick();
  confirmWith(true);
  await tick();
  assert.equal(words(revoke), "Revoking…");
  assert.ok(busy(revoke));
  assert.equal(document.activeElement, revoke, "it keeps its focus");
  assert.equal(revokeOf(DEVICES[2].id).getAttribute("aria-disabled"), "true", "the other rows' Revoke is held");
  assert.equal(others().getAttribute("aria-disabled"), "true");
  release();
  await clicked;
  assert.deepEqual(deviceRequests(), [`DELETE /api/devices/${DEVICES[1].id}`, "GET /api/devices"]);
  assert.deepEqual(rows().map((li) => li.getAttribute("data-device")), [DEVICES[0].id, DEVICES[2].id]);
  assert.match(words(rows()[1]), /last seen 2026-12-18T08:00:00\.000Z/, "the row is as the agent says now");
  assert.equal(toasts.at(-1).text, "Safari on iPhone is signed out");
  assert.equal(error.textContent, "");
  assert.equal(document.activeElement, revokeOf(DEVICES[2].id), "the focus stays in the card");
  assert.equal(others().getAttribute("aria-disabled"), null, "nothing is held once it is done");
  S.settingsRefresh();
  assert.equal(nowValue("devices"), "2 devices signed in: this one and 1 other");

  // A refusal shows under the list in the agent's words, and the list is the agent's again:
  // the laptop, already signed out elsewhere, is gone.
  answer(`DELETE /api/devices/${DEVICES[2].id}`, () => {
    throw Object.assign(new Error("This device isn't signed in any more."), { status: 404 });
  });
  answer("GET /api/devices", { devices: [DEVICES[0], { ...DEVICES[2], id: "dddd000000000004", name: "Chrome on Android" }] });
  clicked = fire(revokeOf(DEVICES[2].id), "click");
  await tick();
  confirmWith(true);
  await clicked;
  assert.deepEqual(deviceRequests(), [`DELETE /api/devices/${DEVICES[2].id}`, "GET /api/devices"]);
  assert.equal(error.textContent, "This device isn't signed in any more.");
  assert.deepEqual(rows().map((li) => li.getAttribute("data-device")), [DEVICES[0].id, "dddd000000000004"]);
  assert.equal(document.activeElement, revokeOf("dddd000000000004"));

  // Revoke all others asks first, naming how many, on Cancel; Cancel sends nothing.
  answer("GET /api/devices", { devices: [DEVICES[0], DEVICES[1], { ...DEVICES[2], id: "dddd000000000004", name: "Chrome on Android" }] });
  await sandbox.loadDevices();
  requests.length = 0;
  others().focus();
  clicked = fire(others(), "click");
  await tick();
  assert.equal(words($("#confirm-h")), "Revoke 2 other devices?");
  assert.match(words($("#confirm-body")), /^Every device but this one is signed out at once/);
  assert.match(words($("#confirm-body")), /This device stays signed in\.$/);
  assert.equal(words($("#confirm-ok")), "Revoke 2 other devices");
  assert.equal(document.activeElement, $("#confirm-cancel"));
  confirmWith(false);
  await clicked;
  assert.deepEqual(deviceRequests(), []);
  // Confirmed, the agent ends every other session, and the list shows this device alone, with
  // nothing more to revoke; the refusal before is gone.
  answer("POST /api/devices/revoke-others", { revoked: 2 });
  answer("GET /api/devices", { devices: [DEVICES[0]] });
  release = held("POST /api/devices/revoke-others");
  const button = others();
  clicked = fire(button, "click");
  await tick();
  confirmWith(true);
  await tick();
  assert.equal(words(button), "Revoking…");
  assert.ok(busy(button));
  assert.equal(error.textContent, "", "a new try clears the last refusal");
  release();
  await clicked;
  assert.deepEqual(deviceRequests(), ["POST /api/devices/revoke-others", "GET /api/devices"]);
  assert.deepEqual(rows().map((li) => li.getAttribute("data-device")), [DEVICES[0].id]);
  assert.equal(toasts.at(-1).text, "2 other devices are signed out");
  assert.equal(others(), null);
  assert.match(words(card), /No other device is signed in\./);
  assert.equal(document.activeElement, $("#settings-access-h"), "the focus stays in the section");
  S.settingsRefresh();
  assert.equal(nowValue("devices"), "1 device signed in: this one");

  // A tab that signed in with the agent's link is none of the devices: it says it stays signed in.
  answer("GET /api/devices", { devices: [{ ...DEVICES[1] }] });
  await sandbox.loadDevices();
  assert.match(words(card), /This tab signed in with the agent's link, so it isn't one of these devices/);
  assert.equal(box.querySelectorAll(".badge").length, 0);
  S.settingsRefresh();
  assert.equal(nowValue("devices"), "1 device signed in");

  // A list that can't be read says so in the card, with no toast.
  answer("GET /api/devices", () => {
    throw new Error("the agent is busy");
  });
  await sandbox.loadDevices();
  assert.match(words(box), /Could not read the list again: the agent is busy\. It shows what the agent said before\./);
  assert.equal(rows().length, 1);
  answer("GET /api/devices", { devices: DEVICES });
  assert.deepEqual(toasts.filter((t) => t.kind === "error"), []);

  // No markup from strings, and no style attributes (the page's CSP blocks them).
  assert.doesNotMatch(read("devices.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
}

// ---------- busy buttons (#2670) ----------
/// Holds back the agent's answers from now on: each request is listed in `asked` as it is sent,
/// and answered as `answer` says only once `release()` is called.
function holdAnswers() {
  let open;
  const gate = new Promise((resolve) => { open = resolve; });
  const asked = [];
  sandbox.api = async (p, options = {}) => {
    asked.push(`${options.method ?? "GET"} ${p}`);
    await gate;
    return api(p, options);
  };
  return { asked, release: () => { sandbox.api = api; open(); } };
}

async function busyCases() {
  S.initSettings(win);
  await loadAll();
  go("#settings/agent");

  // A setting's button, while it saves, keeps its focus and its place in the tab order: it is
  // aria-disabled, not disabled, says "Saving…", and a second click sends nothing.
  const toggle = $("#plan-auto-resume");
  assert.equal(toggle.textContent, "Turn on automatic resumes");
  toggle.focus();
  answer("PUT /api/plans/auto-resume", (body) => body);
  let hold = holdAnswers();
  const saving = fire(toggle, "click");
  await tick();
  assert.deepEqual([toggle.textContent, toggle.getAttribute("aria-disabled"), toggle.disabled], ["Saving…", "true", false]);
  assert.equal(document.activeElement, toggle, "it keeps its focus");
  await fire(toggle, "click");
  assert.deepEqual(hold.asked, ["PUT /api/plans/auto-resume"], "a second click while it saves sends nothing");
  hold.release();
  await saving;
  assert.deepEqual([toggle.textContent, toggle.hasAttribute("aria-disabled")], ["Turn off automatic resumes", false]);
  assert.equal(document.activeElement, toggle);
  // Refused, it is as it was, the agent's words show inline, and it can be tried again.
  answer("PUT /api/plans/auto-resume", () => {
    throw new Error("profile.json can't be written");
  });
  await fire(toggle, "click");
  assert.equal(words($("#plan-auto-resume-error")), "profile.json can't be written");
  assert.deepEqual([toggle.textContent, toggle.hasAttribute("aria-disabled"), toggle.disabled], ["Turn off automatic resumes", false, false]);
  assert.equal(document.activeElement, toggle);

  // Pause, drawn again while it saves, keeps the focus in its new button, which does nothing.
  $("#pause-agent").focus();
  answer("PUT /api/pause", (body) => ({ paused: body.paused, standby: false }));
  hold = holdAnswers();
  const pausing = fire($("#pause-agent"), "click");
  await tick();
  const pause = $("#pause-agent");
  assert.deepEqual([pause.textContent, pause.getAttribute("aria-disabled"), pause.disabled], ["Saving…", "true", false]);
  assert.equal(document.activeElement, pause, "the button drawn again has the focus");
  await fire(pause, "click");
  assert.deepEqual(hold.asked, ["PUT /api/pause"], "a second click while it saves sends nothing");
  hold.release();
  await pausing;
  assert.deepEqual([$("#pause-agent").textContent, $("#pause-agent").hasAttribute("aria-disabled")], ["Resume", false]);
  assert.equal(document.activeElement, $("#pause-agent"));

  // The CI's checks menu: its button, busy while a choice saves, is named as it says.
  go("#settings/github");
  answer("PUT /api/plans/checks", (body) => body);
  const menu = $("#plan-checks");
  menu.focus();
  hold = holdAnswers();
  const choice = $("#plan-checks-menu").querySelectorAll("button").find((b) => words(b).startsWith("Left to the pull request's CI"));
  const choosing = fire(choice, "click");
  await tick();
  assert.deepEqual([menu.textContent, menu.getAttribute("aria-disabled"), menu.disabled], ["Saving…", "true", false]);
  assert.ok(menu.getAttribute("aria-label").startsWith("Saving…"), "named as it says");
  hold.release();
  await choosing;
  assert.deepEqual([$("#plan-checks").textContent, $("#plan-checks").hasAttribute("aria-disabled")], ["CI's checks: left to CI", false]);
  assert.equal(document.activeElement, $("#plan-checks"));
}

// ---------- where a setting's value comes from (#2622) ----------
/// An origin as the agent serves it (src/overrides.rs).
function origin(value, fallback, { set = null, from = null } = {}) {
  const source = set ? "set" : from ? "inherited" : "default";
  const shown = set ? `Set for this ${set}` : from ? `Inherited from ${from}` : `Default: ${fallback}`;
  return { value, source, ...(set ? { level: set } : {}), ...(from ? { from } : {}), fallback, modified: Boolean(set) && JSON.stringify(value) !== JSON.stringify(fallback), shown };
}

async function originsCases() {
  // Where CI's checks run is left to CI over its default; app runs them on the worker over that,
  // and site inherits it.
  const CHECKS = "Where CI's checks run";
  const checks = { mode: "ci", origin: origin("ci", "local", { set: "agent" }), folders: [] };
  const folders = { app: "local", site: null };
  const checksNow = () => {
    checks.origin = checks.mode === "local" ? origin("local", "local") : origin(checks.mode, "local", { set: "agent" });
    checks.folders = Object.entries(folders).map(([folder, own]) => ({
      folder, mode: own ?? checks.mode, origin: own ? origin(own, checks.mode, { set: "folder", from: CHECKS }) : origin(checks.mode, checks.mode, { from: CHECKS }),
    }));
    return checks;
  };
  answer("GET /api/plans/checks", checksNow);
  answer("PUT /api/plans/checks", (body) => {
    if (body.folder) folders[body.folder] = body.mode;
    else checks.mode = body.mode;
    return checksNow();
  });
  answer("POST /api/plans/checks/reset", (body) => {
    if (body.folder) folders[body.folder] = null;
    else checks.mode = "local";
    return checksNow();
  });
  // alice, another person's peer, may run 10 tasks an hour in data and app, over the 5 and data
  // its kind gets; the rest is its default.
  const grants = { tasks_per_hour: 10, access: "workspace-write", shares: ["data", "app"], can_upgrade: false, can_control: false };
  const defaults = { tasks_per_hour: 5, access: "workspace-write", shares: ["data"], can_upgrade: false, can_control: false };
  const trustOrigins = () => Object.fromEntries(Object.keys(grants).map((key) => [key,
    JSON.stringify(grants[key]) === JSON.stringify(defaults[key]) ? origin(grants[key], defaults[key]) : origin(grants[key], defaults[key], { set: "peer" })]));
  sandbox.state.trusted = [{ name: "alice", id: "a1", can_delegate: true, other_person: true, ...grants, origins: trustOrigins() }];
  answer("POST /api/trust/a1/reset", (body) => {
    grants[body.setting] = defaults[body.setting];
    return { name: "alice", origins: trustOrigins() };
  });
  // The review handler practises reviews, its default, but asks in ada/app; it approves
  // automatically, over its default ask, but only practises in octo/app.
  const OTHERS = "the policy for other repositories";
  const policies = { review: { policy: "practice", repos: { "github.com/ada/app": "ask" } }, approve: { policy: "auto", repos: { "github.com/octo/app": "practice" } } };
  const policyDefaults = { review: "practice", approve: "ask" };
  const handlers = () => ({
    handlers: [{
      kind: "review", about: "Someone asks you to review a pull request", on: true, auto: "away",
      actions: plain(policies), about_shown: "Someone asks you to review a pull request",
      budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 },
      policy_origins: Object.entries(policies).map(([action, p]) => ({
        action,
        policy: p.policy === policyDefaults[action] ? origin(p.policy, p.policy) : origin(p.policy, policyDefaults[action], { set: "handler" }),
        repos: Object.entries(p.repos).map(([repo, own]) => ({ repo, origin: origin(own, p.policy, { set: "repository", from: OTHERS }) })),
      })),
    }],
    actions: [
      { action: "review", about: "comment on or review a pull request, in its threads", policy: "practice" },
      { action: "approve", about: "approve a pull request", policy: "ask" },
    ],
    policies: ["off", "practice", "ask", "auto"], builtins: [], auto_approvals_forbidden_by: null,
  });
  answer("GET /api/inbox/actions", handlers);
  answer("POST /api/inbox/actions/review/reset", (body) => {
    if (body.repo) delete policies[body.action].repos[body.repo];
    else policies[body.action].policy = policyDefaults[body.action];
    return { handler: handlers().handlers[0], notice: "", handlers: handlers() };
  });
  S.initSettings(win);
  await loadAll();
  // The allowlist as its section draws it: with its peers' Pause, waiting for none.
  run(statement("const peerPausePending"), "app.js");
  const text = (n) => clean(n.textContent);
  const reset = (n) => n.querySelector("[data-reset]");

  // Each says in words where its value comes from: set for its level, then what Reset gives it,
  // marked Modified; inherited, from the setting named; or its default.
  go("#settings/folders");
  assert.equal(text($("#plan-checks-origin")), "ModifiedSet for this agent · default: on the workerReset");
  assert.equal($("#plan-checks-origin .badge").textContent, "Modified");
  const folderRows = () => $("#plan-checks-folder-list").querySelectorAll("li");
  assert.deepEqual(folderRows().map((li) => li.getAttribute("data-folder")), ["app", "site"]);
  assert.ok(shown($("#plan-checks-folder-list")));
  let [app, site] = folderRows();
  assert.equal(text(app.querySelector(".setting-origin")), `ModifiedSet for this folder · inherits from ${CHECKS}: left to CIReset`);
  assert.equal(text(site.querySelector(".setting-origin")), `Inherited from ${CHECKS}`);
  assert.equal(reset(site), null, "an inherited value has nothing to reset");
  assert.equal(reset(app).getAttribute("aria-label"), `Reset ${CHECKS} for app`);
  assert.equal(nowValue("ci-checks"), "Left to the pull request's CI · app: on the worker");

  // A folder's menu sets that folder's own; its Reset makes it inherit again, at once (where
  // checks run gives no one more power), with focus on its menu.
  site.querySelector("button").focus();
  let sent = await writes(() => fire($("#plan-checks-folder-site-menu").querySelectorAll("button").find((b) => words(b).startsWith("On the worker")), "click"));
  assert.deepEqual(plain(sent), [{ method: "PUT", path: "/api/plans/checks", body: { mode: "local", folder: "site" } }]);
  [app, site] = folderRows();
  assert.equal(text(site.querySelector(".setting-origin")), `ModifiedSet for this folder · inherits from ${CHECKS}: left to CIReset`);
  assert.equal(document.activeElement, $("#plan-checks-folder-site"));
  reset(app).focus();
  sent = await writes(() => fire(reset(app), "click"));
  assert.deepEqual(plain(sent), [{ method: "POST", path: "/api/plans/checks/reset", body: { folder: "app" } }]);
  assert.ok(!$("#confirm-dialog").open, "nothing asks first");
  [app] = folderRows();
  assert.equal(text(app.querySelector(".setting-origin")), `Inherited from ${CHECKS}`);
  assert.equal(document.activeElement, $("#plan-checks-folder-app"), "focus goes to the folder's menu");
  // Where CI's checks run's own Reset gives it its default.
  sent = await writes(() => fire(reset($("#plan-checks-origin")), "click"));
  assert.deepEqual(plain(sent), [{ method: "POST", path: "/api/plans/checks/reset", body: {} }]);
  assert.equal(text($("#plan-checks-origin")), "Default: on the worker");
  assert.equal($("#plan-checks").textContent, "CI's checks: on the worker");
  assert.equal(document.activeElement, $("#plan-checks"));

  // The allowlist: a peer's Details list each of its grants, its default for its kind of peer or
  // set for it.
  go("#settings/peers");
  sandbox.drawTrustList();
  await fire($("#trust-details-toggle-a1"), "click");
  const grantRows = () => $("#trust-list").querySelectorAll("li[data-grant]");
  const grantOf = (key) => grantRows().find((li) => li.getAttribute("data-grant") === key);
  assert.deepEqual(grantRows().map((li) => text(li)), [
    "Tasks an hour: 10ModifiedSet for this peer · default: 5Reset",
    "Access: Edit filesDefault: Edit files",
    "Folders: data, appModifiedSet for this peer · default: dataReset",
    "May upgrade this agent: noDefault: no",
    "May control this agent: noDefault: no",
  ]);
  assert.equal(reset(grantOf("tasks_per_hour")).getAttribute("aria-label"), "Reset tasks an hour for alice");
  // Reset lowers what it may do: applied at once, the grant's line keeps the focus.
  reset(grantOf("shares")).focus();
  sent = await writes(() => fire(reset(grantOf("shares")), "click"));
  assert.ok(!$("#confirm-dialog").open, "lowering asks nothing");
  assert.deepEqual(plain(sent), [{ method: "POST", path: "/api/trust/a1/reset", body: { setting: "shares" } }]);
  assert.equal(text(grantOf("shares")), "Folders: dataDefault: data");
  assert.equal(document.activeElement, grantOf("shares"));
  assert.deepEqual(plain(sandbox.state.trusted[0].shares), ["data"]);
  // One that gives more than you set asks first, naming the effect; Cancel sends nothing.
  grants.tasks_per_hour = 2;
  sandbox.state.trusted[0].origins = trustOrigins();
  sandbox.drawTrustList();
  sent = writes(() => fire(reset(grantOf("tasks_per_hour")), "click"));
  await tick();
  assert.ok(words($("#confirm-dialog")).includes("Reset tasks an hour for alice?"));
  assert.ok(words($("#confirm-dialog")).includes("tasks an hour 5, more than the 2 you set"));
  confirmWith(false);
  assert.deepEqual(plain(await sent), []);
  sent = writes(() => fire(reset(grantOf("tasks_per_hour")), "click"));
  await tick();
  confirmWith(true);
  assert.deepEqual(plain(await sent), [{ method: "POST", path: "/api/trust/a1/reset", body: { setting: "tasks_per_hour" } }]);
  assert.equal(text(grantOf("tasks_per_hour")), "Tasks an hour: 5Default: 5");

  // An Inbox handler's policies: for other repositories, its default or set for the handler;
  // each repository's own, set for it over that policy.
  go("#settings/inbox");
  const policyRows = () => $("#inbox-handlers").querySelectorAll("li[data-origin-key]");
  const policyOf = (key) => policyRows().find((li) => li.getAttribute("data-origin-key") === key);
  assert.deepEqual(policyRows().map((li) => text(li)), [
    "Review: practiceDefault: practice",
    `Review in github.com/ada/app: askModifiedSet for this repository · inherits from ${OTHERS}: practiceReset`,
    "Approve: autoModifiedSet for this handler · default: askReset",
    `Approve in github.com/octo/app: practiceModifiedSet for this repository · inherits from ${OTHERS}: autoReset`,
  ]);
  assert.equal(reset(policyOf("approve")).getAttribute("aria-label"), "Reset Approve's policy for review");
  // Lowering approve to its default ask applies at once.
  reset(policyOf("approve")).focus();
  sent = await writes(() => fire(reset(policyOf("approve")), "click"));
  assert.ok(!$("#confirm-dialog").open);
  assert.deepEqual(plain(sent), [{ method: "POST", path: "/api/inbox/actions/review/reset", body: { action: "approve" } }]);
  assert.equal(text(policyOf("approve")), "Approve: askDefault: ask");
  assert.equal(document.activeElement, policyOf("approve"));
  // octo/app's practice would take ask: raising it asks first; then the repository's line goes,
  // and focus goes to its action's.
  sent = writes(() => fire(reset(policyOf("approve github.com/octo/app")), "click"));
  await tick();
  assert.ok(words($("#confirm-dialog")).includes("Reset Approve in github.com/octo/app to ask?"));
  confirmWith(true);
  assert.deepEqual(plain(await sent), [{ method: "POST", path: "/api/inbox/actions/review/reset", body: { action: "approve", repo: "github.com/octo/app" } }]);
  assert.equal(policyOf("approve github.com/octo/app"), undefined);
  assert.equal(document.activeElement, policyOf("approve"));

  // Modified only shows the settings with a modified value, and says how many.
  grants.tasks_per_hour = 8;
  sandbox.state.trusted[0].origins = trustOrigins();
  sandbox.drawTrustList();
  folders.site = "ci";
  await sandbox.loadPlanSettings();
  const modified = $("#settings-modified");
  const status = $("#settings-search-status");
  assert.equal(modified.getAttribute("aria-describedby"), "settings-modified-hint");
  modified.checked = true;
  await fire(modified, "change");
  const visible = () => S.SETTINGS.map((s) => s.id).filter((id) => {
    const box = $(`[data-setting="${id}"]`);
    return box && shown(box);
  });
  assert.deepEqual(plain(visible()), ["allowlist", "ci-checks", "approval-messages", "inbox-actions"]);
  assert.equal(status.textContent, "4 modified settings");
  // With a search, only the modified ones it finds.
  const search = $("#settings-search");
  search.value = "CI's checks";
  await fire(search, "input");
  assert.equal(status.textContent, "1 modified setting matches “CI's checks”");
  search.value = "budget";
  await fire(search, "input");
  assert.equal(status.textContent, "No modified setting matches “budget”. Try another word, or clear the search.");
  search.value = "";
  await fire(search, "input");
  // A Reset keeps its card shown, with the focus, until the filter applies again.
  await fire(reset(policyOf("review github.com/ada/app")), "click");
  await fire(reset($("#plan-checks-folder-list")), "click");
  // Each value of the messages to code owners has its own (#4783).
  const messages = answers.get("GET /api/approval-messages").repos[0];
  answer("PUT /api/approval-messages", ({ repo, ...change }) => {
    assert.equal(repo, messages.repo);
    for (const [name, value] of Object.entries(change)) {
      assert.equal(value, null);
      const { fallback } = messages.origins[name];
      messages.origins[name] = { value: fallback, source: "default", fallback, modified: false };
      messages[name] = fallback;
    }
    return { ...messages, warnings: [], unknown: null };
  });
  sent = await writes(async () => {
    for (let n = 0; n < 2; n += 1) await fire(reset($("#approval-messages")), "click");
  });
  assert.deepEqual(plain(sent.map((r) => r.body)), [{ repo: messages.repo, on: null }, { repo: messages.repo, channel: null }]);
  assert.equal(reset($("#approval-messages")), null);
  reset(grantOf("tasks_per_hour")).focus();
  await fire(reset(grantOf("tasks_per_hour")), "click");
  assert.ok(!$("#confirm-dialog").open, "8 tasks an hour back to 5 asks nothing");
  assert.deepEqual(plain(visible()), ["allowlist", "ci-checks", "approval-messages", "inbox-actions"]);
  assert.equal(document.activeElement, grantOf("tasks_per_hour"));
  modified.checked = false;
  await fire(modified, "change");
  modified.checked = true;
  await fire(modified, "change");
  assert.equal(status.textContent, "No setting is modified: each takes its default or what it inherits.");
  for (const section of S.SETTINGS_SECTIONS) assert.ok($(`#settings-${section.id}`).hidden, section.id);
  // A section's link clears it, as it clears a search.
  go("#settings/agent");
  assert.ok(!modified.checked);
  assert.equal(status.textContent, "");
  assert.ok(!$("#settings-agent").hidden);
}

// ---------- GitHub events ----------
async function eventsCases() {
  S.initSettings(win);
  await loadAll();
  const repoAccounts = answers.get("GET /api/repo-accounts");
  answer("GET /api/repo-accounts", {
    default: null, hosts: [], repos: [], trackers: [], events: [], state_at_ms: null, state_refreshing: true,
  });
  go("#settings/github");
  await tick();
  for (const id of ["repo-accounts", "repo-trackers", "github-events"]) {
    assert.equal(words($(`#${id}`)), "Loading…");
  }
  const reads = requests.length;
  sandbox.applyEvent({ type: "repo-accounts", accounts: repoAccounts });
  await tick();
  assert.equal(requests.length, reads, "the refresh brings its snapshot without a second GET");
  // In GitHub and the tracker, after Repository trackers, from what /api/repo-accounts gives
  // as the page opens.
  const box = $('[data-setting="github-events"]');
  assert.ok($("#settings-github").contains(box) && shown(box));
  assert.equal(box.previousElementSibling, $('[data-setting="repo-trackers"]'), "after Repository trackers");
  assert.equal(words($("#github-events-h")), "GitHub events");
  assert.equal(nowValue("github-events"), "1 of 2 repositories listening");
  assert.deepEqual(plain(S.settingsFind("webhook")), ["github-events"]);
  const rows = $("#github-events").querySelectorAll("li.repo-settings-row");
  assert.deepEqual(rows.map((r) => r.getAttribute("data-repo")), ["github.com/ada/app", "github.com/octo/app"]);
  assert.equal($("#github-events ul").getAttribute("aria-labelledby"), "github-events-h");
  const text = (n) => clean(n.textContent);

  // A repository that listens: since when, and how many of each event it heard.
  const [looks, listens] = rows;
  assert.equal(text(listens.querySelector(".badge")), "Listening");
  assert.ok(listens.querySelector(".badge").className.includes("ok"));
  assert.equal(text(listens.querySelector(".repo-events-detail")),
    `Since ${new Date(Date.UTC(2026, 11, 15, 9)).toISOString()}. Its parts still look every 5 to 10 minutes, in case an event is missed.`
    + "Heard 4 events: check_suite (3), pull_request (1)");
  assert.deepEqual(listens.querySelectorAll("code").map((c) => c.textContent), ["check_suite", "pull_request"]);

  // One that looks says why, with the command that installs gh's webhook extension, each of its
  // words kept whole on one line (#1676).
  assert.equal(text(looks.querySelector(".badge")), "Looking");
  assert.ok(looks.querySelector(".badge").className.includes("warn"));
  assert.equal(text(looks.querySelector(".repo-events-detail")),
    "Its parts look every minute instead, as gh has no webhook extension.To listen, run gh extension install cli/gh-webhook on this computer.");
  const install = looks.querySelector("code");
  assert.equal(install.textContent, "gh extension install cli/gh-webhook");
  assert.deepEqual(install.children.map((w) => [w.className, w.textContent]), [["whole-word", "cli/gh-webhook"]]);

  // A dropped one says so with gh's words, and offers no command; nothing heard yet says so.
  answer("GET /api/repo-accounts", {
    ...repoAccounts,
    events: [
      { repo: "github.com/ada/app", state: "listening", since: Date.UTC(2026, 11, 15, 10) / 1000, heard: {}, holders: 1, reconnects: 2 },
      { repo: "github.com/octo/app", state: "looking", why: "disconnected", detail: "gh webhook forward exited: connection reset",
        says: "its subscription ended, and it connects again soon", holders: 2, reconnects: 1 },
    ],
  });
  await sandbox.loadRepoAccounts();
  S.settingsRefresh();
  const [heardNone, dropped] = $("#github-events").querySelectorAll("li.repo-settings-row");
  assert.match(text(heardNone), /Listening.*No event heard yet\.$/);
  assert.equal(text(dropped.querySelector(".repo-events-detail")),
    "Its parts look every minute instead, as its subscription ended, and it connects again soon.Details: gh webhook forward exited: connection reset");
  assert.equal(dropped.querySelector("code"), null, "no command for a drop");
  assert.equal(nowValue("github-events"), "1 of 2 repositories listening");

  // No subscription now, and an agent that doesn't report them, each say so.
  answer("GET /api/repo-accounts", { ...repoAccounts, events: [] });
  await sandbox.loadRepoAccounts();
  S.settingsRefresh();
  assert.match(text($("#github-events")), /^No repository needs one now: a repository's subscription starts when/);
  assert.equal(nowValue("github-events"), "No repository needs one now");
  const { events: _, ...older } = repoAccounts;
  answer("GET /api/repo-accounts", older);
  await sandbox.loadRepoAccounts();
  S.settingsRefresh();
  assert.equal(text($("#github-events")), "This agent doesn't say whether it hears GitHub events: its parts look every minute.");
  assert.equal(nowValue("github-events"), "Not reported by this agent");
  // A read that fails keeps what loaded, as the other repository cards do, with no toast.
  answer("GET /api/repo-accounts", () => {
    throw new Error("profile.json can't be read");
  });
  await sandbox.loadRepoAccounts();
  S.settingsRefresh();
  assert.equal(text($("#github-events")), "This agent doesn't say whether it hears GitHub events: its parts look every minute.");
  answer("GET /api/repo-accounts", repoAccounts);
  assert.deepEqual(toasts.filter((t) => t.kind === "error"), [], "no toast: the card says it");
}

// ---------- settings history (#2622) ----------
async function historyCases() {
  // Times as stamp() says them: today's, yesterday's at 09:00, and one of ten days ago.
  const today = Date.now();
  const day = new Date(today - 86_400_000);
  const yesterday = new Date(day.getFullYear(), day.getMonth(), day.getDate(), 9).getTime();
  const older = today - 10 * 86_400_000;
  const stamps = { [today]: "10:30", [yesterday]: "Yesterday, 09:00", [older]: "Nov 18, 09:00" };
  sandbox.stamp = (ms) => stamps[ms] ?? new Date(ms).toISOString();
  const change = (id, at_ms, by_shown, via_shown, before, after, more = {}) => ({
    id, at_ms, by_shown, via_shown, before, after, restores: null, restorable: false, why_not: null, ...more,
  });
  const policies = (policy) => ({ actions: { review: { policy } }, auto: "away" });
  const later = "it was changed again since, by you (web UI): restore that change first";
  const handler = {
    setting: "handler.review.policies", label: "Inbox handler review: policies", changes: [
      change(7, yesterday, "you", "web UI", policies("ask"), policies("practice"), { restorable: true }),
      change(3, older, "you", "CLI", null, policies("ask"), { why_not: later }),
    ],
  };
  const standin = [
    { setting: "standin.away_message", label: "Stand-in: away message", changes: [
      change(5, today, "you", "CLI", "Out today.", "Back on Monday.", { restorable: true })] },
    { setting: "standin.label", label: "Stand-in: label", changes: [
      change(2, older, "Proofkin", "automatic", null, "Ada's stand-in", { restorable: true })] },
  ];
  const peer = {
    setting: "peer.a1", label: "Allowlist: alice", changes: [
      change(6, older, "laptop", "peer", { name: "alice", access: "read-only", tasks_per_hour: 20 },
        { name: "alice", access: "workspace-write", tasks_per_hour: 20 }, { restorable: true })],
  };
  let history = { keep: 20, settings: [handler, ...standin, peer] };
  answer("GET /api/settings/history", () => history);
  const reads = () => requests.filter((r) => r.method === "GET" && r.path === "/api/settings/history").length;

  // Read as the page opens: each card's last change, in words, with History… named for it.
  S.initSettings(win);
  await loadAll();
  assert.equal(reads(), 0, "read only once a section with history opens");
  go("#settings/inbox");
  await tick();
  await tick();
  assert.equal(reads(), 1);
  const card = () => $('#inbox-handlers [data-handler="review"]');
  const line = card().querySelector(".settings-history-line");
  assert.ok(shown(line));
  assert.equal(words(line.querySelector(".settings-history-when")), "Changed by you yesterday, 09:00 · web UI");
  const opener = line.querySelector("[data-history-open]");
  assert.equal(opener.textContent, "History…");
  assert.equal(opener.getAttribute("aria-label"), "History… of the handler review's policies", "its name holds its words");
  // The stand-in's line is its settings' newest change, named.
  assert.ok(!$("#standin-history").hidden);
  assert.equal(words($("#standin-history .settings-history-when")), "Away message changed by you at 10:30 · CLI");
  // A peer's open Details, drawn again, keep its line.
  run(statement("const peerPausePending ="), "app.js");
  sandbox.drawTrustList();
  await fire($("#trust-details-toggle-a1"), "click");
  sandbox.drawTrustList();
  assert.equal(words($("#trust-list .settings-history-line .settings-history-when")), "Changed by laptop on Nov 18, 09:00 · peer");
  assert.equal($("#trust-list [data-history-open]").getAttribute("aria-label"), "History… of alice's allowlist entry");

  // A card that draws the same reads nothing; one that draws a change reads the history again
  // on the page's next tick.
  await S.loadInboxHandlers();
  sandbox.settingsTick();
  await tick();
  assert.equal(reads(), 1, "nothing changed");
  const handlers = answers.get("GET /api/inbox/actions");
  const changed = { ...handlers, handlers: [{ ...handlers.handlers[0], actions: { review: { policy: "ask" } } }] };
  answer("GET /api/inbox/actions", changed);
  await S.loadInboxHandlers();
  sandbox.settingsTick();
  await tick();
  assert.equal(reads(), 2, "read again once a card drew a change");
  sandbox.settingsTick();
  await tick();
  assert.equal(reads(), 2, "only once");
  // A read a card's change asked for that fails is tried again on the next tick, until it reads.
  answer("GET /api/settings/history", () => {
    throw Object.assign(new Error("unavailable"), { status: 503, body: { error: "unavailable" } });
  });
  answer("GET /api/inbox/actions", handlers);
  await S.loadInboxHandlers();
  sandbox.settingsTick();
  await tick();
  assert.equal(reads(), 3);
  answer("GET /api/settings/history", () => history);
  sandbox.settingsTick();
  await tick();
  assert.equal(reads(), 4, "tried again");
  sandbox.settingsTick();
  await tick();
  assert.equal(reads(), 4, "only until it reads");

  // History… lists the setting's changes newest first, with what each changed: Restore previous
  // value only on the one that still holds; the other says why not.
  const dialog = $("#settings-history-dialog");
  await fire(card().querySelector("[data-history-open]"), "click");
  await tick();
  assert.ok(dialog.open);
  assert.equal(words($("#settings-history-h")), "History of the handler review's policies");
  assert.equal(document.activeElement, $("#settings-history-h"));
  assert.match(words($("#settings-history-desc")), /^Its last 20 changes, newest first\./);
  assert.equal($("#settings-history-error").textContent, "");
  assert.match(read("app.css"), /#settings-history-error:empty\s*\{\s*display:\s*none;/,
    "the empty alert takes no space between the description and the first change");
  let items = $("#settings-history-list").children;
  assert.deepEqual(items.map((li) => words(li.querySelector(".settings-history-who"))),
    ["Changed by you yesterday, 09:00 · web UI", "Changed by you on Nov 18, 09:00 · CLI"]);
  assert.deepEqual(items[0].querySelectorAll(".settings-history-value").map(words),
    ["Review: from ask to practice"]);
  assert.deepEqual(items[1].querySelectorAll(".settings-history-value").map(words),
    ["Review: added at ask", "Auto actions act: from Not set to only while you're away"]);
  const restore = items[0].querySelector("[data-history-restore]");
  assert.equal(restore.textContent, "Restore previous value");
  assert.equal(restore.getAttribute("aria-describedby"), items[0].querySelector(".settings-history-who").id);
  assert.equal(items[1].querySelector("button"), null, "not offered where it no longer holds");
  assert.equal(words(items[1].querySelector(".settings-history-why")), `Can't be restored: ${later}.`);

  // Restore: busy while it runs, keeping its focus, then the list and the card show it.
  const restored = {
    ...handler, changes: [
      change(8, today, "you", "web UI", policies("practice"), policies("ask"), { restores: 7, restorable: true }),
      { ...handler.changes[0], restorable: false, why_not: later },
      handler.changes[1],
    ],
  };
  answer("POST /api/settings/history/restore", () => {
    history = { keep: 20, settings: [restored, ...standin, peer] };
    return { keep: 20, settings: [restored] };
  });
  restore.focus();
  // Its earlier policies do more than now: it asks first, naming what they do, and Cancel sends
  // nothing.
  const cancelled = await writes(async () => {
    const asked = fire(restore, "click");
    await tick();
    assert.match(words($("#confirm-dialog")), /Restore the handler review's earlier policies\?.*Review at ask, not practice\./);
    confirmWith(false);
    await asked;
  });
  assert.deepEqual(cancelled, [], "Cancel sends nothing");
  assert.equal(document.activeElement, restore);
  const hold = holdAnswers();
  const restoring = fire(restore, "click");
  await tick();
  confirmWith(true);
  await tick();
  assert.deepEqual([restore.textContent, restore.getAttribute("aria-disabled"), restore.disabled], ["Restoring…", "true", false]);
  assert.equal(document.activeElement, restore);
  await fire(restore, "click");
  assert.deepEqual(hold.asked, ["POST /api/settings/history/restore"], "a second click sends nothing");
  const sent = await writes(async () => {
    hold.release();
    await restoring;
  });
  assert.deepEqual(sent, [{ method: "POST", path: "/api/settings/history/restore", body: { setting: "handler.review.policies", change: 7, confirm: false } }]);
  await tick();
  items = $("#settings-history-list").children;
  assert.equal(words(items[0].querySelector(".settings-history-who")), "Restored by you at 10:30 · web UI");
  assert.equal(items[1].querySelector("button"), null, "the restored change no longer holds");
  assert.equal(toasts.at(-1).text, "Restored the previous value of Inbox handler review: policies");
  assert.equal(document.activeElement, $("#settings-history-h"));
  assert.equal(requests.at(-1).path, "/api/inbox/actions", "the handlers are read again");
  assert.equal(words(card().querySelector(".settings-history-when")), "Restored by you at 10:30 · web UI");

  // Close closes it, the focus back on History…, its card drawn again meanwhile.
  document.scrolledTo = null;
  await fire($("#settings-history-close"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, card().querySelector("[data-history-open]"));
  assert.equal(document.scrolledTo, null, "the page behind it stays where it was (#4551)");

  // The stand-in's History… lists each of its settings' changes, newest first, by name.
  const standinOpener = $("#standin-history [data-history-open]");
  await fire(standinOpener, "click");
  await tick();
  assert.equal(words($("#settings-history-h")), "History of the stand-in's settings");
  assert.match(words($("#settings-history-desc")), /^Its last 20 changes of each setting, newest first\./);
  items = $("#settings-history-list").children;
  assert.deepEqual(items.map((li) => words(li.querySelector(".settings-history-who"))),
    ["Away message changed by you at 10:30 · CLI", "Label changed by Proofkin on Nov 18, 09:00 · automatic"]);
  assert.deepEqual(items[0].querySelectorAll(".settings-history-value").map(words), ["Before: Out today.", "After: Back on Monday."]);
  // A refusal shows in the dialog in the agent's words, and the list, read again, says why.
  const since = "the setting holds another value than this change set: it was changed since";
  answer("POST /api/settings/history/restore", () => {
    history = { keep: 20, settings: [restored, { ...standin[0], changes: [{ ...standin[0].changes[0], restorable: false, why_not: since }] }, standin[1], peer] };
    throw Object.assign(new Error(since), { status: 409, body: { error: since } });
  });
  const before = toasts.length;
  const refused = items[0].querySelector("[data-history-restore]");
  refused.focus();
  await fire(refused, "click");
  await tick();
  assert.equal(words($("#settings-history-error")), since);
  items = $("#settings-history-list").children;
  assert.equal(items[0].querySelector("button"), null);
  assert.equal(words(items[0].querySelector(".settings-history-why")), `Can't be restored: ${since}.`);
  assert.equal(document.activeElement, $("#settings-history-h"), "its button gone, the focus goes to the heading");
  assert.equal(toasts.length, before, "no toast: the dialog says it");
  // Escape closes it.
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, standinOpener);

  // A peer's restore that lets another person's peer act as you asks first, then sends it
  // confirmed; the error of a try before is gone.
  sandbox.drawTrustList();
  await fire($("#trust-list [data-history-open]"), "click");
  await tick();
  assert.equal(words($("#settings-history-error")), "");
  items = $("#settings-history-list").children;
  assert.deepEqual(items[0].querySelectorAll(".settings-history-value").map(words), ["Access: from read-only to workspace-write"]);
  const bodies = [];
  answer("POST /api/settings/history/restore", (body) => {
    bodies.push(body);
    if (!body.confirm) {
      throw Object.assign(new Error("confirm"), { status: 409, body: { error: "confirm", confirm: ["alice gets your Work IQ"] } });
    }
    return { keep: 20, settings: [{ ...peer, changes: [change(9, today, "you", "web UI", peer.changes[0].after, peer.changes[0].before, { restores: 6, restorable: true }), peer.changes[0]] }] };
  });
  const asking = fire(items[0].querySelector("[data-history-restore]"), "click");
  await tick();
  await tick();
  assert.match(words($("#confirm-dialog")), /alice gets your Work IQ/);
  confirmWith(true);
  await asking;
  assert.deepEqual(plain(bodies), [{ setting: "peer.a1", change: 6, confirm: false }, { setting: "peer.a1", change: 6, confirm: true }]);
  assert.equal(words($("#settings-history-list").children[0].querySelector(".settings-history-who")), "Restored by you at 10:30 · web UI");
  await fire($("#settings-history-close"), "click");

  // Restoring a peer's addition removes it: it asks first, as Remove does, and Cancel sends
  // nothing.
  const added = { setting: "peer.b2", label: "Allowlist: bob", changes: [
    change(10, today, "you", "web UI", null, { name: "bob", access: "read-only" }, { restorable: true })] };
  history = { keep: 20, settings: [restored, ...standin, peer, added] };
  await sandbox.openSettingsHistory("peer.b2", "bob's allowlist entry", $("#trust-list [data-history-open]"));
  const removal = $("#settings-history-list").children[0].querySelector("[data-history-restore]");
  removal.focus();
  const kept = await writes(async () => {
    const asked = fire(removal, "click");
    await tick();
    assert.match(words($("#confirm-dialog")), /Remove bob from the allowlist\?/);
    confirmWith(false);
    await asked;
  });
  assert.deepEqual(kept, [], "Cancel sends nothing");
  await fire($("#settings-history-close"), "click");

  // A chat settings change refreshes both memory cards' histories, even when only Chat is open.
  go("#settings/chat");
  const light = { provider: "copilot", model: "tiny", labels: ["General"] };
  const model = { setting: "chat.memory_model", label: "Chat: memory model", changes: [
    change(11, today, "you", "web UI", null, light, { restorable: true })] };
  const limit = { setting: "chat.memory_chars", label: "Chat: memory size limit", changes: [
    change(12, yesterday, "you", "web UI", null, 800, { restorable: true })] };
  history.settings.push(model, limit);
  const chatSettings = answers.get("GET /api/chat/settings");
  Object.assign(chatSettings.settings, { memory_model: light, memory_chars: 800 });
  await S.loadChatSettings();
  sandbox.settingsTick();
  await tick();
  assert.equal(words($('#settings-chat [data-history="chat.memory_chars"] .settings-history-when')),
    "Changed by you yesterday, 09:00 · web UI");
  await fire($('#settings-chat [data-history="chat.memory_model"] [data-history-open]'), "click");
  assert.equal(words($("#settings-history-h")), "History of the chat memory model");
  assert.match(words($("#settings-history-list")), /Labels: added General/);
  answer("POST /api/settings/history/restore", (body) => {
    assert.equal(body.setting, "chat.memory_model");
    assert.equal(body.change, 11);
    chatSettings.settings.memory_model = null;
    return { keep: 20, settings: [{ ...model, changes: [
      change(13, today, "you", "web UI", light, null, { restores: 11, restorable: true })] }] };
  });
  await fire($("#settings-history-list [data-history-restore]"), "click");
  await tick();
  assert.equal(nowValue("chat-memory-model"), "Off");
  assert.equal(nowValue("chat-memory-chars"), "800 characters");
  assert.ok($("#chat-memory-off").hidden);
  await fire($("#settings-history-close"), "click");

  // Saving the default over an unset limit draws the same value, yet its change shows.
  chatSettings.settings.memory_chars = 2000;
  await S.loadChatSettings();
  sandbox.settingsTick();
  await tick();
  answer("POST /api/chat/settings", (body) => {
    assert.deepEqual(plain(body), { memory_chars: 2000 });
    limit.changes.unshift(change(14, today, "you", "web UI", null, 2000, { restorable: true }));
    return { settings: { ...chatSettings.settings }, limits: chatSettings.limits, deleted: [] };
  });
  await fire($("#chat-memory-chars-change"), "click");
  await fire($("#chat-memory-chars-form"), "submit");
  sandbox.settingsTick();
  await tick();
  assert.equal(words($('#settings-chat [data-history="chat.memory_chars"] .settings-history-when')),
    "Changed by you at 10:30 · web UI");

  // An explicit policy disappeared even though the action's own policy is the same (#3790).
  const repo = "corp.ghe.com/acme/App";
  const file = "File an issue or work item";
  const own = { policy: "auto", repos: { [repo]: "auto" } };
  const work = { auto: "away", actions: { reply: own, comment: { policy: "practice" }, file: own } };
  const inherited = { ...work, actions: { ...work.actions, file: { policy: "auto" } } };
  const workItem = { setting: "handler.work-item.policies", label: "Inbox handler work-item: policies", changes: [
    change(12, today, "you", "web UI", work, inherited, { restorable: true }),
    change(11, yesterday, "you", "web UI",
      { auto: "always", actions: { reply: own, file: { policy: "ask" }, review: { policy: "auto" } } },
      work, { why_not: later }),
  ] };
  history = { keep: 20, settings: [workItem] };
  await sandbox.openSettingsHistory(workItem.setting, "the handler work-item's policies", opener);
  const visibleLines = (li) => li.querySelectorAll(".settings-history-value").filter(shown).map(words);
  items = $("#settings-history-list").children;
  assert.deepEqual(visibleLines(items[0]), [`${file} in ${repo}: from auto to the action's setting (auto)`]);
  assert.deepEqual(visibleLines(items[1]), [
    `${file}: from ask to auto`,
    `${file} in ${repo}: from the action's setting (ask) to auto`,
    "Review: removed (was auto)",
    "Comment: added at practice",
    "Auto actions act: from always to only while you're away",
  ]);
  assert.equal(items[1].querySelector("button[aria-expanded]"), null, "five lines need no toggle");
  assert.doesNotMatch(words(dialog), /[{"]/);
  assert.deepEqual(plain(sandbox.settingsHistoryRaises({ setting: workItem.setting, change: workItem.changes[0] })), [],
    "restoring the same effective policy raises nothing");

  // One repository, even if its spelling changed. Restore still warns about the effective
  // policy and when auto acts, not the newly added action.
  const earlier = { auto: "always", actions: { file: { policy: "ask", repos: { [repo.toLowerCase()]: "auto" } } } };
  const current = { auto: "away", actions: {
    file: { policy: "ask", repos: { [repo]: "practice" } }, review: { policy: "practice" },
  } };
  const spelled = { auto: "always", actions: { file: { policy: "ask", repos: { [repo]: "auto" } } } };
  workItem.changes = [
    change(14, today, "you", "web UI", earlier, current, { restorable: true }),
    change(13, yesterday, "you", "CLI", spelled, earlier, { why_not: later }),
  ];
  await sandbox.loadSettingsHistory();
  items = $("#settings-history-list").children;
  assert.deepEqual(visibleLines(items[0]), [
    `${file} in ${repo}: from auto to practice`,
    "Review: added at practice",
    "Auto actions act: from always to only while you're away",
  ]);
  assert.deepEqual(visibleLines(items[1]), [`${file}: repository name changed from ${repo} to ${repo.toLowerCase()}`]);
  const warning = fire(items[0].querySelector("[data-history-restore]"), "click");
  await tick();
  assert.ok(words($("#confirm-dialog")).includes(
    `${file} in ${repo.toLowerCase()} at auto, not practice; its auto actions acting always, not only while you are away.`));
  confirmWith(false);
  await warning;
  await fire($("#settings-history-close"), "click");

  const nested = { setting: "standin.example", label: "Stand-in: example", changes: [
    change(13, today, "you", "web UI",
      { brief: { sources: 3, same: true }, labels: ["General", "Keep"], enabled: false, note: null, daily_limit: 2 },
      { brief: { sources: 5, same: true }, labels: ["Keep", "Finance"], enabled: true, note: "", daily_limit: 4,
        groups: [{ name: 'The "team" {west}' }] }, { restorable: true }),
    change(4, older, "you", "CLI", { groups: [] }, { groups: [{ name: "Very long ".repeat(50) }] }, { why_not: later }),
  ] };
  const labels = { setting: "standin.labels", label: "Stand-in: labels", changes: [
    change(3, older, "you", "CLI", ["General"], ["Finance"], { restorable: true }),
  ] };
  const prefix = 'Use the "support" team for {region}. '.repeat(4);
  const brief = { setting: "standin.brief.chat.1", label: "Stand-in: brief for chat 1", changes: [
    change(2, older, "you", "CLI", `${prefix}Ask Jo.`, `${prefix}Ask Lee.`, { restorable: true }),
  ] };
  history = { keep: 20, settings: [nested, labels, brief] };
  await sandbox.openSettingsHistory("standin.", "the stand-in's settings", standinOpener);
  const entry = () => $("#settings-history-list").children[0];
  const firstFive = ["Brief › Sources: from 3 to 5", "Labels: added Finance; removed General",
    "Enabled: from Off to On", "Note: from Not set to Empty", "Daily limit: from 2 to 4"];
  assert.deepEqual(visibleLines(entry()), firstFive);
  items = $("#settings-history-list").children;
  const [summary] = visibleLines(items[1]);
  assert.match(summary, /^Groups: added Name: Very long .*…$/);
  assert.ok(summary.length < 150, "a complex list item gets a short summary");
  assert.deepEqual(visibleLines(items[2]), ["Labels: added Finance; removed General"]);
  assert.deepEqual(visibleLines(items[3]), [`Before: ${prefix}Ask Jo.`, `After: ${prefix}Ask Lee.`],
    "the owner's text is not rewritten or cut before the difference");
  const toggle = () => entry().querySelector("button[aria-expanded]");
  const pressToggle = async (key) => {
    const button = toggle();
    assert.equal(document.activeElement, button);
    assert.ok(!button.disabled && !button.hasAttribute("tabindex"));
    assert.ok(!(await fire(button, "keydown", { key })).defaultPrevented);
    assert.ok(!(await fire(button, "keyup", { key })).defaultPrevented);
    // The fake page doesn't synthesize a native button's keyboard click.
    await fire(button, "click", { detail: 0 });
    assert.equal(document.activeElement, button);
    const more = document.getElementById(button.getAttribute("aria-controls"));
    assert.equal(button.getAttribute("aria-expanded"), String(!more.hidden));
  };
  assert.equal(toggle().textContent, "Show all 6 changes");
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  toggle().focus();
  await pressToggle("Enter");
  assert.equal(toggle().textContent, "Show fewer changes");
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.deepEqual(visibleLines(entry()), [...firstFive, "Groups: added Name: The 'team' (west)"]);
  assert.doesNotMatch(words(entry()), /[{"]/);
  await sandbox.loadSettingsHistory();
  assert.equal(document.activeElement, toggle());
  assert.equal(visibleLines(entry()).length, 6, "a refresh keeps the change open");
  await pressToggle(" ");
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.deepEqual(visibleLines(entry()), firstFive);
  entry().querySelector("[data-history-restore]").focus();
  await sandbox.loadSettingsHistory();
  assert.equal(document.activeElement, entry().querySelector("[data-history-restore]"), "not the toggle");

  // A field whose own fields are all null still differs from none, and from an empty one.
  const unset = { brief: { sources: null }, same: { note: null } };
  nested.changes = [
    change(23, today, "you", "web UI", { brief: null, same: { note: null } }, unset, { restorable: true }),
    change(22, today, "you", "web UI", unset, { brief: null, same: { note: null } }, { why_not: later }),
    change(21, today, "you", "web UI", { brief: {}, same: { note: null } }, unset, { why_not: later }),
    change(20, today, "you", "web UI", null, { sources: null }, { why_not: later }),
  ];
  history = { keep: 20, settings: [nested] };
  await sandbox.loadSettingsHistory();
  assert.deepEqual($("#settings-history-list").children.map(visibleLines), [
    ["Brief: from Not set to Sources: Not set"],
    ["Brief: from Sources: Not set to Not set"],
    ["Brief: from Empty to Sources: Not set"],
    ["Before: Not set", "After: Sources: Not set"],
  ]);
  await fire($("#settings-history-close"), "click");
}

// ---------- upgrades ----------
async function upgradesCases() {
  S.initSettings(win);
  await loadAll();
  run(statement("const peerPausePending ="), "app.js");
  go("#settings/peers");
  const waited = Date.now() - (3 * 60 + 5) * 60 * 1000;
  const wait = { version: "0.56.24", since_ms: waited, draining: false, now: false, installing: false, steps_left: 1 };
  const step = { kind: "step", plan: 2558, step: "review" };
  const round = { kind: "round", pull_request: 42, url: "https://github.com/ada/app/pull/42", round: "review round 1 of 3" };
  sandbox.state.trusted = [
    { name: "alice", id: "a1", connected: true },
    { name: "bob", id: "b2", connected: true },
    { name: "carol", id: "c3", connected: false },
  ];
  sandbox.state.peers = [
    { name: "alice", id: "a1", upgrade_wait: { ...wait, holds: [step] } },
    { name: "bob", id: "b2", upgrade_wait: { ...wait, draining: true, steps_left: 2, holds: [step, round] } },
  ];
  sandbox.drawTrustList();
  const line = (i) => $("#trust-list").querySelectorAll("li.peer")[i].querySelector(".trust-upgrade-wait");
  const marked = (n) => (n.getAttribute("class") ?? "").split(" ").includes("warn-text");
  assert.equal(words(line(0)), "Waiting 3 h 5 min to upgrade to v0.56.24: step review of plan 2558 runs on it");
  assert.ok(!marked(line(0)));
  assert.equal(words(line(1)),
    "Draining to upgrade to v0.56.24 · 2 steps left · waited 3 h 5 min: step review of plan 2558 and review round 1 of 3 of pull request #42 run on it");
  assert.ok(marked(line(1)), "a draining peer's wait is marked");
  assert.equal(line(2), null, "an offline peer says nothing of a wait");

  // The page's timers move the time it waited on, each second, without drawing the list again.
  sandbox.upgradeWaitTick(line(0), Date.now() + 60 * 60 * 1000);
  assert.equal(words(line(0)), "Waiting 4 h 5 min to upgrade to v0.56.24: step review of plan 2558 runs on it");

  // Its wait ended: the line goes once the list is drawn again.
  sandbox.state.peers[0].upgrade_wait = null;
  sandbox.drawTrustList();
  assert.equal(line(0), null);
}

const cases = {
  sections: sectionsCases, routes: routesCases, "setting-links": settingLinksCases, main: mainCases, link: linkCases, limits: limitsCases, reviews: reviewsCases,
  proposals: proposalsCases, approve: approveCases, "approve-policy": approvePolicyCases, merging: mergingCases,
  held: heldCases, rules: rulesCases, knowledge: knowledgeCases, name: nameCases, "fix-main": fixMainCases, "cancel-plan": cancelPlanCases,
  lessons: lessonsCases, "lessons-repair": lessonsRepairCases, deps: depsCases, releases: releasesCases, dialogs: dialogsCases, devices: devicesCases, busy: busyCases, workers: workersCases, events: eventsCases,
  "standin-try": standinTryCases,
  origins: originsCases,
  history: historyCases,
  upgrades: upgradesCases,
};
cases[part]().then(
  () => console.log(`ok: the Settings page's ${part} cases pass`),
  (err) => {
    console.error(err);
    process.exit(1);
  },
);
