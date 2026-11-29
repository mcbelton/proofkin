// Proofkin web UI: the page's link. Each start of the agent makes a new access token, so a
// page still open after a restart takes the agent's new link in the banner at its top. A
// pure helper, tested in node (tests/link.test.cjs) as the page loads it.
"use strict";

/** The access token in `text`, the agent's link or its `#t=…` part (spaces around it
 * ignored), for the page at `here`: { token }, or { error } saying, under the field, why it
 * can't open here. */
function linkToken(text, here) {
  let link = null;
  try {
    link = new URL(text.trim(), here);
  } catch {
    // Not a link at all.
  }
  const web = link && (link.protocol === "http:" || link.protocol === "https:");
  const token = web ? new URLSearchParams(link.hash.slice(1)).get("t") : null;
  if (!token) return { error: "That isn't an agent's link: it ends with #t=…" };
  if (link.host !== new URL(here).host) {
    return { error: `That link is for another agent (${link.host}): open it in its own tab.` };
  }
  return { token };
}
