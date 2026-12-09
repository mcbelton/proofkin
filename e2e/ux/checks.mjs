// The UX check's measurements, run in the page (page.evaluate) on a screen's root element. Each
// failure names its check, the element and what was measured:
//
//   overflow    an element spills past its container (or its text is cut off), or past the
//               window; content a scrolling container lets you scroll to doesn't count
//   alignment   controls side by side in one row share neither a top nor a baseline
//   text-size   text drawn under 12 px: its font size times any scale (SVG text too)
//   word-break  a line breaks inside a word, such as a step name at its hyphen (a run of more
//               than 48 characters without a space, such as a ticket or a hash, may break)
//
// runChecks is self-contained (Playwright sends its source to the page), so it uses nothing
// from outside its own body.

/** The failures on the screen under `root` (a selector), in the page it runs in. */
export function runChecks({ root = "body", minText = 12, slack = 1 } = {}) {
  const failures = [];
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "screen", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const clip = (text, n = 48) => (text.length > n ? `${text.slice(0, n - 1)}…` : text);
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();

  /** An element as a person finds it: its tag, id and classes, its words, and where it is. */
  const describe = (el) => {
    let name = el.localName;
    if (el.id) name += `#${el.id}`;
    const classes = typeof el.className === "string" ? el.className.split(/\s+/).filter(Boolean).slice(0, 2) : [];
    if (classes.length) name += `.${classes.join(".")}`;
    const said = words(el.getAttribute("aria-label") || el.textContent || el.getAttribute("title") || el.getAttribute("placeholder") || "");
    if (said) name += ` "${clip(said)}"`;
    const anchor = el.parentElement?.closest("[id]");
    if (!el.id && anchor && anchor !== document.body) name += ` in #${anchor.id}`;
    return name;
  };

  const visible = (el) => {
    if (!el.isConnected) return false;
    if (el.checkVisibility && !el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  /** Visually hidden helpers for screen readers: drawn in a 1 px clipped box, on purpose. */
  const helper = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width <= 1 || r.height <= 1) return true;
    const s = getComputedStyle(el);
    return (s.clip && s.clip !== "auto") || (s.clipPath && s.clipPath.startsWith("inset(50%"));
  };
  const all = [scope, ...scope.querySelectorAll("*")].filter((el) => el instanceof HTMLElement && visible(el) && !helper(el));
  const styles = new Map(all.map((el) => [el, getComputedStyle(el)]));
  const style = (el) => styles.get(el) ?? getComputedStyle(el);
  // Form fields scroll their own text, and closed parts aren't drawn.
  const OWN_SCROLL = new Set(["input", "textarea", "select", "iframe", "img", "video", "canvas", "svg", "option"]);
  const scrolls = (s) => /(auto|scroll)/.test(s);

  // ---------- overflow: past its container ----------
  const spills = new Map();
  for (const el of all) {
    if (OWN_SCROLL.has(el.localName)) continue;
    const s = style(el);
    if (s.display === "inline" || s.display === "contents" || s.display === "table-row-group") continue;
    if (el.clientWidth <= 1 || el.clientHeight <= 1) continue;
    const box = el.getBoundingClientRect();
    const inner = {
      left: box.left + el.clientLeft, top: box.top + el.clientTop,
      right: box.left + el.clientLeft + el.clientWidth, bottom: box.top + el.clientTop + el.clientHeight,
    };
    for (const [axis, over, scrolling, size] of [
      ["x", el.scrollWidth - el.clientWidth, scrolls(s.overflowX), el.clientWidth],
      ["y", el.scrollHeight - el.clientHeight, scrolls(s.overflowY), el.clientHeight],
    ]) {
      if (over <= slack || scrolling) continue;
      const shown = (axis === "x" ? s.overflowX : s.overflowY) === "visible";
      // The descendant that reaches furthest past the box, if an element does; else its text.
      let culprit = null;
      let reach = slack;
      for (const child of el.querySelectorAll("*")) {
        if (!styles.has(child)) continue;
        const r = child.getBoundingClientRect();
        const past = axis === "x" ? Math.max(r.right - inner.right, inner.left - r.left) : r.bottom - inner.bottom;
        if (past > reach || (culprit && past === reach && culprit.contains(child))) {
          culprit = child;
          reach = past;
        }
      }
      const what = culprit ?? el;
      const side = axis === "x" ? "width" : "height";
      const measurement = culprit
        ? `${shown ? "spills" : "is cut off"} ${round(reach)} px past the ${round(size)} px ${side} of its container ${describe(el)}`
        : `its text ${shown ? "spills" : "is cut off"}: ${round(over)} px past its ${round(size)} px ${side}`;
      // An element that spills out of several containers is named once, with the innermost.
      spills.set(`${axis}:${[...all].indexOf(what)}`, { check: "overflow", element: describe(what), measurement });
    }
  }
  failures.push(...spills.values());

  // ---------- overflow: past the window ----------
  const width = document.documentElement.clientWidth;
  const height = window.innerHeight;
  const clippedAbove = (el) => {
    for (let p = el.parentElement; p && p !== document.body && p !== document.documentElement; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (s.overflowX !== "visible" || s.position === "fixed") return true;
    }
    return false;
  };
  const pastWindow = (el) => {
    const r = el.getBoundingClientRect();
    return r.right > width + slack || r.left < -slack;
  };
  for (const el of all) {
    if (!pastWindow(el) || clippedAbove(el)) continue;
    // The outermost element past it is named, not each of its children.
    if (el.parentElement && styles.has(el.parentElement) && pastWindow(el.parentElement)) continue;
    const r = el.getBoundingClientRect();
    failures.push({
      check: "overflow", element: describe(el),
      measurement: `goes past the ${width} px wide window: from ${round(r.left)} px to ${round(r.right)} px`,
    });
  }
  if (scope.localName === "dialog") {
    const r = scope.getBoundingClientRect();
    if (r.bottom > height + slack || r.top < -slack || r.right > width + slack || r.left < -slack) {
      failures.push({
        check: "overflow", element: describe(scope),
        measurement: `the dialog (${round(r.width)} × ${round(r.height)} px) doesn't fit the ${width} × ${height} px window`,
      });
    }
  }

  // ---------- alignment: controls side by side in one row ----------
  const CONTROL = "button, select, textarea, input:not([type=hidden]), a.btn, [role=button], [role=radio], [role=tab], [role=checkbox], [role=switch], [role=combobox]";
  const ROW = 160;
  const metrics = (el) => {
    const r = el.getBoundingClientRect();
    const size = parseFloat(getComputedStyle(el).fontSize) || 0;
    // Controls center their text: its baseline is about 0.3 em under the middle.
    return { el, top: r.top, bottom: r.bottom, base: (r.top + r.bottom) / 2 + 0.3 * size };
  };
  for (const parent of all) {
    const s = style(parent);
    const flow = s.display.includes("flex") ? (s.flexDirection.startsWith("row") ? "row" : null)
      : s.display.includes("grid") || s.display === "block" || s.display === "flow-root" || s.display === "list-item" || s.display.includes("inline") ? "row" : null;
    if (!flow) continue;
    const items = [...parent.children].filter((c) => styles.has(c) && !["absolute", "fixed"].includes(style(c).position));
    if (items.length < 2) continue;
    // Its children that share a line: their boxes overlap from top to bottom.
    const sorted = items.map((c) => ({ c, r: c.getBoundingClientRect() })).sort((a, b) => a.r.top - b.r.top);
    const lines = [];
    for (const item of sorted) {
      const line = lines.find((l) => item.r.top < l.bottom - 1 && item.r.bottom > l.top + 1);
      if (line) {
        line.items.push(item);
        line.top = Math.min(line.top, item.r.top);
        line.bottom = Math.max(line.bottom, item.r.bottom);
      } else {
        lines.push({ top: item.r.top, bottom: item.r.bottom, items: [item] });
      }
    }
    for (const line of lines) {
      const controls = line.items.map(({ c, r }) => {
        if (c.matches(CONTROL)) return c;
        if (r.height > ROW) return null;
        return [...c.querySelectorAll(CONTROL)].find((d) => styles.has(d)) ?? null;
      }).filter(Boolean);
      if (controls.length < 2) continue;
      const shown = controls.map(metrics);
      const first = shown[0];
      const off = shown.find((m) => Math.abs(m.top - first.top) > 2 && Math.abs(m.base - first.base) > 2 && Math.abs(m.bottom - first.bottom) > 2);
      if (!off) continue;
      failures.push({
        check: "alignment", element: describe(off.el),
        measurement: `in a row with ${describe(first.el)}, it shares neither a top nor a baseline: tops ${round(first.top)} px and ${round(off.top)} px, baselines ${round(first.base)} px and ${round(off.base)} px`,
      });
    }
  }

  // ---------- text: its size as drawn, and words broken across lines ----------
  const SKIP = new Set(["option", "title", "desc", "style", "script", "noscript", "template", "textarea", "select"]);
  const LONGEST_WORD = 48;
  const texts = document.createTreeWalker(scope, NodeFilter.SHOW_TEXT, {
    acceptNode: (n) => (n.data.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT),
  });
  const sized = new Set();
  for (let node = texts.nextNode(); node; node = texts.nextNode()) {
    const el = node.parentElement;
    if (!el || SKIP.has(el.localName) || el.closest("select, option, template")) continue;
    const isSvg = el instanceof SVGElement;
    if (isSvg ? !(el.getClientRects().length && el.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false) : !styles.has(el)) continue;
    const s = getComputedStyle(el);
    if (!sized.has(el)) {
      sized.add(el);
      const font = parseFloat(s.fontSize);
      let scale = 1;
      if (isSvg && el.getScreenCTM) {
        const m = el.getScreenCTM();
        if (m) scale = Math.sqrt(Math.abs(m.a * m.d - m.b * m.c));
      } else {
        // Its box as drawn against its box as laid out, along its longer side. offsetWidth and
        // offsetHeight are whole pixels: a difference within their rounding is no scale (12 px
        // text in a 16.8 px line is laid out 17 px high, and drawn at 12 px).
        const r = el.getBoundingClientRect();
        const [drawnSide, laidSide] = el.offsetWidth >= el.offsetHeight ? [r.width, el.offsetWidth] : [r.height, el.offsetHeight];
        if (laidSide > 0 && Math.abs(drawnSide - laidSide) > 1) scale = drawnSide / laidSide;
      }
      const drawn = font * scale;
      if (drawn < minText - 0.05) {
        failures.push({
          check: "text-size", element: describe(el),
          measurement: Math.abs(scale - 1) > 0.01
            ? `${round(font)} px drawn at ${scale.toFixed(2)}× is ${round(drawn)} px, under ${minText} px`
            : `${round(drawn)} px, under ${minText} px`,
        });
      }
    }
    if (isSvg || s.whiteSpace === "pre" || s.whiteSpace === "nowrap") continue;
    // A run longer than any line could hold (a ticket, a hash, a long address) has to break.
    for (const match of node.data.matchAll(/\S{2,}/g)) {
      if (match[0].length > LONGEST_WORD) continue;
      const range = document.createRange();
      range.setStart(node, match.index);
      range.setEnd(node, match.index + match[0].length);
      const rects = [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
      if (rects.length < 2) continue;
      const tops = rects.map((r) => r.top);
      if (Math.max(...tops) - Math.min(...tops) < Math.min(...rects.map((r) => r.height)) / 2) continue;
      // Where it breaks: its letters, a part per line.
      const parts = [];
      let lastTop = null;
      for (let i = 0; i < match[0].length; i += 1) {
        range.setStart(node, match.index + i);
        range.setEnd(node, match.index + i + 1);
        const top = range.getBoundingClientRect().top;
        if (lastTop === null || Math.abs(top - lastTop) > 2) parts.push("");
        parts[parts.length - 1] += match[0][i];
        lastTop = top;
      }
      failures.push({
        check: "word-break", element: describe(el),
        measurement: `"${clip(match[0], 60)}" breaks inside the word, across ${parts.length} lines: ${parts.map((p) => `"${p}"`).join(" / ")}`,
      });
    }
  }
  return failures;
}
