// The boss's capacity proposals on each machine under Peers (#1114): what it proposes for which
// peer, the evidence it saw, the limits it changes, when, and what became of it (applied within
// the owner's ranges, sent to the owner, or not sent). Text only, never markup or styles.
const assert = require("node:assert/strict");
const { loadApp, slice } = require("./app-loader.cjs");

const vmApi = loadApp({}, slice("function machineGib(", "function machineResources("),
  slice("function spanText(", "function progressTime("), slice("function peerRows(", "function resolvedRefusal("));
Object.assign(vmApi, {
  el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
  // What avatar() is asked to draw: a machine's mark (#1816), drawn in tests/avatars.test.cjs.
  avatar: (who) => ({ tag: "avatar", attrs: { ...who }, children: [] }),
  stamp: (ms) => `at ${ms}`,
});
const plain = (value) => JSON.parse(JSON.stringify(value));

const now = 1_700_000_000_000;
const machine = { id: "0123456789abcdef", tasks_running: 4, checks_running: 2, checks_waiting: 1, check_slots: 2 };
const evidence = [
  "memory went under 2 GiB 4 times in the last hour",
  "2 cargo builds overlapped",
];
const peers = [
  {
    name: "w1",
    machine,
    load: { slots: 2 },
    capacity_proposal: {
      peer: "w1", text: "suggest a machine task budget of 3", evidence, changed: ["tasks on this machine 3"],
      at_ms: now, status: "offered", why: "automatic limits are off",
    },
  },
  {
    name: "w2",
    machine,
    load: { slots: 2 },
    capacity_proposal: {
      peer: "w2", text: "suggest 3 tasks at once", evidence: ["tasks waited 5 times"], changed: ["tasks at once 3"],
      at_ms: now - 1000, status: "applied",
    },
  },
  { name: "w3", machine, load: { slots: 2 }, capacity_proposal: null },
];

const [group] = plain(vmApi.peerMachineGroups(peers, {}, now));
assert.deepEqual(group.proposals.map((p) => [p.agents, p.outcomes.map((o) => o.said)]), [
  [["w1"], ["Sent to w1's owner to apply on its own page: automatic limits are off"]],
  [["w2"], ["Applied within w2's owner's ranges"]],
]);
assert.equal(group.budget, null, "agents' own reports don't say who enforces the budget");

const row = plain(vmApi.machineGroupRow(group));
const proposals = row.children.filter((c) => c.attrs.class === "machine-proposal");
assert.equal(proposals.length, 2, "one per peer with a proposal, after the machine's numbers");
assert.equal(row.children.at(-1), proposals[1]);
const [offered, applied] = proposals;
assert.equal(offered.attrs.role, "group");
assert.equal(offered.attrs["aria-label"], "Capacity proposal for w1");
const [what, list, change, status] = offered.children;
assert.equal(what.attrs.text, "Capacity proposal for w1: suggest a machine task budget of 3");
assert.equal(list.attrs["aria-label"], "Evidence");
assert.deepEqual(list.children.map((li) => li.attrs.text), evidence);
assert.equal(change.attrs.text, `Changes tasks on this machine 3 · at ${now}`);
assert.equal(status.attrs.class, "badge warn");
assert.equal(status.attrs.text, "Sent to w1's owner to apply on its own page: automatic limits are off");
assert.equal(applied.children.at(-1).attrs.class, "badge ok");

// Kept (not sent): the reason the boss gives.
const kept = plain(vmApi.peerMachineGroups([{
  name: "w4", machine, load: { slots: 2 },
  capacity_proposal: { peer: "w4", text: "t", evidence: [], changed: [], at_ms: now, status: "kept", why: "w4 is not connected" },
}], {}, now))[0];
assert.equal(kept.proposals[0].outcomes[0].said, "Not sent: w4 is not connected");

// A machine without proposals: heading and numbers only, as before.
const quiet = plain(vmApi.peerMachineGroups([{ name: "q", machine }], {}, now))[0];
assert.deepEqual(quiet.proposals, []);
assert.equal(plain(vmApi.machineGroupRow(quiet)).children.length, 2);

const nodes = (node) => [node, ...(node.children ?? []).flatMap(nodes)];
for (const node of nodes(row)) {
  assert.equal(node.attrs.style, undefined);
  assert.equal(node.attrs.innerHTML, undefined);
}

// #2408: the boss's card says which agents enforce the machine's task budget and which run
// without one, in place of "without a task budget" once any enforces one.
const budgeted = (budgets, extra = {}) => ({ ...machine, task_budget: 1, budgets, ...extra });
const office = { enforced: { office: 1, office2: 1 }, without: ["reader"] };
const enforcing = plain(vmApi.peerMachineGroups(["office", "office2", "reader"]
  .map((name) => ({ name, machine: budgeted(office), load: { slots: 4 } })), {}, now))[0];
assert.equal(enforcing.budget,
  "office and office2 enforce its task budget of 1; reader runs without one and starts tasks regardless");
const enforcingRow = plain(vmApi.machineGroupRow(enforcing));
assert.deepEqual(enforcingRow.children.map((c) => c.attrs.class).slice(0, 3),
  ["machine-name", "machine-stats", "machine-stats machine-budget"]);
assert.equal(enforcingRow.children[2].attrs.text, enforcing.budget);
assert.equal(plain(vmApi.peerMachineGroups([
  { name: "b", machine: budgeted({ enforced: { b: 3, a: 1, c: 3 } }) },
], {}, now))[0].budget, "a enforces its task budget of 1, b and c one of 3");
assert.equal(plain(vmApi.peerMachineGroups(["a", "b"].map((name) => ({
  name, machine: budgeted({ without: ["a", "b"] }, { task_budget: undefined }), load: { slots: 4 },
})), {}, now))[0].budget, "Without a task budget, its agents run up to 8 tasks");

// One proposal per change on a machine, the same id on each of its agents' cards: the agents
// it goes to, what became of it at each, and Dismiss.
const shared = (name, status) => ({
  name, machine: budgeted(office), load: { slots: 2 },
  capacity_proposal: {
    id: "1797212003123-0", peer: name, agents: ["office2", "reader"], enforcing: { office: 1 }, without: ["reader"],
    text: "suggest a machine task budget of 1 for office2 and reader", evidence, changed: ["tasks on this machine 1"],
    at_ms: now, status, why: status === "applied" ? undefined : "automatic limits are off",
  },
});
const grouped = plain(vmApi.peerMachineGroups([shared("office2", "applied"), shared("reader", "offered")], {}, now))[0];
assert.equal(grouped.proposals.length, 1, "one proposal for both agents of the change");
const [one] = grouped.proposals;
assert.deepEqual([one.id, one.agents], ["1797212003123-0", ["office2", "reader"]]);
assert.deepEqual(one.outcomes.map((o) => o.said), [
  "Applied within office2's owner's ranges",
  "Sent to reader's owner to apply on its own page: automatic limits are off",
]);
const card = plain(vmApi.machineGroupRow(grouped)).children.find((c) => c.attrs.class === "machine-proposal");
assert.equal(card.attrs["aria-label"], "Capacity proposal for office2 and reader");
assert.equal(card.children[0].attrs.text,
  "Capacity proposal for office2 and reader: suggest a machine task budget of 1 for office2 and reader");
assert.deepEqual(card.children.filter((c) => c.tag === "span" && c.attrs.class.startsWith("badge"))
  .map((c) => c.attrs.class), ["badge ok", "badge warn"]);
const dismiss = card.children.at(-1);
assert.deepEqual([dismiss.tag, dismiss.attrs.class, dismiss.attrs.type, dismiss.children],
  ["button", "btn small", "button", ["Dismiss"]]);
assert.equal(dismiss.attrs["data-dismiss-proposal"], "1797212003123-0");

// Dismiss on the page: it says so while the boss answers, then the proposal leaves every card
// and focus goes to the machine's next proposal, else its heading. A refusal shows in the
// boss's words under the button, which keeps focus and the proposal.
class FakeNode {
  constructor(tag, attrs = {}, children = []) {
    Object.assign(this, { tag, attrs, children: children.flat().filter((c) => c != null && c !== false) });
    for (const child of this.children) if (child instanceof FakeNode) child.parent = this;
  }
  getAttribute(key) {
    const value = this.attrs[key];
    return value == null || value === false ? null : String(value);
  }
  matches(selector) {
    const [, cls, attr] = /^(?:\.([\w-]+))?(?:\[([\w-]+)\])?$/.exec(selector);
    return (!cls || (this.attrs.class ?? "").split(" ").includes(cls)) && (!attr || this.getAttribute(attr) !== null);
  }
  querySelectorAll(selector) {
    const parts = selector.split(" ");
    const all = (node) => node.children.filter((c) => c instanceof FakeNode).flatMap((c) => [c, ...all(c)]);
    let found = [this];
    for (const part of parts) found = [...new Set(found.flatMap(all))].filter((n) => n.matches(part));
    return found;
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
  closest(selector) {
    for (let node = this; node; node = node.parent) if (node.matches(selector)) return node;
    return null;
  }
  focus() { page.document.activeElement = this; }
  get text() { return [this.attrs.text ?? "", ...this.children.map((c) => (c instanceof FakeNode ? c.text : String(c)))].join(""); }
}
const page = loadApp({}, slice("function peerRows(", "function resolvedRefusal("));
const requests = [];
let answer;
Object.assign(page, {
  el: (tag, attrs, ...children) => new FakeNode(tag, attrs, children),
  avatar: () => null,
  stamp: (ms) => `at ${ms}`,
  state: { peerNames: {}, peers: [] },
  document: { root: null, activeElement: null, querySelectorAll: (s) => page.document.root.querySelectorAll(s) },
  renderPeers: () => {
    page.document.root = new FakeNode("ul", {}, page.peerMachineGroups(page.state.peers, {}, now).map((g) => page.machineGroupRow(g)));
  },
  api: (path, options) => {
    requests.push([path, options.method]);
    return new Promise((resolve, reject) => { answer = { resolve, reject }; });
  },
});
const proposalFor = (name, id) => ({
  id, peer: name, agents: [name], text: `t ${id}`, evidence: [], changed: [], at_ms: now, status: "kept", why: "w",
});
page.state.peers = [
  { name: "x", machine, capacity_proposal: { ...proposalFor("x", "A"), agents: ["x", "y"] } },
  { name: "y", machine, capacity_proposal: { ...proposalFor("y", "A"), agents: ["x", "y"] } },
  { name: "z", machine, capacity_proposal: proposalFor("z", "B") },
];
page.renderPeers();
const button = (id) => page.document.root.querySelectorAll("[data-dismiss-proposal]")
  .find((b) => b.getAttribute("data-dismiss-proposal") === id);
assert.deepEqual(page.document.root.querySelectorAll("[data-dismiss-proposal]").map((b) => b.text), ["Dismiss", "Dismiss"]);

(async () => {
let pending = button("A").attrs.onclick();
assert.deepEqual(requests, [["/api/capacity/proposals/A/dismiss", "POST"]]);
assert.equal(button("A").text, "Dismissing…");
assert.deepEqual([button("A").attrs["aria-disabled"], Boolean(button("A").attrs.disabled)], ["true", false], "busy, it keeps its focus (#2670)");
answer.resolve({ dismissed: "A", agents: 2 });
await pending;
assert.deepEqual(page.state.peers.map((p) => p.capacity_proposal?.id ?? null), [null, null, "B"]);
assert.equal(button("A"), undefined);
assert.equal(page.document.activeElement, button("B"), "focus on the machine's next proposal");

pending = button("B").attrs.onclick();
answer.reject(new Error("That proposal is no longer shown."));
await pending;
const failed = page.document.root.querySelector(".form-error");
assert.deepEqual([failed.attrs.role, failed.attrs.text], ["alert", "That proposal is no longer shown."]);
assert.equal(page.document.activeElement, button("B"), "focus stays on Dismiss");
assert.equal(page.state.peers[2].capacity_proposal.id, "B");

pending = button("B").attrs.onclick();
assert.equal(page.document.root.querySelector(".form-error"), null, "a new try clears the error");
answer.resolve({ dismissed: "B", agents: 1 });
await pending;
const heading = page.document.root.querySelector(".machine-name");
assert.equal(page.document.activeElement, heading, "focus on the machine's heading once none is left");
assert.equal(heading.attrs.tabindex, "-1");
assert.equal(page.document.root.querySelector(".machine-proposal"), null);

console.log("ok: the machine card shows the boss's capacity proposals with their evidence");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
