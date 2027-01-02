// Stand-ins for what scripts/e2e-changed.mjs starts: npm, Cargo and Playwright, with no network,
// build or browser (tests/e2e_changed.test.cjs). guard() sends the runner's npm and cargo here
// whatever is installed, lets through git and the packages the fake npm wrote, and refuses every
// other program, npx too. With E2E_TOOLS_GUARD set, loading this file (node --require) guards.
//
// E2E_TOOLS names the folder of a case. Each tool appends {tool, args, cwd, env} to calls.jsonl
// there, then does what plan.json says for it, by tool (npm, launch, install, cargo, test):
//   {"missing": true}              it can't be started (cargo)
//   {"hang": true}                 it never ends, and a program it starts (held.pid) holds its output;
//                                  with "stubborn", that program ignores an interrupt
//   {"exit": 1, "stderr": "..."}   it writes that, or the parts of a list one after the other, and
//                                  fails, unless exit is 0; a test run writes its report first
//   {"omits": ["a"]}               npm: packages it leaves out, though it passes
//   {"buildTarget": "a"}           cargo: the build.target of its configuration
//   {"noReport": true}             test: it writes no report
//   {"saves": true}                test: it saves the files of tests/fixtures/e2e/test-results, and
//                                  its report has their whole paths, as Playwright's has
//   {"inNoProject": ["a"]}         test: specs the report leaves out
// PLAYWRIGHT_BROWSERS_PATH is the machine's browser cache: one folder for each version.
const childProcess = require("node:child_process");
const fs = require("node:fs");
const { syncBuiltinESMExports } = require("node:module");
const path = require("node:path");
const { setTimeout: sleep } = require("node:timers/promises");
const { pathToFileURL } = require("node:url");

const CLI = path.join("node_modules", "@playwright", "test", "cli.js");
const RECORDED = ["CI", "CARGO_BUILD_TARGET", "PROOFKIN_BIN", "PLAYWRIGHT_JSON_OUTPUT_FILE", "PLAYWRIGHT_SKIP_BROWSER_GC"];

function planned(tool, env = process.env) {
  return JSON.parse(fs.readFileSync(path.join(env.E2E_TOOLS, "plan.json"), "utf8"))[tool] ?? {};
}

function record(tool, args) {
  const env = Object.fromEntries(RECORDED.filter((name) => name in process.env).map((name) => [name, process.env[name]]));
  fs.appendFileSync(path.join(process.env.E2E_TOOLS, "calls.jsonl"), `${JSON.stringify({ tool, args, cwd: process.cwd(), env })}\n`);
}

/** Does what the plan says for `tool`; `work` is what it does when it succeeds. */
async function act(tool, work) {
  const plan = planned(tool);
  if (plan.hang) {
    const ignores = plan.stubborn ? "process.on('SIGINT', () => {}); " : "";
    const held = childProcess.spawn(process.execPath, ["-e", `${ignores}setTimeout(() => {}, 60000)`], { stdio: "inherit" });
    fs.writeFileSync(path.join(process.env.E2E_TOOLS, "held.pid"), String(held.pid));
    setInterval(() => {}, 1000);
    return;
  }
  if (plan.stderr) {
    for (const part of [plan.stderr].flat()) {
      process.stderr.write(part);
      await sleep(50);
    }
    process.stderr.write("\n");
  }
  if (plan.exit) process.exitCode = plan.exit;
  else work();
}

function write(file, text) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
}

/** `npm ci`: empties node_modules, then writes a Playwright of the lockfile's version and the other
 * packages the lockfile names but optional ones, which are for another system here. It leaves all
 * of them out in production unless told otherwise. */
function npm(args) {
  record("npm", args);
  act("npm", () => {
    const { version, packages } = JSON.parse(fs.readFileSync("package-lock.json", "utf8"));
    fs.rmSync("node_modules", { recursive: true, force: true });
    fs.mkdirSync("node_modules");
    const production = process.env.NODE_ENV === "production" || process.env.npm_config_omit === "dev";
    if (production && !args.includes("--include=dev")) return;
    const omits = planned("npm").omits ?? [];
    for (const [folder, locked] of Object.entries(packages)) {
      const name = folder.replace("node_modules/", "");
      if (!name || locked.optional || omits.includes(name)) continue;
      write(path.join(folder, "package.json"), JSON.stringify({ name, version: locked.version, exports: "./index.mjs" }));
    }
    const folder = path.dirname(CLI);
    write(path.join(folder, "index.mjs"), `import tools from ${JSON.stringify(pathToFileURL(__filename).href)};\n`
      + `export const chromium = tools.chromium(${JSON.stringify(version)});\n`);
    write(path.join(folder, "cli.js"), `require(${JSON.stringify(__filename)}).playwright(${JSON.stringify(version)}, process.argv.slice(2));\n`);
  });
}

const browserOf = (version) => path.join(process.env.PLAYWRIGHT_BROWSERS_PATH, `chromium-${version}`);

function chromium(version) {
  return {
    async launch() {
      record("launch", [version]);
      const plan = planned("launch");
      if (plan.stderr) throw new Error(plan.stderr);
      if (!fs.existsSync(browserOf(version))) throw new Error(`Executable doesn't exist at ${browserOf(version)}`);
      return { async close() {} };
    },
  };
}

function playwright(version, args) {
  if (args[0] === "install") {
    record("install", args);
    act("install", () => fs.mkdirSync(browserOf(version), { recursive: true }));
    return;
  }
  record("test", args);
  const plan = planned("test");
  // As Playwright does: each argument is a pattern for the whole path of a test file.
  const filters = args.slice(1).filter((arg) => !arg.startsWith("--")).map((arg) => new RegExp(arg, "i"));
  const ran = fs.readdirSync("tests", { recursive: true })
    .filter((name) => name.endsWith(".spec.mjs"))
    .filter((name) => filters.some((filter) => filter.test(path.resolve("tests", name))))
    .map((name) => name.replaceAll("\\", "/"))
    .sort();
  fs.writeFileSync(path.join(process.env.E2E_TOOLS, "ran.json"), JSON.stringify(ran));
  if (!plan.noReport && !plan.hang) {
    const report = JSON.parse(fs.readFileSync(path.join(__dirname, "e2e", "report.json"), "utf8"), (key, value) => (
      plan.saves && key === "path" && value.startsWith("test-results/") ? path.resolve(value) : value));
    if (plan.saves) fs.cpSync(path.join(__dirname, "e2e", "test-results"), "test-results", { recursive: true });
    const [suite] = report.suites;
    report.suites = ran.filter((file) => !plan.inNoProject?.includes(file)).map((file) => ({ ...suite, title: file, file }));
    const asked = args.some((arg) => /^--reporter=.*\bjson\b/.test(arg));
    write(asked ? process.env.PLAYWRIGHT_JSON_OUTPUT_FILE : path.join(process.env.E2E_OUTPUT_DIR || ".", "ux-report", "report.json"), JSON.stringify(report));
  }
  act("test", () => {});
}

/** `cargo build`: writes an agent in the --target-dir it is given, and says where if asked to. */
function cargo(args) {
  record("cargo", args);
  act("cargo", () => {
    const target = args[args.indexOf("--target-dir") + 1];
    const executable = path.join(target, planned("cargo").buildTarget ?? "", "debug", process.platform === "win32" ? "proofkin.exe" : "proofkin");
    write(executable, "a stand-in");
    if (args[args.indexOf("--message-format") + 1] !== "json-render-diagnostics") return;
    for (const message of [
      { reason: "compiler-artifact", target: { kind: ["lib"], name: "proofkin" }, executable: null },
      { reason: "compiler-artifact", target: { kind: ["bin"], name: "proofkin" }, executable },
      { reason: "build-finished", success: true },
    ]) console.log(JSON.stringify(message));
  });
}

function guard() {
  const { spawn } = childProcess;
  childProcess.spawn = (command, args, options) => {
    const standIn = (tool, rest) => spawn(process.execPath, [__filename, tool, ...rest], options);
    const name = path.basename(command);
    if (command === "git") return spawn(command, args, options);
    if (command === "cargo") {
      return planned("cargo", options.env).missing ? spawn(path.join(__dirname, "no-such-cargo"), args, options) : standIn("cargo", args);
    }
    if (name === "npm") return standIn("npm", args);
    if (command === process.execPath) {
      if (path.basename(args[0]) === "npm-cli.js") return standIn("npm", args.slice(1));
      if (args[0] === CLI || args[0] === "--input-type=module") return spawn(command, args, options);
      // The runner's own watch over a process group it started.
      if (args[0] === "-e") return spawn(command, args, options);
    }
    throw new Error(`The stand-ins refuse to start ${command} ${args.join(" ")}`);
  };
  syncBuiltinESMExports();
}

module.exports = { chromium, guard, playwright };

if (require.main === module) {
  const [tool, ...args] = process.argv.slice(2);
  ({ npm, cargo })[tool](args);
} else if (process.env.E2E_TOOLS_GUARD) {
  guard();
}
