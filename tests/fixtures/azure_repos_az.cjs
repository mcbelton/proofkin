// A fake Azure CLI for the Azure Repos tests (tests/azure_repos.rs, and src/azure_repos.rs's and
// src/repo_connect.rs's own), run through an `az` (or `az.cmd`) launcher or with node: node
// azure_repos_az.cjs <az arguments>. Its state is state.json beside it: the signed-in user (and
// its `tenant`, which `az account show` shows when set), the
// local bare repository
// standing in for Azure Repos' acme/app/app (`origin`), whose branches `az repos ref list` lists
// and whose source branch each active pull request follows, its pull requests (`prs`), whether a
// pull request completes once it is shown (`completeOnShow`), the comment threads of each pull
// request by its number (`threads`), and the evaluations of its branch policies (`policies`,
// as `az repos pr policy list` lists them), which all approve once they were listed
// `policiesPassAfter` times, or once the pull request's source branch moved
// (`policiesPassOnPush`), and the commit someone pushes to a pull request right after they are
// listed (`pushedAfterPolicies`, once); `az repos pr policy queue` gives the evaluation it
// names a new, running build (with `queuedBuildAfter`, it reads queued without a build for that many
// listings, then has a build that passed), and adds a line to queued.jsonl. The Azure
// Pipelines builds whose failed tasks'
// logs a CI round reads are `pipelines`, by build ID: each with its timeline's records
// (`timeline`) and its logs' lines by log ID (`logs`), and what `az pipelines build show` shows
// of it (`show`: its `status`, `result`, `startTime`, `finishTime`, `sourceBranch` and
// `triggerInfo`, with its ID added). The pipelines that build acme/app/app
// are `definitions` (`az pipelines list`, `az pipelines show`), each with its ID, name and the
// YAML file it runs (`yamlFilename`; none for a classic pipeline). The policies of its branches
// are `branchPolicies` (`az repos policy list`, by the repository's ID `app-id`). Connect a
// repository's starter pipeline (#1894) asks the security API whether the account has a
// permission, which it has unless `deniedPermissions` names it; reads whether its YAML is on the
// branch (the items API), commits it there through Git's pushes API (a commit in the local
// repository), makes a pipeline of it (`az pipelines create`) and makes that a build validation
// (`az repos policy build create`), each adding a line to added.jsonl. The commands `failing`
// names fail, as on a server error. Each call adds
// a line to calls.jsonl (its arguments, with the
// files az would read for `=@<file>` read as az reads them); each pull request opened, one to
// created.jsonl; each REST call through `az devops invoke`, one to invoked.jsonl (with the
// body az read from its `--in-file`, and its `--query-parameters`); each pull request
// completed, one to merges.jsonl. Completing one with a merge strategy that a blocking `Require a
// merge strategy` policy of its target branch (in `branchPolicies`) doesn't allow fails, as Azure
// DevOps refuses it. A pull request's commits (`commits` of it in `prs`, each a `commitId` and
// `comment`, oldest first) are listed newest first with long messages cut, and a commit's whole
// message is read from Git's commits API by its ID.
//
// A pull request's `description` is changed whole, through the REST API (#4643): each change adds
// a line to descriptions.jsonl, and one over 4000 characters is refused. `az repos pr show` can
// give the pull request with its description's length (`--query`); with `dropsNonAscii`, it
// prints it without the characters outside ASCII, as if its output couldn't have them. A list of
// pull requests has only the first 400 characters of each description, as Azure DevOps gives it.
//
// The boss's fallbacks (#1894) go through `az devops invoke` too. Git's merges API (a preview)
// merges two commits of the local repository into a merge commit of no branch with git's own
// merge, as the account, and reports it queued, then completed, or failed for a conflict; each
// one adds a line to merge-commits.jsonl. Git's refs API moves a branch only from its old commit,
// saying `staleOldObjectId` of one that moved; each update adds a line to ref-updates.jsonl. An
// active pull request whose source branch moved is merged again with its target branch's tip.
// Git's diffs API lists what a commit changes since its common commit with another (a page at a
// time with `$top` and `$skip`), and its items
// API gives a file's text at a commit. The statuses set on a commit are kept (`statuses`, by
// commit), each with an ID, and listed newest first.
//
// So do the merge queue's batches (#1894). The refs API makes a branch updated from the zero
// commit, and deletes one updated to it; `az repos ref list` lists the branches whose names start
// with its filter, as Azure DevOps does, and `az repos show` names `main` the default branch.
// `az pipelines build queue` queues a build of a pipeline (`definitions`) on a branch at a commit
// on it, as the account, adding it to `pipelines` and a line to queued-builds.jsonl; with
// `queueRefused`, Azure Pipelines refuses, as without the Queue builds permission. Shown
// (`az pipelines build show`), such a build runs until it was shown `buildRunsFor` times (none by
// default), then completes: failed when its commit contains one of `buildFailsWith`, else
// succeeded. With `realMerges`, completing a pull request merges its source into its target
// branch with a merge commit, as Azure DevOps does without a fast-forward.
//
// The Azure DevOps users az can find by email are `users` (each an email, or `{ email,
// uniqueName }` for one whose uniqueName isn't their email): `az repos pr reviewer add` adds them
// to a pull request's `reviewers`, optional, adding a line to reviewers.jsonl, and a REST PUT of
// one of them makes them required. A pull request's tags are its `labels`, added one at a time
// through the (preview) pull request labels REST API.
//
// Azure Boards (#1891) is `boards`: project acme/app's work items (`items`, each with its `id`,
// `type`, `title`, `description`, `state`, `parent` and `comments`, and optionally its
// `acceptanceCriteria` and the `project` it is in, when it isn't app), its process (`process`:
// Agile, the default, Scrum, Basic or CMMI), which gives its backlog type and each type's states
// by category, and what the account may do with work items (`access`: write, the default, read
// or none). A comment is the HTML az was given, written by the signed-in user, or one a person
// wrote: `{ text, by, at }`. Each work item made or changed adds a line to workitems.jsonl; its
// comments are read through `az devops invoke` (newest first, as Azure Boards lists them), at
// most the work item's `commentsPage` at a time, if it has one. With `losesAnswer`, the next
// change of a work item's state is made, but az fails.
//
// A pull request is linked to work items (`az repos pr work-item add`, its `workItemRefs`), each
// link adding a line to workitems.jsonl, and a branch policy of type Work item linking (Check for
// linked work items) approves it while it is linked to one, and rejects it while it isn't, as it
// is evaluated again whenever its policies are listed or it is completed. With `unlinkOnce`, a
// person removes a pull request's links once, the first time its policies are listed while it
// has one.
//
// The Inbox (#2192) lists the active pull requests with the signed-in user among their
// `reviewers` (`az repos pr list --reviewer me --status active`), and queries Azure Boards for
// the work items assigned to them (`az boards query`, its WIQL read from a file): each work
// item's `assignedTo`, and when it `changed` and by whom (`changedBy`). Its handlers (#2188)
// read who can read acme/app/app with `az repos show`: its project is private unless
// `visibility` says otherwise. Their actions set the signed-in user's vote on a pull request
// (`az repos pr set-vote`, each vote adding a line to votes.jsonl), delete a comment of a pull
// request's thread (it is kept, marked `isDeleted`), add a comment to a work item and delete it
// (through `az devops invoke`, a deleted one is marked `deleted` and no longer listed), and
// delete a work item (`az boards work-item delete`, adding a line to workitems.jsonl). Its
// assigned-work handler (#2193) reads a work item's `assignedTo` and `areaPath` and its `tags`
// (`az boards work-item show`, which shows them when set), and asks whether one work item is
// assigned to the signed-in user (a query of its `[System.Id]`); its follow-throughs list the
// repository's pull requests of any status (`az repos pr list --status all`, each with its
// `description`). Its done elsewhere (#2892) reads the state, assignee and `closed` or
// `stateChanged` time of the work items whose IDs a query lists, without `@Me`.
//
// Their pull request reviews (#2189) read who opened a pull request (`createdBy`) and what it
// changes, without the local repository: Git's commit diffs list the `changes` of the pull
// request whose head (`lastMergeSourceCommit`) is the target commit, each `{ path, changeType,
// originalPath, folder }`, at most `$top` of them, since its common commit (its `commonCommit`,
// else the base commit asked about); and Git's file diffs (a preview) give each file's blocks of
// lines, from that change's `added`, `deleted` and `edited` lines, and Git's items its text at
// the head or the common commit, from its `content` (`{ head, base }`). They read its threads'
// comments, post its findings as threads with a `threadContext` (its file and lines), and read
// its blocking build validations and status checks from its policies' evaluations (`policies`).
//
// Calls run one at a time, as Azure DevOps applies each request on its own (#1878), though a
// boss's and a worker's agent call it at the same time: a call is recorded in calls.jsonl, then
// holds state.lock (which holds its process ID) from before it reads state.json until it exits.
// A test holds that lock as a call does to change state.json while calls run.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const dir = __dirname;
const statePath = path.join(dir, "state.json");
const record = (name, line) => fs.appendFileSync(path.join(dir, name), `${JSON.stringify(line)}\n`);
const ORGANIZATION = "https://dev.azure.com/acme";

// az reads a value from a file for `--name=@<file>`.
const args = process.argv.slice(2).map((arg) => {
  const at = arg.indexOf("=@");
  return at < 0 ? arg : arg.slice(0, at + 1) + fs.readFileSync(arg.slice(at + 2), "utf8");
});
record("calls.jsonl", { args, pat: process.env.AZURE_DEVOPS_EXT_PAT || null });

// Without the lock, a call that read the state while another call changed it wrote back what it
// read: the worker's `az repos pr policy list` undid the completion the boss's merge had just
// made, and the boss waited for a merge Azure DevOps never reported.
holdState();
const state = JSON.parse(fs.readFileSync(statePath, "utf8"));
const save = () => fs.writeFileSync(statePath, JSON.stringify(state));

function fail(message, code = 1) {
  console.error(`ERROR: ${message}`);
  process.exit(code);
}

// Holds state.lock until this call exits. While another call holds it, this one waits, looking
// again every 2 ms: node has no file lock that blocks. A lock its holder left (a call an agent
// killed when it stopped waiting for it) is taken over, or every later call would wait forever.
function holdState() {
  const lock = path.join(dir, "state.lock");
  const pause = new Int32Array(new SharedArrayBuffer(4));
  for (;;) {
    let fd;
    try {
      fd = fs.openSync(lock, "wx");
    } catch (error) {
      if (!busy(error)) throw error;
    }
    if (fd !== undefined) {
      process.on("exit", () => {
        try {
          fs.rmSync(lock, { force: true });
        } catch {}
      });
      fs.writeSync(fd, String(process.pid));
      fs.closeSync(fd);
      return;
    }
    if (abandoned(lock)) {
      try {
        fs.rmSync(lock, { force: true });
      } catch (error) {
        if (!busy(error)) throw error;
      }
    } else {
      Atomics.wait(pause, 0, 0, 2);
    }
  }
}

// Whether the lock's holder ended without letting go of it: one that ended let go first, unless
// it was killed midway. A holder writes its process ID within moments of taking the lock.
function abandoned(lock) {
  const holder = holderOf(lock);
  if (Number(holder) > 0) return !running(Number(holder)) && holderOf(lock) === holder;
  try {
    return Date.now() - fs.statSync(lock).mtimeMs > 10_000;
  } catch {
    return false;
  }
}

// Whether `error`, from creating, reading or removing the lock, means another call holds it or is
// letting go of it: Windows refuses a file that is being deleted.
function busy(error) {
  if (error.code === "EEXIST") return true;
  return process.platform === "win32" && ["EPERM", "EACCES", "EBUSY"].includes(error.code);
}

// The process ID in the lock; empty while its holder hasn't written it yet, or once it let go.
function holderOf(lock) {
  try {
    return fs.readFileSync(lock, "utf8");
  } catch (error) {
    if (error.code === "ENOENT" || busy(error)) return "";
    throw error;
  }
}

// Whether process `pid` runs.
function running(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // It runs, as another user.
    return error.code === "EPERM";
  }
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
  // A fresh read on each poll, without a Git process unless the ref is packed.
  const ref = path.join(state.origin, "refs", "heads", branch);
  if (fs.existsSync(ref)) return fs.readFileSync(ref, "utf8").trim();
  return execFileSync("git", ["--git-dir", state.origin, "rev-parse", `refs/heads/${branch}`], {
    encoding: "utf8",
  }).trim();
}

// An active pull request follows its source branch, as Azure DevOps does after a push: it merges
// it again with its target branch's tip then. With `policiesPassOnPush`, its build validations
// then build the new head, and pass.
function follow(pr) {
  if (state.origin && pr.status === "active") {
    const head = tipOf(pr.sourceRefName.slice("refs/heads/".length));
    if (head !== pr.lastMergeSourceCommit.commitId) {
      pr.lastMergeSourceCommit = { commitId: head };
      pr.lastMergeTargetCommit = { commitId: tipOf(pr.targetRefName.slice("refs/heads/".length)) };
      if (state.policiesPassOnPush) {
        for (const p of state.policies || []) {
          p.status = "approved";
          p.context = { buildId: newBuild(pr, "completed"), isExpired: false };
        }
      }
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

// Pull request `pr` as a list has it.
function asListed(pr) {
  return { ...pr, description: pr.description?.slice(0, 400) };
}

// A new Azure Pipelines build of pull request `pr`'s head, which `az pipelines build show` shows
// with `status` (`completed`, then it succeeded, or `inProgress`): its ID.
function newBuild(pr, status) {
  state.builds = (state.builds || 0) + 1;
  const id = 100 + state.builds;
  state.pipelines = state.pipelines || {};
  state.pipelines[id] = {
    ...(state.pipelines[id] || {}),
    show: {
      status,
      result: status === "completed" ? "succeeded" : null,
      sourceBranch: `refs/pull/${pr.pullRequestId}/merge`,
      triggerInfo: {
        "pr.number": String(pr.pullRequestId),
        "pr.sourceSha": pr.lastMergeSourceCommit.commitId,
      },
    },
  };
  return id;
}

// Whether commit `commit` of the local repository contains commit `ancestor`.
function contains(commit, ancestor) {
  try {
    originGit(["merge-base", "--is-ancestor", ancestor, commit]);
    return true;
  } catch (error) {
    if (error.status === 1) return false;
    throw error;
  }
}

// A build `az pipelines build queue` queued, shown once more: it runs until it was shown
// `buildRunsFor` times, then completes, failed when its commit contains one of `buildFailsWith`.
function runQueued(build) {
  if (build.show.status === "completed") return;
  build.shown = (build.shown || 0) + 1;
  if (build.shown <= (state.buildRunsFor || 0)) {
    build.show.status = "inProgress";
  } else {
    const fails = (state.buildFailsWith || []).some((commit) => contains(build.show.sourceVersion, commit));
    build.show.status = "completed";
    build.show.result = fails ? "failed" : "succeeded";
  }
  save();
}

// Merges pull request `pr`'s source into its target branch with a merge commit, as the account,
// as Azure DevOps completes it without a fast-forward, with `message`.
function mergeInto(pr, message) {
  const target = pr.targetRefName;
  const tip = originGit(["rev-parse", target]);
  const source = pr.lastMergeSourceCommit.commitId;
  let tree;
  try {
    tree = originGit(["merge-tree", "--write-tree", tip, source]).split("\n")[0];
  } catch (error) {
    if (error.status !== 1) throw error;
    fail("TF401182: The pull request has merge conflicts.");
  }
  const commit = originGit(["commit-tree", tree, "-p", tip, "-p", source, "-m", message]);
  originGit(["update-ref", target, commit, tip]);
  pr.lastMergeCommit = { commitId: commit };
}

// `--route-parameters name=value ...`, up to the next option.
function routeParameters() {
  return parameters("--route-parameters");
}

// `--query-parameters name=value ...`, up to the next option.
function queryParameters() {
  return parameters("--query-parameters");
}

function parameters(option) {
  const found = {};
  const at = args.indexOf(option);
  if (at < 0) return found;
  for (const pair of args.slice(at + 1)) {
    if (pair.startsWith("--")) break;
    const eq = pair.indexOf("=");
    found[pair.slice(0, eq)] = pair.slice(eq + 1);
  }
  return found;
}

// git in the local repository standing in for Azure Repos, as the account; its output, trimmed.
function originGit(gitArgs) {
  return execFileSync("git", ["--git-dir", state.origin, ...gitArgs], {
    encoding: "utf8",
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: state.user,
      GIT_AUTHOR_EMAIL: state.user,
      GIT_COMMITTER_NAME: state.user,
      GIT_COMMITTER_EMAIL: state.user,
    },
  }).trim();
}

// A REST call of Git's merges API (a preview): it merges two commits into a merge commit of no
// branch, with git's own merge, as Azure DevOps does, and reports it queued; asked about again,
// it reports it completed with the commit, or failed for a conflict.
function invokeMerges(method, route, body) {
  if (route.repositoryNameOrId !== "app") fail("TF401019: no such repository");
  state.mergeOperations = state.mergeOperations || [];
  if (method === "POST") {
    const [first, second] = body.parents || [];
    const operation = { mergeOperationId: state.mergeOperations.length + 1, parents: body.parents, comment: body.comment };
    try {
      const tree = originGit(["merge-tree", "--write-tree", first, second]).split("\n")[0];
      operation.commit = originGit(["commit-tree", tree, "-p", first, "-p", second, "-m", body.comment]);
    } catch (error) {
      if (error.status !== 1) throw error;
      operation.conflict = true;
    }
    state.mergeOperations.push(operation);
    save();
    record("merge-commits.jsonl", operation);
    return { mergeOperationId: operation.mergeOperationId, status: "queued", parents: body.parents, comment: body.comment };
  }
  const operation = state.mergeOperations.find((o) => String(o.mergeOperationId) === route.mergeOperationId);
  if (!operation) fail("The merge operation was not found.");
  if (operation.conflict) {
    return { ...operation, status: "failed", detailedStatus: { failureMessage: "The merge has conflicts." } };
  }
  return { ...operation, status: "completed", detailedStatus: { mergeCommitId: operation.commit } };
}

// A REST call of Git's refs API: each update moves its branch only from its old commit, as
// Azure DevOps does, which says `staleOldObjectId` of one that moved meanwhile.
function invokeRefs(body) {
  const value = body.map((update) => {
    let updateStatus = "succeeded";
    try {
      originGit(["update-ref", update.name, update.newObjectId, update.oldObjectId]);
    } catch {
      updateStatus = "staleOldObjectId";
    }
    record("ref-updates.jsonl", { ...update, updateStatus });
    return { ...update, repositoryId: "app-id", success: updateStatus === "succeeded", updateStatus };
  });
  return { count: value.length, value };
}

// A REST call of Git's diffs API: what `targetVersion` changes since its common commit with
// `baseVersion`, by path, as Azure DevOps' commit diff lists it. With `$top`, it lists a page of
// that many changes, after the first `$skip`, and says whether that page is the last.
function invokeDiffs(query) {
  if (query.baseVersionType !== "commit" || query.targetVersionType !== "commit") fail("unexpected version types");
  if (query.diffCommonCommit !== "true") fail("unexpected diff of the base itself");
  const base = query.baseVersion;
  const target = query.targetVersion;
  const common = originGit(["merge-base", base, target]);
  const listed = originGit(["diff", "--name-status", "-z", "-M", common, target]).split("\0").filter(Boolean);
  const changes = [];
  while (listed.length) {
    const kind = listed.shift();
    if (kind.startsWith("R")) {
      const [from, to] = [listed.shift(), listed.shift()];
      changes.push({ item: { gitObjectType: "blob", path: `/${to}` }, changeType: "rename", originalPath: `/${from}` });
    } else {
      const changeType = { A: "add", D: "delete" }[kind] || "edit";
      changes.push({ item: { gitObjectType: "blob", path: `/${listed.shift()}` }, changeType });
    }
  }
  const skip = Number(query.$skip ?? 0);
  const top = query.$top === undefined ? changes.length : Number(query.$top);
  const count = (range) => Number(originGit(["rev-list", "--count", range]));
  return {
    allChangesIncluded: skip + top >= changes.length,
    baseCommit: base,
    targetCommit: target,
    commonCommit: common,
    aheadCount: count(`${common}..${target}`),
    behindCount: count(`${common}..${base}`),
    changes: changes.slice(skip, skip + top),
  };
}

// The pull request whose head is `commit`, for the Inbox's pull request reviews (#2189).
function pullAt(commit) {
  const pr = (state.prs || []).find((p) => p.lastMergeSourceCommit?.commitId === commit);
  if (!pr) {
    fail(`TF401175: The version descriptor <Commit: ${commit}> could not be resolved to a version in the repository 'app'.`);
  }
  return pr;
}

// A REST call of Git's diffs API without the local repository (see above): the `changes` of
// the pull request whose head is `targetVersion`, at most `$top` of them.
function pullDiffs(query) {
  if (query.baseVersionType !== "commit" || query.targetVersionType !== "commit") fail("unexpected version types");
  if (query.diffCommonCommit !== "true") fail("unexpected diff of the base itself");
  const pr = pullAt(query.targetVersion);
  const all = pr.changes || [];
  const top = Number(query.$top || 100);
  const changes = all.slice(0, top).map((change) => ({
    item: change.folder
      ? { gitObjectType: "tree", isFolder: true, path: change.path }
      : { gitObjectType: "blob", path: change.path },
    changeType: change.changeType || "edit",
    ...(change.originalPath ? { originalPath: change.originalPath } : {}),
  }));
  return {
    allChangesIncluded: all.length <= top,
    baseCommit: query.baseVersion,
    targetCommit: query.targetVersion,
    commonCommit: pr.commonCommit || query.baseVersion,
    changes,
  };
}

// A REST call of Git's file diffs API (a preview), without the local repository (see above): each
// file's blocks of added, deleted and edited lines, compared from the pull request's common
// commit.
function invokeFileDiffs(body) {
  const pr = pullAt(body.targetVersionCommit);
  if (body.baseVersionCommit !== (pr.commonCommit || pr.lastMergeTargetCommit.commitId)) {
    fail("unexpected base of the file diffs");
  }
  const value = body.fileDiffParams.map((params) => {
    const change = (pr.changes || []).find((c) => !c.folder && c.path === params.path);
    if (!change) fail(`TF401174: The item '${params.path}' could not be found in the repository 'app'.`);
    const blocks = [];
    const block = (changeType, original, modified) =>
      blocks.push({
        changeType,
        originalLineNumberStart: original ? 1 : 0,
        originalLinesCount: original,
        modifiedLineNumberStart: modified ? 1 : 0,
        modifiedLinesCount: modified,
      });
    if (change.added) block("add", 0, change.added);
    if (change.deleted) block("delete", change.deleted, 0);
    if (change.edited) block("edit", change.edited, change.edited);
    return { path: params.path, originalPath: params.originalPath, lineDiffBlocks: blocks };
  });
  return { count: value.length, value };
}

// A REST call of Git's items API without the local repository (see invokeItems): the text of the
// file at `path` of the pull request whose head (or common commit) is `commit`, from its change's
// `content`.
function pullItem(commit, path) {
  const pr = (state.prs || []).find(
    (p) => p.lastMergeSourceCommit?.commitId === commit || (p.commonCommit || p.lastMergeTargetCommit?.commitId) === commit,
  );
  const change = pr && (pr.changes || []).find((c) => !c.folder && (c.path === path || c.originalPath === path));
  const side = pr && pr.lastMergeSourceCommit?.commitId === commit ? "head" : "base";
  const content = change?.content?.[side];
  if (content === undefined) {
    fail(`TF401174: The item '${path}' could not be found in the repository 'app' at the version specified by '<Commit: ${commit}>'.`);
  }
  return { path, commitId: commit, gitObjectType: "blob", content, contentMetadata: { isBinary: false } };
}

// A REST call of Git's items API: a file's text at a commit, with its metadata. Without the
// local repository, the Inbox's pull request reviews (#2189) read it from the `content` of the
// change of the pull request whose head, or common commit, is that commit: `{ head, base }`.
function invokeItems(query) {
  if (query["versionDescriptor.versionType"] !== "commit" || query.includeContent !== "true") {
    fail("unexpected item request");
  }
  const commit = query["versionDescriptor.version"];
  if (!state.origin) return pullItem(commit, query.path);
  const file = (query.path || "").replace(/^\//, "");
  let content;
  try {
    content = execFileSync("git", ["--git-dir", state.origin, "show", `${commit}:${file}`]);
  } catch {
    fail(`TF401174: The item '${query.path}' could not be found in the repository 'app' at the version specified by '<Commit: ${commit}>'.`);
  }
  const isBinary = content.includes(0);
  return {
    path: query.path,
    commitId: commit,
    gitObjectType: "blob",
    content: isBinary ? null : content.toString("utf8"),
    contentMetadata: { isBinary },
  };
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

// Evaluates the Work item linking policies (Check for linked work items) on `pr` again, as Azure
// DevOps does when its links change: approved while it is linked to a work item, else rejected.
function evaluateLinks(pr) {
  for (const p of state.policies || []) {
    const type = p.configuration.type || {};
    if (type.displayName === "Work item linking" || type.id === "40e92b44-2fe1-4dd6-b3d8-74a9c21d0c6e") {
      p.status = (pr.workItemRefs || []).length ? "approved" : "rejected";
    }
  }
}

// Whether the merge strategy policies of `pr`'s target branch (`branchPolicies` of type Require
// a merge strategy, scoped to it) allow completing it with `strategy`, as Azure DevOps checks.
function mergeTypeAllowed(pr, strategy) {
  const flags = { noFastForward: "allowNoFastForward", squash: "allowSquash", rebase: "allowRebase", rebaseMerge: "allowRebaseMerge" };
  return (state.branchPolicies || [])
    .filter(
      (p) =>
        p.isEnabled !== false &&
        p.isBlocking !== false &&
        !p.isDeleted &&
        ((p.type || {}).id === "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab" ||
          (p.type || {}).displayName === "Require a merge strategy") &&
        ((p.settings || {}).scope || [{}]).some((s) => !s.refName || s.refName === pr.targetRefName),
    )
    .every((p) => p.settings[flags[strategy]] === true);
}

function threadsOf(pr) {
  state.threads = state.threads || {};
  const key = String(pr.pullRequestId);
  state.threads[key] = state.threads[key] || [];
  return state.threads[key];
}

// A REST call of Azure Pipelines' Build API through `az devops invoke`: a build's timeline, and
// one of its logs as JSON lines, from `pipelines` in the state, by the build's ID.
function invokeBuild(route) {
  if (route.project !== "app") fail("TF200016: The following project does not exist: x");
  const resource = flag("resource");
  const method = flag("http-method");
  record("invoked.jsonl", { area: "build", resource, method, route, body: null });
  const build = (state.pipelines || {})[route.buildId];
  if (!build) fail(`TF215015: The requested build ${route.buildId} could not be found.`);
  if (resource === "timeline" && method === "GET") {
    return { id: "timeline", records: build.timeline };
  }
  if (resource === "logs" && method === "GET") {
    const lines = (build.logs || {})[route.logId];
    if (!lines) fail(`The requested log ${route.logId} was not found.`);
    return { count: lines.length, value: lines };
  }
  fail(`unexpected build REST call: ${method} ${resource}`, 2);
}

// The processes Azure Boards offers: each one's backlog type (its requirement category's
// default type), and the states of its types, in order, with their categories.
const PROCESSES = {
  Agile: {
    backlog: "User Story",
    states: {
      Feature: [
        ["New", "Proposed"],
        ["Active", "InProgress"],
        ["Resolved", "Resolved"],
        ["Closed", "Completed"],
        ["Removed", "Removed"],
      ],
      "User Story": [
        ["New", "Proposed"],
        ["Active", "InProgress"],
        ["Resolved", "Resolved"],
        ["Closed", "Completed"],
        ["Removed", "Removed"],
      ],
      Task: [
        ["New", "Proposed"],
        ["Active", "InProgress"],
        ["Closed", "Completed"],
        ["Removed", "Removed"],
      ],
    },
  },
  Scrum: {
    backlog: "Product Backlog Item",
    states: {
      "Product Backlog Item": [
        ["New", "Proposed"],
        ["Approved", "Proposed"],
        ["Committed", "InProgress"],
        ["Done", "Completed"],
        ["Removed", "Removed"],
      ],
      Task: [
        ["To Do", "Proposed"],
        ["In Progress", "InProgress"],
        ["Done", "Completed"],
        ["Removed", "Removed"],
      ],
    },
  },
  Basic: {
    backlog: "Issue",
    states: {
      Issue: [
        ["To Do", "Proposed"],
        ["Doing", "InProgress"],
        ["Done", "Completed"],
      ],
      Task: [
        ["To Do", "Proposed"],
        ["Doing", "InProgress"],
        ["Done", "Completed"],
      ],
    },
  },
  CMMI: {
    backlog: "Requirement",
    states: {
      Requirement: [
        ["Proposed", "Proposed"],
        ["Active", "InProgress"],
        ["Resolved", "Resolved"],
        ["Closed", "Completed"],
      ],
      Task: [
        ["Proposed", "Proposed"],
        ["Active", "InProgress"],
        ["Resolved", "Resolved"],
        ["Closed", "Completed"],
      ],
    },
  },
};

function boards() {
  if (!state.boards) fail("TF200016: The following project does not exist: app.");
  state.boards.items = state.boards.items || [];
  return state.boards;
}

function inProject() {
  inOrganization();
  if (flag("project") !== "app") fail("TF200016: The following project does not exist: x");
}

// Fails as Azure DevOps refuses an account without the permission work items need: reading
// them, or making and changing them (`write`).
function mayWorkItems(need) {
  const access = boards().access || "write";
  if (access === "none") {
    fail(`TF400813: The user '${state.user}' is not authorized to access this resource.`);
  }
  if (need === "write" && access !== "write") {
    fail("TF237111: The current user does not have permissions to save work items under the specified area path.");
  }
}

function statesOf(type) {
  const process = PROCESSES[boards().process || "Agile"];
  const states = process.states[type];
  if (!states) fail(`VS402323: Work item type ${type} does not exist.`);
  return states;
}

function workItem(id) {
  const item = boards().items.find((i) => String(i.id) === String(id).trim());
  if (!item) fail(`TF401232: Work item ${id} does not exist, or you do not have permissions to read it.`);
  return item;
}

// A work item as az shows it.
function shown(item) {
  const fields = {
    "System.TeamProject": item.project || "app",
    "System.WorkItemType": item.type,
    "System.Title": item.title,
    "System.State": item.state,
    "System.Description": item.description,
  };
  if (item.acceptanceCriteria) fields["Microsoft.VSTS.Common.AcceptanceCriteria"] = item.acceptanceCriteria;
  if (item.parent) fields["System.Parent"] = item.parent;
  if (item.assignedTo) fields["System.AssignedTo"] = { displayName: item.assignedTo, uniqueName: item.assignedTo };
  if (item.areaPath) fields["System.AreaPath"] = item.areaPath;
  if (item.tags) fields["System.Tags"] = item.tags;
  return {
    id: item.id,
    rev: item.rev || 1,
    fields,
    url: `${ORGANIZATION}/_apis/wit/workItems/${item.id}`,
    _links: { html: { href: `${ORGANIZATION}/app/_workitems/edit/${item.id}` } },
  };
}

// A REST call of Azure Boards' work item tracking API through `az devops invoke`: a category's
// default work item type, a work item type's states, and a work item's comments, which are added
// and deleted too.
function invokeWit(route) {
  if (flag("api-version") !== "7.1-preview") fail("unexpected API version");
  if (route.project !== "app") fail("TF200016: The following project does not exist: x");
  const resource = flag("resource");
  const method = flag("http-method");
  const file = flag("in-file");
  const body = file ? JSON.parse(fs.readFileSync(file, "utf8")) : null;
  record("invoked.jsonl", { area: "wit", resource, method, route, body });
  if (resource === "comments" && method === "POST") {
    mayWorkItems("write");
    const item = workItem(route.workItemId);
    item.comments.push({ text: body.text, by: state.user });
    save();
    return { workItemId: item.id, id: item.comments.length, version: 1, text: body.text };
  }
  if (resource === "comments" && method === "DELETE") {
    mayWorkItems("write");
    const item = workItem(route.workItemId);
    const comment = item.comments[Number(route.commentId) - 1];
    if (!comment || comment.deleted) fail(`TF401234: Comment ${route.commentId} does not exist.`);
    item.comments[Number(route.commentId) - 1] = { ...(typeof comment === "string" ? { text: comment } : comment), deleted: true };
    save();
    return null;
  }
  if (method !== "GET") fail(`unexpected work item tracking call: ${method} ${resource}`, 2);
  mayWorkItems("read");
  if (resource === "workItemTypeCategories") {
    if (route.category !== "Microsoft.RequirementCategory") fail(`unexpected category ${route.category}`, 2);
    const backlog = PROCESSES[boards().process || "Agile"].backlog;
    return {
      name: "Requirement Category",
      referenceName: route.category,
      defaultWorkItemType: { name: backlog },
      workItemTypes: [{ name: backlog }],
    };
  }
  if (resource === "workItemTypeStates") {
    const states = statesOf(route.type).map(([name, category]) => ({ name, color: "b2b2b2", category }));
    return { count: states.length, value: states };
  }
  if (resource === "comments") {
    const item = workItem(route.workItemId);
    if ((item.project || "app") !== route.project) {
      fail(`TF401232: Work item ${item.id} does not exist, or you do not have permissions to read it.`);
    }
    const comments = item.comments
      .map((comment, at) => {
        const { text, by, at: day, deleted } = typeof comment === "string" ? { text: comment } : comment;
        return deleted ? null : {
          workItemId: item.id,
          id: at + 1,
          version: 1,
          text,
          createdBy: { displayName: by || state.user, uniqueName: by ? undefined : state.user },
          createdDate: day || "2026-12-01T09:00:00Z",
        };
      })
      .filter(Boolean);
    comments.reverse();
    if (item.commentsPage) {
      const from = Number(queryParameters().continuationToken || 0);
      const page = comments.slice(from, from + item.commentsPage);
      const next = from + page.length;
      const more = next < comments.length ? { continuationToken: String(next) } : {};
      return { totalCount: comments.length, count: page.length, comments: page, ...more };
    }
    return { totalCount: comments.length, count: comments.length, comments };
  }
  if (resource === "updates") {
    // A work item's history (#2669): its `updates`, oldest first, each `{ changed, by,
    // assignedTo }` (`assignedTo` its new assignee, when the update changed it), paged with
    // `$skip` and `$top`.
    const item = workItem(route.id);
    const query = queryParameters();
    const skip = Number(query.$skip || 0);
    const top = Number(query.$top || 200);
    const updates = (item.updates || []).map((update, at) => {
      const fields = { "System.ChangedDate": { newValue: update.changed } };
      if (update.assignedTo) fields["System.AssignedTo"] = { newValue: { uniqueName: update.assignedTo } };
      const by = update.by || item.changedBy;
      return { id: at + 1, rev: at + 1, workItemId: item.id, revisedBy: { uniqueName: by }, fields };
    });
    const value = updates.slice(skip, skip + top);
    return { count: value.length, value };
  }
  fail(`unexpected work item tracking call: ${method} ${resource}`, 2);
}

// A REST call of Git's statuses API on a commit: a status set on it is kept with an ID of its
// own, and its statuses are listed, newest first.
function invokeStatuses(method, route, body) {
  state.statuses = state.statuses || {};
  const statuses = (state.statuses[route.commitId] = state.statuses[route.commitId] || []);
  if (method === "POST") {
    const status = { ...body, id: statuses.length + 1, createdBy: { uniqueName: state.user } };
    statuses.push(status);
    save();
    return status;
  }
  if (method === "GET") return { count: statuses.length, value: [...statuses].reverse() };
  fail(`unexpected REST call: ${method} statuses`, 2);
}

// The security namespaces of Git repositories' and Azure Pipelines' build permissions.
const GIT_NAMESPACE = "2e9eb7ed-3c0a-47d4-87c1-0ffdcd83602d";
const BUILD_NAMESPACE = "33344d9c-fc72-4d6f-aba5-fa317101a7e9";

// Whether the account lacks permission `bit` of security `namespace`: `deniedPermissions` lists
// those it lacks, each `<namespace>:<bit>`.
function denied(namespace, bit) {
  return (state.deniedPermissions || []).includes(`${namespace}:${bit}`);
}

// A REST call of Azure DevOps' security API through `az devops invoke`: whether the account has a
// permission, on each token it names (Git's `repoV2/project-id/app-id`, a project's builds by
// `project-id`).
function invokeSecurity(route, query) {
  const resource = flag("resource");
  const method = flag("http-method");
  record("invoked.jsonl", { area: "security", resource, method, route, query, body: null });
  if (resource !== "permissions" || method !== "GET") fail(`unexpected security REST call: ${method} ${resource}`, 2);
  const tokens = String(query.tokens || "").split(",");
  const known = { [GIT_NAMESPACE]: "repoV2/project-id/app-id", [BUILD_NAMESPACE]: "project-id" };
  if (!known[route.securityNamespaceId]) fail(`unexpected security namespace ${route.securityNamespaceId}`, 2);
  if (tokens.some((token) => token !== known[route.securityNamespaceId])) fail(`unexpected token ${query.tokens}`, 2);
  const value = tokens.map(() => !denied(route.securityNamespaceId, Number(route.permissions)));
  return { count: value.length, value };
}

// A REST call of Git's pushes API: a commit on a branch, from its tip only, as the account may
// with Contribute. Azure DevOps refuses a push to a branch whose required policies take changes
// only through pull requests, and an add of a file that is there already. The commit is made in
// the local repository, so the branch has the files it adds. Each push adds a line to
// added.jsonl.
function invokePushes(body) {
  const [update] = body.refUpdates || [];
  const [commit] = body.commits || [];
  if (!update || !update.name.startsWith("refs/heads/") || !commit) fail("unexpected push", 2);
  if (denied(GIT_NAMESPACE, 4)) fail("TF401027: You need the Git 'GenericContribute' permission to perform this action.");
  if ((state.branchPolicies || []).some((p) => p.isBlocking !== false && p.isEnabled !== false)) {
    fail("TF402455: Pushes to this branch are not permitted; you must use a pull request to update this branch.");
  }
  const tip = tipOf(update.name.slice("refs/heads/".length));
  if (update.oldObjectId !== tip) {
    fail(`TF401028: The reference '${update.name}' has already been updated by another client.`);
  }
  const index = path.join(dir, `push-${process.pid}.index`);
  const indexed = (gitArgs, input) =>
    execFileSync("git", ["--git-dir", state.origin, ...gitArgs], {
      encoding: "utf8",
      input,
      env: { ...process.env, GIT_INDEX_FILE: index, GIT_AUTHOR_NAME: state.user, GIT_AUTHOR_EMAIL: state.user,
        GIT_COMMITTER_NAME: state.user, GIT_COMMITTER_EMAIL: state.user },
    }).trim();
  let newObjectId;
  const exists = (file) => {
    try {
      execFileSync("git", ["--git-dir", state.origin, "cat-file", "-e", `${tip}:${file}`], { stdio: "ignore" });
      return true;
    } catch {
      return false;
    }
  };
  for (const change of commit.changes || []) {
    if (change.changeType !== "add" || change.newContent?.contentType !== "rawtext") fail("unexpected change", 2);
    if (exists(change.item.path.replace(/^\//, ""))) {
      fail(`TF401028: The path '${change.item.path}' specified in the add operation already exists. Please specify a new path.`);
    }
  }
  try {
    indexed(["read-tree", tip]);
    for (const change of commit.changes) {
      const blob = indexed(["hash-object", "-w", "--stdin"], change.newContent.content);
      indexed(["update-index", "--add", "--cacheinfo", `100644,${blob},${change.item.path.replace(/^\//, "")}`]);
    }
    const tree = indexed(["write-tree"]);
    newObjectId = indexed(["commit-tree", tree, "-p", tip, "-m", commit.comment]);
    indexed(["update-ref", update.name, newObjectId, tip]);
  } finally {
    fs.rmSync(index, { force: true });
  }
  record("added.jsonl", { push: body });
  return { pushId: 1, refUpdates: [{ ...update, newObjectId }], commits: body.commits };
}

// A REST call of Azure DevOps' Git API through `az devops invoke`.
function invoke() {
  inOrganization();
  if (flag("area") === "wit") return invokeWit(routeParameters());
  // Pull request labels (tags), Git's merges API and its file diffs are offered only as previews.
  const merges = flag("area") === "git" && flag("resource") === "merges";
  const labels = flag("resource") === "pullRequestLabels";
  const fileDiffs = flag("area") === "git" && flag("resource") === "fileDiffs";
  const version = labels || fileDiffs ? "7.1-preview.1" : merges ? "7.1-preview" : "7.1";
  if (flag("api-version") !== version) fail("unexpected API version");
  if (flag("area") === "build") return invokeBuild(routeParameters());
  if (flag("area") === "security") return invokeSecurity(routeParameters(), queryParameters());
  if (flag("area") !== "git") fail("unexpected API area");
  const route = routeParameters();
  const query = queryParameters();
  const resource = flag("resource");
  const method = flag("http-method");
  const file = flag("in-file");
  const body = file ? JSON.parse(fs.readFileSync(file, "utf8")) : null;
  record("invoked.jsonl", { resource, method, route, query, body });
  if (route.project !== "app") fail("TF200016: The following project does not exist: x");
  if (merges) return invokeMerges(method, route, body);
  if (route.repositoryId !== "app") fail("TF401019: no such repository");
  if (resource === "refs" && method === "POST") return invokeRefs(body);
  if (resource === "pushes" && method === "POST") return invokePushes(body);
  if (resource === "diffs" && method === "GET") return state.origin ? invokeDiffs(query) : pullDiffs(query);
  if (resource === "fileDiffs" && method === "POST") return invokeFileDiffs(body);
  if (resource === "items" && method === "GET") return invokeItems(query);
  if (resource === "statuses") return invokeStatuses(method, route, body);
  if (resource === "commits" && method === "GET" && route.commitId) {
    // A commit of a pull request's `commits`, with its whole message.
    const found = (state.prs || [])
      .flatMap((p) => p.commits || [])
      .find((c) => c.commitId === route.commitId);
    if (!found) fail(`TF401175: The commit ${route.commitId} was not found.`);
    return { commitId: found.commitId, comment: found.comment };
  }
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
  // Its pushes (#4783): `state.iterations`, by pull request.
  if (resource === "pullRequestIterations" && method === "GET") {
    const value = (state.iterations || {})[String(pr.pullRequestId)] || [];
    return { count: value.length, value };
  }
  if (resource === "pullRequestCommits" && method === "GET") {
    // Its `commits`, newest first, each message cut at 100 characters, as Azure DevOps cuts a
    // long one.
    const value = [...(pr.commits || [])].reverse().map((c) =>
      c.comment.length > 100
        ? { commitId: c.commitId, comment: c.comment.slice(0, 100), commentTruncated: true }
        : { commitId: c.commitId, comment: c.comment },
    );
    return { count: value.length, value };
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
  if (resource === "pullRequestThreadComments" && method === "DELETE") {
    // The Inbox's handlers' actions undone (#2188): Azure DevOps keeps a deleted comment,
    // marked so.
    const found = thread();
    const comment = found.comments.find((c) => String(c.id) === route.commentId && !c.isDeleted);
    if (!comment) fail("TF401181: The requested pull request comment was not found.");
    comment.isDeleted = true;
    save();
    return null;
  }
  if (resource === "pullRequestLabels" && method === "POST") {
    // A tag the pull request has already is answered as it is, as Azure DevOps does; one in
    // `refusedTags` is refused.
    if ((state.refusedTags || []).includes(body.name)) fail(`VS403671: The tag ${body.name} is not allowed.`);
    pr.labels = pr.labels || [];
    let tag = pr.labels.find((l) => l.name.toLowerCase() === String(body.name).toLowerCase());
    if (!tag) {
      tag = { id: `tag-${body.name}`, name: body.name, active: true };
      pr.labels.push(tag);
      save();
    }
    return tag;
  }
  if (resource === "pullRequestReviewers" && method === "PUT") {
    const reviewer = (pr.reviewers || []).find((r) => r.id === route.reviewerId);
    if (!reviewer) fail("TF401179: The reviewer was not found on the pull request.");
    if (body.isRequired !== undefined) reviewer.isRequired = body.isRequired;
    save();
    return reviewer;
  }
  if (resource === "pullRequests" && method === "PATCH") {
    if (Object.keys(body).join() === "description") {
      // A new description, whole (#4643): Azure DevOps refuses one over its limit.
      if (body.description.length > 4000) fail("TF400898: The description is too long.");
      pr.description = body.description;
      save();
      record("descriptions.jsonl", pr.description);
      return pr;
    }
    if (body.status !== "completed") fail("unexpected pull request update");
    if (pr.status !== "active") fail("TF401171: The pull request isn't active.");
    if (body.lastMergeSourceCommit?.commitId !== pr.lastMergeSourceCommit.commitId) {
      fail("TF401192: The source branch of the pull request was updated.");
    }
    evaluateLinks(pr);
    if (!body.bypassPolicy && !policiesPass()) fail("TF401027: The pull request's policies aren't met.");
    const strategy = body.completionOptions?.mergeStrategy || "noFastForward";
    if (!mergeTypeAllowed(pr, strategy)) {
      fail(`TF401404: The merge strategy '${strategy}' isn't allowed by the target branch's policy.`);
    }
    if (state.realMerges) {
      mergeInto(pr, body.completionOptions?.mergeCommitMessage || `Merged PR ${pr.pullRequestId}`);
    }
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
// The commands Azure DevOps fails for now (`failing`), as it does on a server error.
if ((state.failing || []).includes(command)) fail("TF400898: An Internal Error Occurred.");

if (command.startsWith("account show")) {
  if (!state.user) fail("Please run 'az login' to setup account.");
  const tenant = state.tenant ? { tenantId: state.tenant } : {};
  console.log(JSON.stringify({ name: "Fixture subscription", user: { name: state.user, type: "user" }, ...tenant }));
} else if (command.startsWith("account get-access-token")) {
  if (flag("resource") !== "499b84ac-1321-427f-aa17-267ca6975798") fail("not Azure DevOps' resource");
  console.log(JSON.stringify({ accessToken: "fake-aad-token", tokenType: "Bearer" }));
} else if (command === "repos show") {
  // Its project is private unless `visibility` says otherwise (the Inbox's handlers' tests).
  inRepository();
  console.log(
    JSON.stringify({
      id: "app-id",
      name: "app",
      defaultBranch: "refs/heads/main",
      project: { id: "project-id", name: "app", visibility: state.visibility || "private" },
    }),
  );
} else if (command === "repos policy build create") {
  // Makes a pipeline (`definitions`) a build validation of a branch (`branchPolicies`), as the
  // account may with Edit policies.
  inOrganization();
  if (flag("project") !== "app" || flag("repository-id") !== "app-id") {
    fail("TF401019: The Git repository with name or identifier x does not exist or you do not have permissions");
  }
  if (denied(GIT_NAMESPACE, 2048)) fail("TF401027: You need the Git 'Edit policies' permission to perform this action.");
  const definition = (state.definitions || []).find((d) => String(d.id) === flag("build-definition-id"));
  if (!definition) fail(`Pipeline definition with id ${flag("build-definition-id")} does not exist.`);
  const policy = {
    id: (state.branchPolicies || []).length + 1,
    isBlocking: flag("blocking") === "true",
    isEnabled: flag("enabled") === "true",
    type: { id: "0609b952-1397-4640-95ec-e00a01b2c241", displayName: "Build" },
    settings: {
      buildDefinitionId: definition.id,
      displayName: flag("display-name"),
      manualQueueOnly: flag("manual-queue-only") === "true",
      queueOnSourceUpdateOnly: flag("queue-on-source-update-only") === "true",
      validDuration: Number(flag("valid-duration")),
      scope: [{ refName: flag("branch"), matchKind: "Exact", repositoryId: "app-id" }],
    },
  };
  state.branchPolicies = [...(state.branchPolicies || []), policy];
  save();
  record("added.jsonl", { policy });
  console.log(JSON.stringify(policy));
} else if (command === "repos policy list") {
  // The branch policies of acme/app/app (`branchPolicies`), by its ID and a branch.
  inOrganization();
  if (flag("project") !== "app" || flag("repository-id") !== "app-id") {
    fail("TF401019: The Git repository with name or identifier x does not exist or you do not have permissions");
  }
  if (!(flag("branch") || "").startsWith("refs/heads/")) fail("unexpected branch");
  console.log(JSON.stringify(state.branchPolicies || []));
} else if (command === "repos pr list") {
  inRepository();
  if (flag("reviewer") !== undefined) {
    // The Inbox's (#2192): the active pull requests with the signed-in user (`me`) among their
    // `reviewers`, as they are.
    if (flag("reviewer") !== "me" || flag("status") !== "active") fail("unexpected pull request list", 2);
    const reviewing = (pr) => (pr.reviewers || []).some((r) => r.uniqueName === state.user);
    const listed = state.prs.filter((pr) => pr.status === "active" && reviewing(pr));
    console.log(JSON.stringify(listed.map(asListed)));
  } else if (flag("source-branch") === undefined) {
    // The assigned-work handler's follow-throughs (#2193): the repository's pull requests of the
    // status asked for (`all`, or `active` by default), newest first, `--top` of them at most.
    const status = flag("status") || "active";
    const listed = (state.prs || [])
      .filter((pr) => status === "all" || pr.status === status)
      .sort((a, b) => b.pullRequestId - a.pullRequestId)
      .slice(0, Number(flag("top") || 100));
    console.log(JSON.stringify(listed.map(asListed)));
  } else {
    const source = `refs/heads/${flag("source-branch")}`;
    const listed = state.prs.filter((pr) => pr.sourceRefName === source).map(follow);
    console.log(JSON.stringify(listed.map(asListed)));
  }
} else if (command === "repos ref list") {
  // The branches whose names start with the filter, as Azure DevOps lists them.
  inRepository();
  const filter = flag("filter") || "";
  if (!filter.startsWith("heads/")) fail("unexpected ref filter");
  const refs = state.origin ? originGit(["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads/"])
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [name, objectId] = line.split(" ");
      return { name, objectId };
    }) : state.prs.map((pr) => ({
      name: pr.targetRefName, objectId: state.targetTip ?? pr.lastMergeTargetCommit.commitId,
    }));
  const listed = refs.filter((ref) => ref.name.startsWith(`refs/${filter}`));
  console.log(JSON.stringify(listed));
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
  const description = pr.description || "";
  const printed = state.dropsNonAscii ? { ...pr, description: description.replace(/[^\x00-\x7f]/g, "") } : pr;
  const query = flag("query");
  if (query === undefined) {
    console.log(JSON.stringify(printed));
  } else if (query === "{pr: @, length: length(not_null(description, ''))}") {
    console.log(JSON.stringify({ pr: printed, length: [...description].length }));
  } else {
    fail(`unexpected query ${query}`, 2);
  }
} else if (command === "repos pr policy list") {
  inOrganization();
  const pr = pullRequest(flag("id"));
  state.policyLists = (state.policyLists || 0) + 1;
  if (state.unlinkOnce && (pr.workItemRefs || []).length) {
    const items = pr.workItemRefs.map((ref) => Number(ref.id));
    record("workitems.jsonl", { unlinkedPullRequest: pr.pullRequestId, items });
    pr.workItemRefs = [];
    delete state.unlinkOnce;
  }
  // A build validation queued again with `queuedBuildAfter` gets its build only now, passed.
  for (const p of state.policies || []) {
    if (p.listsWithoutBuild === undefined) continue;
    if (p.listsWithoutBuild > 0) {
      p.listsWithoutBuild -= 1;
      continue;
    }
    delete p.listsWithoutBuild;
    p.status = "approved";
    p.context = { buildId: newBuild(pr, "completed"), isExpired: false };
  }
  if (state.policiesPassAfter !== undefined && state.policyLists >= state.policiesPassAfter) {
    for (const p of state.policies || []) p.status = "approved";
  }
  evaluateLinks(pr);
  if (state.pushedAfterPolicies) {
    pr.lastMergeSourceCommit = { commitId: state.pushedAfterPolicies };
    delete state.pushedAfterPolicies;
  }
  save();
  console.log(JSON.stringify(state.policies || []));
} else if (command === "repos pr work-item list") {
  // The work items a pull request is linked to, as az shows them: reading them needs the
  // account's Work Items (Read).
  inOrganization();
  const refs = pullRequest(flag("id")).workItemRefs || [];
  if (refs.length) mayWorkItems("read");
  console.log(JSON.stringify(refs.map((ref) => shown(workItem(ref.id)))));
} else if (command === "repos pr work-item add") {
  // Links a pull request to work items, each given an artifact link to it (Work Items (Read &
  // write)); az answers the work items it is linked to.
  inOrganization();
  const pr = pullRequest(flag("id"));
  mayWorkItems("write");
  pr.workItemRefs = pr.workItemRefs || [];
  for (const id of String(flag("work-items") || "").split(/\s+/).filter(Boolean)) {
    const item = workItem(id);
    if (pr.workItemRefs.some((ref) => ref.id === String(item.id))) continue;
    pr.workItemRefs.push({ id: String(item.id), url: `${ORGANIZATION}/_apis/wit/workItems/${item.id}` });
    item.rev = (item.rev || 1) + 1;
    record("workitems.jsonl", { pullRequest: pr.pullRequestId, item: item.id });
  }
  save();
  console.log(JSON.stringify(pr.workItemRefs.map((ref) => shown(workItem(ref.id)))));
} else if (command === "repos pr set-vote") {
  // The Inbox's handlers' approvals (#2188): the signed-in user's vote on a pull request, among
  // its reviewers, added as an optional one when they aren't; each vote adds a line to
  // votes.jsonl.
  inOrganization();
  const pr = pullRequest(flag("id"));
  const votes = { approve: 10, "approve-with-suggestions": 5, reset: 0, "wait-for-author": -5, reject: -10 };
  const vote = votes[flag("vote")];
  if (vote === undefined) fail(`unexpected vote ${flag("vote")}`, 2);
  pr.reviewers = pr.reviewers || [];
  let reviewer = pr.reviewers.find((r) => r.uniqueName === state.user);
  if (!reviewer) {
    reviewer = { id: `id-${state.user}`, uniqueName: state.user, displayName: state.user, vote: 0, isRequired: false };
    pr.reviewers.push(reviewer);
  }
  reviewer.vote = vote;
  save();
  record("votes.jsonl", { id: pr.pullRequestId, vote });
  console.log(JSON.stringify(reviewer));
} else if (command === "repos pr reviewer add") {
  // Adds the users `--reviewers` names, by email, as optional reviewers (az adds no required
  // one); az answers the pull request's reviewers. One `users` doesn't have isn't found.
  inOrganization();
  const pr = pullRequest(flag("id"));
  pr.reviewers = pr.reviewers || [];
  // A user is their email, or, like a guest whose uniqueName isn't their email, `{ email,
  // uniqueName }`.
  const users = (state.users || []).map((u) => (typeof u === "string" ? { email: u, uniqueName: u } : u));
  for (const name of String(flag("reviewers") || "").split(/\s+/).filter(Boolean)) {
    const user = users.find((u) => u.email.toLowerCase() === name.toLowerCase());
    if (!user) fail(`Could not resolve identity: ${name}`);
    if (pr.reviewers.some((r) => r.uniqueName === user.uniqueName)) continue;
    pr.reviewers.push({
      id: `id-${user.uniqueName}`,
      uniqueName: user.uniqueName,
      displayName: user.email,
      vote: 0,
      isRequired: false,
    });
  }
  save();
  record("reviewers.jsonl", { id: pr.pullRequestId, reviewers: flag("reviewers") });
  console.log(JSON.stringify(pr.reviewers));
} else if (command === "repos pr policy queue") {
  // Queues a policy's evaluation again: a build validation gets a new build, running; with
  // `queuedBuildAfter`, it reads queued, without a build, for that many listings first.
  inOrganization();
  const pr = pullRequest(flag("id"));
  const id = flag("evaluation-id");
  const evaluation = (state.policies || []).find((p) => p.evaluationId === id);
  if (!evaluation) fail("TF401182: The policy evaluation was not found.");
  if (state.queuedBuildAfter) {
    evaluation.status = "queued";
    evaluation.context = {};
    evaluation.listsWithoutBuild = state.queuedBuildAfter;
  } else {
    evaluation.status = "running";
    evaluation.context = { buildId: newBuild(pr, "inProgress"), isExpired: false };
  }
  save();
  record("queued.jsonl", { id: flag("id"), evaluationId: id });
  console.log(JSON.stringify(evaluation));
} else if (command === "pipelines create") {
  // Creates a YAML pipeline (`definitions`) of acme/app/app, as the account may with Edit build
  // pipeline; `--skip-first-run` keeps it from running.
  inRepository();
  if ((flag("repository-type") || "").toLowerCase() !== "tfsgit") fail("unexpected repository type");
  if (denied(BUILD_NAMESPACE, 2048)) fail("TF215106: Access denied. The user needs Edit build pipeline permissions.");
  if (flag("skip-first-run") !== "true") fail("unexpected first run", 2);
  const definitions = state.definitions || [];
  if (definitions.some((d) => d.name === flag("name"))) fail(`A pipeline named ${flag("name")} already exists.`);
  const definition = {
    id: definitions.reduce((max, d) => Math.max(max, d.id), 0) + 1,
    name: flag("name"),
    yamlFilename: flag("yml-path"),
    branch: flag("branch"),
  };
  state.definitions = [...definitions, definition];
  save();
  record("added.jsonl", { pipeline: definition });
  console.log(JSON.stringify({ id: definition.id, name: definition.name, process: { type: 2, yamlFilename: definition.yamlFilename } }));
} else if (command === "pipelines list") {
  // The Azure Pipelines pipelines (`definitions`) that build a repository on Azure Repos.
  inRepository();
  if ((flag("repository-type") || "").toLowerCase() !== "tfsgit") fail("unexpected repository type");
  const listed = (state.definitions || []).map(({ id, name }) => ({ id, name, path: "\\" }));
  console.log(JSON.stringify(listed));
} else if (command === "pipelines show") {
  inOrganization();
  if (flag("project") !== "app") fail("TF200016: The following project does not exist: x");
  const found = (state.definitions || []).find((d) => String(d.id) === flag("id"));
  if (!found) fail(`Pipeline definition with id ${flag("id")} does not exist.`);
  const process = found.yamlFilename ? { type: 2, yamlFilename: found.yamlFilename } : { type: 1 };
  console.log(JSON.stringify({ id: found.id, name: found.name, process, repository: { name: "app", type: "TfsGit" } }));
} else if (command === "pipelines build show") {
  // An Azure Pipelines build, as `pipelines` in the state has it; one queued here runs, then
  // completes (see `runQueued`).
  inProject();
  const build = (state.pipelines || {})[flag("id")];
  if (!build || !build.show) fail(`TF215015: The requested build ${flag("id")} could not be found.`);
  if (build.queued) runQueued(build);
  console.log(JSON.stringify({ id: Number(flag("id")), ...build.show }));
} else if (command === "pipelines build queue") {
  // Queues a build of a pipeline (`definitions`) on a branch at a commit on it, as the account.
  inProject();
  const definition = (state.definitions || []).find((d) => String(d.id) === flag("definition-id"));
  if (!definition) fail(`TF401019: The pipeline ${flag("definition-id")} was not found.`);
  if (state.queueRefused) {
    fail(
      `TF215106: Access denied. ${state.user} needs Queue builds permissions for build pipeline ` +
        `${definition.id} in team project app to perform the action.`,
    );
  }
  const branch = flag("branch") || "";
  const commit = flag("commit-id") || "";
  if (!branch.startsWith("refs/heads/") || !/^[0-9a-f]{40}$/.test(commit)) fail("unexpected build request");
  if (!contains(branch, commit)) fail(`TF400898: The commit ${commit} isn't on ${branch}.`);
  state.builds = (state.builds || 0) + 1;
  const id = 100 + state.builds;
  state.pipelines = state.pipelines || {};
  state.pipelines[id] = {
    queued: true,
    show: {
      status: "notStarted",
      result: null,
      definition: { id: definition.id, name: definition.name },
      sourceBranch: branch,
      sourceVersion: commit,
      requestedFor: { uniqueName: state.user },
    },
  };
  save();
  record("queued-builds.jsonl", { id, definition: definition.id, branch, commit });
  console.log(JSON.stringify({ id, ...state.pipelines[id].show }));
} else if (command === "devops invoke") {
  console.log(JSON.stringify(invoke()));
} else if (command === "boards work-item create") {
  inProject();
  mayWorkItems("write");
  const type = flag("type");
  const items = boards().items;
  const item = {
    id: items.reduce((max, i) => Math.max(max, i.id), 0) + 1,
    rev: 1,
    type,
    title: flag("title"),
    description: flag("description") || "",
    state: statesOf(type)[0][0],
    parent: null,
    comments: [],
  };
  items.push(item);
  save();
  record("workitems.jsonl", { made: item.id, type, title: item.title });
  console.log(JSON.stringify(shown(item)));
} else if (command === "boards work-item update") {
  inOrganization();
  mayWorkItems("write");
  const item = workItem(flag("id"));
  const next = flag("state");
  if (next !== undefined) {
    if (!statesOf(item.type).some(([name]) => name === next)) {
      fail("TF401320: Rule Error for field State. Error code: LimitedToValues.");
    }
    item.state = next;
  }
  const comment = flag("discussion");
  if (comment !== undefined) item.comments.push(comment);
  // Azure Boards makes the change, but its answer never comes.
  const lost = next !== undefined && boards().losesAnswer;
  if (lost) {
    delete boards().losesAnswer;
    item.stateChanged = "2026-12-01T10:00:00Z";
  }
  item.rev = (item.rev || 1) + 1;
  save();
  record("workitems.jsonl", { changed: item.id, state: next ?? null, comment: comment ?? null });
  if (lost) fail("Connection aborted: no answer came.");
  console.log(JSON.stringify(shown(item)));
} else if (command === "boards work-item relation add") {
  inOrganization();
  mayWorkItems("write");
  const item = workItem(flag("id"));
  if ((flag("relation-type") || "").toLowerCase() !== "child") fail("unexpected relation type", 2);
  const children = (flag("target-id") || "").split(",").map(workItem);
  for (const child of children) child.parent = item.id;
  item.rev = (item.rev || 1) + 1;
  save();
  record("workitems.jsonl", { linked: item.id, children: children.map((c) => c.id) });
  console.log(JSON.stringify(shown(item)));
} else if (command === "boards work-item show") {
  inOrganization();
  mayWorkItems("read");
  console.log(JSON.stringify(shown(workItem(flag("id")))));
} else if (command === "boards work-item delete") {
  // The Inbox's handlers' filed work items, undone (#2188): to the project's recycle bin, without
  // asking (`--yes`).
  inOrganization();
  mayWorkItems("write");
  if (!args.includes("--yes")) fail("unexpected prompt", 2);
  const item = workItem(flag("id"));
  boards().items = boards().items.filter((i) => i !== item);
  save();
  record("workitems.jsonl", { deleted: item.id });
  console.log(JSON.stringify({ id: item.id, code: 200 }));
} else if (command === "boards query") {
  // The Inbox's (#2192): the work items of project app assigned to the signed-in user
  // (`assignedTo`) that changed (`changed`, by `changedBy`) on or after the day the WIQL query
  // names, newest first, as az lists them; or the one whose `[System.Id]` it names, if it is
  // assigned to them (#2193); or, of those whose IDs it lists (`[System.Id] IN (...)`), the
  // ones assigned to them as of the time its `ASOF` names (#2669): since `assignedAt`, when a
  // work item has one, else always. Reading them needs the account's Work Items (Read).
  inProject();
  mayWorkItems("read");
  const wiql = flag("wiql") || "";
  const day = (wiql.match(/\[System\.ChangedDate\] >= '(\d{4}-\d{2}-\d{2})'/) || [])[1];
  const id = (wiql.match(/\[System\.Id\] = (\d+)/) || [])[1];
  const ids = (wiql.match(/\[System\.Id\] IN \(([\d, ]+)\)/) || [])[1];
  const asOf = (wiql.match(/ ASOF '([^']+)'\s*$/) || [])[1];
  if (ids && !asOf && wiql.includes("[System.State]") && !wiql.includes("@Me")) {
    // The Inbox's done elsewhere (#2892): the state, assignee and when it closed (`closed`) or
    // last changed state (`stateChanged`) of each listed work item, whoever it is assigned to.
    const wanted = ids.split(",").map((n) => n.trim());
    const listed = boards()
      .items.filter((item) => wanted.includes(String(item.id)))
      .map((item) => {
        const listedItem = shown(item);
        listedItem.fields["System.Id"] = item.id;
        if (item.closed) listedItem.fields["Microsoft.VSTS.Common.ClosedDate"] = item.closed;
        if (item.stateChanged) listedItem.fields["Microsoft.VSTS.Common.StateChangeDate"] = item.stateChanged;
        return listedItem;
      });
    console.log(JSON.stringify(listed));
    process.exit(0);
  }
  if (!wiql.includes("[System.AssignedTo] = @Me")) fail("unexpected query", 2);
  let listed;
  if (ids || asOf) {
    if (!ids || !asOf || day || id) fail("unexpected query", 2);
    const wanted = ids.split(",").map((n) => n.trim());
    listed = boards()
      .items.filter((item) => wanted.includes(String(item.id)) && item.assignedTo === state.user)
      .filter((item) => !item.assignedAt || item.assignedAt <= asOf)
      .map((item) => ({ id: item.id, fields: { "System.Id": item.id } }));
  } else {
    if (!day && !id) fail("unexpected query", 2);
    listed = boards()
      .items.filter((item) => item.assignedTo === state.user && (id ? String(item.id) === id : (item.changed || "") >= day))
      .sort((a, b) => (b.changed || "").localeCompare(a.changed || ""))
      .map((item) => {
        const listedItem = shown(item);
        listedItem.fields["System.ChangedDate"] = item.changed;
        listedItem.fields["System.ChangedBy"] = { displayName: item.changedBy, uniqueName: item.changedBy };
        return listedItem;
      });
  }
  console.log(JSON.stringify(listed));
} else {
  fail(`unexpected call: ${args.join(" ")}`, 2);
}
