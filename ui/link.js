// Proofkin web UI: check and exchange a link for this tab's sign-in.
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

const UI_SESSION_KEY = "proofkin-ui-session";

/** A link works only on this start. Keep its exchange result, never the link. */
async function exchangeLink(link) {
  const res = await fetch("/api/session", {
    method: "POST",
    headers: { Authorization: `Bearer ${link}` },
    redirect: "error",
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(body.error || `${res.status} ${res.statusText}`);
    err.status = res.status;
    throw err;
  }
  if (typeof body.session !== "string" || !/^[0-9a-f]{64}$/.test(body.session)) {
    throw new Error("The agent did not return a sign-in.");
  }
  sessionStorage.setItem(UI_SESSION_KEY, body.session);
  return body.session;
}
