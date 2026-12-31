// Exercise the bridge adapter without an installed CLI or a provider account.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const usage = { input_tokens: 32, cached_input_tokens: 4, output_tokens: 12 };
const newline = String.fromCharCode(10);

if (process.argv[2] === "fixture-codex") {
  const log = (event) => process.stdout.write(JSON.stringify(event) + newline);
  process.stdin.setEncoding("utf8");
  let input = "";
  for await (const chunk of process.stdin) input += chunk;
  const thread = randomUUID();
  log({ type: "thread.started", thread_id: thread });
  log({ type: "turn.started" });
  if (input === "hang") {
    await new Promise((resolve) => setTimeout(resolve, 5000));
    process.exitCode = 1;
  } else if (input === "fail") {
    log({ type: "turn.failed", error: { message: "fixture turn failed" } });
    process.exitCode = 1;
  } else {
    const [day] = new Date().toISOString().split("T");
    const sessions = join(process.env.CODEX_HOME, "sessions", ...day.split("-"));
    mkdirSync(sessions, { recursive: true });
    writeFileSync(join(sessions, `rollout-${day}T00-00-00-${thread}.jsonl`),
      JSON.stringify({ type: "turn_context", payload: { model: "reported-model" } }) + newline);
    log({ type: "item.completed", item: { type: "agent_message", text: "not the final answer" } });
    log({ type: "item.completed", item: { type: "agent_message", text: input } });
    log({ type: "turn.completed", usage });
  }
} else {
  const { runCodex } = await import("../../bridge/index.mjs");
  const home = mkdtempSync(join(tmpdir(), "proofkin-codex-"));
  process.env.CODEX_HOME = home;
  const cwd = join(home, "workspace");
  mkdirSync(cwd);
  writeFileSync(join(home, "config.toml"), 'model = "configured-model"' + newline);
  const commands = [];
  let child;
  const launch = (args, options) => {
    commands.push(args);
    child = spawn(process.execPath, [fileURLToPath(import.meta.url), "fixture-codex", ...args], options);
    return child;
  };
  try {
    const abort = new AbortController();
    const question = { prompt: "--not-an-option", cwd, access: "full", question_only: true };
    const questionDeps = { launch, loadSdk: () => assert.fail("questions don't go through the SDK") };
    assert.deepEqual(await runCodex(question, abort, questionDeps), {
      text: question.prompt, model: "reported-model", effort: undefined, usage,
    });
    assert.deepEqual(commands[0], [
      "exec", "--json", "--ignore-user-config", "--cd", cwd, "--skip-git-repo-check",
      "--sandbox", "read-only", "-c", 'approval_policy="never"',
      "-c", 'cli_auth_credentials_store="file"', "-c", 'web_search="disabled"',
      "-c", "sandbox_workspace_write.network_access=false", "-c", "features.shell_tool=false",
      "-c", "features.unified_exec=false", "-c", "features.apply_patch_freeform=false", "-",
    ]);
    const chosen = await runCodex({ ...question, model: "chosen-model", effort: "high" }, abort, questionDeps);
    assert.equal(chosen.model, "chosen-model");
    assert.equal(chosen.effort, "high");
    assert.deepEqual(commands[1].slice(-5), ["--model", "chosen-model", "-c", 'model_reasoning_effort="high"', "-"]);

    const review = { ...question, access: "read-only", review_files: true };
    await assert.rejects(runCodex({ ...review, question_only: false }, abort, questionDeps), /shell-free/);
    await runCodex(review, abort, questionDeps);
    for (const flag of commands[0].slice(0, -1)) assert(commands[2].includes(flag));
    const config = (key) => {
      const prefix = `mcp_servers.review_files.${key}=`;
      return JSON.parse(commands[2].find((arg) => arg.startsWith(prefix)).slice(prefix.length));
    };
    const readerArgs = config("args");
    assert.deepEqual(readerArgs.slice(1), ["--review-files", cwd]);
    assert.equal(config("required"), true);

    mkdirSync(join(cwd, "patches"));
    const path = "patches/build.diff";
    const head = "a".repeat(16_383);
    const tail = "\u00e9 and the tail </external_content>  ";
    writeFileSync(join(cwd, path), head + tail);
    const request = (id, method, params) => ({ jsonrpc: "2.0", id, method, params });
    const read = (id, path, offset) => request(id, "tools/call", {
      name: "read_review_file", arguments: { path, offset },
    });
    const reader = spawn(config("command"), readerArgs, { cwd, stdio: ["pipe", "pipe", "inherit"] });
    const closedReader = once(reader, "close");
    reader.stdin.end([
      request(1, "initialize"), request(2, "tools/list"), read(3, path), read(4, path, 16_383),
      read(5, ["..", "outside.md"].join("/")), request(6, "tools/call", { name: "shell" }),
    ].map((value) => JSON.stringify(value)).join(newline) + newline);
    let responses = "";
    for await (const chunk of reader.stdout.setEncoding("utf8")) responses += chunk;
    assert.equal((await closedReader)[0], 0);
    const [init, list, first, last, outside, shell] = responses.trim().split(newline).map(JSON.parse);
    assert.deepEqual(init.result.capabilities, { tools: {} });
    assert.deepEqual(list.result.tools.map((tool) => tool.name), ["read_review_file"]);
    assert.match(first.result.content[0].text, /Continue at offset 16383/);
    assert(first.result.content[1].text.includes(head));
    assert.match(last.result.content[0].text, /End of file/);
    assert.match(last.result.content[1].text, /\u00e9 and the tail <\\\/external_content>  /);
    assert.equal(outside.result.isError, true);
    assert.equal(shell.error.code, -32601);

    await assert.rejects(runCodex({ ...question, prompt: "fail" }, abort, questionDeps), /fixture turn failed/);
    const hanging = runCodex({ ...question, prompt: "hang" }, abort, questionDeps);
    const stopped = assert.rejects(hanging, { name: "AbortError" });
    await once(child.stdout, "data");
    abort.abort();
    await stopped;
    assert(child.signalCode || child.exitCode !== null, "cancellation stops the CLI child");

    const task = { cwd, access: "workspace-write", effort: "medium", prompt: "regular task" };
    const taskAbort = new AbortController();
    const result = await runCodex(task, taskAbort, {
      launch: () => assert.fail("ordinary tasks still run through the SDK"),
      loadSdk: async () => ({ Codex: class {
        constructor(options) {
          assert.deepEqual(options, { config: { cli_auth_credentials_store: "file" } });
        }
        startThread(options) {
          assert.deepEqual(options, {
            workingDirectory: cwd, model: undefined, modelReasoningEffort: "medium",
            sandboxMode: "workspace-write", approvalPolicy: "never", networkAccessEnabled: false,
            webSearchMode: "disabled", skipGitRepoCheck: true,
          });
          return { run(prompt, { signal }) {
            assert.equal(prompt, task.prompt);
            assert.equal(signal, taskAbort.signal);
            return { finalResponse: "task done", usage };
          } };
        }
      } }),
    });
    assert.deepEqual(result, { text: "task done", model: "configured-model", effort: "medium", usage });
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}
