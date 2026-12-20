// The Stand-in dialog's screens (#1849): its five tabs in sections, as the UX check opens them on
// the test agent, whose stand-in has a topic, mention names and three places (seed.mjs). The test
// agent has no model to judge a question, so Try it's result comes from a route of the check's own,
// as POST /api/standin/try answers (src/ui/standin.rs). Its words keep their hyphens, which the
// dialog keeps whole on their lines (wholeWords).
//
// standinLayout is the screens' own assertion, run in the page (page.evaluate) like checks.mjs,
// and self-contained (Playwright sends its source to the page).

/** Try it's question, and the result POST /api/standin/try gives for it: a message taken, with
 * what is missing for an answer and the buttons to add it. */
export const STANDIN_TRIAL = {
  decision: "take-message",
  rule: 7,
  reason: "No topic covers 'Contoso launch', so the stand-in takes a message for you.",
  reasons: ["No topic covers 'Contoso launch', so the stand-in takes a message for you."],
  asker: { name: "Adele Vance", email: "adele@contoso.com" },
  question: "When does the Contoso launch ship?",
  topic: null,
  sources: [],
  place: null,
  missing: {
    what: "topic",
    subject: "Contoso launch",
    shown: "No topic covers 'Contoso launch': add one in Topics, with knowledge about it (Knowledge › Import from Microsoft 365).",
    links: [
      { view: "standin-topics", label: "Topics" },
      { view: "knowledge-import", label: "Knowledge › Import from Microsoft 365" },
    ],
    add_topic: { name: "contoso-launch", about: "Contoso launch", knowledge: [] },
  },
  reply: "boss's stand-in (AI): boss is out. I've saved your question for them.",
  note: "judged as if the stand-in were on and you away: nothing is kept, and it counts toward no limit",
};

/** Polls with a long history (#2784), as GET /api/standin gives them (src/ui/standin.rs,
 * polls_of) at `now`: the last poll, by the sign-in service, read the listed chat Design review
 * (seed.mjs); over the 18 hours before it the polls read 28 chats with no name of their own,
 * 17 group, 8 meeting and 3 1:1 chats, as an owner's boss held them over three days; one chat
 * read the day before, and a gap. */
export function longPollHistory(polls, now = Date.now()) {
  const ago = (minutes) => Math.floor((now - minutes * 60000) / 1000) * 1000;
  const unnamed = { group: "a group chat", meeting: "a meeting chat", "one-on-one": "a 1:1 chat" };
  const kinds = [...Array(17).fill("group"), ...Array(8).fill("meeting"), ...Array(3).fill("one-on-one")];
  const read = [
    { id: "19:design@thread.v2", team: null, kind: "group", name: "Design review", at_ms: ago(5) },
    // Mixed, as the polls read them: 11 and 28 share no factor, so each kind keeps its count.
    ...kinds.map((_, i) => kinds[(i * 11) % kinds.length]).map((kind, i) => ({
      id: `19:chat${i}@thread.v2`, team: null, kind, name: unnamed[kind], at_ms: ago(30 + i * 40),
    })),
    { id: "19:old@thread.v2", team: null, kind: "group", name: "a group chat", at_ms: ago(30 * 60) },
  ];
  return {
    ...polls, last_ms: ago(5), service: true, overdue_ms: null, read,
    gaps: [{ from_ms: ago(300), to_ms: ago(240) }],
  };
}

/** What Polls must show of longPollHistory, folded (#2784): the section ends at Show reads…, its
 * summary and four lines (the named chat and a line per kind) above it, the table folded; null
 * when it does, else what is wrong. Run in the page. */
export function pollsFolded() {
  const toggle = document.querySelector("#standin-read-toggle");
  const section = toggle?.closest(".form-section");
  if (!section) return "Polls has no Show reads…";
  const lines = document.querySelectorAll("#standin-read-list > li").length;
  if (lines !== 4) return `Polls shows ${lines} lines, not 4`;
  if (!document.querySelector("#standin-read-history").hidden) return "the reads aren't folded";
  // Under the button, only the section's padding and border (ui/app.css: .form-section).
  const below = section.getBoundingClientRect().bottom - toggle.getBoundingClientRect().bottom;
  return below <= 16 ? null : `Polls runs ${Math.round(below)} px past Show reads…, folded`;
}

/** The failures of the Stand-in dialog's layout under `root`, on its open tab: its form's footer,
 * with Cancel and Save changes, in view at the bottom of the tab as it scrolls; each listed place
 * a compact row, its mode, when it answers and Remove beside its name where the row has room for
 * them on its line, and beside or under the name, never over it, where it hasn't (a phone); and
 * Try it's question and result side by side where the tab has room for both, the result under
 * the question where it hasn't. */
export function standinLayout({ root = "#standin-dialog", slack = 1 } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "standin-layout", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const box = (el) => el.getBoundingClientRect();
  const gapOf = (el) => parseFloat(getComputedStyle(el).columnGap) || 0;
  const panel = [...scope.querySelectorAll('[role="tabpanel"]')].find((p) => !p.hidden);
  if (!panel) return [{ check: "standin-layout", element: root, measurement: "shows no tab" }];
  const failures = [];
  const primary = panel.querySelector(".form-footer .btn.primary");
  if (primary) {
    const p = box(panel);
    const b = box(primary);
    if (b.top < p.top - slack || b.bottom > p.bottom + slack) {
      failures.push({
        check: "standin-layout", element: `#${primary.id} "${words(primary.textContent)}"`,
        measurement: `out of view in #${panel.id}: the button runs from ${round(b.top)} to ${round(b.bottom)} px, the tab from ${round(p.top)} to ${round(p.bottom)} px`,
      });
    }
  }
  for (const entry of panel.querySelectorAll("#standin-listened-list li.standin-entry")) {
    const row = entry.querySelector(".standin-place-row");
    const whatEl = entry.querySelector(".standin-place-what");
    const what = box(whatEl);
    const name = words(entry.querySelector(".standin-entry-head")?.textContent);
    // Room on the row's line for the name at its least width (its flex basis) and the rest.
    const rest = [...row.children].filter((c) => c !== whatEl);
    const needs = (parseFloat(getComputedStyle(whatEl).flexBasis) || 0)
      + rest.reduce((sum, c) => sum + box(c).width + gapOf(row), 0);
    const room = box(row).width >= needs - slack;
    for (const sel of ["select.standin-listen-mode", "select.standin-listen-when", ".standin-place-row > button"]) {
      const control = entry.querySelector(sel);
      const r = control ? box(control) : null;
      const beside = r && r.top < what.bottom && r.bottom > what.top && r.left >= what.right - slack;
      if (beside || (r && !room && r.top >= what.bottom - slack)) continue;
      failures.push({
        check: "standin-layout", element: `${sel} of the place ${name}`,
        measurement: r
          ? `${room ? `not beside the place's name, though its ${round(box(row).width)} px row has room (${round(needs)} px)` : "over the place's name"}: from ${round(r.left)} px, ${round(r.top)} to ${round(r.bottom)} px down; the name ends at ${round(what.right)} px, ${round(what.top)} to ${round(what.bottom)} px down`
          : "missing",
      });
    }
  }
  const question = panel.querySelector("#standin-try-form")?.closest(".form-section");
  const result = panel.querySelector("#standin-try-result")?.closest(".form-section");
  if (question && result) {
    // Room for both, each at least 300 px (ui/app.css: .standin-try).
    const grid = question.parentElement;
    const room = box(grid).width >= 600 + gapOf(grid) - slack;
    const q = box(question);
    const r = box(result);
    const beside = Math.abs(q.top - r.top) <= slack && r.left >= q.right;
    if (room ? !beside : r.top < q.bottom - slack) {
      failures.push({
        check: "standin-layout", element: "#standin-try-result",
        measurement: room
          ? `its result isn't beside the question: the question ends at ${round(q.right)} px, ${round(q.top)} px down; the result starts at ${round(r.left)} px, ${round(r.top)} px down`
          : `its result isn't under the question: the question ends ${round(q.bottom)} px down; the result starts ${round(r.top)} px down`,
      });
    }
  }
  return failures;
}
