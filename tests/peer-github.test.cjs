// The Peers list's warning chips for a peer's folders whose GitHub repository refuses its
// account (SAML single sign-on, an IP allow list, the enterprise boundary), in the words its
// agent sent, and where its owner checks again (#1205).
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
const code = section("function peerGithubWarnings(", "/** The peer whose machine limits");
const vmApi = vm.runInNewContext(
  `${code};({ peerGithubWarnings })`,
  { el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }) },
);
const chips = (peer) => JSON.parse(JSON.stringify(vmApi.peerGithubWarnings(peer) ?? null));

const sso = "GitHub refused: the acme organization requires SAML single sign-on, and this account's "
  + "token isn't authorized for it. Open https://github.com/orgs/acme/sso?authorization_request=A1 "
  + "signed in as the account, authorize the token, then try again";
const ip = "GitHub refused: the acme organization has an IP allow list, and this machine's address "
  + "(203.0.113.9) isn't on it. Run the agent on a network it allows (e.g. over the VPN), or ask an "
  + "owner to add the address";
const line = chips({
  name: "bob",
  github_warnings: [
    { share: "app", text: sso, policy: "SAML single sign-on" },
    { share: "api", text: ip, policy: "IP allow list" },
  ],
});
assert.equal(line.attrs.class, "peer-github");
const [badges, hint] = line.children;
assert.deepEqual(badges.children.map((b) => [b.tag, b.attrs.class, b.attrs.text]), [
  ["span", "badge warn", `app: ${sso}`],
  ["span", "badge warn", `api: ${ip}`],
]);
assert.equal(hint.attrs.class, "muted small");
assert.match(hint.attrs.text, /proofkin doctor --profile <its profile> checks again/);
// Text only, never markup, and no style attributes.
for (const node of [line, badges, ...badges.children, hint]) {
  assert.equal(node.attrs.innerHTML, undefined);
  assert.equal(node.attrs.style, undefined);
}

// Nothing for a peer whose repositories GitHub allows, or an older peer that reports none.
assert.equal(chips({ name: "carol", github_warnings: [] }), null);
assert.equal(chips({ name: "dave" }), null);

// Each connected peer's row shows them under its toolchain warnings.
const render = section("function renderPeers(", "function peerRows(");
assert.match(render, /peerToolchainWarnings\(p\),\s*peerGithubWarnings\(p\),/);

console.log("ok: peer GitHub chips");
