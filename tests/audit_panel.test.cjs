// The audit log (loadAudit in ui/app.js): a delegated sign-off's note, which can run to
// pages, is folded and stays open across reloads; an automatic merge is one, not a peer's
// task, including entries from before it was flagged; and what became of a chat conversation
// (#1744), and a change made from an answer's card in Chat (#1745), are said in the agent's
// words, not read as a peer's task.
const assert = require("node:assert/strict");
const { loadApp, slice } = require("./app-loader.cjs");

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, listener) { this.listeners[name] = listener; }
}
const elements = { "#audit-panel": new Node("section"), "#audit-list": new Node("ul"), "#audit-count": new Node("span") };
let entries = [];
const markdown = [];
const page = loadApp({
  Node,
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  ACCESS_SHORT: { full: "Full", "read-only": "Read only" },
  renderMarkdown: (text) => { markdown.push(text); return new Node("markdown", text); },
  markdownShown: { note: (text) => { markdown.push(text); return new Node("markdown", text); } },
}, slice("const FEED_LINKS = ", "function feedParts("),
slice("// ---------- audit log ----------", "// ---------- composer ----------"));
Object.assign(page, {
  $: (selector) => elements[selector],
  api: async () => ({ enabled: true, entries }),
  stamp: (ms) => `at ${ms}`, duration: (ms) => `${ms} ms`, providerLabel: () => "Copilot",
  usageText: () => "",
  externalLink: (href, text) => Object.assign(new Node("a", text), { href }),
  openRun: () => {},
});

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const items = () => elements["#audit-list"].children;
const signoff = {
  ts_ms: 5, peer: "boss", task_id: 603, provider: "copilot", model: "claude-opus-5.5", outcome: "done",
  access: "read-only", duration_ms: 394000, prompt_chars: 48568, prompt_sha256: "dfffb6ba49".repeat(4),
  origin: "Delegated sign-off review of run 20261201-023341-552dc: asked for changes",
  approval_note: "**What needs to change**\n1. **Run the tests**: only `fmt` and `clippy` ran.",
};
const url = "https://github.com/mcbelton/proofkin/pull/688";
const head = "d6724df6e3f8e19a14d10515b85f5af8833af140";
const merge = {
  ts_ms: 6, peer: "boss", task_id: 724, provider: "copilot", outcome: "done", access: "full",
  duration_ms: 33000, prompt_chars: 125, prompt_sha256: "bdbe542f94".repeat(4), automatic_merge: true,
  origin: `The boss automatically merged ${url} for its owner (step open-pr of run 20261201-221316-979d9, head ${head}, GitHub account mcbelton).`,
};
const task = { ...merge, automatic_merge: undefined, task_id: 9, peer: "worker2", origin: "step fix of run 20261202-000000-00000" };
// A chat conversation archived to make room, as GET /api/audit has it: its id and the agent's
// words, none of a task's fields.
const conversation = {
  ts_ms: 8, conversation: "archived", id: "0123456789abcdef", why: "room",
  conversation_text: "Chat conversation 0123456789abcdef archived to make room for another",
};
// A change made from an answer's card in Chat (#1745), as GET /api/audit has it: its kind, tool,
// path and outcome by the ids of its conversation and action, and the agent's words.
const action = {
  ts_ms: 9, chat_action: "done", kind: "teams_reply", tool: "create_entity", path: "/chats/19:launch@thread.v2/messages",
  conversation: "fedcba9876543210", action: "0123456789abcdef",
  chat_action_text: "Chat action 0123456789abcdef (teams_reply) in conversation fedcba9876543210: create_entity /chats/19:launch@thread.v2/messages, done",
};
// The holds a resumed run carried over (#2454), as GET /api/audit has them: a merge hold and a
// step hold, each naming the run it came from, and its plan when it had one.
const carriedMerge = {
  ts_ms: 10, merge_hold: "hold", by: "you", from: "web_ui", run: "run-2", step: "ship",
  carried: { run: "run-1", plan: 1953 },
};
const carriedStep = {
  ts_ms: 11, merge_hold: "step_hold", by: "you", run: "run-2", step: "ok", carried: { run: "run-1" },
};

async function check() {
  entries = [signoff, merge, { ...merge, automatic_merge: undefined, ts_ms: 7 }, task];
  await page.loadAudit();
  const [review, merged, older, other] = items();

  // The model's note is folded, rendered as Markdown (text only), under the entry's origin.
  const note = find(review, (n) => n.className === "audit-note");
  assert.equal(note.tag, "details");
  assert.equal(note.attrs.open, undefined, "folded at first");
  assert.equal(note.children[0].textContent, "What the model said");
  assert.deepEqual(markdown, [signoff.approval_note]);
  assert.ok(review.textContent.includes(signoff.origin));
  // Opened, it stays open when the log reloads.
  note.open = true;
  note.listeners.toggle();
  await page.loadAudit();
  assert.equal(find(items()[0], (n) => n.className === "audit-note").attrs.open, "");

  // An automatic merge: what happened, its pull request linked in short, its run opening in
  // the page, its head shortened, and no task details.
  for (const entry of [merged, older]) {
    assert.equal(entry.children[0].textContent, "Automatic merge");
    const link = find(entry, (n) => n.tag === "a");
    assert.deepEqual([link.href, link.textContent], [url, "mcbelton/proofkin#688"]);
    assert.equal(find(entry, (n) => n.tag === "button").textContent, "20261201-221316-979d9");
    assert.equal(find(entry, (n) => n.attrs.title === head).textContent, head.slice(0, 10));
    assert.ok(!entry.textContent.includes("Part of"), entry.textContent);
    assert.ok(!entry.textContent.includes("Copilot") && !entry.textContent.includes("chars"), entry.textContent);
  }
  // A peer's task still says what it was part of.
  assert.ok(other.textContent.includes(`Part of ${task.origin} on worker2`), other.textContent);

  // A chat conversation's line, among the tasks: the log loads whole (read as a task, it threw,
  // and the page said so in an error toast each time it loaded its state; #1744).
  entries = [conversation, action, task];
  await page.loadAudit();
  assert.equal(elements["#audit-count"].textContent, "3");
  const [chat, made, after] = items();
  assert.deepEqual(chat.children.map((n) => n.textContent), [conversation.conversation_text, "at 8"]);
  assert.ok(!/chars|Part of|undefined/.test(chat.textContent), chat.textContent);
  // A chat action's line has a conversation's id too: it says what was made, not that a
  // conversation changed.
  assert.deepEqual(made.children.map((n) => n.textContent), [action.chat_action_text, "at 9"]);
  assert.ok(!/chars|Part of|undefined/.test(made.textContent), made.textContent);
  assert.ok(after.textContent.includes(`Part of ${task.origin} on worker2`), after.textContent);

  // A carried hold says it was carried over, from which plan's run; a step hold says so.
  entries = [carriedMerge, carriedStep];
  await page.loadAudit();
  const [mergeHold, stepHold] = items();
  assert.deepEqual(mergeHold.children.map((n) => n.textContent), [
    "Merge held by you from the web UI, carried over from plan 1953's run run-1",
    "at 10 · step ship of run run-2",
  ]);
  assert.deepEqual(stepHold.children.map((n) => n.textContent), [
    "Step held by you, carried over from run run-1",
    "at 11 · step ok of run run-2",
  ]);
  const line = "Plan 3497 starts without waiting (by you, web UI): it waited for plan 3480";
  entries = [{ ts_ms: 12, plan_wait: "start_without_waiting", plan: 3497, plan_wait_text: line }];
  await page.loadAudit();
  assert.deepEqual(items()[0].children.map((n) => n.textContent), [line, "at 12"]);
  // A task branch housekeeping removed (#4182): the agent's words, with why.
  const removed = "Housekeeping removed task branch p2p/boss/1-2 of folder app: its plan's pull request #9 merged 15 days ago; such branches are kept 14 days";
  entries = [{ ts_ms: 13, branch_removed: "p2p/boss/1-2", folder: "app", why: "…", branch_removed_text: removed }];
  await page.loadAudit();
  assert.deepEqual(items()[0].children.map((n) => n.textContent), [removed, "at 13"]);
  // A digital worker's settings its owner changed (#4325): what changed, in the agent's words.
  const edited = "Changed by boss: role cleared; folder desk added";
  entries = [{ ts_ms: 14, worker_edit: ["role cleared", "folder desk added"], worker_edit_text: edited }];
  await page.loadAudit();
  assert.deepEqual(items()[0].children.map((n) => n.textContent), [edited, "at 14"]);
  // A plan or a step paused or resumed (#4359): with where it came from, in the agent's words.
  const paused = "Paused plan 4477 (from the web UI, Tasks page): no step starts until you resume it.";
  entries = [{ ts_ms: 15, plan_pause: "pause", by: "you", from: "web_ui", plan: 4477, run: "run-1", plan_pause_text: paused }];
  await page.loadAudit();
  assert.deepEqual(items()[0].children.map((n) => n.textContent), [paused, "at 15"]);
  console.log("ok: the audit log folds sign-off notes and shows automatic merges as merges, chat conversations and chat actions in words, and carried holds with the run they came from");
}
check().catch((error) => { console.error(error); process.exit(1); });
