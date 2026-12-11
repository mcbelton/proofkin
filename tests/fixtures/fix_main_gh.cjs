// Fake gh for Fix main first (#1879, tests/fix_main.rs): GitHub's REST API for one repository,
// acme/app, read from state.json next to this script, and written back as the boss changes it.
// `state.issues` are its issues; `state.runs` its workflow runs, the failed jobs of which a
// re-run gives the result `state.rerun[id]` says; `state.compare["A...B"]` the commits between
// two commits; `state.permissions[login]` what an account may do there (an account it doesn't
// name is unknown: 404). Every API call is logged to calls.jsonl, comments also to
// `state.comments`.
const fs = require("node:fs");
const path = require("node:path");

const args = process.argv.slice(2);
if (args[0] === "auth" && args[1] === "token") {
  console.log("fake-token");
  process.exit(0);
}
if (args[0] !== "api") throw new Error(`Unexpected arguments: ${args}`);
const statePath = path.join(__dirname, "state.json");
const state = JSON.parse(fs.readFileSync(statePath, "utf8"));
const at = args.indexOf("--method");
const method = at >= 0 ? args[at + 1] : "GET";
const endpoint = args.find((arg) => arg.startsWith("repos/")) ?? "";
const body = args.includes("--input") ? JSON.parse(fs.readFileSync(0, "utf8") || "null") : null;
fs.appendFileSync(path.join(__dirname, "calls.jsonl"),
  JSON.stringify({ method, endpoint, body }) + String.fromCharCode(10));

const save = () => fs.writeFileSync(statePath, JSON.stringify(state, null, 2));
const reply = (value) => {
  console.log(JSON.stringify(value));
  process.exit(0);
};
const refuse = (status, message) => {
  console.log(JSON.stringify({ message }));
  fs.writeSync(2, `gh: ${message} (HTTP ${status})`);
  process.exit(1);
};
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
const issueOf = (number) => state.issues.find((issue) => issue.number === Number(number));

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
  if (rest[2] === "comments" && method === "POST") {
    state.comments = [...(state.comments ?? []), { issue: issue.number, body: body.body }];
    save();
    reply({ id: state.comments.length });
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
  if (rest[3] === "rerun-failed-jobs" && method === "POST") {
    // GitHub re-runs a run's failed jobs as its next attempt.
    Object.assign(run, { run_attempt: run.run_attempt + 1, status: "completed" },
      (state.rerun ?? {})[run.id] ?? {});
    save();
    reply({});
  }
}
if (rest[0] === "actions" && rest[1] === "workflows" && rest[3] === "runs" && method === "GET") {
  const runs = state.runs
    .filter((run) => run.workflow_id === Number(rest[2]))
    .filter((run) => run.head_branch === params.get("branch"))
    .filter((run) => run.status === params.get("status"))
    .sort((a, b) => b.id - a.id)
    .map(runJson);
  reply({ total_count: runs.length, workflow_runs: runs });
}
if (rest[0] === "compare" && method === "GET") {
  const compared = (state.compare ?? {})[rest.slice(1).join("/")];
  if (!compared) refuse(404, "Not Found");
  reply({ commits: compared.map((message) => ({ commit: { message } })) });
}
if (rest[0] === "collaborators" && rest[2] === "permission" && method === "GET") {
  const permission = (state.permissions ?? {})[decodeURIComponent(rest[1])];
  if (!permission) refuse(404, "Not Found");
  reply({ permission, role_name: permission });
}
refuse(404, `Unexpected call: ${method} ${endpoint}`);
