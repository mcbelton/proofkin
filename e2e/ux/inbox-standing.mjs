// The Inbox's standing approvals (#2623) as the UX check opens them, on the test agent's own
// run (seed.mjs, inboxFiles) with what the agent answers changed in the page's requests: its
// sign-off that waits for the owner offering "Approve and always allow …", ticked, then refused
// as changed since its card showed it (rule 14); and Settings › Inbox › Standing approvals
// listing two. Nothing reaches the agent that would change it.
import { expect } from "@playwright/test";

const RUN = "7b8c9d0e";
const CARD = `${RUN}-2`;
const REPO = "github.com/acme/app";
const CHANGED = "this isn't the change that waits for your sign-off: it changed since you were shown it, so check it, then sign it off again";
const BEFORE = "The review of pull request 12 is under way: the passkey flow reads well.";
const AFTER = "The review of pull request 12 is done: add a test for the email fallback, then it can merge.";
/** A SHA-256 in hex made of `c`. */
const digest = (c) => c.repeat(64);

/** The run as the agent answers it, its second proposal a comment that waits for the owner's
 * sign-off and may have a standing approval, its text as it was shown or as it is after it
 * changed. */
function rewrite(json, changed) {
  const runs = (json.runs ?? []).map((run) => {
    if (run.id !== RUN) return run;
    const proposals = run.proposals.map((p, i) => {
      if (i !== 1) return p;
      const text = changed ? AFTER : BEFORE;
      const sha = digest(changed ? "b" : "a");
      const bound = { ...(p.acted.bound ?? {}), digest: sha };
      return {
        ...p, action: "comment", text,
        acted: {
          ...p.acted, status: "asking", practice: false, digest: sha, bound,
          change: { ...p.acted.change, action: "comment", text },
          standing: { offer: true, action: "comment", repo: REPO, days: 30, label: `Approve and always allow comment in ${REPO} for 30 days` },
        },
      };
    });
    return { ...run, proposals };
  });
  return { ...json, runs };
}

/** Opens the first request's handler run with its sign-off offering a standing approval, ticks
 * it and signs off, which the agent refuses as changed: the card says "Changed since you
 * looked — review again", shows the change as it is now, unticked, and offers no Retry.
 * `openInbox` opens the Inbox's page (#3523). */
export async function openStaleSignOff(page, openInbox) {
  let changed = false;
  await page.route((url) => url.pathname === "/api/inbox/runs", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    // Read whole each time: the page's copy is this rewrite, which the agent's 304 wouldn't change.
    const headers = { ...route.request().headers() };
    delete headers["if-none-match"];
    const response = await route.fetch({ headers });
    return route.fulfill({ response, json: rewrite(await response.json(), changed) });
  });
  await page.route((url) => url.pathname === `/api/inbox/runs/${RUN}/proposals/2/sign-off`, (route) => {
    changed = true;
    return route.fulfill({ status: 409, json: { error: CHANGED, reason: "changed" } });
  });
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
  await openInbox();
  const row = page.locator('#inbox-list [data-request="1a2b3c4d"]');
  await row.locator(".inbox-row-open").click();
  const card = row.locator(`[data-proposal="${CARD}"]`);
  const always = page.locator(`#inbox-p-${CARD}-always`);
  await expect(always).not.toBeChecked();
  await always.check();
  await card.locator(`[data-inbox-focus="${CARD}-sign"]`).click();
  await expect(page.locator(`#inbox-p-${CARD}-error`)).toContainText("Changed since you looked — review again");
  await expect(card.locator("pre.inbox-proposal-text")).toContainText(AFTER);
  await expect(always).not.toBeChecked();
  await expect(card.locator(`[data-inbox-focus="${CARD}-retry"]`)).toHaveCount(0);
  await card.scrollIntoViewIfNeeded();
}

/** Opens Settings › Inbox with two standing approvals, one used, the other not yet. */
export async function openStandingList(page, openSettings) {
  const now = Date.now();
  const day = 24 * 3600 * 1000;
  const standing = [
    {
      id: "s1a2b3c4", handler: "review", action: "comment", repo: REPO, run: RUN, proposal: 2, used: 3,
      granted_ms: now - 2 * day, expires_ms: now + 28 * day, last_used_ms: now - 3600 * 1000,
    },
    {
      id: "s5d6e7f8", handler: "review", action: "review", repo: "github.com/acme/docs-site", run: RUN, proposal: 1, used: 0,
      granted_ms: now - 3600 * 1000, expires_ms: now + 30 * day - 3600 * 1000,
    },
  ].map((a) => ({
    ...a, granted: Math.floor(a.granted_ms / 1000), expires: Math.floor(a.expires_ms / 1000),
    ...(a.last_used_ms ? { last_used: Math.floor(a.last_used_ms / 1000) } : {}),
  }));
  await page.route((url) => url.pathname === "/api/inbox/standing-approvals", (route) =>
    route.request().method() === "GET" ? route.fulfill({ json: { standing, days: 30 } }) : route.fallback());
  await openSettings();
  const list = page.locator("#inbox-standing .inbox-standing-item");
  await expect(list).toHaveCount(2);
  await expect(list.first()).toContainText(`in ${REPO}`);
  await page.locator("#inbox-standing-section").scrollIntoViewIfNeeded();
}
