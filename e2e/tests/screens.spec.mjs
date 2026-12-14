// The UX check (issue #1395): every screen and dialog of the web UI, on the test agent, at
// 1024, 1440 and 1920 px wide (or the window sizes a screen names), in the light and dark themes
// (the projects). Each test opens its
// screen as a person does, keeps a screenshot of it, and fails on what the checks find (overflow,
// misaligned rows, text under 12 px, words broken across lines, serious accessibility issues,
// and the screen's own assertions), naming the screen, width, theme, check, element and
// measurement.
import { test, expect } from "../ux/fixtures.mjs";
import { SCREENS } from "../ux/screens.mjs";
import { uxFailures, describeFailures } from "../ux/run.mjs";

/** The window sizes: each width with a usual height for it. */
const SIZES = [
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
  { width: 1920, height: 1080 },
];

for (const screen of SCREENS) {
  test.describe(screen.name, () => {
    for (const size of screen.sizes ?? SIZES) {
      test.describe(`${size.width} px`, () => {
        test.use({ viewport: size });

        test("has no UX failures", async ({ signedIn: page, agent }, testInfo) => {
          const theme = testInfo.project.name;
          await screen.open(page, { plans: agent.plans, conversations: agent.conversations, runs: agent.runs });
          const where = `${screen.name} at ${size.width} px, ${theme}`;
          const { failures, violations } = await uxFailures(page, screen);
          const shot = testInfo.outputPath(`${screen.name.replace(/[^\w]+/g, "-")}-${size.width}-${theme}.png`.toLowerCase());
          await page.screenshot({ path: shot, fullPage: true });
          await testInfo.attach(where, { path: shot, contentType: "image/png" });
          await testInfo.attach("accessibility", { body: JSON.stringify(violations, null, 2), contentType: "application/json" });
          const found = failures.map((f) => ({ screen: screen.name, width: size.width, theme, ...f }));
          await testInfo.attach("ux-failures", { body: JSON.stringify(found, null, 2), contentType: "application/json" });
          expect(failures, `${where}: ${failures.length} UX failure(s)\n${describeFailures(failures)}`).toEqual([]);
        });
      });
    }
  });
}
