// Load exactly the audience rules the page runs, and draw the line that says who sees a message.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");
const { Element, document, mount } = require("./fake-page.cjs");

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

// The line under the message box (#chat-audience, updateChatAudience in ui/app/) names who sees
// a message, each name with a hyphen whole on one line (#1676): a .whole-word span of its own,
// the words around it one text, so the line breaks between words, never at m365- / meeting-notes.
mount(page, "p", 'class="muted small chat-audience" id="chat-audience"');
const sendButton = document.createElement("button");
sendButton.id = "send-btn";
document.body.append(sendButton);
const app = loadApp({ document });
vm.runInContext(code, app);
const named = [["A", "builder-one"], ["M", "m365-meeting-notes"], ["R", "review-bot-3"]];
Object.assign(app, {
  state: { me: { id: "me" }, peers: named.map(([id]) => peer(id)), trusted: named.map(([id, name]) => ({ id, name })) },
  chat: { active: "all", selected: new Set(["M"]) },
  authLost: false, composerBusy: false,
});
const line = document.querySelector("#chat-audience");
const parts = () => line.childNodes.map((n) => (n instanceof Element ? [n.className, n.textContent] : n.textContent));
app.updateChatAudience();
assert.deepEqual(parts(), ["Public: you and all connected, allowlisted peers ", ["whole-word", "(builder-one,"], " ",
  ["whole-word", "m365-meeting-notes,"], " ", ["whole-word", "review-bot-3)."]]);
const shown = line.childNodes[0];
app.updateChatAudience();
assert.equal(line.childNodes[0], shown, "an unchanged line isn't drawn again, so its live region says nothing new");
app.chat.active = "new";
app.updateChatAudience();
assert.deepEqual(parts(), ["Private: you and ", ["whole-word", "m365-meeting-notes."]]);
console.log("ok: private chat audience, and the line naming it keeps each name whole");
