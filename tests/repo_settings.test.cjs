// Cases for Settings' Repository accounts and Repository trackers (ui/app/56-repo-accounts.js,
// #2197), run by tests/ui.rs. The cards and their dialogs load from ui/index.html on the small
// fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an API
// that records each request and answers as the agent would.
//
//   node tests/repo_settings.test.cjs <accounts|trackers|plan-check>
//
// accounts:   the profile's GitHub account is the default for new repositories on its host, not
//   every repository's; each host's accounts show side by side (two on one GHE.com host), each
//   with its repositories; each repository shows its one account with Change, which offers only
//   its host's accounts and a token, says "Checking access…" while the agent checks it, shows a
//   refusal inline in the agent's words keeping what was picked and changing nothing, and sends
//   an Azure Repos repository as its URL. On the Merging card (#4770), each repository says
//   whether its merges wait for a worker's review of the head, and Change sets it and its limit,
//   shown only while it is on; an agent that doesn't report the setting shows none of it.
// trackers:   each tracker shows with the repositories mapped to it, the profile's link as the
//   tracker of the repositories on its host without one of their own; each repository's tracker
//   (own, a shared tracker, Azure Boards, off, the profile's, none) with Change; a privacy guard
//   refusal shows its reason and its fixes (own issues, off), which change it in one click.
// plan-check: the plan check's privacy guard error shows with its fix and a button to Settings ›
//   Repository trackers, in the composer and on the Develop screen; other errors get none.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, mountSettings, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const PARTS = ["accounts", "trackers", "plan-check"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: repo_settings.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

// The browser empties a form's fields on reset.
Element.prototype.reset = function reset() {
  for (const n of this.querySelectorAll("input")) {
    n.value = n.getAttribute("value") ?? "";
    n.checked = n.hasAttribute("checked");
  }
};

mountSettings(index);
mount(index, "dialog", 'id="repo-account-dialog"');
mount(index, "dialog", 'id="repo-tracker-dialog"');
mount(index, "dialog", 'id="repo-review-dialog"');
mount(index, "textarea", 'id="composer-input"');
mount(index, "div", 'id="plan-problems"');

// ---------- the API ----------
const requests = [];
// `METHOD path` → its answer (a value, or a function of the body); a function may throw, as the
// agent's 400 does.
const answers = new Map();
async function api(p, options = {}) {
  const at = `${options.method ?? "GET"} ${p}`;
  const body = options.body ? JSON.parse(options.body) : null;
  requests.push({ at, body });
  assert.ok(answers.has(at), `the agent has no answer for ${at} here`);
  const value = answers.get(at);
  return JSON.parse(JSON.stringify(typeof value === "function" ? await value(body) : value));
}
const refuse = (error) => () => {
  throw Object.assign(new Error(error), { status: 400 });
};

const toasts = [];
const hashListeners = [];
const sandbox = Object.assign(loadApp({
  document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, CSS: { escape: (s) => String(s) },
  crypto: require("node:crypto").webcrypto,
  Event: function Event(type) {
    return newEvent(type);
  },
}, statement("const repoSettings ="),
"const waitRequests = new Map();", "const openOverlaps = new Set();"), {
  api,
  toast: (text, kind) => toasts.push({ text, kind }),
  location: { hash: "" },
  window: { addEventListener: (type, fn, options) => hashListeners.push({ type, fn, options }) },
});
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
vm.runInContext('initRepoAccounts(); guardDialog($("#repo-account-dialog")); guardDialog($("#repo-tracker-dialog")); guardDialog($("#repo-review-dialog"));', sandbox);
const R = vm.runInContext("({ loadRepoAccounts, checkPlan, repoSettings })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const clean = (text) => text.replace(/\s+/g, " ").trim();
// Text as it reads: its nodes' text, apart (paragraphs are blocks), with spaces collapsed.
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const sent = () => requests.filter((r) => !r.at.startsWith("GET"));
/// The repository row of `repo` in card `card` (#repo-accounts or #repo-trackers).
const row = (card, repo) => $(card).querySelectorAll("li.repo-settings-row").find((li) => li.dataset.repo === repo);
const change = (card, repo) => row(card, repo).querySelector("button");
async function pick(container, name, value) {
  for (const input of $(container).querySelectorAll(`input[name=${name}]`)) input.checked = input.value === value;
  await fire($(container), "change");
}

// The owner's repositories: ada is the profile's GitHub account on github.com; bob reaches two
// repositories there; carol and dave are two accounts on one GHE.com host, each with its own
// repository; an Azure CLI account reaches one on Azure Repos. One repository is connected to
// no account, and a token is kept for another.
const AZURE = "dev.azure.com/acme/shop/web";
const settings = () => ({
  default: { host: "github.com", user: "ada" },
  hosts: [
    { host: "github.com", service: "GitHub", accounts: [
      { kind: "gh-auth", login: "ada", label: "gh auth account ada on github.com", signed_in: true, default: true, repos: [] },
      { kind: "gh-auth", login: "bob", label: "gh auth account bob on github.com", signed_in: true, default: false,
        repos: ["github.com/octo/app", "github.com/octo/site"] },
      { kind: "github-token", login: "github.com/octo/tool", label: "the GitHub token kept for github.com/octo/tool", default: false,
        repos: ["github.com/octo/tool"] },
    ] },
    { host: "acme.ghe.com", service: "GitHub", accounts: [
      { kind: "gh-auth", login: "carol", label: "gh auth account carol on acme.ghe.com", signed_in: true, default: false, repos: ["acme.ghe.com/acme/api"] },
      { kind: "gh-auth", login: "dave", label: "gh auth account dave on acme.ghe.com", signed_in: false, default: false, repos: ["acme.ghe.com/acme/web"] },
    ] },
    { host: "dev.azure.com", service: "Azure DevOps", accounts: [
      { kind: "az-login", login: "eve@acme.example", label: "az login account eve@acme.example", signed_in: true, default: false, repos: [AZURE] },
    ] },
  ],
  repos: [
    { repo: "github.com/octo/app", host: "github.com", slug: "octo/app", folder: "app", account: { kind: "gh-auth", user: "bob" },
      account_label: "gh auth account bob on github.com", by_default: false, tracker: "github.com/octo/tracker", tracker_mapped: true },
    { repo: "github.com/octo/site", host: "github.com", slug: "octo/site", account: { kind: "gh-auth", user: "bob" },
      account_label: "gh auth account bob on github.com", by_default: false, tracker: "github.com/octo/tracker", tracker_mapped: true },
    { repo: "github.com/octo/tool", host: "github.com", slug: "octo/tool", account: { kind: "github-token" },
      account_label: "the GitHub token kept for github.com/octo/tool", by_default: false, tracker: "off", tracker_mapped: true },
    { repo: "github.com/ada/notes", host: "github.com", slug: "ada/notes", account: null, by_default: true, tracker: "tracker", tracker_mapped: false },
    { repo: "acme.ghe.com/acme/api", host: "acme.ghe.com", slug: "acme/api", account: { kind: "gh-auth", user: "carol" },
      account_label: "gh auth account carol on acme.ghe.com", by_default: false, tracker: "own", tracker_mapped: true },
    { repo: "acme.ghe.com/acme/web", host: "acme.ghe.com", slug: "acme/web", account: { kind: "gh-auth", user: "dave" },
      account_label: "gh auth account dave on acme.ghe.com", by_default: false, tracker: "none", tracker_mapped: false },
    { repo: AZURE, host: "dev.azure.com", slug: "acme/shop/web", account: { kind: "az-login", user: "eve@acme.example" },
      account_label: "az login account eve@acme.example", by_default: false, tracker: "ado:acme/shop", tracker_mapped: true },
  ],
  trackers: [
    { tracker: "github.com/ada/plans", link: "tracker", account: "github.com/ada", repos: ["github.com/ada/notes"] },
    { tracker: "github.com/octo/tracker", board: "octo/3", account: "github.com/bob", repos: ["github.com/octo/app", "github.com/octo/site"] },
    { tracker: "ado:acme/shop", repos: [AZURE] },
  ],
});
answers.set("GET /api/repo-accounts", settings);

// ---------- accounts ----------
async function accountsCases() {
  await R.loadRepoAccounts();
  const card = $("#repo-accounts");
  // The profile's account is the default for new repositories on its host, not every one's.
  assert.equal(clean($("#repo-accounts-default").textContent),
    "New repositories on github.com are linked with ada, the profile's GitHub account (GitHub, above). It isn't every repository's account: each repository uses the one it shows below.");
  const hosts = card.querySelectorAll("section.repo-host");
  assert.deepEqual(hosts.map((h) => words(h.querySelector("h4"))),
    ["GitHub · github.com", "GitHub · acme.ghe.com", "Azure DevOps · dev.azure.com"]);
  for (const h of hosts) assert.equal(h.getAttribute("aria-labelledby"), h.querySelector("h4").id);
  const tiles = (h) => h.querySelectorAll("li.repo-account");
  const repos = (tile) => tile.querySelectorAll(".repo-account-repos li").map(words);
  // ada: the default, with no repository of its own; the one connected to none is reached with it.
  const [ada, bob, token] = tiles(hosts[0]);
  assert.equal(words(ada.querySelector(".repo-account-head")), "ada GitHub CLI account Default for new repositories");
  assert.deepEqual(repos(ada), []);
  assert.match(words(ada), /No repository connected to it\. Also reached with it, as they are connected to no account: github\.com\/ada\/notes$/);
  // One account, two repositories.
  assert.deepEqual(repos(bob), ["github.com/octo/app", "github.com/octo/site"]);
  assert.equal(bob.querySelector(".badge"), null);
  assert.equal(words(token.querySelector(".repo-account-head")), "Token GitHub token");
  assert.deepEqual(repos(token), ["github.com/octo/tool"]);
  // Two accounts on one host, side by side in one list, each with its own repository; one isn't
  // signed in here, and says how to sign it in.
  const ghe = tiles(hosts[1]);
  assert.equal(ghe.length, 2);
  assert.equal(ghe[0].parentNode, ghe[1].parentNode);
  assert.equal(ghe[0].parentNode.className, "repo-account-list");
  assert.deepEqual(ghe.map(repos), [["acme.ghe.com/acme/api"], ["acme.ghe.com/acme/web"]]);
  const notSignedIn = ghe[1].querySelector(".badge.warn");
  assert.equal(words(notSignedIn), "Not signed in here");
  assert.match(notSignedIn.getAttribute("title"), /gh auth login --hostname acme\.ghe\.com$/);

  // Each repository: its one account, with Change named for it.
  const accountOf = (repo) => words(row("#repo-accounts", repo).querySelector(".repo-settings-now"));
  assert.equal(accountOf("github.com/octo/app"), "Account: gh auth account bob on github.com");
  assert.equal(accountOf("github.com/ada/notes"),
    "Account: ada on github.com, the profile's GitHub account, as it is connected to no account");
  assert.equal(words(row("#repo-accounts", "github.com/octo/app").querySelector(".repo-settings-name")), "github.com/octo/app (folder app)");
  const opener = change("#repo-accounts", "github.com/octo/app");
  assert.equal(words(opener), "Change");
  assert.equal(opener.getAttribute("aria-label"), "Change the account of github.com/octo/app");

  // Change offers this host's accounts and a token, the one it uses picked; not another host's.
  await fire(opener, "click");
  const dialog = $("#repo-account-dialog");
  assert.ok(dialog.open);
  assert.equal(words($("#repo-account-h")), "Change the account of github.com/octo/app");
  const choices = () => $("#repo-account-choices").querySelectorAll("input[name=repo-account-choice]");
  assert.deepEqual(choices().map((i) => i.value), ["gh-auth:ada", "gh-auth:bob", "github-token"]);
  assert.deepEqual(choices().filter((i) => i.checked).map((i) => i.value), ["gh-auth:bob"]);
  assert.equal(document.activeElement, choices()[1], "the picked account has the focus");
  assert.equal(words($("#repo-account-choices").querySelectorAll("label")[0]), "ada (the profile's GitHub account)");
  assert.equal($("#repo-account-token-field").hidden, true);

  // An account without access is refused, in the agent's words: the dialog stays open with what
  // was picked, and nothing is read again.
  const refusal = "GitHub refused gh auth account ada on github.com: its token is wrong, expired or revoked";
  let release;
  answers.set("POST /api/repo-accounts/account", () => new Promise((resolve, reject) => {
    release = () => reject(Object.assign(new Error(refusal), { status: 400 }));
  }));
  await pick("#repo-account-choices", "repo-account-choice", "gh-auth:ada");
  const submit = $("#repo-account-submit");
  const reads = requests.filter((r) => r.at === "GET /api/repo-accounts").length;
  const checking = fire($("#repo-account-form"), "submit");
  await tick();
  assert.deepEqual([submit.getAttribute("aria-disabled"), submit.disabled, words(submit)], ["true", false, "Checking access…"]);
  release();
  await checking;
  assert.deepEqual(sent().at(-1), { at: "POST /api/repo-accounts/account",
    body: { repo: "github.com/octo/app", account: { kind: "gh-auth", user: "ada" } } });
  assert.ok(dialog.open);
  assert.equal($("#repo-account-error").textContent, refusal);
  assert.equal($("#repo-account-error").getAttribute("role"), "alert");
  assert.deepEqual([submit.hasAttribute("aria-disabled"), submit.disabled, words(submit)], [false, false, "Change account"]);
  assert.deepEqual(choices().filter((i) => i.checked).map((i) => i.value), ["gh-auth:ada"]);
  assert.equal(requests.filter((r) => r.at === "GET /api/repo-accounts").length, reads, "nothing changed");
  assert.equal(accountOf("github.com/octo/app"), "Account: gh auth account bob on github.com");

  // A token needs the token: nothing is sent without it.
  await pick("#repo-account-choices", "repo-account-choice", "github-token");
  assert.equal($("#repo-account-token-field").hidden, false);
  const before = sent().length;
  await fire($("#repo-account-form"), "submit");
  assert.equal(sent().length, before);
  assert.equal($("#repo-account-error").textContent, "Give the token.");
  assert.equal(document.activeElement, $("#repo-account-token"));

  // With it, the token is checked and kept: the dialog closes, the card is read again, and the
  // focus goes back to the repository's Change, drawn again.
  answers.set("POST /api/repo-accounts/account", { repo: { host: "github.com", slug: "octo/app" }, reach: { permission: "write", private: true } });
  $("#repo-account-token").value = " ghp_example ";
  await fire($("#repo-account-form"), "submit");
  assert.deepEqual(sent().at(-1).body, { repo: "github.com/octo/app", account: { kind: "github-token" }, token: "ghp_example" });
  assert.equal(dialog.open, false);
  assert.equal(toasts.at(-1).text, "github.com/octo/app now uses GitHub token");
  assert.equal(requests.at(-1).at, "GET /api/repo-accounts");
  assert.equal(document.activeElement, change("#repo-accounts", "github.com/octo/app"));

  // A repository on Azure Repos: the Azure CLI's account or an Azure DevOps token, sent with its
  // URL. One that can only read is kept, and the toast says what that means.
  await fire(change("#repo-accounts", AZURE), "click");
  assert.deepEqual(choices().map((i) => i.value), ["az-login:eve@acme.example", "azure-token"]);
  answers.set("POST /api/repo-accounts/account", { reach: { permission: "read", private: true } });
  await fire($("#repo-account-form"), "submit");
  assert.deepEqual(sent().at(-1).body, {
    repo: "https://dev.azure.com/acme/shop/_git/web", account: { kind: "az-login", user: "eve@acme.example" },
  });
  assert.match(toasts.at(-1).text, /now uses eve@acme\.example: it can only read it/);

  // A host whose CLI has no account here says how to add one; Escape closes it.
  const ghe2 = settings();
  ghe2.hosts[1].accounts = [];
  answers.set("GET /api/repo-accounts", ghe2);
  await R.loadRepoAccounts();
  await fire(change("#repo-accounts", "acme.ghe.com/acme/api"), "click");
  assert.deepEqual(choices().map((i) => i.value), ["github-token"]);
  assert.match(words($("#repo-account-choices")), /The GitHub CLI has no account on acme\.ghe\.com here: run gh auth login --hostname acme\.ghe\.com, or give a token\./);
  await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, change("#repo-accounts", "acme.ghe.com/acme/api"));

  // A read that fails says so in both cards, not in a toast.
  const toasted = toasts.length;
  answers.set("GET /api/repo-accounts", refuse("the profile's repo-accounts.json can't be read"));
  R.repoSettings.info = null;
  await R.loadRepoAccounts();
  assert.equal(words($("#repo-accounts")), "Couldn't read your repositories' accounts: the profile's repo-accounts.json can't be read");
  assert.equal(words($("#repo-trackers")), "Couldn't read your repositories' trackers: the profile's repo-accounts.json can't be read");
  assert.equal(toasts.length, toasted);
}

// ---------- merging after a worker's review (#4770) ----------
async function workerReviewCases() {
  const app = "github.com/octo/app";
  const site = "github.com/octo/site";
  const box = $("#repo-reviews");
  assert.ok($('[data-setting="merge"]').contains(box), "on the Merging card");

  // An older agent doesn't report the setting: the card stays as it was.
  answers.set("GET /api/repo-accounts", settings);
  await R.loadRepoAccounts();
  assert.equal(box.hidden, true);
  assert.equal(box.childNodes.length, 0);

  // Each linked repository says what it does now; the others aren't listed.
  const now = settings();
  Object.assign(now.repos.find((r) => r.repo === app), { merge_after_peer_review: false, peer_review_limit_minutes: 60 });
  Object.assign(now.repos.find((r) => r.repo === site), { folder: "my site", merge_after_peer_review: true, peer_review_limit_minutes: 1 });
  answers.set("GET /api/repo-accounts", () => now);
  await R.loadRepoAccounts();
  assert.equal(box.hidden, false);
  assert.deepEqual(box.querySelectorAll("li.repo-settings-row").map((li) => li.dataset.repo), [app, site]);
  const said = (repo) => words(row("#repo-reviews", repo).querySelector(".repo-settings-now"));
  assert.equal(said(app), "Off: merges don't wait for a worker's review");
  assert.equal(said(site), "On: a merge waits up to 1 minute for a worker's review of the head");
  assert.equal(change("#repo-reviews", app).getAttribute("aria-label"), `Change worker reviews of ${app}`);

  // Off, the dialog hides the limit; on, it shows it, 60 minutes to start with.
  const dialog = $("#repo-review-dialog");
  await fire(change("#repo-reviews", app), "click");
  assert.ok(dialog.open);
  const on = $("#repo-review-on");
  const limit = $("#repo-review-limit");
  const field = $("#repo-review-limit-field");
  assert.equal(words(on.closest("label")), "Merge only after a worker reviewed the head");
  assert.equal(document.activeElement, on);
  assert.deepEqual([on.checked, field.hidden], [false, true]);
  const toggle = async (checked) => {
    on.checked = checked;
    await fire(on, "change");
  };
  await toggle(true);
  assert.deepEqual([field.hidden, limit.value], [false, "60"]);

  // A limit that isn't a whole number of minutes is caught before anything is sent.
  const before = sent().length;
  for (const bad of ["", "0", "1.5"]) {
    limit.value = bad;
    await fire($("#repo-review-form"), "submit");
    assert.equal(sent().length, before, `"${bad}" isn't sent`);
    assert.equal(limit.getAttribute("aria-invalid"), "true");
    assert.equal(document.activeElement, limit);
  }
  assert.equal(words($("#repo-review-limit-problem")), "Limit in minutes: enter a whole number, 1 or more.");

  // A refusal shows in the agent's words and keeps what was typed.
  const put = "PUT /api/repos/app/merge-after-review";
  answers.set(put, refuse("The limit is at most 1440 minutes"));
  limit.value = "2000";
  await fire($("#repo-review-form"), "submit");
  assert.ok(dialog.open);
  assert.equal($("#repo-review-error").textContent, "The limit is at most 1440 minutes");
  assert.equal($("#repo-review-error").getAttribute("role"), "alert");
  assert.deepEqual([on.checked, limit.value], [true, "2000"]);

  // Saved, the row says what the agent answered, and a read that began before the change doesn't
  // bring the old setting back. The focus goes back to its Change, drawn again.
  let readOld;
  answers.set("GET /api/repo-accounts", () => new Promise((resolve) => { readOld = resolve; }));
  const reading = R.loadRepoAccounts();
  await tick();
  const old = JSON.parse(JSON.stringify(now));
  answers.set(put, (change) => {
    Object.assign(now.repos.find((r) => r.repo === app), change);
    return change;
  });
  limit.value = "90";
  await fire($("#repo-review-form"), "submit");
  assert.deepEqual(sent().at(-1), { at: put, body: { merge_after_peer_review: true, peer_review_limit_minutes: 90 } });
  readOld(old);
  await reading;
  answers.set("GET /api/repo-accounts", () => now);
  assert.equal(dialog.open, false);
  assert.equal(said(app), "On: a merge waits up to 90 minutes for a worker's review of the head");
  assert.equal(document.activeElement, change("#repo-reviews", app));

  // Turned off, a limit half typed doesn't stop it: the one kept is sent.
  await fire(change("#repo-reviews", app), "click");
  assert.deepEqual([on.checked, field.hidden, limit.value], [true, false, "90"]);
  limit.value = "";
  await toggle(false);
  assert.equal(field.hidden, true);
  await fire($("#repo-review-form"), "submit");
  assert.deepEqual(sent().at(-1).body, { merge_after_peer_review: false, peer_review_limit_minutes: 90 });
  assert.equal(said(app), "Off: merges don't wait for a worker's review");

  // The folder's name goes in the address, whatever it is.
  const other = "PUT /api/repos/my%20site/merge-after-review";
  answers.set(other, (change) => change);
  await fire(change("#repo-reviews", site), "click");
  await fire($("#repo-review-form"), "submit");
  assert.equal(sent().at(-1).at, other);

  // Drawn again by a live update, the focused Change keeps the focus; Cancel sends nothing.
  change("#repo-reviews", site).focus();
  await R.loadRepoAccounts();
  assert.equal(document.activeElement, change("#repo-reviews", site));
  const saved = sent().length;
  await fire(change("#repo-reviews", site), "click");
  await fire($("#repo-review-cancel"), "click");
  assert.equal(dialog.open, false);
  assert.equal(sent().length, saved);
  assert.equal(document.activeElement, change("#repo-reviews", site));
}

// ---------- trackers ----------
async function trackersCases() {
  await R.loadRepoAccounts();
  const card = $("#repo-trackers");
  // Each tracker side by side, with the repositories mapped to it.
  const tiles = card.querySelectorAll("li.repo-account");
  assert.equal(tiles[0].parentNode.getAttribute("aria-labelledby"), "repo-trackers-list-h");
  assert.deepEqual(tiles.map((t) => words(t.querySelector(".repo-account-head"))),
    ["github.com/ada/plans The profile's tracker", "github.com/octo/tracker", "Azure Boards of acme/shop"]);
  const repos = (tile) => tile.querySelectorAll(".repo-account-repos li").map(words);
  assert.deepEqual(tiles.map(repos), [["github.com/ada/notes"], ["github.com/octo/app", "github.com/octo/site"], [AZURE]]);
  // The profile's link tracks the repositories on its host without a tracker of their own.
  assert.match(words(tiles[0]), /Acts as github\.com\/ada It tracks the runs of the repositories on its host that have no tracker of their own\./);
  assert.match(words(tiles[1]), /On the board octo\/3 Acts as github\.com\/bob/);

  // Each repository's one tracker.
  const trackedIn = (repo) => words(row("#repo-trackers", repo).querySelector(".repo-settings-now"));
  assert.equal(trackedIn("github.com/octo/app"), "Tracked in: the issues of github.com/octo/tracker");
  assert.equal(trackedIn("github.com/octo/tool"), "Tracked in: not tracked");
  assert.equal(trackedIn("acme.ghe.com/acme/api"), "Tracked in: its own issues");
  assert.equal(trackedIn(AZURE), "Tracked in: the Azure Boards of acme/shop");
  assert.equal(trackedIn("github.com/ada/notes"),
    "Tracked in: github.com/ada/plans, the profile's tracker, as it has no tracker of its own");
  assert.equal(trackedIn("acme.ghe.com/acme/web"),
    "Tracked in: nowhere: it has no tracker of its own, and the profile's tracker isn't on its host");
  assert.equal(change("#repo-trackers", "github.com/octo/app").getAttribute("aria-label"), "Change the tracker of github.com/octo/app");

  // Change opens on the tracker it has, its shared trackers offered by name.
  const dialog = $("#repo-tracker-dialog");
  const kinds = () => $("#repo-tracker-choices").querySelectorAll("input[name=repo-tracker-kind]");
  await fire(change("#repo-trackers", "github.com/octo/app"), "click");
  assert.ok(dialog.open);
  assert.deepEqual(kinds().filter((i) => i.checked).map((i) => i.value), ["github"]);
  assert.equal($("#repo-tracker-github").value, "github.com/octo/tracker");
  assert.equal($("#repo-tracker-github-field").hidden, false);
  assert.equal($("#repo-tracker-boards-field").hidden, true);
  assert.deepEqual($("#repo-tracker-github-known").querySelectorAll("option").map((o) => o.getAttribute("value")),
    ["github.com/ada/plans", "github.com/octo/tracker"]);
  assert.deepEqual($("#repo-tracker-boards-known").querySelectorAll("option").map((o) => o.getAttribute("value")), ["acme/shop"]);
  await fire($("#repo-tracker-cancel"), "click");
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, change("#repo-trackers", "github.com/octo/app"));

  // A repository on the profile's tracker has no mapping of its own: nothing is picked, and
  // nothing is sent until something is; a repository's name is needed for a GitHub tracker.
  await fire(change("#repo-trackers", "github.com/ada/notes"), "click");
  assert.deepEqual(kinds().filter((i) => i.checked).map((i) => i.value), []);
  const before = sent().length;
  await fire($("#repo-tracker-form"), "submit");
  assert.equal($("#repo-tracker-error").textContent, "Choose where its runs are tracked.");
  await pick("#repo-tracker-choices", "repo-tracker-kind", "github");
  await fire($("#repo-tracker-form"), "submit");
  assert.equal($("#repo-tracker-error").textContent, "Name the GitHub repository whose issues track its runs.");
  assert.equal(document.activeElement, $("#repo-tracker-github"));
  assert.equal(sent().length, before);

  // The privacy guard refuses a public tracker for a private repository: its reason shows, in the
  // agent's words, with what was typed kept, and its fixes.
  const reason = "github.com/ada/notes is private, but github.com/octo/public-board is public: more people could read "
    + "its runs there than can read the repository. Map it to its own issues (proofkin tracker link own --repo "
    + "github.com/ada/notes), to a tracker no more people can read, or to off";
  answers.set("POST /api/repo-accounts/tracker", refuse(reason));
  $("#repo-tracker-github").value = "github.com/octo/public-board";
  await fire($("#repo-tracker-form"), "submit");
  assert.deepEqual(sent().at(-1), { at: "POST /api/repo-accounts/tracker", body: { repo: "github.com/ada/notes", tracker: "github.com/octo/public-board" } });
  assert.ok(dialog.open);
  assert.equal($("#repo-tracker-error").textContent, reason);
  assert.equal($("#repo-tracker-github").value, "github.com/octo/public-board");
  const fixes = $("#repo-tracker-fixes");
  assert.equal(fixes.hidden, false);
  assert.deepEqual(fixes.querySelectorAll("button").map(words), ["Track it in its own issues", "Don't track its runs"]);
  assert.deepEqual([$("#repo-tracker-submit").disabled, words($("#repo-tracker-submit"))], [false, "Change tracker"]);

  // A fix changes it at once: off needs no check.
  answers.set("POST /api/repo-accounts/tracker", (body) => ({ repo: body.repo, tracker: body.tracker }));
  await fire($("#repo-tracker-off-fix"), "click");
  assert.deepEqual(sent().at(-1).body, { repo: "github.com/ada/notes", tracker: "off" });
  assert.equal(dialog.open, false);
  assert.equal(toasts.at(-1).text, "github.com/ada/notes's runs aren't tracked");
  assert.equal(requests.at(-1).at, "GET /api/repo-accounts");
  assert.equal(document.activeElement, change("#repo-trackers", "github.com/ada/notes"));

  // Azure Boards: the project is sent as ado:organization/project. A refusal of its own issues
  // offers no fixes: they are the fixes.
  await fire(change("#repo-trackers", "github.com/octo/tool"), "click");
  await pick("#repo-tracker-choices", "repo-tracker-kind", "boards");
  assert.equal($("#repo-tracker-boards-field").hidden, false);
  $("#repo-tracker-boards").value = "acme/shop";
  await fire($("#repo-tracker-form"), "submit");
  assert.deepEqual(sent().at(-1).body, { repo: "github.com/octo/tool", tracker: "ado:acme/shop" });
  assert.equal(toasts.at(-1).text, "github.com/octo/tool's runs are tracked in the Azure Boards of acme/shop");
  await fire(change("#repo-trackers", AZURE), "click");
  assert.equal(words($("#repo-tracker-own-label")), "Its project's Azure Boards");
  assert.equal($("#repo-tracker-boards").value, "acme/shop");
  answers.set("POST /api/repo-accounts/tracker", refuse("Azure Boards can't be reached"));
  await pick("#repo-tracker-choices", "repo-tracker-kind", "own");
  await fire($("#repo-tracker-form"), "submit");
  assert.deepEqual(sent().at(-1).body, { repo: "https://dev.azure.com/acme/shop/_git/web", tracker: "own" });
  assert.equal($("#repo-tracker-error").textContent, "Azure Boards can't be reached");
  assert.equal($("#repo-tracker-fixes").hidden, true);
}

// ---------- plan-check ----------
async function planCheckCases() {
  const guard = {
    step: null, code: "tracker_readers", error: true,
    message: "github.com/ada/notes is private, but this run would be tracked in github.com/octo/public-board, which is "
      + "public: more people could read the run there than can read the repository. Track it in its own issues "
      + "(proofkin tracker link own --repo github.com/ada/notes), map it to a tracker (proofkin tracker link <tracker> "
      + "--repo github.com/ada/notes), or add track: off",
    fixes: [{ label: "Don't track this run", edits: [{ do: "set_header", header: "track", value: "off" }] }],
  };
  const other = { step: "fix", code: null, error: true, message: "no connected peer named w9" };
  answers.set("POST /api/plans/check", { ok: false, problems: [guard, other], steps: 1, claims: 0 });
  const box = $("#plan-problems");
  await R.checkPlan("fix @w1:notes Change it");
  const [line, plain] = box.querySelectorAll("li");
  assert.equal(line.className, "bad");
  assert.ok(words(line).startsWith(`Error: ${guard.message}`), words(line));
  assert.deepEqual(line.querySelectorAll("button").map(words), ["Don't track this run", "Change its tracker in Settings"]);
  assert.deepEqual(plain.querySelectorAll("button").map(words), [], "another error isn't the tracker's");

  // Its button opens Settings › GitHub and the tracker, then Repository trackers has the focus.
  await fire(line.querySelectorAll("button")[1], "click");
  assert.equal(sandbox.location.hash, "#settings/github");
  const after = hashListeners.find((l) => l.type === "hashchange");
  assert.equal(after.options?.once, true);
  after.fn();
  assert.equal(document.activeElement, $("#repo-trackers-h"));

  // In the plan editor (a dialog), it closes the editor first, which gives its plan back.
  const editor = document.createElement("dialog");
  document.body.append(editor);
  editor.showModal();
  const inEditor = vm.runInContext("planCheckTrackerButton", sandbox)(guard);
  editor.append(inEditor);
  await fire(inEditor, "click");
  assert.equal(editor.open, false);
  assert.equal(document.activeElement, $("#repo-trackers-h"), "already there: the focus moves at once");

  // The Develop screen's plan request shows the way to Settings, with no fix to make here.
  vm.runInContext(read("develop.js"), sandbox, { filename: "develop.js" });
  vm.runInContext("developState", sandbox).checks.set("req-1", { ok: false, problems: [guard] });
  const developBox = document.createElement("div");
  await vm.runInContext("developCheckNode", sandbox)("req-1", "fix @w1:notes Change it", developBox);
  assert.deepEqual(developBox.querySelectorAll("li button").map(words), ["Change its tracker in Settings"]);
}

const cases = { accounts: () => accountsCases().then(workerReviewCases), trackers: trackersCases, "plan-check": planCheckCases };
cases[part]().then(() => console.log(`ok: ${part}`)).catch((err) => {
  console.error(err);
  process.exit(1);
});
