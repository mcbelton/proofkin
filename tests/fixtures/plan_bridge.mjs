// Stand-in for bridge/index.mjs that drafts plans for `proofkin plan draft`, speaking the
// same JSON-lines protocol: it answers with prose around a plan, which names a peer that
// isn't connected when the prompt mentions ghost, and has a sign-off after its step when
// the prompt asks for one. PLAN_BRIDGE_PLAN is the plan it writes instead, and each prompt is
// added to the file PLAN_BRIDGE_PROMPTS names: no file means that no model ran.
// A comment of the plan names each repository whose plan conventions the prompt holds,
// by the CONVENTIONS-OF-... word a test put in them.
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const { PLAN_BRIDGE_PLAN, PLAN_BRIDGE_PROMPTS } = process.env;

createInterface({ input: process.stdin }).on("line", (line) => {
  const message = JSON.parse(line);
  if (message.cancel !== undefined) return;
  const { id, prompt, access, cwd, model, effort } = message;
  let plan = prompt.includes("ghost") ? "fix @ghost:app Fix the bug" : "ok approve @me Ship it?";
  if (PLAN_BRIDGE_PLAN) plan = PLAN_BRIDGE_PLAN;
  if (PLAN_BRIDGE_PROMPTS) appendFileSync(PLAN_BRIDGE_PROMPTS, prompt);
  if (prompt.includes("Keep this run off GitHub")) plan = "// Not tracked: the owner asked.\ntrack: off\n" + plan;
  if (prompt.includes("add a second sign-off")) plan += "\nagain after ok approve @me Ship it, really?";
  const told = [...new Set(prompt.match(/CONVENTIONS-OF-[A-Z]+/g))].sort();
  plan = told.map((word) => `// told ${word}\n`).join("") + plan;
  const text = [
    `Here is a plan (${access}, ${cwd.length > 0 ? "in a folder" : "nowhere"}).`,
    "",
    "```plan",
    plan,
    "```",
    "",
    "Review it before you run it.",
  ].join("\n");
  process.stdout.write(JSON.stringify({ id, ok: true, text, model: model ?? "fake-planner", effort }) + "\n");
});
