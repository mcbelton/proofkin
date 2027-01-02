// The verdict on a Tasks progress event's draw (tests/task-draw-budget.cjs, #5269), from given
// times and counts: nothing here is timed, so the machine's speed can't change what it says.
//
//   node --test tests/task-draw-budget.test.cjs
"use strict";
const assert = require("node:assert/strict");
const { test } = require("node:test");
const { MAX_RATIO, SUITE_MS, drawBudget } = require("./task-draw-budget.cjs");

// 15 draws with a median of 3.4 ms, out of order and with slow ones, on a runner whose fixed
// work has a median of 2.8 ms.
const DRAWS = [5.9, 3.1, 3.4, 3.2, 3.6, 2.9, 3.3, 4.1, 3, 3.5, 2.8, 3.7, 3.2, 9.5, 3.8];
const RUNNER = [7, 2.7, 2.8, 2.6, 2.9, 2.8, 2.7, 3.1, 2.8, 2.6, 2.9, 2.7, 3, 2.8, 2.9];
const times = (list, by) => list.map((t) => t * by);
const each = (n) => DRAWS.map(() => n);
const verdict = (over = {}) => drawBudget({
  draws: DRAWS, runner: RUNNER, made: each(1), drawn: each(1), strict: true, ...over,
});

test("the same page passes on a runner and on one half as fast, above 5 ms", () => {
  const normal = verdict();
  assert.deepEqual([normal.ok, normal.draw, normal.work], [true, 3.4, 2.8], normal.report);
  const slow = verdict({ draws: times(DRAWS, 2), runner: times(RUNNER, 2) });
  assert.ok(slow.ok, slow.report);
  assert.ok(slow.draw > 5, "over the fixed limit there was");
  assert.equal(slow.limit, 2 * normal.limit);
});

test("a page that makes or draws twice the cards fails at both speeds, its times within the limit", () => {
  for (const speed of [1, 2]) {
    const at = { draws: times(DRAWS, speed), runner: times(RUNNER, speed) };
    for (const counts of [{ made: each(2), drawn: each(2) }, { made: each(2) }, { drawn: each(2) }]) {
      const { ok, draw, limit, problems } = verdict({ ...at, ...counts });
      assert.ok(!ok && draw <= limit);
      assert.equal(problems.length, Object.keys(counts).length);
      assert.match(problems[0], /exactly 1 card, not 2, 2/);
    }
  }
  const once = each(1);
  once[14] = 2;
  assert.ok(!verdict({ made: once }).ok, "one event of 15 is enough");
  assert.ok(!verdict({ drawn: each(1).slice(1) }).ok, "every event is counted");
});

test("a page that draws twice as slowly fails at both speeds, and says both times and all 15", () => {
  for (const [speed, draw, work, limit] of [[1, "6.80", "2.80", "5.60"], [2, "13.60", "5.60", "11.20"]]) {
    const draws = times(DRAWS, 2 * speed);
    const { ok, problems, report } = verdict({ draws, runner: times(RUNNER, speed) });
    assert.ok(!ok);
    assert.deepEqual(problems, [`a progress event drawn in at most ${limit} ms, not ${draw} ms`]);
    assert.ok(report.includes(`drawn in ${draw} ms, the runner's fixed work in ${work} ms (budget ${limit} ms, 2 times the runner's;`), report);
    const listed = draws.sort((a, b) => a - b).map((t) => t.toFixed(2)).join(", ");
    assert.ok(report.endsWith(`median of 15: ${listed})`), report);
  }
});

test("the limit itself passes, and just over it fails and says by how much", () => {
  const runner = each(2);
  assert.ok(verdict({ runner, draws: each(MAX_RATIO * 2) }).ok);
  const over = verdict({ runner, draws: each(MAX_RATIO * 2 + 0.001) });
  assert.ok(!over.ok);
  assert.deepEqual(over.problems, ["a progress event drawn in at most 4.00 ms, not 4.00 ms (0.001 ms over)"]);
});

test("without the strict flag only the suite's ceiling holds the time, and the counts still hold", () => {
  const suite = (over) => verdict({ strict: false, ...over });
  assert.ok(suite({ draws: each(SUITE_MS) }).ok);
  assert.ok(!suite({ draws: each(SUITE_MS + 0.001), runner: each(1000) }).ok);
  assert.ok(!suite({ made: each(2) }).ok);
});

test("a run without times is an error, not a pass", () => {
  for (const runner of [[], [NaN], [0]]) assert.throws(() => verdict({ runner }), /no such times/);
});
