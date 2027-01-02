// The UX check of the web UI (issue #1395): Playwright runs tests/ against the test agent
// (agent/start.mjs), headless, in the light and dark themes. See README.md, "The UX check".
//
// Each Playwright worker starts an agent of its own on a port the system picks, and its pages
// open that agent's link (ux/fixtures.mjs): no address is set here. E2E_OUTPUT_DIR names a folder
// for what a run writes (test-results/ and ux-report/), so that two runs in one checkout don't
// empty each other's. Unset, it is this one, where CI collects them.
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, devices } from "@playwright/test";

const output = path.resolve(path.dirname(fileURLToPath(import.meta.url)), process.env.E2E_OUTPUT_DIR || ".");
// Playwright takes its base address from this variable: one inherited would be another agent's.
delete process.env.PLAYWRIGHT_TEST_BASE_URL;

export default defineConfig({
  testDir: "tests",
  outputDir: path.join(output, "test-results"),
  fullyParallel: true,
  forbidOnly: Boolean(process.env.CI),
  // The measurements don't change from one try to the next: a retry would only repeat them.
  retries: 0,
  workers: process.env.CI ? 3 : undefined,
  timeout: 120000,
  expect: { timeout: 20000 },
  reporter: [
    ["list"],
    ["json", { outputFile: path.join(output, "ux-report", "report.json") }],
    ["html", { outputFolder: path.join(output, "ux-report", "html"), open: "never" }],
    ["./ux/summary-reporter.mjs", { outputFile: path.join(output, "ux-report", "summary.md") }],
  ],
  use: {
    ...devices["Desktop Chrome"],
    screenshot: "on",
    trace: "retain-on-failure",
    // A video of each failing screen adds nothing its screenshot and measurements don't say.
    video: "off",
    reducedMotion: "reduce",
    locale: "en-US",
    timezoneId: "UTC",
  },
  projects: [
    { name: "self-test", testMatch: /self-test\.spec\.mjs/ },
    // The page's connections to the agent (#2020): its live stream, hidden tabs, held requests.
    { name: "streams", testMatch: /streams\.spec\.mjs/ },
    // The page's scripts (#3183): the release bundle when the binary embeds one (ux.yml).
    { name: "page-scripts", testMatch: /page-scripts\.spec\.mjs/ },
    // How far the page itself scrolls (#3694): never past its panes.
    { name: "page-scroll", testMatch: /page-scroll\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "composer", testMatch: /composer-layout\.spec\.mjs/, use: { colorScheme: "light" } },
    // A plan's card with more steps than it has room for (#4825), gone through with Tab.
    { name: "plan-card", testMatch: /plan-card\.spec\.mjs/, use: { colorScheme: "light" } },
    // New worker and Edit… of a digital worker (#4550), on a worker its own routes answer.
    { name: "worker-dialog", testMatch: /worker-dialog-layout\.spec\.mjs/, use: { colorScheme: "light" } },
    // A folder only a digital worker shares, in its row and its Edit… (#4549).
    { name: "worker-row", testMatch: /worker-row-layout\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "light", testMatch: /screens\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "dark", testMatch: /(?:screens|composer-layout)\.spec\.mjs/, use: { colorScheme: "dark" } },
    // The confirm dialog's contract and closing a changed form (#2565, rules 8 and 9), with
    // friction by recoverability (#2672).
    { name: "dialogs", testMatch: /dialog-contract\.spec\.mjs/, use: { colorScheme: "light" } },
    // New topic (#4594): it fits a 961 × 920 window, one height for its sources, its drop area.
    { name: "kb-new-dialog-light", testMatch: /kb-new-dialog\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "kb-new-dialog-dark", testMatch: /kb-new-dialog\.spec\.mjs/, use: { colorScheme: "dark" } },
    // The live data (#2565 rules 5 and 11, #2619): Pause live updates, and the stale and lost
    // states, on an agent of its own, as its tests drop the page's stream and hold its updates.
    { name: "live-data", testMatch: /live-data\.spec\.mjs/, use: { colorScheme: "light" } },
    // A recoverable action's Undo (#2672) and busy buttons (#2670): on agents of their own, as
    // their tests add and remove handlers the screens' tests would count.
    { name: "recoverable-light", testMatch: /recoverable\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "recoverable-dark", testMatch: /recoverable\.spec\.mjs/, use: { colorScheme: "dark" } },
    // Set up answering here (#1847), walked with the keyboard: on agents of their own, as its
    // tests add places and topics the screens' tests would count.
    { name: "standin-setup-light", testMatch: /standin-setup\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "standin-setup-dark", testMatch: /standin-setup\.spec\.mjs/, use: { colorScheme: "dark" } },
    // A repository's Inbox settings and Settings › Inbox's Assigned work (#2564): on agents of
    // their own, as its tests save assigned-work members the screens' tests would show.
    { name: "inbox-settings-light", testMatch: /inbox-settings\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "inbox-settings-dark", testMatch: /inbox-settings\.spec\.mjs/, use: { colorScheme: "dark" } },
    // Settings › Merging › Ask code owners for approval and the Work IQ card's Check a channel…
    // (#4783), on repositories and teams its own routes answer, at a laptop's window and a phone's.
    { name: "approval-messages-light", testMatch: /approval-messages\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "approval-messages-dark", testMatch: /approval-messages\.spec\.mjs/, use: { colorScheme: "dark" } },
    // Settings › Stand-in's Messages (#2749): its list and reading pane on 56 synthetic messages
    // its own routes answer, at a desktop's window and a phone's.
    { name: "standin-messages-light", testMatch: /standin-messages\.spec\.mjs/, use: { colorScheme: "light" } },
    { name: "standin-messages-dark", testMatch: /standin-messages\.spec\.mjs/, use: { colorScheme: "dark" } },
  ],
});
