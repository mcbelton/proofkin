// The UX check's failing findings of a screen that a spec of its own opens, as screens.spec.mjs
// finds them on the screens of screens.mjs.
import { uxFailures, focusFailures, describeFailures } from "./run.mjs";
import { classify, ruleOf } from "./rules.mjs";

/** What fails the UX check on `page` under `root`, in words; "" when nothing does. */
export async function uxProblems(page, { screen, root, theme }) {
  const { width } = page.viewportSize();
  const { failures } = await uxFailures(page, { root });
  // Focusing each control scrolls, so it is last.
  failures.push(...(await focusFailures(page, { root })));
  const found = failures.map((f) => ({ screen, width, theme, ...f, rule: ruleOf(f, width) }));
  return describeFailures(classify(found, { screen, width, theme }).failing);
}
