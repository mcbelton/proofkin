// Run performance (#2267), the Performance view of Evidence runs: where the plan runs' time and
// premium requests went, read from their ledgers by GET /api/runs/stats. The test agent has the
// ledgers of two earlier runs (e2e/agent/seed.mjs, runLedgers: `runs.flagged`, plan 612's, with
// three bottlenecks, and `runs.older`, plan 609's) and a file that isn't one (`runs.broken`),
// besides the ledgers its own plans' runs keep as they go. A boss whose runs have no ledger comes
// from a route of the check's own (NO_LEDGERS), in the shape the agent's API gives.
import { expect } from "@playwright/test";

/** What GET /api/runs/stats answers a boss whose two runs are from before ledgers were kept. */
export const NO_LEDGERS = {
  since: null, since_unix_ms: null, plan: null, runs: [], days: [], members: [], without_ledger: 2, skipped: [],
};

/** Opens Run performance with Performance, under Evidence runs, once its runs are shown. */
export async function openRunStats(page) {
  await page.locator("#runs-stats-btn").click();
  await expect(page.locator("#run-stats-dialog")).toBeVisible();
  await expect(page.locator("#run-stats-submit")).toBeEnabled();
  await expect(page.locator("#run-stats-said")).toContainText("from their ledgers");
}

/** Run `id`'s card on Run performance's Runs tab. */
export function runCard(page, id) {
  return page.locator(`#run-stats-panel-runs .run-stats-run[data-run="${id}"]`);
}

/** The day (UTC) run `id` started on, as its id says it: 2026-12-10. */
export function runDay(id) {
  return `${id.slice(0, 4)}-${id.slice(4, 6)}-${id.slice(6, 8)}`;
}
