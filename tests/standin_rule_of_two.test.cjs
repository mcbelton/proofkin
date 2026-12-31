// Cases for the Rule of Two in the stand-in's live replies (ui/standin.js, #2709), run by
// tests/ui.rs. The Stand-in card and its dialog load from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs), ui/standin.js and
// ui/inbox.js, whose handler chips (#2668) show the legs. The stand-in is as GET /api/standin
// answers it, and its queue as GET /api/standin/queue does, with a draft the Rule of Two held:
// its `held_by` as src/standin/log.rs keeps it (the reason, the topic and its MCP servers).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="card" aria-labelledby="standin-h"');
for (const id of ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog"]) {
  mount(index, "dialog", `id="${id}"`);
}

const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console,
  CSS: { escape: (s) => String(s) },
  api: async (p) => assert.fail(`no request was expected: ${p}`),
  toast: () => {},
  stamp: (ms) => `at ${ms}`,
});
for (const file of ["standin.js", "inbox.js"]) vm.runInContext(read(file), sandbox, { filename: file });
const S = vm.runInContext("({ standinState, standinFillListening, renderStandinTopics, renderStandinQueue })", sandbox);

// ---------- what the stand-in has ----------
const TEAM = "19:team@thread.tacv2";
const options = (ids) => ids.map((id) => ({ id, shown: id }));
const score = { shown: "3 graded of the 3 it needs", meets_bar: true, missing: [] };
/// A topic as /api/standin gives it.
const topic = (name, mcp) => ({
  name, mode: "answer", description: "", knowledge: [name], skills: [], mcp, expert: null, sources: [], warning: null,
  only_takes_messages: null,
});
/// A place's answering settings, as /api/standin/listening gives them.
const answers = (fields) => ({
  topics: null, off_subject: null, brief: "", post_at: null, draft_at: null, tone: null, style: "", reactions: null,
  status: "practice", removed_topics: [], score, ...fields,
});
const chat = (id, name, fields) => ({ id, name, kind: "group", mode: "mentioned", when: "away", ...answers(fields) });
const info = {
  name: { set: null, default: "Alice Smith", default_from: "profile", profile: "alice" },
  enabled: true, active: false, inactive: [{ reason: "you aren't away" }],
  away: { setting: "auto", away: false, read: null, failing: null },
  away_message: { set: null }, model: { set: null }, agent: { set: null }, retention: { days: 30 }, digest: { daily: false },
  polls: { last_ms: null, service: false, read: [], problem: null, overdue_ms: null, hosting: null, gaps: [] },
  label: { set: null, text: "Alice's stand-in (AI)", default_text: "Alice's stand-in (AI)" },
  audience: { everyone: true, allow: [], deny: [] }, labels: { labels: [] },
  escalation: null, limits: { per_asker_per_day: 5, chat_cooldown: "10m" },
  go_live: { least_graded: 3, share_passed: 80 },
  never: { subjects: [] }, writing: { tones: [] },
  topics: [
    topic("release", { docs: ["search_pages", "read_page"], tickets: ["find"] }), topic("onboarding", {}),
    { ...topic("hr", { hr: ["lookup"] }), mode: "take-message" },
  ],
  confidence: { label: true, post_at: 85, draft_at: 50, fresh_days: 90 },
  listening: {
    unlisted_chats: "one-on-one-and-mentions", mention_names: [], display_name: "Alice Smith",
    chats: [
      chat("19:design@thread.v2", "Design review", { status: "live" }),
      chat("19:lunch@thread.v2", "Lunch", { topics: ["release"] }),
      chat("19:help@thread.v2", "Help", { status: "live", topics: ["onboarding"] }),
    ],
    teams: [{ id: TEAM, name: "Platform", mode: "mentioned", when: "away", ...answers({ topics: ["release"] }) }],
    channels: [{
      team: "Platform", team_id: TEAM, channel: "General", channel_id: "19:general@thread.tacv2", mode: "mentioned", when: "away",
      ...answers({ status: "live" }),
    }],
    teams_replies: { on: true, shown: "on" },
    options: {
      mode: options(["off", "mentioned", "any-question"]), when: options(["away", "always"]),
      off_subject: options(["stay-quiet", "take-message"]), status: options(["practice", "live", "paused"]),
      reactions: options(["off", "suggest", "react"]), topics: ["release", "onboarding", "hr"],
      max_brief_chars: 1000, max_style_chars: 200,
    },
    reactions_refused_ms: null,
  },
};

// ---------- helpers ----------
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const chips = (root) => root.querySelectorAll(".inbox-legs li").map((li) => [words(li), li.dataset.holds]);
const ALL_THREE = [
  ["reads untrusted text: yes", "true"], ["reads private data: yes", "true"], ["posts or changes state: yes", "true"],
];
const topicCard = (name) => $("#standin-topic-list").querySelectorAll("li.standin-topic")
  .find((li) => words(li.querySelector("h4")) === name);
const row = (name) => $("#standin-listened-list").querySelectorAll("li.standin-entry")
  .find((li) => words(li.querySelector(".standin-entry-head")) === name);
const status = (name) => row(name).querySelector("select.standin-place-status");
const note = (root) => root.querySelector(".standin-rule-note");
async function pick(select, value) {
  assert.ok(select.querySelectorAll("option").some((o) => o.value === value && !o.disabled), `it offers ${value}`);
  select.value = value;
  await fire(select, "change");
}
/// The legs and note under the Status of the place `name`, as its Status's description names them.
function rule(name) {
  const box = row(name).querySelector(".standin-place-rule");
  assert.ok(status(name).getAttribute("aria-describedby").split(" ").includes(box.id), "its Status is described by its Rule of Two");
  return box;
}

(async () => {
  S.standinState.info = info;
  S.standinFillListening();
  S.renderStandinTopics();

  // ---------- each topic with MCP tools ----------
  // A topic that answers with MCP tools shows its three legs as the Inbox's handler chips, under
  // "Rule of Two": it answers live anywhere the owner didn't list. Its note names those places,
  // and the live places they listed, as saved, whose answers from it wait for them.
  const release = topicCard("release");
  assert.deepEqual(chips(release), ALL_THREE);
  const list = release.querySelector(".inbox-legs");
  assert.equal(words($(`#${list.getAttribute("aria-labelledby")}`)), "Rule of Two");
  const UNLISTED = "anywhere you didn't list (1:1 chats, other chats, peers and agents)";
  const WAIT = "Rule of Two. They wait for you as drafts, and the asker gets the take-a-message reply. To drop a leg, remove its MCP tools";
  assert.equal(words(note(release)),
    `Holds its answers in Design review and Platform / General, and ${UNLISTED}: ${WAIT}; in those places, Practice drops one too.`);
  // One without tools shows none, nor one that only takes messages, which answers nothing.
  for (const name of ["onboarding", "hr"]) {
    assert.deepEqual(chips(topicCard(name)), [], name);
    assert.equal(note(topicCard(name)), null, name);
  }

  // ---------- each live place that answers from one ----------
  // Design review is live and answers from all topics, release among them: all three legs hold,
  // and its Live says it holds those answers, and how to drop a leg.
  const NOTE = "Live holds answers from topic release: Rule of Two. They wait for you as drafts, and the asker gets the take-a-message reply. To drop a leg, remove topic release's MCP tools, or keep the place in Practice.";
  assert.deepEqual(chips(rule("Design review")), ALL_THREE);
  assert.equal(words(rule("Design review").querySelector(".inbox-legs").parentNode.querySelector("span")), "Rule of Two");
  assert.equal(words(note(rule("Design review"))), NOTE);
  // Help is live, but answers only from onboarding, which has no tools: nothing.
  assert.deepEqual(chips(rule("Help")), []);
  assert.equal(note(rule("Help")), null);
  // A channel takes its team's topics, release: live, it holds them.
  assert.equal(words(note(rule("Platform / General"))), NOTE);
  // Lunch answers from release, but practices: two legs, nothing shows.
  assert.deepEqual(chips(rule("Lunch")), []);
  assert.equal(note(rule("Lunch")), null);
  assert.equal(note(rule("Platform")), null, "the team itself practices");

  // Go live on Lunch shows the legs and the note at once; Practice again drops them.
  await pick(status("Lunch"), "live");
  assert.deepEqual(chips(rule("Lunch")), ALL_THREE);
  assert.equal(words(note(rule("Lunch"))), NOTE);
  await pick(status("Lunch"), "practice");
  assert.deepEqual(chips(rule("Lunch")), []);
  assert.equal(note(rule("Lunch")), null);

  // Help picking hr, which only takes messages, holds nothing; picking release too holds its
  // answers from release.
  const helpTopics = row("Help").querySelectorAll("input.standin-place-topic");
  helpTopics.find((c) => c.value === "hr").checked = true;
  await fire(row("Help").querySelector("fieldset.standin-topic-pick"), "change");
  assert.equal(note(rule("Help")), null);
  helpTopics.find((c) => c.value === "release").checked = true;
  await fire(row("Help").querySelector("fieldset.standin-topic-pick"), "change");
  assert.equal(words(note(rule("Help"))), NOTE);

  // The team answering from onboarding only takes release off its channel's topics.
  await pick(row("Platform").querySelector("select.standin-place-topics"), "pick");
  for (const c of row("Platform").querySelectorAll("input.standin-place-topic")) c.checked = c.value === "onboarding";
  await fire(row("Platform").querySelector("fieldset.standin-topic-pick"), "change");
  assert.equal(note(rule("Platform / General")), null);

  // Mode Off listens nowhere there: nothing to hold.
  await pick(row("Design review").querySelector("select.standin-listen-mode"), "off");
  assert.equal(note(rule("Design review")), null);

  // Answering from two topics with tools names both.
  info.topics.push(topic("payroll", { hr: ["lookup"] }));
  await pick(row("Design review").querySelector("select.standin-listen-mode"), "mentioned");
  assert.equal(words(note(rule("Design review"))),
    "Live holds answers from topics release and payroll: Rule of Two. They wait for you as drafts, and the asker gets the take-a-message reply. To drop a leg, remove the MCP tools of topics release and payroll, or keep the place in Practice.");

  // ---------- the queue's card ----------
  // A draft the Rule of Two held says so, with its topic and that topic's MCP servers, from its
  // held_by; one its score held doesn't.
  const entry = (id, draft) => ({
    id, at_ms: 1000, asker: { id: "bob@contoso.com", name: "Bob" }, where: "19:design@thread.v2", chat_name: "Design review",
    question: "When does it ship?", decision: "take-message", rule: 8, reason: "held", draft: { answer: "On Friday.", sources: [], ...draft },
    send_to: { place: { chat: "19:design@thread.v2" }, shown: "the group chat Design review" },
  });
  const heldBy = { reason: "rule_of_two", topic: "release", tools: ["docs", "tickets"] };
  S.standinState.queue = [
    { ...entry("aaaaaaaa", { topic: "release", held_by: heldBy }), held_by: heldBy },
    entry("bbbbbbbb", { topic: "release" }),
  ];
  S.renderStandinQueue();
  // Each shows in Messages' reading pane once its row is picked.
  const card = async (id) => {
    await fire($(`#standin-messages .standin-row-open[data-id="${id}"]`), "click");
    return $(`#standin-reader .standin-waiting[data-id="${id}"]`);
  };
  const held = (await card("aaaaaaaa")).querySelector(".standin-held-why");
  assert.equal(words(held.querySelector(".badge")), "Held: Rule of Two");
  assert.equal(words(held.querySelector("p")),
    "Its topic release reads systems live through the MCP tools of docs and tickets, and it would have posted to someone else's question in a live place: so it waits for you to send, and the asker got the take-a-message reply.");
  const other = await card("bbbbbbbb");
  assert.equal(other.querySelector(".standin-held-why"), null);
  assert.ok(!words(other).includes("Rule of Two"));

  // ---------- each topic's card, as saved ----------
  // payroll is answered live only in Design review, of the places listed; and with no live place
  // listed, release's answers wait only where the owner didn't list.
  S.renderStandinTopics();
  assert.deepEqual(chips(topicCard("payroll")), ALL_THREE);
  assert.equal(words(note(topicCard("payroll"))),
    `Holds its answers in Design review, and ${UNLISTED}: ${WAIT}; in that place, Practice drops one too.`);
  for (const place of [...info.listening.chats, ...info.listening.channels]) place.status = "practice";
  S.renderStandinTopics();
  assert.deepEqual(chips(topicCard("release")), ALL_THREE);
  assert.equal(words(note(topicCard("release"))), `Holds its answers ${UNLISTED}: ${WAIT}.`);

  console.log("ok: each stand-in topic that answers with MCP tools and each live place that answers from one shows the Rule of Two's three legs as the Inbox's handler chips; the topic's note names where its answers wait, anywhere not listed among them, and the place's Live notes that it holds answers from topic X, and how to drop a leg, as its status, mode and topics change; a topic that only takes messages holds nothing; and the queue's card of a draft held by the Rule of Two says \"Held: Rule of Two\", with its topic and tools from its held_by");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
