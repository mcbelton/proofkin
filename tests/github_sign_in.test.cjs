// The page a tab sees at an allowed host that needs a GitHub sign-in (#github-signin-banner in
// ui/index.html, startGithubSignIn and the functions after it in ui/app.js), run by tests/ui.rs
// on the small fake page of tests/fake-page.cjs, with the agent's answers played by a fake
// fetch and the 2-second polls by a fake timer.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const app = fs.readFileSync(process.argv[2] ?? path.join(ui, "app.js"), "utf8");
const linkJs = fs.readFileSync(path.join(ui, "link.js"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const take = (name) => {
  const found = new RegExp(`^(?:async )?function ${name}\\([\\s\\S]*?\\r?\\n\\}\\r?\\n`, "m").exec(app);
  assert.ok(found, `app.js defines ${name}`);
  return found[0];
};
const line = (pattern, script = app) => {
  const found = script.split(/\r?\n/).find((l) => pattern.test(l));
  assert.ok(found, `the script has ${pattern}`);
  return found.trim();
};

// Every id on the page is unique: $() finds only the first, so another part's would be lost.
const ids = [...index.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]);
const twice = ids.filter((id, i) => ids.indexOf(id) !== i);
assert.deepEqual(twice, [], "ids used more than once in index.html");

// ---------- the page ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
const timers = [];
const stored = new Map();
let replaced = null;
let authShown = 0;
const sandbox = {
  document, Node, HTMLElement: Element, token: "",
  fetch: async (url, options = {}) => {
    const request = { method: options.method ?? "GET", url, redirect: options.redirect };
    requests.push(request);
    const { status = 200, body, unreachable } = await answer(request);
    if (unreachable) throw new TypeError("Failed to fetch");
    return { ok: status < 400, status, statusText: String(status), json: async () => body };
  },
  setTimeout: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
  clearTimeout: (id) => { if (timers[id - 1]) timers[id - 1].cleared = true; },
  sessionStorage: { setItem: (k, v) => stored.set(k, v), getItem: (k) => stored.get(k) ?? null },
  location: { pathname: "/", replace: (url) => { replaced = url; } },
  // The real one ends a session's page; here, that it was asked to and what it shows.
  showAuthError: () => {
    authShown += 1;
    sandbox.showGithubSignInBanner();
  },
  console,
};
vm.createContext(sandbox);
vm.runInContext([
  line(/^const \$ = /), line(/^const UI_SESSION_KEY = /, linkJs), line(/^const UNREACHABLE = /),
  line(/^let githubHere = /), line(/^let githubFlow = /),
  take("showGithubSignInBanner"),
  ...["showGithubSignIn", "startGithubSignIn", "pollGithubSignIn", "cancelGithubSignIn", "endGithubSignIn"].map(take),
].join("\n"), sandbox, { filename: "app.js" });
mount(index, "section", 'class="session-banner" id="github-signin-banner"');
vm.runInContext(line(/\$\("#github-signin-start"\)\.addEventListener/), sandbox);
vm.runInContext(line(/\$\("#github-signin-cancel"\)\.addEventListener/), sandbox);
// The real showAuthError keeps the banner usable and only shows it at GitHub sign-in hosts.
assert.match(take("showAuthError"), /:not\(#github-signin-banner\)/);
assert.match(take("showAuthError"), /if \(githubHere\) \{\s+showGithubSignInBanner\(\);/);

const banner = $("#github-signin-banner");
const start = $("#github-signin-start");
const cancel = $("#github-signin-cancel");
const code = $("#github-signin-code");
const error = () => $("#github-signin-error").textContent;
const settle = () => new Promise((resolve) => setImmediate(resolve));
/// Runs the poll the page scheduled last, as its timer would after 2 seconds.
async function poll() {
  const timer = timers.at(-1);
  assert.ok(timer && !timer.cleared, "the page waits to ask again");
  assert.equal(timer.ms, 2000);
  timer.cleared = true;
  await timer.fn();
  await settle();
}
const flow = "f".repeat(64);
const session = "a".repeat(64);
const started = {
  flow, user_code: "WDJB-MJHT", verification_uri: "https://github.com/login/device", expires_in: 900, interval: 5,
};

(async () => {
  // Why it asks, and what happens next, before anything is started.
  const said = banner.textContent;
  assert.match(said, /Only its owner's GitHub accounts may use this agent from another device/);
  assert.match(said, /the agent keeps no GitHub token/);
  assert.match(said, /until this tab closes, 12 hours at most/);
  assert.equal(banner.getAttribute("aria-labelledby"), "github-signin-h");
  assert.equal($("#github-signin-h").textContent, "Sign in with GitHub");
  assert.equal($("#github-signin-error").getAttribute("role"), "alert");
  assert.equal($("#github-signin-status").getAttribute("role"), "status");
  // One primary button on the right, Cancel to its left (hidden until a sign-in waits).
  const buttons = $(".github-actions").children;
  assert.deepEqual(buttons.map((b) => b.id), ["github-signin-cancel", "github-signin-start"]);
  for (const b of buttons) assert.equal(b.getAttribute("type"), "button");
  assert.match(start.className, /\bprimary\b/);
  assert.ok(cancel.hidden && code.hidden);
  // The link leaves Proofkin: a new tab, detached, named for where it goes.
  const link = $("#github-signin-verify");
  assert.equal(link.getAttribute("target"), "_blank");
  assert.match(link.getAttribute("rel"), /\bnoopener\b/);
  assert.match(link.getAttribute("aria-label"), /opens GitHub in a new tab/);

  // Without a client ID the banner says why nothing opens the page, in the agent's words.
  const setup = "The web UI at abc needs a GitHub sign-in, and profile 'boss' has no GitHub client ID for it yet.";
  sandbox.showGithubSignIn(setup);
  assert.equal(authShown, 1);
  assert.equal(error(), setup);
  assert.ok(!banner.hidden);
  assert.equal(document.activeElement, start, "focus goes to the sign-in, the only thing to use");
  // Starting it anyway gets the same refusal, under the button, which works again.
  answer = () => ({ status: 403, body: { error: setup, github: true } });
  await fire(start, "click");
  assert.deepEqual(requests.shift(), { method: "POST", url: "/api/sign-in/github", redirect: "error" });
  assert.equal(error(), setup);
  assert.ok(!start.disabled);
  assert.equal(start.textContent, "Sign in with GitHub");

  // An agent the page can't reach says so, not "Failed to fetch".
  answer = () => ({ unreachable: true });
  await fire(start, "click");
  requests.length = 0;
  assert.match(error(), /^Can't reach this agent/);

  // While the agent asks GitHub for a code, the button says so; then the code shows with where
  // to enter it, and focus moves to that link.
  let release;
  answer = () => new Promise((resolve) => { release = () => resolve({ body: started }); });
  const starting = fire(start, "click");
  await settle();
  assert.ok(start.disabled);
  assert.equal(start.textContent, "Starting…");
  assert.equal(error(), "", "a new try clears the last error");
  release();
  await starting;
  requests.length = 0;
  assert.ok(!code.hidden && !cancel.hidden);
  assert.ok($("#github-signin-next").hidden);
  const userCode = $("#github-signin-user-code").textContent;
  assert.equal(userCode, "WDJB-MJHT");
  const warning = code.querySelector("#github-signin-warning");
  assert.ok(warning && !warning.closest("[hidden]"), "the safety warning shows with the code");
  assert.equal(warning.textContent,
    "Enter this code only for a sign-in you started yourself, on this device. "
    + "Anyone who gets you to enter their code at GitHub signs in to this agent as you.");
  assert.ok(code.textContent.indexOf(warning.textContent) < code.textContent.indexOf(userCode),
    "the safety warning comes before the code");
  assert.equal(link.getAttribute("href"), "https://github.com/login/device");
  assert.equal(link.textContent, "github.com/login/device");
  assert.equal(link.getAttribute("aria-label"), "github.com/login/device (opens GitHub in a new tab)");
  assert.equal(link.getAttribute("aria-describedby"), warning.id);
  assert.match(code.textContent, /Approve the sign-in at GitHub\. This page opens by itself/);
  assert.equal($("#github-signin-status").textContent, "Waiting for the code to be entered at GitHub (it works for 15 minutes)…");
  assert.ok(start.disabled);
  assert.equal(start.textContent, "Waiting for GitHub…");
  assert.equal(document.activeElement, link);

  // The page asks the agent every 2 seconds, only at this host's address, until it is entered.
  answer = () => ({ body: { state: "waiting" } });
  await poll();
  assert.deepEqual(requests.shift(), { method: "GET", url: `/api/sign-in/github/${flow}`, redirect: "error" });
  // An answer that didn't come back is asked again.
  answer = () => ({ unreachable: true });
  await poll();
  requests.length = 0;
  assert.ok(!code.hidden);

  // Cancel: the agent stops waiting too, the code goes, and focus is back on the button.
  answer = () => ({ body: { cancelled: true } });
  await fire(cancel, "click");
  await settle();
  assert.deepEqual(requests.shift(), { method: "DELETE", url: `/api/sign-in/github/${flow}`, redirect: "error" });
  assert.ok(code.hidden && cancel.hidden);
  assert.ok(!$("#github-signin-next").hidden);
  assert.equal(error(), "");
  assert.ok(!start.disabled);
  assert.equal(document.activeElement, start);
  assert.ok(timers.at(-1).cleared, "no more polls");

  // An account the owner doesn't allow: the agent's refusal shows, and it can start again.
  answer = () => ({ body: started });
  await fire(start, "click");
  const refusal = "GitHub account @mallory may not use this agent's web UI. Sign in to GitHub as an account its owner allows, and try again.";
  answer = () => ({ status: 403, body: { error: refusal } });
  await poll();
  requests.length = 0;
  assert.equal(error(), refusal);
  assert.ok(code.hidden && !start.disabled);
  assert.equal(document.activeElement, start);
  assert.equal(stored.size, 0);
  assert.equal(replaced, null);

  // An allowed account: the session is kept for this tab only, and the page opens with it.
  answer = () => ({ body: started });
  await fire(start, "click");
  answer = () => ({ body: { state: "signed-in", session, login: "alice" } });
  await poll();
  assert.deepEqual([...stored], [[vm.runInContext("UI_SESSION_KEY", sandbox), session]]);
  assert.equal($("#github-signin-status").textContent, "Signed in as @alice. Opening…");
  assert.equal(replaced, "/");
  console.log("ok: the GitHub sign-in page shows the code, where to enter it and why, and opens once an allowed account signs in");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
