// The UX check's fixtures: `agent`, the test agent (agent/start.mjs), started once for each
// worker and stopped when it ends; `signedIn`, the page opened with the agent's link; and
// `squadsAgent` and `squadsSignedIn`, the same for a test agent of its own whose squads file has
// New from an idea's long squad (idea.mjs), started only in a worker that runs a screen naming
// it (`agent: "squads"` in screens.mjs), so no other screen sees the squad.
//
// Every test also gets `pageErrors` (page-errors.mjs): an uncaught error in the page, or a
// script of the page that fails to load, fails the test once it ends, and the page's console
// errors are listed in its output. It watches the context of the test's `page`; a test that
// makes a context of its own (browser.newContext()) passes it to pageErrors.watch().
import { test as base, expect } from "@playwright/test";
import { startAgent } from "../agent/start.mjs";
import { LONG_SQUAD } from "./idea.mjs";
import { PageErrors } from "./page-errors.mjs";

/** Starts a test agent with `options` (startAgent's) for the worker, and stops it when it ends. */
const workerAgent = (options) => [
  // eslint-disable-next-line no-empty-pattern
  async ({}, use) => {
    const agent = await startAgent(options);
    try {
      await use(agent);
    } finally {
      await agent.stop();
    }
  },
  { scope: "worker", timeout: 300000 },
];

/** Opens `agent`'s page signed in. */
async function signIn(page, agent) {
  await page.goto(agent.link);
  await expect(page.locator("#me-name")).toHaveText("boss");
  return page;
}

export const test = base.extend({
  // Automatic, so a test with a context of its own has it too; it reports after the test's
  // pages and contexts have closed, as `context` below depends on it.
  pageErrors: [
    // eslint-disable-next-line no-empty-pattern
    async ({}, use, testInfo) => {
      const errors = new PageErrors();
      await use(errors);
      await errors.report(testInfo);
    },
    { auto: true },
  ],
  context: async ({ context, pageErrors }, use) => use(pageErrors.watch(context)),
  agent: workerAgent(),
  squadsAgent: workerAgent({
    squads: [{ name: LONG_SQUAD.name, members: LONG_SQUAD.members.map((m) => m.name) }],
  }),
  signedIn: async ({ page, agent }, use) => use(await signIn(page, agent)),
  squadsSignedIn: async ({ page, squadsAgent }, use) => use(await signIn(page, squadsAgent)),
});

export { expect };
