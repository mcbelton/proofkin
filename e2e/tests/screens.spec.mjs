// The UX check (issue #1395): every screen and dialog of the web UI, on the test agent, at
// 390 (a phone, rule 15 of #2565), 1024, 1440 and 1920 px wide (or the window sizes a screen
// names), in the light and dark themes (the projects). Each test opens its screen as a person
// does, keeps a screenshot of it, and fails on what the gating checks find (overflow, misaligned
// rows, text under 12 px, words broken across lines, serious accessibility issues under WCAG 2.2
// AA and best practice, targets under 24 × 24 px, a focused control hidden whole, and the
// screen's own assertions, and on the request from outside, rule 12: a request sent to another
// host, its hidden characters unmarked or the page's CSP without img-src 'self' data:; on every
// screen, rule 13's trust labels and rule 14: an approval the agent refused as changed that the
// page doesn't say is "Changed since you looked — review again", or still offers to Retry),
// naming the screen, width, theme, rule, check, element and
// measurement. A known finding (KNOWN in ux/rules.mjs) and a report-only rule's finding are
// printed on every run, by rule and screen, and don't fail it.
import { test, expect } from "../ux/fixtures.mjs";
import { SCREENS } from "../ux/screens.mjs";
import { uxFailures, focusFailures, describeFailures } from "../ux/run.mjs";
import { PHONE_WIDTH, classify, describeNotFailing, ruleOf } from "../ux/rules.mjs";
import { watchStale } from "../ux/stale-approvals.mjs";

/** The window sizes: each width with a usual height for it. */
const SIZES = [
  { width: PHONE_WIDTH, height: 844 },
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
  { width: 1920, height: 1080 },
];

for (const screen of SCREENS) {
  test.describe(screen.name, () => {
    for (const size of screen.sizes ?? SIZES) {
      test.describe(`${size.width} px`, () => {
        test.use({ viewport: size });

        const check = async (page, agent, testInfo) => {
          const theme = testInfo.project.name;
          const watched = screen.watch ? await screen.watch(page, agent) : null;
          // Rule 14 (ux/stale-approvals.mjs): an approval refused as changed, on any screen.
          const stale = watchStale(page, { expected: Boolean(screen.stale) });
          await screen.open(page, { plans: agent.plans, conversations: agent.conversations, runs: agent.runs });
          const where = `${screen.name} at ${size.width} px, ${theme}`;
          const { failures, violations } = await uxFailures(page, screen);
          if (watched) failures.push(...(await watched.failures()));
          failures.push(...(await stale.failures()));
          const shot = testInfo.outputPath(`${screen.name.replace(/[^\w]+/g, "-")}-${size.width}-${theme}.png`.toLowerCase());
          await page.screenshot({ path: shot, fullPage: true });
          await testInfo.attach(where, { path: shot, contentType: "image/png" });
          await testInfo.attach("accessibility", { body: JSON.stringify(violations, null, 2), contentType: "application/json" });
          // Focusing each control moves the focus and scrolls: after the screenshot.
          failures.push(...(await focusFailures(page, screen)));
          const found = failures.map((f) => ({ screen: screen.name, width: size.width, theme, ...f, rule: ruleOf(f, size.width) }));
          const sorted = classify(found, { screen: screen.name, width: size.width, theme });
          await testInfo.attach("ux-failures", { body: JSON.stringify(sorted.failing, null, 2), contentType: "application/json" });
          await testInfo.attach("ux-known", { body: JSON.stringify(sorted.known, null, 2), contentType: "application/json" });
          await testInfo.attach("ux-reported", { body: JSON.stringify(sorted.reported, null, 2), contentType: "application/json" });
          const notFailing = describeNotFailing(sorted, where);
          if (notFailing) console.log(notFailing);
          expect(sorted.failing, `${where}: ${sorted.failing.length} UX failure(s)\n${describeFailures(sorted.failing)}`).toEqual([]);
        };
        // A screen whose squads the shared agent hasn't opens on an agent that has them
        // (fixtures.mjs): Playwright starts a fixture only for the tests that ask for it.
        if (screen.agent === "squads") {
          test("has no UX failures", ({ squadsSignedIn, squadsAgent }, testInfo) => check(squadsSignedIn, squadsAgent, testInfo));
        } else {
          test("has no UX failures", ({ signedIn, agent }, testInfo) => check(signedIn, agent, testInfo));
        }
      });
    }
  });
}
