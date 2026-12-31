// A folder only a digital worker shares, in its row and its Edit…, as a browser shows it (#4549),
// at 961x920: what it says, its two actions, that Save keeps it, and the form that shares it.
// e2e/tests/worker-row-layout.spec.mjs supplies the signed-in Playwright page. Run directly with
// node after the UX check's setup.
"use strict";
if (require.main === module) {
  const cwd = require("node:path").join(__dirname, "..", "e2e");
  const cli = require.resolve("@playwright/test/cli", { paths: [cwd] });
  require("node:child_process").execFileSync(process.execPath,
    [cli, "test", "--project", "worker-row", "--workers=1"], { cwd, stdio: "inherit" });
}

const DESK = { name: "desk", path: "/srv/teams/platform/checkouts/2026/tester/desk" };
const SITE = { name: "site", path: "/srv/site" };
const SERVER = { folder: "desk", server: "files", tools: ["read", "list"], workiq: false, changes: false };
const MAIL = { folder: "desk", server: "workiq", tools: ["ask"], workiq: true, changes: false };
const worker = (deskShared) => ({
  name: "tester", id: "w4549", role: "Tests the parser", providers: ["copilot"], models: {}, folders: ["site", "desk"],
  folder_shares: [{ ...SITE, shared_by_owner: true }, { ...DESK, shared_by_owner: deskShared }],
  // Its tasks go without workiq, which the owner's folder gave it, until the owner shares desk.
  mcp: [SERVER, MAIL], mcp_gone: deskShared ? [] : [{ folder: "desk", server: "workiq", tools: ["ask"], changes: false, all: true }], workiq: false, skills: [], skills_gone: [],
  memory: { context: [], lessons: null, retention_days: 90 }, squads: [], start_with_owner: true,
  paused: false, release: null, process: null, online: false, data_folder: "/srv/agents/tester",
});
const PLACES = [["the row", "#worker-list"], ["Edit…", "#worker-dialog"]];

module.exports = function workerRowCases(test, expect, { uxProblems }) {
  test.use({ viewport: { width: 961, height: 920 } });

  /** Opens Settings › Digital workers with the one worker; returns the changes the page sends.
   * The owner shares desk once the page asks the agent to. */
  async function openWorkers(page, agent) {
    const sent = [];
    let shared = false;
    let now = worker(false);
    await page.route(/\/api\/workers(\?.*)?$/, (route) => route.fulfill({ json: {
      profile: "boss", owner: null, can_own: true, workers: [now], workiq: true, gh_accounts: [],
      signed_in: [{ provider: "copilot", account: "ada" }],
      folders: [{ ...SITE, max_access: "full", mcp: [] }, ...(shared ? [{ ...DESK, max_access: "workspace-write", mcp: [] }] : [])],
    } }));
    await page.route(/\/api\/workers\/tester(\/folders\/desk)?$/, (route) => {
      const request = route.request();
      const off = request.method() === "DELETE";
      const body = off ? null : request.postDataJSON();
      sent.push([request.method(), new URL(request.url()).pathname, ...(body ? [body] : [])]);
      now = off ? { ...now, folders: ["site"], folder_shares: now.folder_shares.slice(0, 1), mcp: [] } : { ...now, ...body };
      return route.fulfill({ json: now });
    });
    await page.route(/\/api\/start\/folder$/, (route) => {
      const body = route.request().postDataJSON();
      sent.push([route.request().method(), "/api/start/folder", body]);
      shared = true;
      now = worker(true);
      return route.fulfill({ json: { name: body.name, path: body.path } });
    });
    await page.route(/\/api\/skills(\?.*)?$/, (route) => route.fulfill({ json: { skills: [] } }));
    await page.route(/\/api\/factory\/agents(\?.*)?$/, (route) => route.fulfill({ json: { agents: [] } }));
    await page.goto(agent.link);
    await expect(page.locator("#me-name")).toHaveText("boss");
    await page.evaluate(() => { location.hash = "#settings/workers"; });
    await expect(page.locator("#worker-edit-tester")).toBeVisible();
    return sent;
  }

  async function openEdit(page) {
    await page.locator("#worker-edit-tester").click();
    await expect(page.locator("#worker-dialog")).toBeVisible();
  }

  for (const [where, place] of PLACES) {
    test(`${where} says that only the worker shares the folder, and what that means`, async ({ page, agent }) => {
      await openWorkers(page, agent);
      if (place === "#worker-dialog") await openEdit(page);
      const note = page.locator(`${place} .worker-unshared`);
      await expect(note).toHaveCount(1);
      await note.scrollIntoViewIfNeeded();
      await expect(note.locator("strong")).toHaveText("Only tester shares desk");
      const path = note.locator(".worker-unshared-what .mono");
      await expect(path).toBeVisible();
      await expect(path).toHaveText(/^\/.*….*desk$/);
      await expect(path).toHaveAttribute("title", DESK.path);
      await expect(note.locator(".worker-unshared-why")).toHaveText(
        "It isn't one of your shared folders: tester can still use the files here, with its own access, and changes to your folders don't reach it.");
      await expect(note).not.toContainText("Warning");
      for (const name of ["Take it off: desk, from tester", "Share it as yours…: desk, from tester"]) {
        await expect(note.getByRole("button", { name, exact: true })).toBeVisible();
      }
      const wide = await note.evaluate((n) => n.scrollWidth - n.clientWidth);
      expect(wide, "nothing in it is cut off at the side").toBeLessThanOrEqual(0);
    });

    test(`Take it off in ${where} takes the folder off the worker`, async ({ page, agent }) => {
      const sent = await openWorkers(page, agent);
      if (place === "#worker-dialog") await openEdit(page);
      await page.locator(place).getByRole("button", { name: "Take it off: desk, from tester" }).click();
      await expect(page.locator(".worker-unshared")).toHaveCount(0);
      expect(sent).toEqual([["DELETE", "/api/workers/tester/folders/desk"]]);
    });

    test(`Share it as yours… in ${where} opens the form that shares a folder filled in, and sends nothing until confirmed`, async ({ page, agent }) => {
      const sent = await openWorkers(page, agent);
      const open = async () => {
        if (place === "#worker-dialog") await openEdit(page);
        await page.locator(place).getByRole("button", { name: "Share it as yours…: desk, from tester" }).click();
        await expect(page.locator("#start-path")).toBeFocused();
      };
      await open();
      await expect(page.locator("#worker-dialog")).toBeHidden();
      await expect(page.locator("#start-folder-fields")).toHaveCount(1);
      await expect(page.locator("#start-path")).toHaveValue(DESK.path);
      await expect(page.locator("#start-name")).toHaveValue("desk");
      await expect(page.locator("#start-share-note")).toContainText("Nothing is shared until you choose Share folder.");
      await expect(page.locator("#start-replaces")).toBeHidden();
      await page.locator("#start-share-cancel").click();
      await expect(page.locator("#worker-edit-tester")).toBeFocused();
      await expect(page.locator("#worker-list .worker-unshared")).toHaveCount(1);
      expect(sent, "opened and canceled, it shares nothing").toEqual([]);

      await open();
      expect(sent).toEqual([]);
      await page.getByRole("button", { name: "Share folder", exact: true }).click();
      await expect(page.locator("#worker-edit-tester")).toBeFocused();
      expect(sent).toHaveLength(1);
      expect(sent[0].slice(0, 2)).toEqual(["POST", "/api/start/folder"]);
      expect(sent[0][2]).toMatchObject(DESK);
      // The closed Edit… keeps what it last drew until it opens again.
      await expect(page.locator(".worker-unshared:visible"), "it is the owner's too").toHaveCount(0);
      await openEdit(page);
      await expect(page.locator(".worker-unshared:visible")).toHaveCount(0);
      await expect(page.locator('#worker-folders input[value="desk"]')).toBeChecked();
    });
  }

  test("Edit… shows the folder's MCP servers as text with no checkbox, and Save keeps both", async ({ page, agent }) => {
    const sent = await openWorkers(page, agent);
    await openEdit(page);
    await expect(page.locator("#worker-dialog .worker-unshared-servers")).toHaveText(
      "MCP servers here: files (read, list); workiq: not offered (you don't share desk). Save keeps the folder and its servers as they are.");
    await expect(page.locator('#worker-folders input[value="site"]')).toBeChecked();
    await expect(page.locator('#worker-folders input[value="desk"], #worker-folders input[value="files"]')).toHaveCount(0);
    await page.locator("#worker-role").fill("Tests the release");
    await page.locator("#worker-submit").click();
    await expect(page.locator("#worker-dialog")).toBeHidden();
    await openEdit(page);
    await page.locator('#worker-folders input[value="site"]').uncheck();
    await page.locator("#worker-submit").click();
    await expect(page.locator("#worker-dialog")).toBeHidden();
    expect(sent).toEqual([
      ["PATCH", "/api/workers/tester", { role: "Tests the release" }],
      ["PATCH", "/api/workers/tester", { folders: ["desk"] }],
    ]);
  });

  for (const theme of ["light", "dark"]) {
    test(`the row with such a folder has no UX failures (${theme}, 390 px)`, async ({ page, agent }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await page.emulateMedia({ colorScheme: theme });
      await openWorkers(page, agent);
      await expect(page.locator("#worker-list .worker-unshared")).toHaveCount(1);
      expect(await uxProblems(page, { screen: "Digital worker row", root: "#worker-list", theme })).toBe("");
    });
  }
};
