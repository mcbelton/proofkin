// Cases for scripts/e2e-changed.mjs, the worker's e2e check (#5195): which browser specs it runs
// for a change, what it sets up for them, and how it ends. The real script runs in Git worktrees
// of a small repository whose origin/main has moved on, each with a copy of the script. npm,
// Cargo and Playwright are those of tests/fixtures/e2e_tools.cjs: nothing is installed, built or
// downloaded, and any other program is refused. tests/ui.rs runs this with node.
//
//   node tests/e2e_changed.test.cjs
//   node --test-name-pattern="network" tests/e2e_changed.test.cjs
const assert = require("node:assert/strict");
const { execFileSync, spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { after, describe, test } = require("node:test");
const { setTimeout: sleep } = require("node:timers/promises");
const { pathToFileURL } = require("node:url");

const TOOLS = path.join(__dirname, "fixtures", "e2e_tools.cjs");
require(TOOLS).guard();

const source = path.join(__dirname, "..");
const windows = process.platform === "win32";
const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "e2e-changed-")));
after(() => fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }));

const write = (file, text) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
};

// Git reads none of this machine's settings, nor those of a hook that runs these tests.
for (const name of Object.keys(process.env)) if (/^GIT_/i.test(name)) delete process.env[name];
write(path.join(tmp, "gitconfig"), "[user]\n\tname = Test\n\temail = test@example.com\n");
Object.assign(process.env, { GIT_CONFIG_GLOBAL: path.join(tmp, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1" });
const git = (cwd, ...args) => execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();

// What the runner gets of this machine: no PATH, and nothing that steers npm, Cargo or Playwright.
const machineEnv = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:PATH|CI|E2E_.*|NODE_.*|npm_.*|CARGO.*|PLAYWRIGHT.*|PROOFKIN.*|.*PROXY)$/i.test(name)));
const npmFolder = path.join(tmp, "npm-bin");
write(path.join(npmFolder, windows ? "npm.cmd" : "npm"), "");
write(path.join(npmFolder, "node_modules", "npm", "bin", "npm-cli.js"), "");

/** Two direct packages, one that the first needs, and one for another system. */
const lockfile = (version) => `${JSON.stringify({
  name: "stand-in",
  version,
  packages: {
    "": { name: "stand-in" },
    ...Object.fromEntries(["@axe-core/playwright", "@playwright/test", "axe-core"].map((name) => [`node_modules/${name}`, { version }])),
    "node_modules/fsevents": { version, optional: true },
  },
})}\n`;
const load = (root) => import(pathToFileURL(path.join(root, "scripts", "e2e-changed.mjs")).href);

/** The repository the worktrees are of, made once. */
const seeded = (async () => {
  const seed = path.join(tmp, "seed");
  const { SPECS_OF } = await load(source);
  write(path.join(seed, "scripts", "e2e-changed.mjs"), fs.readFileSync(path.join(source, "scripts", "e2e-changed.mjs")));
  write(path.join(seed, ".gitignore"), "/target\n");
  write(path.join(seed, "e2e", ".gitignore"), "node_modules/\nux-report/\nruns/\n");
  write(path.join(seed, "e2e", "package.json"), JSON.stringify({ devDependencies: { "@axe-core/playwright": "1", "@playwright/test": "1" } }));
  write(path.join(seed, "e2e", "package-lock.json"), lockfile("1.0.0"));
  write(path.join(seed, "src", "lib.rs"), "\n");
  write(path.join(seed, "ui", "unmapped.js"), "\n");
  const specs = ["full-page-scroll.spec.mjs", "nested/page-scroll.spec.mjs", "unmapped.spec.mjs", "moved-on.spec.mjs"];
  for (const [file, named] of SPECS_OF) {
    write(path.join(seed, file), "\n");
    specs.push(...named);
  }
  for (const spec of specs) write(path.join(seed, "e2e", "tests", spec), "\n");
  git(seed, "init", "-q", "-b", "main");
  git(seed, "add", ".");
  git(seed, "commit", "-q", "-m", "base");
  const base = git(seed, "rev-parse", "HEAD");
  // What main got since then is no part of a step's change.
  write(path.join(seed, "e2e", "tests", "moved-on.spec.mjs"), "// main\n");
  write(path.join(seed, "ui", "workers.js"), "// main\n");
  git(seed, "commit", "-q", "-a", "-m", "main moves on");
  git(seed, "update-ref", "refs/remotes/origin/main", "HEAD");
  return { seed, base };
})();

let trees = 0;

/** A new worktree with `edits` (files to append to, or to delete for null), on a machine whose
 * browser cache is `browsers`. */
async function worktree(edits = {}, browsers = null) {
  const { seed, base } = await seeded;
  const name = `tree-${++trees}`;
  const root = path.join(tmp, name);
  git(seed, "worktree", "add", "-q", "--detach", root, base);
  const tools = path.join(tmp, `${name}-tools`);
  fs.mkdirSync(tools);
  const tree = { root, tools, e2e: path.join(root, "e2e"), browsers: browsers ?? path.join(tmp, `${name}-browsers`) };
  edit(tree, edits);
  return tree;
}

function edit({ root }, edits) {
  for (const [file, text] of Object.entries(edits)) {
    if (text === null) fs.rmSync(path.join(root, file));
    else {
      fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
      fs.appendFileSync(path.join(root, file), text);
    }
  }
}

const specFile = (spec) => `e2e/tests/${spec}`;
const PLAN_CARD = { [specFile("plan-card.spec.mjs")]: "// edited\n" };

function prepare(tree, plan, env) {
  write(path.join(tree.tools, "plan.json"), JSON.stringify(plan));
  for (const file of ["calls.jsonl", "ran.json"]) fs.rmSync(path.join(tree.tools, file), { force: true });
  return { ...machineEnv, PATH: npmFolder, E2E_TOOLS: tree.tools, PLAYWRIGHT_BROWSERS_PATH: tree.browsers, ...env };
}

/** What the stand-ins were started with since prepare(), and the specs Playwright's ran. */
function happened(tree) {
  const read = (file) => (fs.existsSync(path.join(tree.tools, file)) ? fs.readFileSync(path.join(tree.tools, file), "utf8") : "");
  const calls = read("calls.jsonl").split("\n").filter(Boolean).map((line) => JSON.parse(line));
  return { calls, tools: calls.map((call) => call.tool), ran: JSON.parse(read("ran.json") || "null"), of: (tool) => calls.find((call) => call.tool === tool) };
}

/** Runs the worktree's own copy of the script, with `plan` for the stand-ins. */
async function check(tree, { plan = {}, env = {}, ...options } = {}) {
  const runner = await load(tree.root);
  const said = [];
  const failed = [];
  const code = await runner.main({
    cwd: tree.root, env: prepare(tree, plan, env), processors: 4,
    say: (line) => said.push(line), fail: (line) => failed.push(line), ...options,
  });
  assert.equal(failed.length, code === 0 ? 0 : 1, failed.join("\n"));
  if (code !== 0) assert.doesNotMatch(failed[0], /\n/);
  return { code, said: said.join("\n"), failed: failed[0] ?? "", ...happened(tree) };
}

const COLD = ["npm", "launch", "install", "launch", "cargo", "test"];
const WARM = ["launch", "cargo", "test"];

/** A failure of the machine, which says so and that no spec ran. */
function assertMachine(result, why) {
  assert.equal(result.code, 75, result.failed);
  assert.match(result.failed, /^Missing on this worker: .* No browser spec ran\. This isn't a fault in the step's code/);
  assert.match(result.failed, why);
  assert.equal(result.ran, null);
}

describe("the e2e check of a change", { concurrency: 4 }, () => {
test("a change without a spec or a mapped page file passes before any setup", async () => {
  for (const [edits, why] of [
    [{}, /nothing changed since [0-9a-f]{12}/],
    [{ "src/lib.rs": "// edited\n", "docs/new.md": "new\n" }, /none of the 2 files changed since/],
    [{ "ui/unmapped.js": "// edited\n" }, /none of the 1 files changed since/],
    [{ [specFile("unmapped.spec.mjs")]: null }, /none of the 1 files changed since/],
    [{ "e2e/tests/helper.mjs": "new\n", "e2e/other.spec.mjs": "new\n" }, /none of the 2 files changed since/],
  ]) {
    const tree = await worktree(edits);
    const result = await check(tree);
    assert.equal(result.code, 0);
    assert.match(result.said, /^Passed with no browser spec to run: /);
    assert.match(result.said, why);
    assert.deepEqual(result.calls, []);
    for (const made of ["e2e/node_modules", "target"]) assert.ok(!fs.existsSync(path.join(tree.root, made)), made);
  }
});

test("added and edited specs run, committed or not, without deleted ones or what main changed", async () => {
  const tree = await worktree({ [specFile("committed.spec.mjs")]: "new\n" });
  git(tree.root, "add", ".");
  git(tree.root, "commit", "-q", "-m", "the step's own commit");
  edit(tree, {
    ...PLAN_CARD, [specFile("nested/added.spec.mjs")]: "new\n", [specFile("streams.spec.mjs")]: null,
  });
  const result = await check(tree);
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.ran, ["committed.spec.mjs", "nested/added.spec.mjs", "plan-card.spec.mjs"]);
});

test("a shallow clone fails until the history its message asks for is fetched, then runs its committed spec", async () => {
  const pushed = await worktree({ [specFile("committed.spec.mjs")]: "new\n" });
  git(pushed.root, "checkout", "-q", "-b", "shallow-step");
  git(pushed.root, "add", ".");
  git(pushed.root, "commit", "-q", "-m", "the step's own commit");
  const { seed } = await seeded;
  const root = path.join(tmp, "shallow");
  git(tmp, "clone", "-q", "--depth", "1", "--branch", "shallow-step", pathToFileURL(seed).href, root);
  const tree = { ...pushed, root, e2e: path.join(root, "e2e") };
  const result = await check(tree);
  assertMachine(result, /the history that HEAD shares with origin's default branch/);
  assert.deepEqual(result.calls, []);
  const fetch = /Run git (fetch --unshallow .*) in this checkout/.exec(result.failed);
  assert.ok(fetch, result.failed);
  git(root, ...fetch[1].split(" "));
  const fetched = await check(tree);
  assert.equal(fetched.code, 0, fetched.failed);
  assert.deepEqual(fetched.ran, ["committed.spec.mjs"]);
});

test("Git gets what is left of the check's time, and one that hangs isn't a missing branch", async () => {
  const tree = await worktree(PLAN_CARD);
  const { runProgram } = await load(tree.root);
  for (const hangs of [1, 3]) {
    const limits = [];
    let at = 0;
    const result = await check(tree, {
      now: () => at,
      async run(command, args, options) {
        assert.equal(command, "git");
        limits.push(options.limitMs / MINUTE);
        at += 3 * MINUTE;
        if (limits.length === hangs) return { code: null, error: null, timedOut: true, stdout: "", stderr: "" };
        return runProgram(command, args, options);
      },
    });
    assertMachine(result, /Git's answer: git .* didn't finish in the check's time/);
    assert.deepEqual(limits, [10, 7, 4].slice(0, hangs));
  }
});

test("a mapped page file runs its specs but for deleted ones", async () => {
  let result = await check(await worktree({ "ui/app/70-live.js": "// edited\n" }));
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.ran, ["live-data.spec.mjs", "streams.spec.mjs"]);
  result = await check(await worktree({ "ui/workers.js": "// edited\n", [specFile("worker-row-layout.spec.mjs")]: null }));
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.ran, ["worker-dialog-layout.spec.mjs"]);
});

test("specs are deduplicated, at most six are mapped, and the order of the edits doesn't matter", async () => {
  let result = await check(await worktree({ "ui/standin-setup.js": "// edited\n", "ui/standin.js": "// edited\n" }));
  assert.deepEqual(result.ran, ["standin-messages.spec.mjs", "standin-setup.spec.mjs"]);
  const filters = ({ of }) => of("test").args.slice(1).filter((arg) => !arg.startsWith("--"));
  assert.equal(filters(result).length, 2);

  // Two edited specs, one of them mapped too, don't count toward the six.
  const { SPECS_OF } = await load(source);
  const edits = [...SPECS_OF.map(([file]) => [file, "// edited\n"]),
    [specFile("approval-messages.spec.mjs"), "// edited\n"], [specFile("unmapped.spec.mjs"), "// edited\n"]];
  result = await check(await worktree(Object.fromEntries(edits)));
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.ran, [
    "approval-messages.spec.mjs", "kb-new-dialog.spec.mjs", "recoverable.spec.mjs", "standin-messages.spec.mjs",
    "standin-setup.spec.mjs", "unmapped.spec.mjs", "worker-dialog-layout.spec.mjs", "worker-row-layout.spec.mjs",
  ]);
  assert.equal(filters(result).length, 8);
  const reversed = await check(await worktree(Object.fromEntries(edits.reverse())));
  assert.deepEqual(filters(reversed), filters(result));
});

test("a step that continues another's work runs the specs of its own change alone", async () => {
  // The earlier step's page files alone fill the six mapped places.
  const { SPECS_OF } = await load(source);
  const own = "ui/app/70-live.js";
  const tree = await worktree({
    ...Object.fromEntries(SPECS_OF.filter(([file]) => file !== own).map(([file]) => [file, "// earlier\n"])),
    [specFile("earlier.spec.mjs")]: "new\n",
  });
  git(tree.root, "add", ".");
  git(tree.root, "commit", "-q", "-m", "the earlier step");
  const E2E_BASE = git(tree.root, "rev-parse", "HEAD");
  const none = await check(tree, { env: { E2E_BASE } });
  assert.equal(none.code, 0, none.failed);
  assert.match(none.said, new RegExp(`nothing changed since ${E2E_BASE.slice(0, 12)}`));

  edit(tree, { [specFile("committed.spec.mjs")]: "new\n" });
  git(tree.root, "add", ".");
  git(tree.root, "commit", "-q", "-m", "the step's own commit");
  edit(tree, { [own]: "// edited\n" });
  const result = await check(tree, { env: { E2E_BASE } });
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.ran, ["committed.spec.mjs", "live-data.spec.mjs", "streams.spec.mjs"]);

  // Without it, as in a shell, the whole branch counts, and the step's own page file has no place.
  const branch = await check(tree);
  assert.equal(branch.code, 0, branch.failed);
  assert.ok(branch.ran.includes("earlier.spec.mjs") && !branch.ran.includes("streams.spec.mjs"), branch.ran.join());
});

test("E2E_BASE that isn't a commit of the checkout by its full ID fails before any setup", async () => {
  const tree = await worktree(PLAN_CARD);
  for (const name of ["HEAD", "--all", git(tree.root, "rev-parse", "--short", "HEAD"), "0".repeat(40), git(tree.root, "rev-parse", "HEAD^{tree}")]) {
    const result = await check(tree, { env: { E2E_BASE: name } });
    assert.equal(result.code, 2, name);
    assert.match(result.failed, /^E2E_BASE=.* isn't the full ID of a commit in /);
    assert.deepEqual(result.calls, [], name);
  }
});

test("every page file and spec the table names is in the repository", async () => {
  const { SPECS_OF } = await load(source);
  const files = SPECS_OF.flatMap(([file, specs]) => [file, ...specs.map(specFile)]);
  assert.deepEqual(files.filter((file) => !fs.existsSync(path.join(source, file))), []);
  assert.equal(new Set(SPECS_OF.map(([file]) => file)).size, SPECS_OF.length);
});

test("E2E_ONLY runs exactly the spec it names, whatever changed", async () => {
  const tree = await worktree({ ...PLAN_CARD, "ui/app.css": "/* edited */\n" });
  const result = await check(tree, { env: { E2E_ONLY: "page-scroll.spec.mjs" } });
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.ran, ["page-scroll.spec.mjs"]);
});

test("E2E_ONLY that names no spec fails before any setup", async () => {
  const tree = await worktree(PLAN_CARD);
  for (const name of [
    "page-scroll", "tests/page-scroll.spec.mjs", "../tests/page-scroll.spec.mjs", "nested/page-scroll.spec.mjs",
    ".*.spec.mjs", "--list.spec.mjs", "page-scroll.spec.mjs plan-card.spec.mjs", " ",
    "gone.spec.mjs", "PAGE-SCROLL.spec.mjs",
  ]) {
    const result = await check(tree, { env: { E2E_ONLY: name } });
    assert.equal(result.code, 2, name);
    assert.match(result.failed, /^E2E_ONLY/);
    assert.deepEqual(result.calls, [], name);
  }
});

test("a machine without the packages and Chromium gets both once, and a warm one neither", async () => {
  const tree = await worktree(PLAN_CARD);
  const cold = await check(tree);
  assert.equal(cold.code, 0, cold.failed);
  assert.deepEqual(cold.tools, COLD);
  assert.deepEqual(cold.of("npm").args.slice(0, 2), ["ci", "--ignore-scripts"]);
  assert.deepEqual(cold.of("install").args, ["install", "chromium"]);
  // An install mustn't remove the browsers of other projects on the machine.
  assert.equal(cold.of("install").env.PLAYWRIGHT_SKIP_BROWSER_GC, "1");
  for (const tool of ["npm", "launch", "install", "test"]) assert.equal(cold.of(tool).cwd, tree.e2e, tool);
  assert.equal(cold.of("cargo").cwd, tree.root);

  const warm = await check(tree);
  assert.equal(warm.code, 0, warm.failed);
  assert.deepEqual(warm.tools, WARM);

  fs.rmSync(tree.browsers, { recursive: true });
  assert.deepEqual((await check(tree)).tools, ["launch", "install", "launch", "cargo", "test"]);
});

test("packages of another lockfile, or of an install cut short, are installed again", async () => {
  const tree = await worktree(PLAN_CARD);
  await check(tree);
  write(path.join(tree.e2e, "package-lock.json"), lockfile("1.1.0"));
  const updated = await check(tree);
  assert.deepEqual(updated.tools, COLD);
  assert.deepEqual(updated.of("launch").args, ["1.1.0"]);
  assert.deepEqual((await check(tree)).tools, WARM);

  write(path.join(tree.e2e, "package-lock.json"), lockfile("1.2.0"));
  assertMachine(await check(tree, { plan: { npm: { exit: 1, stderr: "npm error code ECONNRESET" } } }), /ECONNRESET/);
  assert.deepEqual((await check(tree)).tools, COLD);
});

test("the packages are installed where npm leaves out devDependencies, and again when one is missing", async () => {
  const tree = await worktree(PLAN_CARD);
  const production = { NODE_ENV: "production", npm_config_omit: "dev" };
  const without = await check(tree, { env: production, plan: { npm: { omits: ["@axe-core/playwright"] } } });
  assertMachine(without, /npm ci passed without installing @axe-core\/playwright as the lockfile has it\./);
  assert.deepEqual(without.tools, ["npm"]);
  // That install isn't taken for a whole one.
  const whole = await check(tree, { env: production });
  assert.equal(whole.code, 0, whole.failed);
  assert.deepEqual(whole.tools, COLD);
  fs.rmSync(path.join(tree.e2e, "node_modules", "@axe-core"), { recursive: true });
  assert.deepEqual((await check(tree)).tools, ["npm", ...WARM]);
});

test("a package that another one needs is installed again when it is missing or of another version", async () => {
  const tree = await worktree(PLAN_CARD);
  assertMachine(await check(tree, { plan: { npm: { omits: ["axe-core"] } } }), /npm ci passed without installing axe-core as /);
  assert.deepEqual((await check(tree)).tools, COLD);
  assert.deepEqual((await check(tree)).tools, WARM);
  const needed = path.join(tree.e2e, "node_modules", "axe-core");
  fs.rmSync(needed, { recursive: true });
  assert.deepEqual((await check(tree)).tools, ["npm", ...WARM]);
  write(path.join(needed, "package.json"), JSON.stringify({ name: "axe-core", version: "0.9.0" }));
  assert.deepEqual((await check(tree)).tools, ["npm", ...WARM]);
  assert.deepEqual((await check(tree)).tools, WARM);
});

test("the specs get the agent Cargo built where its configuration sets another build.target", async () => {
  const tree = await worktree(PLAN_CARD);
  const program = windows ? "proofkin.exe" : "proofkin";
  // An older build's is still in the usual place.
  write(path.join(tree.root, "target", "debug", program), "older");
  const result = await check(tree, { plan: { cargo: { buildTarget: "another-target" } } });
  assert.equal(result.code, 0, result.failed);
  const { env: given } = result.of("test");
  assert.equal(given.PROOFKIN_BIN, path.join(tree.root, "target", "another-target", "debug", program));
});

test("two worktrees at once share a machine's Chromium and each build and run their own agent", async () => {
  const first = await worktree(PLAN_CARD);
  await check(first);
  const second = await worktree(PLAN_CARD, first.browsers);
  const elsewhere = { CARGO_TARGET_DIR: path.join(tmp, "elsewhere"), CARGO_BUILD_TARGET: "another-target" };
  const results = await Promise.all([first, second].map((tree) => check(tree, { env: elsewhere })));
  assert.deepEqual(results.map((result) => result.tools), [WARM, ["npm", ...WARM]]);
  [first, second].forEach((tree, index) => {
    const target = path.join(tree.root, "target");
    const cargo = results[index].of("cargo");
    assert.deepEqual(cargo.args, ["build", "--locked", "--features", "test-peers", "--target-dir", target, "--message-format", "json-render-diagnostics"]);
    assert.equal(cargo.env.CARGO_BUILD_TARGET, undefined);
    const agent = results[index].of("test").env.PROOFKIN_BIN;
    assert.equal(agent, path.join(target, "debug", windows ? "proofkin.exe" : "proofkin"));
    assert.ok(fs.existsSync(agent));
  });
  assert.ok(!fs.existsSync(elsewhere.CARGO_TARGET_DIR));
});

test("two runs at once in one worktree take turns", async () => {
  const tree = await worktree(PLAN_CARD);
  const runner = await load(tree.root);
  const env = prepare(tree, {}, {});
  const run = () => runner.main({ cwd: tree.root, env, processors: 4, say: () => {}, fail: assert.fail });
  assert.deepEqual(await Promise.all([run(), run()]), [0, 0]);
  assert.deepEqual(happened(tree).tools, [...COLD, ...WARM]);
});

test("a run that finds a stale lock leaves the one that another run took meanwhile", async (t) => {
  const { takeLock } = await load(source);
  const dir = path.join(tmp, "locks", "e2e.lock");
  const ended = 999_999_999;
  write(path.join(dir, `${ended}.ended`), "");
  const soon = { limitMs: 0, pollMs: 5 };
  // Another run takes the stale lock over right after this one found its owner gone.
  let other = null;
  const { kill } = process;
  t.mock.method(process, "kill", (pid, signal) => {
    if (pid !== ended) return kill.call(process, pid, signal);
    fs.rmSync(dir, { recursive: true });
    other = takeLock(dir, soon);
    throw Object.assign(new Error("gone"), { code: "ESRCH" });
  });
  // And a third one tries whenever the lock's place is free.
  let third = null;
  const { renameSync } = fs;
  t.mock.method(fs, "renameSync", (from, to) => {
    renameSync(from, to);
    if (from === dir) third ??= takeLock(dir, soon);
  });
  assert.equal(await takeLock(dir, { ...soon, limitMs: 50 }), null);
  const release = await other;
  assert.ok(release);
  assert.equal(await (third ?? takeLock(dir, soon)), null);
  await release();
  // What a run cut short while it ended can leave: the folder alone.
  fs.mkdirSync(dir);
  const last = await takeLock(dir, { limitMs: 5000, pollMs: 5 });
  assert.ok(last);
  await last();
  assert.deepEqual(fs.readdirSync(path.dirname(dir)), []);
});

const OFFLINE = [
  ["npm error code ENOTFOUND\nnpm error network request to https://registry.npmjs.org/x failed", /ENOTFOUND/],
  ["npm error code E407\nnpm error 407 Proxy Authentication Required", /E407/],
  ["npm error tunneling socket could not be established, proxy=http://me:secret@proxy.example:8080", /tunneling socket.*http:\/\/proxy\.example:8080/],
];

test("a network or proxy that fails is the machine's failure, without the proxy's password", async () => {
  const tree = await worktree(PLAN_CARD);
  for (const [stderr, why] of OFFLINE) {
    const result = await check(tree, { plan: { npm: { exit: 1, stderr } } });
    assertMachine(result, /the network or proxy failed/);
    assert.match(result.failed, why);
    assert.doesNotMatch(result.failed, /secret/);
    assert.deepEqual(result.tools, ["npm"]);
  }
  let result = await check(tree, { plan: { install: { exit: 1, stderr: "Error: getaddrinfo ENOTFOUND cdn.playwright.dev" } } });
  assertMachine(result, /Playwright's Chromium, as the network or proxy failed \(.*cdn\.playwright\.dev/);
  assert.deepEqual(result.tools, ["npm", "launch", "install"]);
  result = await check(tree, { plan: { cargo: { exit: 101, stderr: "error: failed to download from `https://index.crates.io`\n\nCaused by:\n  [7] Could not connect" } } });
  assertMachine(result, /the test agent's crates, as the network or proxy failed/);
  // Nothing of it sticks: with the network back, the check goes on from what it has.
  result = await check(tree);
  assert.equal(result.code, 0, result.failed);
  assert.deepEqual(result.tools, WARM);
});

test("a machine without npm, Cargo, a linker or a Chromium that starts says which", async () => {
  const tree = await worktree(PLAN_CARD);
  let result = await check(tree, { npm: () => null });
  assertMachine(result, /worker: npm\./);
  assert.deepEqual(result.calls, []);
  result = await check(tree, { plan: { launch: { stderr: "error while loading shared libraries: libnss3.so" } } });
  assertMachine(result, /a Chromium that starts \(.*libnss3\.so/);
  assert.deepEqual(result.tools, COLD.slice(0, 4));
  assertMachine(await check(tree, { plan: { cargo: { missing: true } } }), /Cargo \(ENOENT\)/);
  const linker = "error: linker `cc` not found\n\nerror: could not compile `proofkin` (bin \"proofkin\") due to 1 previous error";
  assertMachine(await check(tree, { plan: { cargo: { exit: 101, stderr: linker } } }), /linker `cc` not found/);
});

test("npm is found beside node or on PATH, and started without a shell", async () => {
  const { npmCommand } = await load(source);
  const script = path.join("node_modules", "npm", "bin", "npm-cli.js");
  const away = path.join(tmp, "no-npm", "bin", "node");
  const beside = path.join(tmp, "with-npm", "bin", "node");
  const installed = windows ? path.join(path.dirname(beside), script) : path.join(tmp, "with-npm", "lib", script);
  write(installed, "");
  assert.deepEqual(npmCommand({ PATH: "" }, beside), { command: beside, args: [installed] });
  const folder = path.join(tmp, "path-npm");
  const onPath = path.join(folder, script);
  write(onPath, "");
  if (windows) write(path.join(folder, "npm.cmd"), "");
  else fs.symlinkSync(onPath, path.join(folder, "npm"));
  assert.deepEqual(npmCommand({ PATH: [path.join(tmp, "empty"), folder].join(path.delimiter) }, away), { command: away, args: [onPath] });
  assert.equal(npmCommand({ PATH: path.join(tmp, "empty") }, away), null);
});

test("a lockfile that is missing or doesn't match is the repository's to fix", async () => {
  const tree = await worktree(PLAN_CARD);
  let result = await check(tree, { plan: { npm: { exit: 1, stderr: "npm error code EUSAGE" } } });
  assert.equal(result.code, 2);
  assert.match(result.failed, /npm ci refused e2e\/package-lock\.json/);
  assert.deepEqual(result.tools, ["npm"]);
  fs.rmSync(path.join(tree.e2e, "package-lock.json"));
  result = await check(tree);
  assert.equal(result.code, 2);
  assert.match(result.failed, /package-lock\.json isn't in the repository/);
  assert.deepEqual(result.calls, []);
});

test("an agent that doesn't compile fails with Cargo's status, even when its code names network errors", async () => {
  const tree = await worktree(PLAN_CARD);
  const ends = "\n\nerror: could not compile `proofkin` (lib) due to 1 previous error";
  for (const stderr of [
    `error[E0308]: mismatched types\n 7 |     retry("ECONNREFUSED")${ends}`,
    `error: expected \`;\`, found \`}\`\n 7 |     retry("ECONNREFUSED")${ends}`,
  ]) {
    const result = await check(tree, { plan: { cargo: { exit: 101, stderr } } });
    assert.equal(result.code, 101, result.failed);
    assert.match(result.failed, /^The test agent didn't build/);
    assert.equal(result.ran, null);
  }
});

test("the check ends with Playwright's own status, and passes only with a report of every spec", async () => {
  const tree = await worktree({ ...PLAN_CARD, [specFile("streams.spec.mjs")]: "// edited\n" });
  assert.equal((await check(tree)).code, 0);
  for (const exit of [1, 3]) {
    const result = await check(tree, { plan: { test: { exit } } });
    assert.equal(result.code, exit);
    assert.match(result.failed, /^The browser specs failed \(plan-card\.spec\.mjs, streams\.spec\.mjs\).*e2e\/test-results/);
  }
  // The report the runs above left isn't taken for this run's.
  let result = await check(tree, { plan: { test: { noReport: true } } });
  assert.equal(result.code, 2);
  assert.match(result.failed, /left no report/);
  result = await check(tree, { plan: { test: { inNoProject: ["streams.spec.mjs"] } } });
  assert.equal(result.code, 2);
  assert.match(result.failed, /No project of e2e\/playwright\.config\.mjs runs streams\.spec\.mjs:/);
});

test("a spec that no project runs isn't taken for one of its name in another folder", async () => {
  const tree = await worktree({ [specFile("page-scroll.spec.mjs")]: "// edited\n", [specFile("nested/page-scroll.spec.mjs")]: "// edited\n" });
  const both = await check(tree);
  assert.equal(both.code, 0, both.failed);
  assert.deepEqual(both.ran, ["nested/page-scroll.spec.mjs", "page-scroll.spec.mjs"]);
  for (const spec of both.ran) {
    const result = await check(tree, { plan: { test: { inNoProject: [spec] } } });
    assert.equal(result.code, 2);
    assert.ok(result.failed.includes(`playwright.config.mjs runs ${spec}: `), result.failed);
  }
});

test("the JSON report goes where the worker asks, and else where the config puts it", async () => {
  const tree = await worktree(PLAN_CARD);
  const own = path.join(tree.e2e, "ux-report", "report.json");
  const absolute = path.join(tmp, "worker reports", "report.json");
  const relative = path.join("target", "asked.json");
  for (const [asked, file, exit] of [[absolute, absolute, 0], [relative, path.join(tree.root, relative), 1]]) {
    const result = await check(tree, { env: { PLAYWRIGHT_JSON_OUTPUT_FILE: asked }, plan: { test: { exit } } });
    assert.equal(result.code, exit, result.failed);
    assert.equal(result.of("test").env.PLAYWRIGHT_JSON_OUTPUT_FILE, file);
    assert.deepEqual(JSON.parse(fs.readFileSync(file, "utf8")).suites.map((suite) => suite.file), ["plan-card.spec.mjs"]);
    assert.ok(!fs.existsSync(own));
  }
  const result = await check(tree);
  assert.equal(result.code, 0, result.failed);
  assert.ok(!result.of("test").args.some((arg) => arg.startsWith("--reporter")));
  assert.ok(fs.existsSync(own));
});

test("with E2E_OUTPUT_DIR, the report is read there and another run's is left alone", async () => {
  const tree = await worktree(PLAN_CARD);
  const others = path.join(tree.e2e, "ux-report", "report.json");
  write(others, "another run's");
  const env = { E2E_OUTPUT_DIR: "runs/one" };
  let result = await check(tree, { env });
  assert.equal(result.code, 0, result.failed);
  assert.ok(fs.existsSync(path.join(tree.e2e, "runs", "one", "ux-report", "report.json")));
  result = await check(tree, { env, plan: { test: { exit: 1 } } });
  assert.match(result.failed, /screenshots and traces are in e2e\/runs\/one\/test-results\./);
  // The report the runs above left there isn't taken for this run's.
  result = await check(tree, { env, plan: { test: { noReport: true } } });
  assert.equal(result.code, 2);
  assert.match(result.failed, /left no report to read at .*one/);
  assert.equal(fs.readFileSync(others, "utf8"), "another run's");
});

test("Playwright gets one browser worker for each four processors, and at least one", async () => {
  const tree = await worktree(PLAN_CARD);
  for (const [processors, workers] of [[1, 1], [7, 1], [8, 2]]) {
    const { of } = await check(tree, { processors });
    assert.deepEqual(of("test").args.filter((arg) => arg.startsWith("--workers")), [`--workers=${workers}`], `${processors}`);
  }
});

const MINUTE = 60_000;

/** A clock that only the runner's programs move, by the minutes `took` says for each, and the
 * time each program was given. `hangs` is the tool to stop after three seconds. */
async function clocked(tree, took, hangs = null) {
  const { runProgram } = await load(tree.root);
  let at = 0;
  const limits = {};
  const toolOf = (command, args) => {
    if (command === "git" || command === "cargo") return command;
    if (args[0] === "--input-type=module") return "launch";
    return args[1] === "test" || args[1] === "install" ? args[1] : "npm";
  };
  return {
    limits,
    now: () => at,
    async run(command, args, options) {
      const tool = toolOf(command, args);
      limits[tool] = options.limitMs;
      const done = await runProgram(command, args, tool === hangs ? { ...options, limitMs: 3000, stopMs: 500 } : options);
      at += (took[tool] ?? 0) * MINUTE;
      return done;
    },
  };
}

test("the specs get what setup leaves of ten minutes, and the build doesn't count", async () => {
  const tree = await worktree(PLAN_CARD);
  let clock = await clocked(tree, { npm: 2, install: 1, cargo: 25 });
  let result = await check(tree, clock);
  assert.equal(result.code, 0, result.failed);
  assert.ok(result.of("test").args.includes(`--global-timeout=${7 * MINUTE}`), result.of("test").args.join(" "));
  assert.deepEqual([clock.limits.npm, clock.limits.install, clock.limits.cargo], [10 * MINUTE, 8 * MINUTE, undefined]);
  // Playwright gets a little longer than it gives its tests, to stop them and write its report.
  assert.equal(clock.limits.test, 7 * MINUTE + 30_000);

  // It ended the tests at its own limit: a failure that says why.
  clock = await clocked(tree, { test: 10 });
  result = await check(tree, { ...clock, plan: { test: { exit: 1 } } });
  assert.equal(result.code, 1);
  assert.match(result.failed, /They ran out of the check's 10 minutes/);

  fs.rmSync(tree.browsers, { recursive: true });
  result = await check(tree, await clocked(tree, { install: 10 }));
  assertMachine(result, /time: the setup took all/);
});

/** Waits up to `ms` for the program that a hanging tool of `tree` started to have ended. */
async function heldEnds(tree, ms) {
  const pid = Number(fs.readFileSync(path.join(tree.tools, "held.pid"), "utf8"));
  for (const until = Date.now() + ms; ; await sleep(20)) {
    try {
      process.kill(pid, 0);
    } catch (error) {
      assert.equal(error.code, "ESRCH");
      return;
    }
    assert.ok(Date.now() < until, `${pid}, which the stopped tool had started, still runs`);
  }
}

test("what hangs is stopped with what it started: an install as the machine's failure, the specs with 124", async () => {
  const tree = await worktree(PLAN_CARD);
  let result = await check(tree, { ...await clocked(tree, {}, "npm"), plan: { npm: { hang: true } } });
  assertMachine(result, /npm ci --ignore-scripts in e2e didn't finish in the check's time/);
  await heldEnds(tree, 1000);
  // Here the tool ends when interrupted, and what it started doesn't.
  result = await check(tree, { ...await clocked(tree, {}, "test"), plan: { test: { hang: true, stubborn: true } } });
  assert.equal(result.code, 124, result.failed);
  assert.match(result.failed, /^Stopped the browser specs: they ran past the check's 10 minutes \(plan-card\.spec\.mjs\)/);
  await heldEnds(tree, 1000);
});

// On Windows the worker ends the check's job, which has all of them (src/check_cost.rs).
test("what the check started ends with it when the check itself is killed", { skip: windows }, async () => {
  const tree = await worktree(PLAN_CARD);
  for (const [signal, plan] of [["SIGKILL", { hang: true, stubborn: true }], ["SIGTERM", { hang: true }]]) {
    fs.rmSync(path.join(tree.tools, "held.pid"), { force: true });
    const env = { ...prepare(tree, { npm: plan }, {}), E2E_TOOLS_GUARD: "1", PATH: process.env.PATH };
    const runner = spawn(process.execPath, ["--require", TOOLS, path.join("scripts", "e2e-changed.mjs")], { cwd: tree.root, env, stdio: "ignore" });
    const ended = new Promise((resolve) => runner.once("exit", (code, by) => resolve(by)));
    for (const until = Date.now() + 30_000; !fs.existsSync(path.join(tree.tools, "held.pid")); await sleep(20)) assert.ok(Date.now() < until);
    runner.kill(signal);
    assert.equal(await ended, signal);
    await heldEnds(tree, 5000);
  }
});

test("the committed lockfile is of e2e/package.json, and CI installs by it", () => {
  const json = (file) => JSON.parse(fs.readFileSync(path.join(source, "e2e", file), "utf8"));
  const [manifest, { packages }] = [json("package.json"), json("package-lock.json")];
  const { "": locked, ...installed } = packages;
  assert.deepEqual([locked.devDependencies, locked.engines], [manifest.devDependencies, manifest.engines]);
  for (const name of Object.keys(manifest.devDependencies)) assert.ok(installed[`node_modules/${name}`], name);
  for (const [name, { version, integrity }] of Object.entries(installed)) {
    assert.match(version, /^\d+\.\d+\.\d+/, name);
    assert.match(integrity, /^sha512-/, name);
  }
  const ux = fs.readFileSync(path.join(source, ".github", "workflows", "ux.yml"), "utf8");
  assert.deepEqual(ux.match(/\bnpm (?:ci|i|install)\b.*/g), Array(3).fill("npm ci --ignore-scripts"));
});

test("the command itself ends with the check's status and its reason last", async () => {
  const tree = await worktree(PLAN_CARD);
  const report = path.join(tmp, "command", "report.json");
  const command = (env, plan = {}) => {
    const full = { ...prepare(tree, plan, env), E2E_TOOLS_GUARD: "1", PATH: process.env.PATH };
    const done = spawnSync(process.execPath, ["--require", TOOLS, path.join("scripts", "e2e-changed.mjs")], { cwd: tree.root, env: full, encoding: "utf8" });
    return { status: done.status, out: done.stdout.trim().split(/\r?\n/).at(-1), err: done.stderr.trim().split(/\r?\n/).at(-1), ...happened(tree) };
  };
  const passed = command({ PLAYWRIGHT_JSON_OUTPUT_FILE: report });
  assert.equal(passed.status, 0, passed.err);
  assert.equal(passed.out, "The browser specs passed: plan-card.spec.mjs");
  assert.deepEqual(passed.tools, COLD);
  assert.ok(fs.existsSync(report));
  const failed = command({}, { test: { exit: 1, stderr: "1 failed" } });
  assert.equal(failed.status, 1);
  assert.match(failed.err, /^The browser specs failed/);
  const invalid = command({ E2E_ONLY: "gone.spec.mjs" });
  assert.equal(invalid.status, 2);
  assert.match(invalid.err, /^E2E_ONLY names gone\.spec\.mjs/);
  assert.deepEqual(invalid.calls, []);
});

test("nothing the command writes has a proxy's password, whichever tool wrote it", async () => {
  const tree = await worktree(PLAN_CARD);
  // npm has one proxy from its own settings, which the check doesn't know, and one from HTTPS_PROXY.
  const env = { ...prepare(tree, {}, { HTTPS_PROXY: "http://me:hidden%40word@proxy.example:8080" }), E2E_TOOLS_GUARD: "1", PATH: process.env.PATH };
  const leak = ["proxy=http://me:sec", "ret@proxy.example:8080\nProxy-Authorization: Basic c2VjcmV0\n", "login hidden@word or hidden%40", "word refused, ECONNRESET"];
  for (const [tool, exit] of [["npm", 1], ["npm", 0], ["install", 1], ["cargo", 101], ["test", 1]]) {
    fs.rmSync(tree.browsers, { recursive: true, force: true });
    write(path.join(tree.tools, "plan.json"), JSON.stringify({ [tool]: { exit, stderr: leak } }));
    const done = spawnSync(process.execPath, ["--require", TOOLS, path.join("scripts", "e2e-changed.mjs")], { cwd: tree.root, env, encoding: "utf8" });
    const all = `${done.stdout}${done.stderr}`;
    assert.match(all, /proxy=http:\/\/proxy\.example:8080\nProxy-Authorization: Basic \*\*\*\nlogin \*\*\* or \*\*\* refused/, tool);
    assert.doesNotMatch(all, /sec|ret@|hidden|c2VjcmV0/, tool);
    assert.doesNotMatch(all, /compiler-artifact/, tool);
  }
});
});
