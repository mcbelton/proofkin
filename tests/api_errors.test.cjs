// The page's requests (api() in ui/app.js): one that no answer came back to says the page can't
// reach the agent, not the browser's "Failed to fetch"; one the page cancelled stays cancelled.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2] ?? path.join(__dirname, "..", "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const constant = (name) => `const ${name} = ${app.split(`const ${name} = `)[1].split(eol)[0]}`;
const api = `async function api(${app.split("async function api(")[1].split(`${eol}}`)[0]}${eol}}`;

let answer = () => {};
const page = vm.createContext({
  signIn: Promise.resolve(), authLost: false, token: "token", showAuthError() {},
  fetch: async () => answer(),
});
vm.runInContext([constant("SESSION_ENDED"), constant("UNREACHABLE"), api].join(eol), page);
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
