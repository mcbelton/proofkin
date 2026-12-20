// Rule 13 of #2565 (#2623): AI, draft, practice and live labels. Each trust label the screen
// draws (`.trust-label`, trustLabel() in ui/app/10-core.js) says what it is in words and an icon,
// in an element of its own outside the drafted text, so that text can't imitate or hide it; a
// card that waits on the owner says whether it practices or acts live, and that it is a draft;
// and a practice card is never signed off. Run in the page (page.evaluate) on a screen's root
// element; each failure is
//
//   trust-look      a label without words, or without its icon, or of a kind the page doesn't
//                   draw
//   trust-inside    a label inside the drafted text (its `pre`, or the change it shows)
//   trust-missing   an Inbox card that waits on the owner (a practice draft, or a sign-off) with
//                   no practice or live label, or no draft label; a draft of a next step with no
//                   draft label
//   trust-words     a practice label that doesn't say "PRACTICE – nothing is sent", a live one
//                   that doesn't start "LIVE – ", or a draft one that doesn't say nothing is sent
//   trust-both      a card with a practice and a live label, or two of either
//   trust-signable  a practice card whose sign-off can be pressed
//
// trustLabels is self-contained (Playwright sends its source to the page), so it uses nothing
// from outside its own body.

/** The failures under `root` (a selector), in the page it runs in. */
export function trustLabels({ root = "body" } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "screen", element: root, measurement: "isn't on the page" }];
  const KINDS = ["practice", "live", "draft", "ai", "bound"];
  const PRACTICE = "PRACTICE – nothing is sent";
  const LIVE = "LIVE – ";
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const describe = (el) => {
    let name = el.localName;
    if (el.id) name += `#${el.id}`;
    const classes = typeof el.className === "string" ? el.className.split(/\s+/).filter(Boolean).slice(0, 2) : [];
    if (classes.length) name += `.${classes.join(".")}`;
    for (const data of ["proposal", "chatAction", "trust"]) {
      if (el.dataset?.[data]) name += `[data-${data.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}="${el.dataset[data]}"]`;
    }
    const said = words(el.textContent);
    if (said && !el.dataset?.proposal && !el.dataset?.chatAction) name += ` "${said.length > 48 ? `${said.slice(0, 47)}…` : said}"`;
    const anchor = el.parentElement?.closest("[id]");
    if (!el.id && anchor && anchor !== document.body) name += ` in #${anchor.id}`;
    return name;
  };
  const visible = (el) => {
    if (el.checkVisibility && !el.checkVisibility({ checkVisibilityCSS: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const failures = [];
  const fail = (check, el, measurement) => failures.push({ check, rule: 13, element: describe(el), measurement });
  // Where a card shows the change it drafted: its text, title and exact change.
  const DRAFTED = "pre, .inbox-proposal-change, .inbox-proposal-exact, .chat-action-change, .chat-action-exact";

  const labels = [...scope.querySelectorAll(".trust-label")].filter(visible);
  for (const label of labels) {
    const kind = label.dataset.trust ?? "";
    if (!KINDS.includes(kind) || !label.classList.contains(`trust-${kind}`)) {
      fail("trust-look", label, `is of kind ${JSON.stringify(kind)}, not one of ${KINDS.join(", ")} with its class trust-<kind>`);
    }
    const icon = label.querySelector("svg");
    const iconBox = icon?.getBoundingClientRect();
    if (!icon || !icon.querySelector("path, circle, rect, line, polyline, polygon") || !iconBox?.width || !iconBox?.height) {
      fail("trust-look", label, "draws no icon: a label says what it is in words and an icon, never color alone");
    }
    if (!words(label.textContent)) fail("trust-look", label, "has no words");
    const inside = label.parentElement?.closest(DRAFTED);
    if (inside && scope.contains(inside)) {
      fail("trust-inside", label, `is inside the drafted text (${describe(inside)}), which could imitate or hide it`);
    }
    const said = words(label.textContent);
    if (kind === "practice" && said !== PRACTICE) fail("trust-words", label, `says "${said}", not "${PRACTICE}"`);
    if (kind === "live" && !said.startsWith(LIVE)) fail("trust-words", label, `says "${said}", which doesn't start "${LIVE}"`);
    if (kind === "draft" && !/nothing (is )?sent/i.test(said)) fail("trust-words", label, `says "${said}", not that nothing is sent`);
  }

  // A card's own labels: those not in a card inside it.
  const own = (card, kind) => [...card.querySelectorAll(`.trust-label[data-trust="${kind}"]`)]
    .filter((l) => visible(l) && l.closest(".inbox-proposal, .chat-action") === card);
  const WAITING = ["practice", "graded", "asking"];
  const cards = [...scope.querySelectorAll(".inbox-proposal")].filter(visible);
  for (const card of cards) {
    const practice = own(card, "practice");
    const live = own(card, "live");
    const signOff = [...card.querySelectorAll(".inbox-sign-off")].filter((b) => visible(b) && b.closest(".inbox-proposal") === card);
    if (WAITING.includes(card.dataset.state) || signOff.length) {
      if (practice.length + live.length === 0) {
        fail("trust-missing", card, `waits on you (${card.dataset.state ?? "a sign-off"}) with no PRACTICE or LIVE label`);
      }
      if (!own(card, "draft").length) fail("trust-missing", card, `waits on you (${card.dataset.state ?? "a sign-off"}) with no draft label`);
    }
    if (practice.length + live.length > 1) {
      fail("trust-both", card, `has ${practice.length} PRACTICE and ${live.length} LIVE labels, not one of them`);
    }
    if (practice.length) {
      for (const button of signOff.filter((b) => !b.disabled && b.getAttribute("aria-disabled") !== "true")) {
        fail("trust-signable", button, "is a practice card's sign-off, and can be pressed: a practice draft is never signed off");
      }
    }
  }
  for (const card of [...scope.querySelectorAll('.chat-action[data-state="draft"]')].filter(visible)) {
    if (!own(card, "draft").length) fail("trust-missing", card, "is a draft with no draft label");
  }
  return failures;
}
