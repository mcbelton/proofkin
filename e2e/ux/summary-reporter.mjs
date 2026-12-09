// A Playwright reporter for the UX check: every failure its tests found, grouped by screen, then
// by check and element, with the widths and themes it shows at (ux-report/summary.md, and the
// job's summary on GitHub Actions). The steps that fix the screens start from it.
import fs from "node:fs";
import path from "node:path";

export default class SummaryReporter {
  constructor({ outputFile = "ux-report/summary.md" } = {}) {
    this.outputFile = outputFile;
    this.found = [];
    this.broken = [];
    this.passed = 0;
  }

  onTestEnd(test, result) {
    // Only a test's last try counts.
    if (result.retry < test.retries && result.status !== "passed" && result.status !== "skipped") return;
    if (result.status === "passed") this.passed += 1;
    const attached = result.attachments.find((a) => a.name === "ux-failures" && a.body);
    if (attached) {
      this.found.push(...JSON.parse(attached.body.toString("utf8")));
    } else if (result.status !== "passed" && result.status !== "skipped") {
      // It failed before it measured: its screen didn't open, or the self-test failed.
      this.broken.push({ title: test.titlePath().slice(1).join(" › "), error: (result.error?.message ?? "").split("\n").slice(0, 6).join(" ") });
    }
  }

  onEnd(result) {
    const lines = ["# UX check", ""];
    const screens = [...new Set(this.found.map((f) => f.screen))];
    lines.push(`${this.found.length} failure(s) on ${screens.length} screen(s); ${this.broken.length} test(s) failed before measuring; ${this.passed} test(s) passed (${result.status}).`, "");
    for (const screen of screens) {
      lines.push(`## ${screen}`, "");
      const mine = this.found.filter((f) => f.screen === screen);
      for (const check of [...new Set(mine.map((f) => f.check))]) {
        lines.push(`### ${check}`, "");
        const byElement = new Map();
        for (const f of mine.filter((m) => m.check === check)) {
          const key = f.element;
          if (!byElement.has(key)) byElement.set(key, { first: f, where: [] });
          byElement.get(key).where.push(`${f.width} ${f.theme}`);
        }
        for (const [element, { first, where }] of byElement) {
          lines.push(`- \`${element.replaceAll("`", "'")}\`: ${first.measurement} (at ${first.width} px, ${first.theme}; seen at ${[...new Set(where)].join(", ")})`);
        }
        lines.push("");
      }
    }
    if (this.broken.length) {
      lines.push("## Tests that failed before measuring", "");
      for (const b of this.broken) lines.push(`- ${b.title}: ${b.error}`);
      lines.push("");
    }
    const text = lines.join("\n");
    fs.mkdirSync(path.dirname(this.outputFile), { recursive: true });
    fs.writeFileSync(this.outputFile, text);
    fs.writeFileSync(path.join(path.dirname(this.outputFile), "failures.json"), JSON.stringify({ found: this.found, broken: this.broken }, null, 2));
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
