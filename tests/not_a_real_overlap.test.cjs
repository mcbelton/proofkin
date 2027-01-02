// Not a real overlap on a waiting plan's card (#2346), run by tests/ui.rs one case at a time
// (`node tests/not_a_real_overlap.test.cjs sentences`), or every case when none is named
// (`node --test tests/not_a_real_overlap.test.cjs`):
// - `sentences`: a wait for an overlap shows, under its line, the sentence of each step that
//   made it, this plan's or the plan's it waits for; a `wait:` line of the plan's own shows
//   none, nor does an overlap of files that both sides' commits change;
// - `clear`: each wait for an overlap offers Not a real overlap, the last one beside Start
//   without waiting. It asks the agent to stop that wait alone, saying "Clearing…" while it
//   does, and once the agent has dropped it, the card still shows the plan's other wait with
//   its sentence, Not a real overlap and Start without waiting, which still stops every wait.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.on = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(type, handler) { this.on[type] = handler; }
}

const calls = [];
const toasts = [];
let answer = async () => ({});
let drawn = [];
const context = Object.assign(loadApp({}), {
  Node,
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: () => null,
  },
  CSS: { escape: (text) => text },
  api: (url, options) => {
    calls.push({ url, options });
    return answer(url, options);
  },
  toast: (text, kind) => toasts.push({ text, kind }),
});
const card = vm.runInContext(
  ["const waitRequests = new Map();", "const openOverlaps = new Set();",
    "({ parts: planWaitParts })"].join(eol), context);
// The page draws the cards again on each change: here, the parts of plan 9's card, from the
// waits the agent last said it has.
let waits = [];
// What the agent says the plan can be told now (#5226).
let actions = ["start_without_waiting", "not_overlap"];
context.renderTasks = () => {
  drawn = card.parts(9, [{ id: 10, step: "fix", plan: 9, status: "waiting", paused: { waits }, plan_run: { actions } }]);
};

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const all = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => all(c, test))];
const button = (node, label) => find(node, (n) => n.tag === "button" && n.textContent === label);
const buttons = (node) => all(node, (n) => n.tag === "button").map((b) => b.textContent);
const items = (list) => all(list, (n) => n.tag === "li").map((li) => li.textContent);

// The waits the check at plan 9's start added, as the agent sends them: for plan 1830, whose
// commit changed src/lead.rs, which plan 9's step log says it changes; and for plan 1824, whose
// step tools says it changes src/mcp.rs, as plan 9's step fix does.
const lead = {
  wait: "plan 1830", files: ["src/lead.rs"],
  text: "Waiting for plan 1830 (Lead) to finish and merge its pull requests: both change src/lead.rs",
  guesses: [{ step: "log", sentence: "Then fix the log in src/lead.rs", files: ["src/lead.rs"] }],
};
const tools = {
  wait: "plan 1824", files: ["src/mcp.rs"],
  text: "Waiting for plan 1824 (Lead tools) to finish and merge its pull requests: both change src/mcp.rs",
  guesses: [
    { step: "fix", sentence: "Change `src/mcp.rs`: give the lead's tools a time limit.", files: ["src/mcp.rs"] },
    { plan: 1824, step: "tools", sentence: "Add a tool to src/mcp.rs", files: ["src/mcp.rs"] },
  ],
};

const cases = {
  async sentences() {
    // The plan's own wait: line first, then the waits for overlaps, each with its sentences
    // under its line.
    const own = { wait: "#1037", text: "Waiting for #1037 (Settings page) to merge" };
    waits = [own, lead, tools];
    context.renderTasks();
    assert.deepEqual(drawn.map((n) => n.tag), ["p", "p", "ul", "p", "ul"]);
    assert.ok(drawn[0].textContent.includes(`${own.text}.`), drawn[0].textContent);
    assert.ok(drawn[1].textContent.includes(`${lead.text}.`), drawn[1].textContent);
    assert.ok(drawn[3].textContent.includes(`${tools.text}.`), drawn[3].textContent);

    // Each sentence with its step: this plan's, or the plan's it waits for.
    const list = drawn[4];
    assert.equal(list.className, "plan-wait-guesses");
    assert.equal(list.attrs["aria-label"], "What made plan 9 wait for plan 1824");
    assert.deepEqual(items(list), [
      "Step fix says “Change `src/mcp.rs`: give the lead's tools a time limit.”",
      "Plan 1824's step tools says “Add a tool to src/mcp.rs”",
    ]);
    assert.equal(drawn[2].attrs["aria-label"], "What made plan 9 wait for plan 1830");
    assert.deepEqual(items(drawn[2]), ["Step log says “Then fix the log in src/lead.rs”"]);
    // A path in a sentence doesn't break at its slash.
    assert.ok(all(list, (n) => n.className === "whole-word").some((n) => n.textContent === "`src/mcp.rs`:"));

    // A wait: line of the plan's own isn't an overlap: no sentence, and no Not a real overlap.
    assert.equal(button(drawn[0], "Not a real overlap"), undefined);
    // An overlap of files that both sides' commits change has no sentence to show; it is still
    // a wait for an overlap.
    waits = [{ ...lead, guesses: undefined }];
    context.renderTasks();
    assert.deepEqual(drawn.map((n) => n.tag), ["p"]);
    assert.ok(button(drawn[0], "Not a real overlap"));
    // Once the agent says the plan waits for no overlap any more, the button goes (#5226).
    const before = actions;
    actions = ["start_without_waiting"];
    context.renderTasks();
    assert.deepEqual(buttons(drawn[0]), ["Start without waiting"]);
    actions = before;
    return "a wait for an overlap shows under its line the sentence of each step that made it";
  },

  async clear() {
    calls.length = 0;
    toasts.length = 0;
    waits = [lead, tools];
    context.renderTasks();
    // Each wait for an overlap offers Not a real overlap; the last one, Start without waiting
    // beside it.
    assert.deepEqual(drawn.filter((n) => n.tag === "p").map(buttons), [
      ["Not a real overlap"],
      ["Not a real overlap", "Start without waiting"],
    ]);
    const clear = button(drawn[2], "Not a real overlap");
    assert.equal(clear.attrs["aria-label"], "Not a real overlap: wait for plan 1824");

    // It asks the agent to stop that wait alone: while it does, its button is busy (aria-disabled,
    // never disabled, #2670) and says so, and the plan's other buttons aren't.
    let release;
    answer = () => new Promise((resolve) => { release = resolve; });
    const clearing = clear.on.click();
    assert.equal(calls.length, 1);
    assert.equal(calls[0].url, "/api/plans/9/waits/not-overlap");
    assert.equal(calls[0].options.method, "POST");
    assert.equal(calls[0].options.headers["X-Proofkin-From"], "web_ui");
    assert.deepEqual(JSON.parse(calls[0].options.body), { wait: "plan 1824" });
    const busy = find(drawn[2], (n) => n.tag === "button" && n.attrs["data-wait-for"] === "9:not-overlap:plan 1824");
    assert.equal(busy.textContent, "Clearing…");
    assert.deepEqual([busy.attrs["aria-disabled"], busy.attrs.disabled], ["true", undefined]);
    assert.equal(busy.attrs["aria-label"], "Clearing…: wait for plan 1824");
    assert.equal(button(drawn[0], "Not a real overlap").attrs["aria-disabled"], undefined);
    assert.equal(button(drawn[2], "Start without waiting").attrs["aria-disabled"], undefined);
    // A second click while it runs sends nothing.
    await busy.on.click();
    assert.equal(calls.length, 1);
    const said = "Plan 9 no longer waits for plan 1824: not a real overlap. It still waits for plan 1830.";
    release({ message: said });
    await clearing;
    assert.deepEqual(toasts, [{ text: said, kind: undefined }]);

    // The agent has dropped that wait alone: the other still holds the plan, with its sentence,
    // Not a real overlap and Start without waiting.
    waits = [lead];
    context.renderTasks();
    assert.deepEqual(drawn.map((n) => n.tag), ["p", "ul"]);
    assert.ok(drawn[0].textContent.includes(`${lead.text}.`), drawn[0].textContent);
    assert.deepEqual(items(drawn[1]), ["Step log says “Then fix the log in src/lead.rs”"]);
    assert.deepEqual(buttons(drawn[0]), ["Not a real overlap", "Start without waiting"]);
    assert.ok(drawn.every((n) => !n.textContent.includes("plan 1824")), "nothing of the wait it cleared");

    // A refusal shows in the agent's words, and the button is back.
    answer = async () => { throw new Error("plan 9 doesn't wait for plan 1830"); };
    await button(drawn[0], "Not a real overlap").on.click();
    assert.deepEqual(toasts.at(-1), { text: "plan 9 doesn't wait for plan 1830", kind: "error" });
    assert.equal(button(drawn[0], "Not a real overlap").attrs.disabled, undefined);

    // Start without waiting still stops every wait.
    answer = async () => ({ message: "Plan 9 starts without waiting." });
    await button(drawn[0], "Start without waiting").on.click();
    assert.equal(calls.at(-1).url, "/api/plans/9/waits");
    assert.equal(calls.at(-1).options.method, "DELETE");
    return "Not a real overlap asks the agent to stop that wait alone; the others stay, with Start without waiting";
  },
};

const [part] = process.argv.slice(2);
assert.ok(part === undefined || Object.hasOwn(cases, part),
  `say which case to run, ${Object.keys(cases).join(" or ")}, or none for every case`);
(async () => {
  for (const name of part ? [part] : Object.keys(cases)) console.log(`ok: ${await cases[name]()}`);
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
