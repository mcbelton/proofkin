import { existsSync } from "node:fs";
import { chromium } from "@playwright/test";
import { test, expect } from "../ux/fixtures.mjs";
import composerCases from "../../tests/composer_layout.test.cjs";
import composerModes from "../../tests/composer_modes_layout.test.cjs";

// Windows workers without a Playwright browser download can use the installed Edge.
if (process.platform === "win32" && !existsSync(chromium.executablePath())) {
  test.use({ channel: "msedge" });
}
composerCases(test, expect);
composerModes(test, expect);
