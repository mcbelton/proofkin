// Rule 7 of #2565: statuses come from one closed set (#2620). Every status chip (`.status`) the
// screen draws is one of the page's set (statusSet() in ui/app/12-status.js), says its word, and
// draws its icon; across the screen each word has one icon and one color, and no two words share
// an icon. Run in the page (page.evaluate) on a screen's root element; each failure is
//
//   status-unknown  a chip whose data-status the set doesn't have, or a page with chips and
//                   no set
//   status-word     a chip whose words aren't its status's word
//   status-icon     a chip with no icon drawn, or not its status's icon
//   status-look     a word drawn in two colors or backgrounds, or with two icons, on one screen
//   status-shared   two words drawing one icon
//
// statusVocabulary is self-contained (Playwright sends its source to the page), so it uses
// nothing from outside its own body.

/** The failures under `root` (a selector), in the page it runs in. */
export function statusVocabulary({ root = "body" } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "screen", element: root, measurement: "isn't on the page" }];
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const describe = (el) => {
    let name = el.localName;
    if (el.id) name += `#${el.id}`;
    const classes = typeof el.className === "string" ? el.className.split(/\s+/).filter(Boolean).slice(0, 2) : [];
    if (classes.length) name += `.${classes.join(".")}`;
    const said = words(el.textContent);
    if (said) name += ` "${said.length > 48 ? `${said.slice(0, 47)}…` : said}"`;
    const anchor = el.parentElement?.closest("[id]");
    if (!el.id && anchor && anchor !== document.body) name += ` in #${anchor.id}`;
    return name;
  };
  const visible = (el) => {
    if (el.checkVisibility && !el.checkVisibility({ checkVisibilityCSS: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  // The icon a chip draws: its ::before's content, unquoted ("none" or "" draws none). A browser
  // may give attr(data-glyph) as it is written rather than the text it draws.
  const drawn = (icon) => {
    const content = getComputedStyle(icon, "::before").content;
    if (!content || content === "none" || content === "normal") return "";
    if (/^attr\(\s*data-glyph\s*\)/.test(content)) return icon.dataset.glyph ?? "";
    const quoted = /^"(.*?)"/.exec(content);
    return quoted ? quoted[1] : content;
  };

  const chips = [...scope.querySelectorAll(".status")].filter(visible);
  if (!chips.length) return [];
  const set = typeof window.statusSet === "function" ? window.statusSet() : null;
  if (!set) return [{ check: "status-unknown", rule: 7, element: root, measurement: "draws status chips, but the page has no status set (statusSet)" }];
  const byKey = new Map(set.map((s) => [s.key, s]));
  const failures = [];
  const fail = (check, el, measurement) => failures.push({ check, rule: 7, element: el ? describe(el) : root, measurement });
  // Each word's looks on this screen: { icons, colors, backgrounds, first }.
  const looks = new Map();
  for (const chip of chips) {
    const s = byKey.get(chip.dataset.status);
    if (!s) {
      fail("status-unknown", chip, `data-status ${JSON.stringify(chip.dataset.status ?? null)} isn't in the set (${set.map((x) => x.key).join(", ")})`);
      continue;
    }
    const said = words(chip.textContent);
    if (said !== s.word) fail("status-word", chip, `says "${said}", not "${s.word}"`);
    const icon = chip.querySelector(":scope > .status-icon");
    const glyph = icon ? drawn(icon) : "";
    if (!icon || icon.dataset.glyph !== s.glyph || glyph !== s.glyph) {
      fail("status-icon", chip, icon ? `draws "${glyph}", not ${s.word}'s "${s.glyph}"` : "has no .status-icon");
    }
    const style = getComputedStyle(chip);
    const look = looks.get(s.word) ?? { icons: new Set(), colors: new Set(), backgrounds: new Set(), first: chip };
    look.icons.add(glyph);
    look.colors.add(style.color);
    look.backgrounds.add(style.backgroundColor);
    looks.set(s.word, look);
  }
  for (const [word, look] of looks) {
    for (const [what, values] of [["icons", look.icons], ["colors", look.colors], ["backgrounds", look.backgrounds]]) {
      if (values.size > 1) fail("status-look", look.first, `${word} is drawn with ${values.size} ${what} on this screen: ${[...values].join(" | ")}`);
    }
  }
  const owners = new Map();
  for (const [word, look] of looks) {
    for (const icon of look.icons) {
      if (!icon) continue;
      if (owners.has(icon) && owners.get(icon) !== word) {
        fail("status-shared", look.first, `${word} and ${owners.get(icon)} both draw "${icon}"`);
      }
      owners.set(icon, word);
    }
  }
  return failures;
}
