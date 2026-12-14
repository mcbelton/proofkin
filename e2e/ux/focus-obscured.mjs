// Rule 3 of #2565: a control that takes the keyboard's focus is never hidden whole under
// something the page draws, such as a sticky footer, a pane's sticky head or the phone's pane
// tabs (WCAG 2.2 SC 2.4.11, Focus Not Obscured (Minimum)). Run in the page (page.evaluate) on a
// screen's root element, after its other checks and its screenshot: it focuses each control in
// the tab order in turn, as Tab does (the browser scrolls it into view as it would), looks at
// what is drawn over it, and then puts the focus and every scroll back as they were. Each
// failure is
//
//   focus-obscured  a focused control that nothing of shows: another element covers all of it,
//                   or its container doesn't scroll it into view
//
// focusNotObscured is self-contained (Playwright sends its source to the page), so it uses
// nothing from outside its own body.

/** The failures under `root` (a selector), in the page it runs in. */
export async function focusNotObscured({ root = "body" } = {}) {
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
  const FOCUSABLE = "a[href], button, input:not([type=hidden]), select, textarea, summary, iframe, [contenteditable]:not([contenteditable=false]), [tabindex]";
  const controls = [...scope.querySelectorAll(FOCUSABLE)].filter((el) => el.tabIndex >= 0 && visible(el) && !helper(el));

  // What it puts back: the focus, and the scroll of everything that scrolls.
  const before = document.activeElement;
  const scrolled = [document.scrollingElement, ...document.querySelectorAll("*")]
    .filter((el) => el && (el.scrollHeight > el.clientHeight || el.scrollWidth > el.clientWidth))
    .map((el) => [el, el.scrollTop, el.scrollLeft]);

  /** The part of `el` the window and its clipping containers let show. */
  const shown = (el) => {
    const r = el.getBoundingClientRect();
    const v = { left: Math.max(r.left, 0), top: Math.max(r.top, 0), right: Math.min(r.right, window.innerWidth), bottom: Math.min(r.bottom, window.innerHeight) };
    for (let p = el.parentElement; p && p !== document.documentElement && p !== document.body; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (s.overflowX !== "visible" || s.overflowY !== "visible") {
        const b = p.getBoundingClientRect();
        const left = b.left + p.clientLeft;
        const top = b.top + p.clientTop;
        if (s.overflowX !== "visible") { v.left = Math.max(v.left, left); v.right = Math.min(v.right, left + p.clientWidth); }
        if (s.overflowY !== "visible") { v.top = Math.max(v.top, top); v.bottom = Math.min(v.bottom, top + p.clientHeight); }
      }
      // A fixed element or an open modal dialog is drawn over its containers, not in them.
      if (s.position === "fixed" || (p.localName === "dialog" && p.matches(":modal"))) break;
    }
    return v;
  };
  const mine = (el, hit) => hit && (hit === el || el.contains(hit) || hit.contains(el) || [...(el.labels ?? [])].some((l) => l.contains(hit)));

  const failures = [];
  try {
    for (const el of controls) {
      if (!el.isConnected) continue;
      el.focus();
      if (document.activeElement !== el) continue;
      // What the page does as focus moves (a menu that closes on focusout) happens first.
      await new Promise((resolve) => setTimeout(resolve, 0));
      if (document.activeElement !== el || !visible(el)) continue;
      const r = el.getBoundingClientRect();
      const v = shown(el);
      if (v.right - v.left < 1 || v.bottom - v.top < 1) {
        failures.push({
          check: "focus-obscured", rule: 3, element: describe(el),
          measurement: `focused, it is out of view: its ${round(r.width)} × ${round(r.height)} px box at (${round(r.left)}, ${round(r.top)}) is outside its container or the ${window.innerWidth} × ${window.innerHeight} px window`,
        });
        continue;
      }
      // Points across the part that may show: one that hits the control, or what is in it, shows it.
      const over = new Map();
      let seen = false;
      const N = 5;
      for (let i = 0; i < N && !seen; i += 1) {
        for (let j = 0; j < N && !seen; j += 1) {
          const x = v.left + 0.5 + ((v.right - v.left - 1) * i) / (N - 1);
          const y = v.top + 0.5 + ((v.bottom - v.top - 1) * j) / (N - 1);
          const hit = document.elementFromPoint(x, y);
          if (mine(el, hit)) seen = true;
          else if (hit) over.set(hit, (over.get(hit) ?? 0) + 1);
        }
      }
      if (seen) continue;
      const cover = [...over.entries()].sort((a, b) => b[1] - a[1])[0]?.[0];
      failures.push({
        check: "focus-obscured", rule: 3, element: describe(el),
        measurement: `focused, it is hidden whole${cover ? ` under ${describe(cover)}` : ""}: its ${round(r.width)} × ${round(r.height)} px box at (${round(r.left)}, ${round(r.top)})`,
      });
    }
  } finally {
    if (before && before !== document.body && before.isConnected && typeof before.focus === "function") before.focus({ preventScroll: true });
    else document.activeElement?.blur?.();
    for (const [el, top, left] of scrolled) {
      el.scrollTop = top;
      el.scrollLeft = left;
    }
  }
  return failures;
}
