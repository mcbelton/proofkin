// The Claude bridge's check of shell commands against the tables that the Rust policy is checked
// with (`ShellRow` in src/llm/policy.rs): every row of shell_commands_run.json runs, and every row of
// shell_commands_refused.json is refused for its reason, so the two checks can't drift apart
// (#4822). Prints each row that fails, by its `why`.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, parse } from "node:path";
import { fileURLToPath } from "node:url";

process.env.PROOFKIN_BRIDGE_IMPORT_ONLY = "1";
const { commandRefusal } = await import("../../bridge/index.mjs");

const WINDOWS = process.platform === "win32";
const HOSTS = { sandboxed: [true], unsandboxed: [false], any: [true, false] };
const table = (name) => JSON.parse(readFileSync(fileURLToPath(new URL(name, import.meta.url)), "utf8"));

/** The highest letter from `d` to `z` that no drive of this machine has. */
function absentDrive() {
  if (!WINDOWS) return "z";
  return [..."zyxwvutsrqponmlkjihgfed"].find((letter) => !existsSync(`${letter}:\\`));
}

const absent = absentDrive();

/** What the check says of `row`, in a folder of its own, for each host the row is about. */
function verdicts(row) {
  const base = realpathSync.native(mkdtempSync(join(tmpdir(), "bridge-shell-")));
  const root = parse(base).root;
  const values = {
    base,
    rooted: WINDOWS ? base.slice(root.length - 1) : base,
    letter: WINDOWS ? base[0].toLowerCase() : "c",
    absent,
    temp: tmpdir().replace(/[/\\]+$/, ""),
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
      reason: commandRefusal(join(base, "workspace"), command, { sandboxed }),
    }));
  } finally {
    if (home === undefined) delete process.env.PROOFKIN_HOME;
    else process.env.PROOFKIN_HOME = home;
    rmSync(base, { recursive: true, force: true });
  }
}

const failed = [];
const checked = { run: 0, refused: 0 };
for (const kind of ["run", "refused"]) {
  for (const row of table(`shell_commands_${kind}.json`)) {
    assert.ok(["powershell", "bash", "any"].includes(row.shell), `${row.why}: unknown shell ${row.shell}`);
    assert.equal(kind === "refused", typeof row.says === "string", `${row.why}: only a refused row says why`);
    if (row.shell === (WINDOWS ? "bash" : "powershell")) continue;
    checked[kind] += 1;
    for (const { command, sandboxed, reason } of verdicts(row)) {
      const passed = kind === "run" ? reason === null : reason?.includes(row.says);
      if (passed) continue;
      failed.push([
        `${kind} row "${row.why}" (${sandboxed ? "sandboxed" : "unsandboxed"})`,
        `  command: ${JSON.stringify(command)}`,
        `  wanted:  ${kind === "run" ? "it runs" : `refused, saying "${row.says}"`}`,
        `  got:     ${reason ?? "it runs"}`,
      ].join("\n"));
    }
  }
}
assert.ok(checked.run > 0 && checked.refused > 0, "each table has rows for this system's shell");
if (failed.length > 0) {
  console.error(`${failed.length} row(s) of the shell tables fail in the bridge:\n${failed.join("\n")}`);
  process.exit(1);
}
console.log(`bridge shell tables: ${checked.run} run, ${checked.refused} refused`);
