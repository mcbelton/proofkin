// A long Inbox for the UX check (#2893): 110 requests, as many as a busy week leaves, so the
// list folds like ones into groups, pages after 50 rows or groups (Show more) and, with a
// request selected, shows its reading pane beside the list on a wide panel (1024 px) and under
// its row on a narrow one. The test agent holds only a handful of requests, so the check routes
// GET /api/inbox to these, the agent's own answer with its requests swapped for them, and
// GET /api/inbox/requests/{id} to one of them; what its
// handlers did (GET /api/inbox/runs and /follows) stays the agent's. The page is open already,
// its Inbox loaded from the agent, so it loads again once routed. The requests:
//
// - 40 review requests in acme/widgets that no handler takes: one group, folded;
// - 3 mentions in the Design review channel: a group, open;
// - 2 mails for your information: a group, open;
// - 65 others, each alone: assignments, mentions and review requests across 65 repositories,
//   waiting, new, triaged or done elsewhere, some asked in two places or in several messages.
//
// So the list has 68 rows and groups: it shows 50, with Show 18 more.
import { expect } from "@playwright/test";

/** What the check's Inbox holds, and the requests the screen opens: `selected`, the newest
 * waiting one alone, its reading pane open, and `checked`, the one under it, its box checked. */
export const LONG_INBOX = {
  requests: 110,
  widgets: 40,
  rows: 68,
  page: 50,
  selected: "28930001",
  checked: "28930002",
};

const MIN = 60e3;
const PEOPLE = ["Ana Lima", "Bob Stone", "Chen Wei", "Dara Okafor", "Eli Novak", "Fatima Khan", "Gus Berg"];
const AREAS = [
  "billing", "search", "checkout", "accounts", "reports", "mobile", "gateway", "docs", "storage", "alerts",
  "imports", "exports", "scheduler",
];
const TOPICS = [
  "Retry failed card payments once before giving up",
  "Sort the results by relevance by default",
  "Keep the cart when the session times out",
  "Show who changed a setting and when in the audit log",
  "Cache the monthly totals so the dashboard loads faster",
  "Fix the layout of the settings page on small phones",
  "Rate limit the public endpoints per account",
  "Explain the new sign in flow in the getting started guide",
  "Move old files to cold storage after 90 days",
  "Group repeated alerts into one notice",
];

/** A place a request was asked: `where` in `source`, `ago` minutes before `now`. */
function place(source, where, ago, now, link = null) {
  const names = { github: "GitHub", teams: "Teams", mail: "Mail" };
  return { source, source_name: names[source], where, link, at_ms: now - ago * MIN };
}

/** Request `n` (1 the first) as GET /api/inbox lists it (src/inbox/view.rs). */
function request(n, now, {
  ask = null, repo = null, state = "waiting", verdict = "act", kind = null, headline, ago, places, count = 1,
  done = null, triaged = true,
}) {
  const from = PEOPLE[n % PEOPLE.length];
  const first = places[0];
  return {
    id: `2893${String(n).padStart(4, "0")}`, state, revision: 1, asked_ms: now - ago * MIN, headline, from,
    standing: "tenant", text: `${from} wrote: ${headline}. Could you have a look when you can?`, ask,
    item_count: count, link: first.link, refs: [], account: repo, graded: null, grades: [], held: null, back: null,
    done_elsewhere: done, context: null, places,
    triage: triaged ? {
      verdict, kind, repo, missing: [], confidence: 70 + (n % 25),
      summary: headline, why: `${from} asks you about ${headline.toLowerCase()}.`, at_ms: now - (ago - 1) * MIN,
      model: "copilot/gpt-5", by: "model", current: true,
    } : null,
  };
}

/** The 110 requests (see the top of this file). */
function requests(now) {
  const out = [];
  const pull = (repo, number) => `https://${repo}/pull/${number}`;
  // The ones alone: first, so the newest waiting one is the list's first row.
  const asks = ["assignment", "mention", "review_request"];
  const states = ["waiting", "waiting", "triaged", "new", "waiting", "done_elsewhere"];
  for (let i = 0; i < 65; i += 1) {
    const n = i + 1;
    const repo = `github.com/acme/${AREAS[i % AREAS.length]}-${Math.floor(i / AREAS.length) + 1}`;
    const ask = asks[i % asks.length];
    const state = i < 2 ? "waiting" : states[i % states.length];
    const ago = 5 + i * 37;
    const number = 200 + i;
    const link = ask === "review_request" ? pull(repo, number) : `https://${repo}/issues/${number}`;
    const places = [place("github", repo, ago, now, link)];
    // Some asked again in Teams too, so their reading pane lists both places.
    if (i % 4 === 0) places.push(place("teams", "Engineering", ago - 3, now));
    out.push(request(n, now, {
      ask, repo, state, ago, places, count: 1 + (i % 4),
      headline: `${TOPICS[i % TOPICS.length]} (${AREAS[i % AREAS.length]} #${number})`,
      kind: ask === "review_request" ? "review" : null,
      verdict: state === "triaged" ? "fyi" : "act",
      triaged: state !== "new",
      done: state === "done_elsewhere"
        ? { reason: "merged", ref: `${repo}#${number}`, at: new Date(now - (ago - 10) * MIN).toISOString() } : null,
    }));
  }
  // The review requests in widgets that no handler takes.
  const widgets = "github.com/acme/widgets";
  for (let i = 0; i < 40; i += 1) {
    const number = 1400 + i;
    const ago = 30 + i * 53;
    out.push(request(out.length + 1, now, {
      ask: "review_request", repo: widgets, ago, places: [place("github", widgets, ago, now, pull(widgets, number))],
      headline: `${TOPICS[(i + 3) % TOPICS.length]} in widgets`,
    }));
  }
  // The mentions in a Teams channel, and the mails for your information.
  for (let i = 0; i < 3; i += 1) {
    const ago = 45 + i * 90;
    out.push(request(out.length + 1, now, {
      ask: "mention", ago, places: [place("teams", "Design review", ago, now)], count: 2,
      headline: ["Can we review the new icons on Thursday?", "Which colors does the dark theme use now?", "Is the style guide up to date?"][i],
    }));
  }
  for (let i = 0; i < 2; i += 1) {
    const ago = 600 + i * 1440;
    out.push(request(out.length + 1, now, {
      state: "triaged", verdict: "fyi", ago, places: [place("mail", "Inbox", ago, now)],
      headline: ["The release notes for 3.1 are out", "This week's on-call rota"][i],
    }));
  }
  return out;
}

/** How many of `listed` are in each state, as GET /api/inbox's `counts` gives them
 * (src/inbox/view.rs): those done elsewhere, and those snoozed, left out. */
function countsOf(listed) {
  const counts = { waiting: 0, new: 0, triaged: 0, ignored: 0 };
  for (const r of listed) if (Object.hasOwn(counts, r.state) && !r.snoozed) counts[r.state] += 1;
  return counts;
}

/** Routes GET /api/inbox on `page` to the agent's answer with the long Inbox's requests: its
 * list read by pages (#3182) is these, all on its first page, with their `total` and `counts`
 * and no next page; and GET /api/inbox/requests/{id} reads one of them whole, the agent's own
 * no longer being in the Inbox. */
async function serveLongInbox(page) {
  const listed = requests(Date.now());
  await page.route((url) => url.pathname === "/api/inbox", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    if (response.status() === 304) return route.fulfill({ response });
    const json = await response.json();
    const answer = { ...json, on: true, requests: listed, total: listed.length, next: null, counts: countsOf(listed) };
    if (Array.isArray(json.items)) answer.items = listed;
    return route.fulfill({ response, json: answer });
  });
  await page.route((url) => /^\/api\/inbox\/requests\/[^/]+$/.test(url.pathname), async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const id = decodeURIComponent(new URL(route.request().url()).pathname.split("/").pop());
    const request = listed.find((r) => r.id === id);
    if (request) return route.fulfill({ json: request });
    return route.fulfill({ status: 404, json: { error: `the Inbox has no request ${id}` } });
  });
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
}

/** Opens the long Inbox on its page, by `open` (the page's opener, #3523): its groups, the first
 * 50 rows or groups with Show more, the one under the newest waiting request checked, so the bulk
 * bar shows, and the newest selected, its reading pane showing (on a phone in place of the
 * list). */
export async function openLongInbox(page, open) {
  await serveLongInbox(page);
  await open();
  const panel = page.locator("#inbox-panel");
  await expect(panel).toBeVisible();
  const waiting = requests(Date.now()).filter((r) => r.state === "waiting").length;
  await expect(page.locator("#inbox-count")).toContainText(`${waiting} waiting`);
  const list = page.locator("#inbox-list");
  await expect(list.locator(":scope > li")).toHaveCount(LONG_INBOX.page);
  const widgets = list.locator(":scope > li.inbox-group", { hasText: `${LONG_INBOX.widgets} review requests in widgets` });
  await expect(widgets.locator(".inbox-group-toggle")).toHaveAttribute("aria-expanded", "false");
  await expect(list.locator(":scope > li.inbox-group .inbox-group-toggle[aria-expanded='true']")).toHaveCount(2);
  await expect(page.locator("#inbox-more-count")).toHaveText(`Showing ${LONG_INBOX.page} of ${LONG_INBOX.rows}`);
  await expect(page.locator("#inbox-more-show")).toHaveText(`Show ${LONG_INBOX.rows - LONG_INBOX.page} more`);
  await list.locator(`[data-pick-row="${LONG_INBOX.checked}"]`).check();
  await expect(page.locator("#inbox-bulk")).toBeVisible();
  await list.locator(`[data-request="${LONG_INBOX.selected}"] .inbox-row-open`).click();
  await expect(page.locator(`#inbox-${LONG_INBOX.selected}-reading`)).toBeVisible();
  await expect(page.locator("#inbox-workspace")).toHaveAttribute("data-reading", "");
  await panel.scrollIntoViewIfNeeded();
}
