// The Peers list's warning chips for a peer's folders whose Rust toolchain will fail their
// Cargo checks, as its agent measured it, and where its owner finds the fix; and the tools its
// models' shell needs, as it reports them (#4895).
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const code = slice("function peerToolchainWarnings(", "/** The peer whose machine limits");
const vmApi = vm.runInContext(
  `${code};({ peerToolchainWarnings, peerRustWarnings, peerTools, peerNoShell })`,
  Object.assign(loadApp({}), { el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }) }),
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
const render = slice("function renderPeers(", "function peerRows(");
assert.match(render, /machineLine\(p\),\s*peerToolchainWarnings\(p\),/);

// Version drift is visible before opening Details, even if Cargo can run on this worker.
assert.match(render, /peerRustWarnings\(p\),\s*el\("div", \{ class: "peer-details"/);
const drift = vmApi.peerRustWarnings({ rustc_behind: true, rustc: null, rust_toolchains: [
  { share: "app", rustc: "1.99.1", ci_rustc: "1.101.0", behind_ci: true, pinned: "stable", behind_pin: null },
  { share: "cli", rustc: "1.100.1", ci_rustc: "1.100.0", behind_ci: false, pinned: "1.102.0", behind_pin: true },
  { share: "ok", rustc: "1.101.0", ci_rustc: "1.101.0", behind_ci: false },
] });
assert.deepEqual(drift.children.map((b) => b.attrs.text), [
  "app: rustc 1.99.1 is behind CI's last rustc 1.101.0",
  "cli: rustc 1.100.1 is behind rust-toolchain.toml's pin 1.102.0",
]);
assert.equal(vmApi.peerRustWarnings({ rustc_behind: false, rust_toolchains: [] }), null);
assert.equal(vmApi.peerRustWarnings({}), null);

// The tools a model's shell needs (#4895): a line each, as the peer's report has them: the
// fields of ToolReport in src/protocol.rs, which leaves out what is empty.
const plain = (node) => JSON.parse(JSON.stringify(node ?? null));
const said = (node) => (typeof node === "string" ? node : `${node.attrs.text ?? ""}${node.children.map(said).join("")}`);
const nodes = (node) => (typeof node === "string" ? [] : [node, ...node.children.flatMap(nodes)]);
const toolLines = (tools) => plain(vmApi.peerTools({ name: "bob", tools })).children.map((li) => {
  assert.equal(li.tag, "li");
  const [badge] = nodes(li).filter((n) => /^badge /.test(n.attrs?.class ?? ""));
  return [badge.attrs.class, said(li)];
});
const MIB = 2 ** 20;
const install = "winget install --id Microsoft.PowerShell -e --source winget --installer-type wix";
const git = { name: "Git", ok: true, version: "2.54.0" };
const missing = { name: "PowerShell 7", ok: false, why: "not found", help: install };
const bringing = { ...missing, bringing: true, version: "7.7.1" };
const blocked = { ...missing, failed: "github.com said 403 Forbidden" };
assert.deepEqual(toolLines([git]), [["badge ok", "OK Git 2.54.0"]], "one that is OK, with its version");
assert.deepEqual(toolLines([{ name: "Node.js", ok: true, version: "24.19.0", brought: true, size: 90 * MIB }]),
  [["badge ok", "OK Node.js 24.19.0 · brought by Proofkin, 90 MiB"]]);
assert.deepEqual(toolLines([missing]),
  [["badge warn", `MISS PowerShell 7 · not found · On its machine: ${install}`]], "a missing one, with why and what helps");
assert.deepEqual(toolLines([blocked]), [["badge warn",
  `MISS PowerShell 7 · not found · Proofkin couldn't bring it: github.com said 403 Forbidden · On its machine: ${install}`]]);
assert.deepEqual(toolLines([bringing, { ...bringing, brought: true, size: 256 * MIB }]), [
  ["badge neutral", "Being brought PowerShell 7 7.7.1"],
  ["badge neutral", "Being brought PowerShell 7 7.7.1 · 256 MiB"],
], "one on its way, then with its size until its check in the sandbox ends");
// An older copy serves while a newer one is on its way, or couldn't be brought.
const older = { name: "PowerShell 7", ok: true, version: "7.5.0", brought: true, size: 250 * MIB };
assert.deepEqual(toolLines([{ ...older, bringing: true }, { ...older, failed: "no network" }]), [
  ["badge ok", "OK PowerShell 7 7.5.0 · brought by Proofkin, 250 MiB · a newer version is being brought"],
  ["badge ok", "OK PowerShell 7 7.5.0 · brought by Proofkin, 250 MiB · Proofkin couldn't bring a newer version: no network"],
]);
assert.equal(vmApi.peerNoShell({ tools: [{ ...older, bringing: true }] }), null);
// One brought that doesn't start in the sandbox isn't on its way.
assert.deepEqual(toolLines([{ name: "Node.js", ok: false, brought: true, why: "it can't be started in the sandbox" }]),
  [["badge warn", "MISS Node.js · it can't be started in the sandbox"]]);
// What the peer left out isn't made up.
assert.deepEqual(toolLines([{ name: "Rust", ok: true }, { name: "MSVC", ok: false }]),
  [["badge ok", "OK Rust"], ["badge warn", "MISS MSVC"]]);
// An older peer sends no report, which says nothing of its tools.
for (const peer of [{}, { tools: null }, { tools: [] }]) {
  assert.equal(vmApi.peerTools(peer), null);
  assert.equal(vmApi.peerNoShell(peer), null);
}

// Without PowerShell 7 it takes no Copilot steps with a shell, and the row says why; another
// missing tool doesn't stop them, nor does a check that got no answer from one that is there.
const noShell = (tools) => said(plain(vmApi.peerNoShell({ name: "bob", tools })));
assert.equal(noShell([git, missing]), "Takes no Copilot steps with a shell: PowerShell 7 is missing there (not found)");
assert.equal(noShell([blocked]),
  "Takes no Copilot steps with a shell: PowerShell 7 is missing there (Proofkin couldn't bring it: github.com said 403 Forbidden)");
assert.equal(noShell([{ name: "PowerShell 7", ok: false }]), "Takes no Copilot steps with a shell: PowerShell 7 is missing there");
for (const tool of [bringing, { ...bringing, brought: true }]) {
  assert.equal(noShell([tool]), "Takes no Copilot steps with a shell until Proofkin has brought PowerShell 7 there");
}
assert.equal(vmApi.peerNoShell({ tools: [{ name: "PowerShell 7", ok: true, version: "7.7.1" }, { name: "Git", ok: false }] }), null);
const unchecked = { name: "PowerShell 7", ok: false, unchecked: true, why: "the sandbox didn't start" };
assert.equal(vmApi.peerNoShell({ tools: [unchecked] }), null);
assert.deepEqual(toolLines([unchecked]), [["badge warn", "MISS PowerShell 7 · the sandbox didn't start"]]);

// A peer's words stay text, never markup.
const markup = "<img src=x onerror=alert(1)>";
const hostile = plain(vmApi.peerTools({ tools: [
  { name: markup, ok: true, version: markup }, { name: markup, ok: false, why: markup, failed: markup, help: markup },
] }));
assert.equal(said(hostile).split(markup).length, 7);
for (const node of nodes(hostile)) {
  assert.deepEqual(Object.keys(node.attrs).filter((key) => !["class", "text", "aria-label"].includes(key)), []);
  assert.notEqual(node.tag, "img");
}

// The row says so before Details opens, which has the list.
assert.match(render, /peerNoShell\(p\),\s*peerRustWarnings\(p\),/);
assert.match(render, /peerToolchainWarnings\(p\),\s*peerTools\(p\),/);

console.log("ok: peer toolchain chips");

// With a page's state (tests/ui.rs, a_workers_tools_reach_its_row_on_the_peers_page): what each
// peer's row, then its Details, say of its tools.
if (process.argv[3]) {
  const { peers } = JSON.parse(require("node:fs").readFileSync(process.argv[3], "utf8"));
  console.log(JSON.stringify(Object.fromEntries(peers.map((p) => [p.name,
    [vmApi.peerNoShell(p) ? noShell(p.tools) : null, ...(vmApi.peerTools(p) ? toolLines(p.tools).map(([, text]) => text) : [])]]))));
}
