// New worker and Edit… of a digital worker as a browser lays them out (#4550), at 961x920: the
// height of the form, what stays in view while it scrolls, the Role box and the skills list.
// e2e/tests/worker-dialog-layout.spec.mjs supplies the signed-in Playwright page. Run directly
// with node after the UX check's setup.
"use strict";
if (require.main === module) {
  const cwd = require("node:path").join(__dirname, "..", "e2e");
  const cli = require.resolve("@playwright/test/cli", { paths: [cwd] });
  require("node:child_process").execFileSync(process.execPath,
    [cli, "test", "--project", "worker-dialog", "--workers=1"], { cwd, stdio: "inherit" });
}

const ROLE = "Tests the parser and the release pipeline: ".repeat(5).slice(0, 199).padEnd(200, ".");
const FOLDERS = ["app", "site", "docs", "tools"].map((name) => ({
  name, path: `/srv/repositories/${name}`, max_access: "full",
  mcp: name === "app" ? [{ server: "playwright", tools: ["browser_click", "browser_snapshot"], workiq: false, changes: false }] : [],
}));
const SKILLS = Array.from({ length: 38 }, (_, i) => ({
  name: `skill-${String(i + 1).padStart(2, "0")}`, description: `Does the kind of work number ${i + 1} is about`, source: "profile",
}));
Object.assign(SKILLS[11], { name: "code-review", description: "Reviews a change before it merges" });
Object.assign(SKILLS[29], { name: "release-notes", description: "Writes what a release changes" });
// The worker has the owner's 4 folders, and one that only it shares (#4549), whose part is taller.
const DESK = { name: "desk", path: "/srv/teams/platform/checkouts/2026/tester/desk", shared_by_owner: false };
const TESTER = {
  name: "tester", id: "w4550", role: ROLE, providers: ["copilot"], models: {}, folders: [...FOLDERS.map((f) => f.name), "desk"],
  folder_shares: [...FOLDERS.map(({ name, path }) => ({ name, path, shared_by_owner: true })), DESK],
  mcp: [{ folder: "desk", server: "files", tools: ["read", "list"], workiq: false, changes: false }], mcp_gone: [], workiq: false, skills: ["code-review", "release-notes"], skills_gone: [],
  memory: { context: [], lessons: null, retention_days: 90 }, squads: [], start_with_owner: true,
  paused: false, release: null, process: null, online: false, data_folder: "/srv/agents/tester",
};

module.exports = function workerDialogCases(test, expect, { uxProblems, tabTo }) {
  test.use({ viewport: { width: 961, height: 920 } });

  /** Opens Settings › Digital workers with the one worker; returns the changes the page sends. */
  async function openWorkers(page, agent) {
    const sent = [];
    await page.route(/\/api\/workers(\?.*)?$/, (route) => route.fulfill({ json: {
      profile: "boss", owner: null, can_own: true, workers: [TESTER], folders: FOLDERS, workiq: true,
      gh_accounts: [], signed_in: [{ provider: "copilot", account: "ada" }],
    } }));
    await page.route(/\/api\/workers\/tester$/, (route) => {
      const body = route.request().postDataJSON();
      sent.push([route.request().method(), body]);
      return route.fulfill({ json: { ...TESTER, ...body } });
    });
    await page.route(/\/api\/skills(\?.*)?$/, (route) => route.fulfill({ json: { skills: SKILLS } }));
    await page.route(/\/api\/factory\/agents(\?.*)?$/, (route) => route.fulfill({ json: {
      agents: [{ name: "triage", state: "active", active_version: "1.2.0" }],
    } }));
    await page.goto(agent.link);
    await expect(page.locator("#me-name")).toHaveText("boss");
    await page.evaluate(() => { location.hash = "#settings/workers"; });
    return sent;
  }

  async function openDialog(page, title) {
    await page.locator(title === "Edit…" ? "#worker-edit-tester" : "#add-worker-btn").click();
    await expect(page.locator("#worker-dialog")).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
  }

  /** The form's whole height, with what its scrolling part hides. */
  const formHeight = (page) => page.locator("#worker-form").evaluate((form) => {
    const hidden = [form, ...form.querySelectorAll("#worker-body")].map((n) => n.scrollHeight - n.clientHeight);
    return form.getBoundingClientRect().height + Math.max(...hidden);
  });
  const top = async (page, selector) => (await page.locator(selector).boundingBox()).y;

  test("Edit… shows Save without scrolling, and its form is at most 1300 px tall", async ({ page, agent }) => {
    await openWorkers(page, agent);
    await openDialog(page, "Edit…");
    await expect(page.locator("#worker-submit")).toBeInViewport({ ratio: 1 });
    await expect(page.locator("#worker-memory-none")).toContainText("Memory: none");
    await expect(page.locator("#worker-folders input[data-worker-folder]:checked")).toHaveCount(4);
    await expect(page.locator("#worker-folders .worker-unshared")).toHaveCount(1);
    const height = await formHeight(page);
    console.log(`961x920 Edit…: the form is ${height}px tall`);
    expect(height).toBeLessThanOrEqual(1300);
  });

  for (const title of ["Edit…", "New worker"]) {
    test(`${title} keeps its title, Cancel and Save in view while the form scrolls`, async ({ page, agent }) => {
      await openWorkers(page, agent);
      await openDialog(page, title);
      const pinned = ["#worker-h", "#worker-cancel", "#worker-submit"];
      const before = [];
      for (const part of pinned) before.push(await top(page, part));
      const scrolled = await page.locator("#worker-body").evaluate((body) => {
        body.scrollTop = body.scrollHeight;
        return body.scrollTop;
      });
      expect(scrolled, "the form is longer than its place").toBeGreaterThan(0);
      for (const [i, part] of pinned.entries()) {
        await expect(page.locator(part)).toBeInViewport({ ratio: 1 });
        expect(await top(page, part), part).toBe(before[i]);
      }
    });
  }

  test("Role shows the whole of a 200-character role with no scrolling in it", async ({ page, agent }) => {
    await openWorkers(page, agent);
    await openDialog(page, "Edit…");
    const role = page.locator("#worker-role");
    await expect(role).toHaveValue(ROLE);
    await expect(page.locator("#worker-role-count")).toHaveText("200 of 200 characters");
    const size = () => role.evaluate((box) => ({
      wide: box.scrollWidth - box.clientWidth, tall: box.scrollHeight - box.clientHeight, height: box.offsetHeight,
    }));
    const full = await size();
    expect(full.wide).toBeLessThanOrEqual(0);
    expect(full.tall).toBeLessThanOrEqual(0);
    await role.fill("Tests");
    const short = await size();
    expect(short.height, "the box grows with its text").toBeLessThan(full.height);
  });

  test("the skills filter narrows as you type, and a hidden ticked skill is still saved", async ({ page, agent }) => {
    const sent = await openWorkers(page, agent);
    await openDialog(page, "Edit…");
    const rows = page.locator("#worker-skills label:visible");
    const count = page.locator("#worker-skill-count");
    await expect(rows).toHaveCount(38);
    await expect(rows.nth(0)).toContainText("code-review Reviews a change before it merges");
    await expect(rows.nth(1)).toContainText("release-notes");
    await expect(count).toHaveText("2 of 38 ticked");
    const list = await page.locator("#worker-skills").evaluate((box) => ({
      row: box.querySelector("label").getBoundingClientRect().height, height: box.clientHeight, content: box.scrollHeight,
    }));
    expect(list.content, "the list scrolls inside").toBeGreaterThan(list.height);
    expect(Math.floor(list.height / list.row), "about 6 lines show").toBeGreaterThanOrEqual(5);
    expect(Math.floor(list.height / list.row), "about 6 lines show").toBeLessThanOrEqual(8);

    const filter = page.getByLabel("Filter skills");
    await filter.pressSequentially("release");
    await expect(rows).toHaveCount(1);
    await filter.fill("skill-07");
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText("skill-07");
    const seventh = page.locator('#worker-skills input[value="skill-07"]');
    await seventh.focus();
    await page.keyboard.press("Space");
    await expect(seventh).toBeChecked();
    await expect(seventh).toBeFocused();
    await expect(count).toContainText("3 of 38 ticked");
    await page.locator("#worker-submit").click();
    await expect(page.locator("#worker-dialog")).toBeHidden();
    expect(sent).toEqual([["PATCH", { skills: ["code-review", "release-notes", "skill-07"] }]]);

    sent.length = 0;
    await openDialog(page, "Edit…");
    await expect(filter).toHaveValue("");
    await page.locator('#worker-skills input[value="code-review"]').uncheck();
    await page.locator("#worker-submit").click();
    await expect(page.locator("#worker-dialog")).toBeHidden();
    expect(sent).toHaveLength(1);
    expect(sent[0][1].skills).not.toContain("code-review");
  });

  test("Run a factory agent is only in New worker", async ({ page, agent }) => {
    await openWorkers(page, agent);
    await openDialog(page, "Edit…");
    await expect(page.locator("#worker-agents-field")).toBeHidden();
    await page.locator("#worker-cancel").click();
    await openDialog(page, "New worker");
    await expect(page.locator("#worker-agents-field")).toContainText("Run a factory agent");
    await expect(page.getByRole("button", { name: "Deploy… triage" })).toBeVisible();
  });

  test("Edit… works with the keyboard alone, and Escape closes it unchanged", async ({ page, agent }) => {
    const sent = await openWorkers(page, agent);
    const edit = page.locator("#worker-edit-tester");
    await expect(edit).toBeVisible();
    await edit.focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#worker-role")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.locator("#worker-dialog")).toBeHidden();
    await expect(edit).toBeFocused();

    await page.keyboard.press("Enter");
    await expect(page.locator("#worker-role")).toBeFocused();
    for (const name of ["Take it off: desk, from tester", "Share it as yours…: desk, from tester"]) {
      await tabTo(page, page.locator("#worker-dialog").getByRole("button", { name, exact: true }));
    }
    await tabTo(page, page.getByLabel("Filter skills"));
    await page.keyboard.type("skill-07");
    await expect(page.locator("#worker-skills label:visible")).toHaveCount(1);
    await tabTo(page, page.locator('#worker-skills input[value="skill-07"]'));
    await page.keyboard.press("Space");
    await tabTo(page, page.locator("#worker-memory-open"));
    await page.keyboard.press("Enter");
    await expect(page.locator("#worker-memory-field")).toBeVisible();
    await tabTo(page, page.locator("#worker-submit"));
    await page.keyboard.press("Enter");
    await expect(page.locator("#worker-dialog")).toBeHidden();
    expect(sent).toEqual([["PATCH", { skills: ["code-review", "release-notes", "skill-07"] }]]);
  });

  // Labels, contrast, target sizes, cut-off text and focus, in both themes, down to a phone.
  for (const theme of ["light", "dark"]) {
    for (const viewport of [{ width: 390, height: 844 }, { width: 961, height: 920 }]) {
      test(`the dialog has no UX failures (${theme}, ${viewport.width} px)`, async ({ page, agent }) => {
        await page.setViewportSize(viewport);
        await page.emulateMedia({ colorScheme: theme });
        await openWorkers(page, agent);
        for (const title of ["Edit…", "New worker"]) {
          await openDialog(page, title);
          await expect(page.locator("#worker-submit")).toBeInViewport({ ratio: 1 });
          const problems = await uxProblems(page, { screen: "Digital worker dialog", root: "#worker-dialog", theme });
          expect.soft(problems, `${title} (${theme}, ${viewport.width} px)`).toBe("");
          await page.locator("#worker-cancel").click();
          await expect(page.locator("#worker-dialog")).toBeHidden();
        }
      });
    }
  }
};
