// A fake Microsoft Dev Box MCP server for tests, on fake_mcp.mjs: it answers initialize and
// tools/list as @microsoft/devbox-mcp 0.0.3-alpha.4 does, with its ten tools, with no network or
// Azure sign-in. It answers the calls the boss's Dev Box waker makes (src/devbox_wake.rs) as that
// version does, on dev boxes it keeps in a file: devbox_resource with operation read lists them,
// each with its powerState, additionalProperties.devCenterName and locationInUri; devbox_action
// acts on one, named by its scope (/projects/{project}/users/me/devboxes/{name}), devCenterName
// and locationInUri, and answers with the operation status of what it started, whose name is the
// operation's ID (it has no operationId); get_operation_status, which needs devCenterName,
// locationInUri, projectName and operationId (without one, the call is invalid: JSON-RPC error
// -32602), says how that operation goes. As that version does, it answers a tool's failure as
// text, "Failed an error: …", not marked isError. Other calls are answered with what they asked.
//
// fake_npm.cjs installs it as that package's dist/devbox-mcp-server.mjs, beside its package.json.
// Installed, it loads a dependency at startup as the real package does, so an install that lost
// the dependency's dist/ fails to start with ERR_MODULE_NOT_FOUND; it lists the tools of its
// package.json's fakeTools instead, if there are any, and answers nothing if its fakeHangs is
// true; it appends each start (node's arguments: the script it runs) and each tool call to the
// file its package.json's fakeLog names, as JSON lines {start: {argv}} and
// {call: {name, arguments}}; and it keeps its dev boxes in the file its fakeDevBoxes names, read
// and written at each call, under a lock (the file with .lock after its name), as servers the
// boss runs at once share it: {signedIn, devBoxes: [{devCenterName, locationInUri, projectName,
// name, powerState, startPolls, failStart}], operations}. With signedIn false it answers as with
// no Azure sign-in. A start takes startPolls (default 2) answers of get_operation_status that say
// Running, then one that says Succeeded, when the dev box runs, or Failed with failStart's
// message. A stop deallocates the dev box, or with hibernate: true hibernates it.
import { randomUUID } from "node:crypto";
import {
  appendFileSync,
  closeSync,
  existsSync,
  openSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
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
  tool("get_operation_status", "The status of a dev box operation.", {
    devCenterName: text("The dev center"),
    locationInUri: text("Where the dev center is"),
    projectName: text("The project"),
    operationId: text("The operation"),
  }, ["devCenterName", "locationInUri", "projectName", "operationId"]),
  tool("devbox_entra_id_check", "Checks the signed-in Microsoft Entra ID account."),
  tool("devbox_think", "Thinks through the next step.", { thought: text("The thought") }, ["thought"]),
  tool("search_doc", "Searches the Microsoft Dev Box documentation.", { query: text("What to search for") }, ["query"]),
  tool("devbox_action", "Starts, stops, restarts or repairs a dev box, or gets a remote connection to it.", {
    action: text("What to do", ["start", "stop", "restart", "repair", "getRemoteConnection"]),
    scope: SCOPE,
    devCenterName: text("The dev box's dev center, as devbox_resource read gives it (additionalProperties.devCenterName)"),
    locationInUri: text("Where its dev center is, as devbox_resource read gives it"),
    hibernate: { type: "boolean", description: "With stop: hibernate the dev box instead" },
  }, ["action"]),
  tool("task_resource", "Runs, validates and lists a dev box's customization tasks.", {
    operation: text("What to do", ["runTasks", "validateTasks", "getTaskLog", "listTasks", "listTaskDefinitions"]),
    scope: SCOPE,
  }, ["operation"]),
];
const tools = Array.isArray(pkg.fakeTools)
  ? pkg.fakeTools.map((name) => TOOLS.find((t) => t.name === name) ?? tool(name, `fake ${name}`))
  : TOOLS;

const stateFile = pkg.fakeDevBoxes;
const load = () => (stateFile && existsSync(stateFile) ? JSON.parse(readFileSync(stateFile, "utf8")) : {});
const save = (state) => stateFile && writeFileSync(stateFile, `${JSON.stringify(state, null, 2)}\n`);
// Runs `fn` holding the state file's lock, which it waits for (up to 10 s).
const pause = new Int32Array(new SharedArrayBuffer(4));
function locked(fn) {
  if (!stateFile) return fn();
  const lock = `${stateFile}.lock`;
  for (let tries = 0; ; tries++) {
    try {
      closeSync(openSync(lock, "wx"));
      break;
    } catch (e) {
      // EPERM: another server's lock is being removed (Windows).
      if (!["EEXIST", "EPERM"].includes(e.code) || tries >= 2000) throw e;
      Atomics.wait(pause, 0, 0, 5);
    }
  }
  try {
    return fn();
  } finally {
    rmSync(lock, { force: true });
  }
}
const answer = (value) => ({ content: [{ type: "text", text: JSON.stringify(value, null, 2) }] });
// The server catches a tool's failure and answers it as text, not marked isError.
const failure = (message) => ({ content: [{ type: "text", text: `Failed an error: ${message}` }] });
// The arguments a tool's schema requires, missing or not strings, are refused before the tool
// runs, as its MCP SDK refuses them.
const invalid = (tool, args, names) => {
  const missing = names.filter((name) => typeof args[name] !== "string");
  return missing.length > 0
    ? { rpcError: { code: -32602, message: `Invalid arguments for tool ${tool}: ${missing.join(", ")} required` } }
    : undefined;
};
const same = (a, b) => typeof a === "string" && typeof b === "string" && a.toLowerCase() === b.toLowerCase();
const DEVBOXES = /^\/projects\/([^/]+)\/users\/([^/]+)\/devboxes\/([^/]+)$/;
const TENANT = "00000000-0000-0000-0000-000000000000";
const NOT_SIGNED_IN =
  "No Azure account is signed in on this machine: sign in with Azure CLI (az login), VS Code, Azure PowerShell or Windows";

// A dev box as a read lists it.
const listed = (box) => ({
  name: box.name,
  projectName: box.projectName,
  poolName: box.poolName ?? "dev-pool",
  hibernateSupport: "Enabled",
  provisioningState: "Succeeded",
  actionState: box.actionState ?? (box.powerState === "Running" ? "Started" : "Stopped"),
  powerState: box.powerState,
  location: box.locationInUri,
  osType: "Windows",
  user: TENANT,
  createdTime: "2026-01-05T09:00:00.000Z",
  locationInUri: box.locationInUri,
  additionalProperties: { devCenterName: box.devCenterName },
});

function read(state, { scope }) {
  if (state.signedIn === false) return failure(NOT_SIGNED_IN);
  const parts = DEVBOXES.exec(scope ?? "");
  if (!parts || parts[2] !== "me") {
    return failure(`Invalid scope '${scope}': use /projects/{project}/users/me/devboxes/{name}, with * for any`);
  }
  const [, project, , name] = parts;
  const boxes = (state.devBoxes ?? []).filter(
    (box) => (project === "*" || same(box.projectName, project)) && (name === "*" || same(box.name, name)),
  );
  return answer(boxes.map(listed));
}

function act(state, { action, scope, devCenterName, locationInUri, hibernate }) {
  if (!["start", "stop", "restart"].includes(action)) return undefined;
  if (state.signedIn === false) return failure(NOT_SIGNED_IN);
  const parts = DEVBOXES.exec(scope ?? "");
  if (!parts || parts[2] !== "me" || parts[1] === "*" || parts[3] === "*") {
    return failure(`devbox_action needs one dev box's scope: /projects/{project}/users/me/devboxes/{name}, not '${scope}'`);
  }
  if (!devCenterName || !locationInUri) {
    return failure("devbox_action needs the devCenterName and locationInUri that devbox_resource read gives");
  }
  const box = (state.devBoxes ?? []).find(
    (b) =>
      same(b.projectName, parts[1]) &&
      same(b.name, parts[3]) &&
      same(b.devCenterName, devCenterName) &&
      same(b.locationInUri, locationInUri),
  );
  if (!box) return failure(`Dev box ${parts[3]} not found in project ${parts[1]} of dev center ${devCenterName}`);
  const id = randomUUID();
  const operation = { action, box: box.name, project: box.projectName, polls: 0 };
  if (action === "start") {
    operation.polls = box.startPolls ?? 2;
    operation.fails = box.failStart;
    box.actionState = "Starting";
  } else if (action === "stop") {
    box.powerState = hibernate === true ? "Hibernated" : "Deallocated";
    box.actionState = "Stopped";
  } else {
    box.powerState = "Running";
    box.actionState = "Started";
  }
  state.operations = { ...(state.operations ?? {}), [id]: operation };
  // The 202 answer of the Dev Center's devboxes/{name}:start, an OperationStatus: its name is
  // the operation's ID.
  return answer({
    id: `/projects/${box.projectName}/operationstatuses/${id}`,
    name: id,
    status: "Running",
    resourceId: `/projects/${box.projectName}/users/${TENANT}/devboxes/${box.name}`,
    startTime: "2026-01-05T09:00:00.000Z",
    endTime: null,
    percentComplete: 0,
    properties: {},
    error: null,
  });
}

function status(state, args) {
  const required = ["devCenterName", "locationInUri", "projectName", "operationId"];
  const refused = invalid("get_operation_status", args, required);
  if (refused) return refused;
  const { projectName, operationId } = args;
  const operation = state.operations?.[operationId];
  if (!operation || !same(operation.project, projectName)) {
    return failure(`Operation ${operationId} not found in project ${projectName}`);
  }
  const box = (state.devBoxes ?? []).find((b) => b.name === operation.box && b.projectName === operation.project);
  const shown = {
    id: `/projects/${operation.project}/operationstatuses/${operationId}`,
    name: operationId,
    resourceId: `/projects/${operation.project}/users/${TENANT}/devboxes/${operation.box}`,
    startTime: "2026-01-05T09:00:00.000Z",
  };
  if (operation.polls > 0) {
    operation.polls -= 1;
    return answer({ ...shown, status: "Running" });
  }
  if (operation.fails) {
    if (box) box.actionState = "Failed";
    return answer({ ...shown, status: "Failed", error: { code: "DevBoxStartFailed", message: operation.fails } });
  }
  if (box && operation.action === "start") {
    box.powerState = "Running";
    box.actionState = "Started";
  }
  return answer({ ...shown, status: "Succeeded", endTime: "2026-01-05T09:03:00.000Z" });
}

const answers = {
  devbox_resource: (state, args) => (args.operation === "read" ? read(state, args) : undefined),
  devbox_action: act,
  get_operation_status: status,
};

if (pkg.fakeHangs) {
  process.stdin.resume();
} else {
  serve({
    name: "devbox-mcp",
    version: pkg.version ?? "0.0.3-alpha.4",
    tools,
    call: ({ name, arguments: args = {} }) => {
      log({ call: { name, arguments: args } });
      return locked(() => {
        const state = load();
        const answered = answers[name]?.(state, args);
        if (answered) {
          save(state);
          return answered;
        }
        return { content: [{ type: "text", text: `ran ${name} ${JSON.stringify(args)}` }] };
      });
    },
  });
}
