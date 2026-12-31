// Cases for the agent link read by a signed-out tab (ui/link.js):
// the whole link or its #t=… part, spaces around it ignored, gives its token; a link for
// another agent, and text without a token, are refused in words. tests/ui.rs runs this with
// node.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const code = fs.readFileSync(path.join(__dirname, "..", "ui", "link.js"), "utf8");
const { linkToken } = vm.runInThisContext(`${code}\n;({ linkToken })`);

// The page's address, as the agent prints its link: http://127.0.0.1:<port>/#t=<token>.
const here = "http://127.0.0.1:7421/";
const token = "0123456789abcdef0123456789abcdef";

// The whole link, or its #t=… part alone, and either with spaces around it.
assert.deepStrictEqual(linkToken(`http://127.0.0.1:7421/#t=${token}`, here), { token });
assert.deepStrictEqual(linkToken(`#t=${token}`, here), { token });
assert.deepStrictEqual(linkToken(`  http://127.0.0.1:7421/#t=${token} \n`, here), { token });
assert.deepStrictEqual(linkToken(`\t#t=${token}  `, here), { token });
// The page's own address may carry a path or an old hash: the pasted link's token counts.
assert.deepStrictEqual(linkToken(`#t=${token}`, "http://127.0.0.1:7421/?x#t=old"), { token });

// A link for another agent: another port, or another host, refused with its address.
assert.deepStrictEqual(linkToken(`http://127.0.0.1:7422/#t=${token}`, here), {
  error: "That link is for another agent (127.0.0.1:7422): open it in its own tab.",
});
assert.deepStrictEqual(linkToken(`http://192.168.1.20:7421/#t=${token}`, here), {
  error: "That link is for another agent (192.168.1.20:7421): open it in its own tab.",
});

// Text without a token: no t=, an empty t=, nothing at all, a bare token, another scheme.
const notALink = { error: "That isn't an agent's link: it ends with #t=…" };
assert.deepStrictEqual(linkToken("http://127.0.0.1:7421/", here), notALink);
assert.deepStrictEqual(linkToken("http://127.0.0.1:7421/#s=abc", here), notALink);
assert.deepStrictEqual(linkToken("http://127.0.0.1:7421/#t=", here), notALink);
assert.deepStrictEqual(linkToken("#t=", here), notALink);
assert.deepStrictEqual(linkToken("   ", here), notALink);
assert.deepStrictEqual(linkToken("", here), notALink);
assert.deepStrictEqual(linkToken(token, here), notALink);
assert.deepStrictEqual(linkToken(`javascript:alert(1)//#t=${token}`, here), notALink);

// Run the same exchange that the startup and the banner use, with a stub browser.
async function sessionCases() {
  const stored = new Map();
  const session = "a1".repeat(32);
  const calls = [];
  let reply = { ok: true, json: async () => ({ session }) };
  const exchangeLink = vm.runInNewContext(`${code}; exchangeLink`, {
    sessionStorage: {
      setItem: (key, value) => stored.set(key, value),
    },
    fetch: async (target, options) => {
      calls.push([target, options.method, options.headers.Authorization]);
      assert.strictEqual(options.redirect, "error");
      return reply;
    },
  });
  assert.strictEqual(await exchangeLink(token), session);
  assert.deepStrictEqual(calls, [["/api/session", "POST", `Bearer ${token}`]]);
  assert.deepStrictEqual([...stored], [["proofkin-ui-session", session]]);

  reply = { ok: false, status: 401, json: async () => ({ error: "Link expired" }) };
  await assert.rejects(() => exchangeLink(token), { status: 401, message: "Link expired" });
  assert.deepStrictEqual([...stored], [["proofkin-ui-session", session]], "keep a prior sign-in");
  console.log("ok: pasted links and session exchange");
}
sessionCases().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
