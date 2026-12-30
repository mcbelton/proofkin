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

function binary() {
  const bin = process.env.PROOFKIN_BIN || path.join(repoRoot, "target", "debug", windows ? "proofkin.exe" : "proofkin");
  if (!fs.existsSync(bin)) throw new Error(`no proofkin binary at ${bin}: build it first with cargo build --locked --features test-peers, for its stand-in peers (or set PROOFKIN_BIN)`);
  return bin;
}

function git(cwd, ...args) {
  execFileSync("git", ["-c", "user.name=Alice Example", "-c", "user.email=alice@example.com", "-c", "init.defaultBranch=main",
    "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", "-c", "core.safecrlf=false", ...args], { cwd, stdio: "pipe" });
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
function makeRepository(dir) {
  const origin = path.join(dir, "acme-app.git");
  const clone = path.join(dir, "acme-app");
  fs.mkdirSync(clone, { recursive: true });
  git(clone, "init", "-q");
  fs.writeFileSync(path.join(clone, "README.md"), README);
  fs.mkdirSync(path.join(clone, "docs"));
  fs.writeFileSync(path.join(clone, "docs", "architecture.md"), "# Architecture\n\nThe web app talks to the API over HTTPS.\n\n```mermaid\nflowchart LR\n  web --> api --> db\n```\n");
  fs.writeFileSync(path.join(clone, "package.json"), JSON.stringify({ name: "acme-app", private: true, scripts: { test: "node --test", lint: "eslint ." } }, null, 2));
  git(clone, "add", ".");
  git(clone, "commit", "-q", "-m", "Start the app");
  git(clone, "checkout", "-q", "-b", "add-passkey-sign-in");
  fs.writeFileSync(path.join(clone, "docs", "passkeys.md"), "# Passkeys\n\nSign-in with a passkey, falling back to email.\n");
  git(clone, "add", ".");
  git(clone, "commit", "-q", "-m", "Describe passkeys");
  git(clone, "checkout", "-q", "main");
  git(dir, "clone", "-q", "--bare", clone, origin);
  git(clone, "remote", "add", "origin", origin);
  git(clone, "fetch", "-q", "origin");
  git(clone, "branch", "-q", "--set-upstream-to=origin/main", "main");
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

/** Runs the binary for a command and returns what it printed. */
function run(env, ...args) {
  return execFileSync(binary(), args, { env, stdio: "pipe", encoding: "utf8", timeout: 60000 });
}

/** Waits for `pattern` to match what the process prints, up to `ms`. */
function waitForLine(child, pattern, ms) {
  return new Promise((resolve, reject) => {
    let buffered = "";
    const timer = setTimeout(() => reject(new Error(`the test agent didn't print ${pattern} within ${ms / 1000}s`)), ms);
    const onData = (chunk) => {
      buffered += chunk;
      const match = pattern.exec(buffered);
      if (match) {
        clearTimeout(timer);
        child.stdout.off("data", onData);
        resolve(match);
      }
    };
    child.stdout.on("data", onData);
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`the test agent exited with ${code} before it was ready`));
    });
  });
}

/**
 * Starts the test agent, and seeds its content unless `seeded` is false. `squads` are squads it
 * has besides the built-in #any, saved in its squads file before it starts: each a name and its
 * members' allowlist names, a member no stand-in peer has offline. `prepare`, if given, is called
 * with the profile's folder once start.mjs has written its files there, just before the agent
 * starts, to add or change files of its own (e2e/perf/fixture.mjs). `nowMs` fixes the
 * performance fixture's seed and the loopback agent's view of it. Returns { link, origin,
 * token, home, log, stop, runs }: `link` opens the page signed in (its token is in the fragment),
 * and `runs` are the ids of the earlier runs whose ledgers it has (seed.mjs, runLedgers).
 */
export async function startAgent({ quiet = true, seeded = true, squads = [], prepare = null, nowMs = null } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "proofkin-ux-"));
  const home = path.join(dir, "home");
  const profileDir = path.join(home, "profiles", "boss");
  const env = { ...process.env };
  if (nowMs === null) delete env.PROOFKIN_TEST_NOW;
  else env.PROOFKIN_TEST_NOW = String(nowMs);
  for (const name of ["GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GH_HOST"]) delete env[name];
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
  const { clone, origin: bare } = makeRepository(dir);
  env.UX_GH_ORIGIN = bare;
  // Signed in to GitHub (the fake one) and to Copilot through it, as the GitHub CLI's account.
  writeJson(path.join(profileDir, "profile.json"), {
    github: { source: "gh", user: "alice", host: "github.com" },
    copilot: { source: "gh", user: "alice", host: "github.com" },
  });
  run(env, "share", "add", "app", clone, "--access", "workspace-write", "--worktrees", "--profile", "boss");
  // The knowledge the stand-in's topic answers from (seed.mjs).
  const onboarding = path.join(dir, "onboarding.md");
  fs.writeFileSync(onboarding, "# Onboarding\n\nNew joiners get their laptop on their first day, and a buddy for their first month.\n");
  run(env, "kb", "add", "onboarding", onboarding, "--profile", "boss");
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
  if (prepare) {
    try {
      await prepare(profileDir);
    } catch (err) {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
      throw err;
    }
  }

  const out = [];
  const child = spawn(binary(), ["--name", "boss", "--network", "local", "--listen", "127.0.0.1:0", "--ui", "--ui-port", "0", "--no-open"], {
    cwd: dir, env, stdio: ["pipe", "pipe", "pipe"],
  });
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  const keep = (chunk) => {
    out.push(chunk);
    if (!quiet) process.stderr.write(chunk);
  };
  child.stdout.on("data", keep);
  child.stderr.on("data", keep);
  const log = () => out.join("").slice(-20000);
  let stopped = false;
  const stop = async () => {
    if (stopped) return;
    stopped = true;
    if (child.exitCode === null && child.signalCode === null) {
      const exited = new Promise((resolve) => child.once("exit", resolve));
      child.stdin.end();
      child.kill(windows ? undefined : "SIGINT");
      await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 10000))]);
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    }
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  };
  try {
    const [, origin] = await waitForLine(child, /web UI: (http:\/\/127\.0\.0\.1:\d+)/, 120000);
    // The link with its token, as `proofkin open --print` reads it: the agent keeps it in its
    // profile while its page runs.
    const linkFile = path.join(profileDir, "ui-link");
    let link = null;
    for (const end = Date.now() + 30000; !link; ) {
      const saved = fs.existsSync(linkFile) ? fs.readFileSync(linkFile, "utf8").trim() : "";
      if (saved.startsWith(`${origin}/#t=`)) link = saved;
      else if (Date.now() > end) throw new Error(`the test agent never kept its link in ${linkFile}`);
      else await new Promise((resolve) => setTimeout(resolve, 250));
    }
    const token = new URLSearchParams(new URL(link).hash.slice(1)).get("t");
    if (!token) throw new Error(`the agent's link has no token: ${link}`);
    const agent = { link, origin, token, home, dir, log, stop, runs: ledgers.runs };
    if (seeded) await seed(agent);
    return agent;
  } catch (err) {
    await stop();
    err.message += `\n--- the test agent's log ---\n${log()}`;
    throw err;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const check = process.argv.includes("--check");
  const empty = process.argv.includes("--empty");
  const agent = await startAgent({ quiet: check, seeded: !empty });
  try {
    if (check) {
      const found = await verify(agent);
      for (const line of found) console.log(line);
      console.log("The test agent has every screen's content.");
    } else {
      console.log(`The test agent runs: ${agent.link}\nPress Ctrl+C to stop it.`);
      await new Promise((resolve) => process.once("SIGINT", resolve));
    }
  } finally {
    await agent.stop();
  }
}
