#!/usr/bin/env node
// The UX check's fake GitHub CLI (e2e/agent/start.mjs puts it in PROOFKIN_GH). It answers what
// the test agent asks `gh` for: the signed-in account (`gh auth status`, `gh auth token`), and
// `gh api` for GraphQL and REST, from a made-up repository acme/app with issues on a board.
// It reaches no service. Issues the tracker files are kept in the state file
// (UX_GH_STATE), as GitHub would keep them, so a plan's steps get their issue links; the
// GraphQL answers follow the tracker's own fake (src/tracker/testing.rs). Documents reads the
// repository's files at a branch from its commits, in the bare repository UX_GH_ORIGIN names.
"use strict";
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const LOGIN = "alice";
const REPO = "acme/app";
const URL = `https://github.com/${REPO}`;
const STATE = process.env.UX_GH_STATE || path.join(__dirname, ".gh-state.json");
/** The made-up repository as GitHub has it: the bare repository its clone fetches from. */
const ORIGIN = process.env.UX_GH_ORIGIN;
const STATUSES = [["o-todo", "Todo"], ["o-prog", "In progress"], ["o-rev", "In review"], ["o-done", "Done"]];

const args = process.argv.slice(2);
const out = (value) => process.stdout.write(typeof value === "string" ? value : JSON.stringify(value));
const fail = (message) => {
  process.stderr.write(`gh: ${message}\n`);
  process.exit(1);
};
const flag = (name) => {
  const at = args.indexOf(name);
  return at >= 0 ? args[at + 1] : undefined;
};

/** The issues on the board at the start: a few open, one with sub-issues, one done. */
function seeded() {
  const issue = (number, title, extra = {}) => ({
    number, title, open: true, body: "", parent: null, item: `PVTI${number}`, status: "Todo", labels: [], ...extra,
  });
  return {
    issues: [
      issue(101, "Sign-in with a passkey on the login page", { status: "In progress", labels: ["feature"] }),
      issue(102, "Session store survives a restart", { parent: 101 }),
      issue(103, "Show the provider's name in the account menu", { parent: 101 }),
      issue(104, "Release notes for 2.4", { status: "In review" }),
      issue(105, "Flaky test: login-form-renders-on-small-screens", { labels: ["bug"] }),
      issue(106, "Old onboarding copy", { open: false, status: "Done" }),
    ],
    labels: [["LA1", "feature"], ["LA2", "bug"]],
    comments: 0,
  };
}

/** Runs `change` on the kept state under a lock: the agent runs gh calls in parallel. */
function withState(change) {
  const lock = `${STATE}.lock`;
  const until = Date.now() + 10000;
  for (;;) {
    try {
      fs.mkdirSync(lock);
      break;
    } catch {
      if (Date.now() > until) fail("the fake GitHub's state stayed locked");
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
    }
  }
  try {
    const state = fs.existsSync(STATE) ? JSON.parse(fs.readFileSync(STATE, "utf8")) : seeded();
    const result = change(state);
    fs.writeFileSync(STATE, JSON.stringify(state));
    return result;
  } finally {
    fs.rmdirSync(lock);
  }
}

const issueUrl = (n) => `${URL}/issues/${n}`;
const numberOf = (id) => Number(String(id ?? "").replace(/^[A-Za-z]+/, "")) || 0;

function issueNode(state, i) {
  const subs = state.issues.filter((s) => s.parent === i.number);
  return {
    __typename: "Issue", id: `I${i.number}`, number: i.number, title: i.title, url: issueUrl(i.number),
    state: i.open ? "OPEN" : "CLOSED", body: i.body ?? "", updatedAt: "2026-12-01T10:00:00Z",
    createdAt: "2026-11-20T10:00:00Z", repository: { nameWithOwner: REPO },
    labels: { nodes: (i.labels ?? []).map((name) => ({ name })) },
    assignees: { nodes: [{ login: LOGIN }] },
    parent: i.parent ? { number: i.parent, repository: { nameWithOwner: REPO } } : null,
    subIssuesSummary: { total: subs.length, completed: subs.filter((s) => !s.open).length },
    subIssues: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: subs.map((s) => issueNode(state, s)) },
    blockedBy: { nodes: [] },
    closedByPullRequestsReferences: { nodes: [] },
    projectItems: {
      nodes: i.item ? [{ id: i.item, project: { id: "P1" }, fieldValueByName: i.status ? { name: i.status } : null }] : [],
    },
  };
}

/** What a mutation field does with its input, as the tracker's fake does it. */
function mutate(state, field, input) {
  const find = (id) => state.issues.find((i) => i.number === numberOf(id));
  switch (field) {
    case "createIssue": {
      const number = Math.max(200, ...state.issues.map((i) => i.number)) + 1;
      state.issues.push({
        number, title: input.title ?? "", open: true, body: input.body ?? "", labels: [],
        parent: input.parentIssueId ? numberOf(input.parentIssueId) : null, item: null, status: null,
      });
      return { issue: { id: `I${number}`, number, url: issueUrl(number) } };
    }
    case "addSubIssue": {
      const child = find(input.subIssueId);
      if (child) child.parent = numberOf(input.issueId);
      return { subIssue: { id: input.subIssueId } };
    }
    case "addProjectV2ItemById": {
      const issue = find(input.contentId);
      if (issue) issue.item = `PVTI${issue.number}`;
      return { item: { id: `PVTI${numberOf(input.contentId)}` } };
    }
    case "updateProjectV2ItemFieldValue": {
      const option = input.value?.singleSelectOptionId;
      const issue = state.issues.find((i) => i.item === input.itemId);
      if (issue && option) issue.status = (STATUSES.find(([id]) => id === option) ?? [])[1] ?? issue.status;
      if (issue && input.value?.text !== undefined) issue.agent = input.value.text;
      return { clientMutationId: null };
    }
    case "addComment": {
      const n = numberOf(input.subjectId);
      state.comments += 1;
      const k = state.comments;
      return { clientMutationId: null, commentEdge: { node: { id: `IC${n}_${k}`, url: `${issueUrl(n)}#issuecomment-${1000 + k}` } } };
    }
    case "closeIssue":
    case "reopenIssue": {
      const issue = find(input.issueId);
      if (issue) issue.open = field === "reopenIssue";
      return { clientMutationId: null };
    }
    case "updateIssue": {
      const issue = find(input.id);
      if (issue) Object.assign(issue, { title: input.title ?? issue.title, body: input.body ?? issue.body });
      return { clientMutationId: null };
    }
    case "createLabel": {
      const id = `LA${state.labels.length + 1}`;
      state.labels.push([id, input.name]);
      return { label: { id } };
    }
    default:
      return { clientMutationId: null };
  }
}

/** The numbers a query asks for by alias, as in `n12: issue(number: 12)`. */
const asked = (query, what) =>
  [...query.matchAll(new RegExp(`(\\w+): ${what}\\(number: (\\d+)\\)`, "g"))].map((m) => [m[1], Number(m[2])]);

/** What `git` prints in the made-up repository, or null where it fails (no such object). */
function git(...gitArgs) {
  if (!ORIGIN) return null;
  try {
    return execFileSync("git", ["--git-dir", ORIGIN, ...gitArgs], { stdio: ["ignore", "pipe", "ignore"] });
  } catch {
    return null;
  }
}

/** The object `expression` (`rev:path`) names, as the Docs query (src/docs.rs) reads it: a
 * blob's text, or a tree's entries, each with its path from the repository's root, and theirs;
 * null where the revision has none. */
function gitObject(expression) {
  const type = git("cat-file", "-t", expression)?.toString().trim();
  if (type === "blob") {
    const bytes = git("cat-file", "blob", expression) ?? Buffer.alloc(0);
    const isBinary = bytes.includes(0);
    return { text: isBinary ? null : bytes.toString("utf8"), isBinary, byteSize: bytes.length };
  }
  if (type !== "tree") return null;
  const folder = expression.slice(expression.indexOf(":") + 1);
  const listed = (git("ls-tree", "-z", expression) ?? Buffer.alloc(0)).toString().split("\0").filter(Boolean);
  return {
    entries: listed.map((line) => {
      const [meta, name] = line.split("\t");
      return { path: `${folder}/${name}`, type: meta.split(" ")[1], object: gitObject(`${expression}/${name}`) };
    }),
  };
}

function graphql({ query = "", variables = {} }) {
  const name = query.split(/[({]/)[0].trim().split(/\s+/)[1] ?? "";
  return withState((state) => {
    const byNumber = (n) => state.issues.find((i) => i.number === n);
    if (query.trim().startsWith("mutation")) {
      const data = {};
      for (const m of query.matchAll(/\b(m\d+): (\w+)\(/g)) data[m[1]] = mutate(state, m[2], variables[m[1]] ?? {});
      if (name === "AgentField") data.createProjectV2Field = { projectV2Field: { id: "F-agent" } };
      return { data };
    }
    switch (name) {
      case "Viewer":
        return { data: { viewer: { id: "U1", login: LOGIN } } };
      case "Repo":
        return { data: { viewer: { id: "U1", login: LOGIN }, repository: { id: "R1", url: URL, visibility: "PRIVATE" } } };
      case "Board":
        return {
          data: { repositoryOwner: { projectV2: {
            id: "P1", title: "Acme roadmap", url: `https://github.com/users/${LOGIN}/projects/4`,
            fields: { nodes: [
              { id: "F-title", name: "Title", dataType: "TITLE" },
              { id: "F-status", name: "Status", dataType: "SINGLE_SELECT", options: STATUSES.map(([id, n]) => ({ id, name: n })) },
              { id: "F-agent", name: "Agent", dataType: "TEXT" },
            ] },
          } } },
        };
      case "Labels":
        return { data: { repository: { labels: { nodes: state.labels.map(([id, n]) => ({ id, name: n })) } } } };
      case "IssueTypes":
        return { data: { repository: { issueTypes: null } } };
      case "IssueMarks":
        return { data: { node: { labels: { nodes: [] }, issueType: null } } };
      case "Issues":
      case "Waiting":
      case "Needs":
      case "ItemsByNumber": {
        const repository = {};
        for (const [alias, n] of [...asked(query, "issue"), ...asked(query, "issueOrPullRequest")]) {
          const issue = byNumber(n);
          repository[alias] = issue ? issueNode(state, issue) : null;
        }
        return { data: name === "Needs" ? repository : { repository } };
      }
      case "LeadIssue": {
        const issue = byNumber(Number(variables.number));
        return { data: { repository: { issue: issue ? issueNode(state, issue) : null } } };
      }
      case "Items": {
        const nodes = state.issues.filter((i) => i.item).map((i) => ({
          isArchived: false, updatedAt: "2026-12-01T10:00:00Z",
          status: i.status ? { name: i.status } : null, agent: i.agent ? { text: i.agent } : null,
          content: issueNode(state, i),
        }));
        return { data: { node: { items: { pageInfo: { hasNextPage: false, endCursor: null }, nodes } } } };
      }
      case "OpenIssues":
      case "ClosedIssues":
      case "RepoItems": {
        const open = name !== "ClosedIssues";
        const nodes = state.issues.filter((i) => i.open === open).map((i) => issueNode(state, i));
        const list = { pageInfo: { hasNextPage: false, endCursor: null }, nodes };
        return { data: { repository: name === "RepoItems" ? { list } : { issues: list } } };
      }
      case "SubIssues":
      case "BoardItems": {
        const nodes = (variables.ids ?? []).map((id) => {
          const issue = byNumber(numberOf(id));
          return issue ? issueNode(state, issue) : null;
        });
        return { data: { nodes } };
      }
      case "Continuation":
        return { data: { repository: { issue: { comments: { pageInfo: { hasPreviousPage: false, startCursor: null }, nodes: [] } } } } };
      case "IssueComments": {
        // The comments a step's task gets of the issues it works on and names: none here.
        const repository = {};
        for (const [alias, n] of asked(query, "issue")) {
          repository[alias] = byNumber(n) ? { comments: { totalCount: 0, nodes: [] } } : null;
        }
        return { data: { repository } };
      }
      case "MergeCommit":
        return { data: { repository: { pullRequest: { mergeCommit: null } } } };
      case "Docs": {
        // The README and each documented folder, by its alias, at the revision its variable
        // names (`main:README.md`, `main:docs`).
        if (`${variables.owner}/${variables.name}` !== REPO) return { data: { repository: null } };
        const repository = {};
        for (const [, alias, variable] of query.matchAll(/(\w+): object\(expression: \$(\w+)\)/g)) {
          repository[alias] = gitObject(String(variables[variable] ?? ""));
        }
        return { data: { repository } };
      }
      default:
        return { data: null, errors: [{ message: `The fake GitHub has no answer to ${name || "this query"}` }] };
    }
  });
}

/** REST: the few reads the agent makes, else an empty answer. */
function rest(method, endpoint) {
  const at = endpoint.replace(/^\/+/, "").split("?")[0];
  if (method === "GET" && at === "user") return { login: LOGIN, id: 1, name: "Alice Example" };
  if (method === "GET" && at === "user/repos") {
    return [
      { full_name: REPO, private: true, description: "The Acme web app" },
      { full_name: "acme/api", private: true, description: "Its API" },
    ];
  }
  if (method === "GET" && at === `repos/${REPO}`) {
    return { full_name: REPO, default_branch: "main", private: true, html_url: URL, permissions: { admin: true, push: true, pull: true } };
  }
  if (method === "GET" && /\/(pulls|issues|comments|runs|check-runs|statuses|reviews|labels|workflows)$/.test(at)) return [];
  return {};
}

function main() {
  if (args[0] === "--version") return out("gh version 2.99.0 (fake for the UX check)\n");
  if (args[0] === "auth" && args[1] === "status") {
    return out({ hosts: { "github.com": [{
      state: "success", active: true, host: "github.com", login: LOGIN, tokenSource: "keyring",
      scopes: "repo, workflow, read:org, project", gitProtocol: "https",
    }] } });
  }
  if (args[0] === "auth" && args[1] === "token") return out("gho_uxcheckfaketoken000000000000000000\n");
  if (args[0] !== "api") fail(`the fake GitHub CLI doesn't do: ${args.join(" ")}`);
  const include = args.includes("--include");
  const body = args.includes("--input") ? fs.readFileSync(0, "utf8") : "";
  const valued = new Set(["--method", "--hostname", "--input", "--header", "--jq", "-H", "-X"]);
  const plain = args.slice(1).filter((a, i, all) => !a.startsWith("-") && !valued.has(all[i]) && !valued.has(all[i - 1]));
  const endpoint = plain[0] ?? "";
  const answer = endpoint === "graphql" ? graphql(JSON.parse(body || "{}")) : rest(flag("--method") ?? "GET", endpoint);
  if (include) out("HTTP/2.0 200 OK\r\nContent-Type: application/json\r\n\r\n");
  out(answer);
}

main();
