// The Squads card in Settings › Peers and allowlist as compact rows (#4448), run by tests/ui.rs:
// the whole page (tests/whole-page.cjs) opens it on the 11 peers of
// tests/peers-section-fixture.cjs. A squad is one row, with its members' avatars and how many are
// online, and lists its members only once opened; #any lists none; a member's typical check times
// are in its tooltip, for the pointer and the keyboard, and once in the peer's details; and with
// no open invites, that takes one line.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { $, answer, context, document, load, navigate, pageErrors, requests, settle, version, win } = require("./whole-page.cjs");
const { PEERS, state } = require("./peers-section-fixture.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const list = () => $("#squad-list");
const rows = () => list().querySelectorAll("li.squad");
const row = (name) => rows().find((r) => words(r.querySelector(".name")) === `#${name}`);
const button = (name, label) => row(name).querySelectorAll("button").find((b) => b.getAttribute("aria-label") === label);
const toggle = (name) => button(name, `Members of squad ${name}`);
const membersOf = (name) => state.squads.find((s) => s.name === name).members;
const shown = () => vm.runInContext("state", context);
const count = (text, part) => text.split(part).length - 1;
/// Checks that the focus is on `node`: by identity, as a failed assert.equal prints the page.
function focused(node, why) {
  assert.ok(node && document.activeElement === node, `the focus is on ${document.activeElement?.id}: ${why}`);
}
async function click(node) {
  node.focus();
  node.click();
  await settle();
}
/// Sends `node` an event; the fake page's focus() sends none by itself.
function send(node, type, init = {}) {
  node.dispatchEvent(new win.KeyboardEvent(type, { bubbles: true, cancelable: true, ...init }));
}

function closedRows() {
  assert.deepEqual(rows().map((r) => [words(r.querySelector(".name")), words(r.querySelector(".sub"))]), [
    ["#any", "every peer on your allowlist · 11 peers · 9 online"],
    ["#builders", "6 members · 6 online"],
    ["#checkers", "4 members · 4 online"],
    ["#office", "4 members · 4 online"],
  ]);
  // Each member's avatar with its presence, named in its tooltip; the count says it in words.
  for (const name of ["builders", "checkers", "office"]) {
    const faces = row(name).querySelector(".squad-faces");
    assert.equal(faces.getAttribute("aria-hidden"), "true");
    assert.deepEqual(faces.children.map((a) => a.getAttribute("title")), membersOf(name).map((m) => `${m.name} · online`));
    assert.equal(faces.querySelectorAll(".presence.on").length, membersOf(name).length);
    assert.deepEqual(row(name).querySelectorAll("button").map((b) => [words(b), b.getAttribute("aria-label")]), [
      ["Members", `Members of squad ${name}`], ["Edit…", `Edit squad ${name}`], ["", `Remove squad ${name}`],
    ]);
    assert.deepEqual([toggle(name).getAttribute("aria-expanded"), toggle(name).hasAttribute("aria-controls")], ["false", false]);
  }
  assert.equal(list().querySelectorAll(".squad-members, [role=tooltip]").length, 0, "members are built only once opened");
  // #any's members are the allowlist: counted, not listed again, and there is nothing to change.
  assert.equal(row("any").querySelectorAll("button, .squad-faces").length, 0);
  for (const { name } of PEERS) assert.ok(!words(row("any")).includes(name), name);
  assert.doesNotMatch(words(list()), /check times/i);
}

async function opened() {
  await click(toggle("checkers"));
  focused(toggle("checkers"), "it stays on Members");
  assert.equal(toggle("checkers").getAttribute("aria-expanded"), "true");
  const open = document.getElementById(toggle("checkers").getAttribute("aria-controls"));
  assert.ok(open.closest("li.squad") === row("checkers"), "under its row");
  assert.equal(list().querySelectorAll(".squad-members").length, 1, "only the squad opened");
  const listed = open.querySelectorAll("li");
  assert.deepEqual(listed.map((li) => words(li.querySelector(".squad-member").firstElementChild)),
    membersOf("checkers").map((m) => m.name), "each member once");
  for (const li of listed) assert.match(words(li), / · idle · /);

  // Drawn again by a live update, it stays open and the focus stays where it was.
  const edit = () => button("checkers", "Edit squad checkers");
  for (const at of [toggle.bind(null, "checkers"), edit, () => row("checkers").querySelector("[tabindex]")]) {
    const before = at();
    before.focus();
    win.renderSquads();
    assert.ok(at() !== before, "drawn again");
    focused(at(), "it goes to the same control");
  }
  assert.equal(row("checkers").querySelectorAll(".squad-members li").length, 4);

  // With its members in another order, the focus stays on the same peer; that one gone, it
  // goes to Members.
  const squad = shown().squads.find((s) => s.name === "checkers");
  const { members } = squad;
  const named = () => words(document.activeElement.firstElementChild);
  row("checkers").querySelector("[tabindex]").focus();
  const peer = named();
  assert.ok(members.some((m) => m.name === peer), peer);
  squad.members = [...members].reverse();
  win.renderSquads();
  assert.equal(named(), peer, "the same peer, not the same place");
  squad.members = members.filter((m) => m.name !== peer);
  win.renderSquads();
  focused(toggle("checkers"), "its peer left the squad");
  squad.members = members;
  win.renderSquads();
}

/// A member's typical check times: in a tooltip on its name, by pointer and by keyboard.
function tooltip() {
  const names = row("checkers").querySelectorAll(".squad-member");
  const at = names[0];
  const tip = document.getElementById(at.getAttribute("aria-describedby"));
  assert.equal(at.getAttribute("tabindex"), "0", "the keyboard reaches it");
  assert.equal(tip.getAttribute("role"), "tooltip");
  assert.equal(words(tip), `Typical check times ${membersOf("checkers")[0].checks}`);
  assert.ok(tip.hidden);
  document.activeElement.blur();
  at.focus();
  send(at, "focus");
  assert.ok(!tip.hidden, "shown on focus");
  send(at, "keydown", { key: "Escape" });
  assert.ok(tip.hidden, "Escape hides it");
  focused(at, "Escape leaves the focus");
  at.blur();
  send(at, "blur");
  send(at, "mouseenter");
  assert.ok(!tip.hidden, "shown under the pointer");
  assert.ok(at.contains(tip), "the pointer can move onto it");
  send(document.body, "keydown", { key: "Escape" });
  assert.ok(tip.hidden, "Escape hides it with the focus elsewhere");
  send(at, "mouseenter");
  send(at, "mouseleave");
  assert.ok(tip.hidden, "hidden once the pointer leaves");
}

async function withoutTimes() {
  await click(toggle("checkers"));
  assert.equal(list().querySelectorAll(".squad-members").length, 0, "closed again");
  // One no run says anything about has no tooltip, and is no stop of the keyboard's.
  await click(toggle("office"));
  const reader = row("office").querySelectorAll(".squad-members li").find((li) => words(li).includes("m365-reader"));
  assert.equal(reader.querySelectorAll("[tabindex], [role=tooltip]").length, 0);
  await click(toggle("office"));
}

/// Every allowlisted peer's details open: its check times are there once, and nowhere else.
async function timesOncePerPeer() {
  for (const { id } of PEERS) {
    $(`#trust-details-toggle-${id}`).click();
    await settle();
  }
  const section = $("#settings-peers");
  assert.equal(count(words(section), "Typical check times"), PEERS.filter((p) => p.times).length);
  for (const p of PEERS) {
    assert.equal(count(words($(`#trust-peer-${p.id}`)), "Typical check times"), p.times ? 1 : 0, p.name);
  }
}

async function editing() {
  const edit = () => button("office", "Edit squad office");
  await click(edit());
  assert.ok($("#squad-dialog").open);
  assert.equal(words($("#squad-h")), "Edit squad #office");
  win.renderSquads();
  await click($("#squad-cancel"));
  focused(edit(), "closed, the focus goes back to the squad's Edit…");
  // The squad removed meanwhile, the focus goes to New squad.
  shown().squads = shown().squads.filter((s) => s.name !== "office");
  win.renderSquads();
  focused($("#add-squad-btn"), "its row is gone");
  assert.deepEqual(requests.filter((r) => r.method !== "GET"), []);
}

/// With no open invites, the heading, what it says and its button share one line.
function noInvites() {
  const items = $("#invite-list").children;
  assert.deepEqual(items.map(words), ["No open invites. Invite a machine to add a worker."]);
  assert.equal(items[0].className, "empty");
  const css = fs.readFileSync(path.join(__dirname, "..", "ui", "app.css"), "utf8");
  const none = ".invite-panel:has(> #invite-list > .empty)";
  assert.ok(css.includes(`${none} { display: flex; flex-wrap: wrap;`), "the panel is a line");
  assert.ok(css.includes(`${none} > .card-head { display: contents; }`), "its heading and button are on it");
}

(async () => {
  answer("GET /api/state", { ...state, me: { ...state.me, version } });
  answer("GET /api/invites", []);
  answer("GET /api/settings/history", { keep: 20, settings: [] });
  await load();
  navigate("#settings/peers");
  await settle();
  closedRows();
  await opened();
  tooltip();
  await withoutTimes();
  await timesOncePerPeer();
  await editing();
  noInvites();
  assert.deepEqual(pageErrors, []);
  console.log("ok: a squad is one row that opens to its members, and check times are said once per peer");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
