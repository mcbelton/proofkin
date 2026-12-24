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
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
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
      issue(105, "Flaky test: login-form-renders-on-small-screens", { labels: ["bug", "Sev2", "P1"] }),
      issue(106, "Old onboarding copy", { open: false, status: "Done" }),
    ],
    labels: [["LA1", "feature"], ["LA2", "bug"], ["LA3", "Sev2"], ["LA4", "P1"]],
    comments: 0,
  };
}

/** An error the fake GitHub CLI reports as it is, with no stack: main() prints it and fails. */
class FakeGhError extends Error {}

/** What went wrong doing `doing` to `file`: its path and the error's code (#2698). */
const fsError = (error, doing, file) =>
  new FakeGhError(`the fake GitHub couldn't ${doing} ${file}: ${error.code ?? "error"} (${error.message})`);

const sleep = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

/** Runs `action`, trying again for up to a second on Windows' passing sharing errors (a file
 * being deleted, or held a moment by a scanner); any other error, or one that stays, is
 * thrown as it is. */
function brief(action) {
  const until = Date.now() + 1000;
  for (;;) {
    try {
      return action();
    } catch (error) {
      const passing = process.platform === "win32" && ["EPERM", "EACCES", "EBUSY"].includes(error.code);
      if (!passing || Date.now() > until) throw error;
      sleep(10);
    }
  }
}

/** Removes `file` if it is there. */
function remove(file, doing) {
  try {
    brief(() => fs.unlinkSync(file));
  } catch (error) {
    if (error.code !== "ENOENT") throw fsError(error, doing, file);
  }
}

/** A process's state and start time from Linux's /proc, or null where there is none. */
function procStat(pid) {
  try {
    const text = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
    const fields = text.slice(text.lastIndexOf(")") + 2).split(" ");
    return { state: fields[0], start: fields[19] };
  } catch {
    return null;
  }
}

/** This process, as the owner a lock records: its pid, its start time (so a later process
 * given the same pid isn't taken for it), and a token no other owner has. */
function thisOwner() {
  const token = `${process.pid}-${crypto.randomBytes(8).toString("hex")}`;
  return { pid: process.pid, start: procStat(process.pid)?.start ?? null, host: os.hostname(), token };
}

/** Whether the process that took a lock still runs: a pid that is gone, a zombie, or a pid now
 * another process's (a different start time) is not; one on another host, or that this
 * process may not signal, counts as running. */
function ownerAlive(owner) {
  if (owner.host && owner.host !== os.hostname()) return true;
  try {
    process.kill(owner.pid, 0);
  } catch (error) {
    if (error.code === "ESRCH") return false;
    if (error.code !== "EPERM") throw fsError(error, "check the lock's owner", `pid ${owner.pid}`);
  }
  const stat = procStat(owner.pid);
  if (stat && (stat.state === "Z" || stat.state === "X")) return false;
  if (stat && owner.start && stat.start !== owner.start) return false;
  return true;
}

/** How old a lock that names no owner must be to count as left behind. No taker makes one (a
 * lock appears with its owner's name in it), so it is a damaged or hand-made file, and never
 * becomes a running owner's lock. */
const NAMELESS_STALE_MS = 5000;

/** The owner a lock file records; for one that names none, `{ nameless: true, id, age }`, the
 * id telling this file from a later one; or null once the lock is gone. */
function lockOwner(lock) {
  let text;
  let stat;
  try {
    text = brief(() => fs.readFileSync(lock, "utf8"));
    stat = fs.statSync(lock);
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw fsError(error, "read the lock", lock);
  }
  try {
    const owner = JSON.parse(text);
    if (Number.isInteger(owner?.pid) && owner.pid > 0 && /^[\w-]+$/.test(owner.token ?? "")) return owner;
  } catch {}
  return { nameless: true, id: `nameless-${stat.ino}-${Math.round(stat.mtimeMs)}`, age: Date.now() - stat.mtimeMs };
}

/** What tells the lock `held` from any other: its owner's token. */
const lockId = (held) => (held?.nameless ? held.id : held?.token);

/** Whether the lock `held` was left behind: its owner is gone, or it names none and is old. */
const leftBehind = (held) => (held.nameless ? held.age > NAMELESS_STALE_MS : !ownerAlive(held));

/** The break files of the lock `id`: the first, then one more for each whose maker was gone. */
const breakerName = (lock, id, n) => `${lock}.${id}.break${n ? n : ""}`;

/** The file a taker writes its owner record to before publishing it as `target` (a lock or a
 * break file). */
const recordName = (target, owner) => `${target}.${owner.token}.owner`;

/** Removes the lock left behind (`held`), and the state its owner was writing, for `owner`;
 * false if a running waiter is doing it. Only the waiter that makes a break file of that lock
 * does it, and only while the lock is still the one it found: no other process removes that
 * lock, and no taker writes to a lock once it is there, so it can't change between that look
 * and the removal, and a lock taken since is never removed. A break file is published like a
 * lock, naming its maker from the moment it is there, so a maker delayed while making it is
 * never taken for one that was stopped. One whose maker was stopped (#2698) is passed over for
 * the next, never removed while its lock is there, as a waiter that found it running may be
 * removing that lock now. Once the lock is gone, so are its break files. `marking`, for tests,
 * is called once a break file's record is written, before it is published; `breaking` just
 * before the removal. */
function breakLock(file, lock, held, owner, { marking, breaking } = {}) {
  const id = lockId(held);
  let made = 0;
  for (; ; made++) {
    const breaker = breakerName(lock, id, made);
    if (publish(breaker, owner, marking, "make the lock's break file")) break;
    const maker = lockOwner(breaker);
    // Gone: its maker removed it with the lock, so look at the lock again.
    if (!maker) return true;
    if (!leftBehind(maker)) return false;
  }
  try {
    if (lockId(lockOwner(lock)) !== id) return true;
    breaking?.();
    remove(lock, "remove the lock left behind");
    if (!held.nameless) {
      remove(recordName(lock, held), "remove its dead owner's record");
      remove(`${file}.${held.token}.tmp`, "remove the state its dead owner was writing");
    }
    return true;
  } finally {
    for (let n = made; n >= 0; n--) remove(breakerName(lock, id, n), "remove the lock's break file");
  }
}

/** Publishes `owner`'s record as `target`, a lock or a break file: written whole to a file of
 * its own, then linked as `target`, which only one process can do. So `target` names its owner
 * from the moment it is there, and no taker, however delayed, writes to a lock another process
 * may be taking back. True if it made `target`, false if there was one. `hook`, for tests, is
 * called once the record is written, before it is published. */
function publish(target, owner, hook, doing) {
  const record = recordName(target, owner);
  try {
    fs.writeFileSync(record, JSON.stringify(owner), { flag: "wx" });
  } catch (error) {
    remove(record, "remove the owner record it couldn't write");
    throw fsError(error, "write the owner record", record);
  }
  let linked = false;
  try {
    hook?.();
    try {
      brief(() => fs.linkSync(record, target));
      linked = true;
    } catch (error) {
      if (error.code === "EEXIST") return false;
      throw fsError(error, doing, target);
    }
  } finally {
    try {
      remove(record, "remove the owner record");
    } catch (error) {
      if (linked) releaseLock(target, owner);
      throw error;
    }
  }
  return true;
}

/** Takes the lock on `file` for `owner` (see publish). A lock left behind is removed; one
 * whose owner runs is waited on, for up to `timeoutMs`, and never taken. `taking`, for tests,
 * is publish's hook for the lock; `marking` and `breaking` are breakLock's. */
function takeLock(file, lock, owner, timeoutMs, { taking, marking, breaking } = {}) {
  const until = Date.now() + timeoutMs;
  for (;;) {
    if (publish(lock, owner, taking, "take the lock")) return;
    const held = lockOwner(lock);
    const stale = held && leftBehind(held);
    if (stale && breakLock(file, lock, held, owner, { marking, breaking })) continue;
    if (Date.now() > until) {
      let by = "";
      if (held?.nameless) by = ", which names no owner,";
      else if (stale) by = ` by pid ${held.pid}, which is gone, while another gh call took it back,`;
      else if (held) by = ` by pid ${held.pid}, which still runs,`;
      throw new FakeGhError(`the fake GitHub's state stayed locked${by} for ${timeoutMs / 1000} s: ${lock}`);
    }
    sleep(20);
  }
}

/** Gives the lock on `file` back, if it is still `owner`'s. */
function releaseLock(lock, owner) {
  const held = lockOwner(lock);
  if (held?.token !== owner.token) {
    throw new FakeGhError(`the fake GitHub's lock ${lock} was no longer this process's when it was done`);
  }
  remove(lock, "release the lock");
}

/** The kept state in `file`, or the seeded one before the first write. */
function readState(file) {
  let text;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch (error) {
    if (error.code === "ENOENT") return seeded();
    throw fsError(error, "read the state", file);
  }
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new FakeGhError(`the fake GitHub's state ${file} isn't JSON: ${error.message}`);
  }
}

/** Writes `state` to `file` whole or not at all: to a file of the owner's beside it, then
 * renamed over it, so a process stopped while writing leaves the last state as it was.
 * `wrote(bytes)`, for tests, is called after each part is written. */
function writeState(file, state, owner, wrote) {
  const temp = `${file}.${owner.token}.tmp`;
  const bytes = Buffer.from(JSON.stringify(state));
  try {
    const fd = fs.openSync(temp, "wx");
    try {
      for (let at = 0; at < bytes.length; ) {
        at += fs.writeSync(fd, bytes, at, Math.min(65536, bytes.length - at));
        wrote?.(at);
      }
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    brief(() => fs.renameSync(temp, file));
  } catch (error) {
    remove(temp, "remove the unfinished state");
    throw error instanceof FakeGhError ? error : fsError(error, "write the state", file);
  }
}

/** Runs `change` on the state kept in `file` under a lock, and keeps what it changed: the agent
 * runs gh calls in parallel. A gh call stopped while it held the lock (#2698) leaves it to the
 * next call that finds its owner gone. Options: `timeoutMs`, how long to wait for a running
 * owner; `wrote`, see writeState; `taking`, `marking` and `breaking`, see takeLock. */
function lockedState(file, change, { timeoutMs = 10000, wrote, taking, marking, breaking } = {}) {
  const lock = `${file}.lock`;
  const owner = thisOwner();
  takeLock(file, lock, owner, timeoutMs, { taking, marking, breaking });
  try {
    const state = readState(file);
    const result = change(state);
    writeState(file, state, owner, wrote);
    return result;
  } finally {
    releaseLock(lock, owner);
  }
}

/** Runs `change` on the kept state (UX_GH_STATE) under its lock. */
const withState = (change) => lockedState(STATE, change);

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
    return execFileSync("git", ["--git-dir", ORIGIN, ...gitArgs], { stdio: ["ignore", "pipe", "ignore"], maxBuffer: 2 * 1024 * 1024 });
  } catch {
    return null;
  }
}

/** The Docs query (src/docs.rs) asks for the revision's commit and lists blob metadata. Only
 * opening a document reads its text. */
function gitObject(expression) {
  const type = git("cat-file", "-t", expression)?.toString().trim();
  if (type === "commit") return { oid: git("rev-parse", expression).toString().trim() };
  if (type === "blob") {
    const oid = git("rev-parse", expression).toString().trim();
    return { oid, isBinary: false, byteSize: Number(git("cat-file", "-s", oid).toString()) };
  }
  if (type !== "tree") return null;
  const listed = (git("ls-tree", "-z", expression) ?? Buffer.alloc(0)).toString().split("\0").filter(Boolean);
  return {
    entries: listed.map((line) => {
      const [meta, name] = line.split("\t");
      const [mode, type] = meta.split(" ");
      return { name, mode: parseInt(mode, 8), type, object: gitObject(`${expression}/${name}`) };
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
  if (method === "GET" && at.startsWith(`repos/${REPO}/git/blobs/`)) {
    const oid = at.split("/").at(-1);
    const bytes = /^[a-f0-9]{40}$/.test(oid) && git("cat-file", "blob", oid);
    if (bytes) return { encoding: "base64", content: bytes.toString("base64") };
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

if (require.main === module) {
  try {
    main();
  } catch (error) {
    if (!(error instanceof FakeGhError)) throw error;
    fail(error.message);
  }
}

module.exports = { lockedState, seeded };
