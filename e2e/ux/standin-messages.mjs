// Settings › Stand-in's Messages (#2749) as the UX check reads it: Waiting for you and All
// messages, searched and filtered, beside the reading pane. The lists are synthetic: 56 messages
// of every decision, from a dozen people in a handful of places, with messages that wait (taken,
// a held draft, an answer to grade), messages marked done, two askers with no display name, a
// question of 10,000 characters on many lines and one with a 400-character token with no spaces.
// Every request Messages sends (/api/standin/queue, /api/standin/log, /api/standin/digest and
// their actions) is answered here, in the shapes src/ui/standin.rs answers, and each write is
// recorded; nothing reaches Teams or the agent's own stand-in log.
//
// messagesLayout is the screen's own assertion, run in the page (page.evaluate) like checks.mjs,
// and self-contained (Playwright sends its source to the page). This file imports nothing from
// Playwright, so its fixtures can be read with plain node too.

/** When the newest message was asked; each older one 37 minutes before the one after it. */
const AT = Date.UTC(2025, 4, 6, 15, 0);
const MINUTE = 60_000;

/** The people who ask, by name; each asks by their address (first name at contoso.com). */
const PEOPLE = [
  "Adele Vance", "Megan Bowen", "Lee Gu", "Nestor Wilke", "Pradeep Gupta",
  "Lynne Robbins", "Grady Archie", "Patti Fernandez", "Joni Sherman", "Miriam Graham",
];

/** The chats and channels they ask in. */
const PLACES = ["Release crew", "Platform standup", "Design reviews", "Payments on-call", "Support escalations"];

/** What the usual questions are about: none of these words is in a name or a place. */
const SUBJECTS = ["build pipeline", "holiday rota", "expense policy", "office move", "laptop refresh", "badge access"];

/** The decisions of the usual messages, in turn. */
const DECISIONS = ["answer", "take-message", "skip", "answer", "take-message", "clarify"];

/** How many messages the log keeps. */
export const MESSAGE_COUNT = 56;

/** The messages the tests name, by their IDs. */
export const DRAFT = "msg-02";
export const LONG = "msg-03";
export const PRACTICE = "msg-06";
export const TOKEN = "msg-08";
export const UNNAMED = "msg-10";
export const INVOICES = "msg-20";

/** The token with no spaces in TOKEN's question, 400 characters. */
export const LONG_TOKEN = "Zq7Kx2Lm9Pw4Rt6Yb1Nc8Vd3Hs5Gf0Ja".repeat(13).slice(0, 400);

/** The ID of the message `i` places from the newest. */
export const idOf = (i) => `msg-${String(i).padStart(2, "0")}`;

/** A place's Teams ID, from its name. */
const placeId = (name) => `19:${name.toLowerCase().replace(/[^a-z]+/g, "-")}@thread.v2`;

/** A question of exactly 10,000 characters on many lines: a paragraph, then numbered steps in
 * blocks apart by blank lines, as one pasted from an incident's notes. */
function longQuestion() {
  const lines = ["Before the incident review, here is everything I found, step by step, so we can agree on the timeline:", ""];
  for (let n = 1; lines.join("\n").length < 10_000; n += 1) {
    lines.push(`${n}. At ${String(8 + (n % 10)).padStart(2, "0")}:${String((n * 7) % 60).padStart(2, "0")} shard ${n} retried its deploy and the queue depth grew past the alert line again.`);
    if (n % 12 === 0) lines.push("");
  }
  return lines.join("\n").slice(0, 10_000);
}

/** Where an answer to a message asked in `place` goes, as the queue's `send_to` says it. */
const sendTo = (place, where) => ({ place: where, shown: `the ${place} chat, quoting the question` });

/** The message `i` places from the newest, as GET /api/standin/log lists it. */
function message(i) {
  const name = PEOPLE[i % PEOPLE.length];
  const place = PLACES[i % PLACES.length];
  const decision = DECISIONS[i % DECISIONS.length];
  const subject = SUBJECTS[i % SUBJECTS.length];
  const entry = {
    id: idOf(i),
    at_ms: AT - i * 37 * MINUTE,
    asker: { id: `${name.split(" ")[0].toLowerCase()}@contoso.com`, name },
    chat_name: place,
    where: placeId(place),
    decision,
    rule: decision === "answer" ? "topic" : decision === "skip" ? "not-a-question" : "no-topic",
    reason: decision === "answer" ? `The topic ${subject} covers it.` : decision === "skip" ? "It isn't a question for you." : `No topic covers the ${subject}.`,
    question: `Could you check the ${subject} before Friday? Asking about item ${i}.`,
  };
  if (decision === "answer") {
    Object.assign(entry, {
      topic: subject.replace(/ /g, "-"),
      reply: `The ${subject} is on track for Friday.`,
      posting: { result: "posted", at: Math.floor(entry.at_ms / 1000) + 30 },
    });
  }
  if (i === 2) {
    Object.assign(entry, {
      asker: { id: "alex@contoso.com", name: "Alex Wilber" }, decision: "take-message", rule: "held",
      reason: "Its score is under the place's threshold, so it holds the answer for you.",
      question: "Can we ship the release candidate tonight?",
      draft: { topic: "release-dates", answer: "Yes: the release candidate ships tonight at 20:00.", sources: [] },
    });
  }
  if (i === 3) {
    Object.assign(entry, {
      asker: { id: "isaiah@contoso.com", name: "Isaiah Langer" }, chat_name: "Incident review", where: placeId("Incident review"),
      decision: "take-message", rule: "no-topic", reason: "No topic covers the incident.", question: longQuestion(),
    });
    for (const answered of ["topic", "reply", "posting"]) delete entry[answered];
  }
  if (i === 6) {
    Object.assign(entry, {
      asker: { id: "diego@contoso.com", name: "Diego Siciliani" }, decision: "answer", rule: "topic", topic: "release-dates",
      reason: "The topic release-dates covers it.", question: "When is the next release date?",
      practice: { topic: "release-dates", answer: "The next release is on the 14th.", sources: [] },
      posting: { result: "practice" },
    });
    delete entry.reply;
  }
  if (i === 8) {
    Object.assign(entry, {
      asker: { id: "johanna@contoso.com", name: "Johanna Lorenz" }, chat_name: "Build farm", where: placeId("Build farm"),
      decision: "answer", rule: "topic", topic: "build-farm", reason: "The topic build-farm covers it.",
      question: `The build failed with the cache key ${LONG_TOKEN} again. Is the farm healthy?`,
      reply: `The farm is healthy: the key ${LONG_TOKEN} was evicted, so rerun the build.`,
      posting: { result: "posted", at: Math.floor(entry.at_ms / 1000) + 30 },
    });
  }
  if (i === 10 || i === 11) {
    // Askers with no display name, in a chat with no name: Messages shows their IDs.
    const suffix = i === 10 ? "a" : "b";
    entry.asker = { id: `29:1f0c9a7e-unnamed-asker-${suffix}`, name: "" };
    entry.where = `19:meeting_unnamed-${suffix}@thread.v2`;
    delete entry.chat_name;
  }
  if (i === 11) Object.assign(entry, { decision: "skip", rule: "not-a-question", reason: "It isn't a question for you." });
  if (i === 20) entry.question = "Are the quarterly vendor invoices approved yet?";
  if (entry.decision === "take-message" && i >= 24 && i % 12 === 1) entry.done_ms = entry.at_ms + 90 * MINUTE;
  return entry;
}

/** Whether message `entry` waits for the owner when the tests start: the taken messages of the
 * last 24, the held draft and the answer to grade. */
function waitsAtFirst(entry, i) {
  return Boolean(entry.practice) || (entry.decision === "take-message" && i < 24);
}

/** The messages, newest first, as GET /api/standin/log lists them. */
export const MESSAGES = Array.from({ length: MESSAGE_COUNT }, (_, i) => message(i));

/** The IDs of the messages that wait when the tests start, oldest first, as the queue lists
 * them. */
export const WAITING = MESSAGES.filter((entry, i) => waitsAtFirst(entry, i)).map((entry) => entry.id).reverse();

/** A fresh state of the stand-in's lists for one test: the log, newest first, the IDs that
 * wait, every write Messages sent (`writes`: { method, path, body }), the requests held
 * until a test lets them through (`gates`: "METHOD path" to a promise, see `holdRequest`), and
 * what the model asks the owner before it drafts (`asks`, by message ID, see `askFirst`). */
export function messagesState() {
  const log = MESSAGES.map((entry) => structuredClone(entry));
  for (const entry of log) if (WAITING.includes(entry.id)) entry.send_to = sendTo(entry.chat_name ?? "meeting", entry.where);
  return { log, waiting: new Set(WAITING), writes: [], gates: new Map(), asks: new Map() };
}

/** Has the model, asked for a draft of the answer to the message `id`, ask the owner
 * `questions` (`[{question, from}]`) first, for the reason `why`: a draft leaves out those
 * answered, and drafts once none is open (#3801). */
export function askFirst(state, id, questions, why) {
  state.asks.set(id, questions.map((q) => ({ ...q, kind: "answer", why })));
}

/** Message `entry` of `state` with the owner's `answers` kept as src/standin/drafting.rs keeps
 * them: one emptied opens its question again. */
function withAnswers(state, entry, answers) {
  const asked = state.asks.get(entry.id) ?? [];
  const kept = new Map((entry.kept_answers ?? []).map((a) => [a.question, a.answer]));
  for (const { question, answer } of answers) {
    if (answer) kept.set(question, answer);
    else kept.delete(question);
  }
  return {
    ...entry,
    questions: asked.filter((q) => !kept.has(q.question)),
    kept_answers: asked.filter((q) => kept.has(q.question)).map((q) => ({ ...q, answer: kept.get(q.question) })),
  };
}

/** Holds `method` `path` in `state` until the function it returns is called: the request is
 * sent, and answered only then, as a slow model's draft is. */
export function holdRequest(state, method, path) {
  let release;
  state.gates.set(`${method} ${path}`, new Promise((resolve) => {
    release = resolve;
  }));
  return () => {
    state.gates.delete(`${method} ${path}`);
    release();
  };
}

/** The queue of `state`, oldest first, as GET /api/standin/queue lists it. */
export function queueOf(state) {
  return state.log.filter((entry) => state.waiting.has(entry.id)).sort((a, b) => a.at_ms - b.at_ms);
}

/** Puts a new message, asked 5 minutes after the newest, at the top of `state`'s log. */
export function addNewest(state) {
  const entry = {
    id: "msg-new", at_ms: AT + 5 * MINUTE, asker: { id: "megan@contoso.com", name: "Megan Bowen" },
    chat_name: "Release crew", where: placeId("Release crew"), decision: "skip", rule: "not-a-question",
    reason: "It isn't a question for you.", question: "Thanks, all sorted now.",
  };
  state.log = [entry, ...state.log];
  return entry;
}

/** Takes the message `id` out of `state`'s log and queue, as when it is past the log's
 * retention. */
export function forget(state, id) {
  state.log = state.log.filter((entry) => entry.id !== id);
  state.waiting.delete(id);
}

/** The digest: no time away yet. */
const DIGEST = { period: "away", digest: null, notices: null, daily: false, last: null };

/** The paths this file answers. */
const MESSAGES_PATH = /^\/api\/standin\/(queue|log|digest)(\/|$)/;

/** The entries of `log` that the query `query` keeps, as src/ui/standin_pages.rs keeps them:
 * those of a `decision` it names (comma-separated), with each of the words of `q`, case aside,
 * in who asked (name or ID), where (the place's name or ID) or the question. */
function logKept(log, query) {
  const decisions = query.get("decision")?.split(",").map((d) => d.trim()).filter(Boolean) ?? [];
  const words = (query.get("q") ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  return log.filter((entry) => {
    if (decisions.length && !decisions.includes(entry.decision)) return false;
    const text = [entry.asker?.name, entry.asker?.id, entry.chat_name, entry.where, entry.question_shown ?? entry.question]
      .filter((field) => typeof field === "string").join("\n").toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

/**
 * What the agent answers `method` `path` (with the query `query`) with `body`, as
 * src/ui/standin.rs does, from `state`, which the actions change: { status, json }. Each write is
 * recorded in `state.writes`; a write this file doesn't know is refused (404), so a test sees it.
 * The log, asked with a `decision` or a search (`q`), answers the messages they keep and how
 * many (`total`), as the agent filters and searches it (#3182): all of them at once, with no
 * next page, each whole, so Show more shows the next 20 of them without reading again.
 */
export function answerMessages(state, method, path, body, query = new URLSearchParams()) {
  const now = AT + 60 * MINUTE;
  const secs = Math.floor(now / 1000);
  if (method !== "GET") state.writes.push({ method, path, body });
  if (method === "GET") {
    if (path === "/api/standin/queue") {
      const all = queueOf(state);
      const asking = all.filter((entry) => entry.questions?.length);
      return { status: 200, json: { queue: query.get("questions") === "open" ? asking : all, with_questions: asking.length, reactions: [] } };
    }
    if (path === "/api/standin/log") {
      const log = query.has("decision") || query.has("q") ? logKept(state.log, query) : state.log;
      return {
        status: 200,
        json: { log, total: log.length, next: null, since: null, retention: { days: 30, shown: "30 days" }, queue_days: 7 },
      };
    }
    if (path === "/api/standin/digest") return { status: 200, json: DIGEST };
    // One message, as a link to it reads it (#3801).
    const one = /^\/api\/standin\/(queue|log)\/([^/]+)$/.exec(path);
    const entry = one ? state.log.find((e) => e.id === decodeURIComponent(one[2])) : null;
    const waits = Boolean(entry) && state.waiting.has(entry.id);
    if (entry && (one[1] === "log" || waits)) return { status: 200, json: { ...entry, waits } };
  }
  const action = /^\/api\/standin\/(queue|log)\/([^/]+)\/([a-z/]+)$/.exec(path);
  const id = action ? decodeURIComponent(action[2]) : null;
  const at = state.log.findIndex((entry) => entry.id === id);
  if (method === "POST" && action && at >= 0) {
    const [, list, , verb] = action;
    const entry = state.log[at];
    const change = (changed) => {
      state.log = state.log.map((e) => (e.id === id ? changed : e));
      return changed;
    };
    const waits = state.waiting.has(id);
    if (list === "queue" && verb === "done" && waits && !entry.practice && !entry.draft) {
      state.waiting.delete(id);
      return { status: 200, json: { done: change({ ...entry, done_ms: now }), queue: queueOf(state) } };
    }
    if (list === "queue" && verb === "grade" && waits && entry.practice) {
      state.waiting.delete(id);
      const graded = change({ ...entry, practice: { ...entry.practice, graded: { grade: body?.grade, at: secs } } });
      return { status: 200, json: { graded, queue: queueOf(state) } };
    }
    if (list === "queue" && verb === "send" && waits && entry.draft) {
      state.waiting.delete(id);
      const draft = { ...entry.draft, answer: body?.text ?? entry.draft.answer, sent: { result: "posted", at: secs } };
      const sent = change({ ...entry, draft, done_ms: now });
      return { status: 200, json: { draft: sent, queue: queueOf(state) } };
    }
    if (list === "queue" && verb === "edit" && waits && entry.draft && body?.text) {
      const edited = change({ ...entry, draft: { ...entry.draft, answer: body.text, edited: secs } });
      return { status: 200, json: { draft: edited, queue: queueOf(state) } };
    }
    if (list === "queue" && verb === "answers" && waits && body?.answers?.length) {
      return { status: 200, json: { saved: { ...change(withAnswers(state, entry, body.answers)), waits } } };
    }
    if (list === "queue" && verb === "draft" && waits && !entry.practice) {
      if (state.asks.has(id) && !body?.text) {
        const asked = change(withAnswers(state, entry, body?.answers ?? []));
        const [{ kind, why }] = state.asks.get(id);
        const answer = asked.questions.length ? "" : `A draft for ${id}: ${asked.kept_answers.map((a) => a.answer).join("; ")}.`;
        const { questions, kept_answers } = asked;
        return { status: 200, json: { kind, why, answer, questions, kept_answers, sources: [], left_out: [], searched: null } };
      }
      const text = body?.text ? `${body.text} (${body.note})` : `A draft for ${id}.`;
      return { status: 200, json: { text, sources: [], left_out: [], searched: null, redraft: Boolean(body?.text) } };
    }
    if (list === "queue" && verb === "answer" && waits && !entry.practice && body?.text && (body.send || body.topic)) {
      state.waiting.delete(id);
      const answer = { text: body.text, at_ms: now };
      if (body.send) answer.sent = { result: "posted", at: secs };
      if (body.topic) answer.saved = { topic: body.topic };
      const answered = change({ ...entry, done_ms: now, answers: [...(entry.answers ?? []), answer] });
      return { status: 200, json: { answered, queue: queueOf(state) } };
    }
    if (list === "queue" && verb === "discard" && waits && entry.draft) {
      const discarded = change({ ...entry, draft: { ...entry.draft, discarded: secs } });
      return { status: 200, json: { draft: discarded, queue: queueOf(state) } };
    }
    if (list === "log" && verb === "mark" && entry.decision === "answer" && !entry.practice) {
      const marked = { ...entry };
      if (body?.mark) marked.mark = body.mark;
      else delete marked.mark;
      return { status: 200, json: { marked: change(marked) } };
    }
  }
  return { status: 404, json: { error: `The UX check's Messages fixtures don't answer ${method} ${path}` } };
}

/** Answers every request Messages sends from `state` (answerMessages), so the page's other
 * requests still go to the test agent, and records in `state.sent` each request other than a
 * read that the page sends to the stand-in's API, answered here or not. Returns `state`. */
export async function routeMessages(page, state = messagesState()) {
  state.sent = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (request.method() !== "GET" && pathname.startsWith("/api/standin")) state.sent.push(`${request.method()} ${pathname}`);
  });
  await page.route((url) => MESSAGES_PATH.test(url.pathname), async (route) => {
    const request = route.request();
    const { pathname, searchParams } = new URL(request.url());
    const gate = state.gates?.get(`${request.method()} ${pathname}`);
    if (gate) await gate;
    const data = request.postData();
    const { status, json } = answerMessages(state, request.method(), pathname, data ? JSON.parse(data) : undefined, searchParams);
    await route.fulfill({ status, json });
  });
  return state;
}

/** The failures of Messages' layout under `root`: the page doesn't run sideways (wider than the
 * window), nor does Messages, its tools, its list or its reading pane, whichever shows. */
export function messagesLayout({ root = "#settings-standin .standin-messages", slack = 1 } = {}) {
  const round = (n) => Math.round(n * 10) / 10;
  const failures = [];
  const doc = document.documentElement;
  if (doc.scrollWidth > window.innerWidth + slack) {
    failures.push({
      check: "messages-layout", element: "the page",
      measurement: `runs sideways: ${doc.scrollWidth} px wide in a ${window.innerWidth} px window`,
    });
  }
  const scope = document.querySelector(root);
  if (!scope) return [...failures, { check: "messages-layout", element: root, measurement: "isn't on the page" }];
  const box = scope.getBoundingClientRect();
  if (box.left < -slack || box.right > window.innerWidth + slack) {
    failures.push({
      check: "messages-layout", element: root,
      measurement: `runs out of the window: from ${round(box.left)} to ${round(box.right)} px in a ${window.innerWidth} px window`,
    });
  }
  for (const sel of [".standin-messages-tools", "#standin-messages-pane", "#standin-reader", "#standin-reader-body"]) {
    const part = scope.querySelector(sel);
    if (!part || !part.getClientRects().length) continue;
    if (part.scrollWidth > part.clientWidth + slack) {
      failures.push({
        check: "messages-layout", element: sel,
        measurement: `runs sideways: ${part.scrollWidth} px of content in ${part.clientWidth} px`,
      });
    }
  }
  return failures;
}
