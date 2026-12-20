// The node UI tests' shared loader of the page's script, ui/app/*.js (tests/app-loader.cjs,
// #1293), run by tests/ui.rs:
// - a section of app.js (a peer's Pause button) whose functions call helpers app.js defines
//   elsewhere, outside the section, runs, with no test naming them;
// - a fake defined after the loader (an api that records requests) replaces the page's own,
//   and one defined before it is refused, as the page's own would replace it;
// - every part's functions run in strict mode, as the page's one script does, and a stack names
//   the part's file and the function's line in it;
// - src/ui.rs serves /app.js as exactly the files in ui/app/, in their names' order, the order
//   the loader reads them in;
// - a bare sandbox's stamp() names the day before and after today with app.js's own dayWords
//   (#3358), and a test may still declare its own dayWords, in its code or after the loader.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, document, fire } = require("./fake-page.cjs");
const { app, functions, loadApp, parts, slice, statement } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);

// The page's /app.js: src/ui.rs's concat! of every file in ui/app/, in their names' order.
{
  const ui = fs.readFileSync(path.join(__dirname, "..", "src", "ui.rs"), "utf8");
  const concat = /^const APP_JS: &str = concat!\(([^;]*)\);$/m.exec(ui);
  assert.ok(concat, "src/ui.rs builds APP_JS with concat!");
  const include = /include_str!\("\.\.\/ui\/app\/([^"]+)"\),?/g;
  assert.equal(concat[1].replace(include, "").trim(), "", "concat! has only ui/app/'s files");
  const listed = [...concat[1].matchAll(include)].map((m) => m[1]);
  const files = fs.readdirSync(path.join(__dirname, "..", "ui", "app"));
  assert.deepEqual(listed, [...files].sort(), "concat! lists every file in ui/app/, in their names' order");
  assert.deepEqual(parts.map((part) => part.name), listed, "the loader reads the parts in the same order");
  assert.equal(app, parts.map((part) => part.source).join(""));
  assert.ok(parts[0].source.includes('"use strict";'), "the first part makes the whole script strict");
  console.log(`ok: src/ui.rs serves /app.js as the ${listed.length} files in ui/app/, in their names' order`);
}

(async () => {
  const section = slice("const peerPausePending = new Set();", "const availabilityPending = new Set();");
  // The helpers the section calls that app.js declares outside it: found, not named here.
  const declaredHere = new Set([...section.matchAll(/^(?:async\s+)?function\s+([\w$]+)/gm)].map((m) => m[1]));
  const called = (name) => new RegExp(`(?<![\\w$.])${name.replace(/\$/g, "\\$")}\\(`).test(section);
  const outside = [...functions.keys()].filter((name) => !declaredHere.has(name) && called(name));
  assert.ok(outside.length >= 2, `the section calls helpers app.js declares outside it: ${outside}`);

  const sandbox = { document, Node, console };
  loadApp(sandbox, statement("const state ="), section);
  const requests = [];
  let renders = 0;
  Object.assign(sandbox, {
    api: async (url, { method, body }) => {
      requests.push({ url, method, body: JSON.parse(body) });
      return { paused: false };
    },
    renderPeers: () => {
      renders += 1;
    },
  });
  const peer = { id: "p1", name: "carol", paused: true };
  vm.runInContext("state", sandbox).peers.push(peer);

  const button = vm.runInContext("peerPauseButton", sandbox)(peer, true);
  assert.equal(button.textContent, "Resume");
  assert.equal(button.getAttribute("aria-label"), "Resume carol for this agent");
  document.body.append(button);
  await fire(button, "click");
  assert.deepEqual(requests, [{ url: "/api/trust/p1/pause", method: "PUT", body: { paused: false } }]);
  assert.equal(renders, 2, "the fake renderPeers drew the peers while it saved and after");
  assert.equal(peer.paused, false);
  assert.equal(document.activeElement, button, "focus went back to the button (app.js's focusLost)");

  assert.throws(() => loadApp({ document, api: async () => ({}) }), /define the fakes of app\.js's api after loadApp/);

  // Every part's functions are strict, as under the first part's "use strict" on the page; a
  // stack names the part's file and the function's line there.
  // Its timers never fire: every function is called with nothing, and none may run on after.
  const bare = loadApp({ setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {} });
  for (const part of parts) {
    const own = [...functions.keys()].filter((name) => part.source.includes(functions.get(name)));
    assert.ok(own.length > 0, `${part.name} declares functions`);
    for (const name of own) {
      assert.throws(() => vm.runInContext(name, bare).caller, /strict mode functions/, `${part.name}'s ${name} is strict`);
    }
    const frame = own.filter((name) => /^function\s/.test(functions.get(name))).map((name) => {
      try {
        vm.runInContext(name, bare)();
      } catch (err) {
        const at = String(err.stack).split(eol).find((line) => line.trim().startsWith(`at ${name} (`));
        return at && { name, at: /\((.+):(\d+):\d+\)$/.exec(at) };
      }
      return null;
    }).find(Boolean);
    assert.ok(frame, `a function of ${part.name} throws when called with nothing`);
    const source = functions.get(frame.name);
    const first = part.source.slice(0, part.source.indexOf(source)).split(eol).length;
    const line = Number(frame.at[2]);
    assert.equal(frame.at[1], part.file, `${frame.name}'s stack names its part`);
    assert.ok(line >= first && line < first + source.split(eol).length, `${frame.name}'s stack names its line in ${part.name}: ${line}`);
  }

  // Every sandbox has app.js's own dayWords, so stamp() names the day before or after today at
  // any hour (#3358), and a test may still declare its own dayWords, in its code or later.
  const noon = (offset) => {
    const now = new Date();
    return new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset, 12).getTime();
  };
  const word = (n) => {
    const w = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" }).format(n, "day");
    return `${w.charAt(0).toLocaleUpperCase()}${w.slice(1)}, `;
  };
  const plain = loadApp({});
  const stamp = vm.runInContext("stamp", plain);
  assert.ok(stamp(noon(-1)).startsWith(word(-1)), `a bare sandbox's stamp() names yesterday: ${stamp(noon(-1))}`);
  assert.ok(stamp(noon(1)).startsWith(word(1)), `a bare sandbox's stamp() names tomorrow: ${stamp(noon(1))}`);
  const fake = "const dayWords = { format: (n) => `day ${n}` };";
  const declared = loadApp({}, fake);
  assert.equal(vm.runInContext("stamp", declared)(noon(-1)).split(",")[0], "Day -1", "the test's own const dayWords is the one stamp() uses");
  const later = loadApp({});
  vm.runInContext(fake, later);
  assert.equal(vm.runInContext("stamp", later)(noon(1)).split(",")[0], "Day 1", "a later top-level const dayWords replaces app.js's");
  const given = loadApp({ dayWords: { format: () => "given" } });
  assert.equal(vm.runInContext("stamp", given)(noon(-1)).split(",")[0], "Given", "a sandbox's own dayWords is kept");

  console.log(`ok: a section of app.js runs with ${outside.length} helpers it calls from outside it, `
    + "and fakes defined after the loader replace the page's own; "
    + `the ${parts.length} parts' functions are strict and their stacks name their files' lines; `
    + "stamp() names yesterday and tomorrow in a bare sandbox, and a test may declare its own dayWords");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
