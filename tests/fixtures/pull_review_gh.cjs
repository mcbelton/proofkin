// Fake gh with paginated GraphQL and a bare git repository for the live PR head.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync, spawnSync } = require("node:child_process");

// The files this fake shares with its test (state.json, calls.jsonl, pushes, an answer file) are
// only ever replaced whole: written to a temporary file beside them, then renamed over them, so a
// reader never sees one half-written (#3351). A line is added to one under shared.lock, which
// the test takes too, so two calls never lose each other's lines.
const pause = new Int32Array(new SharedArrayBuffer(4));
function sleep(ms) {
  Atomics.wait(pause, 0, 0, ms);
}
// Whether `error` is one Windows gives for a moment on a file another process has open or is
// replacing: a rename over it, an open, or a removal tries again.
function busy(error) {
  return ["EPERM", "EACCES", "EBUSY"].includes(error.code);
}
let made = 0;
function unique() {
  return `${process.pid}-${process.hrtime.bigint()}-${made++}`;
}
// `file`'s text, or `missing` when it doesn't exist and `missing` is given. While Windows refuses
// it, or it is missing with no `missing` given, it looks again for a few seconds.
function readShared(file, missing) {
  const until = Date.now() + 5000;
  for (;;) {
    try {
      return fs.readFileSync(file, "utf8");
    } catch (error) {
      if (error.code === "ENOENT" && missing !== undefined) return missing;
      if ((error.code !== "ENOENT" && !busy(error)) || Date.now() > until) throw error;
      sleep(5);
    }
  }
}
function retryBusy(act) {
  const until = Date.now() + 5000;
  for (;;) {
    try {
      return act();
    } catch (error) {
      if (!busy(error) || Date.now() > until) throw error;
      sleep(5);
    }
  }
}
function removeShared(file) {
  retryBusy(() => fs.rmSync(file, { recursive: true, force: true }));
}
// Replaces `file` with `text`, through a temporary file beside it.
function replaceShared(file, text) {
  const temp = path.join(path.dirname(file), `.${path.basename(file)}.${unique()}.tmp`);
  fs.writeFileSync(temp, text);
  try {
    retryBusy(() => fs.renameSync(temp, file));
  } catch (error) {
    fs.rmSync(temp, { force: true });
    throw error;
  }
}
// Adds `line` to `file` under shared.lock, and gives the text it had before. `missing` is its text
// when it doesn't exist, if it may not.
function appendShared(file, line, missing) {
  return locked(() => {
    const text = readShared(file, missing);
    replaceShared(file, text + line + String.fromCharCode(10));
    return text;
  });
}
// Runs `change` holding shared.lock: a folder whose `owner` file names its holder ("<pid> <id>").
// It appears whole: a folder with its owner already written is renamed into place, and a rename
// onto a folder that isn't empty fails. It goes only by a rename to the folder named for its
// holder in shared.lock.gone, which stays: a rename there of a later holder's lock fails, so
// whoever takes a lock away, its holder or the next caller once its holder ended without letting
// go, takes away only the one whose holder it read, never a live holder's.
function locked(change) {
  const lock = path.join(__dirname, "shared.lock");
  const mine = `${process.pid} ${unique()}`;
  fs.mkdirSync(path.join(__dirname, "shared.lock.gone"), { recursive: true });
  const draft = path.join(__dirname, `.shared.lock.${unique()}.tmp`);
  fs.mkdirSync(draft);
  fs.writeFileSync(path.join(draft, "owner"), mine);
  const until = Date.now() + 60000;
  // Its owner is read only now and then: on Windows, a folder with a file open in it can't be
  // renamed, which would hold its holder up as it lets go.
  let look = Date.now() + 500;
  for (;;) {
    try {
      fs.renameSync(draft, lock);
      break;
    } catch (error) {
      const held = ["EEXIST", "ENOTEMPTY"].includes(error.code) || busy(error);
      if (!held || Date.now() > until) {
        removeShared(draft);
        throw held ? new Error(`shared.lock still held by ${ownerOf(lock)}`) : error;
      }
      if (Date.now() > look) {
        breakIfAbandoned(lock);
        look = Date.now() + 500;
      }
      sleep(2);
    }
  }
  try {
    return change();
  } finally {
    const done = gone(mine);
    retryBusy(() => {
      try {
        fs.renameSync(lock, done);
      } catch (error) {
        // Taken away already.
        if (!fs.existsSync(done)) throw error;
      }
    });
  }
}
function ownerOf(lock) {
  return readShared(path.join(lock, "owner"), "");
}
// Where the lock of `holder` goes once taken away.
function gone(holder) {
  return path.join(__dirname, "shared.lock.gone", holder.replace(/[^0-9A-Za-z-]/g, "_"));
}
// Takes `lock` away if its holder's process ended. The rename fails if that lock went meanwhile,
// so a live holder that took it since keeps it.
function breakIfAbandoned(lock) {
  const holder = ownerOf(lock);
  const pid = Number(holder.split(" ")[0]);
  if (!(pid > 0) || alive(pid)) return;
  try {
    fs.renameSync(lock, gone(holder));
  } catch {}
}
function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

const args = process.argv.slice(2);
const log = path.join(__dirname, "calls.jsonl");
const state = JSON.parse(readShared(path.join(__dirname, "state.json")));
const boss = process["env"].GH_TOKEN === "boss-token";
const threads = [...(boss ? state.bossThreads ?? state.threads : state.threads) ?? []];
// The peer that reviews #7 with its own account or the author's (#4770), by its token. Its calls
// are recorded as `Reviewer<operation>` with its login.
const reviewer = { "writer-token": "writer", "authors-token": "worker" }[process["env"].GH_TOKEN];
// #7's merges are recorded without a number; other pull requests' with theirs. Only the boss
// reads `state.bossState` (#2805): its owner merged or closed #7, and the step's agent hasn't
// seen it yet. `state.updateBranchGone`, when it is a state, is what the boss reads once
// GitHub refused to update the branch for a head ref that doesn't exist.
const pullState = (prior) => {
  if (prior.some((call) => call.op === "Merged" && call.variables.number === undefined)) return "MERGED";
  const gone = prior.some((call) => call.op === "BossUpdateBranch" && call.variables.gone);
  if (boss && gone && typeof state.updateBranchGone === "string") return state.updateBranchGone;
  if (boss && state.bossState) return state.bossState;
  return state.state;
};

// For push tests this launcher also stands in for git. Refuse the first branch
// push and pass subsequent pushes (and all other commands) to real git.
if (args[0] === "-C") {
  const ref = `refs/heads/${state.branch}`;
  // With `state.refusedTokens`, each push of the branch is recorded in `branch-pushes` with its
  // token and commit, and one with a token listed there is refused as GitHub refuses an expired
  // one (#4604). From then on `gh auth token` answers `state.freshToken`.
  if (state.refusedTokens && args[2] === "push" && args.at(-1).endsWith(`:${ref}`)) {
    const basic = process["env"].GIT_CONFIG_VALUE_0.split(" ").at(-1);
    const token = Buffer.from(basic, "base64").toString().split(":")[1];
    const commit = args.at(-1).split(":")[0];
    appendShared(path.join(__dirname, "branch-pushes"), JSON.stringify({ token, commit }));
    if (state.refusedTokens.includes(token)) {
      replaceShared(path.join(__dirname, "worker-token"), state.freshToken);
      const said = "fatal: Authentication failed for 'https://github.com/acme/app.git/'";
      fs.writeSync(2, said + String.fromCharCode(10));
      process.exit(128);
    }
  }
  // With `state.refusedFetches`, once a push was refused, a fetch with a token listed in
  // `state.refusedTokens` is too.
  if (state.refusedFetches && args[2] === "fetch"
      && readShared(path.join(__dirname, "worker-token")) === state.freshToken) {
    const basic = (process["env"].GIT_CONFIG_VALUE_0 ?? "").split(" ").at(-1);
    const token = Buffer.from(basic, "base64").toString().split(":")[1];
    if (state.refusedTokens.includes(token)) {
      const said = "fatal: Authentication failed for 'https://github.com/acme/app.git/'";
      fs.writeSync(2, said + String.fromCharCode(10));
      process.exit(128);
    }
  }
  // While `state.pushFails` holds git's words, each push of the branch fails with them, as when
  // GitHub's connection fails (#1588).
  if (state.pushFails && args[2] === "push" && args.at(-1).endsWith(`:${ref}`)) {
    fs.writeSync(2, state.pushFails + String.fromCharCode(10));
    process.exit(128);
  }
  if ((state.pushRefusal || state.countPushes) && args[2] === "push" && args.at(-1).endsWith(`:${ref}`)) {
    const attempts = path.join(__dirname, "pushes");
    const earlier = appendShared(attempts, String(process.hrtime.bigint()), "");
    if (state.pushRefusal && (earlier === "" || state.alwaysRefusePush)) {
      // A list names the head for each refused push in turn.
      const to = Array.isArray(state.moveHeadOnRefusal)
        ? state.moveHeadOnRefusal[earlier.split(String.fromCharCode(10)).length - 1]
        : state.moveHeadOnRefusal;
      if (to) execFileSync("git", ["--git-dir", state.origin, "update-ref", ref, to]);
      const kind = state.pushRefusal === "failed" ? "remote rejected" : "rejected";
      fs.writeSync(2, ` ! [${kind}] ${state.branch} -> ${state.branch} (${state.pushRefusal})`);
      process.exit(1);
    }
  }
  const { status, error } = spawnSync("git", args, { stdio: "inherit" });
  if (error) throw error;
  process.exit(status ?? 1);
}

const prior = readShared(log).split(String.fromCharCode(10)).filter(Boolean).map(JSON.parse);
// The GitHub host a call goes to, kept with each call.
const host = args.includes("--hostname") ? args[args.indexOf("--hostname") + 1] : undefined;
const record = (call) => appendShared(log, JSON.stringify({ ...call, host }));
// Pull requests on more than one host (#4424): `state.peerPulls` gives, by host, the one a boss
// has peers review and approve there, and the token of the account that reaches it. Every call is
// recorded with its host before it is answered, also one that a host without a pull request, or
// another account's token, refuses. Its `author` (else `worker`) opened it: with
// `authorToken`, a reviewer signs in as that account too (#4770), and only comments.
if (state.peerPulls && args[0] === "api") answerForPeers();
function answerForPeers() {
  const refuse = (why) => {
    fs.writeSync(2, `gh: ${why}`);
    process.exit(1);
  };
  const answer = (value) => {
    fs.writeSync(1, JSON.stringify(value));
    process.exit(0);
  };
  const graphql = args[1] === "graphql";
  const body = args.includes("--input") ? JSON.parse(fs.readFileSync(0, "utf8")) : undefined;
  const diff = args.includes("Accept: application/vnd.github.diff");
  const op = graphql ? /(?:query|mutation) (\w+)/.exec(body.query)?.[1]
    : diff ? "GET diff"
      : `${args[args.indexOf("--method") + 1]} ${args[args.indexOf("--method") + 2]}`;
  record({ op, variables: graphql ? body.variables : body });
  const pull = state.peerPulls[host];
  if (!pull) refuse("Not Found (HTTP 404)");
  const token = process["env"].GH_TOKEN;
  const byAuthor = pull.authorToken !== undefined && token === pull.authorToken;
  if (token !== pull.token && !byAuthor) refuse("Bad credentials (HTTP 401)");
  const { number, head, owner, author = "worker" } = pull;
  if (op === `GET repos/acme/app/pulls/${number}`) {
    answer({ number, state: "open", title: "Signed work", body: "", user: { login: author },
      head: { sha: head, ref: state.branch }, base: { ref: "main" } });
  }
  if (op === `POST repos/acme/app/pulls/${number}/requested_reviewers`) {
    if (body.reviewers?.includes(author)) {
      refuse("Review cannot be requested from pull request author. (HTTP 422)");
    }
    answer({ number });
  }
  if (diff) {
    fs.writeSync(1, "diff --git a/README.md b/README.md\n+valid signed work\n");
    process.exit(0);
  }
  if (op === `POST repos/acme/app/pulls/${number}/reviews`) {
    if (!byAuthor) refuse("only the author's account posts a review here (HTTP 403)");
    if (body.event !== "COMMENT") refuse("Can not review your own pull request (HTTP 422)");
    answer({ html_url: `https://${host}/acme/app/pull/${number}#pullrequestreview-31` });
  }
  if (!graphql) refuse("Not Found (HTTP 404)");
  assert.equal(`${body.variables.owner}/${body.variables.name}`, "acme/app");
  if (op === "CodeOwners") {
    answer({ data: { repository: { github: { text: `* @${owner}` }, root: null, docs: null } } });
  }
  assert.equal(body.variables.number, number);
  const lastCommit = {
    oid: head,
    committer: { user: { login: "worker" } },
    statusCheckRollup: { contexts: { pageInfo: { hasNextPage: false }, nodes: [
      { name: "ci", status: "COMPLETED", conclusion: "SUCCESS", isRequired: true },
    ] } },
  };
  const pullRequest = {
    PullRequestFiles: { files: { nodes: [{ path: "README.md" }], pageInfo: { hasNextPage: false } } },
    PeerApprovalHead: {
      headRefOid: head,
      commits: { nodes: [{ commit: lastCommit }] },
      reviewThreads: { pageInfo: { hasNextPage: false }, nodes: [] },
    },
    PullRequestApprovals: {
      reviewDecision: "REVIEW_REQUIRED",
      author: { login: author },
      commits: { nodes: [{ commit: lastCommit }] },
      latestOpinionatedReviews: { nodes: [] },
      reviewRequests: { nodes: [] },
    },
  }[op];
  if (!pullRequest) refuse(`unexpected query ${op}`);
  answer({ data: { viewer: { login: "boss" }, repository: { pullRequest } } });
}
// What GitHub reports once the step read how main's tests went, while it judges a failure.
if (state.afterMainReport && prior.some((call) => call.op === "MainReport")) {
  Object.assign(state, state.afterMainReport);
}
// The threads its reviews' comments opened, `fix` first, unless `state.hideReviews`, which is
// "worker" to hide them only from the step's worker. Each review's number follows the last one's,
// from 31 on.
const reviewUrl = (at) => `https://github.com/acme/app/pull/7#pullrequestreview-${31 + at}`;
if (state.hideReviews === "worker" ? boss || reviewer : !state.hideReviews) {
  prior.filter((call) => call.op === "ReviewerReview").forEach(({ variables: review }, at) => {
    (review.comments ?? []).forEach((finding, i) => threads.push({
      id: at + i === 0 ? "fix" : `fix-${at}-${i}`, isResolved: false, isOutdated: false,
      path: finding.path, line: finding.line,
      comments: [{ id: `review-${at}-${i}`, author: { login: review.login, __typename: "User" },
        body: finding.body, diffHunk: "@@ -1 +1 @@", pullRequestReview: { url: reviewUrl(at) } }],
    }));
  });
}
// Once the step re-ran the failed jobs, `state.rerun` gives what GitHub reports instead: a list
// gives it for each re-run in turn.
const reruns = prior.filter((call) => call.op === "RerunFailedJobs").length;
if (reruns && state.rerun) {
  Object.assign(state, Array.isArray(state.rerun) ? state.rerun[reruns - 1] : state.rerun);
}
// A failed job's run other than 42, as `state.runs` lists it.
const otherRun = (id) => {
  const run = (state.runs ?? []).find((r) => r.id === Number(id));
  assert.ok(run, `no run ${id}`);
  return run;
};
// A person re-runs the check while the worker waits for the original job's log.
if (state.externalRerun && prior.filter((call) => call.op === state.externalRerun.after).length
    >= state.externalRerun.count) {
  Object.assign(state, state.externalRerun, { runAttempt: 2 });
}
// Once the boss re-ran a job whose check was stuck in progress (#1623), `state.jobRerun` does.
const jobReruns = prior.filter((call) => call.op === "BossRerunJob").length;
if (jobReruns && state.jobRerun) Object.assign(state, state.jobRerun);
const user = (login) => ({ login, __typename: "User" });
const replyOps = ["ReplyToReviewThread", "BossReplyToReviewThread", "ReviewerReplyToReviewThread"];
const resolveOps = ["ResolveReviewThread", "BossResolveReviewThread", "ReviewerResolveReviewThread"];
const unresolveOps = ["UnresolveReviewThread", "BossUnresolveReviewThread"];
const replyMarker = "<!-- proofkin-review-reply -->";
const statusFor = (commit) => prior.findLast((c) =>
  ["CommitStatus", "BossCommitStatus"].includes(c.op) && c.variables.commit === commit)?.variables;
// A `ci` check run on every head when `state.ci` is its result, and the rollup state it gives;
// cancelled on a head whose runs the step cancelled.
const running = ["QUEUED", "IN_PROGRESS", "PENDING", "WAITING", "REQUESTED"];
const cancelledOn = (commit) => prior.some((c) => c.op === "CancelRun" && c.variables.head === commit);
const ciOn = (commit) => state.ci && cancelledOn(commit) ? "CANCELLED" : state.ci;
const ciChecks = (commit) => !ciOn(commit) ? [] : [running.includes(ciOn(commit))
  ? { name: "ci", status: ciOn(commit), conclusion: null, isRequired: false }
  : { name: "ci", status: "COMPLETED", conclusion: ciOn(commit), isRequired: false }];
const ciState = (commit) => !ciOn(commit) ? undefined : running.includes(ciOn(commit)) ? "PENDING"
  : ["SUCCESS", "NEUTRAL", "SKIPPED"].includes(ciOn(commit)) ? "SUCCESS" : "FAILURE";
// The checks a test gives for `commit`: the boss's own list, or the list for its check head.
// With `state.bossChecksAfterCompare`, the boss's checks are those once it compared a ready head
// with main, as when a check run was re-run right after the boss's check (#3042).
const comparedOnce = () => prior.some((c) => c.op === "BossCompare");
const givenChecks = (commit) => boss && state.bossChecksAfterCompare && comparedOnce()
  ? state.bossChecksAfterCompare : boss && state.bossChecks ? state.bossChecks
  : state.checkHead === commit && state.checks ? state.checks : undefined;
// The checks GitHub reports for `commit`: those the test gives, else the `ci` check; with
// Proofkin's status when honored.
const checksFor = (commit) => {
  const checks = [...(givenChecks(commit) ?? ciChecks(commit))];
  const status = statusFor(commit);
  if (state.honorProofkinStatus && status) {
    checks.push({ context: status.context, state: status.state.toUpperCase(), isRequired: false });
  }
  return checks;
};
// Other ready pull requests of acme/app (#1174): `state.pulls` gives each one's branch in the
// origin, whose head is clean, green and unreviewed.
const other = (number) => number !== 7 && state.pulls?.[String(number)];
const headOf = (number) => number === 7 ? head() : execFileSync("git", ["--git-dir", state.origin,
  "rev-parse", `refs/heads/${state.pulls[String(number)].branch}`], { encoding: "utf8" }).trim();
const otherMerged = (number) => prior.some((c) => c.op === "Merged" && c.variables.number === number);
// With `state.realMerges`, a merge really merges the pull request's head into main with a merge
// commit, as GitHub does.
const realMerge = (pinned, number) => {
  const work = fs.mkdtempSync(path.join(__dirname, "merge-"));
  execFileSync("git", ["clone", "-q", "-c", "core.autocrlf=false", "--branch", "main", state.origin, work]);
  const git = (...more) => spawnSync("git", ["-C", work, "-c", "user.name=GitHub",
    "-c", "user.email=noreply@github.com", ...more], { encoding: "utf8" });
  assert.equal(git("merge", "-q", "--no-ff", "--no-edit", "-m", `Merge pull request #${number}`, pinned).status, 0);
  assert.equal(git("push", "-q", "origin", "HEAD:refs/heads/main").status, 0);
};
const mainHead = () => branchTip("main");
const target = state.baseRefName ?? "main";
const targetHead = () => branchTip(target);
// With `state.mainMovesAfterBatchMerge` (a pull request's number), someone merges a commit into
// main by hand right after that pull request's merge, before the boss reads main again: between
// two members of a batch (#3115).
const moveMainByHand = () => {
  const from = mainHead();
  const work = fs.mkdtempSync(path.join(__dirname, "hand-"));
  execFileSync("git", ["clone", "-q", "-c", "core.autocrlf=false", "--branch", "main", state.origin, work]);
  const git = (...more) => spawnSync("git", ["-C", work, "-c", "user.name=someone",
    "-c", "user.email=someone@example.com", ...more], { encoding: "utf8" });
  fs.writeFileSync(path.join(work, "by-hand.txt"), "Merged by hand");
  assert.equal(git("add", "--", "by-hand.txt").status, 0);
  assert.equal(git("commit", "-qm", "Merged by hand").status, 0);
  assert.equal(git("push", "-q", "origin", "HEAD:refs/heads/main").status, 0);
  record({ op: "MainMovedByHand", variables: { from, to: git("rev-parse", "HEAD").stdout.trim() } });
};

if (args[0] === "pr") {
  if (args[1] === "merge") {
    assert.ok(boss, "only the boss can ask GitHub to merge a pull request");
    // The boss never bypasses the base branch's rules (#2496).
    assert.ok(!args.includes("--admin"), "the boss asked to bypass the rules");
    const pinned = args.at(-1);
    const number = Number(args[2]);
    // It merges with a method the repository allows; a squash gives its subject and body.
    const method = args[5];
    assert.ok(["--merge", "--squash", "--rebase"].includes(method), args.join(" "));
    const squash = method === "--squash" ? ["--subject", args[7], "--body-file", "-"] : [];
    assert.deepEqual(args, ["pr", "merge", String(number), "--repo", "github.com/acme/app", method,
      ...squash, "--match-head-commit", pinned]);
    if (method !== "--merge" || state.mergeSettings) {
      record({ op: "MergeMethod", variables: { method: method.slice(2), subject: squash[1],
        body: squash.length ? fs.readFileSync(0, "utf8") : undefined } });
    }
    if (number !== 7) {
      assert.ok(other(number), `unexpected pull request #${number}`);
      assert.ok(!otherMerged(number));
      record({ op: "MergeAttempt", variables: { head: pinned, number } });
      if (pinned !== headOf(number)) {
        fs.writeSync(2, "the head was modified");
        process.exit(1);
      }
      if (state.realMerges) realMerge(pinned, number);
      record({ op: "Merged", variables: { head: pinned, number } });
      record({ op: "MergeCommit", variables: { number, commit: mainHead() } });
      if (state.mainMovesAfterBatchMerge === number) moveMainByHand();
      process.exit(0);
    }
    assert.equal(pullState(prior), "OPEN");
    // `bossMergeRefusals` gives each try's answer (null merges); `bossMergeLostAnswer` merges
    // but answers as if GitHub timed out.
    const tries = prior.filter((call) => call.op === "MergeAttempt" && call.variables.number === undefined).length;
    const refusal = state.bossMergeRefusals ? state.bossMergeRefusals[tries] ?? null
      : state.bossMergeRefusal;
    record({ op: "MergeAttempt", variables: { head: pinned } });
    if (pinned !== head() || refusal) {
      fs.writeSync(2, refusal ?? "the head was modified");
      process.exit(1);
    }
    if (state.realMerges) realMerge(pinned, 7);
    record({ op: "Merged", variables: { head: pinned } });
    record({ op: "MergeCommit", variables: { commit: mainHead() } });
    // With `bossMergeAnswerAfter`, GitHub answers the merge only once the test writes that file
    // beside the log, so the step's agent sees the merge first (#1878). A test that fails before
    // writing it leaves no call behind: it answers after 2 minutes.
    if (state.bossMergeAnswerAfter) {
      const answer = path.join(__dirname, state.bossMergeAnswerAfter);
      const pause = new Int32Array(new SharedArrayBuffer(4));
      const until = Date.now() + 120000;
      while (!fs.existsSync(answer) && Date.now() < until) Atomics.wait(pause, 0, 0, 2);
    }
    if (state.bossMergeLostAnswer) {
      fs.writeSync(2, "HTTP 504: Gateway Timeout (https://api.github.com/graphql)");
      process.exit(1);
    }
    process.exit(0);
  }
  assert.equal(args[1], "create");
  assert.ok(state.openNew);
  assert.equal(args[args.indexOf("--body-file") + 1], "-");
  // A direct ask says who asked; a plan's pull request step names the plan instead.
  const body = fs.readFileSync(0, "utf8");
  assert.match(
    body,
    /^Opened by Proofkin for \*\*boss\*\*, (who asked for it\.\n|as a pull request step of their plan)/,
  );
  const draft = args.includes("--draft");
  assert.equal(draft, state.expectDraft ?? false);
  // The lines naming Azure Boards work items, for the Azure Boards app to link (#1891).
  const boards = body.split("\n").filter((line) => /AB#\d+/.test(line));
  record({ op: "OpenPullRequest", variables: boards.length ? { draft, boards } : { draft } });
  console.log(["https:", "", "github.com", "acme", "app", "pull", "7"].join("/"));
  process.exit(0);
}
if (args[0] === "run") {
  const repo = ["--repo", "github.com/acme/app"];
  if (args[1] === "view" && args.includes("--json")) {
    const fields = args.at(-1);
    assert.ok(["status,attempt", "status,attempt,jobs"].includes(fields));
    assert.deepEqual(args, ["run", "view", args[2], ...repo, "--json", fields]);
    if (args[2] !== "42") {
      const { status, run_attempt: attempt } = otherRun(args[2]);
      console.log(JSON.stringify({ status, attempt, jobs: [] }));
      process.exit(0);
    }
    const n = prior.filter((call) => call.op === "RunStatus").length;
    const status = state.runStatuses?.[n] ?? "completed";
    const jobs = fields.includes("jobs") ? (state.checks ?? []).flatMap((check) => {
      const id = check.detailsUrl?.match(/\/actions\/runs\/42\/job\/(\d+)$/)?.[1];
      return id ? [{ databaseId: Number(id), name: check.name, status: check.status.toLowerCase(),
        conclusion: check.conclusion?.toLowerCase() ?? "" }] : [];
    }) : undefined;
    record({ op: "RunStatus", variables: { status } });
    console.log(JSON.stringify({ status, attempt: state.runAttempt ?? reruns + 1, jobs }));
    process.exit(0);
  }
  // How main's tests went, which tells an unrelated failure (#4664): `state.mainReports` gives
  // each run's evidence report.
  if (args[1] === "download" && args[2] !== "42") {
    const run = args[2];
    assert.deepEqual(args.slice(0, 8), ["run", "download", run, ...repo, "--pattern", "evidence-report*", "--dir"]);
    otherRun(run);
    record({ op: "MainReport", variables: { run: Number(run) } });
    const report = state.mainReports?.[run];
    if (!report) {
      fs.writeSync(2, "no valid artifacts found to download");
      process.exit(1);
    }
    const dir = path.join(args[8], "evidence-report");
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, "report.json"), JSON.stringify(report));
    process.exit(0);
  }
  if (args[1] === "download") {
    assert.deepEqual(args.slice(0, 8), ["run", "download", "42", ...repo, "--name", "evidence-report", "--dir"]);
    record({ op: "EvidenceReport", variables: {} });
    if (!state.evidenceReport) {
      fs.writeSync(2, "no valid artifacts found to download");
      process.exit(1);
    }
    fs.mkdirSync(args[8], { recursive: true });
    fs.writeFileSync(path.join(args[8], "report.json"), JSON.stringify(state.evidenceReport));
    process.exit(0);
  }
  // The failed job is 713, or the one `state.failedJob` names (as its re-run does).
  const requested = args[args.indexOf("--job") + 1];
  if (requested === "812" || requested in (state.pushJobLogs ?? {})) {
    assert.deepEqual(args, ["run", "view", ...repo, "--job", requested, "--log-failed"]);
    record({ op: "PushJobLog", variables: { job: Number(requested) } });
    // A null log in `pushJobLogs` is one GitHub no longer has.
    if (state.pushJobLogs?.[requested] === null) {
      fs.writeSync(2, "failed to get log: BlobNotFound (HTTP 404)");
      process.exit(1);
    }
    console.log(state.pushJobLogs?.[requested] ?? state.pushJobLog);
    process.exit(0);
  }
  const job = state.checkLogs?.[requested] ? requested : state.failedJob ?? "713";
  assert.deepEqual(args, ["run", "view", ...repo, "--job", job, "--log-failed"]);
  assert.equal(head(), state.checkHead);
  const n = prior.filter((call) => call.op === "FailedJobLog").length;
  record({ op: "FailedJobLog", variables: { head: head(), ...(state.failedJob ? { job } : {}) } });
  if (state.jobLog404) {
    fs.writeSync(2, "failed to get log: BlobNotFound (HTTP 404)");
    process.exit(1);
  }
  // `jobLogs` gives each try's answer: a log, "" for an empty one, or null for a refusal.
  const answer = state.jobLogs ? state.jobLogs[n] ?? null : state.checkLogs?.[job] ?? state.jobLog;
  if (answer === null) {
    fs.writeSync(2, "job is still in progress; logs will be available when it is complete");
    process.exit(1);
  }
  fs.writeSync(1, answer);
  process.exit(0);
}
assert.equal(args[0], "api");
const statusEndpoint = args.find((arg) => arg.startsWith("repos/acme/app/statuses/"));
if (statusEndpoint) {
  const commit = statusEndpoint.split("/").at(-1);
  assert.match(commit, /^[0-9a-f]{40}$/);
  assert.equal(args[args.indexOf("--method") + 1], "POST");
  assert.equal(args[args.indexOf("--input") + 1], "-");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  if (boss) assert.ok(state.honorProofkinStatus, "unexpected status from the boss");
  else assert.equal(process.env.GH_TOKEN, "fake-token");
  const body = JSON.parse(fs.readFileSync(0, "utf8"));
  assert.ok(["pending", "success", "failure"].includes(body.state));
  assert.equal(body.context, "proofkin");
  assert.ok(Array.from(body.description).length <= 140);
  if (body.state !== "failure") assert.equal(commit, head());
  record({ op: boss ? "BossCommitStatus" : "CommitStatus", variables: { commit, ...body } });
  console.log(JSON.stringify(body));
  process.exit(0);
}
// A head's check suites (#1367): a completed GitHub Actions suite on a head with checks, one
// that ended in startup_failure (of the `ci` workflow's run 47899859233) on the heads
// `state.startupFailures` lists, and none on other heads.
const suitesEndpoint = args.find((arg) => /^repos[/]acme[/]app[/]commits[/][0-9a-f]{40}[/]check-suites/.test(arg));
if (suitesEndpoint) {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const sha = suitesEndpoint.split("/")[4];
  record({ op: boss ? "BossCheckSuites" : "CheckSuites", variables: { head: sha } });
  const actions = { slug: "github-actions" };
  const suites = (state.startupFailures ?? []).includes(sha)
    ? [{ id: 900, head_sha: sha, status: "completed", conclusion: "startup_failure", app: actions,
      latest_check_runs_count: 0 }]
    : checksFor(sha).length ? [{ id: 901, head_sha: sha, status: "completed", conclusion: "success",
      app: actions, latest_check_runs_count: 1 }] : [];
  console.log(JSON.stringify({ total_count: suites.length, check_suites: suites }));
  process.exit(0);
}
const suiteRuns = args.find((arg) => arg.startsWith("repos/acme/app/actions/runs?check_suite_id="));
if (suiteRuns) {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  const id = Number(new URLSearchParams(suiteRuns.split("?")[1]).get("check_suite_id"));
  assert.equal(id, 900);
  record({ op: boss ? "BossSuiteRun" : "SuiteRun", variables: { id } });
  const url = ["https:", "", "github.com", "acme", "app", "actions", "runs", "47899859233"].join("/");
  console.log(JSON.stringify({ total_count: 1, workflow_runs: [{ id: 47899859233, name: "ci",
    check_suite_id: id, status: "completed", conclusion: "startup_failure", html_url: url }] }));
  process.exit(0);
}
if (args.at(-1) === "repos/acme/app/pulls/7/copilot-code-review") {
  assert.ok(prior.some((call) => call.op === "OpenPullRequest"));
  assert.equal(args[args.indexOf("--method") + 1], "POST");
  assert.ok(args.includes("--include"));
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const n = prior.filter((call) => call.op === "RequestCopilot").length;
  const code = state.copilotResponses[n] ?? 201;
  // The boss's own account asking shows apart: the step's agent asks with its own.
  record({ op: boss ? "BossRequestCopilot" : "RequestCopilot", variables: { head: head(), code } });
  fs.writeSync(1, `HTTP/2.0 ${code}${String.fromCharCode(10)}`);
  process.exit(code >= 400 ? 1 : 0);
}
const flakyIssues = args.includes("repos/acme/app/issues?labels=flaky&state=open&per_page=100");
if (flakyIssues || args.includes("repos/acme/app/issues?labels=P0&state=open&per_page=100")) {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(process.env.GH_TOKEN, "fake-token");
  record({ op: flakyIssues ? "OpenFlaky" : "OpenP0",
    variables: flakyIssues ? {} : { open: (state.p0 ?? []).map((issue) => issue.number) } });
  if (!flakyIssues && state.p0Refusal) {
    fs.writeSync(2, state.p0Refusal);
    process.exit(1);
  }
  console.log(JSON.stringify((flakyIssues ? state.flaky : state.p0) ?? []));
  process.exit(0);
}
// The labels a pull request step adds to the pull request it opened (#1646), with the account
// of the step's agent: GitHub answers with the labels the pull request has.
if (args.includes("repos/acme/app/issues/7/labels")) {
  assert.ok(!boss, "the step's agent labels the pull request it opened");
  assert.ok(prior.some((call) => call.op === "OpenPullRequest"));
  assert.equal(args[args.indexOf("--method") + 1], "POST");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const { labels, ...rest } = JSON.parse(fs.readFileSync(0, "utf8"));
  assert.deepEqual(rest, {});
  record({ op: "AddLabels", variables: { number: 7, labels } });
  console.log(JSON.stringify(labels.map((name, i) => ({ id: i + 1, name, color: "ededed" }))));
  process.exit(0);
}
// The reviewer reads #7, its diff and what changed in it since a head, and posts its reviews.
if (reviewer && args[1] !== "graphql") {
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const at = args.find((arg) => arg.startsWith("repos/acme/app/"));
  const diff = args.includes("Accept: application/vnd.github.diff");
  const since = /^repos[/]acme[/]app[/]compare[/]([0-9a-f]{40})[.][.][.]([0-9a-f]{40})$/.exec(at);
  const built = /^repos[/]acme[/]app[/]compare[/]([0-9a-f]{40})[.][.][.]([0-9a-f]{40})[?]per_page=1$/.exec(at);
  if (diff) {
    assert.ok(since || at === "repos/acme/app/pulls/7", at);
    const range = since ? `${since[1]}...${since[2]}` : `main...${state.branch}`;
    record({ op: since ? "ReviewerCompare" : "ReviewerDiff", variables: { range } });
    fs.writeSync(1, execFileSync("git", ["--git-dir", state.origin, "diff", range]));
  } else if (built) {
    // Whether the head is built on the one the reviewer read before (#4770).
    const undone = Number(execFileSync("git", ["--git-dir", state.origin, "rev-list", "--count",
      `${built[2]}..${built[1]}`], { encoding: "utf8" }).trim());
    console.log(JSON.stringify({ status: undone ? "diverged" : "ahead" }));
  } else if (at === "repos/acme/app/pulls/7") {
    assert.equal(args[args.indexOf("--method") + 1], "GET");
    console.log(JSON.stringify({ number: 7, node_id: "PR_7", state: "open", title: "Signed work",
      body: "", user: { login: "worker" }, head: { sha: head(), ref: state.branch },
      base: { ref: target, sha: execFileSync("git", ["--git-dir", state.origin, "rev-parse",
        "main"], { encoding: "utf8" }).trim() } }));
  } else {
    assert.equal(at, "repos/acme/app/pulls/7/reviews");
    assert.equal(args[args.indexOf("--method") + 1], "POST");
    const review = JSON.parse(fs.readFileSync(0, "utf8"));
    assert.equal(review.commit_id, head());
    if (reviewer === "worker" && review.event !== "COMMENT") {
      fs.writeSync(2, "gh: Can not request changes on your own pull request (HTTP 422)");
      process.exit(1);
    }
    const earlier = prior.filter((call) => call.op === "ReviewerReview").length;
    record({ op: "ReviewerReview", variables: { ...review, login: reviewer } });
    console.log(JSON.stringify({ html_url: reviewUrl(earlier) }));
  }
  process.exit(0);
}
// The boss asks GitHub to show the review it asks a peer for.
if (boss && args.includes("repos/acme/app/pulls/7/requested_reviewers")) {
  assert.equal(args[args.indexOf("--method") + 1], "POST");
  record({ op: "BossRequestReviews", variables: JSON.parse(fs.readFileSync(0, "utf8")) });
  console.log("{}");
  process.exit(0);
}
// #7 as the boss reads it before it has peers review it, and again after a round's push: the
// worker's account opened it.
if (args.includes("repos/acme/app/pulls/7") && args.includes("--method")) {
  assert.ok(boss, "only the boss reads the pull request for its peers' reviews");
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  record({ op: "BossPullRequest", variables: { head: head() } });
  console.log(JSON.stringify({ number: 7, state: "open", user: { login: "worker" },
    head: { sha: head(), ref: state.branch }, base: { ref: target } }));
  process.exit(0);
}
if (args.includes("repos/acme/app/pulls/7") && args.includes("Accept: application/vnd.github.diff")) {
  assert.ok(boss, "only the boss reads the diff for a delegated review");
  assert.deepEqual(args, ["api", "--hostname", "github.com", "--header",
    "Accept: application/vnd.github.diff", "repos/acme/app/pulls/7", "--allow-escape-sequences"]);
  record({ op: "BossPullRequestDiff", variables: { head: head() } });
  fs.writeSync(1, execFileSync("git", ["--git-dir", state.origin, "diff", `main...${state.branch}`]));
  if (state.diffSuffix) fs.writeSync(1, state.diffSuffix);
  process.exit(0);
}
// The boss merges main into the branch through GitHub (#1164), with a merge commit, while the
// head is the one it expects. A merge that conflicts, or `state.updateBranchConflict`, is
// refused for a conflict, and GitHub then reports the pull request conflicting on that head.
if (args.includes("repos/acme/app/pulls/7/update-branch")) {
  assert.ok(boss, "only the boss merges main in through GitHub");
  assert.equal(args[args.indexOf("--method") + 1], "PUT");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const { expected_head_sha: expected, ...rest } = JSON.parse(fs.readFileSync(0, "utf8"));
  assert.deepEqual(rest, {});
  const refuse = (message) => {
    console.log(JSON.stringify({ message }));
    fs.writeSync(2, `gh: ${message} (HTTP 422)`);
    process.exit(1);
  };
  const main = execFileSync("git", ["--git-dir", state.origin, "rev-parse", "main"], { encoding: "utf8" }).trim();
  // As when its owner merged or closed the pull request, and GitHub deleted its branch (#2805).
  if (state.updateBranchGone) {
    record({ op: "BossUpdateBranch", variables: { head: expected, base: main, gone: true } });
    refuse("Head ref does not exist");
  }
  // With `state.pushBeforeUpdate`, someone pushes that commit as the boss asks (#4620).
  if (state.pushBeforeUpdate && !prior.some((c) => c.op === "BossUpdateBranch")) {
    execFileSync("git", ["--git-dir", state.origin, "update-ref", `refs/heads/${state.branch}`,
      state.pushBeforeUpdate]);
  }
  if (expected !== head()) {
    record({ op: "BossUpdateBranch", variables: { head: expected, base: main, moved: true } });
    refuse("expected head sha didn't match current head ref.");
  }
  const work = fs.mkdtempSync(path.join(__dirname, "update-branch-"));
  execFileSync("git", ["clone", "-q", "-c", "core.autocrlf=false", "--branch", state.branch, state.origin, work]);
  const git = (...more) => spawnSync("git", ["-C", work, "-c", "user.name=GitHub",
    "-c", "user.email=noreply@github.com", ...more], { encoding: "utf8" });
  const merged = !state.updateBranchConflict
    && git("merge", "-q", "--no-edit", "-m", `Merge branch 'main' into ${state.branch}`, "origin/main").status === 0;
  if (!merged) {
    record({ op: "BossUpdateBranch", variables: { head: expected, base: main, conflict: true } });
    refuse("merge conflict between base and head");
  }
  assert.equal(git("push", "-q", "origin", `HEAD:refs/heads/${state.branch}`).status, 0);
  const updated = git("rev-parse", "HEAD").stdout.trim();
  record({ op: "BossUpdateBranch", variables: { head: expected, base: main, updated } });
  console.log(JSON.stringify({ message: "Updating pull request branch.",
    url: "https://github.com/acme/app/pull/7" }));
  process.exit(0);
}
if (args.at(-1).startsWith("repos/acme/app/compare/")) {
  assert.ok(boss, "only the boss compares a ready head with its base");
  assert.deepEqual(args.slice(0, 3), ["api", "--hostname", "github.com"]);
  // Whether a head the boss watches without its peer still contains the signed work, once the
  // boss merged main into it (#3115): their merge base.
  const ancestry = args.at(-1).match(/^repos[/]acme[/]app[/]compare[/]([0-9a-f]{40})[.][.][.]([0-9a-f]{40})[?]per_page=1$/);
  if (ancestry) {
    const base = execFileSync("git", ["--git-dir", state.origin, "merge-base", ancestry[1],
      ancestry[2]], { encoding: "utf8" }).trim();
    record({ op: "BossAncestry", variables: { signed: ancestry[1], head: ancestry[2] } });
    console.log(JSON.stringify({ merge_base_commit: { sha: base } }));
    process.exit(0);
  }
  const match = args.at(-1).match(/^repos[/]acme[/]app[/]compare[/](?:main|release)[.][.][.]([0-9a-f]{40})[?]per_page=1$/);
  assert.ok(match, args.join(" "));
  assert.ok(match[0].includes(`/compare/${target}...`));
  const behind = Number(execFileSync("git", ["--git-dir", state.origin, "rev-list", "--count",
    `${match[1]}..${target}`], { encoding: "utf8" }).trim());
  // With `state.mainMovesAfterCheck`, someone else merges into main right after the boss's first
  // compare that finds the head up to date, before the boss merges it (#3042).
  const moves = state.mainMovesAfterCheck && behind === 0
    && !prior.some((call) => call.op === "BossCompare" && call.variables.mainMoved);
  if (moves) {
    const git = (...more) => execFileSync("git", ["--git-dir", state.origin, "-c",
      "user.name=someone", "-c", "user.email=someone@example.com", ...more],
    { encoding: "utf8" }).trim();
    const moved = git("commit-tree", "main^{tree}", "-p", "main", "-m", "Merged by hand");
    git("update-ref", "refs/heads/main", moved);
  }
  // With `state.mergedByHandAfterCheck`, its owner merges the pull request with the boss's account
  // right after the boss's first compare that finds it up to date, before the boss merges it.
  if (state.mergedByHandAfterCheck && behind === 0 && pullState(prior) !== "MERGED") {
    record({ op: "Merged", variables: { head: match[1], byHand: true } });
  }
  record({ op: "BossCompare", variables: moves ? { head: match[1], behind, mainMoved: true }
    : { head: match[1], behind } });
  console.log(JSON.stringify({ behind_by: behind }));
  process.exit(0);
}
// The files pull request #7 changes, as GitHub lists them to the boss a page at a time (#1814):
// those its branch changes since main, then those `state.pullFiles` gives (with a renamed one's
// `previous_filename`). GitHub fails the first `state.pullFilesFailures` reads with a server
// error, which passes (#2300).
const filesEndpoint = args.find((arg) => /^repos[/]acme[/]app[/]pulls[/]\d+[/]files[?]/.test(arg));
if (filesEndpoint) {
  const number = Number(filesEndpoint.split("/")[4]);
  const oid = number === 7 ? visibleHead() : headOf(number);
  assert.ok(boss, "only the boss reads the files a pull request changes");
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const query = new URLSearchParams(filesEndpoint.split("?")[1]);
  assert.equal(query.get("per_page"), "100");
  const page = Number(query.get("page"));
  const failed = prior.filter((call) => call.op === "BossPullRequestFilesFailed").length;
  if (failed < (state.pullFilesFailures ?? 0)) {
    record({ op: "BossPullRequestFilesFailed", variables: { head: head(), page } });
    fs.writeSync(2, "gh: HTTP 502: Bad Gateway" + String.fromCharCode(10));
    process.exit(1);
  }
  const changed = execFileSync("git", ["--git-dir", state.origin, "diff", "--name-only",
    `${other(number) ? "main" : target}...${oid}`], { encoding: "utf8" }).split(String.fromCharCode(10)).filter(Boolean);
  // With `state.retargetDuringFilesRead`, someone retargets the pull request and back during the
  // boss's first read of its files: that read lists the other target's, without `state.pullFiles`.
  const retargeted = !other(number) && state.retargetDuringFilesRead
    && !prior.some((c) => c.op === "RetargetedAndBack");
  if (retargeted) record({ op: "RetargetedAndBack", variables: { head: oid } });
  const files = [...changed.map((filename) => ({ filename })),
    ...(other(number) || retargeted ? [] : state.pullFiles ?? [])];
  record({ op: "BossPullRequestFiles", variables: { head: oid, page } });
  console.log(JSON.stringify(files.slice((page - 1) * 100, page * 100)));
  process.exit(0);
}
// The failed job's own log, which the step's agent reads while the job's run goes on (#2968):
// `ownJobLogs` gives each read's answer, a log or null for GitHub's refusal, and `logsByJob`
// each job's.
const ownLogEndpoint = args.find((arg) => /^repos[/]acme[/]app[/]actions[/]jobs[/]\d+[/]logs$/.test(arg));
if (ownLogEndpoint) {
  assert.ok(!boss, "the step's agent reads its failed job's own log");
  assert.ok(args.includes("--allow-escape-sequences"));
  // One of main's jobs whose failed steps' log is gone has no log of its own either.
  if (state.pushJobLogs?.[ownLogEndpoint.split("/").at(-2)] === null) {
    fs.writeSync(2, "gh: Not Found (HTTP 404)");
    process.exit(1);
  }
  // `failedJobs` lists them when several failed.
  const readable = state.failedJobs ?? [state.failedJob ?? "713"];
  const own = state.logsByJob?.[ownLogEndpoint.split("/").at(-2)];
  assert.ok(own || readable.includes(ownLogEndpoint.split("/").at(-2)), ownLogEndpoint);
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  assert.equal(process.env.GH_TOKEN, "fake-token");
  const n = prior.filter((call) => call.op === "OwnJobLog").length;
  const answer = own ?? state.ownJobLogs?.[n] ?? null;
  record({ op: "OwnJobLog", variables: { found: answer !== null } });
  if (answer === null) {
    fs.writeSync(2, "gh: Not Found (HTTP 404)");
    process.exit(1);
  }
  fs.writeSync(1, answer);
  process.exit(0);
}
// The failed job's steps, which the step's agent reads when its log doesn't name GitHub (#4364):
// `jobSteps` gives them by job, else none, after `jobStepsFailures` errors.
const jobEndpoint = !boss && args.find((arg) => /^repos[/]acme[/]app[/]actions[/]jobs[/]\d+$/.test(arg));
if (jobEndpoint) {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  assert.equal(process.env.GH_TOKEN, "fake-token");
  const id = Number(jobEndpoint.split("/").at(-1));
  const failed = prior.filter((call) => call.op === "JobStepsFailed").length;
  if (failed < (state.jobStepsFailures ?? 0)) {
    record({ op: "JobStepsFailed", variables: { job: id } });
    fs.writeSync(2, "gh: Server Error (HTTP 500)");
    process.exit(1);
  }
  record({ op: "JobSteps", variables: { job: id } });
  console.log(JSON.stringify({ id, status: "completed", conclusion: "failure",
    labels: ["ubuntu-latest"], steps: state.jobSteps?.[id] ?? [] }));
  process.exit(0);
}
// A job whose check run is stuck in progress (#1623): the boss reads its workflow run (42) and
// the job, and re-runs the job alone, as `gh run rerun 42 --job <job>` does. The run has
// completed, and each re-run is its next attempt.
const stuckEndpoint = boss && args.find((arg) =>
  /^repos[/]acme[/]app[/]actions[/](runs[/]\d+|jobs[/]\d+([/]rerun)?)$/.test(arg));
if (stuckEndpoint) {
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const method = args[args.indexOf("--method") + 1];
  const [, , , , kind, id, rerun] = stuckEndpoint.split("/");
  const attempt = jobReruns + 1;
  if (rerun) {
    assert.equal(method, "POST");
    record({ op: "BossRerunJob", variables: { job: Number(id), head: head() } });
    console.log("{}");
  } else if (kind === "runs") {
    assert.equal(method, "GET");
    assert.equal(id, "42");
    record({ op: "BossRunStatus", variables: { id: 42, attempt } });
    console.log(JSON.stringify({ id: 42, status: "completed", run_attempt: attempt }));
  } else {
    assert.equal(method, "GET");
    record({ op: "BossJobStatus", variables: { job: Number(id), attempt } });
    console.log(JSON.stringify({ id: Number(id), status: "in_progress", conclusion: null,
      run_attempt: attempt }));
  }
  process.exit(0);
}
// The step's agent re-runs the job of a check run that was cancelled and that no other run of
// its job replaced (#1717), as `gh run rerun <run> --job <job>` does. The job's run is the one
// its check run's details URL names (`state.checks`): GitHub refuses while that run, as
// `state.runs` lists it, hasn't completed, and with the words of `state.jobRerunRefusal`.
const jobRerunEndpoint = !boss && args.find((arg) =>
  /^repos[/]acme[/]app[/]actions[/]jobs[/]\d+[/]rerun$/.test(arg));
if (jobRerunEndpoint) {
  assert.equal(process.env.GH_TOKEN, "fake-token", "the worker re-runs with its own credentials");
  assert.equal(args[args.indexOf("--method") + 1], "POST");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const job = Number(jobRerunEndpoint.split("/")[5]);
  const check = (state.checks ?? []).find((c) => c.detailsUrl?.endsWith(`/job/${job}`));
  assert.ok(check, `no check run of job ${job}`);
  const id = Number(check.detailsUrl.split("/").at(-3));
  const run = (state.runs ?? []).find((r) => r.id === id);
  const refuse = (message) => {
    record({ op: "RerunJobRefused", variables: { job, message } });
    console.log(JSON.stringify({ message }));
    fs.writeSync(2, `gh: ${message} (HTTP 403)`);
    process.exit(1);
  };
  if (run && run.status !== "completed") refuse("This workflow is already running");
  if (state.jobRerunRefusal) refuse(state.jobRerunRefusal);
  record({ op: "RerunJob", variables: { job, run: id, head: head() } });
  console.log("{}");
  process.exit(0);
}
// The artifacts of the failed job's run 42, which a CI fix reads with its log (#1657): those
// `state.artifacts` lists, or none.
const artifactsEndpoint = args.find((arg) => /^repos[/]acme[/]app[/]actions[/]runs[/]\d+[/]artifacts/.test(arg));
if (artifactsEndpoint) {
  assert.ok(!boss, "the step's agent reads its failed job's artifacts");
  assert.equal(artifactsEndpoint, "repos/acme/app/actions/runs/42/artifacts?per_page=100");
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  record({ op: "ListArtifacts", variables: { run: 42 } });
  const artifacts = state.artifacts ?? [];
  console.log(JSON.stringify({ total_count: artifacts.length, artifacts }));
  process.exit(0);
}
// What GitHub keeps of a failed check run, including annotations for a missing Actions log.
const checkRunEndpoint = args.find((arg) => arg.startsWith("repos/acme/app/check-runs/"));
if (checkRunEndpoint) {
  assert.ok(!boss, "the step's agent reads its failed check run");
  assert.equal(process.env.GH_TOKEN, "fake-token");
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const match = checkRunEndpoint.match(/^repos[/]acme[/]app[/]check-runs[/](\d+)(?:[/]annotations[?]per_page=100&page=(\d+))?$/);
  assert.ok(match, checkRunEndpoint);
  const kept = state.checkRuns?.[match[1]] ??
    (match[2] && match[1] === (state.failedJob ?? "713") ? { annotations: [] } : null);
  assert.ok(kept, `no check run ${match[1]}`);
  record({ op: match[2] ? "CheckRunAnnotations" : "CheckRun", variables: { id: Number(match[1]) } });
  const end = Number(match[2]) * 100;
  console.log(JSON.stringify(match[2] ? kept.annotations.slice(end - 100, end) : kept.run));
  process.exit(0);
}
// GitHub Actions runs: `state.runs` lists them; a run the step cancelled reads as cancelled.
// Run 42, of the failed job, is on its first attempt until the step re-runs its failed jobs.
// The boss lists them too, to tell which workflow each check run on a head is from (#1646).
const completedPush = args.find((arg) => arg.startsWith("repos/acme/app/actions/workflows/"));
if (completedPush) {
  assert.equal(process.env.GH_TOKEN, "fake-token");
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  const workflow = Number(completedPush.split("/")[5]);
  const page = Number(completedPush.match(/&page=(\d+)$/)?.[1] ?? 1);
  assert.equal(completedPush,
    `repos/acme/app/actions/workflows/${workflow}/runs?branch=main&event=push&status=completed&per_page=20`
      + (page > 1 ? `&page=${page}` : ""));
  const runs = (state.runs ?? []).filter((r) => r.workflow_id === workflow && r.event === "push"
    && r.head_branch === "main" && r.status === "completed").sort((a, b) => b.id - a.id);
  record({ op: "CompletedPush", variables: { workflow, page, run: runs[0]?.id } });
  console.log(JSON.stringify({ total_count: runs.length,
    workflow_runs: runs.slice((page - 1) * 20, page * 20) }));
  process.exit(0);
}
const runsEndpoint = args.find((arg) => arg.startsWith("repos/acme/app/actions/runs")) ?? "";
if (runsEndpoint === "repos/acme/app/actions/runs?branch=main&event=push&per_page=100") {
  assert.equal(process.env.GH_TOKEN, "fake-token");
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  const runs = (state.runs ?? []).filter((r) => r.event === "push" && r.head_branch === "main");
  record({ op: "PushRuns", variables: {} });
  console.log(JSON.stringify({ total_count: runs.length, workflow_runs: runs }));
  process.exit(0);
}
if (runsEndpoint === "repos/acme/app/actions/runs/123/jobs?filter=latest&per_page=100") {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  const jobs = state.pushJobs ?? [
    { id: 811, name: "fmt", conclusion: "success" },
    { id: 812, name: "test", conclusion: "failure" },
  ];
  console.log(JSON.stringify({ total_count: jobs.length, jobs }));
  process.exit(0);
}
// The jobs of the failed checks' run 42: `state.pullJobs`, or those the checks name. GitHub
// counts `state.unlistedJobs` more than it lists.
const jobsPage = runsEndpoint.match(
  /^repos[/]acme[/]app[/]actions[/]runs[/]42[/]jobs[?]filter=latest&per_page=100(?:&page=(\d+))?$/);
if (jobsPage) {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  const jobs = state.pullJobs ?? (state.checks ?? []).flatMap((check) => {
    const id = check.detailsUrl?.match(/\/actions\/runs\/42\/job\/(\d+)$/)?.[1];
    return id ? [{ id: Number(id), name: check.name,
      conclusion: check.conclusion?.toLowerCase() ?? null }] : [];
  });
  const end = Number(jobsPage[1] ?? 1) * 100;
  console.log(JSON.stringify({ total_count: jobs.length + (state.unlistedJobs ?? 0),
    jobs: jobs.slice(end - 100, end) }));
  process.exit(0);
}
const runsMatch = runsEndpoint.match(
  /^repos[/]acme[/]app[/]actions[/]runs(?:[?](.*)|[/](\d+)(?:[/](cancel|rerun-failed-jobs))?)$/);
if (runsMatch) {
  const listing = Boolean(runsMatch[1]);
  if (!listing) {
    assert.equal(process.env.GH_TOKEN, "fake-token", "the worker cancels with its own credentials");
  }
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const method = args[args.indexOf("--method") + 1];
  const cancelled = (id) => prior.some((c) => c.op === "CancelRun" && c.variables.id === id);
  // The run of a cancelled check run's job, which GitHub re-runs only once it completed (#1717).
  if (runsMatch[2] && runsMatch[2] !== "42" && !runsMatch[3]) {
    assert.equal(method, "GET");
    const id = Number(runsMatch[2]);
    const run = (state.runs ?? []).find((r) => r.id === id);
    assert.ok(run, `no run ${id}`);
    record({ op: "ReadRun", variables: { id, status: run.status } });
    console.log(JSON.stringify(run));
    process.exit(0);
  }
  if (runsMatch[2] && runsMatch[3] !== "cancel") {
    const id = Number(runsMatch[2]);
    if (id !== 42) otherRun(id);
    assert.equal(head(), state.checkHead);
    if (runsMatch[3]) {
      assert.equal(method, "POST");
      // Someone else re-ran it first: GitHub refuses the first `rerunRefusals` tries (#3617).
      const refused = prior.filter((call) => call.op === "RerunRefused").length;
      if (refused < (state.rerunRefusals ?? 0)) {
        record({ op: "RerunRefused", variables: { id: 42 } });
        fs.writeSync(2, "gh: This workflow is already running (HTTP 403)");
        process.exit(1);
      }
      // GitHub doesn't let the worker re-run it at all.
      if (state.rerunForbidden) {
        record({ op: "RerunForbidden", variables: { id } });
        fs.writeSync(2, "gh: Resource not accessible by integration (HTTP 403)");
        process.exit(1);
      }
      record({ op: "RerunFailedJobs", variables: { id, head: head() } });
      console.log("{}");
    } else {
      // The step's agent also reads it for its workflow's timeout while it goes on (#2968).
      // `runStatus` is its status and `runAttempt` its attempt, if someone else re-ran it.
      assert.equal(method, "GET");
      const attempt = state.runAttempt ?? reruns + 1;
      record({ op: "RunAttempt", variables: { id: 42, attempt } });
      console.log(JSON.stringify({ id: 42, run_attempt: attempt,
        status: state.runStatus ?? "completed", workflow_id: 9,
        path: ".github/workflows/ci.yml", head_sha: head() }));
    }
    process.exit(0);
  }
  if (runsMatch[2]) {
    assert.equal(method, "POST");
    const id = Number(runsMatch[2]);
    const run = (state.runs ?? []).find((r) => r.id === id);
    assert.ok(run, `no run ${id}`);
    record({ op: "CancelRun", variables: { id, head: run.head_sha } });
    console.log("{}");
    process.exit(0);
  }
  assert.equal(method, "GET");
  const query = new URLSearchParams(runsMatch[1]);
  // The runs of the `pull_request` event, or of every event, to tell which job each check run
  // on the head runs (#1717).
  const event = query.get("event");
  assert.ok(event === null || event === "pull_request", event);
  const sha = query.get("head_sha");
  const op = event ? "ListRuns" : "ListAllRuns";
  record({ op: boss ? `Boss${op}` : op, variables: { head: sha } });
  const runs = (state.runs ?? []).filter((r) => r.head_sha === sha && (!event || r.event === event))
    .map((r) => cancelled(r.id) ? { ...r, status: "completed", conclusion: "cancelled" } : r);
  console.log(JSON.stringify({ total_count: runs.length, workflow_runs: runs }));
  process.exit(0);
}
// The merge queue's batches (#1174): the boss reads a branch's head, creates
// `proofkin/queue/<n>` from main, merges ready heads into it, and deletes it once done; it
// reads the workflows `state.workflows` gives (file name -> YAML) to see whether CI runs on it.
// The step's agent lists them too, to see whether the repository has CI at all (#1153), and
// reads them for the workflows its labels start (#1646).
const repoEndpoint = args.find((arg) => /^repos[/]acme[/]app[/](git[/]|merges$|contents[/])/.test(arg));
if (repoEndpoint) {
  const listing = repoEndpoint === "repos/acme/app/contents/.github/workflows";
  const workflow = repoEndpoint.startsWith("repos/acme/app/contents/.github/workflows/");
  assert.ok(boss || listing || workflow, "only the boss builds batches");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const method = args[args.indexOf("--method") + 1];
  const reply = (body) => {
    if (body !== undefined) console.log(JSON.stringify(body));
    process.exit(0);
  };
  const refuse = (status, message) => {
    console.log(JSON.stringify({ message }));
    fs.writeSync(2, `gh: ${message} (HTTP ${status})`);
    process.exit(1);
  };
  const branchHead = (branch) => {
    const out = spawnSync("git", ["--git-dir", state.origin, "rev-parse", "--verify", "-q",
      `refs/heads/${branch}`], { encoding: "utf8" });
    return out.status === 0 ? out.stdout.trim() : null;
  };
  let match = repoEndpoint.match(/^repos[/]acme[/]app[/]git[/]ref[/]heads[/](.+)$/);
  if (match) {
    assert.equal(method, "GET");
    const sha = branchHead(match[1]);
    if (!sha) refuse(404, "Not Found");
    reply({ ref: `refs/heads/${match[1]}`, object: { sha, type: "commit" } });
  }
  if (repoEndpoint === "repos/acme/app/git/refs") {
    assert.equal(method, "POST");
    const { ref, sha, ...rest } = JSON.parse(fs.readFileSync(0, "utf8"));
    assert.deepEqual(rest, {});
    assert.match(ref, /^refs[/]heads[/]proofkin[/]queue[/]\d+$/);
    if (branchHead(ref.slice("refs/heads/".length))) refuse(422, "Reference already exists");
    execFileSync("git", ["--git-dir", state.origin, "update-ref", ref, sha]);
    record({ op: "BatchBranch", variables: { ref, sha } });
    reply({ ref, object: { sha, type: "commit" } });
  }
  match = repoEndpoint.match(/^repos[/]acme[/]app[/]git[/]refs[/]heads[/](proofkin[/]queue[/]\d+)$/);
  if (match) {
    assert.equal(method, "DELETE");
    const existed = Boolean(branchHead(match[1]));
    record({ op: "BatchDelete", variables: { branch: match[1], existed } });
    if (!existed) refuse(422, "Reference does not exist");
    execFileSync("git", ["--git-dir", state.origin, "update-ref", "-d", `refs/heads/${match[1]}`]);
    reply();
  }
  if (repoEndpoint === "repos/acme/app/merges") {
    assert.equal(method, "POST");
    const { base, head: merged, commit_message: message, ...rest } = JSON.parse(fs.readFileSync(0, "utf8"));
    assert.deepEqual(rest, {});
    assert.match(base, /^proofkin[/]queue[/]\d+$/);
    const work = fs.mkdtempSync(path.join(__dirname, "batch-"));
    execFileSync("git", ["clone", "-q", "-c", "core.autocrlf=false", "--branch", base, state.origin, work]);
    const git = (...more) => spawnSync("git", ["-C", work, "-c", "user.name=GitHub",
      "-c", "user.email=noreply@github.com", ...more], { encoding: "utf8" });
    if (git("merge", "-q", "--no-ff", "--no-edit", "-m", message, merged).status !== 0) {
      record({ op: "BatchMerge", variables: { base, head: merged, conflict: true } });
      refuse(409, "Merge conflict");
    }
    assert.equal(git("push", "-q", "origin", `HEAD:refs/heads/${base}`).status, 0);
    const sha = git("rev-parse", "HEAD").stdout.trim();
    record({ op: "BatchMerge", variables: { base, head: merged, sha } });
    reply({ sha });
  }
  assert.equal(method, "GET");
  if (listing) {
    record({ op: boss ? "ReadWorkflows" : "WorkerReadWorkflows", variables: {} });
    if (!state.workflows) refuse(404, "Not Found");
    reply(Object.keys(state.workflows).map((name) =>
      ({ name, path: `.github/workflows/${name}`, type: "file" })));
  }
  // A workflow file, at a commit when `ref` names one (as a run's head, #2968).
  match = repoEndpoint.match(
    /^repos[/]acme[/]app[/]contents[/][.]github[/]workflows[/]([^/?]+)(?:[?]ref=[0-9a-f]{40})?$/);
  assert.ok(match, args.join(" "));
  const text = state.workflows?.[match[1]];
  if (text === undefined) refuse(404, "Not Found");
  const content = Buffer.from(text).toString("base64").replace(/(.{60})/g, "$1\n");
  reply({ name: match[1], encoding: "base64", content });
}
// The base branch's merge rules a pull request step reads (#2496): `state.rules` as GitHub
// answers its rulesets, and `state.protection` as its classic branch protection (none: the
// branch isn't protected).
const rulesEndpoint = args.find((arg) =>
  arg === `repos/acme/app/rules/branches/${target}` || arg === `repos/acme/app/branches/${target}/protection`);
if (rulesEndpoint) {
  assert.equal(args[args.indexOf("--method") + 1], "GET");
  if (rulesEndpoint.startsWith("repos/acme/app/rules/")) {
    console.log(JSON.stringify(state.rules ?? []));
    process.exit(0);
  }
  if (state.protection) {
    console.log(JSON.stringify(state.protection));
    process.exit(0);
  }
  console.log(JSON.stringify({ message: "Branch not protected" }));
  fs.writeSync(2, "gh: Branch not protected (HTTP 404)");
  process.exit(1);
}
// The comment that saves the re-run of failures unrelated to the pull request (#4664): the step's
// agent posts it, then edits it with what came of the re-run.
const commentEndpoint = args.find((arg) =>
  /^repos[/]acme[/]app[/]issues[/](7[/]comments|comments[/]\d+)$/.test(arg));
if (commentEndpoint) {
  assert.equal(process.env.GH_TOKEN, "fake-token", "the step's agent comments as itself");
  assert.equal(args[args.indexOf("--hostname") + 1], "github.com");
  const edited = commentEndpoint.match(/comments[/](\d+)$/)?.[1];
  assert.equal(args[args.indexOf("--method") + 1], edited ? "PATCH" : "POST");
  const { body, ...rest } = JSON.parse(fs.readFileSync(0, "utf8"));
  assert.deepEqual(rest, {});
  const posted = prior.filter((call) => call.op === "PostComment");
  const id = edited ? Number(edited) : 9000 + posted.length;
  if (edited) assert.ok(posted.some((call) => call.variables.id === id), `no comment ${id}`);
  record({ op: edited ? "EditComment" : "PostComment", variables: { id, body } });
  console.log(JSON.stringify({ id, body }));
  process.exit(0);
}
if (args[1] !== "graphql") {
  const match = args.at(-1).match(/^repos[/]acme[/]app[/]collaborators[/]([^/]+)[/]permission$/);
  assert.ok(match, args.join(" "));
  record({ permission: match[1] });
  if ((state.unreadable ?? []).includes(match[1])) {
    fs.writeSync(2, "gh: Resource not accessible by integration (HTTP 403)" + String.fromCharCode(10));
    process.exit(1);
  }
  console.log(JSON.stringify({ permission: state.permissions[match[1]] ?? "none" }));
  process.exit(0);
}

const { query, variables } = JSON.parse(fs.readFileSync(0, "utf8"));
const op = query.split(/\s+/)[1].split("(")[0];
const data = (body) => {
  record(reviewer ? { op: `Reviewer${op}`, variables: { ...variables, login: reviewer } }
    : { op: boss ? `Boss${op}` : op, variables });
  console.log(JSON.stringify({ data: body }));
};
const page = (nodes, size = 2, after = variables.after) => {
  const start = Number(after ?? 0);
  const end = start + size;
  return { nodes: nodes.slice(start, end), pageInfo: {
    hasNextPage: end < nodes.length, endCursor: end < nodes.length ? String(end) : null,
  } };
};
// A page of a head's checks as its rollup lists them: 100, or `state.checksPage` (#4783).
const rollupPage = (checks, after) => page(checks.map((check) =>
  check.context === undefined
    ? { name: check.name, status: check.status, conclusion: check.conclusion,
      completedAt: check.completedAt, detailsUrl: check.detailsUrl, checkSuite: check.checkSuite }
    : { context: check.context, state: check.state }), state.checksPage ?? 100, after);
// Read each loose ref afresh, without starting Git on every poll. Git handles packed refs.
function branchTip(branch) {
  const ref = path.join(state.origin, "refs", "heads", branch);
  if (fs.existsSync(ref)) return fs.readFileSync(ref, "utf8").trim();
  return execFileSync("git", ["--git-dir", state.origin, "rev-parse", branch], { encoding: "utf8" }).trim();
}
function head() {
  return state.headOverride || branchTip(state.branch);
}
function visibleHead() {
  // Until GitHub shows the boss its update, both the pull request and its checks
  // still name the old head (#3115).
  if (boss && state.updateLag) {
    const update = prior.findLast((c) => c.op === "BossUpdateBranch" && c.variables.updated);
    if (update) return update.variables.head;
  }
  return head();
}
const comments = (thread) => {
  const own = prior.flatMap((c, at) =>
    replyOps.includes(c.op) && c.variables.id === thread.id ? [{ c, at }] : []);
  const replies = own.map(({ c }, i) => ({ id: `${thread.id}-own-${i}`,
      author: user(c.variables.login ?? (c.op === "BossReplyToReviewThread" ? "Boss" : "Worker")),
      body: c.variables.body, diffHunk: "" }));
  // `thread.bossComment` comes right after the reply that first resolved the thread, or after
  // its comments when the test set it resolved (#3363): the boss sees it at once, the step's
  // agent once the boss opened the thread again.
  const resolvedAt = prior.findIndex((c) => resolveOps.includes(c.op) && c.variables.id === thread.id);
  const reopened = prior.some((c) => c.op === "BossUnresolveReviewThread" && c.variables.id === thread.id);
  if (thread.bossComment && (resolvedAt >= 0 || thread.isResolved) && (boss || reopened)) {
    const before = resolvedAt < 0 ? 0 : own.filter(({ at }) => at < resolvedAt).length;
    return [...thread.comments, ...replies.slice(0, before), thread.bossComment, ...replies.slice(before)];
  }
  // `thread.late.comment` shows once the boss replied to thread `late.after`, just before any
  // reply on its own thread.
  if (thread.late && prior.some((c) => c.op === "BossReplyToReviewThread"
    && c.variables.id === thread.late.after)) {
    return [...thread.comments, thread.late.comment, ...replies];
  }
  // `thread.followUp`, a comment or a list of them, comes after the first reply.
  return thread.followUp
    ? [...thread.comments, ...replies.slice(0, 1), ...[].concat(thread.followUp), ...replies.slice(1)]
    : [...thread.comments, ...replies];
};
// A thread is resolved as the last resolve or unresolve of it left it, else as the test set it;
// `thread.resolvedAgain`: a person resolved it last.
const resolvedNow = (thread) => {
  if (thread.resolvedAgain) return true;
  const last = prior.findLast((c) => [...resolveOps, ...unresolveOps].includes(c.op)
    && c.variables.id === thread.id);
  return last ? resolveOps.includes(last.op) : Boolean(thread.isResolved);
};
const known = (id) => threads.find((thread) => thread.id === id);

// The worker's calls of each operation `state.tlsTimeouts` names fail that many times first, as
// when GitHub's connection fails for a moment (#1588).
const timedOut = prior.filter((c) => c.op === "TlsHandshakeTimeout" && c.variables.op === op).length;
if (!boss && timedOut < (state.tlsTimeouts?.[op] ?? 0)) {
  record({ op: "TlsHandshakeTimeout", variables: { op } });
  fs.writeSync(2, `Post "https://api.github.com/graphql": net/http: TLS handshake timeout${String.fromCharCode(10)}`);
  process.exit(1);
}
// While `state.githubFails` names an operation, or an operation on one node as
// "ReplyToReviewThread:<thread id>", each of the worker's calls of it fails, the GitHub CLI saying
// what it gives: GitHub's connection that keeps failing, or a refused sign-in (#1588).
const fails = boss ? undefined
  : state.githubFails?.[op] ?? state.githubFails?.[`${op}:${variables.id}`]
    // `state.failsAfterRefusal` does so only once the fake git refused a push (#3959).
    ?? (fs.existsSync(path.join(__dirname, "pushes")) ? state.failsAfterRefusal?.[op] : undefined);
if (fails) {
  record({ op: "GithubFailed", variables: { op, said: fails } });
  fs.writeSync(2, fails + String.fromCharCode(10));
  process.exit(1);
}
// The boss's first calls of each operation `state.bossFails` names fail that many times, as
// when its permission is refused for a moment (#3363). Not its token (HTTP 401): Proofkin asks gh
// for the token again then and makes the call once more, so one failure wouldn't show (#4634).
const bossFailed = prior.filter((c) => c.op === "BossGithubFailed" && c.variables.op === op).length;
if (boss && bossFailed < (state.bossFails?.[op] ?? 0)) {
  record({ op: "BossGithubFailed", variables: { op } });
  fs.writeSync(2, "gh: Resource not accessible by integration (HTTP 403)" + String.fromCharCode(10));
  process.exit(1);
}

// A setting saved while the boss makes the call `state.onBossCall` names (#4620).
if (boss && state.onBossCall?.op === op) {
  const { path: saved, text } = state.onBossCall;
  fs.writeFileSync(`${saved}.new`, text);
  fs.renameSync(`${saved}.new`, saved);
}
// GitHub refuses the token of the boss's first call of `state.staleToken` (HTTP 401): Proofkin asks
// gh for the token again, then would make the call once more.
if (boss && state.staleToken === op && !prior.some((c) => c.op === `Boss${op}`)) {
  record({ op: `Boss${op}`, variables });
  fs.writeSync(2, "gh: Bad credentials (HTTP 401)" + String.fromCharCode(10));
  process.exit(1);
}

switch (op) {
  case "OpenedFrom":
    assert.equal(variables.branch, state.branch);
    if (state.openNew && !prior.some((c) => c.op === "OpenPullRequest")) {
      data({ repository: { pullRequests: { nodes: [] } } });
      break;
    }
    data({ repository: { pullRequests: { nodes: [{ number: 7, state: state.state,
      headRefOid: head(), url: "https://github.com/acme/app/pull/7" }] } } });
    break;
  case "PullRequestState": {
    assert.ok(query.includes("state mergeable"));
    assert.ok(query.includes("author { name user { login } } committer { user { login } }"));
    assert.ok(query.includes("baseRef { target { oid } }"));
    assert.ok(query.includes("timelineItems(itemTypes: [BASE_REF_CHANGED_EVENT], last: 1) { totalCount }"));
    if (other(variables.number)) {
      const n = variables.number;
      const oid = headOf(n);
      const base = mainHead();
      data({ repository: { pullRequest: { id: `PR_${n}`, state: otherMerged(n) ? "MERGED" : "OPEN",
        mergedBy: otherMerged(n) ? user("boss") : null, mergeable: "MERGEABLE",
        mergeStateStatus: "CLEAN", isDraft: false, baseRefName: "main", baseRefOid: base,
        baseRef: { target: { oid: base } }, baseRefChanges: { totalCount: 0 },
        commits: { nodes: [{ commit: { oid,
          statusCheckRollup: { state: "SUCCESS", contexts: { nodes: [{ name: "ci" }] } } } }] },
        headRefName: state.pulls[String(n)].branch, headRefOid: oid, isCrossRepository: false } } });
      break;
    }
    assert.equal(variables.number, 7);
    assert.ok(query.includes("mergeStateStatus isDraft"));
    assert.ok(query.includes("contexts(first: 100) { pageInfo { hasNextPage }"));
    assert.ok(query.includes("... on StatusContext { context state }"));
    // Which job each check run runs (#1717).
    assert.ok(query.includes("conclusion completedAt detailsUrl"));
    assert.ok(query.includes("checkSuite { status app { slug } }"));
    // With `state.bossBlind`, the boss's account can't see the repository (#4783).
    if (boss && state.bossBlind) {
      record({ op: "BossSawNoRepository", variables });
      console.log(JSON.stringify({ data: { repository: null }, errors: [{ type: "NOT_FOUND",
        path: ["repository"], message: "Could not resolve to a Repository with the name 'acme/app'." }] }));
      break;
    }
    // With `state.headMovesBeforeReread`, someone pushes `to` once the worker read the head
    // `from` and acted on it, right before it reads the pull request again (#3959).
    const moves = state.headMovesBeforeReread;
    if (!boss && moves && head() === moves.from) {
      if (prior.some((c) => c.op === "MovingHeadRead")) {
        execFileSync("git", ["--git-dir", state.origin, "update-ref", `refs/heads/${state.branch}`,
          moves.to, moves.from]);
      } else {
        record({ op: "MovingHeadRead", variables: moves });
      }
    }
    const current = visibleHead();
    const isDraft = prior.some((c) => c.op === "OpenPullRequest" && c.variables.draft)
      && !prior.some((c) => c.op === "MarkPullRequestReady");
    const updateConflict = prior.findLast((c) => c.op === "BossUpdateBranch" && c.variables.conflict
      && c.variables.head === current);
    const conflict = (state.conflict && state.conflict.head === current) || Boolean(updateConflict);
    const status = statusFor(current);
    const proofkin = status && { state: status.state.toUpperCase(), description: status.description };
    const checks = checksFor(current);
    const rollup = (state.checkHead === current ? state.ciRollup : state.draftChecks)
      ?? (state.honorProofkinStatus ? proofkin?.state : undefined)
      ?? (givenChecks(current) ? undefined : ciState(current)) ?? (checks.length ? "SUCCESS" : undefined);
    const contexts = rollupPage(checks, null);
    const mergeState = state.honorProofkinStatus && state.mergeStateStatus === "CLEAN" && proofkin?.state === "FAILURE"
      ? "UNSTABLE" : state.mergeStateStatus;
    const oid = (boss && state.bossHead) || current;
    // With `state.requireUpToDate`, branch protection requires branches to be up to date: GitHub
    // reports a head that lacks main's head `BEHIND` (#3115).
    const behindMain = state.requireUpToDate && Number(execFileSync("git", ["--git-dir",
      state.origin, "rev-list", "--count", `${oid}..main`], { encoding: "utf8" }).trim()) > 0;
    // With `state.mergeableUnknown` (a count), GitHub computes the pull request's mergeability
    // again for the boss's next that many reads, as once main moved (#3115).
    const unknown = boss && prior.filter((c) => c.op === "MergeableUnknown").length
      < (state.mergeableUnknown ?? 0);
    if (unknown) record({ op: "MergeableUnknown", variables: { head: oid } });
    const base = targetHead();
    data({ repository: { pullRequest: { id: "PR_7", state: pullState(prior),
      mergedBy: pullState(prior) === "MERGED" ? user("boss") : null,
      mergeable: unknown ? "UNKNOWN" : conflict ? "CONFLICTING" : "MERGEABLE",
      mergeStateStatus: unknown ? "UNKNOWN" : isDraft ? "DRAFT" : conflict ? "DIRTY"
        : behindMain && mergeState === "CLEAN" ? "BEHIND" : mergeState,
      isDraft, baseRefName: target,
      baseRef: !boss && state.workerMissingBase ? null : { target: { oid: base } },
      // Two base changes for each retarget and back.
      baseRefChanges: { totalCount: 2 * prior.filter((c) => c.op === "RetargetedAndBack").length },
      baseRefOid: state.conflict?.base ?? updateConflict?.variables.base ?? state.baseRefOid ?? base,
      commits: { nodes: [{ commit: { oid,
        author: { name: "Other Contributor", user: state.headAuthor ? user(state.headAuthor) : null },
        statusCheckRollup: rollup || checks.length ? { state: rollup ?? null, contexts } : null } }] },
      // With `state.bossBranch`, the boss reads that #7 is from that branch, and with
      // `state.bossFork`, that it is from a fork (#4783).
      headRefName: (boss && state.bossBranch) || state.branch, headRefOid: oid,
      isCrossRepository: Boolean(boss && state.bossFork) } } });
    // With `state.headMovesAfterRead`, someone pushes `to` right after the worker reads the
    // head `from`, so its next fetch finds a newer head than GitHub just named (#3959).
    if (!boss && state.headMovesAfterRead?.from === oid) {
      execFileSync("git", ["--git-dir", state.origin, "update-ref", `refs/heads/${state.branch}`,
        state.headMovesAfterRead.to, oid]);
      record({ op: "HeadMovedAfterRead", variables: state.headMovesAfterRead });
    }
    break;
  }
  // All checks of #7's head, page by page, when its state lists only the first (#4783).
  case "PullRequestRollupPage": {
    assert.ok(query.includes("contexts(first: 100, after: $after)"));
    assert.equal(variables.number, 7);
    const current = visibleHead();
    const oid = (boss && state.bossHead) || current;
    data({ repository: { pullRequest: { headRefOid: oid, commits: { nodes: [{ commit: { oid,
      statusCheckRollup: { contexts: rollupPage(checksFor(current), variables.after) } } }] } } } });
    break;
  }
  // The commit a pull request the boss merged left main at (#3115).
  case "MergedPullRequest": {
    assert.ok(boss);
    const n = variables.number;
    const number = n === 7 ? undefined : n;
    assert.ok(n === 7 || other(n), `unexpected pull request #${n}`);
    const merged = n === 7 ? pullState(prior) === "MERGED" : otherMerged(n);
    const made = prior.findLast((c) => c.op === "MergeCommit" && c.variables.number === number);
    data({ repository: { pullRequest: { state: merged ? "MERGED" : "OPEN", createdAt: "2023-11-14T22:13:20Z",
      mergeCommit: merged ? { oid: made?.variables.commit ?? mainHead() } : null } } });
    break;
  }
  case "PullRequestDeclineRevision": {
    assert.ok(boss);
    assert.equal(variables.number, 7);
    const oid = head();
    const status = statusFor(oid);
    const context = status && { state: status.state.toUpperCase(), description: status.description };
    const base = execFileSync("git", ["--git-dir", state.origin, "rev-parse", "main"], { encoding: "utf8" }).trim();
    data({ repository: { pullRequest: { id: "PR_7", state: pullState(prior),
      title: "The pull request from GitHub", baseRefOid: base, headRefOid: state.bossHead || oid,
      headRefName: state.branch, isCrossRepository: false,
      commits: { nodes: [{ commit: { oid, status: { context } } }] },
    } } });
    break;
  }
  case "PullRequestFailedChecks":
  case "MergedPullRequestChecks": {
    assert.ok(query.includes("contexts(first: 100, after: $after)"));
    assert.equal(query.match(/isRequired[(]pullRequestNumber: [$]number[)]/g).length, 2);
    if (other(variables.number)) {
      const n = variables.number;
      const oid = headOf(n);
      const checks = [{ name: "ci", status: "COMPLETED", conclusion: "SUCCESS", isRequired: false }];
      data({ repository: { pullRequest: { state: otherMerged(n) ? "MERGED" : "OPEN", headRefOid: oid,
        headRefName: state.pulls[String(n)].branch, isCrossRepository: false,
        commits: { nodes: [{ commit: { oid, statusCheckRollup: { contexts: page(checks) } } }] },
      } } });
      break;
    }
    assert.equal(variables.number, 7);
    const current = visibleHead();
    const oid = state.checkCommitOverride ?? current;
    const checks = checksFor(current);
    data({ repository: { pullRequest: { state: pullState(prior), headRefOid: current,
      headRefName: state.branch, isCrossRepository: false,
      commits: { nodes: [{ commit: { oid, statusCheckRollup: { contexts: page(checks) } } }] },
    } } });
    break;
  }
  // The checks of one commit of #7, which a review round reads of the head before its own
  // (#4940): those `state.commitChecks` gives for it, else the ones GitHub reports for a head.
  case "CommitChecks": {
    assert.ok(query.includes("contexts(first: 100, after: $after)"));
    assert.equal(query.match(/isRequired[(]pullRequestNumber: [$]number[)]/g).length, 2);
    assert.equal(variables.number, 7);
    assert.match(variables.oid, /^[0-9a-f]{40}$/);
    const checks = state.commitChecks?.[variables.oid] ?? checksFor(variables.oid);
    data({ repository: { object: { oid: variables.oid,
      statusCheckRollup: checks.length ? { contexts: page(checks) } : null } } });
    break;
  }
  case "CopilotReviews": {
    assert.equal(variables.id, "PR_7");
    assert.ok(query.includes("commit { oid } submittedAt"));
    const reviews = (state.copilotReviews ?? []).slice().reverse();
    data({ node: { reviews: page(reviews, 2, variables.before) } });
    break;
  }
  case "MarkPullRequestReady":
    assert.equal(variables.id, "PR_7");
    assert.ok(query.includes("markPullRequestReadyForReview"));
    assert.ok(prior.some((c) => c.op === "OpenPullRequest" && c.variables.draft));
    assert.ok(!prior.some((c) => c.op === "MarkPullRequestReady"));
    data({ markPullRequestReadyForReview: { pullRequest: { isDraft: false } } });
    break;
  case "ReviewThreads":
  case "ReopenedReviewThreads":
    assert.ok(query.includes("id isResolved isOutdated path line resolvedBy { login }"));
    if (variables.id !== "PR_7") {
      assert.ok(other(Number(variables.id.replace("PR_", ""))), variables.id);
      data({ node: { reviewThreads: page([], 4) } });
      break;
    }
    assert.equal(variables.id, "PR_7");
    data({ node: { reviewThreads: page(threads.map((thread) => ({
      ...thread, comments: page(comments(thread), 2, null), isResolved: resolvedNow(thread),
    })), 4) } });
    break;
  case "ReviewThreadComments":
    data({ node: { comments: page(comments(known(variables.id))) } });
    break;
  case "CiFixComments": {
    assert.equal(variables.id, "PR_7");
    assert.ok(query.includes("comments(first: 100, after: $after)"));
    assert.ok(query.includes("author { login __typename } editor { login __typename } body createdAt isMinimized url"));
    assert.ok(query.includes("headRefOid baseRefName"));
    const oid = head();
    const committedDate = state.committedDate ?? "2026-12-23T00:43:00Z";
    const again = prior.some((c) => c.op === "CiFixComments");
    let conversation = state.conversation;
    if (state.afterChecks) {
      const runs = readShared(path.join(path.dirname(state.origin), "check-runs.jsonl"), "");
      for (const line of runs.split("\n").filter(Boolean)) {
        const { name, readme } = JSON.parse(line);
        if (name === "fmt" && state.afterChecks[readme]) conversation = state.afterChecks[readme];
      }
    } else if (state.beforePush && again) {
      conversation = state.beforePush;
    }
    data({ node: {
      headRefOid: oid, baseRefName: (again && state.retargetBeforePush) || target,
      commits: { nodes: [{ commit: { oid, committedDate } }] },
      comments: page((conversation ?? []).map((comment, i) => ({
        createdAt: "2026-12-23T00:44:00Z", isMinimized: false,
        url: `https://github.com/acme/app/pull/7#issuecomment-${7973823248 + i}`,
        ...comment,
      }))),
    } });
    break;
  }
  case "ReviewRoundComments":
    assert.equal(variables.id, "PR_7");
    data({ node: { comments: page([
      { author: user("worker"), body: "A regular pull request comment, not a round." },
      { author: user("worker"), body: "<!-- proofkin-review-round: invalid -->" },
      ...(state.conversation ?? []),
      ...prior.filter((c) => c.op === "PullRequestUpdateComment" && !state.hidePostedComments)
        .map((c) => ({ author: user("Worker"), body: c.variables.body })),
      ...prior.filter((c) => c.op === "PostComment").map(({ variables: { id, body } }) => ({
        author: user(state.rerunSavedBy ?? "Worker"),
        body: prior.findLast((c) => c.op === "EditComment" && c.variables.id === id)?.variables.body ?? body,
        url: `https://github.com/acme/app/pull/7#issuecomment-${id}`,
      })),
    ]) } });
    break;
  case "ReplyToReviewThread": {
    const earlier = prior.filter((c) => replyOps.includes(c.op) && c.variables.id === variables.id);
    assert.ok(query.includes("addPullRequestReviewThreadReply"));
    assert.ok(known(variables.id));
    if (reviewer || boss && variables.body.startsWith("The boss disagrees: ")) {
      assert.ok(!variables.body.includes(replyMarker));
    } else if (boss && state.ownerNotes?.includes(variables.body)) {
      // The owner's own words in a bot's thread, as they are (#4455).
      assert.ok(!variables.body.includes("<!--"));
    } else {
      if (boss && variables.body.startsWith("Handled by ")) {
        assert.ok(variables.body.endsWith(`<!-- proofkin-review-resolved -->\n\n${replyMarker}`));
      } else if (boss) assert.ok(variables.body.startsWith("The boss agrees: "));
      assert.ok(variables.body.endsWith(replyMarker));
    }
    if (variables.body.startsWith("Fixed in")) {
      assert.ok(variables.body.startsWith("Fixed in `" + head().slice(0, 7) + "`: "));
    }
    data({ addPullRequestReviewThreadReply: {
      comment: { id: `${variables.id}-own-${earlier.length}` } } });
    break;
  }
  case "ResolveReviewThread":
    assert.ok(query.includes("resolveReviewThread"));
    assert.ok(prior.some((c) => c.op === (boss ? "BossReplyToReviewThread" : "ReplyToReviewThread")
      && c.variables.id === variables.id));
    data({ resolveReviewThread: { thread: { isResolved: true } } });
    break;
  case "UnresolveReviewThread":
    assert.ok(query.includes("unresolveReviewThread"));
    assert.ok(known(variables.id));
    assert.ok(resolvedNow(known(variables.id)));
    data({ unresolveReviewThread: { thread: { isResolved: false } } });
    break;
  case "PullRequestUpdateComment":
    assert.equal(variables.id, "PR_7");
    data({ addComment: { clientMutationId: null } });
    break;
  // CI on a batch's branch: `state.batchChecks` holds it (e.g. "PENDING"); otherwise it fails
  // when the batch has one of the heads in `state.batchFailWith`, and passes. The step's agent
  // reads CI on the base commit it merges right before a push too (#2804): `state.baseChecks`,
  // else it passed.
  case "BatchChecks": {
    assert.deepEqual([variables.owner, variables.name], ["acme", "app"]);
    if (!boss) {
      const rollup = state.baseChecks ?? "SUCCESS";
      data({ repository: { object: { statusCheckRollup: { state: rollup,
        contexts: { nodes: [{ name: "ci", conclusion: rollup }] } } } } });
      break;
    }
    const failing = (state.batchFailWith ?? []).some((sha) => spawnSync("git", ["--git-dir",
      state.origin, "merge-base", "--is-ancestor", sha, variables.oid]).status === 0);
    const rollup = state.batchChecks ?? (failing ? "FAILURE" : "SUCCESS");
    const conclusion = rollup === "PENDING" ? null : rollup;
    data({ repository: { object: { statusCheckRollup: { state: rollup,
      contexts: { nodes: [{ name: "ci", conclusion }] } } } } });
    break;
  }
  // The labels pull request #7 has (#1646): those its step added, and `state.labels`.
  case "PullRequestLabels": {
    assert.equal(variables.number, 7);
    assert.ok(query.includes("labels(first: 100) { nodes { name } }"));
    const added = prior.filter((c) => c.op === "AddLabels").flatMap((c) => c.variables.labels);
    const labels = [...new Set([...added, ...(state.labels ?? [])])];
    data({ repository: { pullRequest: { labels: { nodes: labels.map((name) => ({ name })) } } } });
    break;
  }
  // The repository's merge settings, as the base branch's rules read them (#2496).
  case "MergeSettings":
    assert.deepEqual([variables.owner, variables.name], ["acme", "app"]);
    data({ repository: state.mergeSettings ?? { mergeCommitAllowed: true, squashMergeAllowed: true,
      rebaseMergeAllowed: true, viewerDefaultMergeMethod: "MERGE" } });
    break;
  // The title and commits of pull request #7 the boss merges (#2496): `state.commitMessages`;
  // or of another ready pull request a batch merges with it (#1174).
  case "PlanPullMerge":
    assert.ok(boss);
    assert.ok(query.includes("baseRef { target { oid } }"));
    // The target moves after the checks, while the PR's baseRefOid still names the old tip.
    if (state.mainMovesBeforeMerge && !prior.some((c) => c.op === "MainMovedByHand")) {
      moveMainByHand();
    }
    if (other(variables.number)) {
      data({ repository: { pullRequest: { title: `Pull request #${variables.number}`,
        baseRefName: "main", baseRef: { target: { oid: mainHead() } },
        commits: { nodes: [{ commit: { message: "Other work" } }] } } } });
      break;
    }
    assert.equal(variables.number, 7);
    data({ repository: { pullRequest: { title: state.title ?? "Plan step", baseRefName: target,
      baseRef: { target: { oid: targetHead() } },
      commits: { nodes: (state.commitMessages ?? ["Signed work"]).map((message) =>
        ({ commit: { message } })) } } } });
    break;
  // The reviews of #7, as the base branch's required approvals count them (#2496):
  // `state.bossReviews` gives GitHub's decision and the latest reviews.
  case "PullRequestApprovals": {
    assert.equal(variables.number, 7);
    const given = state.bossReviews ?? {};
    data({ viewer: { login: boss ? "boss" : "worker" }, repository: { pullRequest: {
      reviewDecision: given.decision ?? null, author: { login: "worker" },
      commits: { nodes: [{ commit: { oid: head(), committer: { user: { login: "worker" } },
        author: { user: { login: "worker" } } } }] },
      latestOpinionatedReviews: { nodes: (given.reviews ?? []).map((review) => ({
        state: review.state, author: { login: review.login }, commit: { oid: head() } })) },
      reviewRequests: { nodes: [] } } } });
    break;
  }
  // What a message that asks for #7's approval says of it (#4783). With `state.bossTitle`, the
  // boss reads that title, as when it changed since the worker looked.
  case "PullRequestFacts":
    assert.equal(variables.number, 7);
    data({ repository: { pullRequest: { title: (boss && state.bossTitle) || (state.title ?? "Plan step"), additions: 3,
      deletions: 1, changedFiles: 1,
      closingIssuesReferences: { nodes: [{ number: 12, repository: { nameWithOwner: "acme/app" } }] },
      files: { nodes: [{ path: "src/cart.rs", additions: 3, deletions: 1 }],
        pageInfo: { hasNextPage: false } } } } });
    break;
  // The deployments of #7's head (#4783): `state.deployments`, one successful to each environment.
  case "HeadDeployments":
    assert.equal(variables.head, head());
    data({ repository: { object: { deployments: { nodes: (state.deployments ?? []).map((environment) => ({
      environment, statuses: { nodes: [{ state: "SUCCESS", createdAt: "2026-07-01T10:00:00Z" }] } })) } } } });
    break;
  // The base branch's owners file: `state.codeOwners`.
  case "CodeOwners":
    data({ repository: { github: state.codeOwners ? { text: state.codeOwners } : null, root: null, docs: null } });
    break;
  case "PullRequestFiles":
    assert.equal(variables.number, 7);
    data({ repository: { pullRequest: { files: { nodes: [{ path: "src/cart.rs" }],
      pageInfo: { hasNextPage: false } } } } });
    break;
  // The boss adds #7 to GitHub's merge queue (#2496), which merges it once the test sets
  // `state.queueMerges`.
  case "EnqueuePullRequest":
    assert.ok(boss);
    assert.equal(variables.id, "PR_7");
    assert.equal(variables.head, head());
    record({ op: "Enqueued", variables: { head: variables.head } });
    data({ enqueuePullRequest: { mergeQueueEntry: { position: 1 } } });
    break;
  // The boss takes #7 out of the queue (#4620), unless GitHub refuses: `state.dequeueRefusal`.
  case "DequeuePullRequest":
    assert.ok(boss);
    assert.equal(variables.id, "PR_7");
    if (state.dequeueRefusal) {
      record({ op: "BossDequeuePullRequest", variables });
      console.log(JSON.stringify({ data: null, errors: [{ message: state.dequeueRefusal }] }));
      break;
    }
    record({ op: "Dequeued", variables: {} });
    data({ dequeuePullRequest: { mergeQueueEntry: { position: 1 } } });
    break;
  case "PlanPullQueue": {
    assert.ok(boss);
    assert.equal(variables.number, 7);
    const moves = prior.filter((c) => ["Enqueued", "Dequeued"].includes(c.op));
    const enqueued = moves.at(-1)?.op === "Enqueued";
    const mergesNow = enqueued && state.queueMerges === true && pullState(prior) === "OPEN";
    if (mergesNow) record({ op: "Merged", variables: { head: head(), queue: true } });
    const merged = mergesNow || pullState(prior) === "MERGED";
    data({ repository: { pullRequest: { state: merged ? "MERGED" : "OPEN", headRefOid: head(),
      isInMergeQueue: enqueued && !merged, timelineItems: { nodes: [] } } } });
    break;
  }
  default:
    throw new Error(`Unexpected operation: ${op}`);
}
