// A fake Microsoft Dev Box MCP server for tests, on fake_mcp.mjs: it answers initialize and
// tools/list as @microsoft/devbox-mcp 0.0.3-alpha.4 does, with its ten tools, with no network or
// Azure sign-in. Tool calls are answered with what they asked.
//
// fake_npm.cjs installs it as that package's dist/devbox-mcp-server.mjs, beside its package.json.
// Installed, it loads a dependency at startup as the real package does, so an install that lost
// the dependency's dist/ fails to start with ERR_MODULE_NOT_FOUND; it lists the tools of its
// package.json's fakeTools instead, if there are any, and answers nothing if its fakeHangs is
// true; and it appends each start (node's arguments: the script it runs) and each tool call to
// the file its package.json's fakeLog names, as JSON lines {start: {argv}} and
// {call: {name, arguments}}.
import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { serve } from "./fake_mcp.mjs";

const manifest = new URL("../package.json", import.meta.url);
const pkg = existsSync(manifest) ? JSON.parse(readFileSync(manifest, "utf8")) : {};
if (pkg.name === "@microsoft/devbox-mcp") await import("@azure/msal-node-runtime");
const log = (entry) => pkg.fakeLog && appendFileSync(pkg.fakeLog, `${JSON.stringify(entry)}\n`);
log({ start: { argv: process.argv.slice(1) } });

const text = (description, values) => ({ type: "string", description, ...(values ? { enum: values } : {}) });
const SCOPE = text("Which dev boxes, projects or pools: /projects/{project}/users/{user}/devboxes/{name}, with * for any");
const tool = (name, description, properties = {}, required = []) => ({
  name,
  description,
  inputSchema: { type: "object", properties, required },
});
const TOOLS = [
  tool("devbox_resource", "Reads, creates or deletes dev boxes.", {
    operation: text("What to do", ["read", "create", "delete"]),
    scope: SCOPE,
  }, ["operation"]),
  tool("project_resource", "Reads Dev Box projects.", { operation: text("What to do", ["read"]), scope: SCOPE }, ["operation"]),
  tool("pool_resource", "Reads dev box pools.", { operation: text("What to do", ["read"]), scope: SCOPE }, ["operation"]),
  tool("schedule_resource", "Lists dev boxes' auto-stop schedules, or delays or skips them.", {
    action: text("What to do", ["listAll", "delayAll", "skipAll"]),
    scope: SCOPE,
  }, ["action"]),
  tool("get_operation_status", "The status of a dev box operation.", { operationId: text("The operation") }, ["operationId"]),
  tool("devbox_entra_id_check", "Checks the signed-in Microsoft Entra ID account."),
  tool("devbox_think", "Thinks through the next step.", { thought: text("The thought") }, ["thought"]),
  tool("search_doc", "Searches the Microsoft Dev Box documentation.", { query: text("What to search for") }, ["query"]),
  tool("devbox_action", "Starts, stops, restarts or repairs a dev box, or gets a remote connection to it.", {
    action: text("What to do", ["start", "stop", "restart", "repair", "getRemoteConnection"]),
    scope: SCOPE,
  }, ["action"]),
  tool("task_resource", "Runs, validates and lists a dev box's customization tasks.", {
    operation: text("What to do", ["runTasks", "validateTasks", "getTaskLog", "listTasks", "listTaskDefinitions"]),
    scope: SCOPE,
  }, ["operation"]),
];
const tools = Array.isArray(pkg.fakeTools)
  ? pkg.fakeTools.map((name) => TOOLS.find((t) => t.name === name) ?? tool(name, `fake ${name}`))
  : TOOLS;

if (pkg.fakeHangs) {
  process.stdin.resume();
} else {
  serve({
    name: "devbox-mcp",
    version: pkg.version ?? "0.0.3-alpha.4",
    tools,
    call: ({ name, arguments: args }) => {
      log({ call: { name, arguments: args } });
      return { content: [{ type: "text", text: `ran ${name} ${JSON.stringify(args)}` }] };
    },
  });
}
