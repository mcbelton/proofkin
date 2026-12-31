// Exercise the allowlist dialog with the fields the page actually serves.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const ui = process.argv[2];
const html = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const dialogStart = html.indexOf('<dialog id="add-dialog"');
assert(dialogStart >= 0, "the allowlist dialog exists");
const dialog = html.slice(dialogStart).split("</dialog>")[0];
const allowlist = slice("// ---------- allowlist ----------", "async function removePeer");

const fields = Object.fromEntries([...dialog.matchAll(/\bid="([^"]+)"/g)].map(([, id]) => {
  const attributes = new Map();
  return [id, {
    value: "", checked: false, childNodes: [],
    focus() {}, replaceChildren() {}, addEventListener() {}, removeEventListener() {},
    setAttribute(name, value) { attributes.set(name, String(value)); },
    getAttribute(name) { return attributes.has(name) ? attributes.get(name) : null; },
    hasAttribute(name) { return attributes.has(name); },
    removeAttribute(name) { attributes.delete(name); },
  }];
}));
for (const id of ["add-upgrade", "add-control", "add-control-limits"]) {
  const input = dialog.match(new RegExp(`<input id="${id}" type="checkbox"[^>]*>`))?.[0];
  assert(input, `${id} is a checkbox in the dialog`);
  assert(!input.includes("checked"), `${id} is unchecked by default`);
}
// Reset brings back what the markup says: the boxes it ticks, chat follow-ups among them (#2061).
const ticked = new Set([...dialog.matchAll(/<input id="([^"]+)" type="checkbox"[^>]*\schecked[\s>]/g)].map(([, id]) => id));
assert.deepEqual([...ticked], ["add-follow-ups"]);
fields["add-form"].reset = () => {
  for (const [id, field] of Object.entries(fields)) {
    field.value = "";
    field.checked = ticked.has(id);
  }
};
fields["add-dialog"].showModal = () => { fields["add-dialog"].open = true; };
fields["add-dialog"].close = () => { fields["add-dialog"].open = false; };
const requests = [];
const { openAddDialog, openGrantDialog, submitAdd } = vm.runInContext(
  `${allowlist};({ openAddDialog, openGrantDialog, submitAdd })`, Object.assign(loadApp({}), {
    $: (sel) => {
      assert(fields[sel.slice(1)], `${sel} exists in the dialog`);
      return fields[sel.slice(1)];
    },
    state: { me: { shares: [] } },
    api: async (url, { method, body }) => {
      requests.push({ url, method, body: JSON.parse(body) });
      return { name: "new peer" };
    },
    toast() {},
    crypto,
  }));

const peer = { name: "release-boss", id: "boss-id", connected: true };
const upgrade = fields["add-upgrade"];
const control = fields["add-control"];
const management = fields["management-field"];
const button = fields["add-submit"];
const error = fields["add-error"];
const submit = () => submitAdd({ preventDefault() {} });

(async () => {
  let saved = { can_upgrade: false, can_control: false };
  for (const [can_upgrade, can_control] of [[true, false], [false, true], [false, false]]) {
    openGrantDialog({ ...peer, ...saved });
    assert.equal(management.hidden, false);
    assert.equal(fields["add-upgrade-label"].textContent, "Let release-boss upgrade this agent");
    assert.equal(fields["add-control-label"].textContent, "Let release-boss set this agent's availability");
    assert.equal(upgrade.checked, saved.can_upgrade);
    assert.equal(control.checked, saved.can_control);
    upgrade.checked = can_upgrade;
    control.checked = can_control;
    fields["add-control-limits"].checked = can_control;
    const saving = submit();
    // Busy, it stays focusable (#2670): aria-disabled, never disabled.
    assert.equal(button.getAttribute("aria-disabled"), "true");
    assert.notEqual(button.disabled, true);
    assert.equal(button.textContent, "Saving…");
    await saving;
    assert.equal(button.getAttribute("aria-disabled"), null);
    assert.equal(error.textContent, "");
    assert.equal(fields["add-dialog"].open, false);
    const { url, method, body } = requests.shift();
    assert.equal(url, "/api/trust/boss-id");
    assert.equal(method, "PUT");
    assert.equal(body.can_upgrade, can_upgrade === saved.can_upgrade ? undefined : can_upgrade);
    assert.equal(body.can_control, can_control === saved.can_control ? undefined : can_control);
    saved = { can_upgrade, can_control };
  }

  // Chat follow-ups carry the peer's turns (#2061): Change… shows the setting as saved, on unless
  // turned off, and sends it only when changed.
  const followUps = fields["add-follow-ups"];
  for (const [had, now] of [[undefined, true], [undefined, false], [false, false], [false, true]]) {
    openGrantDialog({ ...peer, ...saved, follow_ups: had });
    assert.equal(followUps.checked, had !== false);
    followUps.checked = now;
    await submit();
    const { body } = requests.shift();
    assert.equal(body.follow_ups, now === (had !== false) ? undefined : now);
  }

  openAddDialog("ticket");
  assert.equal(management.hidden, true);
  assert.equal(followUps.checked, true, "on by default for a new peer");
  await submit();
  const { url, method, body } = requests.shift();
  assert.equal(url, "/api/trust");
  assert(!Object.hasOwn(body, "can_upgrade"));
  assert(!Object.hasOwn(body, "can_control"));
  assert(!Object.hasOwn(body, "follow_ups"), "ticked, a peer added again keeps its choice");
  assert.equal(method, "POST");
  openAddDialog("ticket");
  followUps.checked = false;
  await submit();
  assert.equal(requests.shift().body.follow_ups, false);
  assert.equal(requests.length, 0);
  console.log("ok: Change… shows and saves each peer permission and whether chat follow-ups carry its turns, while Add peer does not grant them");
})().catch((err) => { console.error(err); process.exitCode = 1; });
