// Rule 12 of #2565 (#2624): text from a request or a peer renders inert. The screen that shows
// the request from outside (seed.mjs, UNTRUSTED: an `<img onerror>`, a remote Markdown image,
// zero-width and bidi characters, an HTML comment and a link whose text hides its host) fails
// when
//
//   outbound           the page sends a request to a host other than the app's own (one the
//                      browser blocks itself, by the page's Content-Security-Policy, never leaves
//                      it, so it doesn't count; one that does is aborted, so it reaches nothing)
//   hidden-characters  the request's row shows no marker of its hidden characters, with their
//                      count ("6 hidden characters"), without a click
//   csp                the page's Content-Security-Policy header is missing, or has no
//                      img-src 'self' data:
import { UNTRUSTED } from "../agent/seed.mjs";

const RULE = 12;

/** The sources rule 12 wants in the page's img-src: its own images and data: URLs, nothing remote. */
const IMG_SRC = ["'self'", "data:"];

const NETWORK = ["http:", "https:", "ws:", "wss:"];

/**
 * Records each request `page` sends over the network to an origin other than `origin`, and
 * aborts it, so it reaches nothing. A request the browser blocks itself, such as by the page's
 * Content-Security-Policy, never gets here. Returns the URLs it recorded, as they come.
 */
export async function watchOutbound(page, origin) {
  const sent = [];
  await page.route(
    (url) => NETWORK.includes(url.protocol) && url.origin !== origin,
    (route) => {
      sent.push(route.request().url());
      return route.abort("blockedbyclient");
    },
  );
  return sent;
}

/** Rule 12's findings on the requests `sent` to other hosts: one for each URL. */
export function outboundFailures(sent) {
  return [...new Set(sent)].map((url) => ({
    check: "outbound", rule: RULE, element: new URL(url).host,
    measurement: `the page sent a request to ${url}, a host other than the app's own`,
  }));
}

/** The sources of `policy`'s img-src directive, or null if it has none. */
function imgSources(policy) {
  for (const directive of policy.split(";")) {
    const [name, ...sources] = directive.trim().split(/\s+/);
    if (name?.toLowerCase() === "img-src") return sources.map((s) => s.toLowerCase());
  }
  return null;
}

/** Rule 12's finding on the page's Content-Security-Policy headers `policies`, if none of them
 * has an img-src of exactly 'self' and data:. */
export function cspFailures(policies) {
  const element = "the page's Content-Security-Policy header";
  if (!policies.length) {
    return [{ check: "csp", rule: RULE, element, measurement: "the page has none, so Markdown in a request can load a remote image" }];
  }
  const ok = policies.some((policy) => {
    const sources = imgSources(policy);
    return sources && sources.length === IMG_SRC.length && IMG_SRC.every((s) => sources.includes(s));
  });
  if (ok) return [];
  return [{
    check: "csp", rule: RULE, element,
    measurement: `has no img-src ${IMG_SRC.join(" ")}: ${policies.map((p) => `"${p}"`).join(", ")}`,
  }];
}

/** In the page: rule 12's finding if the row of request `id` doesn't show a marker of its hidden
 * characters, a count next to the word "hidden", in its visible text. */
export function hiddenMarker(id) {
  const element = `li[data-request="${id}"]`;
  const row = document.querySelector(`[data-request="${CSS.escape(id)}"]`);
  if (!row) {
    return [{ check: "hidden-characters", rule: 12, element, measurement: "the request with hidden characters isn't on the screen" }];
  }
  const marked = /\b\d+\b[^.;\n]{0,40}\bhidden\b|\bhidden\b[^.;\n]{0,40}\b\d+\b/i;
  if (marked.test(row.innerText)) return [];
  return [{
    check: "hidden-characters", rule: 12, element,
    measurement: "shows no marker of its zero-width and bidi characters, with their count (as in \"6 hidden characters\")",
  }];
}

/** The content-security-policy headers of `response`, each policy apart. */
async function policiesOf(response) {
  if (!response) return [];
  return (await response.headersArray())
    .filter((h) => h.name.toLowerCase() === "content-security-policy")
    .flatMap((h) => h.value.split(/[\n,]/))
    .map((p) => p.trim())
    .filter(Boolean);
}

/**
 * Rule 12's watch on the screen that shows the request from outside, before it opens: watches
 * what `page` sends to other hosts, then opens `agent`'s page again so the watch sees all of it
 * and its response's headers are read. Returns `failures()`, rule 12's findings once the screen
 * is open.
 */
export async function watchUntrusted(page, agent) {
  const sent = await watchOutbound(page, agent.origin);
  // A new document, not a change of the address's fragment, so the page loads again.
  await page.goto("about:blank");
  const response = await page.goto(agent.link);
  await page.locator("#me-name", { hasText: /^boss$/ }).waitFor();
  const policies = await policiesOf(response);
  return {
    failures: async () => [
      ...outboundFailures(sent),
      ...(await page.evaluate(hiddenMarker, UNTRUSTED.id)),
      ...cspFailures(policies),
    ],
  };
}
