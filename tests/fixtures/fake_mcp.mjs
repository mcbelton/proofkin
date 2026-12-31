// The stdio side of the fake MCP servers here (args_mcp.mjs, devbox_mcp.mjs): newline-delimited
// JSON-RPC that answers initialize, tools/list, tools/call (with what `call` returns for its
// params, or the JSON-RPC error it returns as {rpcError: {code, message}}) and ping, and tells any
// other method it isn't there. Notifications get no answer, and lines that aren't JSON are
// skipped.
import { createInterface } from "node:readline";

export function serve({ name, version = "1.0.0", tools, call }) {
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
        serverInfo: { name, version },
      };
    } else if (method === "tools/list") {
      result = { tools };
    } else if (method === "tools/call") {
      result = call(params);
      if (result?.rpcError) {
        send({ jsonrpc: "2.0", id, error: result.rpcError });
        return;
      }
    } else if (method === "ping") {
      result = {};
    } else {
      send({ jsonrpc: "2.0", id, error: { code: -32601, message: `no method ${method}` } });
      return;
    }
    send({ jsonrpc: "2.0", id, result });
  });
}
