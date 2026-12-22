// The Inbox's rows on a real agent (#3184), run by tests/ui.rs against the performance fixture
// (e2e/perf/fixture.mjs) at ten times today's volume:
//
//   node tests/inbox-rows.test.cjs BASE TOKEN
//
// The whole page as a browser loads it (tests/whole-page.cjs), each request answered by the
// agent at BASE, signed in with TOKEN. The Inbox draws a page of its 1,000 and more requests,
// not all of them. One request ignored on the agent, then read again as a live update reads
// it, draws only its own row again: every other row keeps its element. Show more reads and
// draws the next page, and the rows drawn before keep theirs. The page's clock stands still
// while rows are compared, so no row's time words change between two draws, whatever the time
// of day.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { $, EventSource, context, idle, load, navigate, pageErrors, serveFrom, toasts, useVirtualClock } =
  require("./whole-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: node tests/inbox-rows.test.cjs BASE TOKEN");
serveFrom(base, token);
const clock = useVirtualClock(Date.now());
const page = (code) => vm.runInContext(code, context);
let finished = false;
process.on("exit", (code) => {
  if (code === 0 && !finished) {
    console.error("the test ended before its checks ran");
    process.exitCode = 1;
  }
});

/** The rows drawn in the Inbox's list and its folds, by request. */
const rows = () => new Map($("#inbox-list").querySelectorAll("li[data-request]").map((li) => [li.dataset.request, li]));
/** Request `id` as the page holds it. */
const held = (id) => JSON.stringify(page("inboxState.info").requests.find((r) => r.id === id) ?? null);
function noErrors(when) {
  assert.deepEqual(toasts().filter((t) => t.includes("error")), [], `${when}: the page shows no error`);
  assert.deepEqual(pageErrors.map(String), [], when);
}

/** The rows of `before` still drawn in `after` whose request didn't change, besides `except`:
 * those that kept their element and those drawn again. */
function compare(before, heldBefore, after, except) {
  const kept = [];
  const redrawn = [];
  for (const [id, node] of before) {
    if (except.has(id) || !after.has(id) || held(id) !== heldBefore.get(id)) continue;
    (after.get(id) === node ? kept : redrawn).push(id);
  }
  return { kept, redrawn };
}

(async () => {
  await load();
  const seq = await page("stateRead");
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq }, "opened");
  await idle();
  await clock.advance(350);
  navigate("#inbox");
  await idle();
  await clock.advance(350);
  await idle();
  noErrors("the Inbox opened");
  // From here on the clock stands still.
  const pageSize = page("INBOX_PAGE");
  const info = page("inboxState.info");
  assert.ok(info.total >= 1000, `the agent counts the fixture's requests: ${info.total}`);
  const first = rows();
  assert.ok(first.size > 0 && first.size <= pageSize,
    `a page of rows drawn, not all ${info.total}: ${first.size}`);

  // Ignored on the agent, read again as the collection's event reads it.
  const selected = () => page("inboxState.selected");
  const target = [...first.keys()].find((id) => id !== selected() && JSON.parse(held(id)).state === "waiting");
  assert.ok(target, "a waiting request is drawn");
  const heldBefore = new Map([...first.keys()].map((id) => [id, held(id)]));
  await page(`api("/api/inbox/requests/${target}/ignore", { method: "POST" })`);
  await page("loadInbox({ live: true })");
  await idle();
  noErrors("the live update");
  assert.equal(JSON.parse(held(target)).state, "ignored", "the page read the change");
  const changed = rows();
  assert.notEqual(changed.get(target), first.get(target), "the changed request's row is drawn again");
  const live = compare(first, heldBefore, changed, new Set([target, selected()]));
  assert.deepEqual(live.redrawn, [], "only the changed request's row is drawn again");
  assert.ok(live.kept.length >= first.size - 2, `the other rows keep their elements: ${live.kept.length} of ${first.size}`);

  // Show more draws the next page; the rows drawn before keep theirs. Every group the list holds
  // is open, as the owner opened it: one open by itself, as it holds at most three, would fold
  // as the next page adds to it, and a folded group draws none of its rows (#3184).
  assert.ok(!$("#inbox-more").hidden, "Show more offers the next page");
  page("for (const g of inboxGroups(inboxState.info.requests)) inboxState.groupsOpen.set(g.key, true); renderInbox()");
  await idle();
  noErrors("the groups opened");
  const opened = rows();
  assert.ok(opened.size >= changed.size, `the groups opened draw their rows: ${changed.size} then ${opened.size}`);
  const heldShown = new Map([...opened.keys()].map((id) => [id, held(id)]));
  $("#inbox-more-show").click();
  await idle();
  noErrors("Show more");
  const grown = rows();
  const read = page("inboxState.info.requests.length");
  assert.ok(grown.size > opened.size && grown.size <= read && read < info.total,
    `Show more draws a page more of what it read, not all: ${opened.size} then ${grown.size} of ${read} read, ${info.total} in all`);
  const paged = compare(opened, heldShown, grown, new Set([selected()]));
  assert.deepEqual(paged.redrawn, [], "Show more draws no row already drawn again");
  assert.ok(paged.kept.length >= opened.size - 2, `the rows drawn keep their elements: ${paged.kept.length} of ${opened.size}`);

  console.log(`ok: ${first.size} of ${info.total} requests drawn; a live change drew 1 row again, kept ${live.kept.length}; Show more drew ${grown.size}, kept ${paged.kept.length}`);
  finished = true;
  process.exit(0);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
