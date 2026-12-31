// How the bridge gives a task's images (#1401) to Claude and Codex, with fake SDKs and a fake
// Codex CLI (run by tests/bridge.rs).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const newline = String.fromCharCode(10);

if (process.argv[2] === "fixture-codex") {
  // A fake Codex CLI: its answer is the arguments it was started with.
  process.stdin.setEncoding("utf8");
  for await (const _chunk of process.stdin);
  const log = (event) => process.stdout.write(JSON.stringify(event) + newline);
  log({ type: "thread.started", thread_id: "fixture" });
  log({ type: "turn.started", model: "fake-codex" });
  log({ type: "item.completed", item: { type: "agent_message", text: JSON.stringify(process.argv.slice(3)) } });
  log({ type: "turn.completed", usage: {} });
} else {
  const { FEATURES, runClaude, runCodex, toolRefusal } = await import("../../bridge/index.mjs");
  // Proofkin gives a bridge images only once it says it takes them.
  assert(FEATURES.includes("images"));
  const home = mkdtempSync(join(tmpdir(), "proofkin-images-"));
  process.env.CODEX_HOME = home;
  try {
    const cwd = join(home, "workspace");
    const dir = join(cwd, ".proofkin-tmp", "images-1");
    mkdirSync(dir, { recursive: true });
    const images = [join(dir, "image-1.png"), join(dir, "image-2.gif")];
    for (const image of images) writeFileSync(image, "image");
    const notes = join(cwd, "notes.md");
    writeFileSync(notes, "notes");

    // Claude: a chat question may read its images, and only them, with Read.
    const ask = (tool, input, given = images) => toolRefusal(cwd, "read-only", tool, input, {}, true, given);
    assert.equal(ask("Read", { file_path: images[0] }), null);
    assert.equal(ask("Read", { file_path: ".proofkin-tmp/images-1/image-2.gif" }), null);
    assert.match(ask("Read", { file_path: notes }), /disabled for chat questions/);
    assert.match(ask("Glob", { pattern: "*" }), /disabled for chat questions/);
    assert.match(ask("Read", { file_path: images[0] }, []), /disabled for chat questions/);

    const runs = [];
    const sdk = {
      query: ({ prompt, options }) => {
        runs.push({ prompt, options });
        return (async function* () {
          yield { type: "system", subtype: "init", model: "claude-fake" };
          yield { type: "result", subtype: "success", result: "seen" };
        })();
      },
    };
    const claude = (request) => runClaude(request, new AbortController(), { loadSdk: async () => sdk });
    const guard = (run) => run.options.hooks.PreToolUse[0].hooks[0];
    const decided = async (run, path) =>
      (await guard(run)({ tool_name: "Read", tool_input: { file_path: path } })).hookSpecificOutput?.permissionDecision;
    await claude({ prompt: "look", cwd, access: "read-only", question_only: true, images });
    assert.deepEqual(runs[0].options.tools, ["Read"]);
    assert.deepEqual(runs[0].options.allowedTools, ["Read"]);
    assert.equal(await decided(runs[0], images[1]), undefined);
    assert.equal(await decided(runs[0], notes), "deny");
    // A question without images gets no tools, as before.
    await claude({ prompt: "look", cwd, access: "read-only", question_only: true });
    assert.deepEqual(runs[1].options.tools, []);
    assert.deepEqual(runs[1].options.allowedTools, []);
    // A task reads them as it reads any file in its workspace.
    await claude({ prompt: "look", cwd, access: "read-only", images });
    assert.equal(await decided(runs[2], images[0]), undefined);

    // Codex: a question's CLI gets --image for each image, before a flag ends its values.
    let args;
    const launch = (cliArgs, options) => {
      args = cliArgs;
      return spawn(process.execPath, [fileURLToPath(import.meta.url), "fixture-codex", ...cliArgs], options);
    };
    const questionDeps = { launch, loadSdk: () => assert.fail("questions don't go through the SDK") };
    const question = { prompt: "look", cwd, access: "read-only", question_only: true, images };
    const answered = await runCodex(question, new AbortController(), questionDeps);
    assert.deepEqual(JSON.parse(answered.text), args, "the CLI got them");
    const at = args.indexOf("--image");
    assert.deepEqual(args.slice(at, at + 5), ["--image", images[0], "--image", images[1], "--sandbox"]);
    assert.equal(args.filter((arg) => arg === "--image").length, 2);
    assert.equal(args.at(-1), "-");
    await runCodex({ ...question, images: undefined }, new AbortController(), questionDeps);
    assert(!args.includes("--image"));

    // A task gives the SDK its images as local images, which it passes its CLI with --image.
    const inputs = [];
    const taskDeps = {
      launch: () => assert.fail("tasks run through the SDK"),
      loadSdk: async () => ({ Codex: class {
        startThread() {
          return { run: async (input) => {
            inputs.push(input);
            return { finalResponse: "done" };
          } };
        }
      } }),
    };
    await runCodex({ prompt: "look", cwd, access: "read-only", images }, new AbortController(), taskDeps);
    assert.deepEqual(inputs[0], [
      { type: "text", text: "look" },
      { type: "local_image", path: images[0] },
      { type: "local_image", path: images[1] },
    ]);
    await runCodex({ prompt: "plain", cwd, access: "read-only" }, new AbortController(), taskDeps);
    assert.equal(inputs[1], "plain");
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}
