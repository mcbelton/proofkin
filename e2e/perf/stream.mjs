// The web UI performance check's live stream (#3185, part of #3186): what a busy boss sends the
// open page for a minute, at a steady rate, through the fixture agent's test hooks
// (src/ui/perf_hooks.rs), so it reaches the page by the boss's own paths and events:
//
// - task progress: each second, every stand-in peer reports a new line on each task it runs
//   for the boss (the seeded plans' steps that are running);
// - stand-in items: every 5 seconds, a message the stand-in took, which waits in its queue;
// - Inbox items: every 5 seconds, an item that arrives as a new request.
//
// Idle mode sends nothing for as long, for the page's cost when nothing changes.
//
//   node e2e/perf/stream.mjs [--seconds 60] [--idle]   start the fixture's agent
//                                                      (fixture.mjs), stream, print what it
//                                                      sent, and stop it
import path from "node:path";
import { fileURLToPath } from "node:url";
import { call, startPerfAgent } from "./fixture.mjs";

/** The stream's rates, as milliseconds between sends of each kind. */
export const EVERY = Object.freeze({ progress: 1000, standin: 5000, inbox: 5000 });

const PEOPLE = [
  ["ana@example.com", "Ana Example"], ["bob@example.com", "Bob Example"], ["carol@example.com", "Carol Reviews"],
  ["erin@example.com", "Erin Product"], ["farid@example.com", "Farid Ops"],
];
const FILES = ["src/login/form.tsx", "src/auth/passkey.ts", "src/auth/session.ts", "docs/sign-in.md", "src/settings/screen.tsx"];
const ASKS = [
  "Can the login page ship this week?",
  "Who owns the passkey fallback now?",
  "Is the 2.4 release still on for Friday?",
  "Does the session store keep tokens across restarts?",
  "When will the billing page move to the new API?",
];

/** The `n`th progress line: what a model's step does as it works through its files. */
export function progressText(n) {
  return `Editing ${FILES[n % FILES.length]} (${(n % 7) + 1} of 7)`;
}

/** The `n`th message the stand-in takes, `now` in seconds, as /api/test/standin takes it. */
export function standinEntry(n, now) {
  const [id, name] = PEOPLE[n % PEOPLE.length];
  return {
    entry: {
      at: now, asker: { id, name }, where: "19:design@thread.v2", chat_name: "Design review",
      question_id: `perf-stream-${now}-${n}`, question: ASKS[n % ASKS.length], decision: "take-message", rule: 7,
      reason: "no topic it answers from covers it", reply: "Alice is away: I took a message, and she'll get back to you.",
    },
  };
}

/** The `n`th Inbox item, `now` in seconds, as /api/test/inbox takes it. */
export function inboxItem(n, now) {
  const [id, name] = PEOPLE[(n + 2) % PEOPLE.length];
  return {
    source: "mail", id: `perf-stream-${now}-${n}`, at: now, sender: { id, name }, where: "Inbox",
    subject: `${ASKS[n % ASKS.length].replace(/\?$/, "")} (${n + 1})`,
    text: `Hi Alice,\n\n${ASKS[n % ASKS.length]} I need to know before the planning meeting.\n\nThanks,\n${name.split(" ")[0]}`,
    ask: "direct_message",
  };
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Streams for `seconds` to `agent` (startPerfAgent's), each kind at its rate in `every`, on a
 * fixed schedule from the start so a slow answer doesn't slow the rate; or, `idle`, sends
 * nothing for as long. Returns what it sent: { progress, standin, inbox, stand_ins }, where
 * `stand_ins` is the most stand-ins one progress push reached. Throws on the first send the
 * agent refuses.
 */
export async function runStream(agent, { seconds = 60, idle = false, every = EVERY } = {}) {
  const sent = { progress: 0, standin: 0, inbox: 0, stand_ins: 0 };
  const start = performance.now();
  const end = start + seconds * 1000;
  if (idle) {
    await sleep(end - performance.now());
    return sent;
  }
  const now = Math.floor(agent.nowMs / 1000);
  const sends = {
    progress: async (n) => {
      const { stand_ins } = await call(agent, "POST", "/api/test/progress", { text: progressText(n), phase: "running" });
      sent.stand_ins = Math.max(sent.stand_ins, stand_ins);
    },
    standin: (n) => call(agent, "POST", "/api/test/standin", standinEntry(n, now)),
    inbox: (n) => call(agent, "POST", "/api/test/inbox", inboxItem(n, now)),
  };
  const kinds = Object.keys(sends).filter((kind) => every[kind] > 0);
  // Each kind's own schedule: its nth send at start + n × its interval, the first one at once.
  await Promise.all(kinds.map(async (kind) => {
    for (let n = 0; start + n * every[kind] < end; n++) {
      await sleep(start + n * every[kind] - performance.now());
      await sends[kind](n);
      sent[kind] += 1;
    }
  }));
  await sleep(end - performance.now());
  return sent;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const at = process.argv.indexOf("--seconds");
  const seconds = at > 0 ? Number(process.argv[at + 1]) : 60;
  if (!(seconds > 0)) throw new Error("--seconds needs a number of seconds above 0");
  const idle = process.argv.includes("--idle");
  const agent = await startPerfAgent();
  try {
    console.log(`The performance fixture's agent runs: ${agent.link}`);
    console.log(`Streaming ${idle ? "nothing (idle)" : "progress, stand-in and Inbox items"} for ${seconds} s…`);
    console.log(JSON.stringify(await runStream(agent, { seconds, idle })));
  } finally {
    await agent.stop();
  }
}
