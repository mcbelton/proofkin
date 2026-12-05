// A fake MCP server (stdio, newline-delimited JSON-RPC) whose tools pick safe or unsafe
// actions by an argument, like Microsoft's Dev Box MCP server, and a query tool like Azure
// Data Explorer's. It needs no network or sign-in. Every tools/call it receives is appended
// to the file ARGS_MCP_LOG names, as one JSON line {name, arguments}: what reached it.
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const LOG = process.env.ARGS_MCP_LOG;
const tool = (name, arg, values) => ({
  name,
  description: `fake ${name}`,
  inputSchema: {
    type: "object",
    properties: { [arg]: values ? { type: "string", enum: values } : { type: "string" } },
    required: [arg],
  },
});
const TOOLS = [
  tool("devbox_resource", "operation", ["read", "create", "delete"]),
  tool("devbox_action", "action", ["start", "stop", "restart", "repair", "getRemoteConnection"]),
  tool("schedule_resource", "action", ["listAll", "delayAll", "skipAll"]),
  tool("task_resource", "operation", ["runTasks", "validateTasks", "getTaskLog", "listTasks", "listTaskDefinitions"]),
  tool("kusto_query", "query"),
];

const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);

createInterface({ input: process.stdin }).on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  const { id, method, params = {} } = message;
  if (id === undefined || id === null) return; // a notification
  let result;
  if (method === "initialize") {
    result = {
      protocolVersion: params.protocolVersion ?? "2025-06-18",
      capabilities: { tools: {} },
      serverInfo: { name: "args", version: "1.0.0" },
    };
  } else if (method === "tools/list") {
    result = { tools: TOOLS };
  } else if (method === "tools/call") {
    if (LOG) appendFileSync(LOG, `${JSON.stringify({ name: params.name, arguments: params.arguments })}\n`);
    result = { content: [{ type: "text", text: `ran ${params.name} ${JSON.stringify(params.arguments)}` }] };
  } else if (method === "ping") {
    result = {};
  } else {
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: `no method ${method}` } });
    return;
  }
  send({ jsonrpc: "2.0", id, result });
});
