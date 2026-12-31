// A member's card under Connected peers says whether its machine is company-managed and how it
// knows it (found on the machine, or set by its owner), and its Microsoft Dev Box if it has one
// (#2311, #886), as its hello last told the boss: `device` and `devbox` in GET /api/state. Run by
// tests/ui.rs (ui_member_card_shows_device_and_devbox), which reads the page state of a boss with
// three members and gives it here as a file (process.argv[2]): w1, on a managed machine its agent
// found out, with a Dev Box its owner set; w2, on a personal machine its owner set; w3, whose
// hello told nothing. Drawn by app.js's renderPeers on ui/index.html's own Connected peers card
// (tests/fake-page.cjs).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, document, mount } = require("./fake-page.cjs");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "section", 'class="card" aria-labelledby="peers-h"');
mount(index, "section", 'class="card" aria-labelledby="trust-h"');

const live = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const state = { me: live.me, peers: live.peers, trusted: live.trusted, tasks: [] };
const sandbox = Object.assign(loadApp({}, statement("const ACCESS_SHORT =")), {
  document, Node, state,
  avatar: () => null,
  loadBadge: () => null,
  stamp: (ms) => `[${ms}]`,
  deferWhileMenuOpen: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
  ICONS: { trash: [] },
});
// The menu each allowlist row's More… opens, as the page loads it.
vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "menu.js"), "utf8"), sandbox, { filename: "menu.js" });
vm.runInContext(`"use strict";\n${slice("const peerUpgradePending =", "function resolvedRefusal(")}`, sandbox, { filename: "app.js" });
vm.runInContext("renderPeers()", sandbox);

const cards = () => document.querySelectorAll("#peer-list li.peer");
const card = (name) => cards().find((c) => c.querySelector(".name").textContent === name);
const device = (name) => card(name).querySelector(".peer-device");
const lines = (name) => device(name).children.map((line) => line.textContent);
assert.deepEqual(cards().map((c) => c.querySelector(".name").textContent).sort(), ["w1", "w2", "w3"]);

// In its details, before its machine line: hidden while its card is compact.
for (const name of ["w1", "w2", "w3"]) {
  const details = card(name).querySelector(".peer-details");
  assert.ok(details.contains(device(name)), `${name}: in its details`);
  assert.ok(details.hidden, `${name}: its card is compact until Details opens it`);
}

// Managed, as its agent found out on the machine, and its Dev Box, as its owner set it: nothing
// stays off it.
assert.deepEqual(lines("w1"), [
  "Company-managed machine: found on the machine",
  "Dev Box w1-box-1 in project proofkin of dev center contoso-dc: set by its owner",
]);
assert.equal(device("w1").querySelector(".peer-kept-off"), null);
assert.match(device("w1").querySelector(".peer-managed").getAttribute("title"),
  /^Company-managed: Entra joined, domain joined or enrolled in mobile device management\. Work repositories and Microsoft 365 content go only to such machines\.$/);

// Personal, as its owner set it: what stays off it. No Dev Box.
assert.deepEqual(lines("w2"), [
  "Personal machine: set by its owner",
  "Work repositories and Microsoft 365 content stay off it.",
]);
assert.equal(device("w2").querySelector(".peer-devbox"), null);

// Its hello told nothing: not known to be managed, what stays off it, and how to say it is
// managed, the command whole on one line as typed.
assert.deepEqual(lines("w3"), [
  "Not known to be company-managed: its agent couldn't tell, or its release doesn't say",
  "Work repositories and Microsoft 365 content stay off it. If it is company-managed, run "
    + "proofkin agent device managed --profile <its profile> there and start its agent again "
    + "(upgrading an older release).",
]);
const command = device("w3").querySelector("code");
assert.equal(command.textContent, "proofkin agent device managed --profile <its profile>");
assert.ok(command.querySelectorAll(".whole-word").some((word) => word.textContent === "--profile"),
  "--profile never breaks at its hyphens");

// Text only, and no style attributes: the page's Content-Security-Policy blocks them.
const walk = (node) => [node, ...node.children.flatMap(walk)];
for (const node of ["w1", "w2", "w3"].flatMap((name) => walk(device(name)))) {
  assert.equal(node.getAttribute("style"), null);
}

console.log("ok: a member's card says whether its machine is company-managed, how it knows, and its Dev Box");
