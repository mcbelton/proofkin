// A plan's card offers Move to… for all its steps that haven't ended, and a peer's card Move its
// steps to… for every plan step on it (#1309): both open the Move dialog, which says running
// steps stop first, and send where to and the reason given to the API. tests/ui.rs runs this
// with node.
const assert = require("node:assert/strict");
const { loadApp, statement } = require("./app-loader.cjs");

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
    this.listeners = {};
    this.value = "";
    this.open = false;
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) {
    this.children = children;
    this.value = children[0]?.attrs.value ?? "";
  }
  setAttribute(name, value) { this.attrs[name] = value; }
  removeAttribute(name) { delete this.attrs[name]; }
  addEventListener(name, f) { this.listeners[name] = f; }
  focus() {}
  showModal() { this.open = true; }
  close() { this.open = false; }
}

/** The dialog's elements, by selector. */
const parts = new Map();
const part = (selector) => {
  if (!parts.has(selector)) parts.set(selector, new Node("part"));
  return parts.get(selector);
};

const calls = [];
const page = loadApp({
  Node,
  state: {
    tasks: [], squads: [{ name: "devboxes" }],
    peers: [
      { id: "w1", name: "worker", capabilities: ["copilot"], shares: [{ name: "app" }] },
      { id: "w2", name: "worker2", capabilities: ["copilot"], shares: [{ name: "app" }] },
    ],
  },
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: (selector) => part(selector),
  },
  CSS: { escape: (text) => text },
  ICONS: {},
}, statement("const MOVE_WAITING_PHASES ="), statement("const moveDialog ="));
const toasts = [];
Object.assign(page, {
  toast: (text) => toasts.push(text),
  api: async (url, options) => {
    calls.push({ url, options });
    return { message: "Moving 2 steps" };
  },
});

const step = (more = {}) => ({
  id: 5, step: "build", plan: 3, provider: "copilot", target: "worker:app", status: "running",
  progress: { phase: "running", text: "attempt 1 of 3: the model is working" }, ...more,
});
const running = step();
const waiting = step({ id: 6, step: "test", status: "waiting", target: "@worker:app", progress: undefined });
const ended = step({ id: 7, step: "lint", status: "done", finished_ms: 2 });
const elsewhere = step({ id: 8, step: "docs", target: "worker2:app" });
const values = () => part("#move-to").children.map((o) => o.attrs.value);
const submit = () => page.submitMove({ preventDefault() {} });

(async () => {
  // A plan's card: its steps that haven't ended, the running one stopping first. Its name
  // starts with what it says.
  const plan = page.movePlanButton(3, [running, waiting, ended]);
  assert.equal(plan.textContent, "Move to…");
  assert.equal(plan.attrs["aria-label"], "Move to another peer or squad: plan 3's steps");
  plan.listeners.click({ currentTarget: plan });
  assert.equal(part("#move-dialog").open, true);
  assert.equal(part("#move-h").textContent, "Move plan 3's steps");
  assert.equal(part("#move-intro").textContent,
    "Send the 2 steps of plan 3 that haven't ended to another peer or squad. Each keeps its folder. "
    + "1 running stops first, dropping what it hasn't committed; a pull request step takes its open pull "
    + "request over there, keeping a review or CI-fix round's uncommitted changes. Steps that can't move "
    + "stay where they are, and Proofkin says why.");
  assert.deepEqual(values(), ["@worker", "@worker2", "#devboxes"]);
  assert.equal(part("#move-submit").textContent, "Move steps");
  part("#move-to").value = "@worker2";
  part("#move-why").value = "  worker must go away ";
  await submit();
  assert.equal(calls.at(-1).url, "/api/plans/3/move");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { to: "@worker2", why: "worker must go away" });
  assert.equal(part("#move-dialog").open, false);
  assert.equal(toasts.at(-1), "Moving 2 steps");

  // A peer's card: every plan step on it that hasn't ended, to any other peer or a squad.
  page.state.tasks = [running, waiting, ended, elsewhere];
  const worker = page.state.peers[0];
  const peer = page.movePeerStepsButton(worker);
  assert.equal(peer.textContent, "Move its steps to…");
  assert.equal(peer.attrs["aria-label"], "Move its steps to another peer or squad: worker's plan steps");
  assert.equal(peer.attrs.title,
    "Send the 2 plan steps on worker to another peer or squad; running ones stop there first");
  peer.listeners.click({ currentTarget: peer });
  assert.equal(part("#move-h").textContent, "Move worker's steps");
  assert.match(part("#move-intro").textContent, /^Send the 2 steps of plans running here on worker /);
  assert.equal(part("#move-why").value, "", "the reason starts empty");
  assert.deepEqual(values(), ["@worker2", "#devboxes"], "not the peer itself");
  await submit();
  assert.equal(calls.at(-1).url, "/api/peers/w1/steps/move");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { to: "@worker2" });

  // A failed move keeps the dialog open with the server's words.
  peer.listeners.click({ currentTarget: peer });
  page.api = async () => { throw new Error("none of worker's steps moved: step build already goes to #devboxes"); };
  await submit();
  assert.equal(part("#move-dialog").open, true);
  assert.equal(part("#move-error").textContent, "none of worker's steps moved: step build already goes to #devboxes");

  // No button on a peer with no plan step on it.
  assert.equal(page.movePeerStepsButton({ id: "w3", name: "worker3" }), null);

  console.log("ok: a plan's and a peer's cards move their steps");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
