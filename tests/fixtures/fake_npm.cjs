// A fake npm, with no network, for installing the Microsoft Dev Box MCP server
// (src/mcp_preset/devbox.rs). It answers only `npm install --prefix DIR … @microsoft/devbox-mcp@V`,
// by writing a fake install of V in DIR as npm lays one out: DIR/package.json, and in
// DIR/node_modules the package (its package.json, and devbox_mcp.mjs and fake_mcp.mjs from beside
// this script in its dist/, the first as devbox-mcp-server.mjs) and @azure/msal-node-runtime,
// the dependency that server loads at startup. Anything else fails.
//
// Beside it, it appends each run's arguments to calls.jsonl as {args}, and has the installed
// server log its starts and calls to starts.jsonl and keep its dev boxes in devboxes.json (see
// devbox_mcp.mjs). registry.json, if there, says what a version holds, by version:
// {"tools": [...]}, the tools its server lists (default: those of 0.0.3-alpha.4);
// {"missing": true}, not in the registry; {"killed": true}, an install killed midway, which
// leaves the dependency without its dist/ and the package without its server; {"broken": true},
// one that finishes so but for the dependency's dist/.
const fs = require("node:fs");
const path = require("node:path");

const here = __dirname;
const args = process.argv.slice(2);
fs.appendFileSync(path.join(here, "calls.jsonl"), `${JSON.stringify({ args })}\n`);
const fail = (message, code = 1) => {
  process.stderr.write(`npm error ${message}\n`);
  process.exit(code);
};
if (args[0] !== "install") fail(`the fake npm only installs, not ${args[0]}`);
let prefix;
const specs = [];
for (let i = 1; i < args.length; i++) {
  if (args[i] === "--prefix") prefix = args[++i];
  else if (!args[i].startsWith("-")) specs.push(args[i]);
}
if (!prefix) fail("the fake npm needs --prefix");
const spec = specs.length === 1 ? /^@microsoft\/devbox-mcp@(.+)$/.exec(specs[0]) : null;
if (!spec) fail(`code E404\nnpm error 404 Not Found: ${specs.join(" ")}`);
const version = spec[1];
let registry = {};
try {
  registry = JSON.parse(fs.readFileSync(path.join(here, "registry.json"), "utf8"));
} catch {}
const held = registry[version] ?? {};
if (held.missing) fail(`code ETARGET\nnpm error notarget No matching version found for @microsoft/devbox-mcp@${version}.`);

const write = (file, text) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
};
const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
write(path.join(prefix, "package.json"), json({ dependencies: { "@microsoft/devbox-mcp": version } }));
const dependency = path.join(prefix, "node_modules", "@azure", "msal-node-runtime");
write(
  path.join(dependency, "package.json"),
  json({ name: "@azure/msal-node-runtime", version: "0.0.0-fake", type: "module", exports: "./dist/index.mjs" }),
);
const pkg = path.join(prefix, "node_modules", "@microsoft", "devbox-mcp");
write(
  path.join(pkg, "package.json"),
  json({
    name: "@microsoft/devbox-mcp",
    version,
    type: "module",
    fakeLog: path.join(here, "starts.jsonl"),
    fakeDevBoxes: path.join(here, "devboxes.json"),
    ...(held.tools ? { fakeTools: held.tools } : {}),
  }),
);
if (held.killed) fail("signal SIGKILL", 137);
if (!held.broken) write(path.join(dependency, "dist", "index.mjs"), "export const loaded = true;\n");
write(path.join(pkg, "dist", "devbox-mcp-server.mjs"), fs.readFileSync(path.join(here, "devbox_mcp.mjs")));
write(path.join(pkg, "dist", "fake_mcp.mjs"), fs.readFileSync(path.join(here, "fake_mcp.mjs")));
