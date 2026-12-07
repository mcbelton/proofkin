// The page's requests (api() in ui/app.js): one that no answer came back to says the page can't
// reach the agent, not the browser's "Failed to fetch"; one the page cancelled stays cancelled.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

let answer = () => {};
const page = loadApp({
  signIn: Promise.resolve(), authLost: false, token: "token",
  fetch: async () => answer(),
}, statement("const SESSION_ENDED"), statement("const UNREACHABLE"));
page.showAuthError = () => {};
const unreachable = vm.runInContext("UNREACHABLE", page);

(async () => {
  answer = () => { throw new TypeError("Failed to fetch"); };
  await assert.rejects(page.api("/api/workiq"), (err) => {
    assert.equal(err.message, unreachable);
    assert.match(err.message, /^Can't reach this agent/);
    return true;
  });

  answer = () => { throw new DOMException("The operation was aborted.", "AbortError"); };
  await assert.rejects(page.api("/api/chat/context-preview"), { name: "AbortError" });

  console.log("ok: the page says when it can't reach the agent, and cancelled requests stay cancelled");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
