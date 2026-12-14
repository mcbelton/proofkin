// The UX check's fixtures: `agent`, the test agent (agent/start.mjs), started once for each
// worker and stopped when it ends; `signedIn`, the page opened with the agent's link; and
// `squadsAgent` and `squadsSignedIn`, the same for a test agent of its own whose squads file has
// New from an idea's long squad (idea.mjs), started only in a worker that runs a screen naming
// it (`agent: "squads"` in screens.mjs), so no other screen sees the squad.
import { test as base, expect } from "@playwright/test";
import { startAgent } from "../agent/start.mjs";
import { LONG_SQUAD } from "./idea.mjs";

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
  agent: workerAgent(),
  squadsAgent: workerAgent({
    squads: [{ name: LONG_SQUAD.name, members: LONG_SQUAD.members.map((m) => m.name) }],
  }),
  signedIn: async ({ page, agent }, use) => use(await signIn(page, agent)),
  squadsSignedIn: async ({ page, squadsAgent }, use) => use(await signIn(page, squadsAgent)),
});

export { expect };
