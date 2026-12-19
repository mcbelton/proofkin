// The checkable rules of #2565 the UX check runs, and what each finding does to the check. A
// finding is one of
//
//   failing  a gating rule's finding: the test fails on it
//   known    a gating rule's finding recorded below (KNOWN) as found on today's UI, with no small
//            fix: printed on every run, by rule and screen, and not failing, until its issue
//            is fixed and its entry is removed
//   reported a report-only rule's finding: printed by rule and screen, never failing
//
// The checks that came before #2565 (overflow, alignment, text-size, word-break, axe's WCAG 2.1
// AA rules and each screen's own assertions) gate, as they did; at 390 px wide a finding of
// theirs is rule 15's.

/** The rules of #2565 the screens check runs, by number. Rules 8 and 9 (the dialogs) run in the
 * `dialogs` project (tests/dialog-contract.spec.mjs). Rules 5 and 11 (the live data) run in the
 * `live-data` project (tests/live-data.spec.mjs, ux/live-data.mjs). Rule 12 runs on the screen
 * that shows the request from outside, whose text is hostile (ux/untrusted.mjs). Rule 13 runs on
 * every screen's trust labels (ux/trust-labels.mjs), and rule 14 on every screen where the agent
 * refuses an approval as changed (ux/stale-approvals.mjs). */
export const RULES = {
  1: { title: "axe's WCAG 2.2 AA and best-practice rules", mode: "gate" },
  2: { title: "targets at least 24 × 24 px, or spaced apart (WCAG 2.5.8)", mode: "gate" },
  3: { title: "a focused control is never hidden whole (WCAG 2.4.11)", mode: "gate" },
  5: {
    title: "live updates pause (WCAG 2.2.2): paused, the feed, Tasks and the evidence runs stand still and say how many updates wait",
    mode: "gate",
  },
  7: {
    title: "statuses from one closed set: each chip its status's word and icon, one icon and one color per word, no icon shared",
    mode: "gate",
  },
  11: {
    title: "stale and disconnected states: each live part says how fresh it is, a lost stream shows Last seen and one Reconnecting… banner, never Failed",
    mode: "gate",
  },
  12: {
    title: "text from a request renders inert: nothing sent to another host, hidden characters marked, a CSP with img-src 'self' data:",
    mode: "gate",
  },
  13: {
    title: "AI, draft, practice and live labels: words and an icon, outside the drafted text, on each card that waits on you, and a practice draft never signed off",
    mode: "gate",
  },
  14: {
    title: "a stale approval is refused: the page says Changed since you looked — review again, and offers no Retry of it",
    mode: "gate",
  },
  15: { title: "every screen at 390 × 844 px", mode: "gate" },
};

/** The width of rule 15's phone. */
export const PHONE_WIDTH = 390;

/**
 * The gating rules' findings on today's UI that no small fix clears, each to be its own issue:
 * { name, rule, screen, check, element } and, if it shows only there, `widths` and `themes`.
 * `element` is the start of the finding's element as the check names it, or a RegExp.
 */
export const KNOWN = [];

/** Adds to KNOWN a finding seen on several screens: `on` maps each screen to the widths it shows
 * at there, or to null for every width. */
function known(name, rule, check, element, on) {
  for (const [screen, widths] of Object.entries(on)) {
    KNOWN.push({ name, rule, screen, check, element, ...(widths ? { widths } : {}) });
  }
}
/** Each of `screens` at `widths` (null: every width), for known's `on`. */
const at = (screens, widths = null) => Object.fromEntries(screens.map((s) => [s, widths]));
const PHONE = [PHONE_WIDTH];
const MEMORY = [
  "What this conversation remembers",
  "What this conversation remembers: editing an item",
  "What this conversation remembers: pinned and forgotten items",
  "What this conversation remembers: an answer marked as a correction",
  "What this conversation remembers: Keep this",
];
/** The screens that show the list of conversations and the message box. */
const CONVERSATIONS = [
  "Conversation", "Conversations", "Archived conversation", "Next steps in Microsoft 365",
  "Next steps in Microsoft 365: editing a draft", ...MEMORY, "Lead", "Lead: About",
];

// Rules 1 and 2: targets under 24 × 24 px.
known("The conversation lists' Pin, Rename, Archive, Delete and Restore are 18.8 px tall text links", 2, "target-size",
  /^button\.btn\.link "(Pin|Rename|Archive|Delete|Restore)" in #(chat-conversations|chat-shelf-list|develop-sessions)$/, at(CONVERSATIONS));
known("The conversation lists' Pin, Rename, Archive, Delete and Restore are 18.8 px tall text links", 1, "axe",
  /^button\[data-focus="[0-9a-f]+:(pin|rename|archive|delete|restore)"\]$/, at(CONVERSATIONS));
known("Show archived conversations is a 22.8 px tall text link", 2, "target-size",
  'button#chat-archived.btn.link "Show archived conversations', at(["Conversation", MEMORY[2]], PHONE));
known("Change how long conversations are kept is a 15 px tall link", 2, "target-size",
  'a "Change how long conversations are kept" in #chat-list', at(["Conversation", "Next steps in Microsoft 365: editing a draft", ...MEMORY.slice(1)], PHONE));
known("What it remembers: each item's actions and quoted question are 18.8 px tall text links", 2, "target-size",
  /^button\.btn\.link "[^"]*" in #chat-memory-(items|corrections|forgotten-list)$/, { ...at([MEMORY[0], ...MEMORY.slice(2)]), [MEMORY[1]]: [390, 1024, 1440] });
known("What it remembers: each item's actions and quoted question are 18.8 px tall text links", 1, "axe",
  /^button\[data-focus="i\d+:(edit|keep|pin|cite-\d+)"\]$/, { ...at([MEMORY[0], MEMORY[1], MEMORY[2], MEMORY[4]], [1024, 1440]), [MEMORY[3]]: null });
known("Show forgotten items is a text link under 24 px tall", 2, "target-size",
  "button#chat-memory-forgotten-toggle.btn.link ", at([MEMORY[4]], PHONE));
known("Attach to the message is under 24 × 24 px on a phone", 2, "target-size",
  "button#composer-images-add.btn.small ", at(["Next steps in Microsoft 365", MEMORY[0], MEMORY[1]], PHONE));
known("An answer's links and results are under 24 px tall", 2, "target-size",
  /^(a|div\.result) "[^"]*" in #ask-turn-\d+$/, { "Next steps in Microsoft 365": PHONE, [MEMORY[0]]: [1024, 1440], ...at(MEMORY.slice(1), PHONE) });
known("The panes' resizers are 16 px wide", 2, "target-size",
  /^div#(peers|tasks)-pane-resizer\.pane-resizer /, at(["Conversation"], [1440, 1920]));
known("The develop pane's About is under 24 px tall", 2, "target-size",
  'summary "About" in #develop-about', at(["Lead: About"], [1920]));
known("Find's section links (Tasks, Audit log) are small and close together", 2, "target-size",
  /^a "(Tasks|Audit log) [^"]*" in #pane-find-sections$/, at(["Tasks: find"], [390, 1440]));
known("Find's section links (Tasks, Audit log) are small and close together", 1, "axe",
  /^a\[href\$="#(tasks|audit)-h"\]$/, at(["Tasks: find"], [390, 1440]));
/** The steps of Set up answering here (e2e/tests/standin-setup.spec.mjs) whose radios and
 * checkboxes show, and the Stand-in dialog's Where it listens with a set-up left at a step. */
const SETUP_RADIOS = [
  "Set up answering: Sources", "Set up answering: Sources, reopened", "Set up answering: Practice, then go live",
];
const LEFT_AT_A_STEP = "Stand-in dialog: Where it listens, a set-up left at Sources";
/** Where it listens with a long poll history (#2784), its radios Where it listens' own. */
const LONG_POLLS = "Stand-in dialog: Where it listens, a long poll history";
/** The Inbox handler dialog as the screens show it, and with a field it checks or the agent
 * refuses (e2e/ux/inbox-handler.mjs). */
const INBOX_HANDLER = ["Inbox handler", "Inbox handler: a field it checks", "Inbox handler: the agent's refusal under its field"];
/** A repository's Inbox settings as e2e/tests/inbox-settings.spec.mjs walks them. */
const INBOX_SETTINGS = ["Inbox settings", "Inbox settings, an area path refused", "Inbox settings, a channel added to the stand-in"];
known("Radio buttons and checkboxes are under 24 px, outside a label as big as a chip", 2, "target-size",
  /^input(\.standin-place-topic)?( in #|#inbox-repo-items-|#inbox-handler-follow$)/, {
    ...at([...INBOX_SETTINGS, ...INBOX_HANDLER, "Add a handler, the assigned-work handler picked", "Stand-in dialog", "Stand-in dialog: Topics", "Stand-in dialog: Where it listens", LONG_POLLS, "Stand-in dialog: Who and limits", "From an idea"]),
    "Settings: This agent": [1440, 1920],
    "New from an idea: the idea, filled": null,
    ...at([...SETUP_RADIOS, LEFT_AT_A_STEP]),
  });
known("Radio buttons and checkboxes are under 24 px, outside a label as big as a chip", 1, "axe",
  /^(input\[|#inbox-repo-items-|#inbox-p-[0-9a-f]+-\d+-grade-|\.standin-place\.standin-entry\[.*\[type="checkbox"\]$)/, {
    ...at([...INBOX_SETTINGS, "Inbox handler", "Inbox handler: a field it checks", "Settings: This agent", "Stand-in dialog", "Stand-in dialog: Where it listens", LONG_POLLS]),
    "Inbox: what the handlers did": [390, 1440, 1920],
    ...at(["Inbox handler: the agent's refusal under its field", "Stand-in dialog: Who and limits", "From an idea"], [1024, 1440, 1920]),
    ...at([...SETUP_RADIOS, LEFT_AT_A_STEP]),
  });
known("The plan graph's issue links are small links in the drawing", 2, "target-size",
  /^a "Issue #\d+: step [^"]*" in #graph-dialog-graph$/, at(["Plan graph"]));
known("Board items on a phone: a sub-issue's link is under 24 px tall", 2, "target-size",
  /^a "#\d+ [^"]*" in #tracker-tree-/, at(["Board items"], PHONE));

// Rule 3: a focused control hidden whole.
known("Skip to composer stays above the window when it has the focus", 3, "focus-obscured",
  'a.skip-link "Skip to composer"', at(["Conversation"]));
known("Plan table on a phone: the sticky step column covers each row's Show its task", 3, "focus-obscured",
  /^button\.btn\.small "Show its task: step [^"]*" in #graph-dialog-graph$/, at(["Plan table"], PHONE));

// Rule 15: the checks from before #2565 at 390 px.
known("An answer's long path spills past its list on a phone", 15, "overflow",
  /^span\.whole-word "[^"]*" in #ask-turn-\d+$/, at(["Next steps in Microsoft 365", "Next steps in Microsoft 365: editing a draft"], PHONE));
known("Run performance on a phone: the runs table's caption is wider than its column", 15, "overflow",
  'caption "Premium requests: ', at(["Run performance", "Run performance: filters"], PHONE));
known("Long words break on a phone: the tunnel's install command, --serve and the data folder's path", 15, "word-break",
  /^(code\.mono\.connect-value "[^"]*" in #tunnel|p\.muted\.small "[^"]*" in #github|span\.setting-now-value "[^"]*" in #setting-data-folder-value)$/,
  at(["Settings: GitHub and the tracker", "Settings: Remote access", "Settings: Data and retention"], PHONE));
known("Board items on a phone: each item's title and facts are squeezed to 16 px", 15, "overflow",
  / in #tracker-items$/, at(["Board items"], PHONE));
known("Settings: This agent on a phone: the ticket is cut off", 15, "overflow",
  "code#ticket.ticket.mono ", at(["Settings: This agent"], PHONE));
known("Documents on a phone: the review form spills past the dialog, the branch field wraps and a path breaks", 15, "overflow",
  /^(div#docs-main\.docs-main |p#docs-review-error\.form-error$|div\.reader-right "[^"]*" in #docs-root in the frame #docs-frame$)/, at(["Documents", "Documents: a README with a table"], PHONE));
known("Documents on a phone: the review form spills past the dialog, the branch field wraps and a path breaks", 15, "branch-row",
  "input#docs-at ", at(["Documents"], PHONE));
known("Documents on a phone: the review form spills past the dialog, the branch field wraps and a path breaks", 15, "word-break",
  "p#docs-review-hint.muted.small ", at(["Documents: a README with a table"], PHONE));

/** The rule `finding` is at `width` px: its own (rules 1 to 3, 5, 7 and 11 to 14), or 15 for a
 * check from before #2565 at the phone's width. */
export function ruleOf(finding, width) {
  if (finding.rule) return finding.rule;
  return width === PHONE_WIDTH ? 15 : null;
}

/** How a rule is named in the output: "rule 2" or, for the checks before #2565, "UX check". */
export function ruleName(rule) {
  return rule ? `rule ${rule}` : "UX check";
}

const matches = (want, value) => (want instanceof RegExp ? want.test(value) : value.startsWith(want));

/** The KNOWN entry `finding` (with its screen, width and theme) is, if any. */
export function knownAs(finding, known = KNOWN) {
  return known.find((k) => k.rule === finding.rule && k.screen === finding.screen && k.check === finding.check
    && matches(k.element, finding.element)
    && (!k.widths || k.widths.includes(finding.width))
    && (!k.themes || k.themes.includes(finding.theme))) ?? null;
}

/**
 * Sorts `findings` (each with its rule, screen, width and theme) into those that fail the
 * check, the known ones and the report-only ones, and names the KNOWN entries for this screen,
 * width and theme that no finding matched (fixed: their entries can go).
 */
export function classify(findings, { screen, width, theme }, { rules = RULES, known = KNOWN } = {}) {
  const failing = [];
  const knownFound = [];
  const reported = [];
  const used = new Set();
  for (const f of findings) {
    if (f.rule && rules[f.rule]?.mode === "report") {
      reported.push(f);
      continue;
    }
    const entry = knownAs(f, known);
    if (entry) {
      used.add(entry);
      knownFound.push({ ...f, known: entry.name });
    } else {
      failing.push(f);
    }
  }
  const unseen = known.filter((k) => !used.has(k) && k.screen === screen
    && (!k.widths || k.widths.includes(width)) && (!k.themes || k.themes.includes(theme)));
  return { failing, known: knownFound, reported, unseen };
}

/** The non-failing findings in words, a line each, saying their mode, rule and screen. */
export function describeNotFailing({ known, reported, unseen }, where) {
  const lines = [];
  for (const f of known) {
    lines.push(`known finding, ${ruleName(f.rule)}, ${where}: ${f.known}. ${f.check}: ${f.element}: ${f.measurement}`);
  }
  for (const f of reported) {
    lines.push(`report only, ${ruleName(f.rule)}, ${where}: ${f.check}: ${f.element}: ${f.measurement}`);
  }
  for (const k of unseen) {
    lines.push(`known finding not seen, ${ruleName(k.rule)}, ${where}: ${k.name}. Remove it from KNOWN in e2e/ux/rules.mjs if it is fixed.`);
  }
  return lines.join("\n");
}
