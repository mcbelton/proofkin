// The UX check's test agent: the proofkin binary built from this tree, serving the real page,
// with stand-in peers (src/test_peers.rs) and a fake GitHub CLI (gh.cjs). It reaches no real
// service and needs no account. startAgent() makes a Proofkin home in a temporary folder,
// seeds it, starts the agent and fills it with content through its own API (seed.mjs), so
// every screen has something to show.
//
//   node e2e/agent/start.mjs           start it, print its link, and keep it running
//   node e2e/agent/start.mjs --check   start it, check the content is there, and stop
//   node e2e/agent/start.mjs --empty   start it without the content its API adds
//
// PROOFKIN_BIN names the binary (default: target/debug/proofkin, from
// `cargo build --features test-peers`: only a build with that feature has the stand-in peers).
// A .js, .cjs or .mjs file is run with node: the stand-in of tests/e2e_agent_isolation.test.cjs.
//
// Several can run at once on a machine, beside its real agents (#5195): each has a temporary
// folder of its own with its profile, and ports the system picks, which its link is read back
// from. It takes no Proofkin setting from who starts it, and ends only the process it started and
// removes only its own folder: when stopped, when its start fails or is cancelled, and when this
// process exits without stopping it.
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { inboxFiles, runLedgers, seed, verify } from "./seed.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..", "..");
const windows = process.platform === "win32";
/** A port nothing listens on: services the agent would call (Work IQ, GitHub sign-in) fail at once. */
const NOWHERE = "http://127.0.0.1:9";

/** The program to run and its first arguments. Absolute, as the agent starts in its own folder. */
function binary() {
  const bin = path.resolve(process.env.PROOFKIN_BIN || path.join(repoRoot, "target", "debug", windows ? "proofkin.exe" : "proofkin"));
  if (!fs.existsSync(bin)) throw new Error(`no proofkin binary at ${bin}: build it first with cargo build --locked --features test-peers, for its stand-in peers (or set PROOFKIN_BIN)`);
  return /\.[cm]?js$/i.test(bin) ? [process.execPath, bin] : [bin];
}

/** The settings of Proofkin's that only restrict: the test agent keeps them. */
const RESTRICTIONS = ["PROOFKIN_MODEL_SHELL", "PROOFKIN_APPROVE_AUTO", "PROOFKIN_MANAGED_SETTINGS"];
/** GitHub sign-ins, and what points git at another repository than the one it runs in. */
const NOT_INHERITED = ["GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GH_HOST",
  "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_NAMESPACE"];

/** This process's environment without what ties the test agent to another one. A worker's agent
 * gives its checks its own settings: PROOFKIN_SERVICE, for one, has an agent on Windows ignore
 * its input and Ctrl+C. Names compare in upper case, as Windows ignores theirs. */
function ownEnvironment() {
  return Object.fromEntries(Object.entries(process.env).filter(([name]) => {
    const key = name.toUpperCase();
    if (RESTRICTIONS.includes(key)) return true;
    return !key.startsWith("PROOFKIN_") && !key.startsWith("UX_GH_") && !NOT_INHERITED.includes(key);
  }));
}

function git(env, cwd, ...args) {
  execFileSync("git", ["-c", "user.name=Alice Example", "-c", "user.email=alice@example.com", "-c", "init.defaultBranch=main",
    "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", "-c", "core.safecrlf=false", ...args], { cwd, env, stdio: "pipe" });
}

/** The README of the made-up repository: its table has the Provider column the issue saw crushed. */
const README = `# Acme app

The web app of Acme: sign-in, accounts and the dashboard.

## Providers

| Provider | Sign-in | Accounts | Notes |
| --- | --- | --- | --- |
| GitHub | OAuth device flow | Personal and organization | Needs the read:org scope for teams |
| Microsoft Entra ID | OpenID Connect | Work and school | Tenant-wide consent for the admin |
| Passkeys | WebAuthn | Any | Falls back to email when the browser has none |

## Development

Run \`npm test\` before you push, and \`npm run lint\`.
`;

/** acme/app: a clone with its origin, a local bare repository, so fetching reaches nothing.
 * Returns both: the fake GitHub reads the repository's files from its origin. */
function makeRepository(env, dir) {
  const origin = path.join(dir, "acme-app.git");
  const clone = path.join(dir, "acme-app");
  fs.mkdirSync(clone, { recursive: true });
  git(env, clone, "init", "-q");
  fs.writeFileSync(path.join(clone, "README.md"), README);
  fs.mkdirSync(path.join(clone, "docs"));
  fs.writeFileSync(path.join(clone, "docs", "architecture.md"), "# Architecture\n\nThe web app talks to the API over HTTPS.\n\n```mermaid\nflowchart LR\n  web --> api --> db\n```\n");
  fs.writeFileSync(path.join(clone, "package.json"), JSON.stringify({ name: "acme-app", private: true, scripts: { test: "node --test", lint: "eslint ." } }, null, 2));
  git(env, clone, "add", ".");
  git(env, clone, "commit", "-q", "-m", "Start the app");
  git(env, clone, "checkout", "-q", "-b", "add-passkey-sign-in");
  fs.writeFileSync(path.join(clone, "docs", "passkeys.md"), "# Passkeys\n\nSign-in with a passkey, falling back to email.\n");
  git(env, clone, "add", ".");
  git(env, clone, "commit", "-q", "-m", "Describe passkeys");
  git(env, clone, "checkout", "-q", "main");
  git(env, dir, "clone", "-q", "--bare", clone, origin);
  git(env, clone, "remote", "add", "origin", origin);
  git(env, clone, "fetch", "-q", "origin");
  git(env, clone, "branch", "-q", "--set-upstream-to=origin/main", "main");
  return { clone, origin };
}

/** The fake GitHub CLI as a program the agent can run. */
function fakeGh(dir) {
  const script = path.join(here, "gh.cjs");
  if (windows) {
    const cmd = path.join(dir, "gh.cmd");
    fs.writeFileSync(cmd, `@"${process.execPath}" "${script}" %*\r\n`);
    return cmd;
  }
  const sh = path.join(dir, "gh");
  fs.writeFileSync(sh, `#!/bin/sh\nexec "${process.execPath}" "${script}" "$@"\n`);
  fs.chmodSync(sh, 0o755);
  return sh;
}

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(value, null, 2));
}

/** Runs the binary ([program, ...its first arguments]) for a command and returns what it printed. */
function run([program, ...first], env, ...args) {
  return execFileSync(program, [...first, ...args], { env, stdio: "pipe", encoding: "utf8", timeout: 60000 });
}

/** Lets the signals that came during a blocking call be handled. */
const turn = () => new Promise((resolve) => setImmediate(resolve));

/** Ends the agent `child` and waits for it: its folder can go only once it has. The process is
 * known by its handle, never looked up, so no other can be taken for it. */
async function end(child) {
  const gone = () => child.pid === undefined || child.exitCode !== null || child.signalCode !== null;
  if (gone()) return;
  const exited = new Promise((resolve) => child.once("exit", resolve));
  const within = (ms) => Promise.race([exited, new Promise((resolve) => setTimeout(resolve, ms).unref())]);
  child.stdin.end();
  child.kill(windows ? undefined : "SIGINT");
  await within(10000);
  if (gone()) return;
  child.kill("SIGKILL");
  await within(5000);
}

/** Removes the folder `dir`, trying for up to 5 s: Windows refuses (EPERM) while a process that was
 * just killed still has it as its own, and rmSync's retries don't cover that. It blocks, as
 * nothing else runs while a process exits. */
function remove(dir) {
  for (const last = Date.now() + 5000; ; ) {
    try {
      return fs.rmSync(dir, { recursive: true, force: true });
    } catch (err) {
      if (Date.now() > last) throw err;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
    }
  }
}

/** Waits for `pattern` to match what the process prints, up to `ms`. However it ends, it leaves no
 * timer, which would keep this process running, and no listener. */
function waitForLine(child, pattern, ms) {
  return new Promise((resolve, reject) => {
    let buffered = "";
    const settle = (how, value) => {
      clearTimeout(timer);
      child.stdout.off("data", onData);
      child.off("exit", onExit);
      child.off("error", onError);
      how(value);
    };
    const onData = (chunk) => {
      buffered += chunk;
      const match = pattern.exec(buffered);
      if (match) settle(resolve, match);
    };
    const onExit = (code) => settle(reject, new Error(`the test agent exited with ${code} before it was ready`));
    // A process that couldn't be started has no exit.
    const onError = (err) => settle(reject, new Error(`the test agent didn't start: ${err.message}`));
    const timer = setTimeout(() => settle(reject, new Error(`the test agent didn't print ${pattern} within ${ms / 1000}s`)), ms);
    child.stdout.on("data", onData);
    child.on("exit", onExit);
    child.on("error", onError);
  });
}

/**
 * Starts the test agent, and seeds its content unless `seeded` is false. `squads` are squads it
 * has besides the built-in #any, saved in its squads file before it starts: each a name and its
 * members' allowlist names, a member no stand-in peer has offline. `prepare`, if given, is called
 * with the profile's folder once start.mjs has written its files there, just before the agent
 * starts, to add or change files of its own (e2e/perf/fixture.mjs). `nowMs` fixes the
 * performance fixture's seed and the loopback agent's view of it. `signal`, an AbortSignal,
 * cancels the start. Returns { link, origin, token, home, log, stop, runs }: `link` opens the page
 * signed in (its token is in the fragment), and `runs` are the ids of the earlier runs whose
 * ledgers it has (seed.mjs, runLedgers). A start that fails or is cancelled leaves nothing.
 */
export async function startAgent({ quiet = true, seeded = true, squads = [], prepare = null, nowMs = null, signal = null } = {}) {
  signal?.throwIfAborted();
  const command = binary();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "proofkin-ux-"));
  const home = path.join(dir, "home");
  let child = null;
  const out = [];
  const log = () => out.join("").slice(-20000);
  const removeFolder = () => remove(dir);
  // A Playwright worker that is out of time exits without its fixtures' ends.
  const atExit = () => {
    try {
      child?.kill("SIGKILL");
      removeFolder();
    } catch {
      // The process is ending: nothing is left to do about it.
    }
  };
  process.once("exit", atExit);
  let stopping = null;
  const stop = () => (stopping ??= (async () => {
    if (child) await end(child);
    removeFolder();
    process.off("exit", atExit);
  })());
  try {
    const { runs, env, profileDir } = await writeProfile({ command, dir, home, squads, prepare, nowMs, signal });
    const [program, ...first] = command;
    child = spawn(program, [...first, "--name", "boss", "--network", "local", "--listen", "127.0.0.1:0", "--ui", "--ui-port", "0", "--no-open"], {
      cwd: dir, env, stdio: ["pipe", "pipe", "pipe"],
    });
    const lost = new Promise((_, reject) => {
      child.on("error", (err) => reject(new Error(`the test agent didn't start: ${err.message}`)));
      child.once("exit", (code, by) => reject(new Error(`the test agent exited with ${by ?? code} before it was ready`)));
      signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
    });
    child.stdin.on("error", () => {});
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    const keep = (chunk) => {
      out.push(chunk);
      if (!quiet) process.stderr.write(chunk);
    };
    child.stdout.on("data", keep);
    child.stderr.on("data", keep);
    const ready = async () => {
      const agent = { ...await readLink(child, profileDir, () => stopping !== null), home, dir, log, stop, runs };
      if (seeded) await seed(agent);
      return agent;
    };
    return await Promise.race([ready(), lost]);
  } catch (err) {
    await stop();
    if (child && err !== signal?.reason) err.message += `\n--- the test agent's log ---\n${log()}`;
    throw err;
  }
}

/** Where the agent `child` answers, { link, origin, token }: the address it prints, and its link
 * with its token, as `proofkin open --print` reads it. The agent keeps that in its profile while
 * its page runs; only one for the address this process printed is taken. */
async function readLink(child, profileDir, stopped) {
  // Up to the address's end, as its port may come in two parts.
  const [, origin] = await waitForLine(child, /web UI: (http:\/\/127\.0\.0\.1:\d+)\//, 120000);
  const linkFile = path.join(profileDir, "ui-link");
  let link = null;
  for (const last = Date.now() + 30000; !link; ) {
    const saved = fs.existsSync(linkFile) ? fs.readFileSync(linkFile, "utf8").trim() : "";
    if (saved.startsWith(`${origin}/#t=`)) link = saved;
    else if (stopped()) throw new Error("the test agent was stopped");
    else if (Date.now() > last) throw new Error(`the test agent never kept its link in ${linkFile}`);
    else await new Promise((resolve) => setTimeout(resolve, 250));
  }
  const token = new URLSearchParams(new URL(link).hash.slice(1)).get("t");
  if (!token) throw new Error(`the agent's link has no token: ${link}`);
  return { link, origin, token };
}

/** Writes what the agent starts with into its folder `dir`: its profile in `home`, its repository
 * and its fake GitHub CLI. Returns its environment, its profile's folder and its earlier runs. */
async function writeProfile({ command, dir, home, squads, prepare, nowMs, signal }) {
  const profileDir = path.join(home, "profiles", "boss");
  const env = ownEnvironment();
  if (nowMs !== null) env.PROOFKIN_TEST_NOW = String(nowMs);
  Object.assign(env, {
    PROOFKIN_HOME: home,
    PROOFKIN_GH: fakeGh(dir),
    PROOFKIN_TEST_GH_LOCKS: path.join(dir, "gh-locks"),
    PROOFKIN_SECRET_STORE: "file",
    PROOFKIN_TEST_PEERS: path.join(here, "peers.json"),
    PROOFKIN_RESOURCE_FLOORS: "off",
    PROOFKIN_TEST_GITHUB_URL: NOWHERE,
    PROOFKIN_TEST_GITHUB_API_URL: NOWHERE,
    PROOFKIN_TEST_WORKIQ_URL: NOWHERE,
    PROOFKIN_TEST_ENTRA_URL: NOWHERE,
    UX_GH_STATE: path.join(dir, "github.json"),
    GIT_TERMINAL_PROMPT: "0",
  });
  const cancelled = async () => {
    await turn();
    signal?.throwIfAborted();
  };
  const { clone, origin: bare } = makeRepository(env, dir);
  env.UX_GH_ORIGIN = bare;
  await cancelled();
  // Signed in to GitHub (the fake one) and to Copilot through it, as the GitHub CLI's account.
  writeJson(path.join(profileDir, "profile.json"), {
    github: { source: "gh", user: "alice", host: "github.com" },
    copilot: { source: "gh", user: "alice", host: "github.com" },
  });
  run(command, env, "share", "add", "app", clone, "--access", "workspace-write", "--worktrees", "--profile", "boss");
  await cancelled();
  // The knowledge the stand-in's topic answers from (seed.mjs).
  const onboarding = path.join(dir, "onboarding.md");
  fs.writeFileSync(onboarding, "# Onboarding\n\nNew joiners get their laptop on their first day, and a buddy for their first month.\n");
  run(command, env, "kb", "add", "onboarding", onboarding, "--profile", "boss");
  writeJson(path.join(profileDir, "repos.json"), {
    repos: [{ name: "app", slug: "acme/app", host: "github.com", path: clone, branch: "main" }],
  });
  writeJson(path.join(profileDir, "tracker.json"), {
    repo: "acme/app", host: "github.com", project: { owner: "alice", number: 4 },
  });
  if (squads.length) writeJson(path.join(profileDir, "squads.json"), { squads });
  // The Inbox (#2192): its requests and acme/app's settings, off, so no source looks; its
  // handlers, their run and their follow (#2188).
  const inbox = inboxFiles(Math.floor((nowMs ?? Date.now()) / 1000));
  writeJson(path.join(profileDir, "repo-accounts.json"), inbox.accounts);
  writeJson(path.join(profileDir, "inbox", "repos.json"), inbox.repos);
  writeJson(path.join(profileDir, "inbox", "requests.json"), inbox.requests);
  writeJson(path.join(profileDir, "inbox", "handlers.json"), inbox.handlers);
  writeJson(path.join(profileDir, "inbox", "runs.json"), inbox.runs);
  writeJson(path.join(profileDir, "inbox", "follows.json"), inbox.follows);
  // Earlier plan runs' ledgers (#2267), which Run performance reads: no record of their own, so
  // no other screen lists them.
  const ledgers = runLedgers(nowMs ?? Date.now());
  for (const [id, text] of ledgers.files) {
    fs.mkdirSync(path.join(profileDir, "runs", id), { recursive: true });
    fs.writeFileSync(path.join(profileDir, "runs", id, "metrics.json"), text);
  }
  if (prepare) await prepare(profileDir);
  await cancelled();
  return { env, profileDir, runs: ledgers.runs };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const check = process.argv.includes("--check");
  const empty = process.argv.includes("--empty");
  const cancel = new AbortController();
  const { signal } = cancel;
  let code = 0;
  for (const name of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(name, () => {
      code ||= 128 + os.constants.signals[name];
      cancel.abort(new Error(`cancelled by ${name}`));
    });
  }
  const asked = new Promise((resolve) => signal.addEventListener("abort", resolve, { once: true }));
  let agent = null;
  try {
    agent = await startAgent({ quiet: check, seeded: !empty, signal });
    if (check) {
      const found = await Promise.race([verify(agent), asked.then(() => { throw signal.reason; })]);
      for (const line of found) console.log(line);
      console.log("The test agent has every screen's content.");
    } else {
      console.log(`The test agent runs: ${agent.link}\nPress Ctrl+C to stop it.`);
      await asked;
      code = 0;
    }
  } catch (err) {
    // Ctrl+C reaches the programs the start runs too: theirs may be the error that comes first.
    await turn();
    if (!signal.aborted) throw err;
    console.error(signal.reason.message);
  } finally {
    await agent?.stop();
  }
  // What a cancelled start still waited for doesn't keep this process.
  if (signal.aborted) process.exit(code);
}
