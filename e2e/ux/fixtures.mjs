// The UX check's fixtures: `agent`, the test agent (agent/start.mjs), started once for each
// worker and stopped when it ends; and `signedIn`, the page opened with the agent's link.
import { test as base, expect } from "@playwright/test";
import { startAgent } from "../agent/start.mjs";

export const test = base.extend({
  agent: [
    // eslint-disable-next-line no-empty-pattern
    async ({}, use) => {
      const agent = await startAgent();
      try {
        await use(agent);
      } finally {
        await agent.stop();
      }
    },
    { scope: "worker", timeout: 300000 },
  ],
  signedIn: async ({ page, agent }, use) => {
    await page.goto(agent.link);
    await expect(page.locator("#me-name")).toHaveText("boss");
    await use(page);
  },
});

export { expect };
