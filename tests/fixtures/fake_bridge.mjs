// Stand-in for bridge/index.mjs speaking the same JSON-lines protocol, so the
// Rust bridge client can be tested without Claude/Codex credentials.
import { spawn } from "node:child_process";
import { existsSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";

const cancelled = [];

createInterface({ input: process.stdin }).on("line", (line) => {
  const message = JSON.parse(line);
  if (message.cancel !== undefined) {
    cancelled.push(message.cancel);
    process.stdout.write(JSON.stringify({ id: message.cancel, ok: false, error: "cancelled" }) + "\n");
    return;
  }
  // FAKE_BRIDGE_FEATURES: what it says it can do; unset, it answers like a bridge from
  // before the question.
  if (message.features !== undefined) {
    const features = process.env.FAKE_BRIDGE_FEATURES;
    const answer = features === undefined
      ? { id: message.id, ok: false, error: "unknown provider: undefined" }
      : { id: message.id, ok: true, text: features };
    process.stdout.write(JSON.stringify(answer) + "\n");
    return;
  }
  const { id, provider, prompt, access, cwd, model, effort } = message;
  if (prompt === "exit") process.exit(0);
  if (prompt === "hang") return;
  if (prompt === "mcp") {
    process.stdout.write(JSON.stringify({ id, ok: true, text: JSON.stringify(message.mcp ?? {}) }) + "\n");
    return;
  }
  // The prompt it got and the images it was given, each with whether it is there to read.
  if (prompt.startsWith("images")) {
    const images = (message.images ?? []).map((path) => ({
      path, exists: existsSync(path), size: existsSync(path) ? statSync(path).size : null,
    }));
    process.stdout.write(JSON.stringify({ id, ok: true, text: JSON.stringify({ prompt, images }) }) + "\n");
    return;
  }
  if (prompt === "spawn background sleep") {
    const reply = (result) => process.stdout.write(JSON.stringify({ id, ...result }) + String.fromCharCode(10));
    const child = process.platform === "win32"
      ? spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 120"],
          { cwd, stdio: "ignore" })
      : spawn("sleep", ["120"], { cwd, stdio: "ignore" });
    child.once("spawn", () => reply({ ok: true, text: String(child.pid) }));
    child.once("error", (error) => reply({ ok: false, error: error.message }));
    return;
  }
  if (prompt === "hold for worker release") {
    writeFileSync(join(cwd, "worker-ready"), "ready");
    const timer = setInterval(() => {
      if (cancelled.includes(id)) {
        clearInterval(timer);
      } else if (existsSync(join(cwd, "worker-release"))) {
        clearInterval(timer);
        process.stdout.write(JSON.stringify({ id, ok: true, text: "finished before going offline" }) + String.fromCharCode(10));
      }
    }, 20);
    return;
  }
  if (prompt === "cancelled?") {
    process.stdout.write(JSON.stringify({ id, ok: true, text: cancelled.join(",") }) + "\n");
    return;
  }
  if (prompt.startsWith("env:")) {
    const names = prompt.slice(4).split(",");
    const text = names.map((n) => `${n}=${process.env[n] ?? "<unset>"}`).join(";");
    process.stdout.write(JSON.stringify({ id, ok: true, text }) + "\n");
    return;
  }
  if (prompt === "usage") {
    const usage = { input_tokens: 1200, cached_input_tokens: 1000, output_tokens: 80, cost_usd: 0.0123 };
    process.stdout.write(JSON.stringify({ id, ok: true, text: "used", usage }) + "\n");
    return;
  }
  if (prompt === "bad usage") {
    const usage = { input_tokens: -1, output_tokens: "lots", cost_usd: "free" };
    process.stdout.write(JSON.stringify({ id, ok: true, text: "used", usage }) + "\n");
    return;
  }
  // The window asked for, answered on the one the SDK says the model ran on.
  if (prompt === "context") {
    const usage = { input_tokens: 10, output_tokens: 5, context_window: 1000000 };
    const reply = { id, ok: true, text: message.context ?? "none", model, usage, context_window: 1000000 };
    process.stdout.write(JSON.stringify(reply) + "\n");
    return;
  }
  if (prompt === "bad context") {
    const reply = { id, ok: true, text: "ran", model, context_window: "huge", context_tier: "<b>" };
    process.stdout.write(JSON.stringify(reply) + "\n");
    return;
  }
  const delay = prompt === "slow" ? 200 : 0;
  setTimeout(() => {
    const reply = prompt === "fail"
      ? { id, ok: false, error: "boom" }
      : { id, ok: true, text: `${provider}|${access}|${cwd.length > 0}|${prompt}`, model: model ?? `${provider}-default-model`, effort };
    process.stdout.write(JSON.stringify(reply) + "\n");
  }, delay);
});
