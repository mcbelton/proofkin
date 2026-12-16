// Board items' own assertion (#2022), run in the page (page.evaluate) like checks.mjs, on the
// dialog with the board's run open: #101, the issue the running plan's run works on, with its
// sub-issues (#102, #103, and a sub-issue per step) in its tree.
//
// - Each item is listed once: no card for an issue that shows in another card's tree.
// - The run's card says what its progress counts, its facts set apart with " · ": "N of M
//   closed · plan P: D of S steps done".
// - Nothing is cut: no title or fact ends in an ellipsis or is clipped (the overflow check
//   counts what spills; this names the item).
// - Facts on a line of their own under a title (a card's or a sub-issue's), and the notes under
//   a card's title, start where its text starts, not under the toggle.
// - Narrowed for a moment until its facts fit only on a line of their own, the run's card wraps
//   them there, under its title, whole and inside the card, as it does its sub-issues' lines:
//   the dialog is as wide at 1024 px as at 1440 px, and there they may fit beside the title.
// - #101's sub-issues show in the order their needs set: #102 and #103, which no step needs
//   and which GitHub listed before the run's, first.
// - Each label chip (#2812) shows the label's name, says what it is in words ("priority P1",
//   "kind bug"), and stays inside its card, whole: at 390 px the chips wrap onto more lines.
//
// boardItemsFlow is self-contained (Playwright sends its source to the page). `run` is the
// number of the card of the running plan's run, or null for a page without one (the
// self-test's).

/** The failures of Board items' text flow under `root` (a selector). */
export function boardItemsFlow({ root = "#tracker-items-dialog", slack = 1, run: runNumber = "101" } = {}) {
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "board-items", element: root, measurement: "isn't on the page" }];
  const failures = [];
  const fail = (element, measurement) => failures.push({ check: "board-items", element, measurement });
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const round = (n) => Math.round(n * 10) / 10;
  const shown = (el) => el.getClientRects().length > 0 && el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const numberOf = (text) => /^#(\d+)\b/.exec(words(text))?.[1] ?? null;
  const cards = [...scope.querySelectorAll("li.tracker-item")].filter(shown);
  const titleOf = (card) => card.querySelector(".tracker-item-title");
  const nameOf = (card) => `the card of ${words(titleOf(card)?.textContent).slice(0, 40)}`;

  // ---------- each item listed once ----------
  const listed = new Map(cards.map((c) => [numberOf(titleOf(c)?.textContent), c]));
  for (const card of cards) {
    for (const link of card.querySelectorAll("ul.tracker-tree .tracker-node-line > a")) {
      const n = numberOf(link.textContent);
      if (n && listed.has(n)) fail(nameOf(listed.get(n)), `#${n} shows in the tree of ${nameOf(card)} and again as a card`);
    }
  }

  // ---------- the run's card and its tree ----------
  const run = runNumber ? listed.get(String(runNumber)) : null;
  if (runNumber && !run) {
    fail(root, `has no card for #${runNumber}, the issue the running plan's run works on`);
  } else if (run) {
    const facts = words(run.querySelector(".tracker-item-facts")?.textContent);
    if (!/^\d+ of \d+ closed · plan \d+: \d+ of \d+ steps? done\b/.test(facts)) {
      fail(nameOf(run), `its facts "${facts}" don't say "N of M closed · plan P: D of S steps done"`);
    }
    const tree = run.querySelector(`ul.tracker-tree[aria-label="Sub-issues of #${runNumber}"]`);
    // A group of sub-issues that need one another shows its members in its place.
    const own = (li) => li.querySelector(":scope > .tracker-node-line > a")?.textContent;
    const subs = tree && shown(tree)
      ? [...tree.children].flatMap((li) => (li.classList.contains("tracker-unit")
        ? [...li.querySelectorAll(":scope > ul > li")].map(own) : [own(li)])).map(numberOf).filter(Boolean)
      : [];
    if (subs.length < 3) fail(nameOf(run), `shows ${subs.length} sub-issues in its open tree, not #102, #103 and the run's steps`);
    else if (subs[0] !== "102" || subs[1] !== "103") {
      fail(nameOf(run), `its sub-issues show as ${subs.map((n) => `#${n}`).join(", ")}: #102 and #103 aren't first`);
    }
  }

  // ---------- nothing cut, and facts and notes where the title starts ----------
  const cut = (el) => {
    const s = getComputedStyle(el);
    return s.textOverflow === "ellipsis" || (s.overflowX !== "visible" && el.scrollWidth > el.clientWidth + slack);
  };
  const texts = scope.querySelectorAll(".tracker-item-title, .tracker-item-facts, .tracker-node-line > a, .tracker-node-line > span:not(.menu-wrap), .tracker-plan-note");
  for (const el of [...texts].filter(shown)) {
    if (cut(el)) fail(`${el.className || el.localName} "${words(el.textContent).slice(0, 40)}"`, "is cut: an ellipsis or clipped text");
  }
  // A line's facts, when they wrap onto a line of their own, start where its title starts.
  const lined = (name, title, facts, said = "") => {
    if (!title || !facts || !shown(title) || !shown(facts)) return;
    const t = title.getBoundingClientRect();
    const f = facts.getBoundingClientRect();
    if (f.top >= t.bottom - slack && Math.abs(f.left - t.left) > slack) {
      fail(name, `${said}its facts, on a line of their own, start at ${round(f.left)} px, not under its title at ${round(t.left)} px`);
    }
  };
  const subLines = (card) => [...card.querySelectorAll(".tracker-node-line:not(.tracker-unit-line)")].filter(shown);
  const subTitle = (line) => line.querySelector(":scope > a, :scope > span:first-child");
  const subName = (line) => `the sub-issue ${words(subTitle(line)?.textContent).slice(0, 40)}`;
  for (const card of cards) {
    const title = titleOf(card);
    if (!title) continue;
    lined(nameOf(card), title, card.querySelector(".tracker-item-facts"));
    for (const p of [...card.children].filter((c) => c.localName === "p" && shown(c))) {
      const at = p.getBoundingClientRect().left;
      const from = title.getBoundingClientRect().left;
      if (Math.abs(at - from) > slack) {
        fail(nameOf(card), `"${words(p.textContent).slice(0, 40)}" starts at ${round(at)} px, not under its title at ${round(from)} px`);
      }
    }
    for (const line of subLines(card)) lined(subName(line), subTitle(line), line.querySelector(":scope > .tracker-node-facts"));
  }

  // ---------- the run's card, narrowed: its facts wrap whole under its title ----------
  // The dialog is as wide at 1024 px as at 1440 px, and there the seeded card's facts may fit
  // beside its title. So the card is narrowed for a moment, as a longer title would crowd it,
  // until its facts fit only on a line of their own: they wrap there, under the title, whole
  // (no word, issue number or name broken) and inside the card, as do its sub-issues' lines.
  const main = run?.querySelector(".tracker-item-main");
  const runFacts = run?.querySelector(".tracker-item-facts");
  if (main && runFacts && shown(runFacts)) {
    const was = run.style.width;
    const t = titleOf(run).getBoundingClientRect();
    const f = runFacts.getBoundingClientRect();
    const over = main.getBoundingClientRect().width - (f.width + 2);
    if (f.top < t.bottom - slack && over > 0) run.style.width = `${run.getBoundingClientRect().width - over}px`;
    try {
      const said = "narrowed to make its facts wrap, ";
      const n = runFacts.getBoundingClientRect();
      if (n.top < titleOf(run).getBoundingClientRect().bottom - slack) {
        fail(nameOf(run), `${said}its facts still sit beside its title, not on a line of their own`);
      }
      lined(nameOf(run), titleOf(run), runFacts, said);
      for (const line of subLines(run)) lined(subName(line), subTitle(line), line.querySelector(":scope > .tracker-node-facts"), said);
      const edge = run.getBoundingClientRect().right;
      for (const el of run.querySelectorAll(".tracker-item-title, .tracker-item-facts, .tracker-node-line > *")) {
        const r = el.getBoundingClientRect();
        if (shown(el) && r.right > edge + slack) {
          fail(`${el.className || el.localName} "${words(el.textContent).slice(0, 40)}"`, `${said}spills ${round(r.right - edge)} px past its card`);
        }
      }
      const texts = document.createTreeWalker(run, NodeFilter.SHOW_TEXT);
      for (let node = texts.nextNode(); node; node = texts.nextNode()) {
        if (!node.parentElement || !shown(node.parentElement)) continue;
        for (const match of node.data.matchAll(/\S{2,}/g)) {
          // A run longer than any line could hold may break (as checks.mjs lets it).
          if (match[0].length > 48) continue;
          const range = document.createRange();
          range.setStart(node, match.index);
          range.setEnd(node, match.index + match[0].length);
          const tops = [];
          for (const r of [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0)) {
            if (!tops.some((top) => Math.abs(top - r.top) < r.height / 2)) tops.push(r.top);
          }
          if (tops.length > 1) fail(nameOf(run), `${said}"${match[0]}" breaks across ${tops.length} lines`);
        }
      }
    } finally {
      // Through the CSSOM, as it was set: the page's Content-Security-Policy blocks style
      // attributes.
      run.style.width = was;
      if (!run.style.length) run.removeAttribute("style");
    }
  }
  // ---------- label chips: named in words, whole and inside their card ----------
  for (const card of cards) {
    const edge = card.getBoundingClientRect().right;
    for (const chip of [...card.querySelectorAll(".tracker-label")].filter(shown)) {
      const hidden = chip.querySelector(".visually-hidden");
      const said = words(chip.textContent);
      const seen = words(said.slice(words(hidden?.textContent).length));
      const name = `the label "${seen || said}" in ${nameOf(card)}`;
      if (!hidden || !seen || !/^(priority|severity|kind|label) \S/.test(said)) {
        fail(name, `says "${said}", not what it is and its name ("priority P1", "label docs")`);
      }
      const r = chip.getBoundingClientRect();
      if (r.right > edge + slack) fail(name, `spills ${round(r.right - edge)} px past its card`);
      if (cut(chip)) fail(name, "is cut: an ellipsis or clipped text");
    }
  }
  return failures;
}
