// Runs the web UI's tests that need nothing but node, a few at once: every tests/*.test.cjs but
// those of NEEDS_MORE. In about two minutes and without a build, it finds the test that a change to
// the page left behind, before CI does.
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
/** The tests that can't run by themselves: they get a case, a page's address or their input from
 * the Rust test that runs them, most in tests/ui.rs, or need a browser; inbox-rows, load-budget
 * and task-rows build Proofkin when they get none. A new test runs here unless it is added, and
 * one named here that is gone fails the run. */
const NEEDS_MORE = new Set([
  "action_rows",
  "approval_messages",
  "availability",
  "busy_forms_undo",
  "capacity-limits",
  "chat_workiq",
  "composer_layout",
  "composer_modes_layout",
  "docs_form",
  "docs_layout",
  "docs_loading",
  "docs_markdown",
  "early_events",
  "fix_main_cards",
  "hidden_sections",
  "inbox-rows",
  "kb_import",
  "kb_scope",
  "kb_topic",
  "knowledge_shares",
  "layout",
  "lazy-lists",
  "live_data",
  "load-budget",
  "mcp_form",
  "needs_you",
  "owner_decisions",
  "peer-approvals",
  "peer-device",
  "peer-permissions",
  "peer-reviews",
  "peers_full_view",
  "plan_card",
  "plan_conventions",
  "plan_designer",
  "plan_editor_page",
  "plan_goes_on",
  "plan_graph",
  "plan_layout",
  "plan_lessons",
  "plan_priority",
  "plan_summary",
  "plan_table",
  "plan_view_places",
  "plans_graph",
  "redraws",
  "repo_settings",
  "review-needs-layout",
  "review_redo",
  "settings",
  "skill_edit",
  "skills_read",
  "standin",
  "start_more",
  "start_steps",
  "state_summaries",
  "status_set",
  "stream_delay",
  "task-rows",
  "tracker_boards",
  "ui_reconnect",
  "ux_screens",
  "worker_dialog_layout",
  "worker_row_layout",
]);

const words = process.argv.slice(2);
const named = fs.readdirSync(path.join(root, "tests"))
  .filter((name) => name.endsWith(".test.cjs") && (!words.length || words.some((word) => name.includes(word))));
const gone = [...NEEDS_MORE].filter((name) => !fs.existsSync(path.join(root, "tests", `${name}.test.cjs`)));
if (gone.length) throw new Error(`NEEDS_MORE names tests that are gone: ${gone.join(", ")}`);
const queue = named.filter((name) => !NEEDS_MORE.has(name.replace(/\.test\.cjs$/, "")));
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
  + `${left ? `; ${left} more need what their Rust test gives them: run those you changed by name with cargo` : ""}`);
process.exitCode = failed.length || !count ? 1 : 0;
