// Runs bridge/index.mjs's Claude task with a fake Claude Agent SDK that calls MCP tools
// the way the SDK does: only pre-approved tools, each after the PreToolUse hooks, and a
// call a hook denies never goes to the server (run by tests/bridge.rs).
//
// RULED_MCP: one MCP server's JSON as proofkin sends it (McpServer::to_json), offered as
// "devbox". CALLS: [[tool, input], ...] the fake model makes, by Claude's names. Prints
// what became of each call as JSON on stdout: {tool, denied} or {tool, ran}.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const { argRefusal, claudeMcp, runClaude } = await import("../../bridge/index.mjs");

/** A minimal MCP client over a stdio server's JSON-RPC lines. */
async function connect({ command, args = [], env = {} }) {
  const child = spawn(command, args, { env: { ...process.env, ...env }, stdio: ["pipe", "pipe", "inherit"] });
  const waiting = new Map();
  let next = 1;
  createInterface({ input: child.stdout }).on("line", (line) => {
    const message = JSON.parse(line);
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);
  });
  const request = (method, params) =>
    new Promise((resolve, reject) => {
      const id = next++;
      waiting.set(id, (message) => (message.error ? reject(new Error(message.error.message)) : resolve(message.result)));
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });
  await request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "fake-claude", version: "1" } });
  child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`);
  return {
    call: (name, args) => request("tools/call", { name, arguments: args }),
    close: () => child.stdin.end(),
  };
}

/** The Claude Agent SDK's query(), as far as a task's MCP calls go. */
const fakeSdk = (calls) => ({
  query: ({ options }) =>
    (async function* () {
      yield { type: "system", subtype: "init", model: "fake-claude" };
      const servers = {};
      for (const [name, config] of Object.entries(options.mcpServers)) {
        assert.equal(config.argRules, undefined, "the SDK never gets the rules");
        servers[name] = await connect(config);
      }
      const outcomes = [];
      for (const [tool, input] of calls) {
        const [, server, name] = tool.match(/^mcp__(.+?)__(.+)$/);
        if (!options.allowedTools.some((t) => t === tool || t === `mcp__${server}`)) {
          outcomes.push({ tool, denied: "not pre-approved" });
          continue;
        }
        let denied;
        for (const matcher of options.hooks.PreToolUse) {
          for (const hook of matcher.hooks) {
            const out = await hook({ hook_event_name: "PreToolUse", tool_name: tool, tool_input: input });
            if (out?.hookSpecificOutput?.permissionDecision === "deny") {
              denied ??= out.hookSpecificOutput.permissionDecisionReason;
            }
          }
        }
        if (denied) {
          outcomes.push({ tool, denied });
          continue;
        }
        const result = await servers[server].call(name, input);
        outcomes.push({ tool, ran: result.content[0].text });
      }
      for (const server of Object.values(servers)) server.close();
      yield { type: "result", subtype: "success", is_error: false, result: JSON.stringify(outcomes) };
    })(),
});

// The same checks as McpServer::arg_refusal in src/mcp.rs.
const rules = [
  { rule: "allow", tool: "devbox_resource", arg: "operation", values: ["read"] },
  { rule: "deny_prefix", tool: "kusto_query", arg: "query", prefix: ".drop" },
];
const server = { tools: [], argRules: rules };
const refused = (tool, input) => argRefusal("devbox", server, tool, input);
assert.equal(refused("devbox_resource", { operation: " read\n" }), null);
assert.equal(refused("kusto_query", { query: "// .drop\nT | take 1" }), null);
assert.equal(refused("kusto_query", {}), null);
assert.equal(refused("other", { operation: "delete" }), null);
assert.match(refused("devbox_resource", { operation: "Read" }), /refused by the rule --allow-arg devbox_resource:operation=read: operation is "Read"/);
assert.match(refused("devbox_resource", {}), /has no argument "operation"/);
assert.match(refused("devbox_resource", undefined), /has no argument "operation"/);
assert.match(refused("devbox_resource", { operation: 1 }), /isn't a string/);
assert.match(refused("devbox_resource", { operation: "read", OPERATION: "delete" }), /operation is "delete"/);
assert.match(refused("devbox_resource", "operation=read"), /aren't an object/);
assert.match(refused("kusto_query", { query: "// a\r\n\n  // b\u2028\t.DROP table T" }), /query starts with ".drop"/);
assert.match(refused("kusto_query", { QUERY: ".drop table T" }), /starts with/);
assert.match(refused("kusto_query", { query: null }), /isn't a string/);
assert.match(argRefusal("devbox", { argRules: [{ rule: "allow_regex" }] }, "x", {}), /can't be read/);
assert.match(argRefusal("devbox", { argRules: "read only" }, "x", {}), /can't be read/);
const denied = { tools: [], argRules: [{ rule: "deny", tool: "kusto_query", arg: "cluster" }] };
const deniedBy = (input) => argRefusal("adx", denied, "kusto_query", input);
assert.equal(deniedBy({ "cluster-uri": "https://a", query: "T" }), null);
assert.equal(deniedBy({}), null);
assert.equal(deniedBy(undefined), null);
assert.equal(argRefusal("adx", denied, "kusto_sample", { cluster: "other" }), null);
assert.equal(deniedBy({ cluster: "other" }), 'MCP server adx: refused by the rule --deny-arg kusto_query:cluster: the call has the argument "cluster"');
assert.match(deniedBy({ query: "T", CLUSTER: null }), /the call has the argument "CLUSTER"/);
assert.match(argRefusal("adx", { argRules: [{ rule: "deny", tool: "kusto_query", arg: "" }] }, "kusto_query", {}), /can't be read/);

const mcp = process.env.RULED_MCP ? { devbox: JSON.parse(process.env.RULED_MCP) } : {};
const calls = JSON.parse(process.env.CALLS ?? "[]");
assert.equal(claudeMcp(mcp).servers.devbox?.argRules, undefined);
const ran = await runClaude(
  { prompt: "use the dev box", cwd: process.cwd(), access: "read-only", mcp },
  new AbortController(),
  { loadSdk: async () => fakeSdk(calls) },
);
process.stdout.write(ran.text);
