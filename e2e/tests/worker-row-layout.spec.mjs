import { existsSync } from "node:fs";
import { chromium } from "@playwright/test";
import { test, expect } from "../ux/fixtures.mjs";
import { uxProblems } from "../ux/problems.mjs";
import workerRowCases from "../../tests/worker_row_layout.test.cjs";

// Windows workers without a Playwright browser download can use the installed Edge.
if (process.platform === "win32" && !existsSync(chromium.executablePath())) {
  test.use({ channel: "msedge" });
}
workerRowCases(test, expect, { uxProblems });
