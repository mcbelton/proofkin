// The page's loads (startSession in ui/app.js): a tab with no session loads nothing and says why
// in its feed alone. Once signed in it loads its panels, and a load that fails says so in a
// toast, except one the sign-in's end stopped: the banner already says the tab is signed out.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2] ?? path.join(__dirname, "..", "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const constant = (name) => `const ${name} = ${app.split(`const ${name} = `)[1].split(eol)[0]}`;
const fn = (head) => `${head}${app.split(head)[1].split(`${eol}}`)[0]}${eol}}`;
const LOADS = {
  loadPlaybooks: "/api/playbooks", loadSkills: "/api/skills", loadGithub: "/api/github",
  loadWorkiq: "/api/workiq", loadTracker: "/api/tracker",
};

// init() leaves the loads to startSession, which makes them only once the tab is signed in.
const init = fn("function init() {");
for (const load of Object.keys(LOADS)) assert.ok(!init.includes(`${load}()`), `init() calls ${load}()`);

function page(token, answer) {
  const seen = { toasts: [], fetched: [], feed: null, connected: 0, stateLoads: 0 };
  const context = vm.createContext({
    signIn: Promise.resolve(null), authLost: false, token,
    fetch: async (url) => { seen.fetched.push(url); return answer(url); },
    toast: (text, kind) => seen.toasts.push({ text, kind }),
    $: (selector) => ({ replaceChildren: (...nodes) => { if (selector === "#feed") seen.feed = nodes; } }),
    el: (tag, attrs, ...children) => ({ tag, text: attrs?.text, children }),
    connectEvents: () => seen.connected++, connectPrivateChat() {},
    loadState: async () => { seen.stateLoads++; },
  });
  vm.runInContext([
    constant("SESSION_ENDED"), constant("UNREACHABLE"), fn("async function api(path, options = {}) {"),
    'function showAuthError() { if (authLost) return; authLost = true; token = ""; }',
    ...Object.entries(LOADS).map(([name, url]) => `async function ${name}() { return api(${JSON.stringify(url)}); }`),
    fn("async function startSession() {"),
  ].join(eol), context);
  return { context, seen };
}
const reply = (status, body) => ({ status, ok: status < 400, statusText: String(status), json: async () => body });
const settle = () => new Promise((resolve) => setImmediate(resolve));
const everyLoad = Object.values(LOADS).sort();

(async () => {
  {
    const { context, seen } = page("", () => assert.fail("a tab with no session sent a request"));
    await context.startSession();
    await settle();
    assert.deepEqual(seen.toasts, []);
    assert.deepEqual(seen.fetched, []);
    assert.equal(seen.connected, 0);
    assert.equal(seen.stateLoads, 0);
    assert.equal(seen.feed[0].children[0].text, "Access token missing");
  }
  {
    // A saved session the agent no longer knows: every load is refused, and only the banner says so.
    const { context, seen } = page("expired", () => reply(401, { error: "unauthorized" }));
    await context.startSession();
    await settle();
    assert.deepEqual(seen.fetched.sort(), everyLoad);
    assert.equal(context.authLost, true);
    assert.deepEqual(seen.toasts, []);
  }
  {
    const { context, seen } = page("live", (url) => url === "/api/github" ? reply(500, { error: "git is not installed" }) : reply(200, {}));
    await context.startSession();
    await settle();
    assert.deepEqual(seen.fetched.sort(), everyLoad);
    assert.deepEqual(seen.toasts, [{ text: "git is not installed", kind: "error" }]);
    assert.equal(seen.connected, 1);
    assert.equal(seen.stateLoads, 1, "the state loads at once, not only once the stream opens");
  }
  console.log("ok: the page loads its panels only once signed in, and a signed-out tab's loads add no toasts");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
