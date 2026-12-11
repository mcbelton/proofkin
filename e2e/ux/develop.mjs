// Develop's own assertions, run in the page (page.evaluate) like checks.mjs. sessionRow (#1395):
// New session shows, and any field on its line (a select, a text box), or whose label is, shares
// its top or its baseline: the button lines up with the field, never with the field's label.
// The row check compares only children of one parent and passes a shared bottom too; this
// measures New session against every field beside it, wherever it is in the page. aboutLayout
// (#1849): About, open, shows its summary, then its four section cards, two side by side where
// About is wide and one under another where it is narrow.
//
// Each is self-contained (Playwright sends its source to the page).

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

/** The failures of Develop's About under `root`, open (#1849), in the page it runs in: its
 * summary above its four section cards, two side by side where its grid is 520 px wide or more,
 * one under another where it is under 480 px. */
export function aboutLayout({ root = "#main", slack = 2 } = {}) {
  const about = document.querySelector(`${root} #develop-about`);
  if (!about?.open) return [{ check: "about-layout", element: `${root} #develop-about`, measurement: "isn't open" }];
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const failures = [];
  const fail = (element, measurement) => failures.push({ check: "about-layout", element, measurement });
  const summary = about.querySelector(".develop-about-summary");
  const grid = about.querySelector(".develop-about-sections");
  const cards = [...(grid?.children ?? [])].filter((c) => c.matches("section.form-section"));
  if (!summary || cards.length !== 4) {
    fail("#develop-about", `shows ${summary ? "its" : "no"} summary and ${cards.length} section cards, not its summary and 4`);
    return failures;
  }
  const g = grid.getBoundingClientRect();
  const s = summary.getBoundingClientRect();
  if (s.bottom > g.top + slack) {
    fail("#develop-about .develop-about-summary", `isn't above the sections: it ends ${round(s.bottom)} px down, they start ${round(g.top)} px down`);
  }
  const columns = getComputedStyle(grid).gridTemplateColumns.split(" ").filter(Boolean).length;
  const wanted = g.width >= 520 ? 2 : g.width < 480 ? 1 : columns;
  if (columns !== wanted) fail("#develop-about .develop-about-sections", `${round(g.width)} px wide in ${columns} column(s), not ${wanted}`);
  const r = cards.map((c) => c.getBoundingClientRect());
  const name = (i) => `section "${words(cards[i].querySelector("h3")?.textContent)}"`;
  for (let i = 1; i < cards.length; i += 1) {
    if (wanted === 2 && i % 2 === 1) {
      if (Math.abs(r[i].top - r[i - 1].top) > slack || r[i].left < r[i - 1].right) {
        fail(name(i), `isn't beside ${name(i - 1)}: it starts at ${round(r[i].left)} px, ${round(r[i].top)} px down; the other ends at ${round(r[i - 1].right)} px, ${round(r[i - 1].top)} px down`);
      }
    } else {
      const above = i - wanted;
      if (r[i].top < r[above].bottom - slack) {
        fail(name(i), `isn't under ${name(above)}: it starts ${round(r[i].top)} px down, the other ends ${round(r[above].bottom)} px down`);
      }
    }
  }
  return failures;
}
