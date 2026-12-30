// The boss's capacity proposals on each machine under Peers (#1114): what it proposes for which
// peer, the evidence it saw, the limits it changes, when, and what became of it (applied within
// the owner's ranges, sent to the owner, or not sent). Text only, never markup or styles. Then,
// on the whole page (tests/whole-page.cjs), Apply… and its dialog (#4450): the agents are the
// fixture's and each request goes to answer(), never to an agent.
const assert = require("node:assert/strict");
const vm = require("node:vm");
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
assert.equal(card.children.at(-1).attrs.class, "machine-proposal-actions");
const dismiss = card.children.at(-1).children.at(-1);
assert.deepEqual([dismiss.tag, dismiss.attrs.class, dismiss.attrs.type, dismiss.children],
  ["button", "btn small", "button", ["Dismiss"]]);
assert.equal(dismiss.attrs["data-dismiss-proposal"], "1797212003123-0");

// The most tasks a machine runs: each agent stops at its own budget, not at the highest. With w1's
// 4 slots held to 2, w2, which keeps its budget of 4, adds its 1 slot.
const held = { enforced: { w1: 4, w2: 4 }, without: [] };
const two = [["w1", 4], ["w2", 1]].map(([name, slots]) => ({ name, machine: budgeted(held), load: { slots } }));
assert.equal(vmApi.machineMostTasks(two), 4);
assert.equal(vmApi.machineMostTasks(two, { machine_tasks: 2 }, ["w1"]), 3);
assert.equal(vmApi.machineMostTasks([...two].reverse(), { machine_tasks: 2 }, ["w1"]), 3, "in any order");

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

// ---------- Apply… (#4450), on the whole page ----------
const COMMAND = "proofkin agent limits --machine-tasks 5 --profile <its profile>";
const ID = "1797212003123-0";
const APPLY = `POST /api/capacity/proposals/${ID}/apply`;
const [OFFICE, OFFICE2, BUILD] = ["alice-devbox-office", "alice-devbox-office2", "build-office"];

async function applyCases() {
  const whole = require("./whole-page.cjs");
  const fixture = require("./peers-section-fixture.cjs");
  const { $: at, answer: reply, context, document: doc, navigate, pageErrors, requests: sent, settle, toasts, win } = whole;
  const text = (node) => node.textContent.replace(/\s+/g, " ").trim();
  const texts = (nodes) => [...nodes].map(text);
  reply("GET /api/state", { ...fixture.state, me: { ...fixture.state.me, version: whole.version } });
  reply("GET /api/invites", []);
  await whole.load();
  navigate("#settings/peers");
  // On a busy machine the page takes longer to build Settings and draw both lists.
  const until = performance.now() + 60_000;
  while (!at("#trust-list .trust-group") || !at("#peer-list .machine-group")) {
    assert.ok(performance.now() < until, "the page draws the peers in both lists");
    await new Promise((resolve) => setTimeout(resolve, 20));
    await settle();
  }
  await whole.idle();

  const live = () => vm.runInContext("state", context);
  /// The office machine's agents with 2 slots each, OFFICE's own budget 6 and the others without
  /// one, and a budget of 5 proposed to `targets`, on the card of each.
  const propose = (targets) => {
    const machine = {
      id: fixture.MACHINES.office, tasks_running: 3, checks_running: 0,
      task_budget: 6, budgets: { enforced: { [OFFICE]: 6 }, without: [OFFICE2, BUILD] },
    };
    const agents = targets.map((t) => t.agent);
    for (const p of live().peers) {
      if (![OFFICE, OFFICE2, BUILD].includes(p.name)) continue;
      Object.assign(p, { machine, load: { running: 0, queued: 0, slots: 2 } });
      p.capacity_proposal = agents.includes(p.name) ? {
        id: ID, peer: p.name, machine_id: fixture.MACHINES.office, agents,
        text: "suggest a machine task budget of 5", evidence, changed: ["tasks on this machine 5"],
        limits: { machine_tasks: 5 }, at_ms: now, status: "offered", why: "automatic limits are off", targets, applied_at_ms: null,
      } : null;
    }
    win.renderPeers();
  };
  const ready = (agent) => ({ agent, status: "ready" });
  const took = (agent) => ({ agent, status: "applied" });
  const cards = () => at("#trust-list").querySelectorAll(".machine-proposal");
  const buttonOf = (label) => [...cards()[0].querySelectorAll("button")].find((b) => text(b) === label);
  const posts = () => sent.filter((r) => r.method !== "GET").map((r) => `${r.method} ${r.path}`);
  const focused = (node, why) => assert.ok(node && doc.activeElement === node,
    `${why}: the focus is on ${doc.activeElement?.id || doc.activeElement?.localName}`);
  const click = async (node) => {
    node.focus();
    node.click();
    await settle();
  };
  const dialog = () => at("#capacity-apply-dialog");
  const submit = () => at("#capacity-apply-submit");

  // Once, with its machine's group, in both lists; never in a peer's row.
  propose([ready(OFFICE), ready(OFFICE2)]);
  assert.equal(cards().length, 1);
  assert.equal(text(cards()[0].closest(".trust-group").querySelector("h4")), "Machine 0f0f0f0f");
  assert.equal(at("#trust-list").querySelectorAll("li.peer .machine-proposal").length, 0);
  assert.equal(at("#peer-list").querySelectorAll(".machine-proposal").length, 1);
  assert.equal(at("#peer-list").querySelectorAll(".machine-group .machine-proposal").length, 1);
  // The evidence over the change, then what it costs: with OFFICE and OFFICE2 held to 5 between
  // them, their 4 slots and BUILD's 2 still add up to 6.
  const order = texts(cards()[0].children);
  assert.ok(order.indexOf(evidence.join("")) < order.findIndex((t) => t.startsWith("Changes ")), order.join(" | "));
  assert.ok(order.includes("The machine then still runs up to 6 tasks at once"), order.join(" | "));
  propose([ready(OFFICE), ready(OFFICE2), ready(BUILD)]);
  assert.ok(texts(cards()[0].children).includes("The machine then runs at most 5 tasks at once (now up to 6)"));
  // An agent that runs on another machine now doesn't show it there too.
  propose([ready(OFFICE), { agent: OFFICE2, status: "elsewhere", why: `${OFFICE2} runs on another machine now` }]);
  live().peers.find((p) => p.name === OFFICE2).machine = { id: fixture.MACHINES.laptop };
  win.renderPeers();
  assert.equal(cards().length, 1);
  assert.equal(at("#peer-list").querySelectorAll(".machine-proposal").length, 1);
  // Nor when none of the proposal's agents is left on its machine.
  propose([{ agent: OFFICE2, status: "elsewhere", why: `${OFFICE2} runs on another machine now` }]);
  live().peers.find((p) => p.name === OFFICE2).machine = { id: fixture.MACHINES.laptop };
  win.renderPeers();
  assert.equal(doc.querySelectorAll(".machine-proposal").length, 0);
  // Nor does one that took it before it moved, or that hasn't named its machine since: it shows
  // only with the machine it was for, while an agent of the proposal is left there.
  for (const machine of [{ id: fixture.MACHINES.laptop }, null]) {
    propose([ready(OFFICE), took(OFFICE2)]);
    live().peers.find((p) => p.name === OFFICE2).machine = machine;
    win.renderPeers();
    assert.equal(cards().length, 1);
    assert.equal(text(cards()[0].closest(".trust-group").querySelector("h4")), "Machine 0f0f0f0f");
    const drawn = [...at("#peer-list").querySelectorAll(".machine-proposal")];
    assert.deepEqual(drawn.map((c) => c.closest(".machine-group").getAttribute("data-machine")), [fixture.MACHINES.office]);
    propose([took(OFFICE2)]);
    live().peers.find((p) => p.name === OFFICE2).machine = machine;
    win.renderPeers();
    assert.equal(doc.querySelectorAll(".machine-proposal").length, 0);
  }
  // An agent in the machine's WSL counts apart, held to its own budget of 1, not its host's.
  propose([ready(OFFICE)]);
  for (const p of live().peers.filter((peer) => [OFFICE, OFFICE2, BUILD].includes(peer.name))) {
    const budgets = { enforced: { [OFFICE]: 6 }, without: [BUILD], guests: { [OFFICE2]: 1 } };
    p.machine = { ...p.machine, budgets, ...(p.name === OFFICE2 ? { joined_from: "guest" } : {}) };
  }
  win.renderPeers();
  assert.ok(texts(cards()[0].children).includes("The machine then still runs up to 5 tasks at once"), text(cards()[0]));

  // The dialog names the machine and each agent, with its budget now and after. Cancel sends
  // nothing and goes back to Apply…, though a live update drew it again meanwhile.
  propose([ready(OFFICE), ready(OFFICE2)]);
  assert.equal(text(buttonOf("Dismiss").previousElementSibling), "Apply…", "beside Dismiss");
  await click(buttonOf("Apply…"));
  assert.ok(dialog().open);
  assert.equal(text(at("#capacity-apply-h")), "Apply the capacity proposal for Machine 0f0f0f0f?");
  assert.deepEqual(texts(at("#capacity-apply-agents").children),
    [`${OFFICE}: task budget 6 now, 5 after`, `${OFFICE2}: task budget none now, 5 after`]);
  assert.deepEqual(texts(at("#capacity-apply-evidence").children), evidence);
  assert.ok(at("#capacity-apply-others").hidden, "none is left out");
  assert.equal(text(submit()), "Apply to 2 agents");
  focused(submit(), "it opens on its action");
  win.renderPeers();
  await click(at("#capacity-apply-cancel"));
  assert.ok(!dialog().open);
  assert.deepEqual(posts(), [], "nothing is sent before it is confirmed");
  focused(buttonOf("Apply…"), "after Cancel");
  win.renderPeers();
  focused(buttonOf("Apply…"), "once the list is drawn again");

  // Confirmed: one request for both agents, then the card shows it applied.
  let finish;
  reply(APPLY, () => new Promise((resolve) => { finish = resolve; }));
  await click(buttonOf("Apply…"));
  await click(submit());
  assert.deepEqual(posts(), [APPLY]);
  const confirmed = () => sent.filter((r) => r.method === "POST").at(-1).body;
  assert.deepEqual(confirmed(), { agents: [OFFICE, OFFICE2] });
  assert.deepEqual([text(submit()), submit().getAttribute("aria-disabled")], ["Applying…", "true"]);
  assert.ok(buttonOf("Applying…"), "the card says so too");
  await click(submit());
  assert.equal(posts().length, 1, "not sent twice");
  finish({ id: ID, applied_at_ms: now, targets: [took(OFFICE), took(OFFICE2)] });
  await settle();
  assert.ok(!dialog().open);
  const badge = () => texts(cards()[0].querySelectorAll(".badge.ok"));
  assert.deepEqual(badge(), [`Applied by you to ${OFFICE} and ${OFFICE2} · ${win.stamp(now)}`]);
  assert.ok(!buttonOf("Apply…"), "nothing is left to apply");
  assert.ok(buttonOf("Dismiss"));
  assert.doesNotMatch(text(cards()[0]), /Sent to|The machine then/, "nothing of before it was applied");
  focused(cards()[0], "on the card, as its button is gone");
  assert.ok(toasts().at(-1).includes(`${OFFICE} and ${OFFICE2} took it`), toasts().join(", "));

  // An agent the boss may not control: the card names its command, before and after, and the
  // dialog doesn't list it as changed. With no other agent, there is no Apply….
  const closed = { agent: BUILD, status: "not_allowed", why: `${BUILD} doesn't let this agent change its limits`, command: COMMAND };
  const named = `${BUILD} doesn't let this agent change its limits. On its machine, run ${COMMAND}`;
  const lines = () => texts(cards()[0].querySelectorAll(".machine-proposal-agents li"));
  propose([ready(OFFICE), closed]);
  assert.deepEqual(lines(), [named]);
  assert.equal(text(cards()[0].querySelector("code")), COMMAND);
  await click(buttonOf("Apply…"));
  assert.deepEqual(texts(at("#capacity-apply-agents").children), [`${OFFICE}: task budget 6 now, 5 after`]);
  assert.ok(!at("#capacity-apply-others").hidden);
  assert.deepEqual(texts(at("#capacity-apply-others-list").children), [named]);
  assert.equal(text(submit()), `Apply to ${OFFICE}`);
  reply(APPLY, { id: ID, applied_at_ms: now, targets: [took(OFFICE), closed] });
  await click(submit());
  assert.deepEqual(badge(), [`Applied by you to ${OFFICE} · ${win.stamp(now)}`], "every agent it was sent to took it");
  assert.deepEqual(lines(), [named]);
  propose([closed]);
  assert.ok(!buttonOf("Apply…"));
  assert.deepEqual(lines(), [named]);

  // One that fails: who took it, who didn't and why. It isn't shown as applied, and Apply… asks
  // only those left. An agent that didn't answer isn't said to have refused.
  propose([ready(OFFICE), ready(OFFICE2), ready(BUILD)]);
  await click(buttonOf("Apply…"));
  reply(APPLY, {
    id: ID, applied_at_ms: now, targets: [
      took(OFFICE),
      { agent: OFFICE2, status: "refused", why: "machine tasks: 5 is over this agent's maximum of 1", command: COMMAND },
      { agent: BUILD, status: "no_answer", why: `${BUILD} did not answer`, command: COMMAND },
    ],
  });
  await click(submit());
  assert.ok(!dialog().open);
  assert.deepEqual(badge(), [], "not applied while one didn't take it");
  assert.deepEqual(lines(), [
    `${OFFICE} took it`,
    `${OFFICE2} refused it: machine tasks: 5 is over this agent's maximum of 1. On its machine, run ${COMMAND}`,
    `Not known whether ${BUILD} took it: ${BUILD} did not answer. On its machine, run ${COMMAND}`,
  ]);
  assert.ok(toasts().at(-1).includes(`${OFFICE2} refused it: machine tasks`), toasts().at(-1));
  await click(buttonOf("Apply…"));
  assert.deepEqual(texts(at("#capacity-apply-agents").children).map((t) => t.split(":")[0]), [OFFICE2, BUILD]);
  await click(at("#capacity-apply-cancel"));

  // One that didn't answer and is gone since: the card says so, and Apply… leaves it out.
  const unanswered = { agent: BUILD, status: "no_answer", why: `${BUILD} did not answer`, command: COMMAND };
  const unknown = `Not known whether ${BUILD} took it: ${BUILD} did not answer. On its machine, run ${COMMAND}`;
  const connected = live().peers;
  propose([ready(OFFICE), unanswered]);
  live().peers = connected.filter((p) => p.name !== BUILD);
  win.renderPeers();
  assert.deepEqual(lines(), [unknown]);
  await click(buttonOf("Apply…"));
  assert.deepEqual(texts(at("#capacity-apply-agents").children), [`${OFFICE}: task budget 6 now, 5 after`]);
  assert.deepEqual(texts(at("#capacity-apply-others-list").children), [unknown]);
  await click(at("#capacity-apply-cancel"));
  live().peers = connected;

  // One that connects while the dialog says it isn't asked, isn't; Apply… then offers it.
  propose([ready(OFFICE), { agent: OFFICE2, status: "offline", why: `${OFFICE2} is not connected` }]);
  await click(buttonOf("Apply…"));
  assert.equal(text(submit()), `Apply to ${OFFICE}`);
  propose([ready(OFFICE), ready(OFFICE2)]);
  reply(APPLY, { id: ID, applied_at_ms: now, targets: [took(OFFICE), ready(OFFICE2)] });
  await click(submit());
  assert.deepEqual(confirmed(), { agents: [OFFICE] });
  assert.deepEqual(badge(), [], "not applied while one is left to ask");
  assert.deepEqual(lines(), [`${OFFICE} took it`]);
  assert.match(text(cards()[0]), /The machine then/, "what the one left costs");
  assert.ok(buttonOf("Apply…"));

  // Out of date by then for the one left: the card says so, without Apply….
  for (const p of live().peers) if (p.capacity_proposal) p.capacity_proposal.out_of_date = "it was made a day ago or more";
  win.renderPeers();
  assert.ok(texts(cards()[0].children).includes(`Out of date for ${OFFICE2}: it was made a day ago or more`));
  assert.deepEqual(lines(), [`${OFFICE} took it`]);
  assert.ok(!buttonOf("Apply…"));

  // Outdated: the boss's words in the dialog, which stays open, and nothing shown as applied.
  propose([ready(OFFICE), ready(OFFICE2)]);
  const outdated = "That proposal is out of date: its change is in effect already. No agent's limits were changed.";
  reply(APPLY, { status: 409, body: { error: outdated } });
  await click(buttonOf("Apply…"));
  await click(submit());
  assert.ok(dialog().open);
  assert.equal(text(at("#capacity-apply-error")), outdated);
  assert.equal(at("#capacity-apply-error").getAttribute("role"), "alert");
  assert.equal(text(submit()), "Apply to 2 agents", "it may be tried again");
  assert.deepEqual(badge(), []);
  await click(at("#capacity-apply-cancel"));
  await click(buttonOf("Apply…"));
  assert.equal(text(at("#capacity-apply-error")), "", "opened again, without the error of before");
  await click(at("#capacity-apply-cancel"));

  // The proposal goes while the dialog is open, also after that answer: Cancel goes to its
  // machine's heading in the list it was opened from, else, the machine gone too, by the list.
  const both = [ready(OFFICE), ready(OFFICE2)];
  const box = (list, holds) => at(list).querySelector(`${holds}[data-machine="${fixture.MACHINES.office}"]`);
  propose(both);
  await click(buttonOf("Apply…"));
  await click(submit());
  assert.equal(text(at("#capacity-apply-error")), outdated);
  propose([]);
  await click(at("#capacity-apply-cancel"));
  focused(box("#trust-list", ".trust-group-proposal").closest(".trust-group").querySelector("h4"), "in the allowlist");
  propose(both);
  await click(at(`#capacity-apply-peers-${ID}`));
  propose([]);
  await click(at("#capacity-apply-cancel"));
  focused(box("#peer-list", ".machine-group").querySelector(".machine-name"), "among the connected peers");
  const { peers: online, trusted: allowed } = live();
  for (const [place, stays] of [["peers", "#peers-settings-link"], ["allowlist", "#add-peer-btn"]]) {
    propose(both);
    await click(at(`#capacity-apply-${place}-${ID}`));
    Object.assign(live(), { peers: [], trusted: [] });
    win.renderPeers();
    await click(at("#capacity-apply-cancel"));
    focused(at(stays), `${place}, without the machine`);
    Object.assign(live(), { peers: online, trusted: allowed });
  }
  propose(both);

  // Dismiss in the allowlist: it leaves both lists, and the focus goes to the machine's heading.
  reply(`POST /api/capacity/proposals/${ID}/dismiss`, { dismissed: ID, agents: 2 });
  const heading = cards()[0].closest(".trust-group").querySelector("h4").id;
  await click(buttonOf("Dismiss"));
  assert.equal(posts().at(-1), `POST /api/capacity/proposals/${ID}/dismiss`);
  assert.equal(doc.querySelectorAll(".machine-proposal").length, 0);
  focused(at(`#${heading}`), "after Dismiss");
  assert.deepEqual(pageErrors, []);
}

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

await applyCases();
console.log("ok: the machine card shows the boss's capacity proposals with their evidence, and applies one once confirmed");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
