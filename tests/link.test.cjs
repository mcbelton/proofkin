// Cases for the link pasted in the banner of a page whose link stopped working (ui/link.js):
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

console.log("ok: pasted links");
