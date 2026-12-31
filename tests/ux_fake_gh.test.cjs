// The UX check's fake GitHub CLI (e2e/agent/gh.cjs) keeps its state under a lock (#2698): a
// lock left by a gh call stopped while it held it is taken back (as is one that names no owner,
// once old), a running writer's lock is waited on and its write kept, a write stopped halfway
// leaves the last state whole JSON, a break file of a call killed while taking back a lock is
// passed over, a taker delayed while publishing its lock can't take one a call is taking back,
// a call delayed while making its break file isn't passed over for a new one, and a real
// filesystem error fails at once, naming its path and code.
//
//   node --test tests/ux_fake_gh.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const GH = path.join(__dirname, "..", "e2e", "agent", "gh.cjs");
/** The labels the fake GitHub starts with; a label it creates gets the id after theirs. */
const SEEDED = require(GH).seeded().labels;
const labelId = (n) => `LA${SEEDED.length + n}`;

/** A process that takes the state's lock, says so in its `ready` file, and then holds it until
 * its `go` file is there ("-": until it is killed), adding the label `label`. With `cut`, it
 * stops writing after the state's first part, as a process killed mid-write does. */
const HOLDER = `
const fs = require("node:fs");
const { lockedState } = require(process.env.FAKE_GH);
const [file, ready, go, label, cut] = process.argv.slice(1);
const wait = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const hold = () => { for (;;) wait(1000); };
const wrote = cut ? () => { fs.writeFileSync(ready, ""); hold(); } : undefined;
lockedState(file, (state) => {
  if (cut) {
    state.big = "x".repeat(1 << 20);
    return;
  }
  fs.writeFileSync(ready, "");
  if (go === "-") hold();
  while (!fs.existsSync(go)) wait(10);
  state.labels.push(["LA-writer", label]);
}, { wrote });
`;

function folder(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ux-fake-gh-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

const exited = (child) =>
  child.exitCode !== null || child.signalCode !== null
    ? Promise.resolve(child.exitCode)
    : new Promise((resolve) => child.once("exit", (code) => resolve(code)));

async function until(what, check, ms = 15000) {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

/** Starts a holder (see HOLDER) on `file`, and waits until it holds the lock. */
async function holder(dir, file, { go = "-", label = "writer", cut = "" } = {}) {
  const ready = path.join(dir, "ready");
  const args = ["-e", HOLDER, file, ready, go, label, ...(cut ? [cut] : [])];
  const child = spawn(process.execPath, args, { env: { ...process.env, FAKE_GH: GH }, stdio: ["ignore", "ignore", "pipe"] });
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr += chunk));
  await until("the holder to take the lock", () => fs.existsSync(ready) || child.exitCode !== null);
  assert.ok(fs.existsSync(ready), `the holder ended before it held the lock: ${stderr}`);
  return child;
}

async function kill(child) {
  child.kill("SIGKILL");
  await exited(child);
}

/** Runs the fake CLI's GraphQL mutation that adds the label `name`, with its state in `file`. */
function createLabel(file, name) {
  const child = spawn(process.execPath, [GH, "api", "graphql", "--input", "-"], {
    env: { ...process.env, UX_GH_STATE: file },
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => (stdout += chunk));
  child.stderr.on("data", (chunk) => (stderr += chunk));
  child.stdin.end(JSON.stringify({
    query: "mutation { m1: createLabel(input: $m1) { label { id } } }",
    variables: { m1: { name } },
  }));
  const done = exited(child).then((code) => ({ code, stdout, stderr }));
  return { child, done };
}

const readJson = (file) => JSON.parse(fs.readFileSync(file, "utf8"));

/** A call that adds the label `label` under the lock, pausing the first time its test hook
 * `hook` (`taking` or `breaking`) is called until the test lets it `go`. */
const RACER = `
const fs = require("node:fs");
const { lockedState } = require(process.env.FAKE_GH);
const [file, paused, go, entered, label, hook] = process.argv.slice(1);
const wait = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
let once = false;
const pause = () => {
  if (once) return;
  once = true;
  fs.writeFileSync(paused, "");
  while (!fs.existsSync(go)) wait(10);
};
lockedState(file, (state) => {
  fs.writeFileSync(entered, "");
  state.labels.push(["LA-" + label, label]);
}, { [hook]: pause });
`;

function racer(dir, file, label, hook) {
  const [paused, go, entered] = ["paused", "go", "entered"].map((name) => path.join(dir, `${label}-${name}`));
  const child = spawn(process.execPath, ["-e", RACER, file, paused, go, entered, label, hook], {
    env: { ...process.env, FAKE_GH: GH },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr += chunk));
  const done = exited(child).then((code) => ({ code, stderr }));
  return {
    paused: until(`the ${label} to pause`, () => fs.existsSync(paused) || child.exitCode !== null).then(() =>
      assert.ok(fs.existsSync(paused), `the ${label} ended before it paused: ${stderr}`)),
    go: () => fs.writeFileSync(go, ""),
    entered: () => fs.existsSync(entered),
    done,
  };
}

test("a lock whose owner was killed while holding it is taken back", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  await kill(await holder(dir, file));
  fs.rmSync(path.join(dir, "ready"));
  assert.ok(fs.existsSync(`${file}.lock`), "the killed owner left its lock");

  const started = Date.now();
  const { code, stdout, stderr } = await createLabel(file, "after").done;
  assert.equal(code, 0, stderr);
  assert.ok(Date.now() - started < 5000, "the call didn't wait out the lock's timeout");
  assert.deepEqual(JSON.parse(stdout), { data: { m1: { label: { id: labelId(1) } } } });
  assert.deepEqual(readJson(file).labels, [...SEEDED, [labelId(1), "after"]]);
  assert.deepEqual(fs.readdirSync(dir), ["github.json"], "no lock, owner record or break file is left");
});

test("a running writer's lock is waited on, not taken, and its write is kept", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  const go = path.join(dir, "go");
  const writer = await holder(dir, file, { go });
  const lock = `${file}.lock`;
  const token = readJson(lock).token;
  assert.equal(readJson(lock).pid, writer.pid);

  const call = createLabel(file, "cli");
  await new Promise((resolve) => setTimeout(resolve, 800));
  assert.equal(call.child.exitCode, null, "the call waits while the writer holds the lock");
  assert.equal(readJson(lock).token, token, "the writer still holds its lock");

  fs.writeFileSync(go, "");
  assert.equal(await exited(writer), 0);
  const { code, stderr } = await call.done;
  assert.equal(code, 0, stderr);
  assert.deepEqual(readJson(file).labels, [...SEEDED, ["LA-writer", "writer"], [labelId(2), "cli"]]);
  assert.deepEqual(fs.readdirSync(dir).sort(), ["github.json", "go", "ready"]);
});

test("a write stopped halfway leaves the state whole JSON", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  assert.equal((await createLabel(file, "first").done).code, 0);
  const before = fs.readFileSync(file, "utf8");

  await kill(await holder(dir, file, { cut: "cut" }));
  fs.rmSync(path.join(dir, "ready"));
  const partial = fs.readdirSync(dir).filter((name) => name.endsWith(".tmp"));
  assert.equal(partial.length, 1, "the killed writer was writing beside the state");
  assert.throws(() => readJson(path.join(dir, partial[0])), SyntaxError, "it was killed mid-write");
  assert.equal(fs.readFileSync(file, "utf8"), before, "the state is as it was");

  const { code, stderr } = await createLabel(file, "next").done;
  assert.equal(code, 0, stderr);
  const state = readJson(file);
  assert.equal(state.big, undefined);
  assert.deepEqual(state.labels.map(([, name]) => name), [...SEEDED.map(([, name]) => name), "first", "next"]);
  assert.deepEqual(fs.readdirSync(dir), ["github.json"], "the dead writer's unfinished state is removed");
});

test("a break file of a call killed while taking back a lock is passed over, a running one's is not", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  await kill(await holder(dir, file));
  fs.rmSync(path.join(dir, "ready"));
  const lock = `${file}.lock`;
  const dead = readJson(lock);
  const breaker = `${lock}.${dead.token}.break`;

  const running = { pid: process.pid, start: null, host: os.hostname(), token: "breaker-running" };
  fs.writeFileSync(breaker, JSON.stringify(running));
  const { lockedState } = require(GH);
  assert.throws(() => lockedState(file, () => {}, { timeoutMs: 300 }), /stayed locked/);
  assert.deepEqual(readJson(lock), dead, "a running call taking it back is left to do so");

  fs.writeFileSync(breaker, JSON.stringify({ ...dead, token: "breaker-killed" }));
  const started = Date.now();
  const { code, stderr } = await createLabel(file, "after").done;
  assert.equal(code, 0, stderr);
  assert.ok(Date.now() - started < 5000, "the call didn't wait out the lock's timeout");
  assert.deepEqual(readJson(file).labels.at(-1), [labelId(1), "after"]);
  assert.deepEqual(fs.readdirSync(dir), ["github.json"], "no lock or break file is left");
});

test("a lock that names no owner is waited on while new and taken back once old", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  const lock = `${file}.lock`;
  fs.writeFileSync(lock, "");
  const call = createLabel(file, "late");
  await new Promise((resolve) => setTimeout(resolve, 500));
  assert.equal(call.child.exitCode, null, "a lock just made may still get its owner's name");
  const old = new Date(Date.now() - 60000);
  fs.utimesSync(lock, old, old);
  const { code, stderr } = await call.done;
  assert.equal(code, 0, stderr);
  assert.deepEqual(readJson(file).labels.at(-1), [labelId(1), "late"]);
  assert.deepEqual(fs.readdirSync(dir), ["github.json"]);
});

test("a taker delayed while publishing its lock can't take one a call is taking back", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  const lock = `${file}.lock`;
  fs.writeFileSync(lock, "");
  const old = new Date(Date.now() - 60000);
  fs.utimesSync(lock, old, old);

  // The reclaimer has found the lock left behind and checked it is still that one; the
  // publisher has written its record, and has been stalled long enough to count as left.
  const reclaimer = racer(dir, file, "reclaimer", "breaking");
  await reclaimer.paused;
  const publisher = racer(dir, file, "publisher", "taking");
  await publisher.paused;
  const record = fs.readdirSync(dir).find((name) => name.endsWith(".owner"));
  assert.ok(record, "the publisher's record is written beside the lock");
  fs.utimesSync(path.join(dir, record), old, old);
  assert.equal(fs.readFileSync(lock, "utf8"), "", "the publisher's name isn't in the lock being taken back");

  publisher.go();
  await new Promise((resolve) => setTimeout(resolve, 500));
  assert.ok(!publisher.entered(), "the publisher doesn't take the lock being taken back");
  assert.equal(fs.readFileSync(lock, "utf8"), "");

  reclaimer.go();
  for (const call of [reclaimer, publisher]) {
    const { code, stderr } = await call.done;
    assert.equal(code, 0, stderr);
    assert.ok(call.entered());
  }
  assert.deepEqual(readJson(file).labels.slice(SEEDED.length).map(([, name]) => name).sort(), ["publisher", "reclaimer"]);
  assert.deepEqual(fs.readdirSync(dir).filter((name) => name.startsWith("github")), ["github.json"]);
});

test("a call delayed while making its break file isn't passed over for a new one", { timeout: 30000 }, async (t) => {
  const dir = folder(t);
  const file = path.join(dir, "github.json");
  const lock = `${file}.lock`;
  fs.writeFileSync(lock, "");
  const old = new Date(Date.now() - 60000);
  fs.utimesSync(lock, old, old);
  const breakFiles = () => fs.readdirSync(dir).filter((name) => /\.break\d*$/.test(name));

  // The marker has written its break file's record and stalled long enough to count as left;
  // its break file isn't there yet, so the reclaimer makes the first and, while the lock is
  // still that one, is about to remove it.
  const marker = racer(dir, file, "marker", "marking");
  await marker.paused;
  const record = fs.readdirSync(dir).find((name) => name.endsWith(".owner"));
  assert.ok(record, "the marker's record is written beside its break file");
  fs.utimesSync(path.join(dir, record), old, old);
  assert.deepEqual(breakFiles(), [], "no nameless break file is there to age out");
  const reclaimer = racer(dir, file, "reclaimer", "breaking");
  await reclaimer.paused;
  const [breaker] = breakFiles();
  assert.deepEqual(breakFiles(), [breaker]);
  assert.ok(readJson(path.join(dir, breaker)).token, "the break file names its maker");

  marker.go();
  await new Promise((resolve) => setTimeout(resolve, 500));
  assert.ok(!marker.entered(), "the marker waits on the running reclaimer");
  assert.deepEqual(breakFiles(), [breaker], "the marker doesn't make a second break file");
  assert.equal(fs.readFileSync(lock, "utf8"), "", "the lock being taken back is still there");

  reclaimer.go();
  for (const call of [reclaimer, marker]) {
    const { code, stderr } = await call.done;
    assert.equal(code, 0, stderr);
    assert.ok(call.entered());
  }
  assert.deepEqual(readJson(file).labels.slice(SEEDED.length).map(([, name]) => name).sort(), ["marker", "reclaimer"]);
  assert.deepEqual(fs.readdirSync(dir).filter((name) => name.startsWith("github")), ["github.json"]);
});

test("a real filesystem error fails at once with its path and code", { timeout: 30000 }, async (t) => {
  const missing = path.join(folder(t), "missing");
  const started = Date.now();
  const { code, stderr } = await createLabel(path.join(missing, "github.json"), "lost").done;
  assert.equal(code, 1);
  assert.ok(Date.now() - started < 5000, "it fails at once");
  assert.match(stderr, /ENOENT/);
  assert.ok(stderr.includes(missing), stderr);
  assert.doesNotMatch(stderr, /stayed locked/);
});
