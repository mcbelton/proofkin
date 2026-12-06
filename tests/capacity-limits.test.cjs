// Cases for the capacity an agent's owner controls (#1107), run by tests/ui.rs on the page's own
// code: ui/index.html's dialogs on the small fake page (tests/fake-page.cjs) and the parts of
// ui/app.js that draw them.
//
//   node tests/capacity-limits.test.cjs <dialog|card|grant>
//
// dialog: the boss's Machine limits… dialog shows each limit with its owner's value and the
//   range a boss may set it within, accepts only values within it (naming the range), sends
//   only what differs from the owner's values, and keeps today's form for a peer that doesn't
//   report its owner's limits.
// card:   a peer's card says "1/3 busy · 2 of 10 queued" when it reports its queue's limit, says
//   when the queue is full, and keeps "2 queued" for an older peer; a grant for availability
//   only shows no Machine limits… and one for limits only no availability menu.
// grant:  the Allowlist dialog's two toggles say what a control grant covers and send it.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const PARTS = ["dialog", "card", "grant"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: capacity-limits.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const eol = String.fromCharCode(10);
const GIB = 2 ** 30;

/// The source of app.js from `start` up to (not with) `end`.
function slice(start, end) {
  const first = app.indexOf(start);
  const last = app.indexOf(end, first + start.length);
  assert.ok(first >= 0 && last > first, `app.js has ${start} … ${end}`);
  return app.slice(first, last);
}
// The Allowlist dialog's saves go through confirmAsYou (#1210).
const helpers = [/^const \$ = .*$/m, /^function el\(tag[\s\S]*?\r?\n\}\r?\n/m, /^function focusLost\(\)[\s\S]*?\r?\n\}\r?\n/m,
  /^async function confirmAsYou\(send\)[\s\S]*?\r?\n\}\r?\n/m]
  .map((re) => {
    const found = re.exec(app);
    assert.ok(found, `app.js has ${re}`);
    return found[0];
  });
const words = (n) => n.textContent.replace(/\s+/g, " ").trim();
const plain = (value) => JSON.parse(JSON.stringify(value));

// ---------- dialog ----------
async function dialogCases() {
  mount(index, "dialog", 'id="peer-limits-dialog"');
  const requests = [];
  const toasts = [];
  const sandbox = {
    document, Node, console,
    api: async (url, { method, body }) => {
      requests.push({ url, method, body: JSON.parse(body) });
      return {};
    },
    toast: (text) => toasts.push(text),
  };
  vm.createContext(sandbox);
  vm.runInContext(`"use strict";${eol}${helpers.join(eol)}${eol}${slice("let peerLimitsPeer = null;", "function resolvedRefusal(")}`
    + `${eol}({ openPeerLimits, submitPeerLimits, peerLimitsButton })`, sandbox, { filename: "app.js" });
  const { openPeerLimits, submitPeerLimits, peerLimitsButton } = vm.runInContext(
    "({ openPeerLimits, submitPeerLimits, peerLimitsButton })", sandbox);
  $("#peer-limits-form").addEventListener("submit", submitPeerLimits);
  const submit = () => fire($("#peer-limits-form"), "submit");
  const field = (key) => $(`#peer-limits-${key}`);
  const range = (key) => words($(`#peer-limits-${key}-range`));
  const error = () => words($("#peer-limits-error"));

  // A peer whose owner runs 2 tasks at once and lets a boss go up to 4; the rest only lower.
  const owner = {
    limits: { tasks: 2, cpu_ceiling: 80 },
    bounds: { tasks_max: 4, queue_max: 10, cpu_ceiling_max: 80, memory_floor_min: 2 * GIB, disk_floor_min: 10 * GIB },
    set_by: "boss",
  };
  const peer = { id: "w1", name: "worker", machine: { limits: { tasks: 3, cpu_ceiling: 80 }, owner } };
  openPeerLimits(peer, "peer-limits-w1");
  assert.ok($("#peer-limits-dialog").open);
  assert.equal($("#peer-limits-slots-field").hidden, false);
  assert.equal($("#peer-limits-queue-field").hidden, false);
  assert.equal(field("slots").value, "3", "the limits in effect, the boss's change with them");
  assert.equal(field("cpu").value, "80");
  assert.equal(range("slots"), "Its owner's value: 2. You may set 1 to 4.");
  assert.equal(range("queue"), "Its owner's value: 10. You may set 0 to 10.");
  assert.equal(range("memory"), "Its owner's value: the default. You may set 2 GiB or more.");
  assert.equal(range("disk"), "Its owner's value: the default. You may set 10 GiB or more.");
  assert.equal(range("cpu"), "Its owner's value: 80%. You may set 1% to 80%.");
  assert.equal(range("tasks"), "Its owner's value: the agents' own slots. You may set 1 or more.");
  assert.match(words($("#peer-limits-owner")), /^Some of these limits were set by boss\./);
  assert.ok($("#peer-limits-slots").getAttribute("aria-describedby").includes("peer-limits-slots-range"));
  assert.equal(document.activeElement, field("slots"));

  // Past the range: refused here, naming it, and nothing is sent.
  for (const [key, value, problem] of [
    ["slots", "6", "Tasks at once: enter a whole number from 1 to 4."],
    ["queue", "30", "Queue: enter a whole number from 0 to 10."],
    ["cpu", "95", "Processor ceiling: enter a whole percentage from 1 to 80."],
    ["memory", "1GiB", "Memory floor: enter at least 2 GiB, the least its owner allows."],
    ["disk", "500 MiB", "Disk floor: enter at least 10 GiB, the least its owner allows."],
  ]) {
    openPeerLimits(peer, "peer-limits-w1");
    field(key).value = value;
    await submit();
    assert.equal(error(), problem, key);
    assert.equal(field(key).getAttribute("aria-invalid"), "true");
    assert.equal(field(key).value, value, "what was typed stays");
    assert.ok($("#peer-limits-dialog").open);
  }
  assert.equal(requests.length, 0);

  // Within the range: sent, with the fields at the owner's values left out (they go back to them).
  openPeerLimits(peer, "peer-limits-w1");
  field("slots").value = "4";
  field("queue").value = "5";
  field("memory").value = "4GiB";
  const saving = submit();
  assert.equal($("#peer-limits-submit").disabled, true);
  assert.equal($("#peer-limits-submit").textContent, "Saving…");
  await saving;
  assert.deepEqual(requests.shift(), {
    url: "/api/peers/w1/limits", method: "POST", body: { reset: true, tasks: 4, queue: 5, memory_floor: "4GiB" },
  });
  assert.ok(!$("#peer-limits-dialog").open);
  assert.deepEqual(toasts, ["worker saved its machine limits"]);

  // A peer that doesn't report its owner's limits keeps today's form: no tasks or queue, no
  // ranges, only today's checks.
  const older = { id: "o1", name: "older", machine: { limits: { cpu_ceiling: 85 } } };
  openPeerLimits(older, "peer-limits-o1");
  assert.equal($("#peer-limits-slots-field").hidden, true);
  assert.equal($("#peer-limits-queue-field").hidden, true);
  assert.equal($("#peer-limits-owner").hidden, true);
  for (const key of ["memory", "disk", "cpu", "tasks"]) assert.equal(range(key), "", key);
  assert.equal(document.activeElement, field("memory"));
  field("cpu").value = "95";
  await submit();
  assert.deepEqual(requests.shift(), { url: "/api/peers/o1/limits", method: "POST", body: { reset: true, cpu_ceiling: 95 } });
  assert.equal(words(peerLimitsButton(older)), "Machine limits…");
}

// ---------- card ----------
async function cardCases() {
  const state = { tasks: [], peers: [] };
  const sandbox = { state, document, Node, console };
  vm.createContext(sandbox);
  vm.runInContext(`"use strict";${eol}${helpers.join(eol)}${eol}${slice("function availabilityNotice(", "function loadBadge(")}`,
    sandbox, { filename: "app.js" });
  const peerState = vm.runInContext("peerState", sandbox);
  const peer = { id: "1", name: "worker", capabilities: ["copilot"] };
  const show = (load) => plain(peerState({ ...peer, load }, []));

  // A peer that reports its queue's limit: how many of it wait.
  const busy = show({ running: 1, queued: 2, slots: 3, queue_limit: 10 });
  assert.equal(busy.text, "1/3 busy · 2 of 10 queued");
  assert.equal(busy.squad, "1 running · 2 of 10 queued");
  assert.ok(busy.title.includes("1 running in 3 task slots; 2 queued for a slot; at most 10 may wait"));
  assert.ok(!busy.title.includes("queue is full"));
  // Full: a task sent now is refused, and a plan's step waits at the boss.
  const full = show({ running: 3, queued: 10, slots: 3, queue_limit: 10 });
  assert.equal(full.text, "3/3 busy · 10 of 10 queued");
  assert.ok(full.title.includes("Its queue is full: a task sent now is refused, and a plan's step waits here for room."));
  // An older peer reports no limit: today's text.
  const older = show({ running: 1, queued: 2, slots: 2 });
  assert.equal(older.text, "1/2 busy · 2 queued");
  assert.ok(!older.title.includes("may wait"));

  // What a control grant covers decides the card's controls.
  const appSource = slice("function peerAvailabilityMenu(", "function peerLimitsButton(");
  assert.match(appSource, /peer\.control_scope\?\.availability === false/, "a limits-only grant shows no availability menu");
  const actions = slice("const actions = [", "].filter(Boolean);");
  assert.match(actions, /p\.can_control && p\.control_scope\?\.limits !== false \? peerLimitsButton\(p\)/,
    "an availability-only grant shows no Machine limits…");
}

// ---------- grant ----------
async function grantCases() {
  mount(index, "dialog", 'id="add-dialog"');
  const requests = [];
  const sandbox = {
    document, Node, console, HTMLElement: Element,
    state: { me: { shares: [] } },
    api: async (url, { method, body }) => {
      requests.push({ url, method, body: JSON.parse(body) });
      return { name: "release-boss" };
    },
    toast() {},
  };
  vm.createContext(sandbox);
  vm.runInContext(`"use strict";${eol}${helpers.join(eol)}${eol}${slice("// ---------- allowlist ----------", "async function removePeer(")}`,
    sandbox, { filename: "app.js" });
  const { openGrantDialog, submitAdd } = vm.runInContext("({ openGrantDialog, submitAdd })", sandbox);
  Element.prototype.reset ??= function reset() {
    for (const n of this.querySelectorAll("input")) {
      n.checked = n.hasAttribute("checked");
      n.value = n.getAttribute("value") ?? "";
    }
  };
  const availability = $("#add-control");
  const limits = $("#add-control-limits");
  const submit = async () => {
    await submitAdd({ preventDefault() {} });
    return requests.shift().body;
  };
  const peer = { name: "release-boss", id: "boss-id", connected: true, can_control: true };

  // The two toggles, each saying what it lets the peer do; an existing grant has both.
  openGrantDialog({ ...peer });
  assert.equal(words($("#add-control-label")), "Let release-boss set this agent's availability");
  assert.equal(words($("#add-control-limits-label")), "Let release-boss change this agent's limits, within your ranges");
  assert.match(words($("#control-hint")), /only within the ranges you set under This agent › Limits/);
  assert.equal(availability.checked, true);
  assert.equal(limits.checked, true);
  // Unchanged: neither the grant nor what it covers is sent.
  let body = await submit();
  assert.equal(body.can_control, undefined);
  assert.equal(body.control_scope, undefined);

  // Availability only.
  openGrantDialog({ ...peer });
  limits.checked = false;
  body = await submit();
  assert.equal(body.can_control, undefined);
  assert.deepEqual(body.control_scope, { availability: true, limits: false });

  // Shown as saved; limits only.
  openGrantDialog({ ...peer, control_scope: { availability: true, limits: false } });
  assert.equal(availability.checked, true);
  assert.equal(limits.checked, false);
  availability.checked = false;
  limits.checked = true;
  body = await submit();
  assert.deepEqual(body.control_scope, { availability: false, limits: true });

  // Neither: the grant goes, without a scope.
  openGrantDialog({ ...peer, control_scope: { availability: false, limits: true } });
  limits.checked = false;
  body = await submit();
  assert.equal(body.can_control, false);
  assert.equal(body.control_scope, undefined);

  // A peer without a grant, given limits only.
  openGrantDialog({ ...peer, can_control: false });
  assert.equal(availability.checked, false);
  assert.equal(limits.checked, false);
  limits.checked = true;
  body = await submit();
  assert.equal(body.can_control, true);
  assert.deepEqual(body.control_scope, { availability: false, limits: true });
}

const cases = { dialog: dialogCases, card: cardCases, grant: grantCases };
cases[part]().then(
  () => console.log(`ok: capacity limits' ${part} cases pass`),
  (err) => {
    console.error(err);
    process.exit(1);
  },
);
