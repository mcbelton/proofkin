// Icons on buttons (#1874), run by tests/ui.rs: every data-icon the web UI uses names an icon
// ui/app.css draws (an unknown name would show a filled square), every icon it draws is used,
// each is a 24 x 24 SVG of stroked paths only, the buttons the owner asked for carry theirs
// (the header's, the Documents dialog's and every dialog's Close), the words-only buttons carry
// none, and the page's policy lets the stylesheet draw them. Prints "ok: ..." when all pass.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const root = path.join(__dirname, "..");
const ui = path.join(root, "ui");
const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// The icons the stylesheet draws: one rule per name, and Full screen's while it is pressed.
const SVG_HEAD = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='black' "
  + "stroke-width='2' stroke-linecap='round' stroke-linejoin='round'>";
const drawn = new Map();
let pressed = null;
for (const m of css.matchAll(/\[data-icon="([^"]+)"\](\[aria-pressed="true"\])? \{ --icon: url\("data:image\/svg\+xml,([^"]+)"\); \}/g)) {
  const [, name, whilePressed, data] = m;
  assert.match(name, /^[a-z]+(-[a-z]+)*$/, `icon name ${name}`);
  const svg = data.replaceAll("%3C", "<").replaceAll("%3E", ">").replaceAll("%23", "#");
  assert.ok(!svg.includes("%"), `${name}: only <, > and # are escaped in its SVG`);
  assert.ok(svg.startsWith(SVG_HEAD) && svg.endsWith("</svg>"), `${name}: a 24 x 24 SVG stroked as the others are`);
  const shapes = svg.slice(SVG_HEAD.length, -"</svg>".length);
  assert.match(shapes, /^(<path d='[MmLlHhVvCcSsQqTtAaZz0-9 .,-]+'\/>)+$/, `${name}: paths only, nothing else`);
  if (whilePressed) {
    assert.equal(name, "fullscreen", "only Full screen has an icon of its own while pressed");
    pressed = data;
  } else {
    assert.ok(!drawn.has(name), `${name} is drawn once`);
    drawn.set(name, data);
  }
}
assert.ok(drawn.size >= 30, `the stylesheet draws the icons (${drawn.size} found)`);
assert.ok(pressed && pressed !== drawn.get("fullscreen"), "Full screen turns its corners in while it is pressed");

// The rule that draws them: a mask in the text's color before the label, kept in forced colors.
assert.match(css, /\.btn\[data-icon\]::before \{[^}]*content: "";[^}]*background-color: currentColor;[^}]*\bmask: var\(--icon\)/,
  "a .btn with data-icon draws its icon as a mask in the text's color");
assert.match(css, /@media \(forced-colors: active\) \{\s*\.btn\[data-icon\]::before \{ forced-color-adjust: none; background-color: ButtonText; \}\s*a\.btn\[data-icon\]::before \{ background-color: LinkText; \}\s*\.btn\[data-icon\]:disabled::before, \.btn\[data-icon\]\[aria-disabled="true"\]::before \{ background-color: GrayText; \}\s*\}/,
  "in forced colors the icon takes the system color of its button's text: ButtonText, LinkText on a link, GrayText when disabled or aria-disabled (#2670)");
// The page's policy lets the stylesheet draw images from data: URLs, as the masks are.
assert.match(fs.readFileSync(path.join(root, "src", "ui.rs"), "utf8"), /img-src 'self' data:/,
  "the web UI's Content-Security-Policy allows the icons' data: URLs");

// Every name the page and its scripts use, and where.
const used = new Map();
const use = (name, where) => used.set(name, [...(used.get(name) ?? []), where]);
for (const m of index.matchAll(/data-icon="([^"]*)"/g)) use(m[1], "ui/index.html");
const scripts = [];
(function walk(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (entry.name.endsWith(".js")) scripts.push(full);
  }
})(ui);
for (const file of scripts) {
  const source = fs.readFileSync(file, "utf8");
  const where = path.relative(root, file).replaceAll("\\", "/");
  // "data-icon": "x", "data-icon": cond ? "x" : "y", setAttribute("data-icon", cond ? "x" : "y").
  for (const m of source.matchAll(/["']data-icon["']\s*[:,]\s*([^,;\n)]*)/g)) {
    for (const n of m[1].matchAll(/"([^"]*)"/g)) use(n[1], where);
  }
  // A helper's option that becomes the button's data-icon (waitButton's icon).
  for (const m of source.matchAll(/\bicon:\s*"([^"]*)"/g)) use(m[1], where);
  // A button a script builds with an icon never has words only (see below).
  for (const m of source.matchAll(/el\(\s*"button"\s*,\s*\{([^{}]*)\}\s*,\s*"(Cancel|OK|Done)"\s*\)/g)) {
    assert.doesNotMatch(m[1], /data-icon/, `${where}: ${m[2]} has words only`);
  }
}
for (const [name, where] of used) assert.ok(drawn.has(name), `${where.join(", ")}: data-icon "${name}" names no icon in ui/app.css`);
for (const name of drawn.keys()) assert.ok(used.has(name), `ui/app.css draws "${name}", which no button uses`);

// The buttons the owner asked for (#1874): the header's, the Documents dialog's, every Close.
const tag = (id) => {
  const m = new RegExp(`<(?:button|a)\\b[^>]*\\bid="${id}"[^>]*>`).exec(index);
  assert.ok(m, `#${id} is in ui/index.html`);
  return m[0];
};
const iconOf = (id) => /data-icon="([^"]+)"/.exec(tag(id))?.[1];
for (const [id, name] of [
  ["docs-open", "documents"], ["start-open", "start"], ["layout-reset", "reset"],
  ["docs-full", "fullscreen"], ["docs-tab", "external"], ["docs-close", "close"], ["docs-submit", "documents"],
]) assert.equal(iconOf(id), name, `#${id} shows the ${name} icon`);
assert.match(tag("docs-full"), /aria-pressed="false"/, "Full screen says whether it is pressed, which turns its icon");
const closes = [...index.matchAll(/<button\b([^>]*)>Close<\/button>/g)];
assert.ok(closes.length >= 10, `the dialogs' Close buttons (${closes.length})`);
for (const m of closes) assert.match(m[1], /data-icon="close"/, `every Close shows the close icon: ${m[1]}`);

// Words only: Cancel, OK, Done and Skip answer a dialog rather than act; a link-styled button reads
// as a link; and an icon is never drawn twice, beside an inline SVG of the button's own.
for (const m of index.matchAll(/<(button|a)\b([^>]*)>\s*(Cancel|OK|Done|Skip: change nothing)\s*<\/\1>/g)) {
  assert.doesNotMatch(m[2], /data-icon/, `${m[3]} has words only: ${m[2]}`);
}
for (const m of index.matchAll(/<(button|a)\b([^>]*\bdata-icon="[^"]*"[^>]*)>(\s*<svg)?/g)) {
  assert.match(m[2], /\bclass="[^"]*\bbtn\b/, `data-icon is on a .btn: ${m[2]}`);
  assert.doesNotMatch(m[2], /\bclass="[^"]*\blink\b/, `a link-styled button has no icon: ${m[2]}`);
  assert.ok(!m[3], `a button with data-icon has no inline icon of its own: ${m[2]}`);
}

const buttons = [...used.values()].reduce((n, where) => n + where.length, 0);
console.log(`ok: ${buttons} buttons name ${used.size} icons, each drawn by ui/app.css as a 24 x 24 SVG mask in the text's color; the header's, the Documents dialog's and every Close carry theirs, and Cancel, OK, Done and Skip have words only`);
