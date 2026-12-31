// A fake gh for tests/new_repo.rs: GitHub's REST answers for making a repository, with
// each repository a bare Git repository under remotes/ next to this script (the test's
// Git configuration sends https://github.com/ there). Every call goes to calls.log.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const dir = __dirname;
const args = process.argv.slice(2);
fs.appendFileSync(path.join(dir, "calls.log"), `${args.join(" ")}\n`);
if (args[0] === "auth" && args[1] === "token") {
  console.log("fixture-token");
  process.exit(0);
}
if (args[0] !== "api" || args[1] !== "--method") throw new Error(`Unexpected arguments: ${args}`);
const method = args[2];
const endpoint = args[3];
const remote = (owner, name) => path.join(dir, "remotes", owner, `${name}.git`);

function fail(status, message) {
  console.log(JSON.stringify({ message }));
  console.error(`gh: ${message} (HTTP ${status})`);
  process.exit(1);
}

let match;
if (method === "GET" && (match = endpoint.match(/^repos\/([^/]+)\/([^/]+)$/))) {
  const [, owner, name] = match;
  if (!fs.existsSync(remote(owner, name))) fail(404, "Not Found");
  console.log(JSON.stringify({ full_name: `${owner}/${name}`, html_url: `https://github.com/${owner}/${name}` }));
} else if (method === "GET" && (match = endpoint.match(/^licenses\/([^/]+)$/))) {
  const key = match[1];
  if (!["mit", "apache-2.0"].includes(key)) fail(404, "Not Found");
  console.log(JSON.stringify({ key, body: `${key.toUpperCase()} License\n\nCopyright (c) [year] [fullname]\n` }));
} else if (method === "POST" && (match = endpoint.match(/^(?:user|orgs\/([^/]+))\/repos$/))) {
  const body = JSON.parse(fs.readFileSync(0, "utf8"));
  const owner = match[1] || "octo";
  const bare = remote(owner, body.name);
  if (fs.existsSync(bare)) fail(422, "Repository creation failed: name already exists on this account");
  fs.mkdirSync(path.dirname(bare), { recursive: true });
  execFileSync("git", ["init", "--bare", "-q", bare]);
  execFileSync("git", [`--git-dir=${bare}`, "symbolic-ref", "HEAD", "refs/heads/main"]);
  const made = path.join(dir, "made.json");
  const list = fs.existsSync(made) ? JSON.parse(fs.readFileSync(made, "utf8")) : [];
  list.push({ endpoint, ...body });
  fs.writeFileSync(made, JSON.stringify(list));
  console.log(JSON.stringify({
    full_name: `${owner}/${body.name}`,
    html_url: `https://github.com/${owner}/${body.name}`,
    private: body.private,
  }));
} else {
  throw new Error(`Unexpected call: ${args}`);
}
