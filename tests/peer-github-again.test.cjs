// The Peers list's GitHub warning chips for a check that failed for a moment (#1600): GitHub, or
// the network to it, failed (a TLS handshake timeout, no answer), so the peer's agent checks
// again by itself. Its chip says when, from again_at_ms, instead of asking for proofkin doctor,
// which a sign-in or permission refusal still asks for. tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const code = slice("function peerGithubWarnings(", "/** The peer whose machine limits");
const context = loadApp({});
Object.assign(context, {
  el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
  stamp: (ms) => `<${ms}>`,
});
const vmApi = vm.runInContext(`${code};({ peerGithubWarnings })`, context);
const chips = (peer) => JSON.parse(JSON.stringify(vmApi.peerGithubWarnings(peer) ?? null));
const words = (line) => {
  const [badges, hint] = line.children;
  return [badges.children.map((b) => b.attrs.text), hint.attrs.text];
};

const tls = "GitHub answered: Get \"https://api.github.com/repos/acme/app\": net/http: TLS handshake timeout";
const silent = "couldn't ask GitHub: GitHub didn't answer within 30 s";
const token = "GitHub refused mona's token: sign in again (gh auth login, then proofkin github login --gh-user mona "
  + "--profile <profile>)";
const soon = Date.now() + 180_000;

// Failed for a moment: when its agent checks again, and nothing to fix with proofkin doctor.
const [moment, hint] = words(chips({
  name: "bob",
  github_warnings: [
    { share: "app", text: tls, policy: null, again_at_ms: soon },
    { share: "docs", text: silent, again_at_ms: soon + 60_000 },
  ],
}));
assert.deepEqual(moment, [
  `app: ${tls}; checking again at <${soon}>`,
  `docs: ${silent}; checking again at <${soon + 60_000}>`,
]);
assert.equal(hint, "GitHub, or the network to it, failed for a moment: its agent checks again by itself. If it "
  + "keeps failing, check that machine's network and GitHub's status.");
assert.doesNotMatch(hint, /proofkin doctor/);

// With a refusal beside it, proofkin doctor is asked for that folder only.
const [both, refusedHint] = words(chips({
  name: "bob",
  github_warnings: [
    { share: "app", text: tls, again_at_ms: soon },
    { share: "api", text: token },
  ],
}));
assert.deepEqual(both, [`app: ${tls}; checking again at <${soon}>`, `api: ${token}`]);
assert.equal(refusedHint, "Its pushes and pull requests in api fail until this is fixed. On its machine, proofkin "
  + "doctor --profile <its profile> checks again.");

// Its time gone by (its agent asks now), it doesn't show a time in the past.
const [due] = words(chips({ name: "bob", github_warnings: [{ share: "app", text: tls, again_at_ms: Date.now() - 1000 }] }));
assert.deepEqual(due, [`app: ${tls}; checking again now`]);

console.log("ok: a GitHub check that failed for a moment says when its agent checks again");
