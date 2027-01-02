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
// an `If-Modified-Since` of its `lastModified`. The Inbox's handlers' tests
// (src/inbox/actions/tests.rs) add the repositories any signed-in account can read
// (`repos`, by owner/repo: `private`), which `gh api repos/<owner>/<repo>` shows; and the pull
// requests their actions read (`pulls`, by owner/repo#number: its `head` commit, and its `state`,
// open unless it says otherwise; who opened it, `author`, ben unless it says otherwise; and the
// lines and files it changes, `additions`, `deletions` and `changed_files`, none unless it says).
// Their actions' calls (`--method`, the body read from
// `--input`) post a pull request's reviews (with their comments on its lines) and dismiss them,
// comment on an issue and delete a comment, and file an issue and close it: each change adds a
// line to <log>.writes.jsonl (its method, endpoint and body), and what it made is kept in
// <log>.github.json.
//
// Their follows read a pull request's `merged`, `mergeable`, `draft` and `base` (main unless it
// says otherwise), its reviews (its own `reviews`, each `{ user, state }`, then those the actions
// posted, by octo), the check suites of a commit (`suites`, by commit: each `{ status,
// conclusion }`), and an issue's `state` and `state_reason` (`issues`, by number, as the actions
// file them). `gh webhook forward --repo=<owner/repo> --events=…` subscribes to a repository's
// events: its connections are `webhooks`, by owner/repo, each connection the next of them (the
// last one again once they run out), counted in <log>.forwards.json: `fail` fails as gh without
// its webhook extension does; else it prints each of its `events` on a line of its own, once the
// file <log>.<after> exists when it names one, then waits to be killed if it should `stay`, or
// else ends, as a dropped connection does. With `extension`, it first runs the extension as gh
// does, a process of its own that shares its output and stays until killed, whose process ID it
// adds to <log>.extensions.json. A connection with `until` ends, as a dropped one does, once the
// file <log>.<until> exists after it printed its events. gh has its webhook extension
// (`gh extension list` lists it) unless `extension` is false; `gh extension install
// cli/gh-webhook` installs it.
//
// The assigned-work handler (#2193) reads an issue's `title`, `body`, `assignees` (logins),
// `labels` (names) and its discussion: its own `comments` (each `{ user: { login }, body,
// created_at }`), then those the actions posted, by octo; an issue that is a pull request says
// `pull: true`, and one with `fail` (an HTTP status) fails each read of it so, as GitHub's server
// errors do. `gh api user` answers the login of the token in gh's environment: the account
// gh signed in with it, or the login `logins` gives that token. Its follow-throughs list a
// repository's pull requests (`gh api repos/<owner>/<repo>/pulls?state=all…`), newest first, each
// with its description (a pull request's `body`).
//
// The status-question handler (#2618) reads when a pull request merged (`merged_at`, once it
// says `merged`) and its merge commit (`mergeCommit`), and a repository's releases (`releases`,
// by owner/repo, newest first: each `{ tag, published_at, draft, prerelease, commits }`), one by
// its tag, and whether a commit is in one (`gh api …/compare/<commit>...<tag>`: ahead once its
// `commits` list the commit, diverged otherwise; one with `fail`, an HTTP status, fails so).
// The build-failure handler (#2618) reads the failed steps' log of a GitHub Actions job (`gh run
// view --repo <host/owner/repo> --job <id> --log-failed`): its `jobLogs` entry, by job ID, with
// a token that reads the repository; a job with no entry fails, as gh does for a job it can't
// find.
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
} else if (args[0] === "api" && args[args.length - 1] === "graphql") {
  graphql();
} else if (args[0] === "api" && args[args.length - 1] === "user") {
  const host = flag("--hostname") || "github.com";
  const token = process.env.GH_TOKEN;
  const signedInAs = Object.entries(signedIn[host] || {}).find(([, given]) => given === token);
  const login = signedInAs ? signedInAs[0] : (inbox.logins || {})[token];
  if (!login) fail(401, "Bad credentials");
  console.log(JSON.stringify({ login }));
} else if (args[0] === "api") {
  const endpoint = args[args.length - 1];
  const [, owner, name, rest] = endpoint.match(/^repos\/([^/]+)\/([^/?]+)(\/[^?]*)?/) || [];
  const slug = owner ? `${owner}/${name}` : endpoint.replace(/^repos\//, "");
  const listed = (inbox.repos || {})[slug];
  const signedInToken = Object.values(signedIn).some((users) => Object.values(users).includes(process.env.GH_TOKEN));
  const access = tokens[process.env.GH_TOKEN] || (listed && signedInToken ? "write" : undefined);
  if (!access) fail(401, "Bad credentials");
  if (!repos.includes(slug) && !listed) fail(404, "Not Found");
  const write = access === "write";
  if (rest) {
    actions(slug, rest, write);
  } else {
    console.log(JSON.stringify({
      full_name: slug,
      private: listed ? listed.private !== false : true,
      permissions: { admin: false, maintain: false, push: write, triage: false, pull: true },
    }));
  }
} else if (args[0] === "run" && args[1] === "view" && args.includes("--log-failed")) {
  const slug = (flag("--repo") || "").split("/").slice(-2).join("/");
  const signedInToken = Object.values(signedIn).some((users) => Object.values(users).includes(process.env.GH_TOKEN));
  if (!tokens[process.env.GH_TOKEN] && !signedInToken) fail(401, "Bad credentials");
  if (!repos.includes(slug) && !(inbox.repos || {})[slug]) fail(404, "Not Found");
  const logged = (inbox.jobLogs || {})[flag("--job")];
  if (logged === undefined) fail(404, "Not Found");
  process.stdout.write(logged);
} else if (args[0] === "webhook" && args[1] === "forward") {
  forward();
} else if (args[0] === "extension" && args[1] === "list") {
  if (inbox.extension !== false) console.log("gh webhook\tcli/gh-webhook\tv0.0.1");
} else if (args[0] === "extension" && args[1] === "install" && args[2] === "cli/gh-webhook") {
  fs.writeFileSync(inboxPath, JSON.stringify({ ...inbox, extension: true }));
} else {
  console.error(`unexpected call: ${args.join(" ")}`);
  process.exit(2);
}

// `gh webhook forward` for the Inbox's follows (see above): one connection to the repository's
// events.
function forward() {
  const option = (name) => {
    const given = args.find((arg) => arg.startsWith(`${name}=`));
    return given === undefined ? flag(name) : given.slice(name.length + 1);
  };
  const slug = option("--repo");
  const signedInToken = Object.values(signedIn).some((users) => Object.values(users).includes(process.env.GH_TOKEN));
  if (!signedInToken || !(inbox.repos || {})[slug]) {
    console.error("gh: HTTP 404: Not Found (https://api.github.com/repos/" + slug + "/hooks)");
    process.exitCode = 1;
    return;
  }
  const countFile = `${log}.forwards.json`;
  const counts = fs.existsSync(countFile) ? JSON.parse(fs.readFileSync(countFile, "utf8")) : {};
  counts[slug] = (counts[slug] || 0) + 1;
  fs.writeFileSync(countFile, JSON.stringify(counts));
  const connections = (inbox.webhooks || {})[slug] || [{ stay: true }];
  const connection = connections[Math.min(counts[slug], connections.length) - 1];
  if (connection.fail || inbox.extension === false) {
    console.error('unknown command "webhook" for "gh"');
    process.exitCode = 1;
    return;
  }
  console.error(`Forwarding Webhook events from GitHub...`);
  let extension;
  if (connection.extension) {
    // As Go's exec runs it: on Windows outside the job node puts its children in, which would
    // end it with node.
    extension = require("node:child_process").spawn(
      process.execPath,
      ["-e", "setInterval(() => {}, 1 << 30)"],
      { stdio: ["ignore", "inherit", "inherit"], detached: process.platform === "win32" },
    );
    const pidsFile = `${log}.extensions.json`;
    const pids = fs.existsSync(pidsFile) ? JSON.parse(fs.readFileSync(pidsFile, "utf8")) : [];
    fs.writeFileSync(pidsFile, JSON.stringify([...pids, extension.pid]));
  }
  const emit = () => {
    for (const event of connection.events || []) process.stdout.write(`${JSON.stringify(event)}\n`);
    const dropped = () => {
      console.error("websocket: close 1006 (abnormal closure): unexpected EOF");
      if (extension) extension.kill();
      process.exit(1);
    };
    if (connection.until) {
      const signal = `${log}.${connection.until}`;
      setInterval(() => fs.existsSync(signal) && dropped(), 20);
    } else if (connection.stay) {
      setInterval(() => {}, 1 << 30);
    } else {
      console.error("websocket: close 1006 (abnormal closure): unexpected EOF");
    }
  };
  if (connection.after) {
    const signal = `${log}.${connection.after}`;
    const waiting = setInterval(() => {
      if (fs.existsSync(signal)) {
        clearInterval(waiting);
        emit();
      }
    }, 20);
  } else {
    emit();
  }
}

// The Inbox's handlers' actions on repository `slug` (see above): `rest` is the endpoint after
// repos/<owner>/<repo>.
//
// Their pull request reviews (#2189) also read a pull request's `title` and `body`, its head's
// `branch` (feature unless it says otherwise) and the repository that branch is in (`headRepo`:
// `{ full_name }`, the pull request's own unless it says otherwise, or null for a deleted fork),
// and its base commit (`baseSha`, b's unless it says otherwise); its `files` (`gh api
// …/pulls/<n>/files`, each `{ filename, status, additions,
// deletions, patch }`, 100 a page), its conversation's `comments` and its `review_comments`
// (each `{ user: { login }, body }`, and `path` and `line` for one on its lines); the protection
// of a base branch (`branches`, by name: its required status checks' `contexts`, unprotected
// unless it says), its rulesets' rules (`rules`, by branch), and a commit's check runs and
// statuses (`checkRuns` and `statuses`, by commit: each `{ name, status, conclusion }` and
// `{ context, state }`).
//
// Their re-reviews and follows read the threads their reviews posted (see reviewThreads) and
// how many comments a pull request has on its lines (`review_comments`), reply in a thread
// (`…/pulls/<n>/comments/<id>/replies`) and resolve one, through GitHub's GraphQL API (see
// graphql).
function actions(slug, rest, write) {
  const method = (flag("--method") || "GET").toUpperCase();
  const input = flag("--input");
  const body = input ? JSON.parse(fs.readFileSync(input, "utf8")) : null;
  const page = Number((args[args.length - 1].match(/[?&]page=(\d+)/) || [])[1] || 1);
  if (method !== "GET") {
    if (!write) fail(403, "Resource not accessible by integration");
    const line = { method, endpoint: `repos/${slug}${rest}`, body };
    fs.appendFileSync(`${log}.writes.jsonl`, `${JSON.stringify(line)}\n`);
  }
  const web = `https://github.com/${slug}`;
  const save = () => fs.writeFileSync(inboxPath, JSON.stringify(inbox));
  const next = (kind, from) => {
    inbox.made = inbox.made || {};
    inbox.made[kind] = (inbox.made[kind] || 0) + 1;
    return from + inbox.made[kind];
  };
  const pull = (number) => {
    const found = (inbox.pulls || {})[`${slug}#${number}`];
    if (!found) fail(404, "Not Found");
    return found;
  };
  let m;
  if (rest === "/pulls" && method === "GET") {
    const listed = Object.entries(inbox.pulls || {})
      .filter(([key]) => key.startsWith(`${slug}#`))
      .map(([key, found]) => {
        const number = Number(key.slice(slug.length + 1));
        return {
          number,
          state: found.state || "open",
          merged_at: found.merged === true ? "2026-12-01T09:00:00Z" : null,
          body: found.body === undefined ? null : found.body,
          html_url: `${web}/pull/${number}`,
        };
      })
      .sort((a, b) => b.number - a.number);
    console.log(JSON.stringify(listed));
  } else if ((m = rest.match(/^\/pulls\/(\d+)$/)) && method === "GET") {
    const found = pull(m[1]);
    console.log(JSON.stringify({
      number: Number(m[1]),
      state: found.state || "open",
      merged: found.merged === true,
      merged_at: found.merged === true ? "2026-12-01T09:00:00Z" : null,
      merge_commit_sha: found.mergeCommit || null,
      mergeable: found.mergeable === undefined ? null : found.mergeable,
      draft: found.draft === true,
      title: found.title || "A change",
      body: found.body || null,
      head: {
        sha: found.head,
        ref: found.branch || "feature",
        repo: found.headRepo === undefined ? { full_name: slug } : found.headRepo,
      },
      base: { ref: found.base || "main", sha: found.baseSha || "b".repeat(40) },
      user: { login: found.author || "ben" },
      additions: found.additions || 0,
      deletions: found.deletions || 0,
      changed_files: found.changed_files || 0,
      review_comments: (found.review_comments || []).length + postedComments(slug, m[1]).length,
      html_url: `${web}/pull/${m[1]}`,
    }));
  } else if ((m = rest.match(/^\/pulls\/(\d+)\/files$/)) && method === "GET") {
    console.log(JSON.stringify((pull(m[1]).files || []).slice((page - 1) * 100, page * 100)));
  } else if ((m = rest.match(/^\/pulls\/(\d+)\/comments$/)) && method === "GET") {
    console.log(JSON.stringify([...(pull(m[1]).review_comments || []), ...postedComments(slug, m[1])]));
  } else if ((m = rest.match(/^\/pulls\/(\d+)\/comments\/(\d+)\/replies$/)) && method === "POST") {
    pull(m[1]);
    const id = next("reviewComments", 300);
    inbox.replies = [...(inbox.replies || []), { id, to: Number(m[2]), user: { login: "octo" }, body: body.body }];
    save();
    console.log(JSON.stringify({ id, html_url: `${web}/pull/${m[1]}#discussion_r${id}` }));
  } else if ((m = rest.match(/^\/issues\/(\d+)\/comments$/)) && method === "GET" && (inbox.pulls || {})[`${slug}#${m[1]}`]) {
    console.log(JSON.stringify(pull(m[1]).comments || []));
  } else if ((m = rest.match(/^\/branches\/(.+)$/)) && method === "GET") {
    const protection = (inbox.branches || {})[m[1]];
    const shown = { name: m[1], protected: Boolean(protection) };
    if (protection) shown.protection = { enabled: true, required_status_checks: { contexts: protection.contexts || [], checks: [] } };
    console.log(JSON.stringify(shown));
  } else if ((m = rest.match(/^\/rules\/branches\/(.+)$/)) && method === "GET") {
    console.log(JSON.stringify((inbox.rules || {})[m[1]] || []));
  } else if ((m = rest.match(/^\/commits\/([0-9a-f]+)\/check-runs$/)) && method === "GET") {
    const runs = ((inbox.checkRuns || {})[m[1]] || []).map((run, at) => ({ id: at + 1, ...run }));
    console.log(JSON.stringify({ total_count: runs.length, check_runs: runs }));
  } else if ((m = rest.match(/^\/commits\/([0-9a-f]+)\/status$/)) && method === "GET") {
    const statuses = (inbox.statuses || {})[m[1]] || [];
    console.log(JSON.stringify({ state: statuses.length ? "pending" : "success", statuses }));
  } else if ((m = rest.match(/^\/pulls\/(\d+)\/reviews$/)) && method === "GET") {
    const found = pull(m[1]);
    const posted = Object.entries(inbox.reviews || {})
      .filter(([, review]) => review.pull === `${slug}#${m[1]}`)
      .map(([id, review]) => ({ id: Number(id), user: { login: "octo" }, state: review.state }));
    console.log(JSON.stringify([...(found.reviews || []), ...posted]));
  } else if ((m = rest.match(/^\/commits\/([0-9a-f]+)\/check-suites$/)) && method === "GET") {
    const suites = (inbox.suites || {})[m[1]] || [];
    console.log(JSON.stringify({ total_count: suites.length, check_suites: suites }));
  } else if ((m = rest.match(/^\/issues\/(\d+)$/)) && method === "GET") {
    const issue = (inbox.issues || {})[m[1]];
    if (!issue || (issue.repo && issue.repo !== slug)) fail(404, "Not Found");
    if (issue.fail) fail(issue.fail, "Server Error");
    const posted = Object.values(inbox.comments || {}).filter((comment) => comment.issue === `${slug}#${m[1]}`);
    console.log(JSON.stringify({
      number: Number(m[1]),
      state: issue.state,
      state_reason: issue.state_reason || null,
      title: issue.title || "",
      body: issue.body === undefined ? null : issue.body,
      assignees: (issue.assignees || []).map((login) => ({ login })),
      labels: (issue.labels || []).map((name) => ({ name })),
      comments: (issue.comments || []).length + posted.length,
      html_url: `${web}/${issue.pull ? "pull" : "issues"}/${m[1]}`,
      ...(issue.pull ? { pull_request: { html_url: `${web}/pull/${m[1]}` } } : {}),
    }));
  } else if ((m = rest.match(/^\/issues\/(\d+)\/comments$/)) && method === "GET") {
    const issue = (inbox.issues || {})[m[1]];
    if (!issue || (issue.repo && issue.repo !== slug)) fail(404, "Not Found");
    const posted = Object.entries(inbox.comments || {})
      .filter(([, comment]) => comment.issue === `${slug}#${m[1]}`)
      .map(([id, comment]) => ({ id: Number(id), user: { login: "octo" }, body: comment.body, created_at: "2026-12-01T09:00:00Z" }));
    console.log(JSON.stringify([...(issue.comments || []), ...posted]));
  } else if ((m = rest.match(/^\/pulls\/(\d+)\/reviews$/)) && method === "POST") {
    if ((pull(m[1]).state || "open") !== "open") fail(422, "Pull request is closed");
    const id = next("reviews", 100);
    const state = body.event === "APPROVE" ? "APPROVED" : "COMMENTED";
    const comments = (body.comments || []).map((comment) => ({ ...comment, id: next("reviewComments", 300) }));
    inbox.reviews = { ...(inbox.reviews || {}), [id]: { pull: `${slug}#${m[1]}`, ...body, comments, state } };
    save();
    console.log(JSON.stringify({ id, state, html_url: `${web}/pull/${m[1]}#pullrequestreview-${id}` }));
  } else if ((m = rest.match(/^\/pulls\/(\d+)\/reviews\/(\d+)\/dismissals$/)) && method === "PUT") {
    const review = (inbox.reviews || {})[m[2]];
    if (!review || review.state !== "APPROVED") fail(422, "Can not dismiss a review that isn't an approval");
    review.state = "DISMISSED";
    save();
    console.log(JSON.stringify({ id: Number(m[2]), state: "DISMISSED" }));
  } else if ((m = rest.match(/^\/issues\/(\d+)\/comments$/)) && method === "POST") {
    const id = next("comments", 200);
    inbox.comments = { ...(inbox.comments || {}), [id]: { issue: `${slug}#${m[1]}`, body: body.body } };
    save();
    console.log(JSON.stringify({ id, html_url: `${web}/issues/${m[1]}#issuecomment-${id}` }));
  } else if ((m = rest.match(/^\/issues\/comments\/(\d+)$/)) && method === "DELETE") {
    if (!(inbox.comments || {})[m[1]]) fail(404, "Not Found");
    delete inbox.comments[m[1]];
    save();
  } else if (rest === "/issues" && method === "POST") {
    const number = next("issues", 50);
    inbox.issues = { ...(inbox.issues || {}), [number]: { repo: slug, ...body, state: "open" } };
    save();
    console.log(JSON.stringify({ number, html_url: `${web}/issues/${number}` }));
  } else if ((m = rest.match(/^\/issues\/(\d+)$/)) && method === "PATCH") {
    const issue = (inbox.issues || {})[m[1]];
    if (!issue) fail(404, "Not Found");
    Object.assign(issue, body);
    save();
  } else if (rest === "/releases" && method === "GET") {
    console.log(JSON.stringify(releases(slug).map(release)));
  } else if ((m = rest.match(/^\/releases\/tags\/([^/]+)$/)) && method === "GET") {
    const found = releases(slug).find((one) => one.tag === m[1]);
    if (!found) fail(404, "Not Found");
    console.log(JSON.stringify(release(found)));
  } else if ((m = rest.match(/^\/compare\/([0-9a-f]+)\.\.\.([^/]+)$/)) && method === "GET") {
    const found = releases(slug).find((one) => one.tag === m[2]);
    if (!found) fail(404, "Not Found");
    if (found.fail) fail(found.fail, "Server Error");
    const ahead = (found.commits || []).includes(m[1]);
    console.log(JSON.stringify({ status: ahead ? "ahead" : "diverged" }));
  } else {
    fail(404, "Not Found");
  }
}

// The releases of repository `slug` (see above), newest first.
function releases(slug) {
  return (inbox.releases || {})[slug] || [];
}

// A release, as GitHub shows it.
function release(found) {
  return {
    tag_name: found.tag,
    name: found.name || found.tag,
    draft: found.draft === true,
    prerelease: found.prerelease === true,
    published_at: found.draft ? null : found.published_at,
  };
}

// The comments on pull request `number`'s lines that the actions posted (see reviewThreads), as
// GitHub lists a pull request's review comments: each review's, then the replies in its thread.
function postedComments(slug, number) {
  const listed = [];
  for (const thread of reviewThreads(slug, number)) {
    const [first, ...replies] = thread.comments.nodes;
    listed.push({
      id: first.databaseId, pull_request_review_id: first.pullRequestReview.databaseId,
      user: first.author, body: first.body, path: thread.path, line: thread.line,
    });
    for (const reply of replies) {
      listed.push({
        id: reply.databaseId, in_reply_to_id: first.databaseId, user: reply.author, body: reply.body,
        path: thread.path, line: thread.line,
      });
    }
  }
  return listed;
}

// The review threads of pull request `number` (#2189): each comment of a review the actions
// posted on it begins a thread of its own (its node `PRRT_<review>_<n>`), its comments numbered
// from 301 (`id`); `replies` are the comments made in them since, each `{ id, to, user: { login
// }, body }` (a test adds others', and the actions' replies add octo's), and `resolved` the
// threads resolved, by node.
function reviewThreads(slug, number) {
  const threads = [];
  for (const [id, review] of Object.entries(inbox.reviews || {})) {
    if (review.pull !== `${slug}#${number}`) continue;
    (review.comments || []).forEach((comment, n) => {
      const node = `PRRT_${id}_${n}`;
      const replies = (inbox.replies || []).filter((reply) => reply.to === comment.id);
      threads.push({
        id: node,
        isResolved: Boolean((inbox.resolved || {})[node]),
        path: comment.path,
        line: comment.line,
        originalLine: comment.line,
        comments: {
          nodes: [
            {
              databaseId: comment.id, body: comment.body, author: { login: "octo" },
              diffHunk: `@@ -0,0 +1,${comment.line} @@\n+line ${comment.line} of ${comment.path}`,
              pullRequestReview: { databaseId: Number(id) },
            },
            ...replies.map((reply) => ({
              databaseId: reply.id, body: reply.body, author: reply.user, pullRequestReview: null,
            })),
          ],
        },
      });
    });
  }
  return threads;
}

// GitHub's GraphQL API, `gh api graphql --input <file>`, for the pull request reviews (#2189):
// a pull request's review threads (see reviewThreads), each with its first comments, a later page
// of one's comments, and resolving one, which adds a line to <log>.writes.jsonl. For the Inbox's done elsewhere (#2892), the pull requests and issues of a
// repository, each `n<number>: issueOrPullRequest(number: <number>)` (see doneElsewhere).
function graphql() {
  const input = flag("--input");
  const body = input ? JSON.parse(fs.readFileSync(input, "utf8")) : {};
  const query = body.query || "";
  const variables = body.variables || {};
  const signedInToken = Object.values(signedIn).some((users) => Object.values(users).includes(process.env.GH_TOKEN));
  if (!tokens[process.env.GH_TOKEN] && !signedInToken) fail(401, "Bad credentials");
  if (query.includes("issueOrPullRequest")) {
    doneElsewhere(query, variables);
  } else if (query.includes("resolveReviewThread")) {
    inbox.resolved = { ...(inbox.resolved || {}), [variables.id]: true };
    fs.writeFileSync(inboxPath, JSON.stringify(inbox));
    const line = { method: "POST", endpoint: "graphql", body: { resolveReviewThread: variables.id } };
    fs.appendFileSync(`${log}.writes.jsonl`, `${JSON.stringify(line)}\n`);
    console.log(JSON.stringify({ data: { resolveReviewThread: { thread: { isResolved: true } } } }));
  } else if (query.includes("reviewThreads")) {
    const slug = `${variables.owner}/${variables.name}`;
    if (!(inbox.repos || {})[slug]) fail(404, "Could not resolve to a Repository");
    const nodes = reviewThreads(slug, variables.number)
      .map((thread) => ({ ...thread, comments: commentsPage(query, thread, null) }));
    console.log(JSON.stringify({ data: { repository: { pullRequest: { reviewThreads: { nodes } } } } }));
  } else if (query.includes("PullRequestReviewThread")) {
    const pulls = Object.keys(inbox.pulls || {}).map((key) => key.split("#"));
    const thread = pulls.flatMap(([slug, number]) => reviewThreads(slug, number)).find((one) => one.id === variables.id);
    const node = thread ? { comments: commentsPage(query, thread, variables.after) } : null;
    console.log(JSON.stringify({ data: { node } }));
  } else {
    fail(400, "unexpected query");
  }
}

// The comments of `thread` after the cursor `after`, as many as `query` asks for.
function commentsPage(query, thread, after) {
  const all = thread.comments.nodes;
  const from = Number(after || 0);
  const end = from + Number(query.match(/comments\(first:\s*(\d+)/)[1]);
  return { pageInfo: { hasNextPage: end < all.length, endCursor: String(Math.min(end, all.length)) }, nodes: all.slice(from, end) };
}

// The pull requests and issues the Inbox reads to tell whether a request was done elsewhere
// (#2892): `things`, by owner/repo#number, each `{ type }` (PullRequest or Issue), its `state`
// (OPEN unless it says, MERGED or CLOSED), `mergedAt` and `closedAt`, its `reviewers` (each a
// login, or `{ team: [logins] }`) and `assignees` (logins); the login of the token in gh's
// environment is the viewer. One that isn't there answers null with an error naming it, and gh
// exits with an error, printing the data too; `graphqlFail` (an HTTP status) fails the query.
function doneElsewhere(query, variables) {
  if (inbox.graphqlFail) fail(inbox.graphqlFail, "Server Error");
  const host = flag("--hostname") || "github.com";
  const token = process.env.GH_TOKEN;
  const signedInAs = Object.entries(signedIn[host] || {}).find(([, given]) => given === token);
  const viewer = signedInAs ? signedInAs[0] : (inbox.logins || {})[token];
  const person = (login) => ({ isViewer: login === viewer });
  const list = (nodes) => ({ totalCount: nodes.length, nodes });
  const slug = `${variables.owner}/${variables.name}`;
  const repository = {};
  const errors = [];
  for (const [, alias, number] of query.matchAll(/(\w+): issueOrPullRequest\(number: (\d+)\)/g)) {
    const thing = (inbox.things || {})[`${slug}#${number}`];
    if (!thing) {
      repository[alias] = null;
      const message = `Could not resolve to an issue or pull request with the number of ${number}.`;
      errors.push({ type: "NOT_FOUND", path: ["repository", alias], message });
      continue;
    }
    const answer = {
      __typename: thing.type,
      state: thing.state || "OPEN",
      closedAt: thing.closedAt || null,
      assignees: list((thing.assignees || []).map(person)),
    };
    if (thing.type === "PullRequest") {
      answer.mergedAt = thing.mergedAt || null;
      answer.reviewRequests = list((thing.reviewers || []).map((reviewer) => ({
        requestedReviewer: reviewer.team
          ? { __typename: "Team", members: list(reviewer.team.map(person)) }
          : { __typename: "User", ...person(reviewer) },
      })));
    }
    repository[alias] = answer;
  }
  const answer = { data: { repository } };
  if (errors.length) answer.errors = errors;
  console.log(JSON.stringify(answer));
  if (errors.length) {
    console.error("gh: Could not resolve to an issue or pull request");
    process.exit(1);
  }
}
