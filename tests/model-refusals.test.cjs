// A peer whose provider refused a model when the boss's tasks started there (#1963), in the web
// UI: the Peers pane warns of it (the model, since when, the provider's own words and to check
// the peer's sign-in and Copilot plan) until the boss no longer reports it, and a plan step's
// card says why squad placement skipped such a peer, or why a step pinned to it waits, unless
// its progress says so already. A provider's failed sign-in (#4476) shows there too, with the
// command that signs in again. app.js's renderPeers and taskNode run on ui/index.html's peers
// card (tests/fake-page.cjs). tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, mount } = require("./fake-page.cjs");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
mount(index, "section", 'class="card" aria-labelledby="peers-h"');
mount(index, "section", 'class="card" aria-labelledby="trust-h"');

const state = { me: { name: "boss" }, peers: [], trusted: [], tasks: [], runs: [], squads: [] };
const sandbox = Object.assign(loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
  document, Node, HTMLElement: Element, state,
  avatar: () => null,
  loadBadge: () => null,
  stamp: (ms) => `T${ms}`,
  duration: () => "1m",
  peerReportsPause: () => false,
  deferWhileMenuOpen: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {},
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
});
vm.runInContext(`"use strict";\n${slice("const peerUpgradePending =", "function resolvedRefusal(")}`, sandbox, { filename: "app.js" });

const now = Date.now();
const said = 'creating Copilot session: Model "claude-opus-5.5" is not available.';
const warning = {
  provider: "copilot", model: "claude-opus-5.5", since_ms: 1000, said,
  skipped_until_ms: now + 30 * 60_000,
  text: `Copilot refused claude-opus-5.5 on w1: "${said}". Check w1's Copilot sign-in and its Copilot plan; steps that need claude-opus-5.5 go to other members meanwhile.`,
};
const peer = (name, more) => ({ id: name.padEnd(64, "0"), short: name, name, version: "1.0.0", capabilities: ["copilot"], ...more });

// ---------- the Peers pane ----------
const render = () => vm.runInContext("renderPeers()", sandbox);
const card = (name) => document.querySelectorAll("#peer-list li.peer").find((c) => c.querySelector(".name").textContent === name);

state.peers = [peer("w1", { model_warnings: [warning] }), peer("w2", { model_warnings: [] })];
render();
// Its compact line says what it refused, in words, with no need to open its details.
const refusedLine = card("w1").querySelector(".peer-model-refused");
assert.equal(refusedLine.textContent, " · Copilot refused claude-opus-5.5");
assert.match(refusedLine.getAttribute("class"), /\bwarn-text\b/);
assert.equal(card("w1").querySelector(".peer-meta").contains(refusedLine), true);
// Its details: a warning chip with since when, the model, the provider's words and what to
// check, then until when steps that need it skip it, and that it goes once it runs the model.
const block = card("w1").querySelector(".peer-details .peer-models");
const chips = block.querySelectorAll(".badge.warn");
assert.deepEqual(chips.map((c) => c.textContent), [`Since T1000: ${warning.text}`]);
assert.match(chips[0].textContent, /claude-opus-5\.5/);
assert.ok(chips[0].textContent.includes(said), "the provider's own words");
assert.match(chips[0].textContent, /Check w1's Copilot sign-in and its Copilot plan/);
const hint = block.querySelector(".muted.small");
assert.equal(hint.textContent, `Squad and #any steps that need it skip w1 until T${warning.skipped_until_ms}. `
  + "On its machine, proofkin auth status --profile <its profile> checks its sign-in. "
  + "This warning goes once it runs the model again.");
// No style attribute, and none for a peer whose provider refused nothing.
assert.equal(block.getAttribute("style"), null);
assert.equal(card("w2").querySelector(".peer-models"), null);
assert.equal(card("w2").querySelector(".peer-model-refused"), null);

// Its wait over, the warning stays until it runs the model again; then the boss no longer
// reports it and it is gone.
state.peers[0].model_warnings = [{ ...warning, skipped_until_ms: now - 1000 }];
render();
assert.match(card("w1").querySelector(".peer-models .muted.small").textContent, /^Steps that need it go to w1 again\. /);
state.peers[0].model_warnings = [];
render();
assert.equal(card("w1").querySelector(".peer-models"), null);
assert.equal(card("w1").querySelector(".peer-model-refused"), null);
assert.doesNotMatch(card("w1").textContent, /refused/);
delete state.peers[0].model_warnings;
render();
assert.equal(card("w1").querySelector(".peer-models"), null, "a boss that reports none");

// ---------- a provider's failed sign-in (#4476) ----------
const signIn = (provider, since_ms, command) => ({
  provider, since_ms, command,
  text: `${provider} sign-in failed on w1 at 22:02: sign in again there (\`${command}\`)`,
});
const copilotOut = signIn("copilot", 2000,
  "proofkin auth login copilot --gh-user <login> --host <host> --profile <its profile>");
const claudeOut = signIn("claude", 3000, "proofkin auth login claude --profile <its profile>");
const signInLine = (name) => card(name).querySelector(".peer-sign-in-failed")?.textContent ?? null;
const signInChips = (name) => card(name).querySelectorAll(".peer-details .peer-sign-ins .badge.warn").map((c) => c.textContent);
const commands = (name) => card(name).querySelectorAll(".peer-details .peer-sign-ins code");

// Its compact line says which and when; its details also say where, and the command that signs
// in again there, whose <login> stays text.
state.peers = [peer("w1", { model_warnings: [], sign_in_warnings: [copilotOut] }), peer("w2", { sign_in_warnings: [] })];
render();
assert.equal(signInLine("w1"), " · Copilot sign-in failed at T2000");
assert.match(card("w1").querySelector(".peer-sign-in-failed").getAttribute("class"), /\bwarn-text\b/);
assert.deepEqual(signInChips("w1"), ["Copilot sign-in failed on w1 at T2000: sign in again there"]);
assert.deepEqual(commands("w1").map((c) => c.textContent), [copilotOut.command]);
assert.equal(commands("w1")[0].children.length, 0, "the command is text, not markup");
assert.equal(card("w1").querySelector(".peer-sign-ins .muted.small").textContent,
  `On its machine, run ${copilotOut.command}. Then send w1 a Copilot task by name: squad and #any `
  + "steps on Copilot skip it, and this warning stays, until one succeeds there.");
assert.equal(card("w1").querySelector(".peer-models"), null, "no model was refused");
assert.equal(signInLine("w2"), null);
assert.equal(card("w2").querySelector(".peer-sign-ins"), null);

// Its deployment does the provider's work on another model: steps still go there, and it says so.
state.peers[0] = peer("w1", { model_warnings: [], sign_in_warnings: [{ ...copilotOut, falls_back: true }] });
render();
assert.deepEqual(signInChips("w1"), ["Copilot sign-in failed on w1 at T2000: sign in again there"]);
assert.equal(card("w1").querySelector(".peer-sign-ins .muted.small").textContent,
  `On its machine, run ${copilotOut.command}. Squad and #any steps on Copilot still go to w1, where `
  + "another model does their work. This warning stays until Copilot does a task there: send it one by name.");

// Beside a refused model, both show; two providers' sign-ins each give their own command.
state.peers[0] = peer("w1", { model_warnings: [warning], sign_in_warnings: [copilotOut, claudeOut] });
render();
assert.equal(card("w1").querySelector(".peer-model-refused").textContent, " · Copilot refused claude-opus-5.5");
assert.deepEqual(card("w1").querySelectorAll(".peer-models .badge.warn").map((c) => c.textContent), [`Since T1000: ${warning.text}`]);
assert.equal(signInLine("w1"), " · Copilot sign-in failed at T2000, Claude sign-in failed at T3000");
assert.deepEqual(signInChips("w1"), [
  "Copilot sign-in failed on w1 at T2000: sign in again there",
  "Claude sign-in failed on w1 at T3000: sign in again there",
]);
assert.deepEqual(commands("w1").map((c) => c.textContent), [copilotOut.command, claudeOut.command]);

// Each goes once /api/state no longer has it, and leaves the other.
state.peers[0] = peer("w1", { model_warnings: [warning], sign_in_warnings: [claudeOut] });
render();
assert.equal(signInLine("w1"), " · Claude sign-in failed at T3000");
state.peers[0] = peer("w1", { model_warnings: [warning], sign_in_warnings: [] });
render();
assert.equal(signInLine("w1"), null);
assert.equal(card("w1").querySelector(".peer-sign-ins"), null);
assert.notEqual(card("w1").querySelector(".peer-models"), null, "the refused model still shows");

// ---------- a plan step's card ----------
state.peers = [peer("w1", { model_warnings: [warning] }), peer("w2"), peer("w3", { model_warnings: [{ ...warning }] })];
state.squads = [{ name: "qa", members: [{ name: "w1" }, { name: "w2" }] }];
const step = (more) => sandbox.taskNode({
  id: 7, step: "docs", plan: 3, provider: "copilot", target: "w2:app", started_ms: 1,
  card: { kind: "squad", who: "#qa:app", model: { name: "claude-opus-5.5" }, peer: "w2" }, ...more,
});
const skips = (node) => node.querySelector(".step-model-skips")?.textContent ?? null;

// Its member's model works: the card says which member placement skipped and why, but not w3,
// which isn't in #qa.
const working = step({ status: "running", progress: { phase: "running", text: "attempt 1 of 1: the model is working" } });
assert.equal(skips(working), "skipped w1: Copilot refused claude-opus-5.5 at T1000");
assert.match(working.querySelector(".step-model-skips").getAttribute("class"), /\bwarn-text\b/);
// Not while its progress says so already, as when it was sent.
assert.equal(skips(step({ status: "running", progress: { phase: "running",
  text: "on w2: w1 skipped: Copilot refused claude-opus-5.5 at 09:05" } })), null);
// Nor for another model, or once it ended.
assert.equal(skips(step({ status: "running", card: { kind: "squad", who: "#qa:app", model: { name: "gpt-5.5" }, peer: "w2" } })), null);
assert.equal(skips(step({ status: "done", finished_ms: 2 })), null);

// A step pinned to w1 waits for it: its card says why, unless its progress says so.
const pinned = { target: "w1:app", card: { kind: "model", who: "@w1:app", model: { name: "claude-opus-5.5" } } };
assert.equal(skips(step({ status: "waiting", ...pinned })),
  `waiting: w1's Copilot refused claude-opus-5.5 at T1000; it goes to w1 again at T${warning.skipped_until_ms}, or move it (Move to…)`);
const told = `waiting: Copilot refused claude-opus-5.5 at 09:05 on w1: "${said}"; it goes to w1 again at 09:35, or move it (Move to…)`;
const waiting = step({ status: "waiting", ...pinned, progress: { phase: "peer_paused", text: told } });
assert.equal(skips(waiting), null);
assert.equal(waiting.querySelector(".task-progress").textContent.startsWith(told), true);
assert.equal(waiting.querySelector(".step-hint"), null);

// A pull request step waiting for the offline peer that holds its branch: under what it waits
// for, its card says what its owner can do meanwhile (#4013).
const doMeanwhile = "w1 is offline: it holds this step's branch; start its machine, or Resume later";
const held = step({ status: "waiting", progress: {
  phase: "peer_paused", waiting: "holder", hint: doMeanwhile,
  text: "waiting for w1 to reconnect: it holds the branch from step review",
} });
assert.equal(held.querySelector(".step-hint").textContent, doMeanwhile);
assert.equal(held.querySelector(".task-progress").className, "task-progress holder", "not a pause's colour");

// Once the boss no longer reports a refusal, the cards say nothing of it.
state.peers[0].model_warnings = [];
assert.equal(skips(step({ status: "running", progress: { phase: "running", text: "the model is working" } })), null);
assert.equal(skips(step({ status: "waiting", ...pinned })), null);

console.log("ok: a peer's model refusal and failed sign-in show on its card until the boss no longer reports them, and a refusal on the step cards it explains");
