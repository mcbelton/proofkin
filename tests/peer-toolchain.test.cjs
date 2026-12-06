// The Peers list's warning chips for a peer's folders whose Rust toolchain will fail their
// Cargo checks, as its agent measured it, and where its owner finds the fix.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const section = (start, end) => {
  const first = app.indexOf(start);
  const last = app.indexOf(end, first);
  assert(first >= 0 && last > first, start);
  return app.slice(first, last);
};
const code = section("function peerToolchainWarnings(", "/** The peer whose machine limits");
const vmApi = vm.runInNewContext(
  `${code};({ peerToolchainWarnings })`,
  { el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }) },
);
const chips = (peer) => JSON.parse(JSON.stringify(vmApi.peerToolchainWarnings(peer) ?? null));

// A folder whose Rust is too old: a warning chip in the boss's words, then the fix's place.
const line = chips({
  name: "bob",
  toolchain_warnings: [
    { share: "app", text: "Rust 1.93.1, needs 1.94: its clippy and test checks will fail" },
    { share: "cli", text: "Rust 1.95.0 without clippy: its clippy check will fail" },
  ],
});
assert.equal(line.attrs.class, "peer-toolchain");
const [badges, hint] = line.children;
assert.deepEqual(badges.children.map((b) => [b.tag, b.attrs.class, b.attrs.text]), [
  ["span", "badge warn", "app: Rust 1.93.1, needs 1.94: its clippy and test checks will fail"],
  ["span", "badge warn", "cli: Rust 1.95.0 without clippy: its clippy check will fail"],
]);
assert.equal(hint.attrs.class, "muted small");
assert.match(hint.attrs.text, /proofkin doctor --profile <its profile> names the fix/);
// Text only, never markup, and no style attributes.
for (const node of [line, badges, ...badges.children, hint]) {
  assert.equal(node.attrs.innerHTML, undefined);
  assert.equal(node.attrs.style, undefined);
}

// Nothing for a peer whose folders' toolchains pass, or an older peer that reports none.
assert.equal(chips({ name: "carol", toolchain_warnings: [] }), null);
assert.equal(chips({ name: "dave" }), null);

// Each connected peer's row shows them under its machine line.
const render = section("function renderPeers(", "function peerRows(");
assert.match(render, /machineLine\(p\),\s*peerToolchainWarnings\(p\),/);

console.log("ok: peer toolchain chips");
