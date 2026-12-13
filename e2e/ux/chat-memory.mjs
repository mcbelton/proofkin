// The Ask an agent conversation the UX check opens for what it remembers (#2067,
// ui/app/23-chat-memory.js): a long conversation about a launch review, 22 turns, and its working
// memory as the agent's panel shows it (src/ui/chat_memory.rs): goals, decisions, facts and steps,
// one pinned, one resolved, one from Microsoft 365 content, one forgotten, an answer marked as a
// correction earlier, and the items a long conversation offers to keep. The test agent has no light
// model to note items, so the page gets the conversation and its memory from routes of its own, as
// GET /api/chat/conversations lists it, GET /api/chat/conversations/{id} answers with it and GET
// /api/chat/conversations/{id}/memory with what it remembers; the item and correction routes change
// that memory as the agent does, and Keep this keeps an item here, as the agent would in the
// owner's knowledge. Its words have no hyphen, so none can break at one.
import { expect } from "@playwright/test";

const CONVERSATION = "20670000c0ffee01";
/** The conversation's turns: each question, and the answer it got. */
const TURNS = [
  ["Which room is free for the launch review on Thursday?", "Room 4 is free from 2 PM to 5 PM on Thursday."],
  ["Book Room 4 for the review and tell the launch team.", "Room 4 is booked, and the launch team has the invite."],
  ["When does the review start?", "The review starts at 3 PM."],
  ["Who needs to be there?", "Ana, Ben and Carol from the launch team, and you."],
  ["What should the team get before the review?", "Send the agenda to the launch team the day before."],
  ["Anything to check on the day?", "Check the projector in Room 4 an hour before the review."],
  ["Who presents the demo?", "Ben offered to present the demo."],
  ["Is the budget confirmed?", "Ben confirmed the budget by mail this morning."],
  ["What is on the agenda?", "The demo, the launch checklist and the open risks."],
  ["How long is the demo?", "About fifteen minutes, with questions after."],
  ["Who writes the notes?", "Carol writes the notes and shares them after."],
  ["Do we need a dial in?", "Yes: the Teams link is in the invite."],
  ["Which risks are open?", "The store listing and the support rota."],
  ["Who owns the store listing?", "Dana owns it, and it is due on Wednesday."],
  ["No, Ana presents the demo, not Ben.", "Noted: Ana presents the demo."],
  ["Does Ana need the deck early?", "Send Ana the deck on Wednesday."],
  ["Is there catering?", "Coffee at 3 PM, booked with the room."],
  ["Who books the coffee?", "It comes with the room booking."],
  ["What happens after the review?", "Carol sends the notes and the actions."],
  ["When is the launch itself?", "Friday at 10 AM."],
  ["Actually the review starts at 4 PM, not 3.", "Moved the booking and the invite to 4 PM."],
  ["Thanks. Anything else for Thursday?", "Nothing else: the room, the coffee and the agenda are set."],
];
const first = 2067101;
const question = (n) => `q${n}`;
const answer = (n) => `a${n}`;
/** The ids of the conversation's parts the cases use. */
export const MEMORY = {
  conversation: CONVERSATION,
  // The answer of the turn that corrects when the review starts, and that turn's task.
  correctionAnswer: answer(21),
  correctionTask: first + 20,
  firstTask: first,
};

/** The conversation as GET /api/chat/conversations/{id} answers with it, as of `now`. */
function conversation(now) {
  const asked = now - 90 * 60_000;
  const messages = TURNS.flatMap(([q, a], i) => {
    const at = asked + i * 120_000;
    return [
      { id: question(i + 1), seq: 2 * i, role: "owner", text: q, at_ms: at, task: first + i },
      { id: answer(i + 1), seq: 2 * i + 1, role: "answer", text: a, at_ms: at + 30_000, task: first + i, by: "local",
        ...(i === 7 ? { labels: ["General"], m365: true } : {}) },
    ];
  });
  return {
    id: CONVERSATION, title: "Plan Thursday's launch review", named_by: "answer", with: { kind: "ask", target: "local", name: "this agent" },
    created_ms: asked, updated_ms: asked + TURNS.length * 120_000, messages, message_count: messages.length,
  };
}

/** An item of the memory, as memory.json keeps it. */
const item = (id, kind, text, sources, more = {}) => ({ id, kind, text, sources, revision: 1, status: "active", confidence: 0.9, ...more });

/** What the conversation remembers as of `now`, as the agent keeps it, and what Keep this kept. */
function memory(now) {
  return {
    revision: 12, kept: [],
    items: [
      item("i1", "goal", "Hold the launch review on Thursday afternoon", [question(1), answer(1)]),
      item("i2", "decision", "Book Room 4 for the review", [question(2), answer(2)], { pinned: true }),
      item("i3", "fact", "The review starts at 3 PM", [answer(3)]),
      item("i4", "step", "Send the agenda to the launch team the day before", [question(5), answer(5)]),
      item("i5", "step", "Check the projector in Room 4 an hour before", [question(6), answer(6)]),
      item("i6", "open_question", "Who presents the demo?", [question(7)], { status: "resolved" }),
      item("i7", "fact", "Ben confirmed the budget by mail", [answer(8)]),
      item("i8", "decision", "Ana presents the demo", [question(15), answer(15)]),
      item("i9", "entity", "Room 2", [answer(1)], { status: "forgotten", by_owner: { forgot: { at_ms: now - 60 * 60_000, was: "active" } } }),
    ],
    corrections: [{ question: question(15), answer: answer(15), at_ms: now - 40 * 60_000 }],
    updating: false,
  };
}

/** What the panel shows of `kept` (memory()) in conversation `c`: as src/chats/memory/owner.rs
 * answers it, each item with the messages it cites by their place, the Microsoft 365 labels of what
 * it cites and whether it cites a marked answer; and, the conversation being long, the corrections
 * and steps not kept or forgotten, offered to keep. */
function panelOf(c, kept) {
  const held = (id) => c.messages.find((m) => m.id === id);
  const marked = new Set(kept.corrections.flatMap((x) => [x.question, x.answer]));
  const shown = (it) => ({
    ...structuredClone(it),
    cites: it.sources.map((id) => ({ id, seq: held(id).seq, role: held(id).role })),
    ...(it.sources.some((id) => held(id).labels) ? { labels: ["General"] } : {}),
    ...(it.sources.some((id) => marked.has(id)) ? { correction: true } : {}),
  });
  const items = kept.items.filter((it) => it.status !== "forgotten").map(shown);
  const candidates = items.filter((it) => !it.by_owner?.kept?.length && it.status === "active")
    .map((it) => (it.correction ? { item: it.id, why: "correction", to: it.kind === "decision" && !it.labels ? "decisions" : "topic" }
      : it.kind === "step" ? { item: it.id, why: "procedure", to: "topic" } : null))
    .filter(Boolean);
  const chars = items.reduce((n, it) => n + it.text.length + 10, 0);
  return {
    state: "kept", revision: kept.revision, items, forgotten: kept.items.filter((it) => it.status === "forgotten").map(shown),
    corrections: kept.corrections.map((x) => ({ ...x, seq: held(x.answer).seq })),
    chars, limit: 2000, behind: { turns: 0, ms: 0 }, long: true, candidates,
    conversation: CONVERSATION, updating: kept.updating, light_model: true,
  };
}

/** Serves the conversation and what it remembers to `page`, the memory's routes changing it as the
 * agent does: the memory, to change it as an update would (`finishUpdate`), and what was kept. */
async function serveMemory(page) {
  const kept = conversation(Date.now());
  const last = Math.max(...kept.messages.map((m) => m.at_ms));
  const remembered = memory(Date.now());
  await page.route((url) => url.pathname === "/api/chat/conversations", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    const json = await response.json();
    const listed = {
      id: kept.id, title: kept.title, named_by: kept.named_by, with: kept.with, created_ms: kept.created_ms,
      last_activity_ms: last, messages: kept.messages.length, m365: true, pinned: false, answering: false,
    };
    return route.fulfill({ response, json: { ...json, conversations: [listed, ...(json.conversations ?? [])] } });
  });
  await page.route((url) => url.pathname === `/api/chat/conversations/${CONVERSATION}`, (route) =>
    route.fulfill({ json: { ...kept, last_activity_ms: last, answering: false, m365: true } }));
  await page.route((url) => url.pathname.startsWith(`/api/chat/conversations/${CONVERSATION}/`), (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.slice(`/api/chat/conversations/${CONVERSATION}/`.length);
    if (request.method() === "GET" && path === "memory") return route.fulfill({ json: panelOf(kept, remembered) });
    if (request.method() !== "POST") return route.fallback();
    const body = request.postDataJSON();
    const mark = /^messages\/(\w+)\/correction$/.exec(path);
    if (mark) {
      const at = kept.messages.findIndex((m) => m.id === mark[1]);
      remembered.corrections = remembered.corrections.filter((x) => x.answer !== mark[1]);
      if (body.correction) {
        remembered.corrections.push({ question: kept.messages[at - 1].id, answer: mark[1], at_ms: Date.now(), pending: true });
        remembered.updating = true;
      }
      remembered.revision += 1;
      return route.fulfill({ json: panelOf(kept, remembered) });
    }
    const [, id, action] = /^memory\/items\/(\w+)(?:\/(\w+))?$/.exec(path) ?? [];
    const it = remembered.items.find((x) => x.id === id);
    if (!it) return route.fulfill({ status: 400, json: { error: `the working memory has no item ${id}` } });
    if (action === "forget") {
      if (body.forgotten) {
        it.by_owner = { ...it.by_owner, forgot: { at_ms: Date.now(), was: it.status } };
        it.status = "forgotten";
      } else {
        it.status = it.by_owner.forgot.was;
        delete it.by_owner.forgot;
      }
    } else if (action === "pin") {
      it.pinned = body.pinned;
    } else if (action === "keep") {
      const topic = body.to === "decisions" ? "owner-decisions" : body.topic;
      remembered.kept.push({ item: id, ...body });
      it.by_owner = { ...it.by_owner, kept: [...(it.by_owner?.kept ?? []), { topic, at_ms: Date.now() }] };
      remembered.revision += 1;
      return route.fulfill({ json: { ...panelOf(kept, remembered), kept: { topic, at_ms: Date.now() } } });
    } else {
      it.text = body.text.trim();
      if (body.kind) it.kind = body.kind;
      it.by_owner = { ...it.by_owner, edited_ms: Date.now() };
    }
    remembered.revision += 1;
    return route.fulfill({ json: panelOf(kept, remembered) });
  });
  return {
    remembered,
    /** The update the correction queued ends: the item it corrects says so, citing it. */
    finishUpdate() {
      const fact = remembered.items.find((x) => x.id === "i3");
      Object.assign(fact, { text: "The review starts at 4 PM, not 3 PM", sources: [answer(3), answer(21)], revision: remembered.revision + 1 });
      for (const x of remembered.corrections) delete x.pending;
      remembered.updating = false;
      remembered.revision += 1;
    },
  };
}

/** Opens the conversation from the list, as the owner does after a reload, and shows what it
 * remembers beside it: the memory as the routes serve it, and what was kept. */
export async function openMemory(page) {
  const served = await serveMemory(page);
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
  const open = page.locator(`#chat-list [data-conversation="${CONVERSATION}"] .chat-item-open`);
  await open.click();
  await expect(page.locator("#ask-feed")).toBeVisible();
  await expect(open).toHaveAttribute("aria-current", "true");
  await expect(page.locator("#ask-feed .ask-turn")).toHaveCount(TURNS.length);
  const toggle = page.locator("#chat-memory-toggle");
  await expect(toggle).toBeVisible();
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator("#chat-memory")).toBeVisible();
  await expect(page.locator("#chat-memory-items .chat-memory-item")).toHaveCount(8);
  return served;
}

/** The item `id` of the panel's items. */
export const memoryItem = (page, id) => page.locator(`#chat-memory-items [data-memory-item="${id}"]`);
