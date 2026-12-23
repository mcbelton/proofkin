const assert = require("node:assert/strict");

// Color-bearing rules used in the factory, with inheritance and the normal, hovered,
// checked and placeholder styles. This checks CSS colors, not browser layout or pixels.
module.exports = function contrastOf(css, describe) {
  css = css.split("/*").map((part, i) => i ? part.slice(part.indexOf("*/") + 2) : part).join("");
  const declarations = (body) => Object.fromEntries([...body.matchAll(/([a-z-][\w-]*):\s*([^;{}]+)(?:;|$)/gi)]
    .map(([, property, value]) => [property === "background" ? "background-color" : property, value.trim()]));
  const rules = [...css.matchAll(/([^{}]+){((?:[^{}]|{[^{}]*})*)}/g)];
  const rule = (selector) => declarations(rules.find(([, sel]) => sel.trim() === selector)?.[2] ?? "");
  const light = rule(":root");
  const dark = { ...light, ...rule(':root[data-theme="dark"]') };
  assert.equal(light["color-scheme"], "light");
  assert.equal(dark["color-scheme"], "dark");
  const outline = rule(":focus-visible").outline;
  assert.match(outline, /^[1-9][0-9]*px solid var[(]--[a-z-]+[)]$/);
  const colorRules = [];
  for (const [, list, body] of rules) {
    if (list.trim().startsWith("@")) continue;
    const props = declarations(body);
    if (!["color", "background-color", "filter", "opacity"].some((p) => p in props)) continue;
    for (const item of list.split(",")) {
      const hover = item.includes(":hover");
      const checked = item.includes(":has(input:checked)");
      const placeholder = item.includes("::placeholder");
      const sel = item.trim().replace(":hover", "").replace(":has(input:checked)", "").replace("::placeholder", "");
      if (!sel || /[:()+]/.test(sel) || sel.includes(String.fromCharCode(126))) continue;
      const [parent, child] = sel.includes(">") ? sel.split(">").map((s) => s.trim()) : [null, sel];
      const specificity = 10000 * (sel.match(/#[a-z0-9_-]+/gi)?.length ?? 0)
        + 100 * ((sel.match(/[.[]/g)?.length ?? 0) + Number(hover) + Number(checked))
        + sel.split(/\s+/).filter((part) => /^[a-z]/i.test(part)).length + Number(checked);
      colorRules.push({ parent, child, hover, checked, placeholder, specificity, props });
    }
  }
  colorRules.sort((a, b) => a.specificity - b.specificity); // Later CSS wins ties.
  const paint = (n, hovered, placeholder = false) => {
    const props = {};
    for (const r of colorRules) {
      if (r.placeholder !== placeholder || (r.hover && !hovered)) continue;
      if (n.matches(r.child) && (!r.parent || n.parentNode?.matches?.(r.parent))
          && (!r.checked || n.querySelector("input:checked"))) Object.assign(props, r.props);
    }
    return props;
  };
  const rgb = (cssColor, tokens) => {
    assert.ok(cssColor, "expected a foreground or background color");
    const value = cssColor.startsWith("var(") ? tokens[cssColor.slice(4, -1)] : cssColor;
    assert.match(value ?? "", /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i, `undetermined color: ${cssColor}`);
    const hex = value.slice(1);
    return (hex.length === 3 ? [...hex].map((c) => c + c) : hex.match(/../g)).map((c) => parseInt(c, 16) / 255);
  };
  const luminance = (channels, brightness) => channels.map((c) => c * brightness)
    .map((c) => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)
    .reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0);
  const check = (n, fg, bg, minimum, brightness = 1) => {
    for (const [theme, tokens] of Object.entries({ light, dark })) {
      const a = luminance(rgb(fg, tokens), brightness);
      const b = luminance(rgb(bg, tokens), brightness);
      const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      assert.ok(ratio >= minimum, `${theme}: ${describe(n)} uses ${fg} on ${bg}: ${ratio.toFixed(2)}:1, needs ${minimum}:1`);
    }
  };
  return (nodes, tabbable) => {
    const cache = [new Map(), new Map()];
    const colors = (n, hovered) => {
      if (!n?.localName) return {};
      const saved = cache[Number(hovered)];
      if (!saved.has(n)) {
        const { color, "background-color": bg, filter } = paint(n, hovered);
        const inherited = colors(n.parentNode, hovered);
        saved.set(n, {
          fg: color && color !== "inherit" ? color : inherited.fg,
          bg: bg && !["none", "transparent"].includes(bg) ? bg : inherited.bg,
          brightness: filter?.startsWith("brightness(") ? Number(filter.slice(11, -1)) : 1,
        });
      }
      return saved.get(n);
    };
    for (const n of nodes) {
      // Inactive controls are exempt; their instructions, errors and status text are not.
      if (n.closest(".visually-hidden, [disabled]")) continue;
      const field = n.matches('input[type="text"], input[type="number"], textarea');
      const placeholder = field && !n.value && n.hasAttribute("placeholder");
      if (!(placeholder || (field && n.value) || n.childNodes.some((c) => !c.localName && c.textContent.trim()))) continue;
      for (const hover of [false, true]) {
        const { fg, bg, brightness } = colors(n, hover);
        const text = placeholder ? paint(n, hover, true) : {};
        if (placeholder) {
          assert.ok(text.color, `${describe(n)} must set a placeholder color, not rely on the browser default`);
          assert.equal(text.opacity, "1", `${describe(n)} must not let the browser fade the placeholder`);
        }
        // All factory text is below the WCAG large-text size, headings included.
        check(n, text.color ?? fg, bg, 4.5, brightness);
      }
    }
    for (const n of tabbable) check(n, outline.split(" ").at(-1), colors(n.parentNode, false).bg, 3);
  };
};
