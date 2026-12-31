// How the bridge times a Claude or Codex run's tool calls and model turns, with fake SDKs and a
// fake clock (run by tests/bridge.rs, #2470).
import assert from "node:assert/strict";

const { Timing, claudeToolKind, runClaude, runCodex } = await import("../../bridge/index.mjs");

const OUTPUT = "SECRET OUTPUT the command printed";
const CONTENT = "SECRET CONTENT the file held";

assert.equal(claudeToolKind("Bash"), "shell");
assert.equal(claudeToolKind("Read"), "read");
assert.equal(claudeToolKind("Grep"), "read");
assert.equal(claudeToolKind("Edit"), "edit");
assert.equal(claudeToolKind("MultiEdit"), "edit");
assert.equal(claudeToolKind("mcp__proofkin-checks__run_check"), "mcp");
assert.equal(claudeToolKind("TodoWrite"), "other");

// Claude: a shell command and a read at once, a rate-limited retry, then an edit.
let now = 0;
const claudeTiming = new Timing(() => now);
const tool = (id, name, input) => ({ type: "tool_use", id, name, input });
const done = (id, content) => ({ type: "tool_result", tool_use_id: id, content });
const query = () => (async function* () {
  yield { type: "system", subtype: "init", model: "claude-opus-5.5" };
  now = 1_000;
  yield {
    type: "assistant",
    message: { content: [
      { type: "text", text: "Running the tests." },
      tool("b1", "Bash", { command: "cargo test --lib -- secret_arg" }),
      tool("r1", "Read", { file_path: "src/lib.rs" }),
    ] },
  };
  now = 1_500;
  yield { type: "user", message: { content: [done("r1", CONTENT)] } };
  now = 31_000;
  yield { type: "user", message: { content: [done("b1", OUTPUT)] } };
  yield { type: "system", subtype: "api_retry", attempt: 1, error_status: 429, retry_delay_ms: 2_000 };
  now = 34_000;
  yield { type: "assistant", message: { content: [tool("e1", "Edit", { file_path: "src/lib.rs", new_string: CONTENT })] } };
  now = 34_250;
  yield { type: "user", message: { content: [done("e1", "ok")] } };
  now = 36_000;
  yield { type: "result", subtype: "success", result: "done", modelUsage: {} };
})();
const claude = await runClaude(
  { prompt: "fix it", cwd: process.cwd(), access: "workspace-write" },
  new AbortController(),
  { loadSdk: async () => ({ query }), timing: claudeTiming },
);
assert.equal(claude.text, "done");
const claudeReport = claudeTiming.report();
assert.deepEqual(claudeReport, {
  calls: [
    { kind: "read", at: 1_000, ms: 500 },
    { kind: "shell", command: "cargo test --lib -- secret_arg", at: 1_000, ms: 30_000 },
    { kind: "edit", at: 34_000, ms: 250 },
  ],
  turns: [
    { at: 0, ms: 1_000, retries: 0, rate_limit_wait_ms: 0 },
    { at: 31_000, ms: 3_000, retries: 1, rate_limit_wait_ms: 2_000 },
    { at: 34_250, ms: 1_750, retries: 0, rate_limit_wait_ms: 0 },
  ],
});
assert(!JSON.stringify(claudeReport).includes("SECRET"), "no output or content in the timing");

// Claude's MCP calls say their server and tool, and one that failed says so (#3799); never what
// they were asked or returned.
now = 0;
const mcpTiming = new Timing(() => now);
const mcpQuery = () => (async function* () {
  yield {
    type: "assistant",
    message: { content: [
      tool("t1", "mcp__tickets__get_ticket", { id: CONTENT }),
      tool("t2", "mcp__tickets__find", { text: CONTENT }),
    ] },
  };
  now = 100;
  yield { type: "user", message: { content: [done("t1", OUTPUT), { ...done("t2", OUTPUT), is_error: true }] } };
  yield { type: "result", subtype: "success", result: "done", modelUsage: {} };
})();
await runClaude(
  { prompt: "answer it", cwd: process.cwd(), access: "read-only", question_only: true },
  new AbortController(),
  { loadSdk: async () => ({ query: mcpQuery }), timing: mcpTiming },
);
const mcpReport = mcpTiming.report();
assert.deepEqual(mcpReport.calls, [
  { kind: "mcp", server: "tickets", tool: "get_ticket", at: 0, ms: 100 },
  { kind: "mcp", server: "tickets", tool: "find", failed: true, at: 0, ms: 100 },
]);
assert(!JSON.stringify(mcpReport).includes("SECRET"), "no argument or output in the timing");

// Codex, streamed: a command, a file change it reports only when done, and an MCP tool call.
now = 0;
const codexTiming = new Timing(() => now);
const usage = { input_tokens: 100, cached_input_tokens: 40, output_tokens: 7 };
const events = async function* () {
  yield { type: "thread.started", thread_id: "t" };
  now = 2_000;
  yield { type: "item.started", item: { id: "c1", type: "command_execution", command: "git status --short", aggregated_output: "" } };
  now = 2_400;
  yield {
    type: "item.completed",
    item: { id: "c1", type: "command_execution", command: "git status --short", aggregated_output: OUTPUT, exit_code: 0 },
  };
  now = 5_000;
  yield { type: "item.completed", item: { id: "f1", type: "file_change", changes: [{ path: "a.rs", kind: "update" }] } };
  yield { type: "item.started", item: { id: "m1", type: "mcp_tool_call", server: "s", tool: "t" } };
  now = 5_900;
  yield { type: "item.completed", item: { id: "m1", type: "mcp_tool_call", server: "s", tool: "t", result: OUTPUT } };
  now = 7_000;
  yield { type: "item.completed", item: { id: "a1", type: "agent_message", text: "codex done" } };
  yield { type: "turn.completed", usage };
};
// The bridge keeps the first Codex it makes: each run below streams `codexEvents`.
let codexEvents = events;
const codexWith = (timing) => runCodex(
  { prompt: "fix it", cwd: process.cwd(), access: "workspace-write", model: "gpt-5.5" },
  new AbortController(),
  {
    loadSdk: async () => ({ Codex: class {
      startThread() {
        return { runStreamed: async () => ({ events: codexEvents() }) };
      }
    } }),
    timing,
  },
);
const codex = await codexWith(codexTiming);
assert.deepEqual(codex, { text: "codex done", model: "gpt-5.5", effort: undefined, usage });
const codexReport = codexTiming.report();
assert.deepEqual(codexReport.calls, [
  { kind: "shell", command: "git status --short", at: 2_000, ms: 400 },
  { kind: "edit", at: 5_000, ms: 0 },
  { kind: "mcp", at: 5_000, ms: 900 },
]);
assert.deepEqual(codexReport.turns.map((turn) => turn.ms), [2_000, 2_600, 1_100]);
assert(!JSON.stringify(codexReport).includes("SECRET"), "no output in the timing");

// A stream error Codex reconnects from is a retry, not a failed run; a failed turn still fails.
now = 0;
const retriedTiming = new Timing(() => now);
codexEvents = async function* () {
  yield { type: "thread.started", thread_id: "t" };
  now = 1_000;
  yield { type: "error", message: "Reconnecting... 1/5 (stream disconnected before completion)" };
  now = 4_000;
  yield { type: "item.completed", item: { id: "a1", type: "agent_message", text: "codex done" } };
  yield { type: "turn.completed", usage };
};
const reconnected = await codexWith(retriedTiming);
assert.equal(reconnected.text, "codex done");
assert.deepEqual(retriedTiming.report().turns, [{ at: 0, ms: 4_000, retries: 1, rate_limit_wait_ms: 0 }]);
codexEvents = async function* () {
  yield { type: "turn.failed", error: { message: "the model gave up" } };
};
await assert.rejects(codexWith(new Timing(() => now)), /the model gave up/);

// A tool call still running when the run ends counts until then.
now = 0;
const cut = new Timing(() => now);
cut.started("x", "shell", "cargo build");
now = 9_000;
assert.deepEqual(cut.report().calls, [{ kind: "shell", command: "cargo build", at: 0, ms: 9_000 }]);

console.error("bridge timing ok");
