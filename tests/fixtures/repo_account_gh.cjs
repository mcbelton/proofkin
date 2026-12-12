// A fake gh for src/repo_account.rs's tests: node repo_account_gh.cjs <log> <gh arguments>.
// gh has signed in octo on github.com (token gh-octo-token), unless signed-in.json beside <log>
// says whom it has signed in instead (`{}`: nobody). GitHub has one repository,
// octo/app, that gh-octo-token and ghp_fixture_token can write and ghp_read_only can read;
// any other token is refused. Each call adds a line to <log>: its arguments and GH_TOKEN.
//
// The Inbox's tests (src/inbox/sources/tests.rs) add <log>.github.json beside the log: the
// accounts gh signed in besides octo (`signedIn`, by host and login), and the notifications
// each token reads on each host (`notifications`, by host and token: `lastModified`,
// `pollInterval` and `threads`). `gh api notifications` answers as `gh api --include` prints
// GitHub's answer, with its status line and headers: 304 Not Modified, failing as gh does, to
// an `If-Modified-Since` of its `lastModified`.
const fs = require("node:fs");
const path = require("node:path");

const [log, ...args] = process.argv.slice(2);
fs.appendFileSync(log, `${JSON.stringify({ args, token: process.env.GH_TOKEN || null })}\n`);

const signedInFile = path.join(path.dirname(log), "signed-in.json");
const signedIn = fs.existsSync(signedInFile)
  ? JSON.parse(fs.readFileSync(signedInFile, "utf8"))
  : { "github.com": { octo: "gh-octo-token" } };
const tokens = { "gh-octo-token": "write", ghp_fixture_token: "write", ghp_read_only: "read" };
const repos = ["octo/app"];

const inboxPath = `${log}.github.json`;
const inbox = fs.existsSync(inboxPath) ? JSON.parse(fs.readFileSync(inboxPath, "utf8")) : {};
for (const [host, users] of Object.entries(inbox.signedIn || {})) {
  signedIn[host] = { ...(signedIn[host] || {}), ...users };
}

function fail(status, message) {
  console.log(JSON.stringify({ message }));
  console.error(`gh: ${message} (HTTP ${status})`);
  process.exit(1);
}

const flag = (name) => {
  const at = args.indexOf(name);
  return at < 0 ? undefined : args[at + 1];
};

if (args[0] === "auth" && args[1] === "token") {
  const host = flag("--hostname");
  const user = flag("--user");
  const token = (signedIn[host] || {})[user];
  if (!token) {
    console.error(`no oauth token found for ${host} account ${user}`);
    process.exit(1);
  }
  console.log(token);
} else if (args[0] === "api" && args[args.length - 1].startsWith("notifications")) {
  const host = flag("--hostname");
  const feed = ((inbox.notifications || {})[host] || {})[process.env.GH_TOKEN];
  if (!feed) fail(401, "Bad credentials");
  const since = (flag("--header") || "").replace(/^If-Modified-Since: /, "");
  const head = [`Last-Modified: ${feed.lastModified}`, `X-Poll-Interval: ${feed.pollInterval || 60}`];
  if (since && since === feed.lastModified) {
    process.stdout.write(["HTTP/2.0 304 Not Modified", ...head, "", ""].join("\r\n"));
    console.error("gh: HTTP 304");
    process.exit(1);
  }
  const answer = ["HTTP/2.0 200 OK", "Content-Type: application/json; charset=utf-8", ...head, ""];
  process.stdout.write([...answer, JSON.stringify(feed.threads || [])].join("\r\n"));
} else if (args[0] === "api") {
  const endpoint = args[args.length - 1];
  const slug = endpoint.replace(/^repos\//, "");
  const access = tokens[process.env.GH_TOKEN];
  if (!access) fail(401, "Bad credentials");
  if (!repos.includes(slug)) fail(404, "Not Found");
  const write = access === "write";
  console.log(JSON.stringify({
    full_name: slug,
    private: true,
    permissions: { admin: false, maintain: false, push: write, triage: false, pull: true },
  }));
} else {
  console.error(`unexpected call: ${args.join(" ")}`);
  process.exit(2);
}
