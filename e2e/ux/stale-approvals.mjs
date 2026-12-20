// Rule 14 of #2565 (#2623): a stale approval is refused, and the page says so. When the agent
// refuses an approval (any request that isn't a GET) with 409 and `"reason": "changed"`, as it
// does when what the card showed changed since, the screen fails when
//
//   stale-unsaid   no alert on the screen (role="alert") says "Changed since you looked —
//                  review again"
//   stale-retry    the card that says so still offers Retry, which would send the refused
//                  approval again rather than ask for a new look at the change as it is now
//   stale-unseen   on a screen that refuses one on purpose (its `stale`), the agent refused
//                  nothing as changed, so the rule wasn't checked there
//
// watchStale runs on every screen; staleShown runs in the page (page.evaluate) and is
// self-contained (Playwright sends its source to the page), so it uses nothing from outside its
// own body.

/** What the page says of an approval the agent refused as changed (approvalRefusal() in
 * ui/app/10-core.js). */
export const CHANGED_WORDS = "Changed since you looked — review again";

/** Rule 14's findings in the page, given the paths of the requests the agent refused as
 * changed, `refused`. */
export function staleShown({ refused, words }) {
  if (!refused.length) return [];
  const said = (el) => (el.textContent ?? "").replace(/\s+/g, " ").trim();
  const visible = (el) => {
    if (el.checkVisibility && !el.checkVisibility({ checkVisibilityCSS: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const describe = (el) => {
    let name = el.localName;
    if (el.id) name += `#${el.id}`;
    const classes = typeof el.className === "string" ? el.className.split(/\s+/).filter(Boolean).slice(0, 2) : [];
    if (classes.length) name += `.${classes.join(".")}`;
    const anchor = el.parentElement?.closest("[id]");
    if (!el.id && anchor && anchor !== document.body) name += ` in #${anchor.id}`;
    return name;
  };
  const paths = refused.join(", ");
  const alerts = [...document.querySelectorAll('[role="alert"]')].filter((a) => visible(a) && said(a).includes(words));
  if (!alerts.length) {
    return [{
      check: "stale-unsaid", rule: 14, element: "the screen",
      measurement: `the agent refused ${paths} as changed, and no alert on the screen says "${words}"`,
    }];
  }
  const failures = [];
  for (const alert of alerts) {
    const card = alert.closest("li, article, form, section") ?? alert.parentElement;
    const retry = [...card.querySelectorAll("button")]
      .find((b) => visible(b) && (said(b) === "Retry" || said(b) === "Retrying…" || b.dataset.inboxFocus?.endsWith("-retry")));
    if (retry) {
      failures.push({
        check: "stale-retry", rule: 14, element: describe(retry),
        measurement: `its card says "${words}" and still offers Retry, which sends the approval refused as changed again`,
      });
    }
  }
  return failures;
}

/**
 * Rule 14's watch, before a screen opens: records each request but a GET that the agent
 * answers 409 with `"reason": "changed"`. Returns `failures()`, rule 14's findings once the
 * screen is open; with `expected`, a screen that refuses one on purpose, it fails too when none
 * was refused.
 */
export function watchStale(page, { expected = false } = {}) {
  const seen = [];
  const listen = (response) => {
    if (response.status() !== 409 || response.request().method() === "GET") return;
    const path = new URL(response.url()).pathname;
    seen.push(response.json().then((body) => (body?.reason === "changed" ? path : null), () => null));
  };
  page.on("response", listen);
  return {
    failures: async () => {
      page.off("response", listen);
      const refused = (await Promise.all(seen)).filter(Boolean);
      if (!refused.length) {
        return expected
          ? [{ check: "stale-unseen", rule: 14, element: "the screen", measurement: "the agent refused no approval as changed, so the rule wasn't checked" }]
          : [];
      }
      return page.evaluate(staleShown, { refused, words: CHANGED_WORDS });
    },
  };
}
