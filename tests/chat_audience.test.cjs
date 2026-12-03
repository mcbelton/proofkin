// Load exactly the audience rules the page runs.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(path.dirname(__dirname), "ui");
const page = fs.readFileSync(path.join(ui, "index.html"), "utf8");
assert(page.includes('<script src="/chat-audience.js?v={{version}}" defer>'));
const code = fs.readFileSync(path.join(ui, "chat-audience.js"), "utf8");
const { selectAll, privateMessage } = vm.runInNewContext(code + ";chatAudience");

const peer = (id, private_chat = true) => ({ id, private_chat });
const a = peer("A"), b = peer("B"), c = peer("C"), legacy = peer("legacy", false);
const allowed = [a, b, c, legacy];
const selected = selectAll([a, b, legacy, peer("not allowlisted")], allowed);
assert.deepEqual([...selected], ["A", "B"], "Select All only ticks eligible peers now");

const message = (key, peers, trust = allowed) => {
  const { recipients, unavailable, canSend } = privateMessage(key, selected, "me", peers, trust);
  return { recipients: [...recipients], unavailable: [...unavailable], canSend };
};
assert.deepEqual(message("new", [a, b, c]), { recipients: ["A", "B"], unavailable: [], canSend: true },
  "C joining before Send doesn't change the ticks");
selected.delete("B");
assert.deepEqual(message("new", [a, b, c]), { recipients: ["A"], unavailable: [], canSend: true },
  "unticking B changes only the new chat");
assert.deepEqual(message("A,B,me", [a, b, c]), { recipients: ["A", "B"], unavailable: [], canSend: true },
  "replies come from their original members, not ticks or online peers");
for (const [peers, trust] of [[[a, c], allowed], [[a, b, c], [a, c]], [[a, peer("B", false), c], allowed]]) {
  assert.deepEqual(message("A,B,me", peers, trust), { recipients: ["A", "B"], unavailable: ["B"], canSend: false },
    "a disconnected, revoked or unsupported member blocks the reply without changing it");
}
console.log("ok: private chat audience");
