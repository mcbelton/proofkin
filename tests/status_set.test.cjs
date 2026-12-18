// Cases for the page's one closed set of statuses (ui/app/12-status.js, #2620), run by
// tests/ui.rs one section at a time in node: app.js's functions are loaded (tests/app-loader.cjs)
// on the small fake page of tests/fake-page.cjs, then the plan graph's scripts, as the page
// loads them. Each prints "ok: <section>".
// - `set`: the set is the server's (src/status.rs: its keys in its order, worst first, its
//   words and which are outcomes) and the page's Resumed; each word is one or two words and its
//   own, each icon its own; the plan graph, its layout and its timeline say the same words;
// - `chips`: a task's chip comes from the server's `state` (Timed out and Lost contact never
//   read as Failed), or, from an older boss, keeps Paused apart from Skipped; a chip is its
//   status's icon and word; a roll-up names the worst first, with counts in words.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Node, document } = require("./fake-page.cjs");

const root = path.join(__dirname, "..");
const sandbox = loadApp({ document, Node, setTimeout, clearTimeout, console }, statement("const dayWords"));
for (const file of ["plan-text.js", "plan-layout.js", "plan-timeline.js", "plan-summary.js", "plan-graph.js"]) {
  vm.runInContext(fs.readFileSync(path.join(root, "ui", file), "utf8"), sandbox, { filename: file });
}
const run = (code) => vm.runInContext(code, sandbox);
const set = JSON.parse(run("JSON.stringify(statusSet())"));

/// The server's statuses (src/status.rs), worst first: { key, word, ended }.
function serverStatuses() {
  const source = fs.readFileSync(path.join(root, "src", "status.rs"), "utf8").replaceAll("\r\n", "\n");
  const between = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
  const arms = (text) => new Map([...text.matchAll(/Status::(\w+) => "([^"]+)"/g)].map((m) => [m[1], m[2]]));
  const order = [...between("pub const ALL", "];").matchAll(/Status::(\w+)/g)].map((m) => m[1]);
  const keys = arms(between("pub fn key(self)", "pub fn from_key"));
  const words = arms(between("pub fn word(self)", "pub fn ended"));
  const ended = new Set([...between("pub fn ended(self)", "pub fn counted").matchAll(/Status::(\w+)/g)].map((m) => m[1]));
  assert.ok(order.length >= 11, `read src/status.rs's statuses: ${order}`);
  return order.map((v) => ({ key: keys.get(v), word: words.get(v), ended: ended.has(v) }));
}

const sections = {
  set() {
    const server = serverStatuses();
    const page = set.filter((s) => s.key !== "resumed").map(({ key, word, ended }) => ({ key, word, ended }));
    assert.deepEqual(page, server, "the page's set is src/status.rs's, in its order");
    const resumed = set.find((s) => s.key === "resumed");
    assert.deepEqual([resumed.word, resumed.ended], ["Resumed", true]);
    assert.equal(new Set(set.map((s) => s.word)).size, set.length, "no two statuses share a word");
    assert.equal(new Set(set.map((s) => s.glyph)).size, set.length, "no two statuses share an icon");
    for (const s of set) {
      assert.ok(s.word.split(" ").length <= 2, `${s.key}: "${s.word}" is one or two words`);
      assert.ok(s.glyph && [...s.glyph].length === 1, `${s.key} has one icon`);
      assert.ok(["danger", "warn", "accent", "muted", "info", "success"].includes(s.tone), `${s.key} has a tone`);
    }
    assert.notEqual(set.find((s) => s.key === "paused").glyph, set.find((s) => s.key === "skipped").glyph);
    for (const [name, table] of [["planGraph", run("planGraph.STATUSES")], ["planLayout", run("planLayout.STATUSES")]]) {
      for (const s of set) assert.equal(table[s.key], s.word, `${name} says ${s.key} as the set does`);
    }
    const timeline = fs.readFileSync(path.join(root, "ui", "plan-timeline.js"), "utf8");
    for (const s of set) assert.ok(timeline.includes(`${s.key}: "${s.word}"`), `plan-timeline.js says ${s.key} as the set does`);
    assert.deepEqual(run("statusWords()").timed_out, "Timed out");
  },

  chips() {
    const of = (task) => run(`statusOfTask(${JSON.stringify(task)})`);
    // The server's state comes first: a timeout or a lost peer is never Failed.
    assert.equal(of({ status: "failed", state: "timed_out" }), "timed_out");
    assert.equal(of({ status: "failed", state: "lost_contact" }), "lost_contact");
    assert.equal(of({ status: "waiting", state: "needs_you" }), "needs_you");
    assert.equal(of({ status: "running", state: "cancelling" }), "cancelling");
    assert.equal(of({ status: "waiting", state: "paused" }), "paused");
    // A state a newer release sends reads as its status says.
    assert.equal(of({ status: "running", state: "frobbing" }), "running");
    // From an older boss: Paused (it resumes) apart from Skipped (it won't run).
    assert.equal(of({ status: "waiting", paused: { plan: true } }), "paused");
    assert.equal(of({ status: "skipped" }), "skipped");
    assert.equal(of({ status: "running", progress: { phase: "reconnecting" } }), "lost_contact");
    assert.equal(of({ status: "running", progress: { waiting: "person" } }), "needs_you");
    assert.equal(of({ status: "running", progress: { waiting: "github" } }), "waiting");

    const chip = run(`statusNode("timed_out", "Stopped at its timeout")`);
    assert.equal(chip.className, "status timed_out");
    assert.equal(chip.getAttribute("data-status"), "timed_out");
    assert.equal(chip.getAttribute("title"), "Stopped at its timeout");
    assert.equal(chip.textContent, "Timed out");
    const icon = chip.childNodes[0];
    assert.equal(icon.className, "status-icon");
    assert.equal(icon.getAttribute("data-glyph"), set.find((s) => s.key === "timed_out").glyph);
    assert.equal(icon.getAttribute("aria-hidden"), "true");
    assert.equal(run(`statusNode("passed")`).textContent, "Waiting", "a key the set doesn't have is no word of its own");

    const rollUp = (keys) => run(`statusRollUp(${JSON.stringify(keys)})`);
    assert.deepEqual(
      { ...rollUp(["done", "needs_you", "failed", "done", "done", "needs_you", "done", "done"]) },
      { worst: "failed", text: "1 failed · 2 need you · 5 done" },
    );
    assert.deepEqual(
      { ...rollUp(["skipped", "paused", "resumed", "running", "needs_you", "frobbing"]) },
      { worst: "needs_you", text: "1 needs you · 1 paused · 1 running · 1 resumed · 1 skipped" },
    );
    assert.equal(rollUp([]), null);
    assert.equal(run(`statusCounted("cancelling", 2)`), "2 cancelling");
  },
};

const section = process.argv[2];
if (!sections[section]) {
  console.error(`unknown section ${section}: one of ${Object.keys(sections).join(", ")}`);
  process.exit(2);
}
sections[section]();
console.log(`ok: ${section}`);
