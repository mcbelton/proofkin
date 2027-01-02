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
          actions: [
            { action: "mark_handled", what: "Reply and resolve this thread." },
            { action: "retry", what: "Ask for one more try at the failed check." },
          ],
        },
      },
    };
    const check = "running check clippy (2 of 3)";
    const draw = (stuck) => page.evaluate(({ task, stuck, check, cause }) => {
      const work = { plan: task.plan, task: task.id, step: task.step, peer: "builder-one",
        running: !stuck, stuck, status: stuck ? cause : check, why: stuck ? "The step needs a person" : null };
      const wait = { wait: "#7", text: "Waiting for #7 to merge: both change lib.rs", files: ["lib.rs"], work };
      window.applyEvent({ type: "task", task: stuck ? task : { ...task, progress: { phase: "checking", text: check } } });
      window.applyEvent({ type: "task", task: {
        id: 397602, plan: 397601, step: "edit", started_ms: 2, target: "builder-one:app",
        status: "waiting", provider: "copilot", title: "Update lib.rs", paused: { waits: [wait] },
        plan_run: { actions: ["start_without_waiting", "not_overlap"] },
      } });
    }, { task, stuck, check, cause });
    await draw(false);
    const moving = page.locator("#task-group-not-started #plan-397601 .plan-waits");
    await expect(moving).toContainText("Waiting for #7 to merge");
    await expect(moving).toContainText(check);
    await expect(page.locator('[data-needs-you="plan:397601"]')).toHaveCount(0);
    await moving.getByRole("link", { name: "Plan 397600's ship step" }).click();
    const card = page.locator("#task-397600");
    await expect(card).toBeFocused();
    await draw(true);
    const blocked = page.locator("#task-group-needs #plan-397601 .plan-waits");
    await expect(blocked).toContainText(cause);
    await expect(blocked.getByRole("button", { name: "Not a real overlap" })).toBeVisible();
    await expect(blocked.getByRole("button", { name: "Start without waiting" })).toBeVisible();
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
    await expect(card).toBeFocused();
    await expect(card).not.toContainText("rejected");
    await expect(card.getByRole("button", { name: "Try another round" })).toBeVisible();
    const mark = card.getByRole("button", { name: "Mark handled…" });
    await mark.click();
    await expect(page.locator("#mark-handled-cancel")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(mark).toBeFocused();
  });
};
