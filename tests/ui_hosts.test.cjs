// Settings › Remote access (Web UI hosts) says how the UI is protected and, while the profile
// allows other host names (proofkin ui hosts add), shows each with Remove (ui/app.js renderMe).
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const element = () => ({
  children: [], dataset: {},
  append(...children) { this.children.push(...children); },
  replaceChildren() { this.children = []; },
  setAttribute() {},
  querySelector() { return element(); },
});
const selectors = new Map();
const $ = (name) => {
  if (!selectors.has(name)) selectors.set(name, element());
  return selectors.get(name);
};
const tunnel = "abc123-7420.usw2.devtunnels.ms";
const state = { me: { profile: "boss", name: "boss", providers: [], ui_hosts: [] } };
const calls = { api: [], toasts: [], confirms: [] };
let confirmAnswer = true;
let apiReply = null;
const context = Object.assign(loadApp({}), {
  $, state, document: {}, encodeURIComponent,
  el: (tag, attrs, ...children) => ({ tag, attrs: attrs ?? {}, children: children.flat().filter(Boolean) }),
  renderMeAvatar() {}, providerLabel: (p) => p, savingPause: false, changeAgentPause() {},
  confirmDialog: async (options) => { calls.confirms.push(options); return confirmAnswer; },
  api: (path, options) => { calls.api.push({ path, method: options?.method }); return apiReply; },
  toast: (text, kind) => calls.toasts.push({ text, kind }),
  focusLost: () => false,
});
const { renderMe } = vm.runInContext(
  `${slice("function renderMe(", "function availabilityNotice(")};({ renderMe })`, context);
const text = (node) => typeof node === "string" ? node
  : [node.attrs?.text, ...(node.children ?? []).map(text)].filter(Boolean).join(" ");
const nodes = (node, found = []) => {
  if (node && typeof node === "object") {
    found.push(node);
    for (const child of node.children ?? []) nodes(child, found);
  }
  return found;
};
const removeButton = (verb = "Remove") => nodes($("#facts-access")).find((n) => n.tag === "button"
  && n.attrs["aria-label"] === `${verb} host ${tunnel}`);
const tick = () => new Promise((resolve) => setImmediate(resolve));

// Without other hosts: this computer only, nothing to remove.
renderMe();
assert.match(text($("#facts-access")), /Web UI Only on this computer \(127\.0\.0\.1\); each tab needs this agent's link/);
assert.equal(removeButton(), undefined);

// An allowed host shows where the card says how the UI is protected, with Remove, and how a tab
// signs in there: with GitHub, unless the host was added to take the link alone.
state.me.ui_hosts = [tunnel];
state.me.ui_github_app = true;
renderMe();
const facts = text($("#facts-access"));
assert.match(facts, /also at these host names, where a tab signs in with GitHub as an account this profile allows/);
assert(facts.includes(`${tunnel} needs a GitHub sign-in Remove`), facts);
assert.match(facts, /Keep a tunnel to it private, and remove its host when you're done/);
state.me.ui_github_app = false;
renderMe();
assert(text($("#facts-access")).includes(`${tunnel} needs a GitHub sign-in, but no GitHub app is set, so nothing opens it yet (proofkin ui github-app)`));
state.me.ui_hosts_link_only = [tunnel];
renderMe();
assert(text($("#facts-access")).includes(`${tunnel} the agent's link alone, no GitHub sign-in`));
state.me.ui_hosts_link_only = [];
state.me.ui_github_app = true;
renderMe();
let button = removeButton();
assert.equal(button.attrs.type, "button");
assert.match(button.attrs.class, /\bdanger\b/);
assert.ok(!button.attrs["aria-disabled"]);
assert.equal(button.attrs.disabled, undefined, "never disabled: it keeps its focus (#2670)");
assert.deepEqual(button.children, ["Remove"]);

(async () => {
  // Cancelled: nothing is removed.
  confirmAnswer = false;
  await button.attrs.onclick();
  assert.equal(calls.confirms.length, 1);
  assert.equal(calls.confirms[0].title, `Remove host ${tunnel}?`);
  assert.equal(calls.confirms[0].confirm, "Remove host");
  assert.equal(calls.confirms[0].danger, true);
  assert.equal(calls.api.length, 0);

  // A request that fails says so and keeps the host, with Remove again.
  confirmAnswer = true;
  apiReply = Promise.reject(new Error("could not save profile.json"));
  apiReply.catch(() => {});
  await removeButton().attrs.onclick();
  assert.deepEqual(calls.api, [{ path: `/api/ui-hosts/${encodeURIComponent(tunnel)}`, method: "DELETE" }]);
  assert.deepEqual(calls.toasts, [{ text: "could not save profile.json", kind: "error" }]);
  assert.deepEqual(state.me.ui_hosts, [tunnel]);
  assert.ok(!removeButton().attrs["aria-disabled"]);

  // While the request runs, the button says so, named so too, and is busy: aria-disabled, so it
  // keeps its focus, and another click does nothing; then the host is gone.
  let answer;
  apiReply = new Promise((resolve) => { answer = resolve; });
  const removing = removeButton().attrs.onclick();
  await tick();
  assert.equal(removeButton(), undefined);
  button = removeButton("Removing");
  assert.equal(button.attrs["aria-disabled"], "true");
  assert.equal(button.attrs["data-busy"], true);
  assert.equal(button.attrs.disabled, undefined);
  assert.deepEqual(button.children, ["Removing…"]);
  await button.attrs.onclick();
  assert.equal(calls.api.length, 2, "a click while it removes sends nothing");
  assert.equal(calls.confirms.length, 3, "nor asks again");
  answer({ ui_hosts: [], ui_hosts_link_only: [] });
  await removing;
  assert.deepEqual(state.me.ui_hosts, []);
  assert.equal(calls.toasts.at(-1).text, `The web UI no longer answers at ${tunnel}`);
  assert.equal(removeButton(), undefined);
  assert.equal(removeButton("Removing"), undefined);
  assert.match(text($("#facts-access")), /Only on this computer \(127\.0\.0\.1\)/);
  console.log("ok: Remote access shows the host names the web UI answers, each with Remove");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
