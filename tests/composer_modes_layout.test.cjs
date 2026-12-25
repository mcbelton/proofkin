// Real layout, not fake-page.cjs: composer-layout.spec.mjs supplies the signed-in Playwright
// page and keeps the screenshots in the same UX report as the other screens.
"use strict";
const assert = require("node:assert/strict");
const { run, showsWhole } = require("./composer_layout.test.cjs");
if (require.main === module) run("--grep", "Composer at");

// The longest reason Lead can't send (ui/develop.js, DEVELOP_NO_REPO), with its link.
const LONG_REASON = "To start a session, link a repository to a folder this agent shares (Settings › GitHub and the tracker › Link repo): a lead reads its code.";
const REFUSED_PLAN = {
  ok: false, steps: 1, claims: 0,
  problems: [{ error: true, step: "build", message: "no peer is named nobody", fixes: [{ label: "Use builder-one", edits: [] }] }],
  estimate: { text: "About 1 premium request", steps: [{ text: "build: 1 premium request" }] },
};

async function namedControls(root, expect) {
  const controls = root.locator("button:visible, select:visible, input:visible, textarea:visible, summary:visible");
  for (const control of await controls.all()) {
    await expect(control).toHaveAccessibleName(/\S/);
  }
}

async function checkMode(page, mode, testInfo, expect) {
  const form = page.locator("#composer");
  await form.locator(`button[data-mode="${mode}"]`).click();
  if (mode === "task") {
    await form.locator("#provider").selectOption("copilot");
    await form.locator("#target").selectOption({ label: "builder-one" });
    await form.locator("#share").selectOption("app");
    for (const name of ["Provider", "Run on", "Model", "Reasoning", "Folder"]) {
      await form.getByRole("combobox", { name, exact: true }).waitFor();
    }
  } else if (mode === "develop") {
    await form.locator("#develop-usage").waitFor();
  } else {
    await form.locator("#plan-from-issue").waitFor();
  }
  const input = form.locator(mode === "develop" ? "#develop-input" : "#composer-input");
  await input.waitFor();
  await page.evaluate(() => document.fonts.ready);
  const width = page.viewportSize().width;
  const where = `${mode} composer at ${width} px, ${testInfo.project.name}`;
  const shot = testInfo.outputPath(`composer-${mode}-${width}.png`);
  await page.screenshot({ path: shot, fullPage: true });
  await testInfo.attach(where, { path: shot, contentType: "image/png" });

  const layout = await form.evaluate((node) => {
    const rect = (element) => element.getBoundingClientRect();
    const toolbar = node.querySelector(".composer-top");
    const controls = [...toolbar.querySelectorAll("button, select, input")].filter((c) => c.getClientRects().length);
    const centers = controls.map((c) => rect(c).top + rect(c).height / 2).sort((a, b) => a - b);
    const rows = centers.filter((y, i) => !i || y - centers[i - 1] > 4);
    const footer = rect(node.querySelector(".composer-card .composer-footer"));
    const send = rect(node.querySelector("#send-btn"));
    const plus = rect(node.querySelector("#composer-images-add"));
    return {
      rows, overflow: node.scrollWidth - node.clientWidth,
      footer: [footer.top, footer.bottom, footer.right],
      send: [send.top, send.bottom, send.right], plus: [plus.top, plus.bottom],
      bounds: [rect(node).top, rect(node).bottom],
    };
  });
  const details = `${where}: ${JSON.stringify(layout)}`;
  assert.ok(layout.rows.length > 0 && layout.rows.length <= (width === 390 ? 2 : 1), details);
  assert.equal(layout.overflow, 0, details);
  const [top, bottom, right] = layout.footer;
  assert.ok(top >= layout.bounds[0] && bottom <= layout.bounds[1] + 1, details);
  assert.ok(layout.send[0] >= top && layout.send[1] <= bottom && Math.abs(layout.send[2] - right) < 1, details);
  assert.ok(layout.plus[0] < layout.send[1] && layout.plus[1] > layout.send[0], details);
  await namedControls(form, expect);

  const tabTo = async (control) => {
    await page.keyboard.press("Tab");
    await expect(control).toBeFocused();
  };
  if (mode !== "develop") {
    await page.locator("#composer-toggle").focus();
    await tabTo(form.locator(`button[data-mode="${mode}"]`));
    const toolbar = mode === "task" ? ["provider", "target", "model", "effort", "share"]
      : ["playbook-pick", "plan-draft-open", "plan-from-issue", "plan-expand", "schedule-open"];
    for (const id of toolbar) await tabTo(form.locator(`#${id}`));
    await tabTo(input);
  } else {
    // The seeded lead is already answering. Its settings precede the draft and Send is disabled.
    await expect(form.locator("#send-btn")).toBeDisabled();
    await input.focus();
  }
  await tabTo(form.locator("#composer-images-add"));
  if (mode === "develop") await tabTo(form.getByRole("radio", { name: "Write" }));
  else await tabTo(form.locator(`[popovertarget="${mode === "plan" ? "plan-options" : "task-tools"}"]`));
  await tabTo(form.locator(".composer-help"));
  if (mode !== "develop") await tabTo(form.locator("#send-btn"));

  await input.press("Shift+Enter");
  await expect(input).toHaveValue("\n");
  await input.press("Enter");
  await expect(input).toHaveValue(mode === "plan" ? "\n\n" : "\n");
  await input.fill("");

  if (mode === "plan") {
    const lines = await input.evaluate((box) => {
      const css = getComputedStyle(box);
      return (box.clientHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom)) / parseFloat(css.lineHeight);
    });
    assert.ok(Math.abs(lines - 6) < 0.1, `Plan has ${lines} visible rows`);
    assert.equal(await form.locator("#composer-plan-hint").isVisible(), false);
    await form.locator(".composer-help").click();
    await form.locator("#composer-plan-hint").waitFor();
    await page.keyboard.press("Escape");
    await form.locator('[popovertarget="plan-options"]').click();
    await form.locator("#plan-kind").waitFor();
    await namedControls(form.locator("#plan-options"), expect);
    // Schedule must be able to point to a missing issue even after Options was closed.
    await form.locator("#plan-track-kind").selectOption("issue");
    await page.keyboard.press("Escape");
    await form.locator("#schedule-open").click();
    await form.locator("#plan-options input:focus").waitFor();
    // A refused plan's errors, fixes and estimate stay in view under the six rows.
    await form.locator("#plan-track-kind").selectOption("new");
    await page.keyboard.press("Escape");
    if (width !== 390) await page.setViewportSize({ width: 1396, height: 768 });
    await page.route("**/api/plans/check", (route) => route.fulfill({ json: REFUSED_PLAN }));
    await input.fill("- build @nobody: Build it");
    await input.press("Control+Enter");
    const check = form.locator("#plan-problems");
    await expect(check).toContainText("Can't run yet:");
    for (const part of [check.locator("li.bad"), check.getByRole("button", { name: "Use builder-one" }), check.locator("p.plan-estimate")]) {
      await expect.poll(() => showsWhole(part), `${where}: the plan's check shows whole`).toBe(true);
    }
  } else if (mode === "task") {
    await form.locator('[popovertarget="task-tools"]').click();
    await form.locator("#check-options input").first().check();
    await form.locator("#attempts").waitFor();
    await namedControls(form.locator("#task-tools"), expect);
  } else {
    await form.getByRole("radio", { name: "Preview" }).click();
    await form.locator("#develop-input-preview").waitFor();
    await form.getByRole("radio", { name: "Write" }).click();
    await input.waitFor();
    // A long reason wraps, its link in view. Set and measured at once: a live update puts the
    // seeded lead's own reason back.
    const reason = await form.evaluate((node, text) => {
      node.querySelector("#develop-why").textContent = text;
      node.querySelector("#develop-setup").hidden = false;
      node.scrollTop = 0;
      const status = node.querySelector(".develop-status");
      const link = node.querySelector("#develop-setup a").getBoundingClientRect();
      const [line, box] = [status.getBoundingClientRect(), node.getBoundingClientRect()];
      node.querySelector("#develop-setup").hidden = true;
      return {
        link: [link.left, link.top, link.right, link.bottom],
        within: [line.left, Math.max(line.top, box.top), line.right, Math.min(line.bottom, box.bottom)],
      };
    }, LONG_REASON);
    const [linkLeft, linkTop, linkRight, linkBottom] = reason.link;
    const [left, upper, end, lower] = reason.within;
    assert.ok(linkRight > linkLeft && linkLeft >= left - 1 && linkRight <= end + 1
      && linkTop >= upper - 1 && linkBottom <= lower + 1, `${where}: Set up GitHub is in view: ${JSON.stringify(reason)}`);
    // A long draft and a server error mustn't push the alert behind the writing area. Set and
    // measured at once too: a live update of the lead's turn moves the card between two measures.
    await input.fill("Check the board.\n".repeat(20));
    const error = await form.locator('#develop-error[role="alert"]').evaluate((node) => {
      node.textContent = "The lead couldn't answer. ".repeat(6);
      const alert = node.getBoundingClientRect();
      const card = node.closest("#composer").querySelector(".composer-card").getBoundingClientRect();
      return { height: alert.height, bottom: alert.bottom, card: card.top, content: node.scrollHeight, box: node.clientHeight };
    });
    const measured = `${where}: ${JSON.stringify(error)}`;
    assert.ok(error.height > 0 && error.bottom <= error.card, `Lead error is above the draft: ${measured}`);
    assert.ok(error.content <= error.box, `the whole Lead error shows: ${measured}`);
  }
}

module.exports = function composerModes(test, expect) {
  for (const viewport of [{ width: 390, height: 844 }, { width: 1440, height: 900 }]) {
    test.describe(`Composer at ${viewport.width} px`, () => {
      test.use({ viewport });
      for (const [mode, name] of [["task", "Run task"], ["plan", "Plan"], ["develop", "Lead"]]) {
        test(`${name} keeps its controls and footer`, ({ signedIn }, testInfo) => checkMode(signedIn, mode, testInfo, expect));
      }
    });
  }
};
