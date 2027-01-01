// Runs the web UI's tests that need nothing but node, a few at once: every tests/*.test.cjs that
// reads no arguments or input and needs no browser. The others get theirs from tests/ui.rs: run those by name
// with cargo. In a few minutes and without a build, it finds the test that a change to the page
// left behind, before CI does.
//
//   node scripts/page-tests.mjs             run them all
//   node scripts/page-tests.mjs peer plan   those with one of these words in their name
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const LIMIT_MS = 120_000;
/** What a test that can't run by itself reads: its arguments, its input or a browser. */
const NEEDS_MORE = /process\.argv|readFileSync\(0|playwright|_layout\.test\.cjs/;

const words = process.argv.slice(2);
const named = fs.readdirSync(path.join(root, "tests"))
  .filter((name) => name.endsWith(".test.cjs") && (!words.length || words.some((word) => name.includes(word))));
const alone = (name) => !NEEDS_MORE.test(fs.readFileSync(path.join(root, "tests", name), "utf8"));
const queue = named.filter(alone);
const left = named.length - queue.length;

/** Runs one test: what it wrote when it failed, or null. */
function run(name) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [path.join("tests", name)], { cwd: root, stdio: ["ignore", "pipe", "pipe"] });
    let output = "";
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (chunk) => { output += chunk; });
    const timer = setTimeout(() => {
      output += `\nstopped after ${LIMIT_MS / 1000} s`;
      child.kill("SIGKILL");
    }, LIMIT_MS);
    child.on("error", (error) => { output += `\n${error.message}`; });
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve(code === 0 ? null : output.trim());
    });
  });
}

const started = Date.now();
const count = queue.length;
const failed = [];
await Promise.all(Array.from({ length: Math.max(2, Math.min(4, os.availableParallelism() >> 1)) }, async () => {
  for (let name = queue.shift(); name; name = queue.shift()) {
    const output = await run(name);
    if (output !== null) failed.push([name, output]);
  }
}));
for (const [name, output] of failed.sort()) console.log(`FAILED tests/${name}\n${output.slice(0, 3000)}\n`);
console.log(`${count - failed.length} of ${count} passed in ${Math.round((Date.now() - started) / 1000)} s`
  + `${left ? `; ${left} more need what tests/ui.rs gives them: run those you changed by name with cargo` : ""}`);
process.exitCode = failed.length || !count ? 1 : 0;
