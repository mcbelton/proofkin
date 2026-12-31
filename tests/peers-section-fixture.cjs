// Settings › Peers and allowlist of a boss with 11 peers (#4448), as src/ui.rs's /api/state
// answers it, for tests/peers_section_size.test.cjs and tests/peers_rows.test.cjs. The names
// and folders are made up.
// - 11 peers on 3 machines, 5 of them on the boss's own; 9 are connected.
// - 3 are digital workers, one is another person's peer, one has grants of its own (more tasks
//   an hour, edit access and a folder) and one is paused.
// - #any and three squads of its own name the peers again, most with their usual check times,
//   some of them in 3 folders.
"use strict";

const MACHINES = { desk: "d1".repeat(16), office: "0f".repeat(16), laptop: "1a".repeat(16) };

const TIMES = {
  one: "in app: clippy 48 s, fmt 1.2 s, test 12 min",
  two: "in app: clippy 48 s, fmt 1.2 s, test 12 min; in docs: links 14 s, spelling 3.4 s",
  three: "in app: clippy 52 s, fmt 1.3 s, test 14 min (last run timed out); in docs: links 16 s, "
    + "spelling 3.1 s; in site: build 2 min 5 s, lint 8.4 s, test 4 min 20 s, ux 11 min",
};

const PEERS = [
  { name: "alice-devbox", machine: "desk", times: "three" },
  { name: "alice-devbox-ai", machine: "desk", times: "two" },
  { name: "boss-eval", machine: "desk", worker: true, times: "one" },
  { name: "m365-reader", machine: "desk", worker: true },
  { name: "ux-m365", machine: "desk", worker: true, times: "two" },
  { name: "alice-devbox-office", machine: "office", times: "three" },
  { name: "alice-devbox-office2", machine: "office", times: "three", granted: true },
  { name: "build-office", machine: "office", times: "one", paused: true },
  { name: "alice-laptop", machine: "laptop", times: "one" },
  { name: "alice-laptop-wsl", machine: "laptop", offline: true, times: "two" },
  { name: "bob-laptop", machine: "laptop", offline: true, other: true },
].map((p, i) => ({ ...p, id: (i + 1).toString(16).padStart(2, "0").repeat(32) }));

const SQUADS = {
  builders: ["alice-devbox", "alice-devbox-ai", "alice-devbox-office", "alice-devbox-office2", "build-office", "alice-laptop"],
  checkers: ["alice-devbox-office", "alice-devbox-office2", "boss-eval", "ux-m365"],
  office: ["alice-devbox-office", "alice-devbox-office2", "build-office", "m365-reader"],
};

/// A grant as src/overrides.rs's Origin::against_default says it.
const origin = (value, fallback, words) => {
  const set = JSON.stringify(value) !== JSON.stringify(fallback);
  return {
    value, fallback, modified: set, source: set ? "set" : "default",
    ...(set ? { level: "peer" } : {}), shown: set ? "Set for this peer" : `Default: ${words}`,
  };
};

function trusted(p) {
  const hourly = p.other ? 5 : 20;
  const grants = {
    tasks_per_hour: p.granted ? 60 : hourly,
    access: p.granted ? "workspace-write" : "read-only",
    shares: p.granted ? ["data", "app"] : ["data"],
    can_upgrade: false,
    can_control: false,
  };
  return {
    id: p.id, short: p.id.slice(0, 10), name: p.name, shown_as: null, ...grants,
    can_delegate: Boolean(p.granted),
    usage: {
      today: p.granted ? "3 tasks · 412,345 tokens in (310,000 cached), 6,780 tokens out · 14 minutes" : "no tasks",
      month: p.granted ? "41 tasks · 5,812,345 tokens in (4,310,000 cached), 96,780 tokens out · 3 hours" : "no tasks",
      week: "no tasks", caps: {}, caps_text: "none",
    },
    m365: null, own: false, github: null, proven: null, github_flagged: false, owners_own: false,
    own_peer: !p.other, hold: null, paused: Boolean(p.paused), control_scope: { availability: true, limits: true },
    connected: !p.offline, away_since_ms: null, machine_id: MACHINES[p.machine],
    last_connected_ms: Date.UTC(2026, 8, 1, 9), other_person: Boolean(p.other),
    origins: {
      tasks_per_hour: origin(grants.tasks_per_hour, hourly, String(hourly)),
      access: origin(grants.access, "read-only", "read-only"),
      shares: origin(grants.shares, ["data"], "data"),
      can_upgrade: origin(false, false, "off"),
      can_control: origin(false, false, "off"),
    },
    machine_readings: false, follow_ups: true, usual_absences: [],
  };
}

const connected = (p) => ({
  id: p.id, short: p.id.slice(0, 10), name: p.name, shown_as: null, display_name: null, version: "0.60.0",
  capabilities: ["copilot"], owner: p.worker ? "boss" : null, role: null, agent: null,
  shares: [{ name: "data" }, { name: "app" }], reviews: [], toolchain_warnings: [], github_warnings: [],
  load: { running: 0, queued: 0, slots: 4 }, paused: false, can_control: false, can_upgrade: false,
  machine: { id: MACHINES[p.machine] }, mine: 0, queue: [], models: {}, offers: {}, model_warnings: [],
});

const member = (name) => {
  const p = PEERS.find((peer) => peer.name === name);
  return {
    name, online: !p.offline, ...(p.paused ? { paused: true } : {}), ...(p.times ? { checks: TIMES[p.times] } : {}),
  };
};

const state = {
  me: {
    name: "boss", short: "abc123", id: "ab".repeat(32), ticket: "ticket0123456789abcdefghij", profile: "boss",
    network: "internet", relay: "relay.example", service: true, paused: false, standby: false, machine: MACHINES.desk,
    providers: ["copilot"], accounts: [{ provider: "copilot", account: "ada" }], models: {},
    access: "workspace-write", workspace: "C:/work", serving: true, can_invite: true,
    ui_hosts: [], ui_hosts_link_only: [], shares: [],
  },
  peers: PEERS.filter((p) => !p.offline).map(connected),
  trusted: PEERS.map(trusted),
  squads: [
    { name: "any", built_in: true, members: PEERS.map((p) => p.name).sort().map(member) },
    ...Object.entries(SQUADS).map(([name, members]) => ({ name, members: members.map(member) })),
  ],
  feed: [], tasks: [], ignored: [], projects: [], peer_names: {}, approvals: [], builtin_checks: [], seq: 1,
};

module.exports = { MACHINES, PEERS, state };
