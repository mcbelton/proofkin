// The plan table's own assertion (#1395), run in the page (page.evaluate) like checks.mjs.
//
// Step names stay whole: wherever the table says a step's name (its Step cell, Depends on, a
// status or a problem), the name is on one line, never wrapped at its hyphen; and a step's name
// has a hyphen, so there is one to measure. The Links column stays inside the table's rows (in
// the owner's window it spilled past them): each row's Links cell is inside its row and the
// table, and each of its controls (the button that shows the step, its issue and pull request
// links) inside the cell, all on one line; and a row has the button and a link at least, so
// there are links to measure. The word-break and overflow checks look for the same faults
// everywhere; this names the step, the column and the row.
//
// tableFit is self-contained (Playwright sends its source to the page).

/** The failures of the plan table's step names and links under `root` (a selector). */
export function tableFit({ root = "#graph-dialog", slack = 1, links = 2 } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "plan-table", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => el.getClientRects().length > 0 && el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const table = [...scope.querySelectorAll("table.pg-table")].find(shown);
  if (!table) return [{ check: "plan-table", element: `${root} table.pg-table`, measurement: "shows no plan table" }];
  const failures = [];
  const heads = [...table.querySelectorAll("thead th")].map((th) => words(th.textContent));
  const rows = [...table.querySelectorAll("tbody tr")].filter(shown);
  const stepOf = (tr) => tr.getAttribute("data-step") || words(tr.cells[0]?.textContent);
  const where = (cell) => `${heads[cell.cellIndex] ?? "a"} cell of step ${stepOf(cell.parentElement)}`;

  // ---------- step names, whole on one line ----------
  const names = [...new Set(rows.map(stepOf).filter(Boolean))].sort((a, b) => b.length - a.length);
  if (!names.some((n) => n.includes("-"))) {
    failures.push({ check: "plan-table", element: "table.pg-table", measurement: "names no step with a hyphen to measure" });
  }
  const escape = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const named = names.length ? new RegExp(`(?<![\\w-])(?:${names.map(escape).join("|")})(?![\\w-])`, "g") : null;
  const texts = document.createTreeWalker(table.tBodies[0] ?? table, NodeFilter.SHOW_TEXT);
  for (let node = texts.nextNode(); named && node; node = texts.nextNode()) {
    const cell = node.parentElement?.closest("td, th");
    if (!cell || !shown(node.parentElement)) continue;
    for (const match of node.data.matchAll(named)) {
      const range = document.createRange();
      range.setStart(node, match.index);
      range.setEnd(node, match.index + match[0].length);
      const rects = [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
      // Its lines: rects whose tops are apart by more than half a line.
      const tops = [];
      for (const r of rects) if (!tops.some((t) => Math.abs(t - r.top) < r.height / 2)) tops.push(r.top);
      if (tops.length > 1) {
        failures.push({
          check: "plan-table", element: where(cell),
          measurement: `"${match[0]}" breaks across ${tops.length} lines in its ${round(cell.getBoundingClientRect().width)} px wide column`,
        });
      }
    }
  }

  // ---------- the Links column, inside its rows ----------
  const at = heads.indexOf("Links");
  if (at < 0) return [...failures, { check: "plan-table", element: "table.pg-table", measurement: "has no Links column" }];
  const name = (el) => `${el.localName} "${words(el.getAttribute("aria-label") || el.textContent)}"`;
  /** How far box `b` reaches past box `r`, on each side it does by more than the slack. */
  const past = (b, r) => [["left", r.left - b.left], ["right", b.right - r.right], ["top", r.top - b.top], ["bottom", b.bottom - r.bottom]]
    .filter(([, d]) => d > slack).map(([side, d]) => `${round(d)} px past the ${side}`);
  const t = table.getBoundingClientRect();
  let most = 0;
  for (const tr of rows) {
    const cell = tr.cells[at];
    if (!cell) continue;
    const c = cell.getBoundingClientRect();
    const out = [...past(c, tr.getBoundingClientRect()).map((p) => `${p} of its row`), ...past(c, t).map((p) => `${p} of the table`)];
    if (out.length) failures.push({ check: "plan-table", element: where(cell), measurement: `the cell goes ${out.join(", ")}` });
    const controls = [...cell.querySelectorAll("button, a")].filter(shown);
    if (controls.some((el) => el.localName === "a")) most = Math.max(most, controls.length);
    for (const el of controls) {
      const spill = past(el.getBoundingClientRect(), c);
      if (spill.length) {
        failures.push({
          check: "plan-table", element: `${name(el)} in the ${where(cell)}`,
          measurement: `it spills ${spill.join(", ")} of its ${round(c.width)} × ${round(c.height)} px cell`,
        });
      }
    }
    // On one line: each control shares the first one's line.
    const first = controls[0]?.getBoundingClientRect();
    const off = controls.slice(1).find((el) => {
      const r = el.getBoundingClientRect();
      return r.top >= first.bottom - slack || r.bottom <= first.top + slack;
    });
    if (off) {
      failures.push({
        check: "plan-table", element: `${name(off)} in the ${where(cell)}`,
        measurement: `it wraps to another line than ${name(controls[0])}: tops ${round(first.top)} px and ${round(off.getBoundingClientRect().top)} px`,
      });
    }
  }
  if (most < links) {
    failures.push({
      check: "plan-table", element: "table.pg-table",
      measurement: `has no row with ${links} links or more (the step's button and its issue or pull request) to measure`,
    });
  }
  return failures;
}
