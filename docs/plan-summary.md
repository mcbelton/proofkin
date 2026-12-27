# The plan view's summary strip

Over a running plan's graph (issue [#1399](https://github.com/mcbelton/proofkin/issues/1399)),
a summary strip says at a glance how the plan stands, and takes you to any of its steps. It is
in [ui/plan-summary.js](../ui/plan-summary.js). The [plan graph](plans.md#the-plan-graph)
([ui/plan-graph.js](../ui/plan-graph.js)) draws it above its steps, from what their tasks say
([plan-view-data.md](plan-view-data.md)). The node tests in
[tests/plan_summary.test.cjs](../tests/plan_summary.test.cjs), run by `tests/ui.rs`, cover it.

Only a running plan's graph has one: **View graph** on a plan's card in **Tasks**. The plan
editor's graph, a playbook's and an evidence run's have none.

## What it shows

- **A segment per step**, in plan order. Each is a button in its step's status's color, the
  same as its card's stripe: green when done, red when failed or timed out, the accent while
  running, amber when paused, out of contact, waiting for you, cancelling or cancelled, teal
  when another run resumed it, gray when skipped (the
  [closed set](ux-guidelines.md#components)). A step that
  hasn't started is only outlined. Each also has its status's icon, as its card does, so a
  status never shows by color alone. Its name, which is also its tooltip, says the step and its
  status in words, as its card's status line does: "Step impl: Running on w2 for 14 min,
  attempt 2 of 3", or "Step review: Waiting for docs to finish". Segments are at least 24 px
  square, and stay on one row, which scrolls sideways when a long plan has more steps than fit.
- **Going to a step.** A click on a segment, or Enter, goes to its step: the graph shows (if
  the table or the [Timeline](plan-timeline.md) did), the step's part opens if it was folded, as
  its header would open it, and its card takes the focus, scrolled into view. The part stays
  open as the plan moves on.
- **The counts by status**, in words, worst first (as every roll-up is): "19 steps",
  "1 failed", "2 need you", "2 running", "11 waiting", "5 done". Each has a swatch like its segments'. The
  counts, the running steps, the `wait:` chips and the plan's time share one line under the
  segments where they fit ([#1539](https://github.com/mcbelton/proofkin/issues/1539)), so the
  strip leaves the graph its room.
- **When the plan started** ("Started 9:41 AM"), or, once it ended, **how long it took**
  ("Took 1 h 5 min", with both times as its tooltip). A plan from an agent that keeps no
  `plan_run` yet says when its first step's task started, as its card's title does.
- **The running steps, with where they run**: "Running: impl on w2, review on qa1". A step
  that is under way but only waits (for a free slot, CI or GitHub) counts as waiting, as its
  card says.
- **The plan's `wait:` lines as chips**, in its order, then the waits its owner added with
  **Run after it**. Each names what it waits for (`#1393`, `acme/app#12` or `plan 698`), then
  whether the issue is open, once GitHub said, and the plan that works on it with its progress:
  "#1393 · open · plan 701 (Plan view) works on it: 1/3 done". A wait on a plan gives that
  plan's own progress: "plan 698 · Layout: 5/19 done, 1 failed". A wait that holds the plan
  for you says "waits for you", one that was met "done", one for an overlap that ended before
  the other plan did "wait over", and one its owner started the plan
  without, or cleared as not a real overlap, "not waited for". Each chip is tinted by how it
  stands, and its tooltip is the agent's own sentence, which names the files that make the
  plan wait while it waits ("... to finish and merge its pull requests: both change
  ui/app/70-live.js").

## Keys

The segments are one toolbar, so Tab stops on one of them only: the first, or the last you
moved to. **Left** and **Right** move along them, **Home** and **End** go to the first and
last, and Enter or Space goes to the segment's step. Drawn again as the plan moves on, the
strip changes in place: each segment keeps its button and the focus.

## How it is drawn

`planSummary.of(steps, run)` works out what the strip shows, with no DOM. `steps` are the
plan's steps in plan order, each `{ id, status, said, where }`: its status as its card shows
it, that status in words as its card says it, and the peer it runs on. `run` is the plan's
`{ startedMs, endedMs, waits }`, from its steps' `plan_run`. It gives `segments`, `total`,
`counts`, `running`, `waits` (each chip's `wait`, `state`, `open`, `by`, `ended`, `text` and
`title`) and `time`.

`planSummary.draw(box, summary, { goTo, icon })` draws it in `box`, or changes the strip there
in place. `goTo(id)` goes to step `id`, and `icon(status)` gives a status's icon. The plan
graph gives its own, the ones its cards draw.
