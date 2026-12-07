// The node UI tests' shared loader of ui/app.js (tests/app-loader.cjs, #1293), run by
// tests/ui.rs:
// - a section of app.js (a peer's Pause button) whose functions call helpers app.js defines
//   elsewhere, outside the section, runs, with no test naming them;
// - a fake defined after the loader (an api that records requests) replaces the page's own,
//   and one defined before it is refused, as the page's own would replace it.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { Node, document, fire } = require("./fake-page.cjs");
const { functions, loadApp, slice, statement } = require("./app-loader.cjs");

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

  console.log(`ok: a section of app.js runs with ${outside.length} helpers it calls from outside it, `
    + "and fakes defined after the loader replace the page's own");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
