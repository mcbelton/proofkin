// Cases for the Remote access (Dev Tunnel) card on the Settings page (ui/tunnel.js, #1090), run
// by tests/ui.rs. The card loads from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's el, $ and confirmDialog, and an API that records each
// request and answers as the agent would, so each case sees what the card shows in each state
// and what each of its buttons sends.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="card setting" aria-labelledby="setting-tunnel-h"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}`);
  const { status = 200, body } = await answer(`${method} ${p}`);
  if (status >= 400) {
    const err = new Error(body.error);
    err.body = body;
    throw err;
  }
  return JSON.parse(JSON.stringify(body));
}

const toasts = [];
const copied = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console, api,
  toast: (text, kind) => toasts.push({ text, kind }),
  copy: async (text, what) => copied.push({ text, what }),
  stamp: (ms) => `at ${ms}`,
});
vm.runInContext(read("tunnel.js"), sandbox, { filename: "tunnel.js" });
const T = vm.runInContext("({ loadTunnel, onTunnelEvent, tunnelSummary, tunnelState })", sandbox);

// ---------- helpers ----------
const card = $('[data-setting="tunnel"]');
const box = $("#tunnel");
const clean = (text) => text.replace(/\s+/g, " ").trim();
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const said = () => words(box);
const tick = () => new Promise((resolve) => setImmediate(resolve));
const buttons = () => box.querySelectorAll("button[data-tunnel-action]").map((b) => b.getAttribute("data-tunnel-action"));
const button = (name) => box.querySelector(`button[data-tunnel-action="${name}"]`);
// A button busy while a request runs (#2670): aria-disabled, never disabled.
const busy = (b) => b.getAttribute("aria-disabled") === "true" && !b.disabled;
const commands = () => box.querySelectorAll(".tunnel-command code").map((c) => c.textContent);
function confirmWith(yes) {
  const dialog = $("#confirm-dialog");
  assert.ok(dialog.open, "a confirmation is asked");
  if (yes) dialog.returnValue = "ok";
  dialog.close();
}
/// Clicks the button of action `name` and answers its request when `release` is called, so a
/// case sees the card while the request runs.
function held(name) {
  let release;
  const pending = new Promise((resolve) => { release = resolve; });
  answer = () => pending;
  const clicked = fire(button(name), "click");
  return { clicked, release: (value) => release(value) };
}

const base = {
  profile: "boss", ready: "ready", login: "alice", why: null,
  install: "winget install Microsoft.devtunnel", sign_in: "devtunnel user login -g",
  docs: "https://learn.microsoft.com/azure/developer/dev-tunnels/get-started", missing: [],
  port: 7420, fixed_port: true, tunnel: null, hosted: false, hosting: { running: false, restarts: 0 }, check: null,
  log: "C:/home/boss/devtunnel-host.log",
};
const tunnel = { id: "quiet-lake-1.euw", host: "quiet-lake-1-7420.euw.devtunnels.ms", url: "https://quiet-lake-1-7420.euw.devtunnels.ms/", port: 7420, on: false, host_allowed: true };
const parts = (stream) => [
  { name: "page", label: "The page loads", ok: true, detail: "200 from the web UI" },
  { name: "sign-in", label: "The API asks for a sign-in", ok: true, detail: "401 without one" },
  { name: "mcp", label: "MCP is refused", ok: true, detail: "403" },
  { name: "stream", label: "A live stream opens and carries an event", ok: stream, detail: stream ? "the event came through" : "no answer in 10 seconds" },
];
const healthy = {
  ...base, tunnel: { ...tunnel, on: true }, hosted: true, hosting: { running: true, since_ms: 1000, restarts: 0 },
  check: { at_ms: 2000, id: tunnel.id, host: tunnel.host, parts: parts(true), ok: true, wedged: false },
};

(async () => {
  // The card's markup: named by its heading, with a place for errors read out as they come.
  assert.equal(card.getAttribute("aria-labelledby"), "setting-tunnel-h");
  assert.equal(clean($("#setting-tunnel-h").textContent), "Remote access (Dev Tunnel)");
  assert.equal($("#tunnel-error").getAttribute("role"), "alert");
  assert.match($("#tunnel-error").className, /\bform-error\b/);

  // Before the agent heard from the devtunnel CLI: it says it checks, and offers nothing yet.
  answer = () => ({ body: { ...base, ready: "checking", login: null, state_at_ms: null, state_refreshing: true } });
  await T.loadTunnel();
  assert.deepEqual(requests.splice(0), ["GET /api/tunnel"]);
  assert.equal(said(), "Checking the devtunnel CLI…");
  assert.deepEqual(buttons(), []);

  // Not installed: how to install it and sign in, nothing to set up yet.
  answer = () => ({ body: { ...base, ready: "not-installed", login: null } });
  await T.loadTunnel();
  assert.deepEqual(requests.splice(0), ["GET /api/tunnel"]);
  assert.match(said(), /The devtunnel CLI isn't installed on this computer/);
  assert.deepEqual(commands(), ["winget install Microsoft.devtunnel", "devtunnel user login -g"]);
  assert.match(said(), /Proofkin never signs in for you/);
  assert.equal(box.querySelector("a").getAttribute("rel"), "noopener noreferrer");
  assert.deepEqual(buttons(), ["recheck"], "nothing to set up until it is installed");
  assert.equal(T.tunnelSummary(), "devtunnel not installed");
  await fire(box.querySelector(".tunnel-command button"), "click");
  assert.deepEqual(copied.splice(0), [{ text: "winget install Microsoft.devtunnel", what: "Command" }]);
  // Check again asks the agent to ask the CLI once more.
  answer = () => ({ body: { ...base, ready: "signed-out", login: null, why: "Not logged in." } });
  await fire(box.querySelector('button[data-tunnel-action="recheck"]'), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ["GET /api/tunnel?refresh=1"]);

  // Not signed in: the sign-in command, what devtunnel said, and still nothing to set up.
  assert.match(said(), /The devtunnel CLI isn't signed in/);
  assert.deepEqual(commands(), ["devtunnel user login -g"]);
  assert.match(said(), /It said: Not logged in\./);
  assert.deepEqual(buttons(), ["recheck"]);
  assert.equal(T.tunnelSummary(), "Not signed in to Dev Tunnels");

  // Ready, but the profile has no GitHub app yet: Set up waits for it and says what to run.
  const missing = [{ what: "A GitHub app, for the sign-in at the tunnel's host.", command: "proofkin ui github-app <CLIENT-ID> --profile boss" }];
  answer = () => ({ body: { ...base, missing } });
  await T.loadTunnel();
  requests.length = 0;
  assert.match(said(), /installed and signed in as alice/);
  assert.match(said(), /A GitHub app, for the sign-in at the tunnel's host\./);
  assert.deepEqual(commands(), ["proofkin ui github-app <CLIENT-ID> --profile boss"]);
  assert.deepEqual(buttons(), ["setup"]);
  assert.ok(button("setup").disabled);
  assert.equal(T.tunnelSummary(), "Not set up");

  // Ready: Set up, the one primary button, says what it makes.
  answer = () => ({ body: base });
  await T.loadTunnel();
  requests.length = 0;
  assert.ok(!button("setup").disabled);
  assert.match(button("setup").className, /\bprimary\b/);
  assert.match(said(), /Set up makes a private tunnel \(only you can open it\) to this web UI's port 7420/);
  assert.equal(button("setup").getAttribute("aria-describedby"), "tunnel-setup-hint");
  // A refusal shows in the agent's words, and the card asks again for what is true now.
  const refusal = "Remote access needs the devtunnel CLI signed in: run devtunnel user login -g";
  answer = (key) => (key === "POST /api/tunnel/setup" ? { status: 400, body: { error: refusal } } : { body: base });
  await fire(button("setup"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/tunnel/setup", "GET /api/tunnel"]);
  assert.equal($("#tunnel-error").textContent, refusal);
  assert.ok(!button("setup").disabled, "it can be tried again");
  // While it runs, every button is busy, aria-disabled so that it keeps its focus (#2670), and
  // Set up says so; then the tunnel shows.
  let run = held("setup");
  await tick();
  assert.equal(button("setup").textContent, "Setting up…");
  assert.ok(busy(button("setup")));
  assert.equal($("#tunnel-error").textContent, "", "a new try clears the last error");
  run.release({ body: { ...base, tunnel } });
  await run.clicked;
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/tunnel/setup"]);
  assert.match(toasts.at(-1).text, /Tunnel set up at https:\/\/quiet-lake-1-7420\.euw\.devtunnels\.ms\//);
  assert.match(said(), /Address https:\/\/quiet-lake-1-7420\.euw\.devtunnels\.ms\//);
  assert.match(said(), /quiet-lake-1\.euw · private · forwards port 7420/);
  assert.match(said(), /Host process Stopped/);
  assert.match(said(), /Last check Not checked yet/);
  assert.deepEqual(buttons(), ["remove", "check", "start"]);
  assert.ok(button("check").disabled, "nothing to check while it is stopped");
  assert.match(button("start").className, /\bprimary\b/);
  assert.equal(T.tunnelSummary(), "Stopped");

  // Start: the host process runs, the check passed in every part, and it can stop.
  run = held("start");
  await tick();
  assert.equal(button("start").textContent, "Starting…");
  assert.ok(buttons().every((name) => busy(button(name))));
  run.release({ body: healthy });
  await run.clicked;
  assert.deepEqual(requests.splice(0), ["POST /api/tunnel/start"]);
  assert.equal(toasts.at(-1).text, "Tunnel started and checked");
  assert.match(said(), /Host process Running since at 1000/);
  assert.match(said(), /Last check at 2000: passed/);
  const shownParts = box.querySelectorAll(".tunnel-check li");
  assert.deepEqual(shownParts.map((li) => li.getAttribute("data-part")), ["page", "sign-in", "mcp", "stream"]);
  assert.match(clean(shownParts[3].textContent), /^Passed: A live stream opens and carries an event\. the event came through$/);
  assert.deepEqual(buttons(), ["remove", "check", "stop"], "Replace only for a wedged tunnel");
  assert.equal(T.tunnelSummary(), "Running · healthy");
  assert.match(said(), /output goes to C:\/home\/boss\/devtunnel-host\.log/);
  await fire(box.querySelector('button[aria-label="Copy the tunnel\'s address"]'), "click");
  assert.deepEqual(copied.splice(0), [{ text: tunnel.url, what: "Address" }]);
  // After it stopped on its own, it says when it starts again.
  answer = () => ({ body: { ...healthy, hosting: { running: false, restarts: 1, last_stop: "exit code: 3", next_start_ms: 5000 } } });
  T.onTunnelEvent();
  await tick();
  assert.deepEqual(requests.splice(0), ["GET /api/tunnel"]);
  assert.match(said(), /Stopped on its own \(exit code: 3\); starts again at at 5000/);
  assert.equal(T.tunnelSummary(), "Restarting");

  // Wedged: the page loads but the live stream doesn't; Replace is offered and says why.
  const wedged = { ...healthy, check: { ...healthy.check, parts: parts(false), ok: false, wedged: true } };
  answer = () => ({ body: wedged });
  await fire(button("check"), "click");
  assert.deepEqual(requests.splice(0), ["POST /api/tunnel/check"]);
  assert.equal(toasts.at(-1).text, "The tunnel failed its check");
  assert.match(said(), /Last check at 2000: failed/);
  assert.match(clean(box.querySelector('[data-part="stream"]').textContent), /^Failed: A live stream opens/);
  assert.match(box.querySelector('[data-part="stream"]').className, /warn-text/);
  assert.match(said(), /the Dev Tunnels relay wedged its port/);
  assert.deepEqual(buttons(), ["remove", "replace", "check", "stop"]);
  assert.equal(T.tunnelSummary(), "Running · live stream wedged");
  // Replace asks first, naming the tunnel it deletes and the address that stops answering.
  answer = () => assert.fail("nothing is sent before it is confirmed");
  let clicked = fire(button("replace"), "click");
  await tick();
  assert.equal($("#confirm-h").textContent, "Replace the Dev Tunnel?");
  assert.match($("#confirm-body").textContent, /deletes the tunnel quiet-lake-1\.euw and the web UI stops answering at quiet-lake-1-7420\.euw\.devtunnels\.ms/);
  confirmWith(false);
  await clicked;
  assert.deepEqual(requests.splice(0), []);
  const next = { ...tunnel, id: "brave-hill-2.euw", host: "brave-hill-2-7420.euw.devtunnels.ms", url: "https://brave-hill-2-7420.euw.devtunnels.ms/", on: true };
  answer = () => ({ body: { ...healthy, tunnel: next, check: { ...healthy.check, id: next.id, host: next.host }, replaced: { old_id: tunnel.id, old_host: tunnel.host, url: next.url, warnings: [] } } });
  clicked = fire(button("replace"), "click");
  await tick();
  confirmWith(true);
  await clicked;
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/tunnel/replace"]);
  assert.equal(toasts.at(-1).text, "Tunnel replaced: the web UI now answers at https://brave-hill-2-7420.euw.devtunnels.ms/");
  assert.match(said(), /Address https:\/\/brave-hill-2-7420\.euw\.devtunnels\.ms\//);
  assert.deepEqual(buttons(), ["remove", "check", "stop"]);
  assert.equal(T.tunnelSummary(), "Running · healthy");

  // Remove asks first, naming what it deletes, then the card offers Set up again.
  answer = () => ({ body: base });
  clicked = fire(button("remove"), "click");
  await tick();
  assert.equal($("#confirm-h").textContent, "Remove the Dev Tunnel?");
  assert.match($("#confirm-body").textContent, /stops and deletes the tunnel brave-hill-2\.euw, and the web UI stops answering at brave-hill-2-7420\.euw\.devtunnels\.ms/);
  confirmWith(true);
  await clicked;
  await tick();
  assert.deepEqual(requests.splice(0), ["DELETE /api/tunnel"]);
  assert.deepEqual(buttons(), ["setup"]);

  // Through a tunnel host the agent refuses every action: the card says where to use it, with
  // no buttons, and doesn't ask again on the agent's events.
  answer = () => ({ status: 403, body: { error: "Remote access is set up only on this computer.", remote: true } });
  await T.loadTunnel();
  requests.length = 0;
  assert.match(said(), /Remote access is set up only on this computer: open the web UI at 127\.0\.0\.1/);
  assert.deepEqual(buttons(), []);
  assert.equal(T.tunnelSummary(), "Only on this computer");
  T.onTunnelEvent();
  await tick();
  assert.deepEqual(requests, []);

  // No markup from strings, and no style attributes (the page's CSP blocks them).
  const script = read("tunnel.js");
  assert.doesNotMatch(script, /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: the Remote access card shows not installed, not signed in, ready, running and healthy, and wedged with Replace, and sends each action after a confirmation that names what it deletes");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
