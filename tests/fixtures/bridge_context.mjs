// How the bridge asks Claude and Codex for a context window, with fake SDKs (run by
// tests/bridge.rs).
import assert from "node:assert/strict";

const { claudeLarger, claudeWindow, runClaude, runCodex } = await import("../../bridge/index.mjs");

// A fake Claude Agent SDK listing `models` (with the windows it reports) that runs each model
// on the window it lists for it, recording the options of every task and each listing.
function fakeClaude(models, { lists = true } = {}) {
  const runs = [];
  let listings = 0;
  const query = ({ prompt, options }) => {
    if (typeof prompt !== "string") {
      listings += 1;
      if (!lists) return {};
      return { supportedModels: async () => (models instanceof Error ? Promise.reject(models) : models) };
    }
    runs.push(options);
    const listed = Array.isArray(models) ? models.find((m) => m.value === options.model) : undefined;
    return (async function* () {
      yield { type: "system", subtype: "init", model: options.model };
      yield {
        type: "result", subtype: "success", result: "done", total_cost_usd: 0.01,
        modelUsage: { [options.model]: { inputTokens: 10, outputTokens: 5, contextWindow: listed?.contextWindow } },
      };
    })();
  };
  return { sdk: { query }, runs, listings: () => listings };
}

const run = (fake, request) => runClaude(request, new AbortController(), { loadSdk: async () => fake.sdk });
// What a task's options are, functions and controllers aside.
const shape = (options) => JSON.stringify(options);

const listed = [
  { value: "claude-opus-5.5", displayName: "Opus", contextWindow: 200_000 },
  { value: "claude-opus-5.5[1m]", displayName: "Opus (1M context)", contextWindow: 1_000_000 },
  { value: "claude-haiku-5.5", displayName: "Haiku", contextWindow: 200_000 },
];
const task = { prompt: "go", cwd: process.cwd(), access: "read-only", model: "claude-opus-5.5" };

// max: the model's larger window, where the SDK lists one for it; the reply says which.
const sdk = fakeClaude(listed);
let ran = await run(sdk, { ...task, context: "max" });
assert.equal(sdk.runs[0].model, "claude-opus-5.5[1m]");
// The result names the model as the task did, and the window apart.
assert.equal(ran.model, "claude-opus-5.5");
assert.equal(ran.context_window, 1_000_000);
assert.equal(ran.usage.context_window, 1_000_000);
// The SDK is asked which models it offers once per bridge.
await run(sdk, { ...task, context: "max" });
assert.equal(sdk.listings(), 1);
// default: the model's normal window, without asking.
ran = await run(sdk, { ...task, context: "default" });
assert.equal(sdk.runs[2].model, "claude-opus-5.5");
assert.equal(ran.context_window, 200_000);
assert.equal(sdk.listings(), 1);

// Otherwise max changes nothing: the task's options are those of a task naming no window.
const plain = fakeClaude(listed);
for (const model of ["claude-haiku-5.5", "claude-opus-5.5", undefined]) await run(plain, { ...task, model });
const unchanged = async (fake, { model = "claude-opus-5.5", expected = plain.runs[1] } = {}) => {
  await run(fake, { ...task, model, context: "max" });
  assert.equal(shape(fake.runs.at(-1)), shape(expected), `${model} keeps its options`);
};
// A model the SDK lists no larger window for,
await unchanged(fakeClaude(listed), { model: "claude-haiku-5.5", expected: plain.runs[0] });
// a task that names no model (the SDK isn't asked),
const unnamed = fakeClaude(listed);
await run(unnamed, { ...task, model: undefined, context: "max" });
assert.equal(shape(unnamed.runs[0]), shape(plain.runs[2]));
assert.equal(unnamed.listings(), 0);
// variants that report no window, an SDK that can't list its models, and one that fails to.
await unchanged(fakeClaude([{ value: "claude-opus-5.5" }, { value: "claude-opus-5.5[1m]" }]));
await unchanged(fakeClaude(listed, { lists: false }));
await unchanged(fakeClaude(new Error("not signed in")));

// Only the model's own entry and its variants count, each with the window it reports.
assert.equal(claudeLarger(listed, "claude-haiku-5.5"), undefined);
assert.deepEqual(claudeLarger(listed, "claude-opus-5.5"), { value: "claude-opus-5.5[1m]", window: 1_000_000 });
const others = [
  { value: "m", context_window: 200_000 },
  { value: "m-mini[1m]", contextWindow: 1_000_000 },
  { value: "mx", contextWindow: 2_000_000 },
  { value: "m[same]", contextWindow: 200_000 },
  { value: "m[odd]", contextWindow: "1M", contextTokens: -5 },
];
assert.equal(claudeLarger(others, "m"), undefined);
assert.deepEqual(claudeLarger([{ value: "m[big]", maxContextWindowTokens: 500_000 }], "m"), { value: "m[big]", window: 500_000 });
assert.equal(claudeLarger("not a list", "m"), undefined);

// The window a result reports: the answering model's, else the largest of those it called.
const result = { modelUsage: { a: { contextWindow: 200_000 }, b: { contextWindow: 1_000_000 }, c: {} } };
assert.equal(claudeWindow(result, "a"), 200_000);
assert.equal(claudeWindow(result, "c"), 1_000_000);
assert.equal(claudeWindow({ modelUsage: { a: { contextWindow: -1 } } }, "a"), undefined);
assert.equal(claudeWindow({ result: "done" }, "a"), undefined);

// Codex runs each model on its own window: its SDK takes none, so max changes nothing.
const threads = [];
const codexDeps = {
  launch: () => assert.fail("tasks run through the SDK"),
  loadSdk: async () => ({ Codex: class {
    startThread(options) {
      threads.push(options);
      return { run: async () => ({ finalResponse: "done", usage: { input_tokens: 3, output_tokens: 1 } }) };
    }
  } }),
};
const codexTask = { prompt: "go", cwd: process.cwd(), access: "workspace-write", model: "gpt-9" };
const before = await runCodex(codexTask, new AbortController(), codexDeps);
const after = await runCodex({ ...codexTask, context: "max" }, new AbortController(), codexDeps);
assert.deepEqual(threads[1], threads[0]);
assert.deepEqual(after, before);
assert.equal(after.context_window, undefined);
