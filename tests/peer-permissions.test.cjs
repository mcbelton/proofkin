// Exercise the allowlist dialog with the fields the page actually serves.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = process.argv[2];
const html = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const dialogStart = html.indexOf('<dialog id="add-dialog"');
assert(dialogStart >= 0, "the allowlist dialog exists");
const dialog = html.slice(dialogStart).split("</dialog>")[0];
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const start = app.indexOf("// ---------- allowlist ----------");
const end = app.indexOf("async function removePeer", start);
assert(start >= 0 && end > start, "read the web UI's allowlist dialog");
// Its saves go through confirmAsYou (#1210), which is defined beside api().
const confirmAsYou = app.match(/^async function confirmAsYou\(send\)[\s\S]*?\r?\n\}\r?\n/m)?.[0];
assert(confirmAsYou, "read the web UI's confirmAsYou");

const fields = Object.fromEntries([...dialog.matchAll(/\bid="([^"]+)"/g)].map(([, id]) => [id, {
  value: "", checked: false,
  focus() {}, removeAttribute() {}, replaceChildren() {},
}]));
for (const id of ["add-upgrade", "add-control", "add-control-limits"]) {
  const input = dialog.match(new RegExp(`<input id="${id}" type="checkbox"[^>]*>`))?.[0];
  assert(input, `${id} is a checkbox in the dialog`);
  assert(!input.includes("checked"), `${id} is unchecked by default`);
}
fields["add-form"].reset = () => {
  for (const field of Object.values(fields)) {
    field.value = "";
    field.checked = false;
  }
};
fields["add-dialog"].showModal = () => { fields["add-dialog"].open = true; };
fields["add-dialog"].close = () => { fields["add-dialog"].open = false; };
const requests = [];
const { openAddDialog, openGrantDialog, submitAdd } = vm.runInNewContext(
  `${confirmAsYou}${app.slice(start, end)};({ openAddDialog, openGrantDialog, submitAdd })`, {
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
  });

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
    assert.equal(button.disabled, true);
    assert.equal(button.textContent, "Saving…");
    await saving;
    assert.equal(error.textContent, "");
    assert.equal(fields["add-dialog"].open, false);
    const { url, method, body } = requests.shift();
    assert.equal(url, "/api/trust/boss-id");
    assert.equal(method, "PUT");
    assert.equal(body.can_upgrade, can_upgrade === saved.can_upgrade ? undefined : can_upgrade);
    assert.equal(body.can_control, can_control === saved.can_control ? undefined : can_control);
    saved = { can_upgrade, can_control };
  }

  openAddDialog("ticket");
  assert.equal(management.hidden, true);
  await submit();
  const { url, method, body } = requests.shift();
  assert.equal(url, "/api/trust");
  assert(!Object.hasOwn(body, "can_upgrade"));
  assert(!Object.hasOwn(body, "can_control"));
  assert.equal(method, "POST");
  assert.equal(requests.length, 0);
  console.log("ok: Change… shows and saves each peer permission, while Add peer does not grant them");
})().catch((err) => { console.error(err); process.exitCode = 1; });
