// Develop's own assertion (#1395), run in the page (page.evaluate) like checks.mjs: New
// session shows, and any field on its line (a select, a text box), or whose label is, shares
// its top or its baseline: the button lines up with the field, never with the field's label.
// The row check compares only children of one parent and passes a shared bottom too; this
// measures New session against every field beside it, wherever it is in the page.
//
// sessionRow is self-contained (Playwright sends its source to the page).

/** The failures of Develop's New session under `root` (a selector), in the page it runs in. */
export function sessionRow({ root = "#main", slack = 2 } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "session-row", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => {
    if (!el.getClientRects().length || !el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 1 && r.height > 1;
  };
  const button = scope.querySelector("#develop-new");
  if (!button || !shown(button)) {
    return [{ check: "session-row", element: `${root} #develop-new`, measurement: "shows no New session button" }];
  }
  // As checks.mjs measures a control: its box, and its text's baseline about 0.3 em under its middle.
  const metrics = (el) => {
    const r = el.getBoundingClientRect();
    const size = parseFloat(getComputedStyle(el).fontSize) || 0;
    return { r, top: r.top, base: (r.top + r.bottom) / 2 + 0.3 * size };
  };
  const b = metrics(button);
  const onLine = (r) => r.top < b.r.bottom - 1 && r.bottom > b.r.top + 1;
  const beside = (r) => r.right <= b.r.left + 1 || r.left >= b.r.right - 1;
  const name = (el) => {
    let said = `${el.localName}${el.id ? `#${el.id}` : ""}`;
    const label = words(el.labels?.[0]?.textContent);
    if (label) said += ` labelled "${label}"`;
    return said;
  };
  const failures = [];
  const fields = [...scope.querySelectorAll("select, textarea, input:not([type=hidden]), [role=combobox]")].filter(shown);
  for (const field of fields) {
    const f = metrics(field);
    const labels = [...(field.labels ?? [])].filter(shown);
    const labelOnLine = labels.find((l) => {
      const r = l.getBoundingClientRect();
      return onLine(r) && beside(r);
    });
    if (!(onLine(f.r) && beside(f.r)) && !labelOnLine) continue;
    if (Math.abs(f.top - b.top) <= slack || Math.abs(f.base - b.base) <= slack) continue;
    failures.push({
      check: "session-row",
      element: `button#develop-new "${words(button.textContent)}"`,
      measurement: `beside ${name(field)}, it shares neither the field's top nor its baseline${labelOnLine ? " (it lines up with the field's label)" : ""}: tops ${round(b.top)} px and ${round(f.top)} px, baselines ${round(b.base)} px and ${round(f.base)} px`,
    });
  }
  return failures;
}
