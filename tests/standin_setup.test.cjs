// Cases for Set up answering here (ui/standin-setup.js, #1847), run by tests/ui.rs with
// `node --test`: the Stand-in dialog's Where it listens tab and the flow's dialog, on the small
// fake page of tests/fake-page.cjs, with ui/index.html's markup, app.js's helpers, ui/standin.js
// and ui/standin-setup.js. The agent is a fake fetch that keeps the places, topics and each
// place's flow, and answers /api/standin/setup as src/ui/standin_setup.rs does: the flow as its
// `view` gives it, each refusal as `{error, field}`, and the suggestions of each place only.
//
//   node --test [--test-name-pattern NAME] tests/standin_setup.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the agent ----------
const DESIGN = "19:design@thread.v2";
const LUNCH = "19:lunch@thread.v2";
const STEPS = [
  ["subject", "Subject"], ["sources", "Sources"], ["skills", "Skills and read-only tools"], ["rules", "Rules"],
  ["try-it", "Try it"], ["go-live", "Practice, then go live"],
];
const BRIEF_MAX = 1000;
const ONLY = "it has no knowledge or sources yet: until it has some, it only takes messages";
const LIVE_REFUSED = "the group chat \"Design review\" can't go live yet: it needs 3 graded answers, and Teams replies on";
const CHANGES = "'edit_page' of the MCP server 'docs' can change things: its server doesn't say it only reads, and the stand-in uses only tools that only read";
const NO_TOPIC = "pick the place's topic, or name a new one and say what it covers";
const ASKER = "give the asker's email address too, like Bob Jones <bob@contoso.com>";

// What the agent suggests in each place, as /api/standin/setup/{step}/suggest answers it there.
const SUGGESTED = {
  [DESIGN]: {
    subject: {
      subject: "Design review: questions about payments release ship, design docs pages and backup IC",
      asked: [
        { subject: "payments release ship", questions: 2 },
        { subject: "design docs pages", questions: 1 },
        { subject: "backup IC", questions: 1 },
      ],
      read: read("the group chat \"Design review\"", 4),
    },
    "try-it": {
      questions: [
        "When does the payments release ship?",
        "Where are the design docs and pages?",
        "Who is the backup IC this week?",
        "Is the release checklist done?",
        "Who signs off the release?",
      ],
      read: read("the group chat \"Design review\"", 6),
    },
  },
  [LUNCH]: {
    subject: {
      subject: "Lunch: questions about canteen open",
      asked: [{ subject: "canteen open", questions: 1 }],
      read: read("the group chat \"Lunch\"", 1),
    },
    "try-it": { questions: ["Is the canteen open today?"], read: read("the group chat \"Lunch\"", 1) },
  },
};

/// What a read of a place's recent questions did, as the agent says it.
function read(place, questions) {
  return {
    questions, messages: questions + 2, dropped: 1, calls: 1, days: 30, notes: [],
    shown: `${questions} questions in ${place} in the last 30 days, read in 1 Work IQ call on the stand-in's daily budget`,
  };
}

let agent;

/// The agent as each case starts: the topic onboarding, and the group chat Lunch listed and saved,
/// whose flow was never opened. Its Work IQ search finds Design review and Lunch.
function fresh() {
  agent = {
    topics: [{ name: "onboarding", description: "How new joiners get set up", knowledge: ["onboarding"], skills: [], mcp: {}, expert: null, sources: 0 }],
    chats: [chat(LUNCH, "Lunch")],
    setups: {},
    escalation: null,
    // A suggestion waits on this place's promise before it answers, while one is set.
    holds: {},
    added: [],
    learning: [],
  };
}

/// A chat as Where it listens saves it.
function chat(id, name, fields = {}) {
  return {
    id, name, kind: "group", mode: "mentioned", when: "away", topics: null, off_subject: null, brief: "",
    post_at: null, draft_at: null, tone: null, style: "", reactions: null, status: "practice", ...fields,
  };
}

const chatOf = (id) => agent.chats.find((c) => c.id === id) ?? null;
const topicOf = (name) => agent.topics.find((t) => t.name === name) ?? null;
const nameOf = (c) => `the group chat "${c.name}"`;

/// A flow at its first step.
const started = () => ({ step: "subject", finished: false, done: {}, topic: null });

/// The flow in words, as Setup::describe says it.
function describe(setup) {
  const done = STEPS.filter(([id]) => setup.done[id]).map(([id, shown]) => `${shown} ${setup.done[id]}`);
  const at = setup.finished ? "finished" : `at ${STEPS.find(([id]) => id === setup.step)[1]}`;
  return done.length ? `${at} (${done.join(", ")})` : at;
}

/// Goes past `step`: to the next step, or past the last.
function goPast(setup, step) {
  const at = STEPS.findIndex(([id]) => id === step);
  if (at + 1 < STEPS.length) Object.assign(setup, { step: STEPS[at + 1][0], finished: false });
  else Object.assign(setup, { step, finished: true });
}

/// The flow's topic in the place `id`: the one Subject picked or made, else the place's own.
function setupTopic(id) {
  const picked = agent.setups[id]?.topic;
  if (picked && topicOf(picked)) return topicOf(picked);
  const topics = chatOf(id).topics;
  return Array.isArray(topics) && topics.length === 1 ? topicOf(topics[0]) : null;
}

/// The flow in the place `id`, as the routes answer it.
function flowOf(id) {
  const c = chatOf(id);
  const setup = agent.setups[id] ?? started();
  const topic = setupTopic(id);
  return {
    profile: "alice",
    place: { chat: id },
    name: nameOf(c),
    step: setup.step,
    finished: setup.finished,
    steps: STEPS.map(([step, shown]) => ({ id: step, shown, state: setup.done[step] ?? null, current: !setup.finished && setup.step === step })),
    topic: topic ? {
      name: topic.name, description: topic.description, knowledge: topic.knowledge, skills: topic.skills, mcp: topic.mcp,
      expert: topic.expert, sources: topic.sources,
      only_takes_messages: !topic.knowledge.length && !topic.sources && !Object.keys(topic.mcp).length ? ONLY : null,
    } : null,
    brief: c.brief,
    topics: c.topics,
    rules: {
      mode: c.mode, when: c.when, off_subject: c.off_subject, off_subject_now: c.off_subject ?? (c.mode === "any-question" ? "stay-quiet" : "take-message"),
      escalation: agent.escalation ? { ...agent.escalation, shown: agent.escalation.name } : null,
      expert: topic?.expert ?? null,
    },
    status: c.status,
    options: { topics: agent.topics.map((t) => t.name), max_brief_chars: BRIEF_MAX, max_try_questions: 5 },
    shown: describe(setup),
  };
}

/// Where the stand-in listens, as /api/standin/listening answers it.
function listening() {
  const options = (ids) => ids.map((id) => ({ id, shown: id }));
  return {
    unlisted_chats: "one-on-one-and-mentions", mention_names: [], display_name: "Alice Smith",
    chats: agent.chats.map((c) => {
      const setup = agent.setups[c.id];
      return {
        ...c, removed_topics: [],
        setup: setup ? { step: setup.step, finished: setup.finished, done: setup.done, topic: setup.topic, shown: describe(setup) } : null,
        score: { shown: "0 graded of the 3 it needs", meets_bar: false, missing: ["3 graded answers"] },
      };
    }),
    teams: [],
    channels: [],
    teams_replies: { on: false, shown: "off" },
    options: {
      mode: options(["off", "mentioned", "any-question"]), when: options(["away", "always"]),
      off_subject: options(["stay-quiet", "take-message"]), status: options(["practice", "live", "paused"]),
      reactions: options(["off", "suggest", "react"]), topics: agent.topics.map((t) => t.name),
      max_brief_chars: BRIEF_MAX, max_style_chars: 200,
    },
    reactions_refused_ms: null,
  };
}

/// The stand-in, as /api/standin answers it.
function standin() {
  return {
    name: { set: null, default: "Alice Smith", default_from: "profile", profile: "alice" },
    enabled: true, active: false, inactive: [{ reason: "you aren't away" }],
    away: { setting: "auto", away: false, read: null, failing: null },
    away_message: { set: null }, model: { set: null }, agent: { set: null }, retention: { days: 30 }, digest: { daily: false },
    polls: { last_ms: null, service: false, read: [], problem: null, overdue_ms: null, hosting: null, gaps: [] },
    label: { set: null, text: "Alice's stand-in (AI)", default_text: "Alice's stand-in (AI)" },
    confidence: { label: true, post_at: 85, draft_at: 50, fresh_days: 90 },
    audience: { everyone: true, allow: [], deny: [] }, labels: { labels: [] },
    escalation: agent.escalation, limits: { per_asker_per_day: 5, chat_cooldown: "10m" },
    go_live: { least_graded: 3, share_passed: 80 },
    never: { subjects: [] }, writing: { tones: [] },
    topics: agent.topics.map((t) => ({ ...t, mode: "answer", sources: [], warning: null, only_takes_messages: null })),
    listening: listening(),
  };
}

const refused = (field, error) => ({ status: 400, body: { error, field } });

/// Saves `step` of the flow in the place `id`, going on unless `next` is false.
function saved(id, step, next) {
  const setup = (agent.setups[id] ??= started());
  setup.done[step] = "saved";
  if (next === false) Object.assign(setup, { step, finished: false });
  else goPast(setup, step);
}

/// The flow's routes, as src/ui/standin_setup.rs answers them.
async function setupRoute(step, action, body) {
  const id = body.place?.chat;
  const c = chatOf(id);
  if (!c) return refused("place", `you haven't listed the chat ${id} where it listens: add it and save, then set it up`);
  if (!step) {
    const kept = agent.setups[id];
    agent.setups[id] = !kept ? started() : kept.finished ? { ...started(), topic: kept.topic } : kept;
    return { body: flowOf(id) };
  }
  if (action === "skip") {
    const setup = (agent.setups[id] ??= started());
    setup.done[step] ??= "skipped";
    goPast(setup, step);
    return { body: flowOf(id) };
  }
  if (action === "suggest") {
    await agent.holds[id];
    if (step === "skills") {
      const topic = setupTopic(id);
      if (!topic) return refused("topic", "pick or make the place's topic first, in the Subject step: this step changes that topic");
      return {
        body: {
          ...flowOf(id),
          suggested: {
            words: ["designer", "doc", "page", "payment", "release"],
            skills: [{ name: "release-notes", description: "Writes release notes from merged changes.", words: ["release"] }],
            tools: [{ server: "docs", tool: "search_pages", description: "Searches the team's pages.", words: ["doc", "page"] }],
            mcp: { docs: ["search_pages"] },
            unlisted: [{ server: "tickets", why: "it didn't list its tools in time" }],
          },
        },
      };
    }
    return { body: { ...flowOf(id), suggested: SUGGESTED[id][step] } };
  }
  const answer = {};
  const topic = setupTopic(id);
  if (step === "subject") {
    const name = (body.topic ?? "").trim();
    if (!name) return refused("topic", NO_TOPIC);
    if ([...(body.brief ?? "").trim()].length > BRIEF_MAX) return refused("brief", `the brief is too long: at most ${BRIEF_MAX} characters`);
    if (!topicOf(name)) {
      if (!(body.about ?? "").trim()) return refused("about", "say what the topic covers, like \"The payments release: its dates and scope\"");
      agent.topics.push({ name, description: body.about.trim(), knowledge: [], skills: [], mcp: {}, expert: null, sources: 0 });
    }
    c.topics = Array.isArray(c.topics) ? [...new Set([...c.topics, name])] : [name];
    if (body.brief !== undefined) c.brief = body.brief.trim();
    (agent.setups[id] ??= started()).topic = name;
  } else if (step === "sources") {
    if (body.source) {
      if (!topic) return refused("topic", "pick or make the place's topic first, in the Subject step: this step changes that topic");
      if (body.source.link !== undefined && !/^https?:\/\//.test(body.source.link)) return refused("source.link", "give a web address that starts with https://");
      topic.sources += 1;
      agent.added.push(body.source);
      const origin = body.source.link !== undefined ? { kind: "link", url: body.source.link } : { kind: "search", query: body.source.search.query };
      answer.sources = { topic: topic.name, added: { id: topic.sources, origin } };
    }
    if (body.learn) {
      agent.learning.push(body.learn);
      answer.learning = { run: { name: nameOf(c), state: "reading", going: true, shown: "reading" } };
    }
  } else if (step === "skills") {
    if (!topic) return refused("topic", "pick or make the place's topic first, in the Subject step: this step changes that topic");
    if (JSON.stringify(body.mcp ?? {}).includes("edit_page")) return refused("mcp", CHANGES);
    topic.skills = body.skills;
    topic.mcp = body.mcp;
  } else if (step === "rules") {
    Object.assign(c, { mode: body.mode ?? c.mode, when: body.when ?? c.when });
    if ("off_subject" in body) c.off_subject = body.off_subject;
    if ("escalation" in body) agent.escalation = body.escalation;
    if ("expert" in body) topic.expert = body.expert || null;
  } else if (step === "try-it") {
    if (!/<[^>]+@[^>]+>/.test(body.asker ?? "")) return refused("asker", ASKER);
    if (!body.questions?.length) return refused("questions", "give 1 to 5 questions to try, not 0");
    answer.tried = body.questions.map((question) => ({
      question, decision: "take-message", rule: "R4", reason: "None of the place's topics has knowledge for it yet.",
      reply: "Thanks for your question: Alice is away, and I've passed it on.",
    }));
    answer.judged = { "take-message": body.questions.length };
  } else if (step === "go-live") {
    if (body.status === "live") return refused("status", LIVE_REFUSED);
    c.status = body.status ?? c.status;
  }
  saved(id, step, body.next);
  return { body: { ...flowOf(id), ...answer } };
}

/// What the agent answers `method path body`.
async function answer(method, p, body) {
  if (method === "GET" && p === "/api/standin") {
    // The Stand-in dialog's read of the stand-in waits on this promise before it answers, while
    // one is set.
    await agent.reading;
    return { body: standin() };
  }
  if (method === "GET" && p === "/api/standin/listening") return { body: listening() };
  if (method === "GET" && p.startsWith("/api/standin/chats")) {
    return { body: { chats: [{ id: DESIGN, name: "Design review", kind: "group" }, { id: LUNCH, name: "Lunch", kind: "group" }], more: false } };
  }
  if (method === "PUT" && p === "/api/standin/listening") {
    agent.chats = body.chats.map((c) => chat(c.id, c.name, c));
    return { body: listening() };
  }
  const flow = /^\/api\/standin\/setup(?:\/([a-z-]+))?(?:\/(skip|suggest))?$/.exec(p);
  if (method === "POST" && flow) return setupRoute(flow[1], flow[2], body);
  if (method === "GET" && ["/api/standin/queue", "/api/standin/digest", "/api/standin/log", "/api/standin/evals"].includes(p)) {
    return { body: p.endsWith("queue") ? { queue: [], reactions: [] } : p.endsWith("evals") ? { runs: [] } : p.endsWith("log") ? { entries: [] } : { digest: null } };
  }
  assert.fail(`no answer for ${method} ${p}`);
}

// ---------- the page ----------
const requests = [];
const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, crypto: globalThis.crypto,
  CSS: { escape: (s) => String(s) },
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    const { status = 200, body } = await answer(request.method, p, request.body);
    return { ok: status < 400, status, statusText: "", json: async () => JSON.parse(JSON.stringify(body)) };
  },
  toast: (message) => toasts.push(message),
  stamp: (ms) => new Date(ms).toISOString(),
  btoa, setTimeout, clearTimeout, console,
});
mount(index, "section", 'class="card" aria-labelledby="standin-h"');
const DIALOGS = ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog"];
for (const id of DIALOGS) mount(index, "dialog", `id="${id}"`);
const guarded = app.slice(0, app.indexOf("]) guardDialog($(id));")).split("for (const id of [").at(-1);
for (const id of DIALOGS) {
  assert.ok(guarded.includes(`"#${id}"`), `app.js guards #${id}`);
  sandbox.guardDialog($(`#${id}`));
}
for (const file of ["standin.js", "standin-setup.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const S = vm.runInContext(`({ standinState, standinSetup, standinFillListening, standinFillRules, selectStandinTab,
  renderStandinFound })`, sandbox);

// ---------- helpers ----------
const flowDialog = () => $("#standin-setup-dialog");
const clean = (text) => text.replace(/\s+/g, " ").trim();
/// The text of `n` as a screen reader reads it out: its elements' texts apart.
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const textOf = (sel) => words($(sel));
const said = () => textOf("#standin-setup-announce");
const heading = () => textOf("#standin-setup-step-h");
/// The requests sent since `from`, with what they sent.
const sentSince = (from) => requests.slice(from).map((r) => [r.method, r.path, r.body]);
/// The steps as the flow's list shows them: each one's words.
const stepsShown = () => document.querySelectorAll("#standin-setup-steps li").map(words);
/// The step the list marks as the one it is on.
const current = () => document.querySelectorAll("#standin-setup-steps li").filter((li) => li.getAttribute("aria-current") === "step").map(words);

/// Types `value` into `sel`, as the browser does.
async function type(sel, value) {
  $(sel).value = value;
  await fire($(sel), "input");
}

/// Picks `value` of the select `sel`, which must offer it.
async function choose(sel, value) {
  assert.ok($(sel).querySelectorAll("option").some((o) => o.value === value), `${sel} offers ${value}`);
  $(sel).value = value;
  await fire($(sel), "change");
}

/// Picks the radio `value` of the group `name`.
async function pick(name, value) {
  const radios = document.querySelectorAll(`input[name="${name}"]`);
  for (const radio of radios) radio.checked = radio.value === value;
  const chosen = radios.find((radio) => radio.value === value);
  assert.ok(chosen, `${name} offers ${value}`);
  await fire(chosen, "change");
}

/// The place's row in Places, by its name.
const rowOf = (name) => document.querySelectorAll("#standin-listened-list li.standin-entry")
  .find((li) => words(li.querySelector(".standin-entry-head")) === name);
/// The button that opens the flow in the row of `name`.
const setupOf = (name) => rowOf(name)?.querySelector("button.standin-setup-open") ?? null;

/// Saves the step shown with the main button, which says `busy` and is off while it sends.
async function save(busy = "Saving…") {
  const done = fire($("#standin-setup-form"), "submit");
  assert.equal($("#standin-setup-submit").textContent, busy);
  const held = (b) => b.getAttribute("aria-disabled") === "true" && !b.disabled;
  assert.ok(held($("#standin-setup-submit")) && held($("#standin-setup-skip")), "its buttons are held, keeping focus, while it sends (#2670)");
  await done;
}

/// Leaves the flow with `how` (Cancel, or Escape), waiting for the dialog to read the stand-in
/// again.
async function leave(how = "cancel") {
  if (how === "escape") await fire(document.activeElement, "keydown", { key: "Escape" });
  else await fire($("#standin-setup-cancel"), "click");
  assert.ok(!flowDialog().open, "the flow closed");
  await S.standinSetup.closing;
}

/// The Stand-in dialog on Where it listens, as the agent has it, the flow closed.
async function reset() {
  if (flowDialog().open) await leave();
  fresh();
  requests.length = 0;
  toasts.length = 0;
  S.standinState.info = standin();
  S.standinState.found = null;
  S.standinFillListening();
  S.standinFillRules();
  S.renderStandinFound();
  S.selectStandinTab("listening");
  if (!$("#standin-dialog").open) $("#standin-dialog").showModal();
}

/// Opens the flow in the place `name`'s row, from its button.
async function openFlow(name) {
  const button = setupOf(name);
  assert.ok(button, `${name}'s row offers to set up answering there`);
  button.focus();
  await fire(button, "click");
  assert.ok(flowDialog().open, "the flow opened");
}

// ---------- accessibility ----------
const controls = 'button, input:not([type="hidden"]), select, textarea, a[href], summary';
const desc = (n) => (n.id ? `#${n.id}` : `${n.localName}.${n.className} ${clean(n.textContent).slice(0, 40)}`);

function visible(n) {
  for (let at = n; at?.localName; at = at.parentNode) {
    if (at.hidden || (at.localName === "dialog" && !at.open)) return false;
  }
  return true;
}

/// The keyboard's stops in `root`, in order: a radio group is one stop.
function stops(root) {
  return root.querySelectorAll(`${controls}, [tabindex]`).filter((n) => {
    if (!visible(n) || n.disabled || n.getAttribute("tabindex") === "-1") return false;
    if (!n.matches('input[type="radio"][name]')) return true;
    const group = root.querySelectorAll('input[type="radio"][name]').filter((r) => r.getAttribute("name") === n.getAttribute("name") && visible(r));
    return n === (group.find((r) => r.checked) ?? group[0]);
  });
}

/// The nodes the ARIA attribute `attr` of `n` names, each there.
function refs(n, attr) {
  return (n.getAttribute(attr) ?? "").split(/\s+/).filter(Boolean).map((id) => {
    const target = document.getElementById(id);
    assert.ok(target, `${desc(n)}: ${attr} points at missing #${id}`);
    return target;
  });
}

/// The accessible name of `n`, as a screen reader gives it.
function accessibleName(n) {
  const label = refs(n, "aria-labelledby").map(words).join(" ") || n.getAttribute("aria-label");
  if (label) return clean(label);
  if (n.localName === "fieldset") return words(n.querySelector("legend"));
  const labels = document.querySelectorAll("label").filter((l) => (l.hasAttribute("for") ? l.getAttribute("for") === n.id : l.querySelector(controls) === n));
  return clean(labels.map(words).join(" ")) || (n.matches("button, summary, a[href]") ? words(n) : "");
}

/// The flow's dialog as a screen reader and the keyboard meet it: named, each control and group
/// named, each field and group tied to where its refusal shows (an alert), lists exposed as
/// lists, no ID twice, no stop out of order; the keyboard's stops, in order.
function audit() {
  const root = flowDialog();
  assert.ok(visible(root));
  assert.equal(accessibleName(root), textOf("#standin-setup-h"), "the dialog is named by its heading");
  const nodes = [root, ...root.querySelectorAll("*")].filter(visible);
  const ids = nodes.map((n) => n.id).filter(Boolean);
  assert.equal(new Set(ids).size, ids.length, "no visible ID twice");
  for (const n of nodes) {
    refs(n, "aria-describedby");
    if (n.matches(`${controls}, fieldset`)) assert.ok(accessibleName(n), `no name for ${desc(n)}`);
    assert.ok(Number(n.getAttribute("tabindex") ?? 0) <= 0, `${desc(n)} jumps the keyboard order`);
    if (n.matches('input[type="text"], textarea, select, fieldset[id]')) {
      assert.ok(refs(n, "aria-describedby").some((p) => p.id === `${n.id}-error` && p.getAttribute("role") === "alert"),
        `${desc(n)} must be described by its error`);
    }
    if (n.matches("ol, ul")) {
      assert.equal(n.getAttribute("role"), "list", `${desc(n)} must expose a list`);
      for (const item of n.children) assert.equal(item.localName, "li", desc(item));
    }
  }
  const order = stops(root);
  const last = ["standin-setup-skip", "standin-setup-cancel", "standin-setup-submit"].filter((id) => visible($(`#${id}`)));
  assert.deepEqual(order.slice(-last.length).map((n) => n.id), last, "the step's fields, then Skip this step, Cancel and its main button");
  return order;
}

// ---------- the cases ----------

test("Set up answering here after Add saves the place, then each step saves what it sets as its tab would", async () => {
  await reset();
  // Search finds the chats; Add lists Design review, saving nothing yet.
  await fire($("#standin-find-form"), "submit");
  await fire($('button[aria-label="Add Design review"]'), "click");
  assert.deepEqual(agent.chats.map((c) => c.name), ["Lunch"], "Add saves nothing");
  const open = setupOf("Design review");
  assert.equal(open.textContent, "Set up answering here");
  assert.equal(open.getAttribute("aria-label"), "Set up answering here: Design review");
  assert.ok(open.closest(".standin-place-row"), "it is in the place's row");

  // It saves Where it listens first, then opens the flow there, at Subject.
  let from = requests.length;
  await openFlow("Design review");
  const place = { chat: DESIGN };
  const listed = sentSince(from);
  assert.deepEqual(listed.map(([method, p]) => `${method} ${p}`),
    ["PUT /api/standin/listening", "POST /api/standin/setup", "POST /api/standin/setup/subject/suggest"]);
  assert.deepEqual(listed[0][2].chats.map((c) => c.id), [LUNCH, DESIGN]);
  assert.deepEqual(listed[1][2], { place });
  assert.deepEqual(agent.chats.map((c) => c.name), ["Lunch", "Design review"]);
  assert.ok(toasts.includes("Where it listens saved"));
  assert.equal(textOf("#standin-setup-h"), "Set up answering in the group chat \"Design review\"");
  assert.equal(heading(), "Step 1 of 6: Subject");

  // Subject: the suggested subject goes into the brief, edited there; a new topic is made with
  // no knowledge and no sources.
  await fire($("#standin-setup-use"), "click");
  assert.equal($("#standin-setup-brief").value, SUGGESTED[DESIGN].subject.subject);
  const brief = "Designers ask when the payments release ships and where its docs are.";
  await type("#standin-setup-brief", brief);
  assert.equal($("#standin-setup-topic").value, "", "a place without a topic makes one");
  await type("#standin-setup-topic-name", "release-faq");
  await type("#standin-setup-about", "The payments release: its dates and scope");
  from = requests.length;
  await save();
  assert.deepEqual(sentSince(from)[0], ["POST", "/api/standin/setup/subject",
    { place, brief, topic: "release-faq", about: "The payments release: its dates and scope" }]);
  const made = topicOf("release-faq");
  assert.deepEqual([made.knowledge, made.sources], [[], 0], "made with no knowledge and no sources");
  assert.deepEqual([chatOf(DESIGN).brief, chatOf(DESIGN).topics], [brief, ["release-faq"]]);
  assert.equal(heading(), "Step 2 of 6: Sources");
  assert.equal(said(), "Subject saved. Step 2 of 6: Sources.");
  assert.equal(textOf("#standin-setup-topic-now"),
    `The topic release-faq: no knowledge, no sources. ${ONLY.charAt(0).toUpperCase()}${ONLY.slice(1)}.`);

  // Sources: Add source adds a link and stays; Save and continue starts learning from the place.
  await pick("standin-setup-source-kind", "link");
  assert.ok($("#standin-setup-file").closest(".standin-setup-kind").hidden && !$("#standin-setup-link").closest(".standin-setup-kind").hidden);
  await type("#standin-setup-link", "https://contoso.sharepoint.com/sites/payments/release.md");
  from = requests.length;
  await fire($("#standin-setup-add"), "click");
  assert.deepEqual(sentSince(from), [["POST", "/api/standin/setup/sources",
    { place, source: { link: "https://contoso.sharepoint.com/sites/payments/release.md", weekly: false }, next: false }]]);
  assert.equal(heading(), "Step 2 of 6: Sources", "Add source stays at the step");
  assert.equal(textOf("#standin-setup-topic-now"), "The topic release-faq: no knowledge, 1 source.");
  assert.equal(said(), "https://contoso.sharepoint.com/sites/payments/release.md added to release-faq.");
  assert.equal($("#standin-setup-link").value, "", "what was added is cleared");
  await pick("standin-setup-source-kind", "learn");
  assert.equal($("#standin-setup-add").textContent, "Start learning");
  await pick("standin-setup-days", "7");
  await type("#standin-setup-experts", "megan@contoso.com");
  from = requests.length;
  await save();
  assert.deepEqual(sentSince(from)[0][2], { place, learn: { days: 7, experts: ["megan@contoso.com"] } });
  assert.equal(heading(), "Step 3 of 6: Skills and read-only tools");

  // Skills and read-only tools: those suggested, ticked, saved to the topic.
  from = requests.length;
  await save();
  assert.deepEqual(sentSince(from)[0][2], { place, skills: ["release-notes"], mcp: { docs: ["search_pages"] } });
  assert.deepEqual([made.skills, made.mcp], [["release-notes"], { docs: ["search_pages"] }]);
  assert.equal(heading(), "Step 4 of 6: Rules");

  // Rules: the mode and when as Where it listens sets them, off-subject left to its default,
  // the escalation contact and the topic's expert.
  await choose("#standin-setup-mode", "any-question");
  assert.equal($("#standin-setup-off-subject").value, "stay-quiet", "off-subject follows the mode until picked");
  await choose("#standin-setup-when", "always");
  await type("#standin-setup-esc-name", "Megan Bowen");
  await type("#standin-setup-expert", "Sam Lee");
  from = requests.length;
  await save();
  assert.deepEqual(sentSince(from)[0][2],
    { place, mode: "any-question", when: "always", escalation: { name: "Megan Bowen", teams_user: null }, expert: "Sam Lee" });
  assert.deepEqual([chatOf(DESIGN).mode, chatOf(DESIGN).when, chatOf(DESIGN).off_subject, agent.escalation.name, made.expert],
    ["any-question", "always", null, "Megan Bowen", "Sam Lee"]);
  assert.equal(heading(), "Step 5 of 6: Try it");

  // Try it: the suggested questions, judged in a batch, staying at the step; Continue goes on.
  await type("#standin-setup-asker", "Adele Vance <adele@contoso.com>");
  from = requests.length;
  await save("Trying…");
  const questions = SUGGESTED[DESIGN]["try-it"].questions;
  assert.deepEqual(sentSince(from)[0][2], { place, asker: "Adele Vance <adele@contoso.com>", questions, next: false });
  assert.equal(heading(), "Step 5 of 6: Try it");
  const trials = document.querySelectorAll("#standin-setup-tried li");
  assert.equal(trials.length, 5);
  assert.equal(words(trials[0].querySelector(".standin-setup-asked")), questions[0]);
  assert.ok(words(trials[0]).includes("Takes a message"));
  assert.equal(said(), "Tried 5 questions: Takes a message: 5. Continue goes on.");
  assert.equal($("#standin-setup-submit").textContent, "Continue");
  from = requests.length;
  await save("Continuing…");
  assert.deepEqual(sentSince(from), [["POST", "/api/standin/setup/try-it/skip", { place }]]);
  assert.equal(agent.setups[DESIGN].done["try-it"], "saved", "the step tried stays saved");
  assert.equal(said(), "Try it saved. Step 6 of 6: Practice, then go live.");

  // Practice, then go live: going live is refused next to the status, in the server's words;
  // practice saves and finishes the flow.
  await pick("standin-setup-place-status", "live");
  await save();
  assert.equal($("#standin-setup-place-status-error").textContent, LIVE_REFUSED);
  assert.equal(chatOf(DESIGN).status, "practice");
  await pick("standin-setup-place-status", "practice");
  await save();
  assert.equal(heading(), "All steps done");
  assert.equal(said(), "Practice, then go live saved. Set-up finished in the group chat \"Design review\".");
  assert.equal($("#standin-setup-submit").textContent, "Done");
  assert.ok($("#standin-setup-skip").hidden);

  // Done closes it; the tab reads the stand-in again, and the row says the flow finished.
  await fire($("#standin-setup-form"), "submit");
  await S.standinSetup.closing;
  assert.ok(!flowDialog().open);
  assert.equal(document.activeElement, setupOf("Design review"));
  assert.equal(words(rowOf("Design review").querySelector(".standin-setup-progress")),
    "Set-up finished (Subject saved, Sources saved, Skills and read-only tools saved, Rules saved, Try it saved, Practice, then go live saved).");
  assert.deepEqual(S.standinState.info.topics.map((t) => t.name), ["onboarding", "release-faq"], "the Topics tab has the topic made");
});

test("Left at a step, the flow reopens from the place's row at the step where it was left", async () => {
  await reset();
  await openFlow("Lunch");
  assert.deepEqual(sentSince(0).map(([method, p]) => `${method} ${p}`), ["POST /api/standin/setup", "POST /api/standin/setup/subject/suggest"],
    "with nothing unsaved, it saves nothing first");
  await choose("#standin-setup-topic", "onboarding");
  assert.ok($("#standin-setup-new-topic").hidden, "a topic the stand-in has needs no name");
  await save();
  assert.equal(heading(), "Step 2 of 6: Sources");

  // Cancel leaves it there: focus goes back to the row, which says where it was left.
  await leave();
  const again = setupOf("Lunch");
  assert.equal(document.activeElement, again);
  assert.equal(again.textContent, "Continue set-up");
  assert.equal(again.getAttribute("aria-label"), "Continue set-up: Lunch");
  const note = rowOf("Lunch").querySelector(".standin-setup-progress");
  assert.equal(words(note), "Set-up at Sources (Subject saved).");
  assert.ok(again.getAttribute("aria-describedby").split(" ").includes(note.id), "the button says where it was left");

  // The row reopens it at Sources, with what Subject saved.
  const from = requests.length;
  await openFlow("Lunch");
  assert.deepEqual(sentSince(from), [["POST", "/api/standin/setup", { place: { chat: LUNCH } }]]);
  assert.equal(heading(), "Step 2 of 6: Sources");
  assert.deepEqual(current(), ["Sources Now"]);
  assert.deepEqual(stepsShown(), ["Subject Saved", "Sources Now", "Skills and read-only tools", "Rules", "Try it", "Practice, then go live"]);
  assert.equal(textOf("#standin-setup-topic-now"), "The topic onboarding: knowledge onboarding, no sources.");

  // Escape leaves it too, at the step it is on.
  await save();
  assert.equal(heading(), "Step 3 of 6: Skills and read-only tools");
  await leave("escape");
  assert.equal(words(rowOf("Lunch").querySelector(".standin-setup-progress")), "Set-up at Skills and read-only tools (Subject saved, Sources saved).");
  await openFlow("Lunch");
  assert.equal(heading(), "Step 3 of 6: Skills and read-only tools");
});

test("Done gives the focus back to a row that already says the flow finished, under a note ID of its place's own", async () => {
  await reset();
  await openFlow("Lunch");
  for (let step = 0; step < STEPS.length; step += 1) await fire($("#standin-setup-skip"), "click");
  assert.equal(heading(), "All steps done");
  let reread;
  agent.reading = new Promise((resolve) => { reread = resolve; });

  // As the focus lands, before the stand-in is read again, the row says where the flow is.
  await fire($("#standin-setup-form"), "submit");
  assert.ok(!flowDialog().open, "Done closed the flow");
  const row = setupOf("Lunch");
  assert.equal(document.activeElement, row);
  const [note] = refs(row, "aria-describedby");
  const skipped = STEPS.map(([, shown]) => `${shown} skipped`).join(", ");
  assert.equal(words(note), `Set-up finished (${skipped}).`);

  // Read again with a place listed before it, the row is drawn at another index, and its note
  // keeps its ID.
  agent.chats.unshift(chat(DESIGN, "Design review"));
  reread();
  await S.standinSetup.closing;
  assert.equal(document.activeElement, setupOf("Lunch"));
  assert.equal(setupOf("Lunch").getAttribute("aria-describedby"), note.id);
  assert.equal(words(refs(setupOf("Lunch"), "aria-describedby")[0]), `Set-up finished (${skipped}).`);
  assert.equal(document.querySelectorAll("#standin-listened-list li.standin-entry").indexOf(rowOf("Lunch")), 1);
});

test("However the flow closes, the focus the browser gives back lands on a row that already says where the flow is", async () => {
  const skipped = (n) => STEPS.slice(0, n).map(([, shown]) => `${shown} skipped`).join(", ");
  for (const how of ["cancel", "escape", "done"]) {
    await reset();
    const opener = setupOf("Lunch");
    await openFlow("Lunch");
    const steps = how === "done" ? STEPS.length : 1;
    for (let step = 0; step < steps; step += 1) await fire($("#standin-setup-skip"), "click");
    // As the browser closes a modal dialog: the focus goes back to what had it as it opened,
    // if that is still in the page, before the dialog's close event fires.
    const dialog = flowDialog();
    const focus = Element.prototype.focus;
    let first = null;
    Element.prototype.focus = function () {
      if (!first && !dialog.open) first = { at: this, says: refs(this, "aria-describedby").map(words).join(" ") };
      return focus.call(this);
    };
    dialog.close = function (...args) {
      if (this.open) {
        this.removeAttribute("open");
        if (opener.isConnected) opener.focus();
      }
      return Object.getPrototypeOf(this).close.apply(this, args);
    };
    try {
      if (how === "done") {
        await fire($("#standin-setup-form"), "submit");
        await S.standinSetup.closing;
      } else {
        await leave(how);
      }
    } finally {
      Element.prototype.focus = focus;
      delete dialog.close;
    }
    assert.equal(first?.at, opener, `${how}: the focus goes back to the button that opened the flow`);
    assert.equal(first.says, how === "done" ? `Set-up finished (${skipped(STEPS.length)}).` : `Set-up at ${STEPS[1][1]} (${skipped(1)}).`,
      `${how}: as the focus lands, the row says where the flow is`);
  }
});

test("Skip skips a step, leaving what it sets as it is, and the flow goes on", async () => {
  await reset();
  const before = JSON.stringify(agent.chats);
  await openFlow("Lunch");
  let from = requests.length;
  await fire($("#standin-setup-skip"), "click");
  assert.deepEqual(sentSince(from), [["POST", "/api/standin/setup/subject/skip", { place: { chat: LUNCH } }]]);
  assert.equal(heading(), "Step 2 of 6: Sources");
  assert.equal(said(), "Subject skipped. Step 2 of 6: Sources.");
  assert.deepEqual(stepsShown().slice(0, 2), ["Subject Skipped", "Sources Now"]);
  assert.equal(JSON.stringify(agent.chats), before, "skipping changed nothing");
  for (const [step, next] of [["sources", "Step 3 of 6"], ["skills", "Step 4 of 6"], ["rules", "Step 5 of 6"], ["try-it", "Step 6 of 6"]]) {
    from = requests.length;
    await fire($("#standin-setup-skip"), "click");
    assert.equal(sentSince(from)[0][1], `/api/standin/setup/${step}/skip`);
    assert.ok(heading().startsWith(next), heading());
  }
  await fire($("#standin-setup-skip"), "click");
  assert.equal(heading(), "All steps done");
  assert.ok($("#standin-setup-skip").hidden, "nothing is left to skip");
  assert.equal(words($("#standin-setup-body ul")), "Subject: skipped Sources: skipped Skills and read-only tools: skipped Rules: skipped Try it: skipped Practice, then go live: skipped");
  assert.equal(JSON.stringify(agent.chats), before, "skipping every step changed nothing");
  assert.equal(agent.escalation, null);
});

test("The flow shows only the suggestions of the place it was opened from", async () => {
  await reset();
  agent.chats.unshift(chat(DESIGN, "Design review"));
  S.standinState.info = standin();
  S.standinFillListening();
  // Design review's suggestion is slow: the flow is left, then opened in Lunch, before it comes.
  let release;
  agent.holds[DESIGN] = new Promise((resolve) => {
    release = resolve;
  });
  const button = setupOf("Design review");
  button.focus();
  const opening = fire(button, "click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(flowDialog().open);
  assert.equal(textOf("#standin-setup-suggested"), "Reading the questions asked here in the last 30 days, through Work IQ…");
  await leave();
  await openFlow("Lunch");
  const lunch = SUGGESTED[LUNCH].subject.subject;
  assert.equal(textOf("#standin-setup-suggestion"), lunch);
  release();
  await opening;
  assert.equal(textOf("#standin-setup-suggestion"), lunch, "Design review's late answer doesn't show in Lunch's flow");
  assert.ok(!textOf("#standin-setup-dialog").includes("payments release"), "nothing from Design review shows");
  // Each request asked for its own place's suggestions only.
  const asked = requests.filter((r) => r.path.endsWith("/suggest")).map((r) => r.body.place.chat);
  assert.deepEqual(asked, [DESIGN, LUNCH]);
  // Try it, later, suggests Lunch's questions, read for Lunch.
  for (let i = 0; i < 4; i += 1) await fire($("#standin-setup-skip"), "click");
  assert.equal(heading(), "Step 5 of 6: Try it");
  assert.deepEqual(requests.at(-1), { method: "POST", path: "/api/standin/setup/try-it/suggest", body: { place: { chat: LUNCH } } });
  assert.deepEqual(document.querySelectorAll("#standin-setup-questions input").map((input) => input.value),
    ["Is the canteen open today?", "", "", "", ""]);

  // Opened again in Design review, it reads Design review's, not the ones read for Lunch.
  await leave();
  agent.holds = {};
  const from = requests.length;
  await openFlow("Design review");
  assert.deepEqual(sentSince(from).at(-1), ["POST", "/api/standin/setup/subject/suggest", { place: { chat: DESIGN } }]);
  assert.equal(textOf("#standin-setup-suggestion"), SUGGESTED[DESIGN].subject.subject);
});

test("The flow can be used with the keyboard and a screen reader: names, focus on each step, announcements", async () => {
  await reset();
  agent.chats.unshift(chat(DESIGN, "Design review"));
  S.standinState.info = standin();
  S.standinFillListening();
  await openFlow("Design review");
  // Focus moves into the dialog, to the step's heading, which the status line says too.
  assert.equal(document.activeElement, $("#standin-setup-step-h"));
  assert.equal($("#standin-setup-step-h").getAttribute("tabindex"), "-1");
  assert.equal(said(), "Suggested subject: Design review: questions about payments release ship, design docs pages and backup IC.");
  assert.equal($("#standin-setup-announce").getAttribute("role"), "status");
  assert.equal(accessibleName($("#standin-setup-steps")), "Steps");
  assert.deepEqual(current(), ["Subject Now"]);
  const order = audit();
  const ids = (list) => list.map((n) => n.id).filter(Boolean);
  assert.deepEqual(ids(order).slice(0, 4), ["standin-setup-use", "standin-setup-suggest", "standin-setup-brief", "standin-setup-topic"]);
  assert.equal(accessibleName($("#standin-setup-use")), "Use in the brief");
  // Suggest again keeps the focus in its box while it reads, then on Suggest again.
  $("#standin-setup-suggest").focus();
  const again = fire($("#standin-setup-suggest"), "click");
  assert.equal(document.activeElement, $("#standin-setup-suggested").closest("section"), "focus stays in the box while it reads");
  await again;
  assert.equal(document.activeElement, $("#standin-setup-suggest"));

  // A refusal shows next to its field, in the server's words, which gets the focus.
  await save();
  assert.equal($("#standin-setup-topic-name-error").textContent, NO_TOPIC);
  assert.equal($("#standin-setup-topic-name-error").getAttribute("role"), "alert");
  assert.equal($("#standin-setup-topic-name").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#standin-setup-topic-name"));
  await type("#standin-setup-topic-name", "release-faq");
  await type("#standin-setup-about", "The payments release");
  await save();

  // Each step, in turn: focus on its heading, the status line saying where it is, every
  // control named and tied to its refusal, Skip this step, Cancel and the main button last.
  const expected = [
    ["Step 2 of 6: Sources", "Subject saved. Step 2 of 6: Sources."],
    ["Step 3 of 6: Skills and read-only tools", "2 skills and tools suggested for the subject, ticked."],
    ["Step 4 of 6: Rules", "Skills and read-only tools saved. Step 4 of 6: Rules."],
  ];
  for (const [title, words2] of expected) {
    assert.equal(heading(), title);
    assert.equal(document.activeElement, $("#standin-setup-step-h"), `focus moves to ${title}`);
    assert.equal(said(), words2);
    audit();
    await save();
  }
  // Try it says what it suggested once it came, then why an asker is refused, then how the
  // questions went.
  assert.equal(heading(), "Step 5 of 6: Try it");
  assert.equal(document.activeElement, $("#standin-setup-step-h"));
  assert.equal(said(), "5 questions suggested to try.");
  audit();
  await type("#standin-setup-asker", "Adele Vance");
  await save("Trying…");
  assert.equal($("#standin-setup-asker-error").textContent, ASKER);
  assert.equal(document.activeElement, $("#standin-setup-asker"));
  await type("#standin-setup-asker", "Adele Vance <adele@contoso.com>");
  await save("Trying…");
  assert.equal(said(), "Tried 5 questions: Takes a message: 5. Continue goes on.");
  audit();
  await save("Continuing…");
  assert.equal(heading(), "Step 6 of 6: Practice, then go live");
  assert.equal(document.activeElement, $("#standin-setup-step-h"));
  const statuses = document.querySelectorAll('input[name="standin-setup-place-status"]');
  assert.deepEqual(statuses.map((radio) => accessibleName(radio).split(":")[0]), ["Practice", "Go live", "Paused"]);
  audit();
  await pick("standin-setup-place-status", "live");
  await save();
  assert.equal($("#standin-setup-place-status-error").textContent, LIVE_REFUSED);
  assert.ok(statuses.every((radio) => radio.getAttribute("aria-invalid") === "true"));
  assert.equal(document.activeElement, statuses.find((radio) => radio.checked), "focus goes to the status picked");

  // Escape asks before it goes with the refused choice (guardDialog): Keep editing has the focus
  // and goes back to the status picked; Discard leaves the flow, giving focus back to its place's
  // row.
  const confirm = $("#confirm-dialog");
  const escape = async () => {
    await fire(document.activeElement, "keydown", { key: "Escape" });
    assert.ok(confirm.open, "it asks first");
    assert.equal($("#confirm-h").textContent, "Discard your changes?");
    assert.equal($("#confirm-ok").textContent, "Discard");
    assert.equal(document.activeElement, $("#confirm-cancel"), "it opens on Keep editing");
  };
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  await escape();
  assert.equal($("#confirm-cancel").textContent, "Keep editing");
  confirm.close();
  await settle();
  assert.ok(flowDialog().open, "Keep editing keeps the flow");
  assert.equal(document.activeElement, statuses.find((radio) => radio.checked), "Keep editing goes back to the status picked");
  await escape();
  confirm.returnValue = "ok";
  confirm.close();
  await settle();
  assert.ok(!flowDialog().open, "the flow closed");
  await S.standinSetup.closing;
  assert.equal(document.activeElement, setupOf("Design review"));
  assert.equal(words(rowOf("Design review").querySelector(".standin-setup-progress")),
    "Set-up at Practice, then go live (Subject saved, Sources saved, Skills and read-only tools saved, Rules saved, Try it saved).");
});

test("Each step shows its suggestions: the subject, the skills and read-only tools, and five questions to try", async () => {
  await reset();
  agent.chats.unshift(chat(DESIGN, "Design review"));
  S.standinState.info = standin();
  S.standinFillListening();
  await openFlow("Design review");
  // Subject: the subject, what the questions ask about most, and what the read did.
  const subject = SUGGESTED[DESIGN].subject;
  assert.equal(textOf("#standin-setup-suggested-h"), "Suggested subject");
  assert.equal(textOf("#standin-setup-suggestion"), subject.subject);
  assert.deepEqual(document.querySelectorAll("#standin-setup-suggested li").map(words),
    ["payments release ship: 2 questions", "design docs pages: 1 question", "backup IC: 1 question"]);
  assert.ok(textOf("#standin-setup-suggested").includes(`${subject.read.shown}. Nothing it read is kept.`));
  // What is typed in the brief stays: the subject joins it.
  await type("#standin-setup-brief", "Designers ask here.");
  await fire($("#standin-setup-use"), "click");
  assert.equal($("#standin-setup-brief").value, `Designers ask here.\n${subject.subject}`);
  assert.equal(document.activeElement, $("#standin-setup-brief"));
  assert.equal(textOf("#standin-setup-brief-count"), `${[...`Designers ask here.\n${subject.subject}`].length} of 1,000 characters`);
  await type("#standin-setup-topic-name", "release-faq");
  await type("#standin-setup-about", "The payments release");
  await save();
  await fire($("#standin-setup-skip"), "click");

  // Skills and read-only tools: the subject's words, the skill and the tool that only reads,
  // ticked; a server that didn't list its tools says so.
  assert.equal(heading(), "Step 3 of 6: Skills and read-only tools");
  assert.deepEqual(requests.at(-1), { method: "POST", path: "/api/standin/setup/skills/suggest", body: { place: { chat: DESIGN } } });
  assert.ok(textOf("#standin-setup-suggested").startsWith("The subject's words: designer, doc, page, payment, release."));
  assert.ok(textOf("#standin-setup-suggested").includes("tickets didn't list its tools: it didn't list its tools in time"));
  const ticked = (sel) => document.querySelectorAll(sel).map((box) => [box.value, box.checked]);
  assert.deepEqual(ticked("#standin-setup-skills-list input"), [["release-notes", true]]);
  assert.deepEqual(ticked("#standin-setup-tools-list input"), [["search_pages", true]]);
  assert.equal(words(document.querySelector("#standin-setup-tools-list label")), "search_pages (docs) Shares doc, page. Searches the team's pages.");
  assert.equal(said(), "2 skills and tools suggested for the subject, ticked.");
  // One unticked stays unticked when it suggests again.
  $("#standin-setup-tools-list input").checked = false;
  await fire($("#standin-setup-suggest"), "click");
  assert.deepEqual(ticked("#standin-setup-tools-list input"), [["search_pages", false]]);
  const from = requests.length;
  await save();
  assert.deepEqual(sentSince(from)[0][2], { place: { chat: DESIGN }, skills: ["release-notes"], mcp: {} });
  await fire($("#standin-setup-skip"), "click");

  // Try it: five of the place's recent questions, filled in; a question typed stays when it
  // suggests again.
  assert.equal(heading(), "Step 5 of 6: Try it");
  const questions = SUGGESTED[DESIGN]["try-it"].questions;
  const boxes = () => document.querySelectorAll("#standin-setup-questions input").map((input) => input.value);
  assert.deepEqual(boxes(), questions);
  assert.equal(said(), "5 questions suggested to try.");
  assert.ok(textOf("#standin-setup-suggested").startsWith("5 questions filled in below."));
  await type("#standin-setup-question-1", "Where is the design system?");
  await fire($("#standin-setup-suggest"), "click");
  assert.deepEqual(boxes(), [questions[0], "Where is the design system?", questions[1], questions[2], questions[3]]);
});
