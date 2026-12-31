// A fake MCP server (stdio, newline-delimited JSON-RPC) whose tools pick safe or unsafe
// actions by an argument, like Microsoft's Dev Box MCP server, and a query tool like Azure
// Data Explorer's. It needs no network or sign-in. Every tools/call it receives is appended
// to the file ARGS_MCP_LOG names, as one JSON line {name, arguments}: what reached it.
import { appendFileSync } from "node:fs";
import { serve } from "./fake_mcp.mjs";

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

serve({
  name: "args",
  tools: TOOLS,
  call: (params) => {
    if (LOG) appendFileSync(LOG, `${JSON.stringify({ name: params.name, arguments: params.arguments })}\n`);
    return { content: [{ type: "text", text: `ran ${params.name} ${JSON.stringify(params.arguments)}` }] };
  },
});
