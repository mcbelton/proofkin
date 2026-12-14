// A Playwright reporter for the UX check: every failure its tests found, grouped by screen, then
// by rule, check and element, with the widths and themes it shows at (ux-report/summary.md, and
// the job's summary on GitHub Actions). The steps that fix the screens start from it. Under it,
// apart, the known findings (ux/rules.mjs, KNOWN) and the report-only rules' findings, which
// don't fail the check: each can become its own issue.
import fs from "node:fs";
import path from "node:path";

/** How a finding's rule is named: "rule 2", or "UX check" for the checks before #2565. */
const ruleName = (rule) => (rule ? `rule ${rule}` : "UX check");

/** `findings` in Markdown, by screen, then by rule and check, then by element. */
function byScreen(findings, level = "##") {
  const lines = [];
  for (const screen of [...new Set(findings.map((f) => f.screen))]) {
    lines.push(`${level} ${screen}`, "");
    const mine = findings.filter((f) => f.screen === screen);
    const group = (f) => `${ruleName(f.rule)}, ${f.check}`;
    for (const name of [...new Set(mine.map(group))]) {
      lines.push(`${level}# ${name}`, "");
      const byElement = new Map();
      for (const f of mine.filter((m) => group(m) === name)) {
        const key = f.element;
        if (!byElement.has(key)) byElement.set(key, { first: f, where: [] });
        byElement.get(key).where.push(`${f.width} ${f.theme}`);
      }
      for (const [element, { first, where }] of byElement) {
        const known = first.known ? `${first.known}: ` : "";
        lines.push(`- ${known}\`${element.replaceAll("`", "'")}\`: ${first.measurement} (at ${first.width} px, ${first.theme}; seen at ${[...new Set(where)].join(", ")})`);
      }
      lines.push("");
    }
  }
  return lines;
}

export default class SummaryReporter {
  constructor({ outputFile = "ux-report/summary.md" } = {}) {
    this.outputFile = outputFile;
    this.found = [];
    this.known = [];
    this.reported = [];
    this.broken = [];
    this.passed = 0;
  }

  onTestEnd(test, result) {
    // Only a test's last try counts.
    if (result.retry < test.retries && result.status !== "passed" && result.status !== "skipped") return;
    if (result.status === "passed") this.passed += 1;
    const read = (name) => {
      const attached = result.attachments.find((a) => a.name === name && a.body);
      return attached ? JSON.parse(attached.body.toString("utf8")) : null;
    };
    const failures = read("ux-failures");
    this.known.push(...(read("ux-known") ?? []));
    this.reported.push(...(read("ux-reported") ?? []));
    if (failures) {
      this.found.push(...failures);
    } else if (result.status !== "passed" && result.status !== "skipped") {
      // It failed before it measured: its screen didn't open, or the self-test failed.
      this.broken.push({ title: test.titlePath().slice(1).join(" › "), error: (result.error?.message ?? "").split("\n").slice(0, 6).join(" ") });
    }
  }

  onEnd(result) {
    const lines = ["# UX check", ""];
    const screens = [...new Set(this.found.map((f) => f.screen))];
    lines.push(`${this.found.length} failure(s) on ${screens.length} screen(s); ${this.broken.length} test(s) failed before measuring; ${this.passed} test(s) passed (${result.status}). Not failing: ${this.known.length} known finding(s), ${this.reported.length} report-only finding(s).`, "");
    lines.push(...byScreen(this.found));
    if (this.broken.length) {
      lines.push("## Tests that failed before measuring", "");
      for (const b of this.broken) lines.push(`- ${b.title}: ${b.error}`);
      lines.push("");
    }
    if (this.known.length) {
      lines.push("## Known findings (not failing)", "", "Gating rules' findings recorded in e2e/ux/rules.mjs (KNOWN), each to be its own issue.", "");
      lines.push(...byScreen(this.known, "###"));
    }
    if (this.reported.length) {
      lines.push("## Report-only findings (not failing)", "", "Findings of the rules that only report, each to be its own issue.", "");
      lines.push(...byScreen(this.reported, "###"));
    }
    const text = lines.join("\n");
    fs.mkdirSync(path.dirname(this.outputFile), { recursive: true });
    fs.writeFileSync(this.outputFile, text);
    fs.writeFileSync(path.join(path.dirname(this.outputFile), "failures.json"), JSON.stringify({ found: this.found, broken: this.broken, known: this.known, reported: this.reported }, null, 2));
    const summary = process.env.GITHUB_STEP_SUMMARY;
    if (summary) {
      const limit = 1000 * 1024;
      fs.appendFileSync(summary, text.length > limit ? `${text.slice(0, limit)}\n\n**Cut at 1000 KB:** the full summary is ux-report/summary.md in the run's artifact.\n` : text);
    }
  }

  printsToStdio() {
    return false;
  }
}
