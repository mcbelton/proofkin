// Runs the browser specs (e2e/tests/*.spec.mjs) that a change needs, as a worker's check:
//
//   e2e=node scripts/e2e-changed.mjs
//
// It runs every spec the change adds or edits, and at most MAX_MAPPED more that SPECS_OF names for
// the ui/ files it changes. With none it says why and passes, before it installs or builds
// anything. Otherwise it sets up only what is missing: the locked packages, Playwright's Chromium
// and the test agent. The change is what the working tree has over the commit it shares with
// origin's default branch, with new files.
//
// Environment:
//   E2E_ONLY=page-scroll.spec.mjs   run this one spec of e2e/tests, whatever changed
//   PLAYWRIGHT_JSON_OUTPUT_FILE     where the JSON report goes, as a worker sets it (src/e2e.rs);
//                                   without it, the reports are those of e2e/playwright.config.mjs
//
// It exits with 0 when the specs passed or none was selected, with Playwright's own status when
// they ran, with Cargo's when the test agent doesn't compile, and else with one of EXIT. Its last
// line says which. The tests and the setup but the build get LIMIT_MS.
import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const windows = process.platform === "win32";

export const EXIT = {
  /** E2E_ONLY names no spec, a selected spec is in no project, or the packages' lockfile is
   * missing or wrong: something to fix in the repository or the command. */
  invalid: 2,
  /** The machine couldn't run the specs: a tool, the network or its proxy. Nothing was tested. */
  machine: 75,
  /** The specs didn't stop by themselves at the time limit. */
  stopped: 124,
};
export const LIMIT_MS = 10 * 60_000;
export const MAX_MAPPED = 6;
/** What Playwright gets to stop its tests and write its report once its own limit ends them. */
const GRACE_MS = 30_000;

/** The specs to run when a file of ui/ changes, the closest first. screens.spec.mjs isn't here: it
 * opens every screen in both themes, more than LIMIT_MS has room for, and ux.yml runs it. */
export const SPECS_OF = [
  ["ui/approval-messages.js", ["approval-messages.spec.mjs"]],
  ["ui/standin-setup.js", ["standin-setup.spec.mjs"]],
  ["ui/standin.js", ["standin-messages.spec.mjs", "standin-setup.spec.mjs"]],
  ["ui/workers.js", ["worker-dialog-layout.spec.mjs", "worker-row-layout.spec.mjs"]],
  ["ui/docs.js", ["kb-new-dialog.spec.mjs"]],
  ["ui/inbox.js", ["recoverable.spec.mjs", "inbox-settings.spec.mjs"]],
  ["ui/app/65-composer.js", ["composer-layout.spec.mjs"]],
  ["ui/app/25-first-steps.js", ["plan-card.spec.mjs"]],
  ["ui/app/70-live.js", ["live-data.spec.mjs", "streams.spec.mjs"]],
  ["ui/app/10-core.js", ["dialog-contract.spec.mjs", "live-data.spec.mjs"]],
  ["ui/index.html", ["page-scripts.spec.mjs", "dialog-contract.spec.mjs"]],
  ["ui/app.css", ["page-scroll.spec.mjs", "composer-layout.spec.mjs", "plan-card.spec.mjs"]],
];

/** Ends the run with the exit status `code`, and `message` as its last line. */
export class Stop extends Error {
  constructor(code, message) {
    super(message.replace(/\s+/g, " ").trim());
    this.code = code;
  }
}

/** The machine lacks something. In the words of check hooks (src/hooks_check.rs). */
function machine(what, fix) {
  return new Stop(EXIT.machine, `Missing on this worker: ${what}. ${fix}. No browser spec ran. `
    + "This isn't a fault in the step's code: don't change the code for it.");
}

function exists(file) {
  return fs.existsSync(file);
}

// ---- Which specs ----

/** Runs Git in `root` and returns what it wrote, or null if it failed. */
async function git(run, root, ...args) {
  const { code, stdout, error } = await run("git", args, { cwd: root, quiet: true });
  if (error) throw machine(`Git couldn't start (${error.code ?? error.message})`, "Install Git on this machine and put it on PATH");
  return code === 0 ? stdout : null;
}

/** The files the change adds, edits or deletes, sorted, with / between folders, and the commit it
 * is compared with. The same reading as changed_files in src/check_scope.rs. */
export async function changedFiles(run, root) {
  let base = null;
  for (const ref of ["origin/HEAD", "origin/main"]) {
    base ??= (await git(run, root, "merge-base", "HEAD", ref))?.trim() || null;
  }
  base ??= (await git(run, root, "rev-parse", "--verify", "HEAD^{commit}"))?.trim() || null;
  const edited = base && await git(run, root, "-c", "core.quotepath=off", "diff", "--name-only", "--no-renames",
    "--no-ext-diff", "-z", base, "--", ":/");
  const added = await git(run, root, "ls-files", "--others", "--exclude-standard", "--full-name", "-z", "--", ":/");
  if (edited === null || added === null) {
    throw new Stop(EXIT.invalid, `Git couldn't list what changed in ${root}: run this check in a clone with at least one commit.`);
  }
  return { base, files: [...new Set(`${edited}${added}`.split("\0").filter(Boolean))].sort() };
}

/** The specs for the changed `files`, by their path in e2e/tests: `edited`, those the change adds
 * or edits, and `mapped`, at most MAX_MAPPED others. `has` says whether a spec exists. */
export function selectSpecs(files, has, table = SPECS_OF) {
  const edited = files
    .filter((file) => file.startsWith("e2e/tests/") && file.endsWith(".spec.mjs"))
    .map((file) => file.slice("e2e/tests/".length))
    .filter(has)
    .sort();
  const changed = new Set(files);
  const named = table.filter(([file]) => changed.has(file)).flatMap(([, specs]) => specs);
  const mapped = [...new Set(named)].filter((spec) => !edited.includes(spec) && has(spec)).slice(0, MAX_MAPPED);
  return { edited, mapped };
}

/** The spec E2E_ONLY names, as it is in `specs`, the names in e2e/tests. */
export function onlySpec(name, specs) {
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*\.spec\.mjs$/.test(name)) {
    throw new Stop(EXIT.invalid, `E2E_ONLY=${JSON.stringify(name)} isn't a spec's file name: give one of e2e/tests, such as page-scroll.spec.mjs.`);
  }
  if (!specs.includes(name)) {
    throw new Stop(EXIT.invalid, `E2E_ONLY names ${name}, which isn't in e2e/tests. It has ${specs.join(", ")}.`);
  }
  return name;
}

/** Playwright's filter for exactly `spec`: a pattern it matches with a test file's whole path. */
export function specFilter(spec) {
  const parts = ["tests", ...spec.split("/")].map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  return `[\\\\/]${parts.join("[\\\\/]")}$`;
}

/** One browser worker for each 4 processors, and at least one. */
export function workerCount(processors) {
  return Math.max(1, Math.floor(processors / 4));
}

/** The `specs` with no test in Playwright's JSON `report`: no project of its config takes them. */
export function specsNotRun(report, specs) {
  const ran = (report.suites ?? []).map((suite) => `/${String(suite.file ?? suite.title).replaceAll("\\", "/")}`);
  return specs.filter((spec) => !ran.some((file) => file.endsWith(`/${spec}`)));
}

// ---- Running programs ----

/** Stops `child` and what it started. */
function stopTree(child) {
  if (windows) {
    spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore", windowsHide: true });
    child.kill();
    return;
  }
  // Playwright stops its browsers and test agents when interrupted.
  child.kill("SIGINT");
  setTimeout(() => child.kill("SIGKILL"), 10_000).unref();
}

/** Runs a program without a shell. Returns its exit status (`code`, null if it was stopped), what it
 * wrote, whether `limitMs` stopped it (`timedOut`), and why it couldn't start (`error`). Its output
 * also goes to this process's unless `quiet`. */
export function runProgram(command, args, { cwd, env = process.env, limitMs = null, quiet = false }) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { cwd, env, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
    const wrote = { stdout: [], stderr: [] };
    for (const name of ["stdout", "stderr"]) {
      child[name].on("data", (chunk) => {
        wrote[name].push(chunk);
        if (!quiet) process[name].write(chunk);
      });
    }
    let timedOut = false;
    let timer = null;
    const end = (code, error = null) => {
      clearTimeout(timer);
      const text = (name) => Buffer.concat(wrote[name]).toString("utf8");
      resolve({ code, error, timedOut, stdout: text("stdout"), stderr: text("stderr") });
    };
    if (limitMs !== null) {
      timer = setTimeout(() => {
        timedOut = true;
        stopTree(child);
      }, Math.max(0, limitMs));
    }
    child.on("error", (error) => end(null, error));
    // What a stopped program started, such as Playwright's download, can hold its output open.
    child.on("exit", () => {
      if (timedOut) setTimeout(() => [child.stdout, child.stderr].forEach((stream) => stream.destroy()), 2_000);
    });
    child.on("close", (code) => end(code));
  });
}

const NETWORK = new RegExp([
  "ENOTFOUND", "EAI_AGAIN", "ECONNREFUSED", "ECONNRESET", "ETIMEDOUT", "ENETUNREACH", "EHOSTUNREACH", "ERR_SOCKET_TIMEOUT",
  "SELF_SIGNED_CERT", "UNABLE_TO_(?:GET_ISSUER|VERIFY)", "CERT_HAS_EXPIRED", "unable to get local issuer certificate",
  "self[- ]signed certificate", "tunneling socket", "proxy authentication required", "\\bE(?:401|403|407|429|5\\d\\d)\\b",
  "could(?:n't| not) resolve (?:host|proxy)", "spurious network error", "failed to download", "download failed",
  "failed to connect to", "SSL connect error", "unable to update registry", "failed to query replaced source registry",
  "but --offline was specified",
].join("|"), "i");

/** The line of `output` that says the network or its proxy failed, without a proxy's password, or null. */
export function networkFailure(output) {
  const line = output.split(/\r?\n/).find((text) => NETWORK.test(text));
  return line ? brief(line) : null;
}

function brief(line) {
  return line.trim().replace(/\/\/[^/\s@]+@/g, "//").slice(0, 200).replace(/[.\s]+$/, "");
}

const lastLine = (output) => brief(output.trim().split(/\r?\n/).at(-1) ?? "");

// ---- One run at a time in a worktree ----

const BEAT_MS = 5_000;
const STALE_MS = 60_000;

function read(file) {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return null;
  }
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code !== "ESRCH";
  }
}

/** Renames the folder `from`, and says whether it could: not onto a folder with a file in it. */
function renamed(from, to) {
  try {
    fs.renameSync(from, to);
    return true;
  } catch {
    return false;
  }
}

/** Takes the lock `dir` and returns what releases it, or null after `limitMs`. Runs in one
 * worktree share its packages and Playwright's results, which each run empties. The lock is a
 * folder renamed into place with its owner in it, so it is never seen without one, and the owner
 * touches it as it runs: another takes it over when the owner's process is gone, or when it hasn't
 * been touched for `staleMs` of waiting, as another program can have got its process ID. */
export async function takeLock(dir, { limitMs, waiting = () => {}, pollMs = 500, staleMs = STALE_MS }) {
  const token = crypto.randomUUID();
  const mine = JSON.stringify({ pid: process.pid, token });
  const whole = `${dir}.${token}`;
  const ownerFile = path.join(dir, "owner");
  const started = performance.now();
  let seen = { mark: null, at: started };
  fs.mkdirSync(whole, { recursive: true });
  try {
    fs.writeFileSync(path.join(whole, "owner"), mine);
    while (!renamed(whole, dir)) {
      const owner = read(ownerFile);
      const touched = fs.statSync(ownerFile, { throwIfNoEntry: false })?.mtimeMs;
      const now = performance.now();
      const mark = `${owner} ${touched}`;
      if (mark !== seen.mark) seen = { mark, at: now };
      if (owner !== null && (!alive(ownerPid(owner)) || now - seen.at > staleMs)) breakLock(dir, owner, token);
      if (now - started > limitMs) return null;
      if (owner !== null) waiting();
      await new Promise((resolve) => setTimeout(resolve, pollMs));
    }
  } finally {
    fs.rmSync(whole, { recursive: true, force: true });
  }
  const beat = setInterval(() => {
    try {
      if (read(ownerFile) === mine) fs.utimesSync(ownerFile, new Date(), new Date());
    } catch {
      // The next beat tries again.
    }
  }, BEAT_MS);
  beat.unref();
  return async () => {
    clearInterval(beat);
    // Windows refuses while another run reads the owner. A lock left here is stale once this ends.
    for (let tries = 0; tries < 50 && read(ownerFile) === mine; tries++) {
      if (renamed(dir, whole)) break;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    fs.rmSync(whole, { recursive: true, force: true });
  };
}

/** A lock that isn't JSON wasn't written here: 0 is never another process's ID, and is alive. */
function ownerPid(owner) {
  try {
    return Number(JSON.parse(owner).pid) || 0;
  } catch {
    return 0;
  }
}

/** Moves `owner`'s lock away. One that another run took meanwhile is put back. */
function breakLock(dir, owner, token) {
  const moved = `${dir}.${token}.stale`;
  if (!renamed(dir, moved)) return;
  if (read(path.join(moved, "owner")) !== owner) renamed(moved, dir);
  fs.rmSync(moved, { recursive: true, force: true });
}

// ---- What is missing ----

/** How to start npm without a shell, which Windows needs for npm.cmd: its script, run with this
 * node. Null if npm isn't found. */
export function npmCommand(env = process.env, node = process.execPath) {
  const script = ["node_modules", "npm", "bin", "npm-cli.js"];
  const beside = path.dirname(node);
  const found = [path.join(beside, ...script), path.join(beside, "..", "lib", ...script)];
  const folders = (env.PATH ?? env.Path ?? "").split(path.delimiter).filter(Boolean);
  for (const folder of folders) {
    if (windows) {
      if (exists(path.join(folder, "npm.cmd"))) found.push(path.join(folder, ...script));
    } else if (exists(path.join(folder, "npm"))) {
      found.push(fs.realpathSync(path.join(folder, "npm")));
    }
  }
  const npm = found.find(exists);
  if (!npm) return null;
  return npm.endsWith(".js") ? { command: node, args: [npm] } : { command: npm, args: [] };
}

/** Installs the locked packages, unless this script's last install here was of the same lockfile.
 * The mark goes in last, and `npm ci` empties node_modules first: an install that was cut short or
 * is of an older lockfile is done again. */
async function packages({ run, root, env, left, npm, say }) {
  const e2e = path.join(root, "e2e");
  const lockfile = path.join(e2e, "package-lock.json");
  if (!exists(lockfile)) {
    throw new Stop(EXIT.invalid, "e2e/package-lock.json isn't in the repository, so the browser specs' packages have no locked versions: "
      + "add it with npm install --package-lock-only --ignore-scripts in e2e. No browser spec ran.");
  }
  const hash = crypto.createHash("sha256");
  for (const file of [lockfile, path.join(e2e, "package.json")]) hash.update(fs.readFileSync(file)).update("\0");
  const wanted = `${hash.digest("hex")} ${process.platform}-${process.arch}\n`;
  const mark = path.join(e2e, "node_modules", ".e2e-changed");
  if (read(mark) === wanted) return;
  const command = npm(env);
  if (!command) throw machine("npm", "Install Node.js 22.12 or later with npm, and put it on PATH");
  say("Installing the locked packages of e2e…");
  const done = await run(command.command, [...command.args, "ci", "--ignore-scripts", "--no-audit", "--no-fund"], { cwd: e2e, env, limitMs: left() });
  const output = `${done.stderr}\n${done.stdout}`;
  if (done.code === 0) {
    fs.writeFileSync(mark, wanted);
    return;
  }
  if (/\b(?:EUSAGE|EINTEGRITY)\b/.test(output)) {
    throw new Stop(EXIT.invalid, "npm ci refused e2e/package-lock.json: it doesn't match e2e/package.json or the packages' checksums (npm's reason is above). "
      + "Update the lockfile. No browser spec ran.");
  }
  throw setupFailure("the browser specs' packages", "npm ci --ignore-scripts in e2e", done, output);
}

/** What to say when a download for the setup failed. */
function setupFailure(what, command, done, output) {
  if (done.error) return machine(`${what}: ${command} couldn't start (${done.error.code ?? done.error.message})`, "Check this machine's Node.js");
  if (done.timedOut) return machine(`${what}: ${command} didn't finish in the check's time`, "Check this machine's network and proxy (HTTPS_PROXY), then run the check again");
  const network = networkFailure(output);
  if (network) return machine(`${what}, as the network or proxy failed (${network})`, `Check this machine's network and proxy (HTTPS_PROXY), then run ${command}`);
  return machine(`${what}: ${command} exited with ${done.code} (${lastLine(output)})`, "Run it on this machine to see why");
}

/** Caught, as Node.js writes an uncaught error after the line of code that threw it. */
const LAUNCH = `try {
  const { chromium } = await import("@playwright/test");
  const browser = await chromium.launch();
  await browser.close();
} catch (error) {
  console.error(String(error?.message ?? error));
  process.exitCode = 1;
}`;

const outOfTime = () => machine("time: the setup took all of the check's", "Run the check again: what it installed is kept");

/** Installs the Chromium of the installed Playwright when it doesn't start, in Playwright's own
 * cache on the machine: Playwright locks that folder while it installs, and keeps what is there.
 * Starting it first also tells a browser this machine can't run from a spec that fails. */
async function browser({ run, root, env, left, say }) {
  const e2e = path.join(root, "e2e");
  const starts = () => run(process.execPath, ["--input-type=module", "-e", LAUNCH], { cwd: e2e, env, limitMs: Math.min(left(), 60_000), quiet: true });
  if ((await starts()).code === 0) return;
  say("Installing Playwright's Chromium…");
  const cli = path.join("node_modules", "@playwright", "test", "cli.js");
  // Without this, an install removes browsers it finds no project for, which another may be using.
  const done = await run(process.execPath, [cli, "install", "chromium"], { cwd: e2e, env: { ...env, PLAYWRIGHT_SKIP_BROWSER_GC: "1" }, limitMs: left() });
  if (done.code !== 0) throw setupFailure("Playwright's Chromium", "npx playwright install chromium in e2e", done, `${done.stderr}\n${done.stdout}`);
  const again = await starts();
  if (again.code === 0) return;
  if (again.timedOut && left() === 0) throw outOfTime();
  const why = again.timedOut ? "it took more than a minute"
    : brief(`${again.stderr}\n${again.stdout}`.split(/\r?\n/).find((line) => /missing dependencies|error/i.test(line)) ?? `it exited with ${again.code}`);
  throw machine(`a Chromium that starts (${why})`, windows ? "Run npx playwright install chromium in e2e on this machine"
    : "Run npx playwright install-deps chromium in e2e on this machine, as an administrator");
}

/** Builds the test agent in the worktree's own target folder and returns its path. Cargo decides
 * what is missing: a binary that is there can be older than the code, or built without its peers. */
async function testAgent({ run, root, env, say }) {
  say("Building the test agent…");
  const target = path.join(root, "target");
  const { CARGO_BUILD_TARGET: _, ...cargoEnv } = env;
  const done = await run("cargo", ["build", "--locked", "--features", "test-peers", "--target-dir", target], { cwd: root, env: cargoEnv });
  if (done.error) throw machine(`Cargo (${done.error.code ?? done.error.message})`, "Install Rust on this machine and put cargo on PATH");
  if (done.code !== 0) {
    if (!/^error\[E\d+\]/m.test(done.stderr)) {
      const linker = done.stderr.match(/^error: (linker `[^`]+` not found)/m);
      if (linker) throw machine(`what Rust links with (${linker[1]})`, "Install the C++ build tools on this machine");
      // Once it compiles, Cargo has every crate: a network error's name is in the code it quotes.
      const network = !/^error: could not compile /m.test(done.stderr) && networkFailure(done.stderr);
      if (network) throw setupFailure("the test agent's crates", "cargo build --locked --features test-peers", done, done.stderr);
    }
    throw new Stop(done.code || 1, "The test agent didn't build (cargo build --locked --features test-peers): Cargo's errors are above. No browser spec ran.");
  }
  return path.join(target, "debug", windows ? "proofkin.exe" : "proofkin");
}

// ---- The check ----

/** Runs the check and returns its exit status. Each option stands in for what a test replaces:
 * `run` for runProgram, so nothing is installed, built or started. */
export async function main({
  root = ROOT, cwd = process.cwd(), env = process.env, run = runProgram, npm = npmCommand,
  processors = os.availableParallelism(), limitMs = LIMIT_MS,
  say = (line) => console.log(line), fail = (line) => console.error(line), now = () => performance.now(),
} = {}) {
  let release = null;
  try {
    const started = now();
    let building = 0;
    const left = () => Math.max(0, limitMs - (now() - started - building));
    const e2e = path.join(root, "e2e");
    const tests = path.join(e2e, "tests");

    let specs;
    if (env.E2E_ONLY) {
      specs = [onlySpec(env.E2E_ONLY, fs.readdirSync(tests).filter((name) => name.endsWith(".spec.mjs")).sort())];
      say(`Running ${specs[0]} alone, as E2E_ONLY says.`);
    } else {
      const { base, files } = await changedFiles(run, root);
      const { edited, mapped } = selectSpecs(files, (spec) => exists(path.join(tests, spec)));
      specs = [...edited, ...mapped];
      const since = `since ${base.slice(0, 12)}`;
      if (!specs.length) {
        say(files.length
          ? `Passed with no browser spec to run: none of the ${files.length} files changed ${since} is a spec in e2e/tests or a ui/ file with specs in SPECS_OF (scripts/e2e-changed.mjs).`
          : `Passed with no browser spec to run: nothing changed ${since}.`);
        return 0;
      }
      if (edited.length) say(`Added or edited ${since}: ${edited.join(", ")}`);
      if (mapped.length) say(`For the ui/ files changed ${since}: ${mapped.join(", ")}`);
    }

    let told = false;
    release = await takeLock(path.join(root, "target", "e2e-changed.lock"), {
      limitMs: left(),
      waiting: () => {
        if (!told) say("Waiting for another run of this check in this worktree…");
        told = true;
      },
    });
    if (!release) throw machine("its turn: another run of this check in this worktree took all of the check's time", "Run the check again once that one ends");

    const setup = { run, root, env, left, npm, say };
    await packages(setup);
    await browser(setup);
    const buildStarted = now();
    const agent = await testAgent(setup);
    building = now() - buildStarted;

    const time = Math.floor(left());
    if (time < 1000) throw outOfTime();
    const testEnv = { ...env, PROOFKIN_BIN: agent, CI: env.CI || "1", PLAYWRIGHT_HTML_OPEN: "never" };
    for (const name of ["PLAYWRIGHT_JSON_OUTPUT_FILE", "PLAYWRIGHT_JSON_OUTPUT_NAME"]) {
      if (env[name]) testEnv[name] = path.resolve(cwd, env[name]);
    }
    const asked = testEnv.PLAYWRIGHT_JSON_OUTPUT_FILE ?? testEnv.PLAYWRIGHT_JSON_OUTPUT_NAME;
    const report = asked ?? path.join(e2e, "ux-report", "report.json");
    fs.rmSync(report, { force: true });
    const ran = await run(process.execPath, [
      path.join("node_modules", "@playwright", "test", "cli.js"), "test", ...specs.map(specFilter),
      `--workers=${workerCount(processors)}`, `--global-timeout=${time}`,
      ...(asked ? ["--reporter=line,json"] : []),
    ], { cwd: e2e, env: testEnv, limitMs: time + GRACE_MS });

    const minutes = Math.round(limitMs / 60_000);
    if (ran.error) throw machine(`Node.js couldn't start Playwright (${ran.error.code ?? ran.error.message})`, "Check this machine's Node.js");
    if (ran.timedOut) throw new Stop(EXIT.stopped, `Stopped the browser specs: they ran past the check's ${minutes} minutes (${specs.join(", ")}).`);
    if (ran.code !== 0) {
      const late = left() === 0 ? ` They ran out of the check's ${minutes} minutes, so some didn't run.` : "";
      throw new Stop(ran.code ?? 1, `The browser specs failed (${specs.join(", ")}): Playwright's output is above, and their screenshots and traces are in e2e/test-results.${late}`);
    }
    let result;
    try {
      result = JSON.parse(fs.readFileSync(report, "utf8"));
    } catch (error) {
      throw new Stop(EXIT.invalid, `Playwright passed but left no report to read at ${report} (${error.code ?? error.message}), so which specs ran isn't known.`);
    }
    const missed = specsNotRun(result, specs);
    if (missed.length) throw new Stop(EXIT.invalid, `No project of e2e/playwright.config.mjs runs ${missed.join(", ")}: add one whose testMatch takes it.`);
    say(`The browser specs passed: ${specs.join(", ")}`);
    return 0;
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    fail(error.message);
    return error.code;
  } finally {
    await release?.();
  }
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url))) {
  process.exitCode = await main();
}
