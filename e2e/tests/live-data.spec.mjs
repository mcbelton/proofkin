// The page's live data (#2565 rules 5 and 11, #2619), on the test agent at 1440 px in the light
// theme (the live-data project): the feed, Tasks and the evidence runs change by themselves as
// the agent's stream brings news. Rule 5: Pause live updates holds them still, says how many
// updates wait, and Resume shows what waited (WCAG 2.2.2). Rule 11: each says how fresh it is;
// the stream lost, each says "Last seen …" under one "Reconnecting…" banner with the Lost
// contact status and nothing turns Failed; the agent back, the banner goes; and a hidden tab
// shown again, after the agent changed, reads the agent again. Both rules gate: a finding fails
// the test, naming the rule, check, element and measurement (ux/live-data.mjs says each check).
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { classify, describeNotFailing } from "../ux/rules.mjs";
import { checkPause, checkStale } from "../ux/live-data.mjs";

const SIZE = { width: 1440, height: 900 };
test.use({ viewport: SIZE });

/** Keeps a screenshot of the page, and fails on the gating findings in `findings`. */
async function judge(page, testInfo, screen, findings) {
  const theme = testInfo.project.use.colorScheme ?? "light";
  const where = `${screen} at ${SIZE.width} px, ${theme}`;
  await testInfo.attach(where, { body: await page.screenshot(), contentType: "image/png" });
  const found = findings.map((f) => ({ screen, width: SIZE.width, theme, ...f }));
  const sorted = classify(found, { screen, width: SIZE.width, theme });
  await testInfo.attach("ux-failures", { body: JSON.stringify(sorted.failing, null, 2), contentType: "application/json" });
  await testInfo.attach("ux-known", { body: JSON.stringify(sorted.known, null, 2), contentType: "application/json" });
  await testInfo.attach("ux-reported", { body: JSON.stringify(sorted.reported, null, 2), contentType: "application/json" });
  const notFailing = describeNotFailing(sorted, where);
  if (notFailing) console.log(notFailing);
  expect(sorted.failing, `${where}: ${sorted.failing.length} UX failure(s)\n${describeFailures(sorted.failing)}`).toEqual([]);
}

test("rule 5: Pause live updates holds the feed, Tasks and the evidence runs, says what waits, and Resume shows it", async ({ page, agent }, testInfo) => {
  await judge(page, testInfo, "Live data: Pause live updates", await checkPause(page, agent));
});

test("rule 11: the live parts say how fresh they are, and a lost stream shows Last seen and one Reconnecting… banner, never Failed", async ({ page, agent }, testInfo) => {
  await judge(page, testInfo, "Live data: stale and lost", await checkStale(page, agent));
});
