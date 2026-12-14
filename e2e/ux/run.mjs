// What the UX check finds on a screen: the page's own measurements (checks.mjs), in the screen's
// frame too if it draws one, the screen's own assertions (`measure`, run in the page on its
// root, and `frameMeasure`, run in its frame on the frame's body), and the serious and critical
// issues axe finds.
import AxeBuilder from "@axe-core/playwright";
import { runChecks } from "./checks.mjs";

/** The impacts of axe's issues that fail the check. */
export const FAILING_IMPACTS = ["serious", "critical"];

/**
 * The failures on `page` under `root` (and in the frame `frame` names, if any, and by the
 * screen's `measure` and `frameMeasure`), each { check, element, measurement }, and every
 * issue axe found (for the report). With `axe: "all"`, every issue axe finds fails, not only
 * the serious and critical ones.
 */
export async function uxFailures(page, { root, frame = null, measure = null, frameMeasure = null, axe: strict = null }) {
  await page.evaluate(() => document.fonts.ready.then(() => true));
  const failures = await page.evaluate(runChecks, { root });
  if (frame) {
    const handle = await page.locator(frame).elementHandle();
    const inner = await handle?.contentFrame();
    if (inner) {
      const found = await inner.evaluate(runChecks, { root: "body" });
      if (frameMeasure) found.push(...(await inner.evaluate(frameMeasure, { root: "body" })));
      failures.push(...found.map((f) => ({ ...f, element: `${f.element} in the frame ${frame}` })));
    } else if (frameMeasure) {
      failures.push({ check: "screen", element: frame, measurement: "draws no frame to measure" });
    }
  }
  if (measure) failures.push(...(await page.evaluate(measure, { root })));
  const axe = await new AxeBuilder({ page }).include(root).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
  for (const v of axe.violations.filter((v) => strict === "all" || FAILING_IMPACTS.includes(v.impact))) {
    for (const node of v.nodes) {
      failures.push({
        check: "axe", element: node.target.join(" "),
        measurement: `${v.id} (${v.impact}): ${v.help}${node.failureSummary ? `. ${node.failureSummary.replace(/\s+/g, " ")}` : ""}`,
      });
    }
  }
  return { failures, violations: axe.violations };
}

/** The failures in words, a line each, by check. */
export function describeFailures(failures) {
  const lines = [];
  for (const check of [...new Set(failures.map((f) => f.check))]) {
    const found = failures.filter((f) => f.check === check);
    lines.push(`${check} (${found.length}):`);
    for (const f of found) lines.push(`  - ${f.element}: ${f.measurement}`);
  }
  return lines.join("\n");
}
