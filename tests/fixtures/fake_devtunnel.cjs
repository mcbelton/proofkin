// A fake devtunnel CLI for the remote access tests in tests/ui.rs (#1090). It keeps its state in
// the folder FAKE_DEVTUNNEL_DIR, which the tests read:
//   calls.jsonl   each call's arguments, one JSON array a line
//   tunnels.json  the tunnels made and not deleted, with their ports' options
//   hosts.log     "ID PID" for each `devtunnel host` started
// and that steer it:
//   signed-out    `user show` says it isn't signed in
//   slow-user-show  `user show` takes as many ms as the file says before it answers
//   crash-ID      the host process of tunnel ID exits with code 3 (once: the file goes)
//   stop-all      every host process exits
"use strict";
const fs = require("node:fs");
const path = require("node:path");

const dir = process.env.FAKE_DEVTUNNEL_DIR;
if (!dir) {
  console.error("FAKE_DEVTUNNEL_DIR isn't set");
  process.exit(2);
}
fs.mkdirSync(dir, { recursive: true });
const file = (name) => path.join(dir, name);
const args = process.argv.slice(2);
fs.appendFileSync(file("calls.jsonl"), `${JSON.stringify(args)}\n`);

const load = () => {
  try {
    return JSON.parse(fs.readFileSync(file("tunnels.json"), "utf8"));
  } catch {
    return { next: 1, tunnels: {} };
  }
};
const save = (state) => fs.writeFileSync(file("tunnels.json"), JSON.stringify(state, null, 2));
// Synchronous writes: output to a pipe may be lost when the process exits right after.
const say = (fd, text) => fs.writeSync(fd, `${text}\n`);
const fail = (text) => {
  say(2, text);
  process.exit(1);
};
const known = (state, id) => state.tunnels[id] ?? fail(`Tunnel not found: ${id}`);
const hostOf = (id, port) => {
  const [name, region] = id.split(".");
  return `${name}-${port}.${region}.devtunnels.ms`;
};

const [verb, ...rest] = args;
const state = load();
if (verb === "user" && rest[0] === "show") {
  if (fs.existsSync(file("slow-user-show"))) {
    const ms = Number(fs.readFileSync(file("slow-user-show"), "utf8"));
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
  }
  if (fs.existsSync(file("signed-out"))) {
    say(1, "Not logged in.");
    process.exit(1);
  }
  console.log("Logged in as alice using GitHub.");
} else if (verb === "create") {
  const id = `fake-${state.next}.test`;
  state.next += 1;
  state.tunnels[id] = { create: rest, ports: [] };
  save(state);
  console.log(`Tunnel ID             : ${id}`);
  console.log("Description           :");
  console.log(`Access control        : {}`);
} else if (verb === "port" && rest[0] === "create") {
  const id = rest[1];
  const tunnel = known(state, id);
  const options = rest.slice(2);
  const port = Number(options[options.indexOf("-p") + 1]);
  tunnel.ports.push({ port, options });
  save(state);
  console.log(`Port number  : ${port}`);
  console.log("Protocol     : http");
} else if (verb === "show") {
  const id = rest[0];
  const tunnel = known(state, id);
  console.log(`Tunnel ID             : ${id}`);
  console.log(`Ports                 : ${tunnel.ports.length}`);
  for (const p of tunnel.ports) console.log(`  ${p.port}  http  https://${hostOf(id, p.port)}/`);
} else if (verb === "token") {
  const id = rest[0];
  known(state, id);
  console.log(`Token tunnel ID: ${id}`);
  console.log(`Token scopes: ${rest[rest.indexOf("--scopes") + 1]}`);
  console.log("Token expiration: 2099-01-01 00:00:00 UTC");
  console.log(`Token: fake-connect-token-${id}`);
} else if (verb === "delete") {
  const id = rest[0];
  known(state, id);
  if (!rest.includes("-f")) fail("delete asks to confirm without -f");
  delete state.tunnels[id];
  save(state);
  console.log(`Deleted: ${id}`);
} else if (verb === "host") {
  const id = rest[0];
  const tunnel = known(state, id);
  fs.appendFileSync(file("hosts.log"), `${id} ${process.pid}\n`);
  const parent = process.ppid;
  for (const p of tunnel.ports) console.log(`Hosting port: ${p.port}`);
  for (const p of tunnel.ports) console.log(`Connect via browser: https://${hostOf(id, p.port)}`);
  console.log(`Ready to accept connections for tunnel: ${id}`);
  const started = Date.now();
  const alive = (pid) => {
    try {
      process.kill(pid, 0);
      return true;
    } catch (err) {
      return err.code === "EPERM";
    }
  };
  setInterval(() => {
    const crash = file(`crash-${id}`);
    if (fs.existsSync(crash)) {
      fs.rmSync(crash, { force: true });
      say(2, "Error: the relay closed the connection");
      process.exit(3);
    }
    // Ended with its parent: the agent, or on Windows the cmd.exe that ran this script.
    if (fs.existsSync(file("stop-all")) || process.ppid !== parent || !alive(parent)
      || Date.now() - started > 10 * 60 * 1000) {
      process.exit(0);
    }
  }, 100);
} else {
  fail(`fake devtunnel: unknown command ${args.join(" ")}`);
}
