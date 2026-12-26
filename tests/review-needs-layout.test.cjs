// Real line wrapping and keyboard focus, run by the UX check's dialogs project.
"use strict";
if (require.main === module) {
  const cwd = require("node:path").join(__dirname, "..", "e2e");
  const cli = require.resolve("@playwright/test/cli", { paths: [cwd] });
  require("node:child_process").execFileSync(process.execPath,
    [cli, "test", "--project", "dialogs", "--grep", "Mark handled"], { cwd, stdio: "inherit" });
}

module.exports = function reviewNeeds(test, expect) {
  test("one line in Needs you opens the step and Mark handled returns to it", async ({ signedIn: page }) => {
    await page.setViewportSize({ width: 1024, height: 768 });
    const tab = page.locator("#tasks-pane-tab");
    if (await tab.isVisible()) await tab.click();
    const toggle = page.locator('#tasks-pane-toggle[aria-expanded="false"]');
    if (await toggle.isVisible()) await toggle.click();
    const cause = "1 review thread needs you: a comment arrived after the last available review round";
    const task = {
      id: 397600, plan: 397600, step: "ship", started_ms: 1, target: "builder-one:app",
      status: "running", provider: "copilot", pull_request: true, title: "Ship",
      pull: { number: 7, url: "https://github.com/acme/app/pull/7" },
      progress: {
        phase: "pull_request", waiting: "person", text: "Earlier git push failed: rejected",
        needs: {
          cause,
          threads: [{ id: "T1", path: "lib.rs", line: 3, url: "https://github.com/acme/app/pull/7#discussion_r1", why: "No rounds left." }],
          actions: [{ action: "mark_handled", what: "Reply and resolve this thread." }],
        },
      },
    };
    await page.evaluate((task) => window.applyEvent({ type: "task", task }), task);
    const row = page.locator('[data-needs-you="task:397600"]');
    const more = page.locator("#needs-you-fold summary");
    await expect(row.or(more).first()).toBeVisible();
    if (!(await row.isVisible())) await more.click();
    const why = row.locator(".needs-you-why");
    await expect(why).toHaveText(cause);
    await expect(why).toBeVisible();
    expect(await why.evaluate((node) => {
      const range = document.createRange();
      range.selectNodeContents(node);
      return new Set([...range.getClientRects()].map((r) => r.top)).size;
    })).toBe(1);
    await row.getByRole("button").click();
    const card = page.locator("#task-397600");
    await expect(card).toBeFocused();
    await expect(card).not.toContainText("rejected");
    const mark = card.getByRole("button", { name: "Mark handled…" });
    await mark.click();
    await expect(page.locator("#mark-handled-cancel")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(mark).toBeFocused();
  });
};
