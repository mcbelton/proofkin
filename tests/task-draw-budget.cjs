// The budget of a Tasks progress event's draw (#5269), from given measurements alone: it times
// nothing and reads no page. tests/task-rows.test.cjs measures, and docs/web-ui.md says how the
// limit is found.
"use strict";

/** The strict limit: the draws' median is at most this many times the median of the runner's
 * fixed work, timed in the same process just before. In 15 runs on an idle, a busy and a
 * two-core machine it was 0.86 to 1.45 times that (docs/web-ui.md). */
const MAX_RATIO = 2;
/** The suite's ceiling, whatever the runner: #3184's long-task limit. */
const SUITE_MS = 50;

function median(times) {
  if (!times.length || !times.every((t) => Number.isFinite(t) && t > 0)) throw new Error(`no such times: ${times.join(", ")}`);
  return [...times].sort((a, b) => a - b)[Math.floor(times.length / 2)];
}

/** The verdict on `draws`, the ms each progress event's draw took: `runner` has the ms of each
 * round of the fixed work, and `made` and `drawn` the cards each event made and put in the list,
 * which must be one each. `report` says all of it, whether it passes or not. */
function drawBudget({ draws, runner, made, drawn, strict }) {
  const draw = median(draws);
  const work = median(runner);
  const limit = strict ? MAX_RATIO * work : SUITE_MS;
  const problems = [];
  for (const [what, counts] of [["made", made], ["drew", drawn]]) {
    if (counts.length !== draws.length || counts.some((n) => n !== 1)) {
      problems.push(`each of ${draws.length} progress events ${what} exactly 1 card, not ${counts.join(", ")}`);
    }
  }
  if (draw > limit) {
    const [most, took] = [limit.toFixed(2), draw.toFixed(2)];
    // Two times that round to the same text don't say why it failed: how far over it is does.
    const over = most === took ? ` (${(draw - limit).toPrecision(1)} ms over)` : "";
    problems.push(`a progress event drawn in at most ${most} ms, not ${took} ms${over}`);
  }
  const report = `a progress event drawn in ${draw.toFixed(2)} ms, the runner's fixed work in ${work.toFixed(2)} ms `
    + `(budget ${limit.toFixed(2)} ms, ${strict ? `${MAX_RATIO} times the runner's` : "the suite's ceiling"}; `
    + `median of ${draws.length}: ${[...draws].sort((a, b) => a - b).map((t) => t.toFixed(2)).join(", ")})`;
  return { ok: !problems.length, draw, work, limit, problems, report };
}

module.exports = { MAX_RATIO, SUITE_MS, drawBudget };
