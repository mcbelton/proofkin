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
const { clock, nowMs, checkFirstView, expectReads, runWithAgent } = require("./perf-page.cjs");
if (process.argv.length === 2) return runWithAgent("one_changed_inbox_request_redraws_only_its_row_at_ten_times_todays_volume");
const { $, EventSource, context, document, idle, load, navigate, pageErrors, requests, serveFrom, toasts } =
  require("./whole-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: node tests/inbox-rows.test.cjs BASE TOKEN");
serveFrom(base, token);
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
  await idle();
  checkFirstView("10");
  const from = requests.length;
  navigate("#inbox");
  await idle();
  await clock.advance(350);
  await idle();
  noErrors("the Inbox opened");
  // From here on the clock stands still.
  const info = page("inboxState.info");
  expectReads(requests.slice(from), ["/api/inbox?limit=50", "/api/inbox/runs", "/api/inbox/follows", "/api/inbox/actions"]);
  assert.equal(info.total, 1000);
  assert.equal(info.requests.length, 50);
  const first = rows();
  assert.deepEqual([...first.keys()], [
    "17e092af", "42ad2a17", "310ace1d", "8c170168", "bd9febd4", "8345d36b", "8f752aea", "4c49e484", "b4cebdd7",
  ]);
  assert.equal($("#inbox-list").querySelectorAll("*").length, 176);
  assert.equal(document.getElementsByTagName("*").length, 2038);

  // Ignored on the agent, read again as the collection's event reads it.
  const selected = () => page("inboxState.selected");
  const target = [...first.keys()].find((id) => id !== selected() && JSON.parse(held(id)).state === "waiting");
  assert.ok(target, "a waiting request is drawn");
  const heldBefore = new Map([...first.keys()].map((id) => [id, held(id)]));
  await page(`api("/api/inbox/requests/${target}/ignore", { method: "POST" })`);
  const refresh = requests.length;
  await page("loadInbox({ live: true })");
  await idle();
  noErrors("the live update");
  expectReads(requests.slice(refresh), [`/api/inbox?limit=50&since=${nowMs}`, "/api/inbox/runs", "/api/inbox/follows"]);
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
