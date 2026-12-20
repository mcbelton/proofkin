// The web UI performance check (#3185, part of #3186): its own Playwright configuration, so the
// UX check's runs (../playwright.config.mjs, whose tests are in ../tests) never start it. Its
// tests run one at a time, each alone in its worker, in a headless Chromium kept from slowing a
// page it thinks is in the background. Two projects: `perf`, the check itself (perf.spec.mjs),
// and `regressions`, the check's own tests on regressions put into the page
// (regressions.spec.mjs). Run them from e2e/ with `npm run perf` and `npm run perf:regressions`
// (docs/web-ui.md, The performance check).
import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  testMatch: /\.spec\.mjs$/,
  outputDir: "../test-results/perf",
  forbidOnly: Boolean(process.env.CI),
  // A retry would measure again and hide a slow first run.
  retries: 0,
  workers: 1,
  fullyParallel: false,
  // The agent's start (the fixture, about a minute), two minutes of live updates, and the rest.
  timeout: 20 * 60000,
  expect: { timeout: 30000 },
  reporter: [["list"]],
  use: {
    ...devices["Desktop Chrome"],
    headless: true,
    viewport: { width: 1440, height: 900 },
    locale: "en-US",
    timezoneId: "UTC",
    screenshot: "off",
    trace: "off",
    video: "off",
    launchOptions: {
      args: [
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-renderer-backgrounding",
      ],
    },
  },
  projects: [
    { name: "perf", testMatch: /(^|[\\/])perf\.spec\.mjs$/ },
    { name: "regressions", testMatch: /(^|[\\/])regressions\.spec\.mjs$/ },
  ],
});
