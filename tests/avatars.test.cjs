// Avatars (ui/avatars.js, drawn by avatar() in ui/app.js): each key gets its own picture, the
// same every time; its pattern is mirrored and neither a speck nor a block; its gradient keeps
// to two near hues, never yellow; its kind gives its shape and its corner mark and says what it
// is in words, in both themes and in forced colors, the small avatar without the mark; a
// machine's mark is drawn from the machine id its agents report; neither comes from a name a
// peer gives itself; and this agent's avatar, with its mark, is its tab's icon (#717, #1816).
// tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const avatars = vm.runInThisContext(`${fs.readFileSync(path.join(ui, "avatars.js"), "utf8")}\n;avatars`);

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
/** What a node says: its text and its children's. */
const said = (n) => (n.tag === "#text" ? n.textContent : `${n.textContent}${n.children.map(said).join("")}`);
/** Its child of class `name`. */
const part = (n, name) => n.children.find((c) => c.attrs.class === name);
/** How an avatar looks: its pattern and its colors. */
const look = (n) => JSON.stringify([part(n, "avatar-face").children[0].children[0].attrs.d, n.style.props]);
const elements = { "#me-avatar": new Node("span"), "#me-machine": new Node("span"), "#favicon": new Node("link") };
const page = {
  Node,
  document: {
    createElement: (tag) => new Node(tag),
    createElementNS: (_, tag) => new Node(tag),
    createTextNode: (text) => Object.assign(new Node("#text"), { textContent: text }),
  },
  XMLSerializer: class { serializeToString(node) { return markup(node); } },
  avatars,
  state: { me: { id: keys[1], name: "boss" }, peers: [{ id: keys[2], owner: "boss" }, { id: keys[3] }], trusted: [] },
  workerState: { owner: null, profile: "boss", list: [{ id: keys[4] }, { name: "not-started" }] },
};
loadApp(page, statement("let shownFavicon"));
page.$ = (selector) => elements[selector];
const { avatar, renderMeAvatar, machineMark, sameMachineAs } = page;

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
assert.deepEqual([drawn.attrs.title, said(drawn)], [undefined, ""], "your own peer's plain circle says nothing");

// Shapes: a connected digital worker, one of this agent's own, a peer, a squad, a factory agent.
const kind = (who, ...rest) => avatar(who, ...rest).attrs["data-kind"];
assert.equal(kind({ id: keys[2] }), "worker");
assert.equal(kind({ id: keys[4] }), "worker");
assert.equal(kind({ id: keys[3] }), "agent");
// Known only by a name (an old message, a squad member not on the allowlist): not taken for a
// worker of this agent's own that has no key yet.
assert.equal(kind({ key: "worker3" }), "agent");
const squad = avatar({ key: "squad:devs", kind: "squad" }, undefined, "small");
assert.deepEqual([squad.attrs.class, squad.attrs["data-kind"]], ["avatar small", "squad"]);
assert.ok(!part(squad, "presence"), "a squad has no presence");
assert.notEqual(squad.children[0].children[0].children[0].attrs.d,
  avatar({ key: "squad:ops", kind: "squad" }).children[0].children[0].children[0].attrs.d);
assert.equal(kind({ key: "agent:boss/triage", kind: "factory" }), "factory");

// ---------- What each avatar is (#1816) ----------
// The stylesheet's rules by selector, those of its @media blocks apart, and its theme tokens.
const css = fs.readFileSync(path.join(ui, "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const blocks = [...css.matchAll(/([^{}]+)\{((?:[^{}]|\{[^{}]*\})*)\}/g)].map(([, sel, body]) => ({ sel: sel.trim(), body }));
const declarations = (body) => Object.fromEntries([...body.matchAll(/([a-z-][\w-]*)\s*:\s*([^;{}]+)/gi)]
  .map(([, k, v]) => [k, v.trim()]));
const bySelector = (list) => {
  const map = new Map();
  for (const { sel, body } of list) {
    for (const s of sel.split(",").map((x) => x.trim())) map.set(s, { ...map.get(s), ...declarations(body) });
  }
  return map;
};
const outside = bySelector(blocks.filter((b) => !b.sel.startsWith("@")));
const rule = (sel) => outside.get(sel) ?? {};
const inMedia = (media, sel) => bySelector(blocks.filter((b) => b.sel === media)
  .flatMap((b) => [...b.body.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, s, body]) => ({ sel: s.trim(), body }))))
  .get(sel) ?? {};

// Each kind's shape, by the stylesheet: the boss and other people's peers are agents, circles
// like your own peers; a machine's mark is a screen on its stand.
const shape = (k) => {
  const f = { ...rule(".avatar-face"), ...rule(`.avatar[data-kind="${k}"] .avatar-face`) };
  if (f["clip-path"] === "polygon(50% 0, 93.3% 25%, 93.3% 75%, 50% 100%, 6.7% 75%, 6.7% 25%)") return "hexagon";
  if (rule(`.avatar[data-kind="${k}"]::after`)["border-top"]) return `screen with ${f["border-radius"]} corners on its stand`;
  return { "50%": "circle", "28%": "rounded square" }[f["border-radius"]] ?? f["border-radius"];
};
assert.deepEqual(Object.fromEntries(["agent", "boss", "other", "worker", "factory", "squad", "machine"].map((k) => [k, shape(k)])), {
  agent: "circle", boss: "circle", other: "circle", worker: "hexagon", factory: "hexagon", squad: "rounded square",
  machine: "screen with 3px corners on its stand",
});

// Each kind but your own peers' has a corner badge with its glyph, decorative, and says what it
// is in words: its tooltip, and what screen readers read in place of the picture.
const words = { boss: "boss", other: "another person's peer", worker: "digital worker", factory: "custom agent", squad: "squad" };
assert.deepEqual(Object.keys(avatars.marks).sort(), Object.keys(words).sort());
assert.equal(new Set(Object.values(avatars.marks)).size, 5, "each kind its own glyph");
for (const [k, text] of Object.entries(words)) {
  const a = avatar({ key: `the key of a ${k}`, kind: k }, true);
  assert.deepEqual(a.children.map((c) => c.attrs.class), ["avatar-face", "avatar-mark", "visually-hidden", "presence on"], k);
  const badge = part(a, "avatar-mark");
  assert.equal(badge.attrs["aria-hidden"], "true", k);
  const [glyph] = badge.children;
  assert.deepEqual([glyph.tag, glyph.attrs.viewBox, glyph.children[0].attrs.d, glyph.children[0].attrs["fill-rule"]],
    ["svg", "0 0 12 12", avatars.marks[k], "evenodd"], k);
  assert.equal(part(a, "avatar-face").attrs["aria-hidden"], "true", `${k}: the picture is decorative`);
  assert.deepEqual([a.attrs["aria-hidden"], a.attrs.title, said(a)], [undefined, text, text], `${k}: its words, and only them`);
}

// The badge takes the theme's colors: its glyph meets 3:1 on it (WCAG 1.4.11) in the light
// theme, the dark theme and the system's dark theme.
const themes = {
  light: rule(":root"),
  dark: { ...rule(":root"), ...rule(':root[data-theme="dark"]') },
  "dark by the system": { ...rule(":root"), ...inMedia("@media (prefers-color-scheme: dark)", ":root:not([data-theme])") },
};
const rgb = (value, tokens) => {
  let v = value;
  for (let i = 0; i < 5 && v?.startsWith("var("); i++) v = tokens[v.slice(4, -1)];
  assert.match(v ?? "", /^#[0-9a-f]{6}$/i, `${value} is a theme color`);
  return v.slice(1).match(/../g).map((x) => parseInt(x, 16) / 255);
};
const luminance = (c) => c.map((x) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4))
  .reduce((sum, x, i) => sum + x * [0.2126, 0.7152, 0.0722][i], 0);
const ratio = (a, b) => {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};
const badge = rule(".avatar-mark");
assert.equal(rule(".avatar-mark svg").fill, "currentColor", "the glyph is the badge's color");
for (const k of Object.keys(words)) {
  const glyph = rule(`.avatar[data-kind="${k}"] .avatar-mark`).color ?? badge.color;
  for (const [theme, tokens] of Object.entries(themes)) {
    const r = ratio(rgb(glyph, tokens), rgb(badge.background, tokens));
    assert.ok(r >= 3, `${theme}: a ${k}'s glyph is ${glyph} on ${badge.background}, ${r.toFixed(2)}:1, needs 3:1`);
  }
}
assert.notDeepEqual(rgb(badge.background, themes.light), rgb(badge.background, themes.dark), "the dark theme's own badge");
// In forced colors, the system's colors: the badge on the canvas with its edge, its glyph and
// the face in the text's color, the machine's stand too.
const forced = (sel) => inMedia("@media (forced-colors: active)", sel);
assert.deepEqual(forced(".avatar-mark"), { background: "Canvas", color: "CanvasText", border: "1px solid CanvasText" });
assert.deepEqual([forced(".avatar-face").background, forced(".avatar-face svg").fill], ["CanvasText", "Canvas"]);
assert.equal(forced('.avatar[data-kind="machine"]::after')["border-top-color"], "CanvasText");

// The 18 px small avatar leaves the badge out, where it wouldn't be legible: its words keep its
// kind.
assert.deepEqual([rule(".avatar.small").width, rule(".avatar.small").height], ["18px", "18px"]);
const small = avatar({ key: "squad:devs", kind: "squad" }, true, "small");
assert.deepEqual(small.children.map((c) => c.attrs.class), ["avatar-face", "visually-hidden", "presence on"]);
assert.deepEqual([small.attrs.title, said(small)], ["squad", "squad"]);
assert.deepEqual(avatar({ key: "a worker", kind: "worker" }, false, "small").children.map((c) => c.attrs.class),
  ["avatar-face", "visually-hidden", "presence"]);

// What each agent is, only from what this agent knows. On a boss with two digital workers (one
// connected), peers of its own (one on its machine) and other people's peers: another person's
// is named by the account it proved, else the one typed for it, whatever else it is.
const id = (n) => crypto.createHash("sha256").update(`agent ${n}`).digest("hex");
const [boss, worker1, worker2, devbox, office, carol, carolsWorker, dave, erin, release, impostor] =
  ["boss", "worker1", "worker2", "devbox", "office", "carol", "carolsWorker", "dave", "erin", "release", "impostor"].map(id);
const cloudPc = "0c6e7a52-6a0e-4d3c-9a51-5b1f3f0a1e01";
const devboxPc = "7d2b91c4-1f7e-4b0a-8c3e-0a9d6f2b5c02";
const carolsPc = "5b1f3f0a-9a51-4d3c-6a0e-0c6e7a521e01";
const on = (machine) => ({ id: machine, tasks_running: 0, checks_running: 0, checks_waiting: 0 });
const onBoss = () => {
  Object.assign(page.state, {
    me: { id: boss, name: "boss", machine: cloudPc },
    peers: [
      { id: worker1, name: "worker1", owner: "boss", can_control: true, machine: on(cloudPc) },
      { id: devbox, name: "belton-devbox", can_control: true, machine: on(devboxPc) },
      { id: office, name: "belton-devbox-office", machine: on(cloudPc) },
      { id: carol, name: "carol-box", machine: on(carolsPc) },
      { id: carolsWorker, name: "carol-helper", owner: "carol", machine: on(carolsPc) },
    ],
    trusted: [
      { id: worker1, name: "worker1", own_peer: true },
      { id: worker2, name: "worker2", own_peer: true },
      { id: devbox, name: "belton-devbox", own_peer: true },
      { id: office, name: "belton-devbox-office", own_peer: true },
      { id: carol, name: "carol-box", own_peer: false, github: "carol-typed", proven: { host: "github.com", login: "carol" } },
      { id: carolsWorker, name: "carol-helper", own_peer: false },
      { id: dave, name: "dave", own_peer: false },
      { id: erin, name: "erin", other_person: true, own_peer: false, github: " @github.com/erin-gh " },
    ],
  });
  Object.assign(page.workerState, { owner: null, profile: "boss", list: [{ id: worker1, name: "worker1" }, { id: worker2, name: "worker2" }] });
};
const what = (who) => {
  const a = avatar({ id: who });
  return [a.attrs["data-kind"], a.attrs.title ?? null];
};
const kinds = (ids) => Object.fromEntries(Object.entries(ids).map(([name, who]) => [name, what(who)]));
onBoss();
assert.deepEqual(kinds({ boss, worker1, worker2, devbox, office, carol, carolsWorker, dave, erin }), {
  boss: ["boss", "boss"],
  worker1: ["worker", "digital worker of boss"],
  worker2: ["worker", "digital worker of boss"],
  devbox: ["agent", null],
  office: ["agent", null],
  carol: ["other", "carol's peer"],
  carolsWorker: ["other", "another person's peer"],
  dave: ["other", "another person's peer"],
  erin: ["other", "erin-gh's peer"],
});
// On worker1, a digital worker: itself, and the boss its profile names, by its key.
const onWorker = () => {
  Object.assign(page.state, {
    me: { id: worker1, name: "worker1", boss, machine: cloudPc },
    peers: [{ id: boss, name: "boss", machine: on(cloudPc) }, { id: office, name: "belton-devbox-office", machine: on(cloudPc) }],
    trusted: [{ id: boss, name: "boss", can_control: true, own_peer: true }, { id: office, name: "belton-devbox-office", own_peer: true }],
  });
  Object.assign(page.workerState, { owner: "boss", profile: "worker1", list: [] });
};
onWorker();
assert.deepEqual(kinds({ worker1, boss, office }), {
  worker1: ["worker", "digital worker of boss"], boss: ["boss", "boss"], office: ["agent", null],
});
page.workerState.owner = null;
assert.deepEqual(what(worker1), ["worker", "digital worker of boss"], "before its digital workers load, by its boss's key");
// On a devbox, the peers its allowlist lets control it or upgrade it are its bosses.
const onDevbox = () => {
  Object.assign(page.state, {
    me: { id: devbox, name: "belton-devbox", machine: devboxPc },
    peers: [{ id: boss, name: "boss", machine: on(cloudPc) }, { id: impostor, name: "boss", machine: on(carolsPc) }],
    trusted: [
      { id: boss, name: "boss", can_control: true, own_peer: true },
      { id: release, name: "release", can_upgrade: true, own_peer: true },
      { id: impostor, name: "boss", own_peer: true },
    ],
  });
  Object.assign(page.workerState, { owner: null, profile: "belton-devbox", list: [] });
};
onDevbox();
assert.deepEqual(kinds({ devbox, boss, release }), { devbox: ["agent", null], boss: ["boss", "boss"], release: ["boss", "boss"] });

// A name a peer gives itself changes neither what it is nor its picture: one named as the boss
// isn't the boss, and a peer renamed is what it was and looks as it did.
assert.deepEqual(what(impostor), ["agent", null], "named boss, but nothing this agent knows makes it one");
assert.notEqual(look(avatar({ id: impostor })), look(avatar({ id: boss })));
for (const scene of [onBoss, onWorker, onDevbox]) {
  scene();
  const all = [boss, worker1, worker2, devbox, office, carol, carolsWorker, dave, erin, release, impostor];
  const before = all.map((who) => [what(who), look(avatar({ id: who }))]);
  for (const p of [...page.state.peers, ...page.state.trusted]) p.name = "boss";
  page.state.me.name = "worker1";
  assert.deepEqual(all.map((who) => [what(who), look(avatar({ id: who }))]), before, scene.name);
}

// A machine's mark: drawn from the machine id its agents report, the same for the same id and
// another for another, never the avatar of an agent of that key; decorative, its tooltip names
// the machine and who else is on it; none without an id.
const uuid = (n) => crypto.createHash("sha256").update(`machine ${n}`).digest("hex")
  .replace(/^(.{8})(.{4})(.{4})(.{4})(.{12}).*$/, "$1-$2-$3-$4-$5");
const machines = Array.from({ length: 64 }, (_, n) => uuid(n));
assert.equal(look(machineMark(cloudPc)), look(machineMark(cloudPc)), "the same id, the same mark");
assert.equal(new Set(machines.map((m) => look(machineMark(m)))).size, machines.length, "each id its own");
assert.notEqual(look(machineMark(cloudPc)), look(avatar({ key: cloudPc })));
const mark = machineMark(cloudPc, "same machine as boss (this agent)");
assert.deepEqual([mark.attrs.class, mark.attrs["data-kind"], mark.attrs["aria-hidden"], mark.attrs.title],
  ["avatar", "machine", "true", "Machine 0c6e7a52 · same machine as boss (this agent)"]);
assert.deepEqual([part(mark, "avatar-mark"), said(mark)], [undefined, ""], "the words beside it say who is on it");
assert.deepEqual([machineMark(undefined), machineMark(""), machineMark({ id: cloudPc })], [null, null, null]);
// Who else is on a machine, by the id each agent reports, this agent first: a name puts no agent
// on a machine, nor takes one off it.
onBoss();
assert.equal(sameMachineAs(cloudPc, worker1), "same machine as boss (this agent), belton-devbox-office");
assert.equal(sameMachineAs(cloudPc, boss), "same machine as worker1, belton-devbox-office");
assert.deepEqual([sameMachineAs(devboxPc, devbox), sameMachineAs(undefined, carol)], [null, null]);
page.state.peers.find((p) => p.id === carol).name = "worker1";
page.state.peers.find((p) => p.id === office).name = "carol-box";
assert.equal(sameMachineAs(cloudPc, worker1), "same machine as boss (this agent), carol-box");
assert.equal(sameMachineAs(carolsPc, carol), "same machine as carol-helper");

// This agent beside its name: its avatar with its mark, then its machine's mark, whose tooltip
// says who else is on it; and that avatar with its mark as the tab's icon, so a boss's tab
// stands apart from a worker's and a devbox's.
const icon = () => decodeURIComponent(elements["#favicon"].href.replace("data:image/svg+xml,", ""));
const marksOn = (svg) => Object.keys(avatars.marks).filter((k) => svg.includes(`d="${avatars.marks[k]}"`));
const header = () => {
  renderMeAvatar();
  assert.ok(elements["#favicon"].href.startsWith("data:image/svg+xml,"));
  const [me] = elements["#me-avatar"].children;
  assert.ok(icon().includes(`d="${avatars.glyph(avatars.design(page.state.me.id).cells)}"`), "its own pattern");
  const machine = elements["#me-machine"];
  if (!machine.hidden) {
    // Nothing beside it says who shares the machine: screen readers read its tooltip's words.
    const [m] = machine.children;
    assert.deepEqual([m.attrs["aria-hidden"], said(m)], [undefined, m.attrs.title], "the header's machine says it");
  }
  return {
    kind: me.attrs["data-kind"], words: me.attrs.title ?? null, marks: marksOn(icon()),
    shape: /<polygon /.test(icon()) ? "hexagon" : /<circle cx="4" cy="4" r="4"/.test(icon()) ? "circle" : null,
    machine: machine.hidden ? null : machine.children[0].attrs.title,
  };
};
onBoss();
assert.deepEqual(header(), {
  kind: "boss", words: "boss", marks: ["boss"], shape: "circle",
  machine: "Machine 0c6e7a52 · same machine as worker1, belton-devbox-office",
});
assert.equal(look(elements["#me-machine"].children[0]), look(machineMark(cloudPc)), "the mark of its machine");
onWorker();
assert.deepEqual(header(), {
  kind: "worker", words: "digital worker of boss", marks: ["worker"], shape: "hexagon",
  machine: "Machine 0c6e7a52 · same machine as boss, belton-devbox-office",
});
onDevbox();
assert.deepEqual(header(), {
  kind: "agent", words: null, marks: [], shape: "circle", machine: "Machine 7d2b91c4",
});
// A devbox without digital workers is a boss once a connected peer lets it control it.
page.state.peers[1].can_control = true;
assert.deepEqual([header().kind, header().marks], ["boss", ["boss"]]);
// An agent that reports no machine (an older one) has no machine's mark.
page.state.me.machine = undefined;
assert.equal(header().machine, null);
assert.deepEqual(elements["#me-machine"].children, []);

console.log("ok: avatars are unique per key, mirrored, two near hues, shaped and marked by kind from what this agent "
  + "knows, in words too; machines' marks; and the tab's icon");
