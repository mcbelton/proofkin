// The plan graph's own assertion (#1395), run in the page (page.evaluate) like checks.mjs. The
// drawing is drawn at 100% or more, never shrunk (its text was drawn at about 0.6×); it is no
// taller than what it draws (its cards, part headers and arrows) and the margin it keeps around
// them, so a one-row plan's drawing is as tall as its row; and its canvas, the box it scrolls
// in, is no taller than the drawing, its border, a scroll bar and what it lists under the
// drawing (a one-row plan sat in a canvas 468 px tall). The text-size check measures the text;
// this names the drawing and the canvas when they are too large or shrunk.
//
// graphFit is self-contained (Playwright sends its source to the page).

/** The failures of the plan graph's drawing and canvas under `root` (a selector). */
export function graphFit({ root = "#graph-dialog", slack = 2 } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "graph-fit", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const shown = (el) => el.getClientRects().length > 0 && el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const svg = [...scope.querySelectorAll(".pg-canvas .pg-svg")].find(shown);
  if (!svg) return [{ check: "graph-fit", element: `${root} .pg-svg`, measurement: "shows no plan graph" }];
  const canvas = svg.closest(".pg-canvas");
  const failures = [];
  const s = svg.getBoundingClientRect();
  const view = svg.viewBox.baseVal;
  // Drawn at 100% or more: as large as its viewBox's units, or larger zoomed in.
  const scale = view?.width && view?.height ? Math.min(s.width / view.width, s.height / view.height) : 1;
  if (scale < 1 - 0.01) {
    failures.push({
      check: "graph-fit", element: "svg.pg-svg",
      measurement: `drawn at ${scale.toFixed(2)}×: its ${round(view.width)} × ${round(view.height)} units in ${round(s.width)} × ${round(s.height)} px`,
    });
  }
  // What it draws, and the margin it keeps: as far as its first card is from its left edge.
  const boxes = [...svg.querySelectorAll(".pg-node .pg-box, .pg-part-box")].map((el) => el.getBoundingClientRect());
  if (!boxes.length) return [...failures, { check: "graph-fit", element: "svg.pg-svg", measurement: "draws no step" }];
  const margin = Math.min(...boxes.map((r) => r.left)) - s.left;
  // Every arrow, the implied ones too (shown on hover or focus), where it goes.
  const arrows = [...svg.querySelectorAll(".pg-edge")].map((el) => el.getBoundingClientRect()).filter((r) => r.height || r.width);
  const lowest = Math.max(...boxes.map((r) => r.bottom), ...arrows.map((r) => r.bottom));
  const needs = lowest - s.top + margin;
  if (s.height > needs + slack) {
    failures.push({
      check: "graph-fit", element: "svg.pg-svg",
      measurement: `the drawing is ${round(s.height)} px tall, past the ${round(needs)} px its steps and arrows need with its ${round(margin)} px margin`,
    });
  }
  // Its canvas: the drawing (or the tip under a card, where that reaches lower), its border, a
  // scroll bar sideways and what it lists under the drawing.
  const c = canvas.getBoundingClientRect();
  const cs = getComputedStyle(canvas);
  const border = parseFloat(cs.borderTopWidth) + parseFloat(cs.borderBottomWidth);
  const bar = canvas.offsetHeight - canvas.clientHeight - border;
  const notes = [...canvas.querySelectorAll(":scope > .pg-notes")].filter(shown).reduce((sum, el) => sum + el.getBoundingClientRect().height, 0);
  const tip = [...canvas.querySelectorAll(".pg-tip")].find(shown);
  const stage = Math.max(s.height, tip ? tip.getBoundingClientRect().bottom - s.top : 0);
  const fits = stage + border + bar + notes;
  if (c.height > fits + slack) {
    failures.push({
      check: "graph-fit", element: "div.pg-canvas",
      measurement: `the canvas is ${round(c.height)} px tall around a ${round(s.height)} px drawing${tip ? " and its tip" : ""}: it needs ${round(fits)} px`,
    });
  }
  return failures;
}
