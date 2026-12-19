// The scripts the page loads (#3183). A binary built with PROOFKIN_UI_BUNDLE, as ux.yml builds
// the check's like release.yml builds a release, serves the page's scripts bundled
// (scripts/bundle-ui.mjs): the page must load those bundles, not the separate scripts, and the
// bundles must be made of every file of ui/ the separate scripts are. A binary built without it
// serves each script ui/index.html names on its own. Every test of the check also fails on an
// uncaught error in the page or a script that fails to load (ux/page-errors.mjs), so a bundle
// that loads here but breaks a screen fails that screen's test.
import { test, expect } from "../ux/fixtures.mjs";
import { bundleDir, bundleNames, pageSources, separateFiles, separateScripts } from "../ux/page-scripts.mjs";

test.use({ viewport: { width: 1440, height: 900 } });

test("the page loads the bundle its binary embeds in place of the separate scripts, made of every file of ui/ they are", async ({ signedIn: page }) => {
  const dir = bundleDir();
  const loaded = await page.evaluate(() => [...document.scripts].filter((s) => s.src).map((s) => new URL(s.src).pathname));
  const expected = (dir ? bundleNames(dir) : separateScripts()).map((name) => `/${name}`);
  const built = dir ? `the bundle in ${dir} (PROOFKIN_UI_BUNDLE)` : "each script on its own (no PROOFKIN_UI_BUNDLE)";
  expect(loaded, `the page's scripts, for a binary built with ${built}`).toEqual(expected);
  if (dir) {
    const separate = separateScripts().map((name) => `/${name}`);
    expect(loaded.filter((path) => separate.includes(path)), "separate scripts the page loads beside the bundle").toEqual([]);
  }

  const { scripts, failures } = await pageSources(page);
  expect(failures, "scripts the page runs that aren't the files of ui/ as they are").toEqual([]);
  const files = scripts.map((s) => s.file);
  expect([...files].sort(), "the files of ui/ the page runs").toEqual([...separateFiles()].sort());
  expect(new Set(files).size, "each file of ui/ runs once").toBe(files.length);
});
