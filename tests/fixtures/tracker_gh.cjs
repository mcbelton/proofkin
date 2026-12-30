const fs = require("node:fs");
const path = require("node:path");
const args = process.argv.slice(2);
// Files beside this script that log and steer it:
//   calls.log  each call's arguments, a line each
//   slow-gh    every call takes as many ms as the file says before it answers
//   hosts.json what `gh auth status --json hosts` answers (no account without it)
//   auth-status.json  the same, after the ms slow-auth-status says, as a slow CLI would take
//   block-auth-status  signal auth-status-blocked and wait for block-auth-status to be removed
//   repos.json what `gh api repos/OWNER/REPO` answers by OWNER/REPO (404 for any other)
const file = (name) => path.join(__dirname, name);
fs.appendFileSync(file("calls.log"), `${args.join(" ")}\n`);
if (fs.existsSync(file("slow-gh"))) {
  const ms = Number(fs.readFileSync(file("slow-gh"), "utf8"));
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}
if (args[0] === "auth" && args[1] === "status") {
  if (fs.existsSync(file("auth-status.json"))) {
    if (fs.existsSync(file("block-auth-status"))) {
      fs.writeFileSync(file("auth-status-blocked"), "");
      const until = Date.now() + 30000;
      const gate = new Int32Array(new SharedArrayBuffer(4));
      while (fs.existsSync(file("block-auth-status"))) {
        if (Date.now() >= until) throw new Error("Timed out waiting to release gh auth status");
        Atomics.wait(gate, 0, 0, 20);
      }
    }
    if (fs.existsSync(file("slow-auth-status"))) {
      const ms = Number(fs.readFileSync(file("slow-auth-status"), "utf8"));
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
    }
    console.log(fs.readFileSync(file("auth-status.json"), "utf8"));
  } else {
    console.log(fs.existsSync(file("hosts.json")) ? fs.readFileSync(file("hosts.json"), "utf8") : '{"hosts":{}}');
  }
  process.exit(0);
}
if (args[0] === "auth" && args[1] === "token") {
  console.log("fixture-account");
  process.exit(0);
}
if (args[0] === "api" && args.includes("repos/acme/app/contents/dates.md?ref=main")) {
  const file = Buffer.from("Linked release calendar");
  console.log(JSON.stringify({ type: "file", size: file.length, encoding: "base64", content: file.toString("base64") }));
  process.exit(0);
}
if (args[0] === "api" && fs.existsSync(file("repos.json"))) {
  const asked = args.map((arg) => arg.match("^repos/([^/]+/[^/]+)$")).find(Boolean);
  if (asked) {
    if (args[args.indexOf("--method") + 1] !== "GET") throw new Error(`Unexpected write: ${args}`);
    const answer = JSON.parse(fs.readFileSync(file("repos.json"), "utf8"))[asked[1]];
    console.log(JSON.stringify(answer || { message: "Not Found" }));
    if (!answer) console.error("gh: Not Found (HTTP 404)");
    process.exit(answer ? 0 : 1);
  }
}
if (args[0] !== "api" || args[1] !== "graphql") throw new Error(`Unexpected arguments: ${args}`);
const { query, variables } = JSON.parse(fs.readFileSync(0, "utf8"));
const name = query.split(" ")[1].split("(")[0];
const repo = `${variables.owner}/${variables.name}`;
const url = `https://github.com/${repo}`;
let data;
switch (name) {
  case "Repo":
    data = {
      viewer: { id: "U1", login: "alice" },
      repository: { id: repo, url, visibility: variables.name === "tasks" ? "PRIVATE" : "PUBLIC" },
    };
    break;
  case "Board":
    data = { repositoryOwner: { projectV2: {
      id: `P${variables.number}`, title: `Board ${variables.number}`,
      url: `https://github.com/users/alice/projects/${variables.number}`,
      fields: { nodes: [{ id: "A1", name: "Agent", dataType: "TEXT" }] },
    } } };
    break;
  case "OpenIssues": {
    const links = fs.existsSync(file("blocked.json")) ? JSON.parse(fs.readFileSync(file("blocked.json"), "utf8")) : {};
    const issue = (id) => {
      const [slug, n] = id.split("#");
      return {
        id, number: Number(n), title: `${slug} issue ${n}`, state: "OPEN",
        repository: { nameWithOwner: slug }, url: `https://github.com/${slug}/issues/${n}`,
      };
    };
    const nodes = (repo === "acme/backlog" ? [7, 8] : []).map((n) => {
      const item = issue(`${repo}#${n}`);
      item.blockedBy = { nodes: (links[item.id] || []).map(issue) };
      return item;
    });
    data = { repository: { issues: { nodes, pageInfo: { hasNextPage: false } } } };
    break;
  }
  case "SetBlockedBy": {
    const links = fs.existsSync(file("blocked.json")) ? JSON.parse(fs.readFileSync(file("blocked.json"), "utf8")) : {};
    const { issueId, blockingIssueId } = variables.m0;
    const blockers = new Set(links[issueId]);
    if (query.includes("addBlockedBy(input: $m0)")) blockers.add(blockingIssueId);
    else if (query.includes("removeBlockedBy(input: $m0)")) blockers.delete(blockingIssueId);
    else throw new Error(`Unexpected mutation: ${query}`);
    links[issueId] = [...blockers];
    fs.writeFileSync(file("blocked.json"), JSON.stringify(links));
    data = { m0: { clientMutationId: null } };
    break;
  }
  case "Issues":
  case "Waiting": {
    const issues = {};
    for (const match of query.matchAll(new RegExp("issue[(]number: ([0-9]+)[)]", "g"))) {
      const number = Number(match[1]);
      issues[`n${number}`] = {
        id: `${repo}#${number}`, title: `${repo} issue ${number}`, url: `${url}/issues/${number}`,
        number, state: "OPEN", body: "<!-- proofkin:run=r1 -->", subIssuesSummary: { total: 1, completed: 1 },
        subIssues: { nodes: [{ number: number + 1, title: "The finished step", url: `${url}/issues/${number + 1}`, state: "CLOSED" }] },
      };
    }
    data = { repository: issues };
    break;
  }
  case "Settle":
    data = Object.fromEntries(Object.keys(variables).map((alias) => [alias, {}]));
    break;
  default:
    throw new Error(`Unexpected query: ${query}`);
}
console.log(JSON.stringify({ data }));
