// The web UI performance check's fixture (#3185, part of #3186): a boss with about ten times
// the data of a busy live boss, realistic in size and shape. prepare() writes its files into the
// profile before the agent starts, beside what start.mjs writes there: 500 finished tasks, 2,000
// saved plan runs, 500 stand-in log entries (200 of them messages waiting in the queue), 1,000
// Inbox requests besides the seeded ones, and a Lead session of 2,000 messages.
// startPerfAgent() starts the UX check's test agent on them, with its usual content (seed.mjs:
// the running plan whose view opens, its stand-in peers and the rest), then adds 1,500 feed
// lines through the test hooks (src/ui/perf_hooks.rs). The data comes from a fixed seed
// and the whole-page tests use a fixed clock.
//
//   node e2e/perf/fixture.mjs --write DIR   write the files into profile folder DIR, and print
//                                           how many of each it wrote, as JSON; with
//                                           --scale N, at N times a busy live boss's volume
//                                           (10 unless given; 1 is today's)
//   node e2e/perf/fixture.mjs               start the agent on them, print its link and keep
//                                           it running (Ctrl+C stops it)
//
// The agent is the one start.mjs runs: build it with cargo build --locked --features test-peers.
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { startAgent } from "../agent/start.mjs";
import { testNow } from "./clock.cjs";
import { stateTiming, waited } from "./measure.mjs";

/** How many of each the fixture has. The agent keeps the newest 500 of the feed's lines
 * (FEED_LIMIT in src/ui.rs), as a busy boss does. */
export const COUNTS = Object.freeze({
  tasks: 500,
  inbox: 1000,
  standin: 500,
  standin_waiting: 200,
  runs: 2000,
  feed: 1500,
  lead_messages: 2000,
});

/** The first saved run's plan number. */
const FIRST_PLAN = 100;

/** The id of the Lead session the fixture writes. */
export const LEAD_SESSION = "5e5510a1d0c0ffee";

/** How far ahead of the fixture's time its Lead session was last changed: the boss lists the
 * latest changed session first and the page opens that one, so the session seed.mjs starts
 * (and its lead's answer) after the fixture is written stays behind it. */
const LEAD_AHEAD_MS = 24 * 3600 * 1000;

const PEERS = ["builder-one", "builder-two", "review-bot-3"];
const FOLDERS = { "builder-one": "app", "builder-two": "web", "review-bot-3": "app" };
const PEOPLE = [
  ["ana@example.com", "Ana Example"], ["bob@example.com", "Bob Example"], ["carol@example.com", "Carol Reviews"],
  ["dan@example.com", "Dan Builder"], ["erin@example.com", "Erin Product"], ["farid@example.com", "Farid Ops"],
  ["grace@example.com", "Grace Design"], ["hiro@example.com", "Hiro Support"], ["ines@example.com", "Ines Data"],
];
const PLACES = [
  ["19:design@thread.v2", "Design review"], ["19:platgeneral@thread.tacv2", "Platform, General"],
  ["19:payments@thread.v2", "Payments"], ["19:ana-alice@unq.gbl.spaces", "Ana Example"],
];
const AREAS = ["login form", "session store", "passkey sign-in", "account menu", "release notes", "billing page",
  "search index", "audit export", "rate limiter", "dashboard charts", "settings screen", "email digest"];
const VERBS = ["Fix", "Add", "Refactor", "Test", "Document", "Speed up", "Review", "Wire up", "Clean up", "Migrate"];
const FILES = ["src/auth/passkey.ts", "src/login/form.tsx", "src/auth/session.ts", "src/api/billing.ts",
  "src/search/index.ts", "docs/sign-in.md", "src/settings/screen.tsx", "src/email/digest.ts", "src/api/limits.ts"];
const TOOLS = ["run_plan", "file_issue", "move_step", "rerun_check", "close_issue"];
const WORDS = ("the a this that change test check build step plan review form page store passkey session sign in "
  + "user account menu release note fix error case path value field list item request answer folder branch "
  + "pull merge commit file line function module screen chart query index cache limit retry timeout").split(" ");

/** A pseudo-random source from `seed` (mulberry32): the same numbers on every run. */
function random(seed) {
  let a = seed >>> 0;
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const int = (lo, hi) => lo + Math.floor(next() * (hi - lo + 1));
  const pick = (list) => list[Math.floor(next() * list.length)];
  // A length as real text has them: mostly near `median`, now and then far longer.
  const length = (median, max) => Math.min(max, Math.max(8, Math.round(median * Math.exp((next() + next() + next() - 1.5) * 1.6))));
  const sentence = () => {
    const words = Array.from({ length: int(6, 16) }, () => pick(WORDS));
    words[0] = words[0][0].toUpperCase() + words[0].slice(1);
    return `${words.join(" ")}.`;
  };
  // Prose of about `chars` characters, in paragraphs, naming a file now and then.
  const prose = (chars) => {
    const parts = [];
    let size = 0;
    while (size < chars) {
      const paragraph = Array.from({ length: int(2, 5) }, sentence).join(" ");
      const line = next() < 0.3 ? `${paragraph} See \`${pick(FILES)}\`.` : paragraph;
      parts.push(line);
      size += line.length + 2;
    }
    return parts.join("\n\n").slice(0, chars);
  };
  return { next, int, pick, length, sentence, prose };
}

/** `n` as 8 lowercase hexadecimal digits, a different one for each `n` below 2^32. */
const hex8 = (n) => (Math.imul(n + 1, 2654435761) >>> 0).toString(16).padStart(8, "0");

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(value));
}

/** A run id as the boss makes one for a run started at `ms` (src/runs.rs, new_run_id). */
function runId(ms, n) {
  const iso = new Date(ms).toISOString();
  const stamp = `${iso.slice(0, 10).replaceAll("-", "")}-${iso.slice(11, 19).replaceAll(":", "")}`;
  return `${stamp}-${String(ms % 1000).padStart(3, "0")}${(n & 0xff).toString(16).padStart(2, "0")}`;
}

/** A plan's steps: 2 to 6, each on a stand-in peer's folder, some after an earlier one. */
function planSteps(r, plan) {
  const steps = [];
  for (let i = 0, n = r.int(2, 6); i < n; i++) {
    const area = r.pick(AREAS);
    const peer = r.pick(PEERS);
    steps.push({
      id: `${r.pick(VERBS).toLowerCase().replaceAll(" ", "-")}-${area.replaceAll(" ", "-")}-${plan}-${i}`,
      after: i > 0 && r.next() < 0.6 ? [steps[r.int(0, i - 1)].id] : [],
      peer,
      share: FOLDERS[peer],
      prompt: `${r.pick(VERBS)} the ${area}: ${r.prose(r.length(160, 1200))}`,
    });
  }
  return steps;
}

/** A plan's text, as the owner wrote it. */
function planText(steps) {
  return steps.map((s) => {
    const after = s.after.length ? ` after=${s.after.join(",")}` : "";
    return `${s.id}${after} @${s.peer}:${s.share} ${s.prompt.split("\n")[0]}`;
  }).join("\n");
}

/** tasks.json: 500 finished tasks, most of them plan steps, the others run on their own. */
function tasks(r, nowMs, counts) {
  const list = [];
  // After the saved runs' plans (runs()), as the boss numbers plans and tasks alike.
  let id = FIRST_PLAN + counts.runs + 1;
  const status = () => r.pick(["done", "done", "done", "done", "done", "failed", "cancelled", "skipped"]);
  const output = (s) => {
    if (s === "failed") return `check test failed: ${r.prose(r.length(400, 6000))}`;
    if (s === "cancelled") return "cancelled by you";
    if (s === "skipped") return "skipped: an earlier step failed";
    return r.prose(r.length(1500, 30000));
  };
  while (list.length < counts.tasks) {
    const started = nowMs - (counts.tasks - list.length) * 9 * 60000 - r.int(0, 300000);
    if (r.next() < 0.7) {
      const plan = id++;
      for (const step of planSteps(r, plan)) {
        if (list.length >= counts.tasks) break;
        const s = status();
        list.push({
          id: id++, provider: "copilot", model: "gpt-5", prompt: step.prompt, target: step.peer, status: s,
          output: output(s), started_ms: started, finished_ms: started + r.int(60000, 3600000), plan, step: step.id,
          ...(step.after.length ? { after: step.after } : {}),
          usage: { input_tokens: r.int(20000, 900000), output_tokens: r.int(500, 40000), premium_requests: r.int(1, 12) },
        });
      }
    } else {
      const s = status();
      list.push({
        id: id++, provider: r.pick(["copilot", "claude", "codex"]), prompt: `${r.pick(VERBS)} the ${r.pick(AREAS)}: ${r.sentence()}`,
        target: r.pick(PEERS), status: s, output: output(s), started_ms: started, finished_ms: started + r.int(20000, 1800000),
      });
    }
  }
  return { tasks: list, next_id: id };
}

/** 2,000 saved plan runs over the last 60 days, each with its plan text, claims and steps as
 * they ended: most done, some failed (and the steps after them skipped), a few cancelled. Each
 * has its own plan number, from FIRST_PLAN on. None has the signed evidence that proves a claim,
 * so none shows as passed. */
function runs(r, nowMs, counts) {
  const out = [];
  for (let n = 0; n < counts.runs; n++) {
    const started = nowMs - (counts.runs - n) * 43 * 60000 - r.int(0, 60000);
    const plan = FIRST_PLAN + n;
    const steps = planSteps(r, plan);
    const claims = [{ id: "C-1", text: `The ${r.pick(AREAS)} works as the plan says` }];
    if (r.next() < 0.5) claims.push({ id: "C-2", text: "Its tests pass" });
    let failed = false;
    const records = steps.map((s, i) => {
      let state;
      if (failed) state = { status: "skipped", reason: "an earlier step failed" };
      else if (r.next() < 0.12) {
        state = { status: "failed", peer: s.peer, error: `check test failed: ${r.prose(r.length(300, 4000))}` };
        failed = true;
      } else if (r.next() < 0.02) state = { status: "cancelled", by: "you" };
      else state = { status: "done", peer: s.peer, output: r.prose(r.length(1200, 20000)), verified: false };
      return {
        step: {
          id: s.id, after: s.after, target: { kind: "peer", name: s.peer }, share: s.share, provider: "copilot",
          prompt: s.prompt, checks: r.next() < 0.5 ? ["test"] : [], claims: i === 0 ? claims.map((c) => c.id) : [],
        },
        state,
      };
    });
    const id = runId(started, n);
    const startedUnix = Math.floor(started / 1000);
    out.push([id, {
      id, boss: "boss", boss_id: "0".repeat(64), started_unix: startedUnix, finished_unix: startedUnix + r.int(300, 7200),
      plan_text: planText(steps), claims, steps: records, plan,
      ...(r.next() < 0.1 ? { via: r.pick(["Inbox", "Chat", "Develop"]) } : {}),
    }]);
  }
  return out;
}

/** The stand-in's log: 500 questions over the last 6 days, 200 of them messages it took that
 * wait in the queue; the others answered, skipped, clarified, or taken and marked done. */
function standinLog(r, now, counts) {
  const waiting = new Set();
  while (waiting.size < counts.standin_waiting) waiting.add(r.int(0, counts.standin - 1));
  const entries = [];
  for (let i = 0; i < counts.standin; i++) {
    const [id, name] = r.pick(PEOPLE);
    const [where, chatName] = r.pick(PLACES);
    const at = now - (counts.standin - i) * 1000 - r.int(0, 600);
    const question = `${r.pick(["Can", "Does", "When will", "Who owns", "Why does"])} the ${r.pick(AREAS)} ${r.prose(r.length(90, 1500))}?`;
    const entry = { id: hex8(i), at, asker: { id, name }, where, chat_name: chatName, question_id: `msg-${i}`, question };
    const posted = (after) => ({ result: "posted", at: at + after, id: `reply-${i}` });
    const kind = waiting.has(i) ? "waiting" : r.pick(["answer", "answer", "skip", "taken", "clarify"]);
    if (kind === "waiting" || kind === "taken") {
      Object.assign(entry, {
        decision: "take-message", rule: 7, reason: "no topic it answers from covers it",
        reply: "Alice is away: I took a message, and she'll get back to you.", posting: posted(10),
        ...(kind === "taken" ? { done: at + r.int(600, 86400) } : {}),
      });
    } else if (kind === "answer") {
      Object.assign(entry, {
        decision: "answer", rule: 8, reason: "the topic's knowledge covers it", topic: "onboarding",
        reply: r.prose(r.length(400, 3000)), sources: [{ title: "Onboarding", section: "First weeks" }],
        model: "copilot/gpt-5", posting: posted(20),
      });
    } else if (kind === "clarify") {
      Object.assign(entry, {
        decision: "clarify", rule: 8, reason: "the question could mean two things",
        reply: "Which release do you mean, 2.4 or 2.5?", posting: posted(15),
      });
    } else {
      Object.assign(entry, { decision: "skip", rule: r.int(1, 4), reason: "it doesn't ask the owner anything" });
    }
    entries.push(entry);
  }
  return entries;
}

/** 1,000 Inbox requests over the last 10 days, each triaged already (so triage leaves them as
 * they are) and none naming a handler's kind (so no handler acts on them): waiting, read or
 * ignored, some gathered from several items about one thing. */
function inboxRequests(r, now, counts) {
  const requests = [];
  for (let i = 0; i < counts.inbox; i++) {
    const at = now - (counts.inbox - i) * 800 - r.int(0, 400);
    const items = [];
    for (let k = 0, n = r.next() < 0.15 ? r.int(2, 4) : 1; k < n; k++) {
      const source = r.pick(["mail", "mail", "teams", "github"]);
      const [id, name] = r.pick(PEOPLE);
      const pull = r.int(10, 4000);
      const item = {
        source, id: `${source[0]}${i}-${k}`, at: at + k * 300, seen: at + k * 300 + 30, sender: { id, name },
        where: source === "mail" ? "Inbox" : source === "github" ? "github.com/acme/app" : r.pick(PLACES)[0],
        subject: source === "teams" ? "" : `${r.pick(VERBS)} the ${r.pick(AREAS)}`,
        text: r.prose(r.length(500, 8000)),
      };
      if (source === "github") item.link = `https://github.com/acme/app/pull/${pull}`;
      if (source === "teams" && r.next() < 0.5) item.ask = "mention";
      items.push(item);
    }
    const verdict = r.pick(["act", "act", "fyi", "fyi", "none"]);
    const state = verdict === "none" ? "ignored" : verdict === "fyi" ? "triaged" : r.pick(["waiting", "waiting", "triaged"]);
    requests.push({
      id: hex8(100000 + i), state, revision: 1, items,
      triage: {
        verdict, confidence: r.int(40, 99), summary: `${r.pick(VERBS)} the ${r.pick(AREAS)}`, why: r.sentence(),
        at: at + 60, model: "copilot", revision: 1,
      },
    });
  }
  return requests;
}

/** A Lead session of 2,000 messages, the owner and the lead in turn: the lead's answers are
 * sometimes long, and some call its tools. The live session keeps 200 (MAX_MESSAGES in
 * src/develop.rs); this one is ten times that, as an older or imported one can be. It is the
 * latest changed session (LEAD_AHEAD_MS), so the Lead tab opens it first. */
function leadSession(r, nowMs, counts) {
  const messages = [];
  const start = nowMs - counts.lead_messages * 90000;
  for (let i = 0; i < counts.lead_messages; i++) {
    const at_ms = start + i * 90000;
    if (i % 2 === 0) {
      messages.push({ role: "owner", text: `${r.pick(VERBS)} the ${r.pick(AREAS)}: ${r.prose(r.length(150, 2000))}`, at_ms });
      continue;
    }
    const tools = r.next() < 0.3 ? Array.from({ length: r.int(1, 6) }, () => ({
      name: r.pick(TOOLS), arguments: { path: r.pick(FILES) }, result: r.prose(r.length(300, 4000)), error: r.next() < 0.05,
    })) : [];
    messages.push({ role: "lead", text: r.prose(r.length(900, 12000)), at_ms, model: "gpt-5", ...(tools.length ? { tools } : {}) });
  }
  return {
    id: LEAD_SESSION, title: "Ship passkey sign-in and the 2.4 release", folder: "app", provider: "copilot",
    created_ms: start, updated_ms: nowMs + LEAD_AHEAD_MS, mode: "ask_first", messages, named_by: "owner",
  };
}

/** A busy boss keeps 56 finished tasks today, capped at the agent's 500 (#3505).
 * The other collections at today's volume are a tenth of COUNTS. */
export function scaledCounts(scale = 10) {
  if (!(scale > 0)) throw new Error(`the scale must be a number above 0, not ${scale}`);
  const counts = Object.fromEntries(Object.entries(COUNTS).map(([kind, n]) => [kind, Math.max(1, Math.round((n * scale) / 10))]));
  counts.tasks = Math.min(COUNTS.tasks, Math.max(1, Math.round(56 * scale)));
  return counts;
}

/** Writes the fixture's files into profile folder `profileDir`, their times counted back from
 * `nowMs`. The Inbox's requests go after any it has already. `scale` picks the volume
 * (scaledCounts: 10, the default, is COUNTS). Returns how many of each it wrote. */
export function prepare(profileDir, nowMs = testNow(), { scale = 10 } = {}) {
  const counts = scaledCounts(scale);
  const r = random(3185);
  const now = Math.floor(nowMs / 1000);
  writeJson(path.join(profileDir, "tasks.json"), tasks(r, nowMs, counts));
  for (const [id, record] of runs(r, nowMs, counts)) {
    writeJson(path.join(profileDir, "runs", id, "run.json"), record);
  }
  fs.mkdirSync(path.join(profileDir, "standin"), { recursive: true });
  const log = standinLog(r, now, counts).map((e) => `${JSON.stringify(e)}\n`).join("");
  fs.writeFileSync(path.join(profileDir, "standin", "log.jsonl"), log);
  const requestsFile = path.join(profileDir, "inbox", "requests.json");
  const kept = fs.existsSync(requestsFile) ? JSON.parse(fs.readFileSync(requestsFile, "utf8")).requests ?? [] : [];
  writeJson(requestsFile, { requests: [...kept, ...inboxRequests(r, now, counts)] });
  writeJson(path.join(profileDir, "develop", `${LEAD_SESSION}.json`), leadSession(r, nowMs, counts));
  return counts;
}

/** The feed's lines, as a busy boss's are: plans starting and stopping, steps done and failed,
 * peers coming and going. */
export function feedLines(count = COUNTS.feed) {
  const r = random(18);
  return Array.from({ length: count }, (_, i) => {
    const plan = 4000 + Math.floor(i / 6);
    const peer = r.pick(PEERS);
    const step = `${r.pick(VERBS).toLowerCase().replaceAll(" ", "-")}-${r.pick(AREAS).replaceAll(" ", "-")}`;
    return r.pick([
      { level: "info", text: `plan ${plan} started: ${r.int(2, 6)} steps` },
      { level: "info", text: `plan ${plan}: ${step} done on ${peer}` },
      { level: "warn", text: `plan ${plan}: ${step} failed on ${peer}: check test failed` },
      { level: "info", text: `${peer} connected` },
      { level: "warn", text: `${peer} disconnected` },
      { level: "error", text: `plan ${plan} stopped: ${r.sentence()}` },
    ]);
  });
}

/** Calls the agent's API, `method` `route` with `body`, as the page does, and returns its JSON
 * answer; throws with the server's error otherwise. */
export async function call(agent, method, route, body, signal) {
  const res = await fetch(`${agent.origin}${route}`, {
    method, signal,
    headers: { Authorization: `Bearer ${agent.token}`, ...(body ? { "Content-Type": "application/json" } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    // Not JSON: the error below says what came back.
  }
  if (!res.ok) throw new Error(`${method} ${route}: ${res.status} ${json?.error ?? text}`);
  return json;
}

/** Probe outside the browser's cold load. Check both ends of each read: a refresh
 * may finish during the probe, or the read may discover a change on disk. */
export async function settleBoss(agent, timeoutMs = 15000) {
  const start = performance.now();
  const signal = AbortSignal.timeout(timeoutMs);
  let refresh_in_flight;
  try {
    for (;;) {
      const state = await call(agent, "GET", "/api/state", undefined, signal);
      const wait = state?.state_refresh_wait_ms;
      if (!Number.isFinite(wait) || wait < 0 || typeof state.state_refresh_in_flight !== "boolean"
          || typeof state.state_refreshing !== "boolean") {
        throw new Error("GET /api/state did not report valid refresh timing and activity");
      }
      refresh_in_flight ??= state.state_refresh_in_flight;
      if (!state.state_refreshing && !state.state_refresh_in_flight && wait === 0) {
        return { refresh_in_flight, settle_ms: Math.round(performance.now() - start) };
      }
      await sleep(25, undefined, { signal });
    }
  } catch (err) {
    if (!signal.aborted) throw err;
    throw new Error(`GET /api/state: the boss did not settle within ${timeoutMs} ms before cold load`, { cause: err });
  }
}

/** The JSON events of `agent`'s live stream, as they arrive. */
async function* liveEvents(agent, signal) {
  const res = await fetch(`${agent.origin}/api/events`, { signal, headers: { Authorization: `Bearer ${agent.token}` } });
  if (!res.ok) throw new Error(`GET /api/events: ${res.status}`);
  const decoder = new TextDecoder();
  let text = "";
  for await (const chunk of res.body) {
    text += decoder.decode(chunk, { stream: true });
    const lines = text.split("\n");
    text = lines.pop();
    for (const line of lines) if (line.startsWith("data:")) yield JSON.parse(line.slice(5));
  }
}

/**
 * Adds a feed line and reads `GET /api/state` as soon as its event arrives, while the refresh
 * it starts still runs (about 50 ms at 10x). It doesn't wait for the POST's reply, which comes
 * only once the state has caught up (live::after_action), nor for a page, which loads too
 * slowly to see the refresh. A read that came too late is tried again with another line, up to
 * `attempts` times. Returns every read, for the report to judge.
 */
export async function readAfterChange(agent, { attempts = 5, timeoutMs = 15000 } = {}) {
  const done = new AbortController();
  const signal = AbortSignal.any([done.signal, AbortSignal.timeout(timeoutMs)]);
  const events = liveEvents(agent, signal);
  const heard = async (matches) => {
    for (;;) {
      const { value, done: ended } = await events.next();
      if (ended) throw new Error("GET /api/events ended before the change came");
      if (matches(value)) return;
    }
  };
  const answers = [];
  try {
    await heard((event) => event.type === "opened");
    while (answers.length < attempts && !waited(answers.at(-1))) {
      const text = `Performance fixture: change ${answers.length + 1}`;
      const read = async () => {
        await heard((event) => event.type === "feed" && event.item?.text === text);
        const start = performance.now();
        const answer = await call(agent, "GET", "/api/state", undefined, signal);
        return stateTiming(performance.now() - start, answer);
      };
      const [timing] = await Promise.all([
        read(), call(agent, "POST", "/api/test/feed", { items: [{ level: "info", text }] }, signal),
      ]);
      answers.push(timing);
    }
    return { state: { endpoint: "GET /api/state", state_answers: answers } };
  } finally {
    done.abort();
  }
}

/**
 * Starts the UX check's test agent (start.mjs) on the fixture: its files written before it
 * starts, its usual content seeded, then the feed's lines added. Throws unless the fixture's
 * Lead session, all its messages, is the one the Lead tab opens first. Returns the agent as
 * startAgent does, with `fixture`, how many of each it has, and `lead`, the Lead session's id.
 */
export async function startPerfAgent({ quiet = true, scale = 10 } = {}) {
  let fixture = null;
  const nowMs = testNow();
  const agent = await startAgent({
    quiet, nowMs, prepare: (profileDir) => { fixture = prepare(profileDir, nowMs, { scale }); },
  });
  try {
    const { added } = await call(agent, "POST", "/api/test/feed", { items: feedLines(fixture.feed) });
    if (added !== fixture.feed) throw new Error(`the feed took ${added} lines, not ${fixture.feed}`);
    const { sessions } = await call(agent, "GET", "/api/develop/sessions");
    if (sessions[0]?.id !== LEAD_SESSION) {
      throw new Error(`the page would open Lead session ${sessions[0]?.id ?? "(none)"}, not the fixture's ${LEAD_SESSION}`);
    }
    const lead = await call(agent, "GET", `/api/develop/sessions/${LEAD_SESSION}`);
    if (lead.messages?.length !== fixture.lead_messages) {
      throw new Error(`the fixture's Lead session has ${lead.messages?.length ?? 0} messages, not ${fixture.lead_messages}`);
    }
  } catch (err) {
    await agent.stop();
    throw err;
  }
  return Object.assign(agent, { fixture, nowMs, lead: LEAD_SESSION });
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const at = process.argv.indexOf("--write");
  if (at > 0) {
    const dir = process.argv[at + 1];
    if (!dir) throw new Error("--write needs the profile folder to write into");
    const scaleAt = process.argv.indexOf("--scale");
    const scale = scaleAt > 0 ? Number(process.argv[scaleAt + 1]) : 10;
    console.log(JSON.stringify(prepare(path.resolve(dir), testNow(), { scale })));
  } else {
    const agent = await startPerfAgent({ quiet: false });
    try {
      console.log(`The performance fixture's agent runs: ${agent.link}\nPress Ctrl+C to stop it.`);
      await new Promise((resolve) => process.once("SIGINT", resolve));
    } finally {
      await agent.stop();
    }
  }
}
