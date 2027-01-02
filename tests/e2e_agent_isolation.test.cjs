// Each run of the UX check's test agent (e2e/agent/start.mjs, #5195) is its own: two that overlap
// on one machine, beside an agent of neither, get a profile and a port each, and one that stops,
// fails, is cancelled or exits early ends its own agent and removes its own folder only. One that
// can't be started doesn't hold its caller. The agents are a stand-in (STAND_IN) that start.mjs
// runs with node as its PROOFKIN_BIN, so nothing is built, and the Playwright configuration is
// loaded with a stand-in of its package.
//
//   node --test tests/e2e_agent_isolation.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const E2E = path.join(__dirname, "..", "e2e");
const START = path.join(E2E, "agent", "start.mjs");
const windows = process.platform === "win32";

/** A proofkin that serves who it is. It records each of its starts in STAND_IN_RECORD, and waits
 * to say it is ready until STAND_IN_GATE exists. STAND_IN_FAILS names a command that fails. */
const STAND_IN = `
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const args = process.argv.slice(2);
const home = process.env.PROOFKIN_HOME;
const command = args[0] === "--name" ? "agent" : args[0];
const record = (more) => fs.appendFileSync(process.env.STAND_IN_RECORD, JSON.stringify({
  command, args, home, pid: process.pid, cwd: process.cwd(), ...more,
  env: Object.keys(process.env).filter((name) => /^(PROOFKIN_|GIT_DIR$)/.test(name)),
}) + "\\n");
if (process.env.STAND_IN_FAILS === command) {
  record({});
  console.error("the stand-in fails at " + command);
  process.exit(3);
}
if (command !== "agent") {
  record({});
  process.exit(0);
}
const token = require("node:crypto").randomUUID();
const server = http.createServer((req, res) => {
  const mine = req.headers.authorization === "Bearer " + token;
  res.writeHead(mine ? 200 : 401);
  res.end(mine ? JSON.stringify({ pid: process.pid, home }) : "");
});
server.listen(Number(args[args.indexOf("--ui-port") + 1]), "127.0.0.1", () => {
  const origin = "http://127.0.0.1:" + server.address().port;
  const link = origin + "/#t=" + token;
  record({ link });
  const ready = setInterval(() => {
    if (!fs.existsSync(process.env.STAND_IN_GATE)) return;
    clearInterval(ready);
    const profile = path.join(home, "profiles", "boss");
    fs.mkdirSync(profile, { recursive: true });
    fs.writeFileSync(path.join(profile, "ui-link"), link);
    console.log("web UI: " + origin + "/");
  }, 20);
});
process.on("SIGINT", () => process.exit(0));
`;

/** Loaded before start.mjs: has a message do what a signal does, which Windows can't send. */
const SIGNALS = `
process.on("message", (name) => process.emit(name, name));
process.channel.unref();
`;

async function until(what, check, ms = 60000) {
  for (const end = Date.now() + ms; ; ) {
    const found = await check();
    if (found) return found;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

/** Who answers at `link` and takes its token, or null. */
async function who(link) {
  const url = new URL(link);
  try {
    const res = await fetch(url.origin, { headers: { Authorization: `Bearer ${url.hash.slice(3)}`, Connection: "close" } });
    return res.ok ? await res.json() : null;
  } catch {
    return null;
  }
}

/** Every file under `dir` with its text. */
const contents = (dir) => fs.readdirSync(dir, { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isFile())
  .map((entry) => path.join(entry.parentPath ?? entry.path, entry.name))
  .sort()
  .map((file) => [file, fs.readFileSync(file, "utf8")]);

/** A machine: a folder with the stand-in, and an agent running that no run started. */
async function machine(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "e2e-isolation-"));
  const children = [];
  t.after(async () => {
    for (const child of children) {
      if (child.exitCode !== null || child.signalCode !== null) continue;
      const gone = new Promise((resolve) => child.once("exit", resolve));
      child.kill("SIGKILL");
      await gone;
    }
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  });
  const bin = path.join(dir, "proofkin.cjs");
  const signals = path.join(dir, "signals.cjs");
  fs.writeFileSync(bin, STAND_IN);
  fs.writeFileSync(signals, SIGNALS);
  const open = path.join(dir, "open");
  fs.writeFileSync(open, "");
  const home = path.join(dir, "worker-home");

  /** Starts node with `args` as the worker does: with the settings of its own agent. */
  const start = (name, args, env = {}) => {
    const record = path.join(dir, `${name}.jsonl`);
    fs.writeFileSync(record, "");
    const child = spawn(process.execPath, args, {
      cwd: dir,
      env: {
        ...process.env, PROOFKIN_BIN: bin, PROOFKIN_HOME: home, PROOFKIN_MODEL_SHELL: "1", PROOFKIN_SERVICE: "1",
        PROOFKIN_RESTART_PROFILE: "boss", PROOFKIN_WORK_DIR: path.join(dir, "worker-work"),
        GIT_DIR: path.join(dir, "worker-repository"), STAND_IN_RECORD: record, STAND_IN_GATE: open, ...env,
      },
      stdio: ["ignore", "pipe", "pipe", "ipc"],
    });
    children.push(child);
    const run = { child, output: "" };
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (chunk) => { run.output += chunk; });
    run.ended = new Promise((resolve) => child.once("close", (code, signal) => resolve(code ?? signal)));
    run.records = () => fs.readFileSync(record, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line));
    /** Its agent's record, once the agent listens. */
    run.agent = () => until(`${name}'s agent`, () => {
      if (child.exitCode !== null) throw new Error(`${name} ended: ${run.output}`);
      return run.records().find((r) => r.link);
    });
    /** The link it prints once it is ready. */
    run.link = () => until(`${name}'s link`, () => {
      if (child.exitCode !== null) throw new Error(`${name} ended: ${run.output}`);
      return /The test agent runs: (\S+)\n/.exec(run.output)?.[1];
    });
    run.cancel = (signal) => (windows ? child.send(signal) : child.kill(signal));
    return run;
  };
  const other = start("other", [bin, "--name", "boss", "--ui-port", "0"]);
  const { link, pid } = await other.agent();
  await until("the other agent's link", () => other.output.includes("web UI: "));
  const before = contents(home);
  return {
    dir, open, start,
    run: (name, env) => start(name, ["--require", signals, START, "--empty"], env),
    other: { link, pid, home },
    /** The agent no run started still answers as it did, and its home is as it was. */
    untouched: async () => {
      assert.deepEqual(await who(link), { pid, home });
      assert.deepEqual(contents(home), before);
    },
  };
}

/** The folder a run made, which its agent ran in. */
const folderOf = (agent) => path.dirname(agent.home);

async function assertGone(agent) {
  assert.equal(await who(agent.link), null, "its agent no longer answers");
  assert.ok(!fs.existsSync(folderOf(agent)), `its folder is removed: ${folderOf(agent)}`);
}

test("two runs that overlap have a live agent, port and profile each, and each ends only its own", { timeout: 180000 }, async (t) => {
  const m = await machine(t);
  const gate = path.join(m.dir, "both");
  const first = m.run("first", { STAND_IN_GATE: gate });
  const second = m.run("second", { STAND_IN_GATE: gate, PROOFKIN_BIN: "proofkin.cjs" });
  const agents = await Promise.all([first.agent(), second.agent()]);
  fs.writeFileSync(gate, "");
  const links = await Promise.all([first.link(), second.link()]);

  assert.deepEqual(links, agents.map((a) => a.link), "each run opens the link of the agent it started");
  const all = [...agents, m.other];
  for (const what of [(a) => new URL(a.link).port, (a) => a.home, (a) => a.pid]) {
    assert.equal(new Set(all.map(what)).size, 3, "the three agents share nothing");
  }
  for (const a of agents) assert.deepEqual(await who(a.link), { pid: a.pid, home: a.home });
  const crossed = new URL(links[0]);
  crossed.port = new URL(links[1]).port;
  assert.equal(await who(crossed.href), null, "one run's token opens nothing of the other's");

  for (const [run, agent] of [[first, agents[0]], [second, agents[1]]]) {
    const { args, cwd, env } = agent;
    assert.equal(fs.realpathSync(cwd), fs.realpathSync(folderOf(agent)));
    assert.equal(args[args.indexOf("--listen") + 1], "127.0.0.1:0");
    for (const name of ["PROOFKIN_SERVICE", "PROOFKIN_RESTART_PROFILE", "PROOFKIN_WORK_DIR", "GIT_DIR"]) {
      assert.ok(!env.includes(name), `${name} isn't inherited`);
    }
    assert.ok(env.includes("PROOFKIN_MODEL_SHELL"), "what restricts a model's commands is");
    assert.deepEqual(run.records().map((r) => [r.command, r.home]), ["share", "kb", "agent"].map((c) => [c, agent.home]));
  }

  first.cancel("SIGINT");
  assert.equal(await first.ended, 0, first.output);
  await assertGone(agents[0]);
  assert.deepEqual(await who(agents[1].link), { pid: agents[1].pid, home: agents[1].home });
  assert.ok(fs.existsSync(path.join(folderOf(agents[1]), "acme-app", "README.md")));
  await m.untouched();

  second.cancel("SIGTERM");
  assert.equal(await second.ended, 0, second.output);
  await assertGone(agents[1]);
  await m.untouched();
});

test("a run whose start fails or is cancelled leaves nothing, and the run beside it goes on", { timeout: 180000 }, async (t) => {
  const m = await machine(t);
  const beside = m.run("beside");
  const agent = await beside.agent();
  await beside.link();
  const goesOn = async () => {
    assert.deepEqual(await who(agent.link), { pid: agent.pid, home: agent.home });
    await m.untouched();
  };

  for (const command of ["share", "agent"]) {
    const failing = m.run(`failing-${command}`, { STAND_IN_FAILS: command });
    assert.equal(await failing.ended, 1, failing.output);
    assert.match(failing.output, new RegExp(`the stand-in fails at ${command}`));
    const { home } = failing.records().at(-1);
    assert.notEqual(home, agent.home);
    assert.ok(!fs.existsSync(path.dirname(home)), "its folder is removed");
    await goesOn();
  }

  const missing = m.run("missing", { PROOFKIN_BIN: path.join(m.dir, "none") });
  assert.equal(await missing.ended, 1);
  assert.match(missing.output, /no proofkin binary at .*none/);

  for (const [signal, code] of [["SIGINT", 130], ["SIGTERM", 143]]) {
    const starting = m.run(`starting-${signal}`, { STAND_IN_GATE: path.join(m.dir, "never") });
    const its = await starting.agent();
    starting.cancel(signal);
    assert.equal(await starting.ended, code, starting.output);
    assert.match(starting.output, new RegExp(`cancelled by ${signal}`));
    await assertGone(its);
    await goesOn();
  }

  beside.cancel("SIGINT");
  assert.equal(await beside.ended, 0, beside.output);
  await assertGone(agent);
  await m.untouched();
});

test("an agent that can't be started doesn't keep the process that handles the error running", { timeout: 180000 }, async (t) => {
  const m = await machine(t);
  const caller = path.join(m.dir, "caller.mjs");
  // Without the folder it is to run in, the agent's process can't be started.
  fs.writeFileSync(caller, `
import fs from "node:fs";
import path from "node:path";
import { startAgent } from ${JSON.stringify(pathToFileURL(START).href)};
const prepare = (profile) => fs.rmSync(path.resolve(profile, "..", "..", ".."), { recursive: true, force: true });
await startAgent({ seeded: false, prepare }).then(() => process.exit(1), (err) => console.log("caught: " + err.message));
`);
  const run = m.start("caller", [caller]);
  await until("the caller to handle the error", () => run.child.exitCode !== null || run.output.includes("caught: "));
  assert.match(run.output, /caught: the test agent didn't start: .*ENOENT/);
  await until("the caller to end", () => run.child.exitCode !== null, 30000);
  assert.equal(await run.ended, 0, run.output);
  await m.untouched();
});

test("a process that exits without stopping its agent, as a Playwright worker out of time does, still ends it", { timeout: 180000 }, async (t) => {
  const m = await machine(t);
  const worker = path.join(m.dir, "worker.mjs");
  fs.writeFileSync(worker, `
import { startAgent } from ${JSON.stringify(pathToFileURL(START).href)};
const agent = await startAgent({ seeded: false });
const beside = await startAgent({ seeded: false });
await Promise.all([beside.stop(), beside.stop()]);
const answers = await fetch(agent.origin, { headers: { Authorization: "Bearer " + agent.token } });
process.exit(answers.ok ? 7 : 1);
`);
  const run = m.start("worker", [worker]);
  assert.equal(await run.ended, 7, run.output);
  const agents = run.records().filter((r) => r.link);
  assert.equal(agents.length, 2);
  for (const agent of agents) {
    await until("its agent to end", async () => (await who(agent.link)) === null);
    await assertGone(agent);
  }
  await m.untouched();
});

test("the Playwright configuration sets no agent's address, and a run can name its own output folder", { timeout: 60000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "e2e-config-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const pkg = path.join(dir, "node_modules", "@playwright", "test");
  fs.mkdirSync(pkg, { recursive: true });
  fs.writeFileSync(path.join(pkg, "package.json"), JSON.stringify({ name: "@playwright/test", type: "module", exports: "./index.mjs" }));
  fs.writeFileSync(path.join(pkg, "index.mjs"), 'export const defineConfig = (c) => c;\nexport const devices = { "Desktop Chrome": {} };\n');
  fs.copyFileSync(path.join(E2E, "playwright.config.mjs"), path.join(dir, "playwright.config.mjs"));
  const print = path.join(dir, "print.mjs");
  fs.writeFileSync(print, `
import config from "./playwright.config.mjs";
const files = config.reporter.map(([, options]) => options?.outputFile ?? options?.outputFolder).filter(Boolean);
const addresses = [config, ...config.projects].map((c) => c.use?.baseURL ?? null).filter(Boolean);
console.log(JSON.stringify({ written: [config.outputDir, ...files], addresses, inherited: process.env.PLAYWRIGHT_TEST_BASE_URL ?? null }));
`);
  const load = (env) => new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [print], { cwd: os.tmpdir(), env: { ...process.env, PLAYWRIGHT_TEST_BASE_URL: "http://127.0.0.1:1", ...env } });
    let out = "";
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (chunk) => { out += chunk; });
    child.once("close", (code) => (code === 0 ? resolve(JSON.parse(out)) : reject(new Error(out))));
  });
  const names = ["test-results", "ux-report/report.json", "ux-report/html", "ux-report/summary.md"];
  const real = fs.realpathSync(dir);
  for (const [folder, at] of [["", real], ["runs/one", path.join(real, "runs", "one")], ["runs/two", path.join(real, "runs", "two")]]) {
    const { written, addresses, inherited } = await load({ E2E_OUTPUT_DIR: folder });
    assert.deepEqual(written, names.map((name) => path.join(at, name)));
    assert.deepEqual([addresses, inherited], [[], null]);
  }
});
