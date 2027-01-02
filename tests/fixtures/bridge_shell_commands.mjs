// The Claude bridge's check of shell commands against the tables that the Rust policy is checked
// with (`ShellRow` in src/llm/policy.rs): every row of shell_commands_run.json runs, and every row of
// shell_commands_refused.json is refused for its reason, so the two checks can't drift apart
// (#4822). On Windows, where Claude's shell is Git Bash, a second pass judges the `bash` and `any`
// rows as that shell's commands. Claude lists no paths for a command, so a row's `listed` is only for
// the Rust check. Prints each row that fails, by its pass and its `why`.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, parse } from "node:path";
import { fileURLToPath } from "node:url";

process.env.PROOFKIN_BRIDGE_IMPORT_ONLY = "1";
const { commandRefusal } = await import("../../bridge/index.mjs");

const WINDOWS = process.platform === "win32";
const HOSTS = { sandboxed: [true], unsandboxed: [false], any: [true, false] };
/** The passes over the tables here: which rows each judges, and as which shell's commands. */
const PASSES = WINDOWS
  ? [{ name: "PowerShell", shell: "powershell" }, { name: "Git Bash", shell: "bash" }]
  : [{ name: "POSIX shell", shell: "bash" }];
/** Refused rows about the root `/` in a script's text: in Git Bash it is no drive's root. */
const NOT_IN_GIT_BASH = new Set([
  "the root in a command that a script runs",
  "the root after an option in a command that a script runs",
]);
const table = (name) => JSON.parse(readFileSync(fileURLToPath(new URL(name, import.meta.url)), "utf8"));

/** The highest letter from `d` to `z` that no drive of this machine has. */
function absentDrive() {
  if (!WINDOWS) return "z";
  return [..."zyxwvutsrqponmlkjihgfed"].find((letter) => !existsSync(`${letter}:\\`));
}

const absent = absentDrive();

/** `path` of Windows as Git Bash writes it: `/c/x`. */
const inGitBash = (path) => `/${path[0].toLowerCase()}${path.slice(2).replaceAll("\\", "/")}`;

/**
 * What the check says of `row` as a command of `shell`, in a folder of its own, for each host the
 * row is about.
 */
function verdicts(row, shell) {
  const base = realpathSync.native(mkdtempSync(join(tmpdir(), "bridge-shell-")));
  const root = parse(base).root;
  const temp = tmpdir().replace(/[/\\]+$/, "");
  const gitBash = WINDOWS && shell === "bash";
  const values = {
    base: gitBash ? inGitBash(base) : base,
    rooted: gitBash ? inGitBash(base) : WINDOWS ? base.slice(root.length - 1) : base,
    letter: WINDOWS ? base[0].toLowerCase() : "c",
    absent,
    temp: gitBash ? inGitBash(temp) : temp,
  };
  const filled = (text) => text.replace(/\{(base|rooted|letter|absent|temp)\}/g, (_, name) => values[name]);
  const home = process.env.PROOFKIN_HOME;
  try {
    mkdirSync(join(base, "workspace"));
    for (const file of row.there) {
      mkdirSync(dirname(join(base, file)), { recursive: true });
      writeFileSync(join(base, file), "");
    }
    for (const [link, target] of Object.entries(row.links ?? {})) {
      mkdirSync(dirname(join(base, link)), { recursive: true });
      symlinkSync(join(base, target), join(base, link), WINDOWS ? "junction" : null);
    }
    process.env.PROOFKIN_HOME = join(base, "home", ".proofkin");
    const command = filled(row.command);
    assert.ok(HOSTS[row.host], `${row.why}: unknown host ${row.host}`);
    return HOSTS[row.host].map((sandboxed) => ({
      command,
      sandboxed,
      reason: commandRefusal(join(base, "workspace"), command, { sandboxed, powershell: shell === "powershell" }),
    }));
  } finally {
    if (home === undefined) delete process.env.PROOFKIN_HOME;
    else process.env.PROOFKIN_HOME = home;
    rmSync(base, { recursive: true, force: true });
  }
}

const failed = [];
const tables = { run: table("shell_commands_run.json"), refused: table("shell_commands_refused.json") };
for (const [kind, rows] of Object.entries(tables)) {
  for (const row of rows) {
    assert.ok(["powershell", "bash", "any"].includes(row.shell), `${row.why}: unknown shell ${row.shell}`);
    assert.equal(kind === "refused", typeof row.says === "string", `${row.why}: only a refused row says why`);
  }
}
for (const why of NOT_IN_GIT_BASH) {
  assert.ok(tables.refused.some((row) => row.why === why), `no refused row "${why}"`);
}
const counts = PASSES.map(({ name, shell }) => {
  const checked = { run: 0, refused: 0 };
  for (const [kind, rows] of Object.entries(tables)) {
    for (const row of rows) {
      if (row.shell !== "any" && row.shell !== shell) continue;
      if (name === "Git Bash" && NOT_IN_GIT_BASH.has(row.why)) continue;
      checked[kind] += 1;
      for (const { command, sandboxed, reason } of verdicts(row, shell)) {
        const passed = kind === "run" ? reason === null : reason?.includes(row.says);
        if (passed) continue;
        failed.push([
          `${name}: ${kind} row "${row.why}" (${sandboxed ? "sandboxed" : "unsandboxed"})`,
          `  command: ${JSON.stringify(command)}`,
          `  wanted:  ${kind === "run" ? "it runs" : `refused, saying "${row.says}"`}`,
          `  got:     ${reason ?? "it runs"}`,
        ].join("\n"));
      }
    }
  }
  assert.ok(checked.run > 0 && checked.refused > 0, `each table has rows for ${name}`);
  return `${name}: ${checked.run} run, ${checked.refused} refused`;
});

// A long text in a command that may be in any folder: its plain words are looked for in the folders'
// lists, and a name that needs a look of its own gets one, up to a limit.
const plainWord = (n) => `(word${n}) { word${n} }\n`;
const climbingWord = (n) => `src/../word${n}\n`;
for (const { name, shell } of PASSES) {
  for (const [words, line, wanted] of [
    [1_000, plainWord, null], [20_000, plainWord, null], [20_000, climbingWord, "names too many places"],
  ]) {
    const script = Array.from({ length: words }, (_, n) => line(n)).join("");
    const body = shell === "powershell" ? `@'\n${script}'@ | Set-Content a.txt` : `cat > a.txt <<'EOF'\n${script}EOF\n`;
    const [{ reason }] = verdicts({
      why: "a long text", command: `cd $dir; ls src ui; ${body}`, there: ["workspace/src/a", "workspace/ui/a"],
      host: "unsandboxed",
    }, shell);
    const passed = wanted ? reason?.includes(wanted) : reason === null;
    if (!passed) failed.push(`${name}: a text of ${words} words: ${reason}`);
  }
}
if (failed.length > 0) {
  console.error(`${failed.length} row(s) of the shell tables fail in the bridge:\n${failed.join("\n")}`);
  process.exit(1);
}
console.log(`bridge shell tables: ${counts.join("; ")}`);
