// What the UX check finds on a screen: the page's own measurements (checks.mjs), its targets'
// size (target-size.mjs, rule 2 of #2565), in the screen's frame too if it draws one, its status
// chips (status-vocabulary.mjs, rule 7), its trust labels (trust-labels.mjs, rule 13), the
// screen's own assertions (`measure`, run in the page on its root, and `frameMeasure`, run in its
// frame on the frame's body), and the serious and critical issues axe finds (rule 1: WCAG 2.2 AA
// and best practice). focusFailures then focuses each control (focus-obscured.mjs, rule 3).
// rules.mjs says which findings fail the check.
import AxeBuilder from "@axe-core/playwright";
import { runChecks } from "./checks.mjs";
import { targetSize } from "./target-size.mjs";
import { statusVocabulary } from "./status-vocabulary.mjs";
import { trustLabels } from "./trust-labels.mjs";
import { focusNotObscured } from "./focus-obscured.mjs";
import { ruleName } from "./rules.mjs";

/** The impacts of axe's issues that fail the check. */
export const FAILING_IMPACTS = ["serious", "critical"];

/** axe's tags the check ran before #2565: an issue under none of them is rule 1's. */
export const WCAG21_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

/** axe's tags the check runs: WCAG 2.1 AA's, and WCAG 2.2 AA's and best practice (rule 1). */
export const AXE_TAGS = [...WCAG21_TAGS, "wcag22aa", "best-practice"];

/** Runs `fn` in the page on `root`, and in the frame `frame` names on its body, if any. */
async function inPageAndFrame(page, root, frame, fn) {
  const found = await page.evaluate(fn, { root });
  if (frame) {
    const inner = await (await page.locator(frame).elementHandle())?.contentFrame();
    if (inner) found.push(...(await inner.evaluate(fn, { root: "body" })).map((f) => ({ ...f, element: `${f.element} in the frame ${frame}` })));
  }
  return found;
}

/**
 * The failures on `page` under `root` (and in the frame `frame` names, if any, and by the
 * screen's `measure` and `frameMeasure`), each { check, element, measurement } and its `rule`
 * if it is one of #2565's, and every issue axe found (for the report). With `axe: "all"`, every
 * issue axe finds fails, not only the serious and critical ones.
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
  // runChecks already says when the root isn't on the page.
  failures.push(...(await inPageAndFrame(page, root, frame, targetSize)).filter((f) => f.check !== "screen"));
  failures.push(...(await page.evaluate(statusVocabulary, { root })).filter((f) => f.check !== "screen"));
  failures.push(...(await page.evaluate(trustLabels, { root })).filter((f) => f.check !== "screen"));
  const axe = await new AxeBuilder({ page }).include(root).withTags(AXE_TAGS).analyze();
  for (const v of axe.violations.filter((v) => strict === "all" || FAILING_IMPACTS.includes(v.impact))) {
    const rule = v.tags.some((t) => WCAG21_TAGS.includes(t)) ? {} : { rule: 1 };
    for (const node of v.nodes) {
      failures.push({
        check: "axe", ...rule, element: node.target.join(" "),
        measurement: `${v.id} (${v.impact}): ${v.help}${node.failureSummary ? `. ${node.failureSummary.replace(/\s+/g, " ")}` : ""}`,
      });
    }
  }
  return { failures, violations: axe.violations };
}

/**
 * Rule 3's failures on `page` under `root` (and in the frame `frame` names): each control in the
 * tab order focused in turn. It moves the focus and scrolls, and puts them back, so it runs after
 * the screen's other checks and its screenshot.
 */
export async function focusFailures(page, { root, frame = null }) {
  return (await inPageAndFrame(page, root, frame, focusNotObscured)).filter((f) => f.check !== "screen");
}

/** The failures in words, a line each, by rule and check. */
export function describeFailures(failures) {
  const lines = [];
  const group = (f) => `${ruleName(f.rule)}, ${f.check}`;
  for (const name of [...new Set(failures.map(group))]) {
    const found = failures.filter((f) => group(f) === name);
    lines.push(`${name} (${found.length}):`);
    for (const f of found) lines.push(`  - ${f.element}: ${f.measurement}`);
  }
  return lines.join("\n");
}
