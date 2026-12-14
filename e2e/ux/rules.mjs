// The checkable rules of #2565 the UX check runs, and what each finding does to the check. A
// finding is one of
//
//   failing  a gating rule's finding: the test fails on it
//   known    a gating rule's finding recorded below (KNOWN) as found on today's UI, with no small
//            fix: printed on every run, by rule and screen, and not failing, until its issue
//            is fixed and its entry is removed
//   reported a report-only rule's finding: printed by rule and screen, never failing
//
// The checks that came before #2565 (overflow, alignment, text-size, word-break, axe's WCAG 2.1
// AA rules and each screen's own assertions) gate, as they did; at 390 px wide a finding of
// theirs is rule 15's.

/** The rules of #2565 the screens check runs, by number. Rules 8 and 9 (the dialogs) run in the
 * `dialogs` project (tests/dialog-contract.spec.mjs). */
export const RULES = {
  1: { title: "axe's WCAG 2.2 AA and best-practice rules", mode: "gate" },
  2: { title: "targets at least 24 × 24 px, or spaced apart (WCAG 2.5.8)", mode: "gate" },
  3: { title: "a focused control is never hidden whole (WCAG 2.4.11)", mode: "gate" },
  15: { title: "every screen at 390 × 844 px", mode: "gate" },
};

/** The width of rule 15's phone. */
export const PHONE_WIDTH = 390;

/**
 * The gating rules' findings on today's UI that no small fix clears, each to be its own issue:
 * { name, rule, screen, check, element } and, if it shows only there, `widths` and `themes`.
 * `element` is the start of the finding's element as the check names it, or a RegExp.
 */
export const KNOWN = [];

/** The rule `finding` is at `width` px: its own (rules 1 to 3), or 15 for a check from before
 * #2565 at the phone's width. */
export function ruleOf(finding, width) {
  if (finding.rule) return finding.rule;
  return width === PHONE_WIDTH ? 15 : null;
}

/** How a rule is named in the output: "rule 2" or, for the checks before #2565, "UX check". */
export function ruleName(rule) {
  return rule ? `rule ${rule}` : "UX check";
}

const matches = (want, value) => (want instanceof RegExp ? want.test(value) : value.startsWith(want));

/** The KNOWN entry `finding` (with its screen, width and theme) is, if any. */
export function knownAs(finding, known = KNOWN) {
  return known.find((k) => k.rule === finding.rule && k.screen === finding.screen && k.check === finding.check
    && matches(k.element, finding.element)
    && (!k.widths || k.widths.includes(finding.width))
    && (!k.themes || k.themes.includes(finding.theme))) ?? null;
}

/**
 * Sorts `findings` (each with its rule, screen, width and theme) into those that fail the
 * check, the known ones and the report-only ones, and names the KNOWN entries for this screen,
 * width and theme that no finding matched (fixed: their entries can go).
 */
export function classify(findings, { screen, width, theme }, { rules = RULES, known = KNOWN } = {}) {
  const failing = [];
  const knownFound = [];
  const reported = [];
  const used = new Set();
  for (const f of findings) {
    if (f.rule && rules[f.rule]?.mode === "report") {
      reported.push(f);
      continue;
    }
    const entry = knownAs(f, known);
    if (entry) {
      used.add(entry);
      knownFound.push({ ...f, known: entry.name });
    } else {
      failing.push(f);
    }
  }
  const unseen = known.filter((k) => !used.has(k) && k.screen === screen
    && (!k.widths || k.widths.includes(width)) && (!k.themes || k.themes.includes(theme)));
  return { failing, known: knownFound, reported, unseen };
}

/** The non-failing findings in words, a line each, saying their mode, rule and screen. */
export function describeNotFailing({ known, reported, unseen }, where) {
  const lines = [];
  for (const f of known) {
    lines.push(`known finding, ${ruleName(f.rule)}, ${where}: ${f.known}. ${f.check}: ${f.element}: ${f.measurement}`);
  }
  for (const f of reported) {
    lines.push(`report only, ${ruleName(f.rule)}, ${where}: ${f.check}: ${f.element}: ${f.measurement}`);
  }
  for (const k of unseen) {
    lines.push(`known finding not seen, ${ruleName(k.rule)}, ${where}: ${k.name}. Remove it from KNOWN in e2e/ux/rules.mjs if it is fixed.`);
  }
  return lines.join("\n");
}
