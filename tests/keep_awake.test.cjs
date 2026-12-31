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
  get childNodes() { return [new Node(this.textContent)]; }
  replaceChildren(...nodes) { this.textContent = nodes.map((node) => node.textContent).join(""); }
  setAttribute(name, value) { this.attrs[name] = String(value); }
  getAttribute(name) { return this.attrs[name] ?? null; }
  hasAttribute(name) { return name in this.attrs; }
  removeAttribute(name) { delete this.attrs[name]; }
  // busyButton's capture listeners hold a busy button's clicks; the test calls the handler.
  addEventListener(name, fn, capture) { if (!capture) this.listeners[name] = fn; }
  removeEventListener() {}
}

const fields = new Map();
const buttons = [];
const calls = [];
let response;
const { feedNode, showKeepAwake } = vm.runInContext(
  [feedCode, controls, "({ feedNode, showKeepAwake })"].join(eol),
  Object.assign(loadApp({ crypto: require("node:crypto").webcrypto }), {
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
  // Busy, it keeps its focus (aria-disabled, not disabled) and says so (#2670).
  assert.deepEqual([button.getAttribute("aria-disabled"), button.disabled], ["true", false]);
  assert.equal(button.textContent, "Saving…");
  await button.listeners.click();
  assert.deepEqual(calls, [put], "a second click while it saves does nothing");
  response.reject(new Error("could not save the setting"));
  await failed;
  assert.equal(error.attrs.role, "alert");
  assert.equal(error.textContent, "could not save the setting");
  assert.equal(button.disabled, false);
  assert.equal(button.hasAttribute("aria-disabled"), false);
  assert.equal(button.textContent, "Keep awake on battery");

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
