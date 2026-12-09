// The Peers pane's own assertion (#1395), run in the page (page.evaluate) like checks.mjs: a
// machine's CPU, memory and disk readings (its numbers, and each chart's range in words) read
// whole, in lines at least `min` px wide, never a word or two a line in a narrow column
// beside the chart. The word-break check alone passes words stacked one a line, so long as
// none breaks inside. It needs the readings on the pane: none there fails too.
//
// machineReadings is self-contained (Playwright sends its source to the page).

/** The failures of the machine readings under `root` (a selector), in the page it runs in. */
export function machineReadings({ root = "#peers-pane", min = 160 } = {}) {
  const failures = [];
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "readings", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const clip = (text, n = 48) => (text.length > n ? `${text.slice(0, n - 1)}…` : text);
  const shown = (el) => el.getClientRects().length > 0 && el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  for (const [selector, what] of [[".machine-stats", "machine numbers"], [".chart-said", "chart ranges in words"]]) {
    const readings = [...scope.querySelectorAll(selector)].filter(shown);
    if (!readings.length) {
      failures.push({ check: "readings", element: `${root} ${selector}`, measurement: `shows no ${what}` });
      continue;
    }
    for (const el of readings) {
      const s = getComputedStyle(el);
      const width = el.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight);
      const range = document.createRange();
      range.selectNodeContents(el);
      const rects = [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
      // Its words on one line: what each line holds, added up.
      const lines = [];
      for (const r of rects) {
        const line = lines.find((l) => Math.abs(l.top - r.top) < r.height / 2);
        if (line) {
          line.left = Math.min(line.left, r.left);
          line.right = Math.max(line.right, r.right);
        } else {
          lines.push({ top: r.top, left: r.left, right: r.right });
        }
      }
      const oneLine = lines.reduce((sum, l) => sum + l.right - l.left, 0);
      if (width + 0.5 >= Math.min(min, oneLine)) continue;
      const anchor = el.closest("ul[aria-label]");
      failures.push({
        check: "readings",
        element: `${el.localName}.${selector.slice(1)} "${clip(words(el.textContent))}"${anchor ? ` in ${anchor.getAttribute("aria-label")}` : ""}`,
        measurement: `${round(oneLine)} px of words in a ${round(width)} px wide column, on ${lines.length} lines: under ${min} px`,
      });
    }
  }
  return failures;
}
