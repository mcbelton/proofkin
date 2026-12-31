// A fake gh for the tests of issues on two GitHub hosts (#4430): node issue_hosts_gh.cjs <log>
// <gh arguments>. github.com and corp.ghe.com both have the repository acme/app with an issue
// 497, each under its own title, body and comment, and each host knows only its own account, so
// a read on the wrong host, or with the other host's account, shows:
//
//   host          account     token         acme/app   issue 497
//   github.com    alice       gh-token      public     Cache the public pages
//   corp.ghe.com  alice_corp  corp-token    private    Rotate the corp signing keys
//
// `gh auth token --hostname <host> --user <login>` prints that account's token. `gh api graphql
// --hostname <host> --input -` answers, as `gh api --include` prints GitHub's answer, the queries
// a tracker reads a repository, its issues and their comments with, and those Lead reads an issue
// (LeadIssue) and what a number is (MentionKinds) with, and the Documents view lists a revision's
// documents (Docs) with; `gh api --method GET repos/<owner/repo>/issues/<N>` answers an issue's
// state, `.../pulls/<N>` a pull request's, and `.../git/blobs/<oid>` a listed document. `gh api
// --hostname <host> repos/<owner/repo>` answers that an account reads the repository, as
// connecting it asks. A token of another host gets a 401, as GitHub gives, and a repository, an
// issue or a document the host doesn't have gets a null (a 404 from the calls with an address).
// Any other call fails.
//
// hosts.json beside <log> replaces the table above: by host, its `accounts` (tokens, by login)
// and `repos` (by owner/repo: `visibility`, null when GitHub doesn't say, `pulls`, by number:
// `merged`, `docs`, by branch (HEAD: the default one): each document's text by its path, and
// `issues`, by number:
// `title`, `body`, `state`, `labels` (names), `parent` ({ number, repo }) and `comments` (each
// { author, body, bot, hidden, created })).
//
// Each call adds a line to <log>: its arguments, the host it asked, the token it asked with, the
// name of the query it sent and the repository (owner/repo) it asked about. A host with no line
// got no request.
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const HOSTS = {
  "github.com": {
    accounts: { alice: "gh-token" },
    repos: {
      "acme/app": {
        visibility: "PUBLIC",
        issues: {
          497: {
            title: "Cache the public pages",
            body: "The front page is slow for visitors.",
            comments: [{ author: "hubot-fan", body: "The github.com comment." }],
          },
        },
      },
    },
  },
  "corp.ghe.com": {
    accounts: { alice_corp: "corp-token" },
    repos: {
      "acme/app": {
        visibility: "PRIVATE",
        issues: {
          497: {
            title: "Rotate the corp signing keys",
            body: "The keys are a year old.",
            comments: [{ author: "carol_corp", body: "The corp.ghe.com comment." }],
          },
        },
      },
    },
  },
};

const [log, ...args] = process.argv.slice(2);
const own = path.join(path.dirname(log), "hosts.json");
const hosts = fs.existsSync(own) ? JSON.parse(fs.readFileSync(own, "utf8")) : HOSTS;

const flag = (name) => {
  const at = args.indexOf(name);
  return at < 0 ? undefined : args[at + 1];
};
const hostname = flag("--hostname") || process.env.GH_HOST || "github.com";
const token = process.env.GH_TOKEN || null;
const host = hosts[hostname] || { accounts: {}, repos: {} };

function record(query, repo = null) {
  const call = { args, host: hostname, token, query, repo };
  fs.appendFileSync(log, `${JSON.stringify(call)}\n`);
}

function answer(status, body) {
  const head = [`HTTP/2.0 ${status}`, "Content-Type: application/json; charset=utf-8", "", ""];
  process.stdout.write(head.join("\r\n") + JSON.stringify(body));
}

function comments(issue) {
  const all = issue.comments || [];
  return {
    totalCount: all.length,
    nodes: all.map((comment) => ({
      body: comment.body,
      createdAt: comment.created || "2026-01-02T03:04:05Z",
      isMinimized: Boolean(comment.hidden),
      author: { __typename: comment.bot ? "Bot" : "User", login: comment.author },
    })),
  };
}

function shown(slug, number, issue) {
  const parent = issue.parent && {
    number: issue.parent.number,
    repository: { nameWithOwner: issue.parent.repo || slug },
  };
  return {
    id: `I_${hostname}_${slug}_${number}`,
    number,
    title: issue.title,
    url: `https://${hostname}/${slug}/issues/${number}`,
    state: issue.state || "OPEN",
    stateReason: null,
    body: issue.body || "",
    labels: { nodes: (issue.labels || []).map((name) => ({ name })) },
    parent: parent || null,
    subIssuesSummary: { total: 0, completed: 0 },
    subIssues: { nodes: [] },
    timelineItems: { nodes: [] },
    projectItems: { nodes: [] },
    comments: comments(issue),
  };
}

function signedIn() {
  const account = Object.entries(host.accounts).find(([, given]) => given === token);
  if (!account) {
    answer("401 Unauthorized", { message: "Bad credentials" });
    console.error("gh: Bad credentials (HTTP 401)");
    process.exitCode = 1;
  }
  return account;
}

function notFound() {
  answer("404 Not Found", { message: "Not Found" });
  console.error("gh: Not Found (HTTP 404)");
  process.exitCode = 1;
}

const sha = (text) => crypto.createHash("sha1").update(text).digest("hex");
const commitOf = (slug, branch) => sha(`${hostname}/${slug}@${branch}`);

// A document's blob, or a folder's entries: `docs` holds each document's text by its path.
function object(docs, at) {
  const text = docs[at];
  if (text !== undefined) return { oid: sha(text), isBinary: false, byteSize: Buffer.byteLength(text) };
  const inside = Object.keys(docs).filter((file) => file.startsWith(`${at}/`));
  if (!inside.length) return null;
  const names = [...new Set(inside.map((file) => file.slice(at.length + 1).split("/")[0]))];
  return {
    entries: names.map((name) => {
      const blob = docs[`${at}/${name}`] !== undefined;
      const mode = blob ? 0o100644 : 0o040000;
      return { name, type: blob ? "blob" : "tree", mode, object: object(docs, `${at}/${name}`) };
    }),
  };
}

function documents(slug, docs, variables) {
  const { rev } = variables;
  const branch = Object.keys(docs).find((name) => name === rev || commitOf(slug, name) === rev);
  const at = (expression) =>
    branch === undefined ? null : object(docs[branch], expression.slice(rev.length + 1));
  const found = { commit: branch === undefined ? null : { oid: commitOf(slug, branch) } };
  for (const name of ["readme", "spec", "design", "review", "docs"]) {
    found[name] = at(variables[name]);
  }
  return found;
}

function blob(slug, oid) {
  const texts = Object.values(host.repos[slug]?.docs || {}).flatMap((docs) => Object.values(docs));
  const text = texts.find((given) => sha(given) === oid);
  if (text === undefined) {
    notFound();
    return;
  }
  answer("200 OK", { encoding: "base64", content: Buffer.from(text).toString("base64") });
}

function rest(endpoint) {
  const [, asked, oid] = endpoint.match(/^repos\/([^/]+\/[^/]+)\/git\/blobs\/(\w+)$/) || [];
  const [, slug, kind, number] =
    endpoint.match(/^repos\/([^/]+\/[^/]+)\/(issues|pulls)\/(\d+)$/) || [];
  record(null, asked || slug);
  if (!signedIn()) return;
  if (asked) {
    blob(asked, oid);
    return;
  }
  const found = host.repos[slug]?.[kind]?.[number];
  if (!found) {
    notFound();
    return;
  }
  if (kind === "pulls") {
    const merged = Boolean(found.merged);
    answer("200 OK", { number: Number(number), state: merged ? "closed" : "open", merged });
    return;
  }
  const state = (found.state || "OPEN").toLowerCase();
  answer("200 OK", { number: Number(number), title: found.title, state, state_reason: null });
}

function graphql({ query, variables }) {
  const slug = `${variables.owner}/${variables.name}`;
  record(query.match(/^\s*(?:query|mutation)\s+(\w+)/)?.[1] || null, slug);
  const account = signedIn();
  if (!account) return;
  const repo = host.repos[slug];
  if (/^\s*query Docs\(/.test(query)) {
    const repository = repo ? documents(slug, repo.docs || {}, variables) : null;
    answer("200 OK", { data: { repository } });
    return;
  }
  if (/^\s*query Repo\(/.test(query)) {
    const repository = repo
      ? { id: `R_${hostname}_${slug}`, url: `https://${hostname}/${slug}`, visibility: repo.visibility }
      : null;
    answer("200 OK", { data: { viewer: { id: "U_1", login: account[0] }, repository } });
    return;
  }
  if (/^\s*query LeadIssue\(/.test(query)) {
    const issue = repo?.issues[variables.number];
    const found = issue ? shown(slug, variables.number, issue) : null;
    answer("200 OK", { data: { repository: repo ? { issue: found } : null } });
    return;
  }
  if (/^\s*query MentionKinds\(/.test(query)) {
    const numbers = [...query.matchAll(/\bn(\d+): issueOrPullRequest\(/g)].map(([, n]) => n);
    const kinds = numbers.map((n) => [`n${n}`, repo?.issues[n] ? { __typename: "Issue" } : null]);
    answer("200 OK", { data: { repository: repo ? Object.fromEntries(kinds) : null } });
    return;
  }
  const asked = [...query.matchAll(/\bn(\d+): issue\(number: \d+\)/g)].map(([, n]) => Number(n));
  if (!asked.length) {
    console.error(`unexpected query: ${query}`);
    process.exitCode = 2;
    return;
  }
  const errors = [];
  const missing = (at, what) => {
    errors.push({ type: "NOT_FOUND", path: at, message: `Could not resolve to ${what}.` });
    return null;
  };
  const repository = repo
    ? Object.fromEntries(
        asked.map((n) => {
          const issue = repo.issues[n];
          const found = issue
            ? shown(slug, n, issue)
            : missing(["repository", `n${n}`], `an Issue with the number of ${n}`);
          return [`n${n}`, found];
        }),
      )
    : missing(["repository"], `a Repository with the name '${slug}'`);
  answer("200 OK", errors.length ? { data: { repository }, errors } : { data: { repository } });
}

if (args[0] === "auth" && args[1] === "token") {
  record(null);
  const user = flag("--user");
  const given = host.accounts[user];
  if (given) {
    console.log(given);
  } else {
    console.error(`no oauth token found for ${hostname} account ${user}`);
    process.exitCode = 1;
  }
} else if (args[0] === "api" && args[1] === "graphql") {
  graphql(JSON.parse(fs.readFileSync(0, "utf8")));
} else if (args[0] === "api" && args[1] === "--method" && args[2] === "GET") {
  rest(args[3]);
} else if (args[0] === "api" && args[1] === "--hostname" && /^repos\/[^/]+\/[^/]+$/.test(args[3])) {
  const slug = args[3].slice("repos/".length);
  record(null, slug);
  if (signedIn()) {
    if (host.repos[slug]) {
      console.log(JSON.stringify({ private: true, permissions: { pull: true } }));
    } else {
      notFound();
    }
  }
} else {
  record(null);
  console.error(`unexpected call: ${args.join(" ")}`);
  process.exitCode = 2;
}
