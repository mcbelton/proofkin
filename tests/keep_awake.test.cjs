const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const eol = String.fromCharCode(10);
const functions = ["el"].map((name) => {
  const start = `function ${name}(`;
  return start + app.split(start)[1].split(eol + "}")[0] + eol + "}";
});
// A notice's row, its words and their links, as the feed draws them.
const feedCode = app.slice(app.indexOf("function feedNode("), app.indexOf("// What the conversation shows:"));
const controls = app.split("let keepAwake;")[1].split("// ---------- schedules ----------")[0];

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
const { feedNode, showKeepAwake } = vm.runInNewContext(
  [...functions, feedCode, "let keepAwake;" + controls, "({ feedNode, showKeepAwake })"].join(eol),
  {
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
  },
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
