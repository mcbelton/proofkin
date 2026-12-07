const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);
// A notice's row, its words and their links, as the feed draws them.
const feedCode = slice("function feedNode(", "// What the conversation shows:");
const controls = slice("let keepAwake;", "// ---------- schedules ----------");

class Node {
  constructor(text = "") {
    this.textContent = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
  }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, fn) { this.listeners[name] = fn; }
}

const fields = new Map();
const buttons = [];
const calls = [];
let response;
const { feedNode, showKeepAwake } = vm.runInContext(
  [feedCode, controls, "({ feedNode, showKeepAwake })"].join(eol),
  Object.assign(loadApp({}), {
    $: (selector) => {
      if (!fields.has(selector)) fields.set(selector, new Node());
      return fields.get(selector);
    },
    Node,
    document: {
      createElement: () => new Node(),
      createTextNode: (text) => new Node(text),
      querySelectorAll: () => buttons,
    },
    stamp: () => "now",
    api: (url, request) => {
      calls.push({ url, method: request.method, body: JSON.parse(request.body) });
      return new Promise((resolve, reject) => { response = { resolve, reject }; });
    },
  }),
);

async function run() {
  const snapshot = { mode: "plugged-in", status: "battery", plans: 3, peer_tasks: 0 };
  showKeepAwake(snapshot);
  const warning = feedNode({
    kind: "system", level: "warn", action: "keep-awake-on-battery", text: "It may sleep.", ts: 1,
  });
  const [body, time] = warning.children;
  const [text, button, error] = body.children;
  assert.equal(warning.attrs["data-level"], "warn");
  assert.equal(text.children.map((part) => part.textContent).join(""), "It may sleep.");
  assert.equal(time.textContent, "now");
  assert.equal(button.textContent, "Keep awake on battery");
  assert.equal(button.disabled, false);
  buttons.push(button);

  const put = { url: "/api/plans/keep-awake", method: "PUT", body: { mode: "always" } };
  const failed = button.listeners.click();
  assert.deepEqual(calls, [put]);
  assert.equal(button.disabled, true);
  assert.equal(button.textContent, "Saving…");
  response.reject(new Error("could not save the setting"));
  await failed;
  assert.equal(error.attrs.role, "alert");
  assert.equal(error.textContent, "could not save the setting");
  assert.equal(button.disabled, false);

  const saved = button.listeners.click();
  assert.deepEqual(calls, [put, put]);
  response.resolve({ ...snapshot, mode: "always", status: "holding" });
  await saved;
  assert.equal(error.textContent, "");
  assert.equal(fields.get("#plan-keep-awake").value, "always");
  assert.equal(button.disabled, true);
  console.log("ok: the warning saves always through the Plans card's API");
}

run().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
