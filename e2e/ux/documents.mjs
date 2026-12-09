// Documents' own assertions (#1395), run in the page (page.evaluate) like checks.mjs.
//
// branchRow: the "Branch or pull request" field sits in its row. It is on the Repository
// field's line, and its input shares its top or its baseline with each control there (the
// Documents of and Repository selects, Show documents): its hint hangs under it, never
// lifting it over the others (it was 60 px higher). The row check passes a shared bottom too,
// and nothing when the field wraps to a line of its own.
//
// tableHeaders, run in the reader's frame: a table's header keeps its words whole ("Provider",
// not "Provi"). Each word of each header is on one line, inside its cell; and a header names
// Provider, so the README's table is there to measure.
//
// Both are self-contained (Playwright sends their source to the page).

/** The failures of the Branch or pull request field's row under `root` (a selector). */
export function branchRow({ root = "#docs-dialog", slack = 2 } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "branch-row", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => {
    if (!el.getClientRects().length || !el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 1 && r.height > 1;
  };
  const input = scope.querySelector("#docs-at");
  if (!input || !shown(input)) {
    return [{ check: "branch-row", element: `${root} #docs-at`, measurement: "shows no Branch or pull request field" }];
  }
  // As checks.mjs measures a control: its box, and its text's baseline about 0.3 em under its middle.
  const metrics = (el) => {
    const r = el.getBoundingClientRect();
    const size = parseFloat(getComputedStyle(el).fontSize) || 0;
    return { r, top: r.top, base: (r.top + r.bottom) / 2 + 0.3 * size };
  };
  // A control by the words a person reads: a field by its label's first line, a button by its text.
  const name = (el) => {
    let said = `${el.localName}${el.id ? `#${el.id}` : ""}`;
    const label = el.labels?.[0];
    const text = words(label ? (label.firstElementChild ?? label).textContent : el.textContent);
    if (text) said += label ? ` labelled "${text}"` : ` "${text}"`;
    return said;
  };
  const field = input.closest("label, .field") ?? input;
  const form = field.parentElement;
  const own = field.getBoundingClientRect();
  const onLine = (r) => r.top < own.bottom - 1 && r.bottom > own.top + 1;
  const failures = [];
  const repo = scope.querySelector("#docs-repo");
  if (repo && shown(repo)) {
    const repoField = repo.closest("label, .field") ?? repo;
    if (!onLine(repoField.getBoundingClientRect())) {
      failures.push({
        check: "branch-row", element: name(input),
        measurement: `it isn't on the line of ${name(repo)}: it wraps to a line of its own`,
      });
    }
  }
  const CONTROL = "button, select, textarea, input:not([type=hidden])";
  const b = metrics(input);
  for (const item of [...form.children]) {
    if (item === field || !shown(item) || !onLine(item.getBoundingClientRect())) continue;
    const control = item.matches(CONTROL) ? item : [...item.querySelectorAll(CONTROL)].find(shown);
    if (!control) continue;
    const c = metrics(control);
    if (Math.abs(b.top - c.top) <= slack || Math.abs(b.base - c.base) <= slack) continue;
    failures.push({
      check: "branch-row", element: name(input),
      measurement: `it sits ${round(Math.abs(b.top - c.top))} px ${b.top < c.top ? "higher" : "lower"} than ${name(control)} in its row, sharing neither its top nor its baseline: tops ${round(b.top)} px and ${round(c.top)} px, baselines ${round(b.base)} px and ${round(c.base)} px`,
    });
  }
  return failures;
}

/** The failures of the table headers under `root` (a selector), in the page or frame it runs in. */
export function tableHeaders({ root = "body", slack = 1, column = "Provider" } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "table-header", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => el.getClientRects().length > 0 && el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const heads = [...scope.querySelectorAll("table th")].filter(shown);
  const failures = [];
  if (!heads.some((th) => words(th.textContent) === column)) {
    failures.push({ check: "table-header", element: `${root} table th`, measurement: `shows no table with a ${column} column` });
  }
  for (const th of heads) {
    const s = getComputedStyle(th);
    const box = th.getBoundingClientRect();
    // A table that collapses its borders (the reader's) has half of each border in the cell.
    const border = getComputedStyle(th.closest("table")).borderCollapse === "collapse" ? 0.5 : 1;
    const left = box.left + border * parseFloat(s.borderLeftWidth) + parseFloat(s.paddingLeft);
    const right = box.right - border * parseFloat(s.borderRightWidth) - parseFloat(s.paddingRight);
    const element = `th "${words(th.textContent)}"`;
    const texts = document.createTreeWalker(th, NodeFilter.SHOW_TEXT);
    for (let node = texts.nextNode(); node; node = texts.nextNode()) {
      for (const match of node.data.matchAll(/\S+/g)) {
        const range = document.createRange();
        range.setStart(node, match.index);
        range.setEnd(node, match.index + match[0].length);
        const rects = [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
        if (!rects.length) continue;
        // Its lines: rects whose tops are apart by more than half a line.
        const tops = [];
        for (const r of rects) if (!tops.some((t) => Math.abs(t - r.top) < r.height / 2)) tops.push(r.top);
        const wide = rects.reduce((sum, r) => sum + r.width, 0);
        if (tops.length > 1) {
          failures.push({
            check: "table-header", element,
            measurement: `"${match[0]}" breaks across ${tops.length} lines in its ${round(right - left)} px wide column`,
          });
        } else if (Math.max(...rects.map((r) => r.right)) > right + slack || Math.min(...rects.map((r) => r.left)) < left - slack) {
          failures.push({
            check: "table-header", element,
            measurement: `"${match[0]}" is ${round(wide)} px wide, past its ${round(right - left)} px wide column`,
          });
        }
      }
    }
  }
  return failures;
}
