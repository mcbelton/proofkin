// Avatars (ui/avatars.js, drawn by avatar() in ui/app.js): each key gets its own picture, the
// same every time; its pattern is mirrored and neither a speck nor a block; its gradient keeps
// to two near hues, never yellow; its kind gives its shape; and this agent's is its tab's icon.
// tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(__dirname, "..", "ui");
const avatars = vm.runInThisContext(`${fs.readFileSync(path.join(ui, "avatars.js"), "utf8")}\n;avatars`);
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const eol = String.fromCharCode(10);
const functions = ["el", "svgNode", "agentKind", "avatar", "renderMeAvatar"].map((name) => {
  const start = `function ${name}(`;
  assert.ok(app.includes(start), `app.js defines ${name}`);
  return start + app.split(start)[1].split(eol + "}")[0] + eol + "}";
});

// Endpoint ids as agents have them: 64 hex characters.
const keys = Array.from({ length: 64 }, (_, i) => crypto.createHash("sha256").update(`peer ${i}`).digest("hex"));
const designs = keys.map((key) => avatars.design(key));
assert.deepEqual(avatars.design(keys[0]), designs[0], "the same key, the same avatar");
assert.equal(new Set(designs.map((d) => JSON.stringify(d))).size, keys.length, "each key its own");
const yellow = (hue) => hue > 40 && hue < 140;
for (const { from, to, cells } of designs) {
  assert.equal(cells.length, 25);
  for (let row = 0; row < 5; row++) {
    for (let col = 0; col < 2; col++) assert.equal(cells[row * 5 + col], cells[row * 5 + 4 - col], "mirrored");
  }
  const deciding = cells.filter((on, i) => on && i % 5 < 3).length;
  assert.ok(deciding >= 6 && deciding <= 11, `a shape, not a speck or a block (${deciding} of 15)`);
  assert.ok(!yellow(from[0]) && !yellow(to[0]), `no yellow: ${from[0]}, ${to[0]}`);
  const apart = Math.min(Math.abs(from[0] - to[0]), 360 - Math.abs(from[0] - to[0]));
  assert.ok(apart >= 18 && apart <= 36, `two near hues: ${from[0]} to ${to[0]}`);
  assert.ok(from[1] >= 36 && from[1] <= 58 && to[1] >= 36 && to[1] <= 58, "white stays legible");
}
// One square per filled cell, in one path, the pattern centered in an 8 × 8 view.
const corners = Array.from({ length: 25 }, (_, i) => i === 0 || i === 24);
assert.equal(avatars.glyph(corners), "M1.5 1.5h1v1h-1zM5.5 5.5h1v1h-1z");
assert.equal(avatars.glyph(designs[0].cells).split("M").length - 1, designs[0].cells.filter(Boolean).length);

// The page's avatar() and the header's avatar, with elements as plain objects.
class Node {
  constructor(tag) {
    this.tag = tag;
    this.attrs = {};
    this.children = [];
    this.textContent = "";
    this.style = { props: {}, setProperty(name, value) { this.props[name] = value; } };
  }
  set className(value) { this.attrs.class = value; }
  get className() { return this.attrs.class; }
  setAttribute(name, value) { this.attrs[name] = String(value); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  addEventListener() {}
}
const markup = (n) => n.tag === "#text" ? n.textContent
  : `<${n.tag}${Object.entries(n.attrs).map(([k, v]) => ` ${k}="${v}"`).join("")}>${n.children.map(markup).join("")}</${n.tag}>`;
const elements = { "#me-avatar": new Node("span"), "#favicon": new Node("link") };
const page = {
  Node,
  document: {
    createElement: (tag) => new Node(tag),
    createElementNS: (_, tag) => new Node(tag),
    createTextNode: (text) => Object.assign(new Node("#text"), { textContent: text }),
  },
  XMLSerializer: class { serializeToString(node) { return markup(node); } },
  $: (selector) => elements[selector],
  avatars,
  state: { me: { id: keys[1] }, peers: [{ id: keys[2], owner: "boss" }, { id: keys[3] }] },
  workerState: { owner: null, list: [{ id: keys[4] }, { name: "not-started" }] },
};
const { avatar, renderMeAvatar } =
  vm.runInNewContext(`let shownFavicon = null;\n${functions.join(eol)}\n;({ avatar, renderMeAvatar })`, page);

const drawn = avatar({ id: keys[0] }, true);
assert.equal(drawn.attrs.class, "avatar");
assert.equal(drawn.attrs["aria-hidden"], "true", "decorative: its name is beside it");
assert.equal(drawn.attrs["data-kind"], "agent");
const [face, presence] = drawn.children;
assert.equal(face.attrs.class, "avatar-face");
assert.equal(presence.attrs.class, "presence on");
assert.equal(face.children[0].children[0].attrs.d, avatars.glyph(designs[0].cells));
assert.deepEqual({ ...drawn.style.props }, {
  "--h1": String(designs[0].from[0]), "--l1": `${designs[0].from[1]}%`,
  "--h2": String(designs[0].to[0]), "--l2": `${designs[0].to[1]}%`,
}, "colors through the CSSOM (the page's CSP forbids style attributes)");
assert.ok(!JSON.stringify(drawn).includes("#text"), "no text: a name can't change it");

// Shapes: a connected digital worker, one of this agent's own, a peer, a squad, a factory agent.
const kind = (who, ...rest) => avatar(who, ...rest).attrs["data-kind"];
assert.equal(kind({ id: keys[2] }), "worker");
assert.equal(kind({ id: keys[4] }), "worker");
assert.equal(kind({ id: keys[3] }), "agent");
// Known only by a name (an old message, a squad member not on the allowlist): not taken for a
// worker of this agent's own that has no key yet.
assert.equal(kind({ key: "worker3" }), "agent");
const squad = avatar({ key: "squad:devs", kind: "squad" }, undefined, "small");
assert.deepEqual([squad.attrs.class, squad.attrs["data-kind"], squad.children.length], ["avatar small", "squad", 1]);
assert.notEqual(squad.children[0].children[0].children[0].attrs.d,
  avatar({ key: "squad:ops", kind: "squad" }).children[0].children[0].children[0].attrs.d);
assert.equal(kind({ key: "agent:boss/triage", kind: "factory" }), "factory");

// This agent's own, beside its name and as the tab's icon: a circle, or a hexagon for a worker.
renderMeAvatar();
assert.equal(elements["#me-avatar"].children[0].attrs["data-kind"], "agent");
const icon = () => decodeURIComponent(elements["#favicon"].href.replace("data:image/svg+xml,", ""));
assert.ok(elements["#favicon"].href.startsWith("data:image/svg+xml,"));
assert.match(icon(), /<circle /);
assert.ok(icon().includes(`d="${avatars.glyph(designs[1].cells)}"`));
page.workerState.owner = "boss";
renderMeAvatar();
assert.equal(elements["#me-avatar"].children[0].attrs["data-kind"], "worker");
assert.match(icon(), /<polygon /);

console.log("ok: avatars are unique per key, mirrored, two near hues, shaped by kind, and the tab's icon");
