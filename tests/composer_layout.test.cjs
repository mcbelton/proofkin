// Chat's actual layout (#3742), not the simulated pane sizes in layout.test.cjs.
// Run the whole composer project directly with node after the UX check's setup.
function run(...args) {
  const cwd = require("node:path").join(__dirname, "..", "e2e");
  const cli = require.resolve("@playwright/test/cli", { paths: [cwd] });
  require("node:child_process").execFileSync(process.execPath,
    [cli, "test", "--project", "composer", "--workers=1", ...args], { cwd, stdio: "inherit" });
}
if (require.main === module) run();

/** Whether all of `locator` shows in the composer as it stands: no box around it, up to the
 * composer itself, has cut it off or scrolled it away. */
function showsWhole(locator) {
  return locator.evaluate((node) => {
    const box = node.getBoundingClientRect();
    if (!box.width || !box.height) return false;
    for (let around = node.parentElement; around; around = around.parentElement) {
      const { overflowX, overflowY, display } = getComputedStyle(around);
      if (display !== "contents" && (overflowX !== "visible" || overflowY !== "visible")) {
        const edge = around.getBoundingClientRect();
        if (box.top < edge.top - 1 || box.bottom > edge.bottom + 1 || box.left < edge.left - 1 || box.right > edge.right + 1) return false;
      }
      if (around.id === "composer") return true;
    }
    return false;
  });
}

module.exports = function composerCases(test, expect) {
  const height = async (page, selector) => (await page.locator(selector).boundingBox()).height;
  // toBeInViewport measures an alert's box, not the words scrolled away inside it.
  const expectUnclipped = async (alert) => {
    const { content, box } = await alert.evaluate((node) => ({ content: node.scrollHeight, box: node.clientHeight }));
    expect(content, "the whole error shows").toBeLessThanOrEqual(box);
  };

  async function ask(page) {
    await page.locator("#chat-conversation").selectOption("ask");
    await page.locator("#chat-responder").selectOption({ label: "builder-one (Copilot)" });
    await expect(page.locator("#ask-feed .ask-turn")).toHaveCount(1);
    await expect(page.locator("#chat-input")).toHaveValue("");
  }

  // Use only controls present before the redesign, so the same cases print the baseline.
  for (const viewport of [{ width: 1396, height: 768 }, { width: 1440, height: 900 }]) {
    const size = `${viewport.width}x${viewport.height}`;
    test(`empty Ask an agent leaves the feed 60% of the main pane at ${size}`, async ({ signedIn: page }) => {
      await page.setViewportSize(viewport);
      await ask(page);
      const main = await height(page, "#main");
      const composer = await height(page, "#composer");
      const feed = await height(page, "#ask-feed");
      console.log(`${size} Ask an agent: composer ${composer}px, feed ${feed}px, main ${main}px (${(100 * feed / main).toFixed(1)}% feed)`);
      expect.soft(composer).toBeLessThanOrEqual(200);
      expect.soft(feed).toBeGreaterThanOrEqual(0.6 * main);
      expect(await page.evaluate(() => document.documentElement.scrollHeight)).toBe(viewport.height);
    });
  }

  test("Shift+Enter grows the question, long text scrolls and Enter sends and shrinks it", async ({ signedIn: page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await ask(page);
    await page.locator("#chat-lookup").uncheck();
    const input = page.locator("#chat-input");
    const empty = await height(page, "#chat-input");
    const main = await height(page, "#main");
    const sent = [];
    await page.route("**/api/chat/ask", async (route) => {
      const { prompt } = route.request().postDataJSON();
      sent.push(prompt);
      await route.fulfill({ json: { id: 3742, prompt, status: "done", output: "Done." } });
    });
    await input.fill("First line");
    await input.press("End");
    await input.press("Shift+Enter");
    await expect(input).toHaveValue("First line\n");
    const two = await height(page, "#chat-input");
    expect(two).toBeGreaterThan(empty);
    const long = Array.from({ length: 50 }, (_, i) => `Line ${i + 1}`).join("\n");
    await input.fill(long);
    expect(await height(page, "#chat-input")).toBeGreaterThan(two);
    const capped = await height(page, "#composer");
    expect(Math.abs(capped - 0.4 * main), "40% of the pane, allowing for borders").toBeLessThan(2);
    expect(await input.evaluate((box) => {
      box.scrollTop = box.scrollHeight;
      return box.scrollTop;
    })).toBeGreaterThan(0);
    await expect(page.locator("#send-btn")).toBeInViewport({ ratio: 1 });
    await input.press("Enter");
    await expect(input).toHaveValue("");
    expect(sent).toEqual([long]);
    expect(await height(page, "#chat-input")).toBe(empty);

    // A long rejection must still be visible with the full draft in the box.
    const error = "The responder is unavailable. ".repeat(20).trim();
    const refuse = (route) => route.fulfill({ status: 400, json: { error } });
    await page.route("**/api/chat/context-preview", refuse);
    await page.route("**/api/chat/ask", refuse);
    await page.locator("#chat-lookup").check();
    await input.fill(long);
    const lookupError = page.locator('#chat-lookup-error[role="alert"]');
    await expect(lookupError).toHaveText(error);
    await expect(lookupError).toBeInViewport({ ratio: 1 });
    await expectUnclipped(lookupError);
    await page.locator("#chat-lookup").uncheck();
    await expect(lookupError).toBeHidden();
    await input.press("Enter");
    const chatError = page.locator('#chat-error[role="alert"]');
    await expect(chatError).toHaveText(error);
    await expect(chatError).toBeInViewport({ ratio: 1 });
    await expectUnclipped(chatError);
    await expect(input).toHaveValue(long);
  });

  test("a dragged height survives reload until the splitter is double-clicked", async ({ signedIn: page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await ask(page);
    const original = await height(page, "#composer");
    const split = page.locator("#composer-split");
    const { x, y, width, height: h } = await split.boundingBox();
    await page.mouse.move(x + width / 2, y + h / 2);
    await page.mouse.down();
    await page.mouse.move(x + width / 2, y + h / 2 - 220);
    await page.mouse.up();
    const dragged = await height(page, "#composer");
    expect(dragged).toBe(Math.round(original) + 220);
    await page.reload();
    await expect(page.locator("#me-name")).toHaveText("boss");
    await ask(page);
    expect(await height(page, "#composer")).toBe(dragged);
    await split.dblclick();
    expect(await height(page, "#composer")).toBe(original);
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem("proofkin-layout")).composer.height)).toBeNull();
  });

  async function checkControls(page, kind) {
    const composer = page.locator("#composer");
    await expect(composer.locator(".segmented [role=radio]")).toHaveCount(4);
    await expect(composer.locator(".composer-footer .md-switch-option:visible")).toHaveText(["Write", "Preview"]);
    for (const control of await composer.locator("button:visible, select:visible, textarea:visible, input:visible").all()) {
      await expect(control).toHaveAccessibleName(/\S/);
    }
    const asking = kind === "Ask an agent";
    const stops = ['.segmented [data-mode="chat"]', "#chat-conversation"];
    await expect(page.locator("#chat-conversation")).toHaveAccessibleName("Conversation");
    if (asking) {
      await expect(page.locator("#chat-responder")).toHaveAccessibleName("Responder");
      await expect(page.locator("#chat-model")).toHaveAccessibleName("Model");
      await expect(page.locator("#chat-effort")).toHaveAccessibleName("Reasoning");
      stops.push("#chat-responder", "#chat-model", "#chat-effort");
    } else if (kind === "New private chat") {
      stops.push("#chat-select-all", ...await page.locator("#chat-recipient-options input").all());
    }
    stops.push("#chat-input");
    if (asking) stops.push("#composer-images-add");
    stops.push(".composer-footer .md-switch-option[aria-checked=true]:visible");
    if (asking) stops.push("#chat-lookup");
    stops.push(".composer-footer .composer-help", "#send-btn");
    await page.locator("#composer-toggle").focus();
    for (const stop of stops) {
      await page.keyboard.press("Tab");
      await expect(typeof stop === "string" ? composer.locator(stop) : stop).toBeFocused();
    }
  }

  async function checkPhone(page) {
    const rows = await page.locator("#composer .composer-top :is(button,select,input):visible").evaluateAll((controls) => {
      // Controls of different heights share a row when their vertical spans overlap.
      const boxes = controls.map((c) => c.getBoundingClientRect()).sort((a, b) => a.bottom - b.bottom);
      const ends = [];
      for (const box of boxes) if (!ends.length || box.top >= ends.at(-1)) ends.push(box.bottom);
      return ends.length;
    });
    expect(rows).toBeLessThanOrEqual(2);
    const send = page.locator(".composer-footer #send-btn");
    await expect(send).toBeInViewport({ ratio: 1 });
    const box = await send.boundingBox();
    for (const control of await page.locator(".composer-footer :is(button,input):visible").all()) {
      const { y, height } = await control.boundingBox();
      expect(Math.abs(y + height / 2 - box.y - box.height / 2)).toBeLessThan(2);
    }
  }

  for (const viewport of [{ width: 390, height: 844 }, { width: 1440, height: 900 }]) {
    test(`Chat controls, keyboard order and footer at ${viewport.width} px`, async ({ signedIn: page, agent }, testInfo) => {
      await page.setViewportSize(viewport);
      const capture = async (kind) => {
        const shot = testInfo.outputPath(`${kind.replaceAll(" ", "-")}-${viewport.width}.png`);
        await page.screenshot({ path: shot, fullPage: true });
        await testInfo.attach(`${kind} at ${viewport.width} px`, { path: shot, contentType: "image/png" });
        await checkControls(page, kind);
        if (viewport.width === 390) await checkPhone(page);
      };
      const picker = page.locator("#chat-conversation");
      await picker.selectOption("all");
      await expect(page.locator("#feed")).toBeVisible();
      await capture("All Peers");
      await page.locator(`#chat-list [data-conversation="${agent.conversations.private}"] .chat-item-open`).click();
      await expect(page.locator("#private-feed .msg")).toBeVisible();
      await capture("Private chat");
      await picker.selectOption("new");
      await page.locator("#chat-select-all").click();
      await checkControls(page, "New private chat");
      if (viewport.width === 390) await checkPhone(page);
      await ask(page);
      await capture("Ask an agent");
      await page.locator(".composer-footer .composer-help").click();
      await expect(page.locator("#chat-help")).toBeVisible();
      await expect(page.locator("#chat-help")).toContainText("Shift+Enter");
      await page.keyboard.press("Escape");
      await expect(page.locator("#chat-help")).toBeHidden();
      // The form + opens shows whole, even over a long question.
      await page.locator("#chat-input").fill("A line of the question.\n".repeat(20));
      await page.locator("#composer-images-add").click();
      await page.locator("#composer-images-add-menu [role=menuitem]").filter({ hasText: /^\s*Link/ }).click();
      for (const id of ["link", "pick-cancel", "pick-add"]) {
        await expect.poll(() => showsWhole(page.locator(`#composer-images-${id}`)), `#composer-images-${id} shows whole`).toBe(true);
      }
    });
  }
};
module.exports.run = run;
module.exports.showsWhole = showsWhole;
