// Rule 2 of #2565: targets are at least 24 × 24 px, or spaced so that a 24 px circle on each
// small one reaches no other target (WCAG 2.2 SC 2.5.8, Target Size (Minimum)). Run in the page
// (page.evaluate) on a screen's root element; each failure is
//
//   target-size  a control smaller than 24 × 24 px whose 24 px circle reaches another control
//                (or the circle of another small one)
//
// A target is a control a pointer can press: a link, button, field, summary, a widget role or
// anything in the tab order. A checkbox or radio inside its label (a chip), or beside a label
// that toggles it, is as big as the two together. A link or button in a line of text (drawn
// inline) is the SC's inline exception, and a disabled control is no target, nor one scrolled
// or cut wholly out of a box that clips it, which isn't drawn where it is.
//
// targetSize is self-contained (Playwright sends its source to the page), so it uses nothing
// from outside its own body.

/** The failures under `root` (a selector), in the page it runs in. */
export function targetSize({ root = "body", min = 24 } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "screen", element: root, measurement: "isn't on the page" }];
  const round = (n) => Math.round(n * 10) / 10;
  const clip = (text, n = 48) => (text.length > n ? `${text.slice(0, n - 1)}…` : text);
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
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
  // Visually hidden helpers for screen readers: drawn in a 1 px clipped box, on purpose.
  const helper = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width <= 1 || r.height <= 1) return true;
    const s = getComputedStyle(el);
    return (s.clip && s.clip !== "auto") || (s.clipPath && s.clipPath.startsWith("inset(50%"));
  };

  const TARGET = [
    "a[href]", "button", "input:not([type=hidden])", "select", "textarea", "summary",
    "[role=button]", "[role=link]", "[role=checkbox]", "[role=radio]", "[role=switch]", "[role=tab]",
    "[role=menuitem]", "[role=menuitemcheckbox]", "[role=menuitemradio]", "[role=option]",
    "[role=slider]", "[role=separator][tabindex]", "[tabindex]:not([tabindex^='-'])",
  ].join(", ");
  const disabled = (el) => el.matches(":disabled") || el.closest("[aria-disabled=true], [inert]");
  /** A target scrolled or cut out of a box that clips it, such as a card under the bottom of a
   * scrolling list, behind the list's sticky footer: it isn't drawn there, so nothing presses it. */
  const clippedOut = (el) => {
    const r = el.getBoundingClientRect();
    for (let p = el.parentElement; p && p !== document.body && p !== document.documentElement; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (s.overflowX === "visible" && s.overflowY === "visible") continue;
      const b = p.getBoundingClientRect();
      const left = b.left + p.clientLeft;
      const top = b.top + p.clientTop;
      if (r.right <= left || r.left >= left + p.clientWidth || r.bottom <= top || r.top >= top + p.clientHeight) return true;
    }
    return false;
  };
  /** A link or button drawn inline in a line of text. */
  const inline = (el) => {
    if (getComputedStyle(el).display !== "inline") return false;
    const parent = el.parentElement;
    return Boolean(parent && [...parent.childNodes].some((n) => n !== el && n.nodeType === Node.TEXT_NODE && n.data.trim()));
  };
  const union = (a, b) => {
    const left = Math.min(a.left, b.left);
    const top = Math.min(a.top, b.top);
    const right = Math.max(a.right, b.right);
    const bottom = Math.max(a.bottom, b.bottom);
    return { left, top, right, bottom, width: right - left, height: bottom - top };
  };
  const gap = (a, b) => Math.hypot(Math.max(0, a.left - b.right, b.left - a.right), Math.max(0, a.top - b.bottom, b.top - a.bottom));
  /** The box a pointer presses: a checkbox or radio with its label, when the label toggles it. */
  const box = (el) => {
    let r = el.getBoundingClientRect();
    if (el.localName === "input" && /^(checkbox|radio)$/.test(el.type)) {
      for (const label of el.labels ?? []) {
        if (!visible(label)) continue;
        const l = label.getBoundingClientRect();
        if (label.contains(el) || gap(r, l) <= 8) r = union(r, l);
      }
    }
    return r;
  };

  const targets = [];
  for (const el of scope.querySelectorAll(TARGET)) {
    if (!visible(el) || helper(el) || disabled(el) || inline(el) || clippedOut(el)) continue;
    const r = box(el);
    targets.push({ el, r, small: r.width < min - 0.05 || r.height < min - 0.05, cx: (r.left + r.right) / 2, cy: (r.top + r.bottom) / 2 });
  }
  // A control inside another (a button in a row in the tab order) or a label's own control is
  // part of the same target, not one beside it.
  const related = (a, b) => a.el.contains(b.el) || b.el.contains(a.el)
    || [...(a.el.labels ?? [])].some((l) => l.contains(b.el)) || [...(b.el.labels ?? [])].some((l) => l.contains(a.el));
  const failures = [];
  const radius = min / 2;
  for (const t of targets.filter((x) => x.small)) {
    let worst = null;
    for (const o of targets) {
      if (o === t || related(t, o)) continue;
      // Its circle reaches the other's box, or the other's circle when that one is small too.
      const toBox = Math.hypot(Math.max(o.r.left - t.cx, 0, t.cx - o.r.right), Math.max(o.r.top - t.cy, 0, t.cy - o.r.bottom));
      const toCircle = o.small ? Math.hypot(o.cx - t.cx, o.cy - t.cy) - radius : Infinity;
      const reach = Math.min(toBox, toCircle);
      if (reach < radius - 0.05 && (!worst || reach < worst.reach)) worst = { o, reach, toCircle: toCircle < toBox };
    }
    if (!worst) continue;
    const between = round(Math.hypot(worst.o.cx - t.cx, worst.o.cy - t.cy));
    failures.push({
      check: "target-size", rule: 2, element: describe(t.el),
      measurement: `${round(t.r.width)} × ${round(t.r.height)} px, under ${min} × ${min} px, and its ${min} px circle reaches ${worst.toCircle ? `the ${min} px circle of ` : ""}${describe(worst.o.el)} (${between} px between their centers)`,
    });
  }
  return failures;
}
