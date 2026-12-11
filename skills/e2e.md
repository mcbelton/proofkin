---
name: e2e
description: "Write Playwright end-to-end UX tests of a web app from its spec and test plan: every user flow with the keyboard, both themes, axe accessibility and screenshots"
---
# Write end-to-end UX tests

Write Playwright tests for the web app in this folder. They run headless in the folder's `e2e` check (`npx playwright test --reporter=line,json` unless its owner set another command), which keeps each test's result and screenshots, a trace and a video for each failure, and the accessibility violations axe finds.

## Read first
- The app's spec: `spec/SPEC.md` (user stories `US-n` and their acceptance criteria `AC-n`), and `spec/openapi.json` if present.
- Its test plan: `design/test-plan.md` (or the test plan the spec points to), and `prototype/` if present.
- How the app starts (README, `package.json` scripts) and what tests exist already. Extend an existing Playwright setup rather than starting another.

## Setup
- `@playwright/test` and `@axe-core/playwright` as dev dependencies in `package.json`, with the lockfile updated. Don't install browsers in the tests: the peer has them (`proofkin doctor` checks).
- `playwright.config.ts` (or `.js`) at the folder's root:
  - `testDir: "e2e"`; `webServer` starts the app (`command`, `url`, `reuseExistingServer: !process.env.CI`) so the check needs nothing else running.
  - Two projects, one per theme: `{ name: "light", use: { colorScheme: "light" } }` and `{ name: "dark", use: { colorScheme: "dark" } }`.
  - `use: { screenshot: "on", trace: "retain-on-failure", video: "retain-on-failure" }`, `retries: process.env.CI ? 1 : 0`.
  - No reporter that opens a browser; the check picks its own.
- No network calls outside the app, no real accounts or personal data: made-up names and values, test data the tests create.

## Tests
- **Each user flow**: a `test.describe` per story, named with its id (`US-1 sign in`), and a test per acceptance criterion named with its id (`AC-2 rejects a wrong password`). Every story in the spec has one.
- **With the keyboard**: drive each flow the way a keyboard user does: `page.keyboard.press("Tab")`, `Enter`, `Space`, `Escape`, arrow keys. Assert where focus is (`expect(locator).toBeFocused()`), that focus is visible and that dialogs return focus when they close. Use mouse clicks only where the criterion is about the mouse.
- **Locators**: by role, label and text (`getByRole`, `getByLabel`), as a user finds things; no CSS classes or XPath.
- **Both themes**: every test runs in both projects; assert nothing theme-specific that the spec doesn't say.
- **Accessibility**: on each screen and dialog, run axe and attach its violations, then assert there are none:
  ```ts
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa"]).analyze();
  await testInfo.attach("accessibility", { body: JSON.stringify(results.violations), contentType: "application/json" });
  expect(results.violations).toEqual([]);
  ```
  The attachment's name must be `accessibility`: the check lists its violations.
- **Screenshots**: at each step a reviewer would want to see, `await testInfo.attach("<what it shows>", { body: await page.screenshot(), contentType: "image/png" })`, besides the one Playwright takes at the end.
- **States**: the empty, error (each error a user can cause) and success states the spec describes.
- Each test independent: its own data, no order between tests, no fixed waits (`waitForTimeout`): wait for what the user would see.

## Finish
- Run the `e2e` check and make it pass; never weaken an assertion or skip a test to get there. A test that can't pass because the app is wrong: leave it failing and say which criterion the app breaks.
- Name each test in its criterion's claim in `evidence/claims.json` if the folder keeps claims.
- In your answer, list each story and criterion with its test, and any the tests don't cover and why.
