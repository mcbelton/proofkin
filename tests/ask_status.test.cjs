// Cases for Chat > Ask an agent's status line while an answer runs (#2757, ui/app/20-chats.js),
// run by tests/ui.rs: one line, updated in place, built from the tool summary the answer's
// progress carries (its category, the queued, running, complete and failed counts, its state)
// and the turn's elapsed time; the responder's progress text where no summary comes, as from an
// older peer. Stop clears it, a finished or failed turn shows none, a turn never shows another's,
// and a narrow window wraps the line between its counts. The turns are app.js's own on the small
// fake page of tests/fake-page.cjs, the agent played by a fake api.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { Element, Node, document, body } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const css = fs.readFileSync(path.join(__dirname, "..", "ui", "app.css"), "utf8");

const feed = document.createElement("div");
feed.setAttribute("id", "ask-feed");
body.append(feed);
const state = { mode: "tasks", tasks: [] };
const chat = { active: "ask", thread: { id: "c1", conversation: null, turns: [] } };
const page = loadApp({ Node, Element, document, state, chat, authLost: false, ICONS: {} });
const deleted = [];
let refuse = null;
const toasts = [];
Object.assign(page, {
  icon: () => null, stamp: () => "now", duration: () => "18s",
  renderMarkdown: (text) => document.createTextNode(text),
  chatMemoryCites: () => false, chatReceiptNode: () => null, chatMemoryCorrectionButton: () => null,
  chatMemoryMarkError: () => null, chatActionsNode: () => null, async loadWorkiq() {},
  toast: (text, kind) => toasts.push([text, kind]),
  api: async (route, request) => {
    assert.equal(request.method, "DELETE");
    deleted.push(route);
    if (refuse) throw new Error(refuse);
    return { cancelled: Number(route.split("/").pop()) };
  },
});

const tick = () => new Promise((resolve) => setImmediate(resolve));
const running = (id, extra = {}) => ({
  id, prompt: `Question ${id}`, status: "running", started_ms: 1, workiq: true, output: null, progress: null, ...extra,
});
/** Puts a running turn of task `task` in the feed, as the Ask conversation draws it. */
function ask(task, name = "Sales (Work IQ)", target = "workiq:sales") {
  const turn = { task, name, target, question: `q${task.id}` };
  chat.thread.turns.push(turn);
  feed.append(page.askTurnNode(turn));
  return turn;
}
/** A task update from the live stream, as the page passes it on. */
function update(task) {
  const i = state.tasks.findIndex((t) => t.id === task.id);
  if (i < 0) state.tasks.push(task);
  else state.tasks[i] = task;
  page.syncAskTurn(task);
}
const node = (turn) => feed.querySelector(`#ask-turn-${turn.task.id}`);
const line = (turn) => node(turn).querySelector(".ask-status")?.textContent ?? null;
const said = (turn) => node(turn).querySelector(".ask-status .ask-said").textContent;
const heard = (turn) => node(turn).querySelector(".ask-heard[role=status]").textContent;
const step = (turn) => node(turn).querySelector(".ask-step");
const stop = (turn) => node(turn).querySelector(`#ask-stop-${turn.task.id}`);
const summary = (id, tools, extra = {}) => running(id, { progress: { text: "Asking Work IQ", tools }, ...extra });

async function check() {
  // Before any summary, as from an older peer: the line says who is asked, the progress text under it.
  const first = ask(running(1));
  update(running(1, { progress: { text: "Searching your mail" } }));
  assert.equal(line(first), "Asking Sales… 18s");
  assert.equal(step(first).textContent, "Searching your mail");
  assert(!step(first).hidden);

  // The summary: one line, what it checks, its counts and the elapsed time, the progress text
  // not under it. The live region holds no elapsed time. Updated in place: the turn, its line
  // and the feed stay the same elements, and nothing is added to the conversation.
  const drawn = node(first);
  const status = drawn.querySelector(".ask-status");
  feed.scrollTop = 120;
  // The summary as this agent and its peers send it: several sources come as Microsoft 365 with
  // the sources listed apart.
  update(summary(1, {
    category: "microsoft365", sources: ["mail", "calendar"], running: 2, complete: 3, failed: 0, state: "running",
  }));
  assert.equal(line(first), "Checking mail and calendar · 2 running · 3 complete · 18s");
  assert.equal(said(first), "Checking mail and calendar · 2 running · 3 complete");
  assert(step(first).hidden && step(first).textContent === "", "one line: no progress text under it");
  assert.equal(node(first), drawn);
  assert.equal(drawn.querySelector(".ask-status"), status);
  assert.equal(feed.children.length, 1);
  assert.equal(feed.scrollTop, 120);

  // Queued shows apart from running only where the summary gives it; never a total.
  update(summary(1, { category: "teams", queued: 1, running: 3, complete: 0, failed: 0, state: "running" }));
  assert.equal(said(first), "Checking Teams · 1 queued · 3 running");
  update(summary(1, { category: "teams", running: 3, complete: 1, failed: 0, state: "running" }));
  assert.equal(said(first), "Checking Teams · 3 running · 1 complete");
  update(summary(1, { category: ["mail", "calendar", "teams"], running: 1, complete: 2, failed: 1, state: "running" }));
  assert.equal(said(first), "Checking mail, calendar and Teams · 1 running · 2 complete · 1 failed");
  assert(!/\bof\b|total/.test(line(first)), line(first));

  // Mail, calendar and Teams only when every call is known to be one of them.
  const cases = [
    [{ category: "microsoft365", running: 1 }, "Checking Microsoft 365 · 1 running"],
    [{ category: "microsoft365", sources: ["mail", "files"], running: 1 }, "Checking Microsoft 365 · 1 running"],
    [{ category: "microsoft365", sources: ["mail"], running: 1 }, "Checking Microsoft 365 · 1 running"],
    [{ category: "tool", sources: ["mail", "calendar"], running: 1 }, "Running a tool · 1 running"],
    [{ category: ["mail", "microsoft365"], running: 2 }, "Checking Microsoft 365 · 2 running"],
    [{ category: "tool", running: 1 }, "Running a tool · 1 running"],
    [{ category: "github", running: 1, complete: 1 }, "Running tools · 1 running · 1 complete"],
    [{ category: ["mail", "tool"], running: 2 }, "Running tools · 2 running"],
    [{ running: 1 }, "Running a tool · 1 running"],
  ];
  for (const [tools, words] of cases) {
    update(summary(1, { complete: 0, failed: 0, state: "running", ...tools }));
    assert.equal(said(first), words, JSON.stringify(tools));
  }

  // Retrying, cancelled and done say so; running counts show only while it runs.
  update(summary(1, { category: "mail", running: 1, complete: 1, failed: 0, state: "retrying" }));
  assert.equal(said(first), "Checking mail · retrying · 1 running · 1 complete");
  update(summary(1, { category: "calendar", queued: 2, running: 1, complete: 2, failed: 0, state: "cancelled" }));
  assert.equal(said(first), "Stopped checking calendar · 2 complete");
  update(summary(1, { category: "microsoft365", running: 1, complete: 1, failed: 0, state: "cancelled" }));
  assert.equal(said(first), "Stopped checking Microsoft 365 · 1 complete");
  update(summary(1, { category: ["mail", "calendar"], running: 0, complete: 4, failed: 1, state: "done" }));
  assert.equal(said(first), "Checked mail and calendar · 4 complete · 1 failed");
  update(summary(1, { category: "tool", running: 0, complete: 1, failed: 0, state: "done" }));
  assert.equal(said(first), "Ran a tool · 1 complete");

  // A screen reader hears transitions, not ticks: the counts are no live region; its own region
  // says only that calls failed, and the line once they are done or stopped.
  assert.equal(node(first).querySelectorAll(".ask-status [role=status]").length, 0);
  update(summary(1, { category: "mail", running: 2, complete: 0, failed: 0, state: "running" }));
  assert.equal(heard(first), "");
  update(summary(1, { category: "mail", running: 1, complete: 1, failed: 0, state: "running" }));
  update(summary(1, { category: "mail", queued: 1, running: 2, complete: 3, failed: 0, state: "retrying" }));
  assert.equal(heard(first), "", "no count is read out as it changes");
  update(summary(1, { category: "mail", running: 1, complete: 3, failed: 1, state: "running" }));
  assert.equal(heard(first), "1 failed");
  update(summary(1, { category: "mail", running: 0, complete: 4, failed: 1, state: "running" }));
  assert.equal(heard(first), "1 failed", "a count changing doesn't say it again");
  update(summary(1, { category: "mail", running: 0, complete: 4, failed: 1, state: "done" }));
  assert.equal(heard(first), "Checked mail, 4 complete, 1 failed");
  update(summary(1, { category: "mail", queued: 1, running: 1, complete: 2, failed: 0, state: "cancelled" }));
  assert.equal(heard(first), "Stopped checking mail, 2 complete");

  // A summary that says nothing, or isn't one, falls back to the progress text.
  for (const tools of [{}, "mail", [1], null]) {
    update(summary(1, tools));
    assert.equal(line(first), "Asking Sales… 18s", JSON.stringify(tools));
    assert.equal(step(first).textContent, "Asking Work IQ");
  }
  update(running(1, { progress: { text: "Reading the chat" } }));
  assert.equal(line(first), "Asking Sales… 18s");
  assert.equal(step(first).textContent, "Reading the chat");

  // The answer so far and Stop stay usable beside the summary.
  update(summary(1, { category: "mail", running: 1, complete: 0, failed: 0, state: "running" }, { output: "The launch" }));
  assert.equal(node(first).querySelector(".ask-partial").textContent, "The launch");
  assert(!node(first).querySelector(".ask-partial").hidden);
  assert.equal(stop(first).disabled, false);

  // No data across turns: a second question, from another responder with no summary, shows its
  // own line; each update changes its own turn only.
  const second = ask(running(2), "Teammate (Copilot)", "peer:copilot");
  assert.equal(line(second), "Asking Teammate (Copilot)… 18s");
  assert(!said(second).includes("mail"));
  update(running(2, { progress: { text: "Thinking" } }));
  assert.equal(said(first), "Checking mail · 1 running");
  assert.equal(step(second).textContent, "Thinking");
  update(summary(2, { category: "tool", running: 1, complete: 0, failed: 0, state: "running" }));
  assert.equal(said(second), "Running a tool · 1 running");
  assert.equal(said(first), "Checking mail · 1 running");

  // Stop: the summary clears at once and the line says it is stopping; refused, it comes back.
  // An older peer's progress text, which says its counts, goes too.
  refuse = "The agent couldn't stop it.";
  await stop(first).click();
  assert.equal(line(first), "Stopping… 18s");
  await tick();
  assert.deepEqual(toasts, [["The agent couldn't stop it.", "error"]]);
  assert.equal(said(first), "Checking mail · 1 running");
  refuse = null;
  update(running(1, { progress: { text: "Tool calls: 2 running, 1 queued" } }));
  assert.equal(step(first).textContent, "Tool calls: 2 running, 1 queued");
  await stop(first).click();
  assert.equal(line(first), "Stopping… 18s");
  assert(step(first).hidden && step(first).textContent === "", "no stale counts under it");
  assert(!node(first).textContent.includes("Checking mail"));
  assert(!node(first).textContent.includes("running"), node(first).textContent);
  await tick();
  assert.deepEqual(deleted, ["/api/tasks/1", "/api/tasks/1"]);
  assert.equal(line(first), "Stopping… 18s");
  // Ended, the turn shows how, with no status line.
  update({ ...running(1), status: "cancelled", output: "Stopped by you before Microsoft 365 answered." });
  assert.equal(line(first), null);
  assert(!node(first).textContent.includes("Checking"), node(first).textContent);
  assert(node(first).textContent.includes("Stopped by you before Microsoft 365 answered."));
  // The other turn's line goes on.
  assert.equal(said(second), "Running a tool · 1 running");

  // An error ends the line too; a finished answer has none either.
  update({ ...running(2), status: "failed", output: "The peer couldn't answer." });
  assert.equal(line(second), null);
  assert(!node(second).textContent.includes("Running a tool"));
  const third = ask(running(3));
  update(summary(3, { category: "mail", running: 1, complete: 0, failed: 0, state: "running" }));
  update({ ...running(3), status: "done", output: "The launch moved to May." });
  assert.equal(line(third), null);
  assert(!node(third).textContent.includes("Checking mail"));

  // A new question starts with its own line, nothing from the turns before it.
  const fourth = ask(running(4));
  assert.equal(line(fourth), "Asking Sales… 18s");
  assert(step(fourth).hidden);

  // A narrow window: the line wraps between its parts, each count and the elapsed time on one
  // line of their own, what it does free to wrap between its words.
  update(summary(4, {
    category: "microsoft365", sources: ["mail", "calendar", "teams"], queued: 1, running: 2, complete: 3, failed: 1,
    state: "retrying",
  }));
  assert.equal(said(fourth), "Checking mail, calendar and Teams · retrying · 1 queued · 2 running · 3 complete · 1 failed");
  const parts = node(fourth).querySelectorAll(".ask-status .ask-part").map((part) => part.textContent);
  assert.deepEqual(parts, ["retrying", "1 queued", "2 running", "3 complete", "1 failed"]);
  assert.match(css, /\.ask-part, \.ask-elapsed \{ white-space: nowrap; \}/);
  assert(!/\.ask-status[^{]*\{[^}]*(nowrap|width)/.test(css), "the line itself wraps");
  assert.equal(node(fourth).querySelectorAll(".ask-status").length, 1);

  console.log("ok: Ask's status line shows the tools' summary in place, falls back to the progress text, and clears on Stop, error and finish");
}

check().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
