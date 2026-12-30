import { existsSync } from "node:fs";
import { chromium } from "@playwright/test";
import { test, expect } from "../ux/fixtures.mjs";
import { uxProblems } from "../ux/problems.mjs";
import { tabTo } from "../ux/standin-setup.mjs";
import workerDialogCases from "../../tests/worker_dialog_layout.test.cjs";

// Windows workers without a Playwright browser download can use the installed Edge.
if (process.platform === "win32" && !existsSync(chromium.executablePath())) {
  test.use({ channel: "msedge" });
}
workerDialogCases(test, expect, { uxProblems, tabTo });
