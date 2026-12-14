// The Tasks pane's Evidence runs and Audit log, paged by the server (#2499), for the UX check:
// more of each than a page holds, so Load older has pages to load. The test agent has few runs
// and little in its log, so the check routes the sections' own requests (those that ask for a
// `limit`) to these, as GET /api/runs and GET /api/audit answer them, and leaves the rest (the
// Tasks state's full GET /api/runs) to the agent. The page is open already, its sections
// loaded from the agent, so it loads again once they are routed.
import { expect } from "@playwright/test";

/** How many of each the check's agent holds. */
export const PAGED = { runs: 45, audit: 70 };

const HOUR_MS = 3600e3;

/** Evidence run `i` (1 the oldest): a third of them pass, the others have a claim not proven. */
function run(i, now) {
  const passed = i % 3 === 0;
  return {
    id: `ux-run-${String(i).padStart(3, "0")}`, title: `Check the release notes, part ${i}`, plan: 600 + (i % 4),
    started_unix: Math.floor((now - i * HOUR_MS) / 1000), proven: passed ? 2 : 1, claims: 2,
    steps_done: 3, steps: 3, passed, pull_request_checks_passed: false,
  };
}

/** Audit log entry `i` (1 the oldest): limits changed, or a merge held and released. */
function entry(i, now) {
  const ts_ms = now - i * 10 * 60e3;
  if (i % 2) return { ts_ms, limits_by: "you", limits_text: `You set this agent's limits: ${i % 5 + 1} tasks at once` };
  return {
    ts_ms, merge_hold: i % 4 ? "hold" : "release", by: "you", from: "web_ui", step: `notes-${i}`,
    pull: `https://github.com/octo/notes/pull/${100 + i}`,
  };
}

const verdictOf = (r) => (r.pull_request_checks_passed ? "pr" : !r.claims ? "none" : r.passed ? "pass" : "fail");

/** The page of `items` (newest first) older than `before` (an id or an offset, by `at`), as
 * many as `limit`, and where the next one starts. */
function pageOf(items, params, at) {
  const limit = Number(params.get("limit"));
  const before = params.get("before");
  const start = before === null ? 0 : items.findIndex((item, i) => at(item, i) === before) + 1;
  const page = items.slice(start, start + limit);
  const more = start + limit < items.length;
  return { page, next: more ? at(page.at(-1), start + page.length - 1) : null };
}

/** Routes the Evidence runs' and Audit log's paged requests on `page` to the check's own. */
export async function servePages(page) {
  const now = Date.now();
  const runs = Array.from({ length: PAGED.runs }, (_, k) => run(PAGED.runs - k, now));
  const entries = Array.from({ length: PAGED.audit }, (_, k) => entry(PAGED.audit - k, now));
  await page.route((url) => url.pathname === "/api/runs" && url.searchParams.has("limit"), (route) => {
    const params = new URL(route.request().url()).searchParams;
    const verdicts = params.get("verdict")?.split(",") ?? null;
    const words = (params.get("q") ?? "").toLowerCase().split(/\s+/).filter(Boolean);
    const matching = runs.filter((r) => (!verdicts || verdicts.includes(verdictOf(r)))
      && words.every((w) => r.title.toLowerCase().includes(w) || r.id.includes(w)));
    const { page: held, next } = pageOf(matching, params, (r) => r.id);
    return route.fulfill({
      json: { runs: held, total: matching.length, next, resuming: [], run_links: [], auto_resumes: [] },
    });
  });
  await page.route((url) => url.pathname === "/api/audit", (route) => {
    const params = new URL(route.request().url()).searchParams;
    // The log's offsets: entry i's is where the one after it starts, as the server's are.
    const { page: held, next } = pageOf(entries, params, (_, i) => String((i + 1) * 100));
    return route.fulfill({ json: { enabled: true, entries: held, next: next === null ? null : Number(next) } });
  });
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
}
