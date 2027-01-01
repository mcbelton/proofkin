// Fake gh for Fix main first (#1879, tests/fix_main.rs): GitHub's REST API for one repository,
// acme/app, and the tracker's few GraphQL calls on its issues, read from state.json next to
// this script, and written back as the boss changes it.
// `state.issues` are its issues; `state.runs` its workflow runs, each at its latest attempt with
// its earlier ones in `attempts`, the failed jobs of which a re-run gives the result
// `state.rerun[id]` says. With `state.rerun_first[id]`, another agent re-runs them a moment
// before the boss does: that attempt runs, so GitHub refuses the boss's (HTTP 403 "This
// workflow is already running"), as it refuses any re-run of a run that runs.
// `state.compare["A...B"]` are the commits between two commits, B ahead of A (or
// `{ status, commits }` for another status); `state.permissions[login]` what
// an account may do there (an account it doesn't name is unknown: 404). With `state.runs_later`
// (`{ after, runs }`), `runs` join `state.runs` once `after` lists of a workflow's runs were
// read. Every API call is
// logged to calls.jsonl, comments also to `state.comments`: each with its id, issue, body,
// author (`state.login`, else alice, the account the agents share) and dates, which a test may
// set. With `state.comment_first[number]` (`{ author, body }`), another agent comments on issue
// `number` a moment before the boss's next comment there, as when both take it at once. With
// `state.lag[number]` (`{ hide, reads }`), the next `reads` lists of issue `number`'s comments
// miss the comments whose ids `hide` names, as GitHub's lists may lag behind a comment just
// posted. With `state.fail["METHOD endpoint"]` (`{ status, message, done }`), the next such call
// fails with HTTP `status` saying `message`; with `done`, GitHub carried it out first, as when a
// gateway loses its answer. `state.jobs[run]` are a run's jobs, `state.attempt_jobs[run][attempt]`
// those of one of its attempts with their steps, `state.annotations[job]` GitHub's annotations
// on a job's check run (none: 404), and `state.logs[job]` the log
// `gh run view --job` gives of a job's failed steps (none: it fails). `state.pulls[number]` is
// the commit pull request `number` merged as (none: it is open). `state.open_pulls` are the
// numbers a plan's wait finds to be open pull requests; GitHub refuses the next
// `state.wait_fails` reads of such a number.
const fs = require("node:fs");
const path = require("node:path");

const args = process.argv.slice(2);
if (args[0] === "auth" && args[1] === "token") {
  console.log("fake-token");
  process.exit(0);
}
if (args[0] !== "api" && !(args[0] === "run" && args[1] === "view")) {
  throw new Error(`Unexpected arguments: ${args}`);
}
const statePath = path.join(__dirname, "state.json");
const state = JSON.parse(fs.readFileSync(statePath, "utf8"));
if (args[0] === "run") {
  // `gh run view --repo github.com/acme/app --job ID --log-failed`: job ID's failed steps' log.
  const job = args[args.indexOf("--job") + 1];
  fs.appendFileSync(path.join(__dirname, "calls.jsonl"),
    JSON.stringify({ method: "LOG", endpoint: `jobs/${job}`, body: null }) + String.fromCharCode(10));
  const log = (state.logs ?? {})[job];
  if (log === undefined) {
    fs.writeSync(2, "failed to get run log: HTTP 404: Not Found");
    process.exit(1);
  }
  process.stdout.write(log);
  process.exit(0);
}
if (args[1] === "graphql") {
  // The tracker's GraphQL calls on acme/app's issues, as Fix main first closes what is left of
  // a resolved issue (#2813): an issue's `parent` names its parent issue's number, its node id
  // is `I<number>`, and `closeIssue` keeps the `state_reason` it was asked for.
  const { query, variables } = JSON.parse(fs.readFileSync(0, "utf8"));
  const name = query.trim().split(/[\s({]/)[1];
  fs.appendFileSync(path.join(__dirname, "calls.jsonl"),
    JSON.stringify({ method: "GRAPHQL", endpoint: name, body: variables }) + String.fromCharCode(10));
  const url = "https://github.com/acme/app";
  const node = (issue) => ({
    id: `I${issue.number}`, number: issue.number, title: issue.title, body: issue.body ?? "",
    url: `${url}/issues/${issue.number}`, state: (issue.state ?? "open").toUpperCase(),
    stateReason: (issue.state ?? "open") === "closed" ? (issue.state_reason ?? "COMPLETED") : null,
  });
  const withSubs = (issue) => {
    const subs = state.issues.filter((sub) => sub.parent === issue.number);
    return {
      ...node(issue),
      parent: issue.parent ? { number: issue.parent, repository: { nameWithOwner: "acme/app" } } : null,
      subIssues: { nodes: subs.map(node) },
      subIssuesSummary: {
        total: subs.length,
        completed: subs.filter((sub) => (sub.state ?? "open") === "closed").length,
      },
      projectItems: { nodes: [] },
      labels: { nodes: (issue.labels ?? []).map((label) => ({ name: label })) },
    };
  };
  let data;
  if (name === "Repo") {
    data = {
      viewer: { id: "U1", login: "alice" },
      repository: { id: "R1", url, visibility: "PRIVATE" },
    };
  } else if (name === "Issues") {
    data = { repository: {} };
    for (const match of query.matchAll(/n([0-9]+): issue\(number: ([0-9]+)\)/g)) {
      const issue = state.issues.find((i) => i.number === Number(match[2]));
      data.repository[`n${match[1]}`] = issue ? withSubs(issue) : null;
    }
  } else if (name === "MergedPullRequest") {
    const commit = (state.pulls ?? {})[variables.number];
    data = { repository: { pullRequest: commit
      ? { state: "MERGED", closedAt: null, mergeCommit: { oid: commit } }
      : { state: "OPEN", closedAt: null, mergeCommit: null } } };
  } else if (name === "WaitIssue") {
    if (state.wait_fails > 0) {
      state.wait_fails -= 1;
      fs.writeFileSync(statePath, JSON.stringify(state, null, 2));
      console.log(JSON.stringify({
        data: { repository: null },
        errors: [{ type: "FORBIDDEN", message: "Resource not accessible" }],
      }));
      process.exit(0);
    }
    const issue = state.issues.find((i) => i.number === variables.number);
    data = { repository: { issueOrPullRequest: (state.open_pulls ?? []).includes(variables.number)
      ? { __typename: "PullRequest", title: "Other work", state: "OPEN", merged: false }
      : issue ? { __typename: "Issue", ...node(issue) } : null } };
  } else if (query.trim().startsWith("mutation")) {
    data = {};
    for (const [, alias, field] of query.matchAll(/(m[0-9]+): (\w+)\(input: \$m[0-9]+\)/g)) {
      const input = variables[alias];
      const number = Number(String(input.subjectId ?? input.issueId ?? "").slice(1));
      const issue = state.issues.find((i) => i.number === number);
      if (field === "addComment" && issue) {
        const comments = state.comments ?? [];
        const now = new Date().toISOString();
        state.comments = [...comments, {
          id: Math.max(0, ...comments.map((c) => c.id ?? 0)) + 1, issue: number, body: input.body,
          author: state.login ?? "alice", created_at: now, updated_at: now,
        }];
      }
      if (field === "closeIssue" && issue) {
        issue.state = "closed";
        issue.state_reason = input.stateReason ?? "COMPLETED";
      }
      data[alias] = { clientMutationId: null };
    }
    fs.writeFileSync(statePath, JSON.stringify(state, null, 2));
  } else {
    throw new Error(`Unexpected query: ${query}`);
  }
  console.log(JSON.stringify({ data }));
  process.exit(0);
}
const at = args.indexOf("--method");
const method = at >= 0 ? args[at + 1] : "GET";
const endpoint = args.find((arg) => arg.startsWith("repos/")) ?? "";
const body = args.includes("--input") ? JSON.parse(fs.readFileSync(0, "utf8") || "null") : null;
fs.appendFileSync(path.join(__dirname, "calls.jsonl"),
  JSON.stringify({ method, endpoint, body }) + String.fromCharCode(10));

const save = () => fs.writeFileSync(statePath, JSON.stringify(state, null, 2));
const call = `${method} ${endpoint}`;
const failing = (state.fail ?? {})[call];
const reply = (value) => {
  if (failing) refuse(failing.status, failing.message);
  console.log(JSON.stringify(value));
  process.exit(0);
};
const refuse = (status, message) => {
  console.log(JSON.stringify({ message }));
  fs.writeSync(2, `gh: ${message} (HTTP ${status})`);
  process.exit(1);
};
if (failing) {
  delete state.fail[call];
  save();
  if (!failing.done) refuse(failing.status, failing.message);
}
const url = "https://github.com/acme/app";
const [where, query] = endpoint.split("?");
const params = new URLSearchParams(query ?? "");
const parts = where.split("/");
if (parts[1] !== "acme" || parts[2] !== "app") refuse(404, "Not Found");
const rest = parts.slice(3);

const issueJson = (issue) => ({
  number: issue.number,
  title: issue.title,
  body: issue.body,
  html_url: `${url}/issues/${issue.number}`,
  state: issue.state ?? "open",
  labels: issue.labels.map((name) => ({ name })),
  user: { login: issue.author, type: issue.author.endsWith("[bot]") ? "Bot" : "User" },
});
const runJson = (run) => ({ ...run, html_url: `${url}/actions/runs/${run.id}` });
// Starts `run`'s next attempt with `changes`, keeping the one it was at in `run.attempts`.
const nextAttempt = (run, ...changes) => {
  const { run_attempt, status, conclusion } = run;
  run.attempts = [...(run.attempts ?? []), { run_attempt, status, conclusion }];
  Object.assign(run, { run_attempt: run_attempt + 1 }, ...changes);
};
const issueOf = (number) => state.issues.find((issue) => issue.number === Number(number));
// Adds comment `text` of `author` on `issue`, posted now.
const addComment = (issue, text, author) => {
  const comments = state.comments ?? [];
  const now = new Date().toISOString();
  const comment = {
    id: Math.max(0, ...comments.map((c) => c.id ?? 0)) + 1,
    issue: issue.number,
    body: text,
    author,
    created_at: now,
    updated_at: now,
  };
  state.comments = [...comments, comment];
  return comment;
};
const commentJson = (comment) => ({
  id: comment.id,
  body: comment.body,
  user: { login: comment.author },
  created_at: comment.created_at,
  updated_at: comment.updated_at,
  html_url: `${url}/issues/${comment.issue}#issuecomment-${comment.id}`,
});

if (rest[0] === "issues" && rest[1] === "comments") {
  const comment = (state.comments ?? []).find((c) => c.id === Number(rest[2]));
  if (!comment) refuse(404, "Not Found");
  if (method === "PATCH") {
    Object.assign(comment, { body: body.body, updated_at: new Date().toISOString() });
    save();
    reply(commentJson(comment));
  }
  if (method === "DELETE") {
    state.comments = state.comments.filter((c) => c !== comment);
    save();
    reply({});
  }
}
if (rest[0] === "issues") {
  if (rest.length === 1 && method === "GET") {
    const label = params.get("labels");
    reply(state.issues
      .filter((issue) => (issue.state ?? "open") === params.get("state"))
      .filter((issue) => !label || issue.labels.includes(label))
      .map(issueJson));
  }
  const issue = issueOf(rest[1]);
  if (!issue) refuse(404, "Not Found");
  if (rest.length === 2 && method === "GET") reply(issueJson(issue));
  if (rest.length === 2 && method === "PATCH") {
    if (body.state) issue.state = body.state;
    save();
    reply(issueJson(issue));
  }
  if (rest[2] === "comments" && method === "GET") {
    const perPage = Number(params.get("per_page") ?? 30);
    const page = Number(params.get("page") ?? 1);
    const lag = (state.lag ?? {})[issue.number];
    if (lag) {
      lag.reads -= 1;
      if (lag.reads <= 0) delete state.lag[issue.number];
      save();
    }
    reply((state.comments ?? [])
      .filter((c) => c.issue === issue.number)
      .filter((c) => !lag || !lag.hide.includes(c.id))
      .sort((a, b) => a.id - b.id)
      .slice((page - 1) * perPage, page * perPage)
      .map(commentJson));
  }
  if (rest[2] === "comments" && method === "POST") {
    const first = (state.comment_first ?? {})[issue.number];
    if (first) {
      delete state.comment_first[issue.number];
      addComment(issue, first.body, first.author ?? "alice");
    }
    const comment = addComment(issue, body.body, state.login ?? "alice");
    save();
    reply(commentJson(comment));
  }
  if (rest[2] === "labels" && method === "POST") {
    for (const name of body.labels) if (!issue.labels.includes(name)) issue.labels.push(name);
    save();
    reply(issue.labels.map((name) => ({ name })));
  }
  if (rest[2] === "labels" && method === "DELETE") {
    const name = decodeURIComponent(rest[3]);
    if (!issue.labels.includes(name)) refuse(404, "Label does not exist");
    issue.labels = issue.labels.filter((label) => label !== name);
    save();
    reply(issue.labels.map((name) => ({ name })));
  }
}
if (rest[0] === "actions" && rest[1] === "runs") {
  const run = state.runs.find((r) => r.id === Number(rest[2]));
  if (!run) refuse(404, "Not Found");
  if (rest.length === 3 && method === "GET") reply(runJson(run));
  if (rest[3] === "attempts" && rest.length === 5 && method === "GET") {
    const number = Number(rest[4]);
    const attempt = number === run.run_attempt
      ? run
      : (run.attempts ?? []).find((a) => a.run_attempt === number);
    if (!attempt) refuse(404, "Not Found");
    reply(runJson({ ...run, ...attempt }));
  }
  if (rest[3] === "attempts" && rest[5] === "jobs" && rest.length === 6 && method === "GET") {
    const jobs = ((state.attempt_jobs ?? {})[run.id] ?? {})[rest[4]];
    if (!jobs) refuse(404, "Not Found");
    const perPage = Number(params.get("per_page") ?? 30);
    const page = Number(params.get("page") ?? 1);
    reply({ total_count: jobs.length, jobs: jobs.slice((page - 1) * perPage, page * perPage) });
  }
  if (rest[3] === "jobs" && rest.length === 4 && method === "GET") {
    const jobs = (state.jobs ?? {})[run.id];
    if (!jobs) refuse(404, "Not Found");
    reply({ total_count: jobs.length, jobs });
  }
  if (rest[3] === "rerun-failed-jobs" && method === "POST") {
    if ((state.rerun_first ?? {})[run.id]) {
      delete state.rerun_first[run.id];
      nextAttempt(run, { status: "in_progress", conclusion: null });
      save();
    }
    if (run.status !== "completed") refuse(403, "This workflow is already running");
    // GitHub re-runs a run's failed jobs as its next attempt.
    nextAttempt(run, { status: "completed" }, (state.rerun ?? {})[run.id] ?? {});
    save();
    reply({});
  }
}
if (rest[0] === "check-runs" && rest[2] === "annotations" && method === "GET") {
  const annotations = (state.annotations ?? {})[rest[1]];
  if (!annotations) refuse(404, "Not Found");
  const perPage = Number(params.get("per_page") ?? 30);
  const page = Number(params.get("page") ?? 1);
  reply(annotations.slice((page - 1) * perPage, page * perPage));
}
if (rest[0] === "actions" && rest[1] === "workflows" && rest[3] === "runs" && method === "GET") {
  const later = state.runs_later;
  if (later) {
    if (later.after <= 0) {
      state.runs.push(...later.runs);
      delete state.runs_later;
    } else {
      later.after -= 1;
    }
    save();
  }
  const runs = state.runs
    .filter((run) => run.workflow_id === Number(rest[2]))
    .filter((run) => run.head_branch === params.get("branch"))
    .filter((run) => !params.has("status") || run.status === params.get("status"))
    .sort((a, b) => b.id - a.id)
    .map(runJson);
  reply({ total_count: runs.length, workflow_runs: runs });
}
if (rest[0] === "compare" && method === "GET") {
  const compared = (state.compare ?? {})[rest.slice(1).join("/")];
  if (!compared) refuse(404, "Not Found");
  const { status, commits } = Array.isArray(compared)
    ? { status: "ahead", commits: compared }
    : compared;
  reply({ status, commits: commits.map((message) => ({ commit: { message } })) });
}
if (rest[0] === "collaborators" && rest[2] === "permission" && method === "GET") {
  const permission = (state.permissions ?? {})[decodeURIComponent(rest[1])];
  if (!permission) refuse(404, "Not Found");
  reply({ permission, role_name: permission });
}
refuse(404, `Unexpected call: ${method} ${endpoint}`);
