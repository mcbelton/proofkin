// A fake Azure CLI for the Azure Repos tests (tests/azure_repos.rs, and src/azure_repos.rs's and
// src/repo_connect.rs's own), run through an `az` (or `az.cmd`) launcher or with node: node
// azure_repos_az.cjs <az arguments>. Its state is state.json beside it: the signed-in user, the
// local bare repository
// standing in for Azure Repos' acme/app/app (`origin`), whose branches `az repos ref list` lists
// and whose source branch each active pull request follows, its pull requests (`prs`), whether a
// pull request completes once it is shown (`completeOnShow`), the comment threads of each pull
// request by its number (`threads`), and the evaluations of its branch policies (`policies`,
// as `az repos pr policy list` lists them), which all approve once they were listed
// `policiesPassAfter` times. Each call adds a line to calls.jsonl (its arguments, with the
// files az would read for `=@<file>` read as az reads them); each pull request opened, one to
// created.jsonl; each REST call through `az devops invoke`, one to invoked.jsonl (with the
// body az read from its `--in-file`); each pull request completed, one to merges.jsonl.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const dir = __dirname;
const statePath = path.join(dir, "state.json");
const state = JSON.parse(fs.readFileSync(statePath, "utf8"));
const save = () => fs.writeFileSync(statePath, JSON.stringify(state));
const record = (name, line) => fs.appendFileSync(path.join(dir, name), `${JSON.stringify(line)}\n`);
const ORGANIZATION = "https://dev.azure.com/acme";

// az reads a value from a file for `--name=@<file>`.
const args = process.argv.slice(2).map((arg) => {
  const at = arg.indexOf("=@");
  return at < 0 ? arg : arg.slice(0, at + 1) + fs.readFileSync(arg.slice(at + 2), "utf8");
});
record("calls.jsonl", { args, pat: process.env.AZURE_DEVOPS_EXT_PAT || null });

function fail(message, code = 1) {
  console.error(`ERROR: ${message}`);
  process.exit(code);
}

function flag(name) {
  for (let i = 0; i < args.length; i++) {
    if (args[i].startsWith(`--${name}=`)) return args[i].slice(name.length + 3);
    if (args[i] === `--${name}`) return args[i + 1];
  }
  return undefined;
}

function inOrganization() {
  if (flag("organization") !== ORGANIZATION) fail("TF400813: not this organization");
}

function inRepository() {
  inOrganization();
  if (flag("project") !== "app" || flag("repository") !== "app") {
    fail("TF401019: The Git repository with name or identifier x does not exist or you do not have permissions");
  }
}

// The commit branch `branch` of the local repository standing in for Azure Repos is at.
function tipOf(branch) {
  return execFileSync("git", ["--git-dir", state.origin, "rev-parse", `refs/heads/${branch}`], {
    encoding: "utf8",
  }).trim();
}

// An active pull request follows its source branch, as Azure DevOps does after a push.
function follow(pr) {
  if (state.origin && pr.status === "active") {
    const head = tipOf(pr.sourceRefName.slice("refs/heads/".length));
    if (head !== pr.lastMergeSourceCommit.commitId) {
      pr.lastMergeSourceCommit = { commitId: head };
      save();
    }
  }
  return pr;
}

function pullRequest(id) {
  const pr = state.prs.find((p) => String(p.pullRequestId) === String(id));
  if (!pr) fail("TF401180: The requested pull request was not found.");
  return follow(pr);
}

// `--route-parameters name=value ...`, up to the next option.
function routeParameters() {
  const route = {};
  const at = args.indexOf("--route-parameters");
  if (at < 0) return route;
  for (const pair of args.slice(at + 1)) {
    if (pair.startsWith("--")) break;
    const eq = pair.indexOf("=");
    route[pair.slice(0, eq)] = pair.slice(eq + 1);
  }
  return route;
}

// Whether every blocking, enabled branch policy approved the pull request or doesn't apply.
function policiesPass() {
  return (state.policies || []).every(
    (p) =>
      p.configuration.isBlocking === false ||
      p.configuration.isEnabled === false ||
      ["approved", "notApplicable"].includes(p.status),
  );
}

function threadsOf(pr) {
  state.threads = state.threads || {};
  const key = String(pr.pullRequestId);
  state.threads[key] = state.threads[key] || [];
  return state.threads[key];
}

// A REST call of Azure DevOps' Git API through `az devops invoke`.
function invoke() {
  inOrganization();
  if (flag("area") !== "git" || flag("api-version") !== "7.1") fail("unexpected API area or version");
  const route = routeParameters();
  if (route.project !== "app" || route.repositoryId !== "app") fail("TF401019: no such repository");
  const resource = flag("resource");
  const method = flag("http-method");
  const file = flag("in-file");
  const body = file ? JSON.parse(fs.readFileSync(file, "utf8")) : null;
  record("invoked.jsonl", { resource, method, route, body });
  if (resource === "statuses" && method === "POST") return body;
  const pr = pullRequest(route.pullRequestId);
  const threads = threadsOf(pr);
  const thread = () => {
    const found = threads.find((t) => String(t.id) === route.threadId);
    if (!found) fail("TF401181: The requested pull request comment thread was not found.");
    return found;
  };
  const author = { uniqueName: state.user };
  if (resource === "pullRequestThreads" && method === "GET" && !route.threadId) {
    return { count: threads.length, value: threads };
  }
  if (resource === "pullRequestThreads" && method === "POST") {
    const created = {
      id: threads.reduce((max, t) => Math.max(max, t.id), 0) + 1,
      status: body.status || "active",
      isDeleted: false,
      threadContext: body.threadContext || null,
      comments: body.comments.map((c, i) => ({ ...c, id: i + 1, author })),
    };
    threads.push(created);
    save();
    return created;
  }
  if (resource === "pullRequestThreads" && method === "PATCH") {
    const found = thread();
    found.status = body.status;
    save();
    return found;
  }
  if (resource === "pullRequestThreadComments" && method === "POST") {
    const found = thread();
    const comment = { ...body, id: found.comments.length + 1, author };
    found.comments.push(comment);
    save();
    return comment;
  }
  if (resource === "pullRequests" && method === "PATCH") {
    if (body.status !== "completed") fail("unexpected pull request update");
    if (pr.status !== "active") fail("TF401171: The pull request isn't active.");
    if (body.lastMergeSourceCommit?.commitId !== pr.lastMergeSourceCommit.commitId) {
      fail("TF401192: The source branch of the pull request was updated.");
    }
    if (!body.bypassPolicy && !policiesPass()) fail("TF401027: The pull request's policies aren't met.");
    pr.status = "completed";
    pr.closedBy = author;
    pr.completionOptions = body.completionOptions;
    save();
    record("merges.jsonl", body);
    return pr;
  }
  fail(`unexpected REST call: ${method} ${resource}`, 2);
}

const leading = args.findIndex((arg) => arg.startsWith("-"));
const command = (leading < 0 ? args : args.slice(0, leading)).join(" ");

if (command.startsWith("account show")) {
  if (!state.user) fail("Please run 'az login' to setup account.");
  console.log(JSON.stringify({ name: "Fixture subscription", user: { name: state.user, type: "user" } }));
} else if (command.startsWith("account get-access-token")) {
  if (flag("resource") !== "499b84ac-1321-427f-aa17-267ca6975798") fail("not Azure DevOps' resource");
  console.log(JSON.stringify({ accessToken: "fake-aad-token", tokenType: "Bearer" }));
} else if (command === "repos show") {
  inRepository();
  console.log(JSON.stringify({ name: "app", project: { name: "app", visibility: "private" } }));
} else if (command === "repos pr list") {
  inRepository();
  const source = `refs/heads/${flag("source-branch")}`;
  console.log(JSON.stringify(state.prs.filter((pr) => pr.sourceRefName === source).map(follow)));
} else if (command === "repos ref list") {
  inRepository();
  const filter = flag("filter") || "";
  if (!filter.startsWith("heads/")) fail("unexpected ref filter");
  const name = `refs/${filter}`;
  console.log(JSON.stringify([{ name, objectId: tipOf(filter.slice("heads/".length)) }]));
} else if (command === "repos pr create") {
  inRepository();
  const branch = flag("source-branch");
  const head = tipOf(branch);
  const base = tipOf(flag("target-branch"));
  const pr = {
    pullRequestId: 7 + state.prs.length,
    status: "active",
    isDraft: flag("draft") === "true",
    title: flag("title"),
    description: flag("description"),
    sourceRefName: `refs/heads/${branch}`,
    targetRefName: `refs/heads/${flag("target-branch")}`,
    lastMergeSourceCommit: { commitId: head },
    lastMergeTargetCommit: { commitId: base },
    mergeStatus: "succeeded",
    repository: { name: "app", project: { name: "app" } },
    createdBy: { uniqueName: state.user },
    closedBy: null,
  };
  state.prs.push(pr);
  save();
  record("created.jsonl", pr);
  console.log(JSON.stringify(pr));
} else if (command === "repos pr show") {
  inOrganization();
  const pr = pullRequest(flag("id"));
  if (state.completeOnShow && pr.status === "active") {
    pr.status = "completed";
    pr.closedBy = { uniqueName: state.user };
    save();
  }
  console.log(JSON.stringify(pr));
} else if (command === "repos pr policy list") {
  inOrganization();
  pullRequest(flag("id"));
  state.policyLists = (state.policyLists || 0) + 1;
  if (state.policiesPassAfter !== undefined && state.policyLists >= state.policiesPassAfter) {
    for (const p of state.policies || []) p.status = "approved";
  }
  save();
  console.log(JSON.stringify(state.policies || []));
} else if (command === "devops invoke") {
  console.log(JSON.stringify(invoke()));
} else {
  fail(`unexpected call: ${args.join(" ")}`, 2);
}
