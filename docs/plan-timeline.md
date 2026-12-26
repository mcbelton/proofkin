# The plan view's Timeline

A running plan's graph (issue [#1399](https://github.com/mcbelton/proofkin/issues/1399)) has a
**Timeline** view beside **Graph** and **Table**. It shows when each step ran, how long it took,
and how much of that it spent waiting. It is in [ui/plan-timeline.js](../ui/plan-timeline.js).
The [plan graph](plans.md#the-plan-graph) ([ui/plan-graph.js](../ui/plan-graph.js)) draws it
from what the steps' tasks say ([plan-view-data.md](plan-view-data.md)). The node tests in
[tests/plan_timeline.test.cjs](../tests/plan_timeline.test.cjs), run by `tests/ui.rs`, cover it.

Only a running plan's graph offers it: **View graph** on a plan's card in **Tasks**, while the
plan runs and after it ended. The plan editor's graph, a playbook's and an evidence run's offer
**Graph** and **Table** only.

## What it shows

- **A row per step**, in plan order, grouped by the parts of the
  [layout](plan-layout.md): each pull request step with the steps that lead to it, then the
  steps after the last one. Each part has a heading with its number and title, and its progress
  ("2/3 done · 1 running"), as its header in the graph has. A plan of one part has no headings.
  The Timeline shows every step, including those in parts the graph has folded.
- **A bar for each step that started**, from when it was first sent to its peer (or a sign-off to
  its approver) to when it ended. A step that is still going has a bar that runs on to now. The
  bar has its status's color, the same as its card's stripe: green when done, red when failed or
  timed out, the accent while running, amber when paused, out of contact, waiting for you,
  cancelling or cancelled, teal when another run resumed it, and gray while waiting and when
  skipped (the [closed set](ux-guidelines.md#components)).
- **[Steps carried over on resume](#a-resumed-plan)** have muted bars at their original times.
  A dashed line marks where the current plan resumed.
- **Words under each bar**: its status, its peer, how long it took (or "so far" while it goes),
  why it failed, and its waits: "Done · w1 · 20 min · waited 5 min for a free slot", "Failed · w2 ·
  20 min · check lint failed", "Running · w3 · 20 min so far". The words go from the bar's start,
  or end at its end when the bar is on the right half, so they have room. A status never shows by
  color alone. The bar's tooltip says when it started and ended.
- **Waits apart from work.** Where the agent recorded that a step waited, for a free slot on its
  peer, for CI, for a person or for anything else its card lists, that stretch of its bar is
  striped. The rest, solid, is its work. The words say what it waited for and for how long:
  "waited 15 min for CI, waiting for a person for 25 min". A wait still open when its step ended
  ends with it.
- **A line for now** crosses every row while the plan runs, at the end of the steps that are still
  going. Over the rows, the Timeline shows the start of the axis and, at its end, "Now". Once
  the plan ends the solid line for now disappears and the axis ends at the plan's end time.
- **What a step that hasn't started waits for**, in place of a bar, in its card's words: the steps
  before it ("Waiting for impl and docs to finish"), its owner's pause of it or of the plan, the
  plan's `wait:` lines with whether each issue is open (and one that waits for you), or only to
  start. A skipped or cancelled step that never started says so. A step that was sent but only
  waits, for a free slot for example, has its bar, all of it striped.
- **A key** under the rows says what the bars, their stripes and the line mean.

The Timeline is drawn again as the plan's steps change, and every 30 seconds while it shows a
plan that runs, so the line for now and the times keep up. The summary strip stays above it: a
segment there goes to its step's card in the graph.

## A resumed plan

When a plan reuses a step ([#4010](https://github.com/mcbelton/proofkin/issues/4010)), the new
task saves the original peer, start and end times, waits, attempts and `carried_from: { plan,
run, task }`. These stay with it even if the earlier tasks are cleared or the plan resumes
again. A step that runs again shows its new work instead.

The axis reaches back to the earliest carried start, so steps that ran side by side still
overlap. Their muted bars have striped waits and name the plan that did the work: "Done in
plan 3861 · belton-cpc3-peer2 · 1 h 12 min". **Graph** and **Table** name that plan too.
The resumed plan keeps its own start time, marked in every row by the dashed line labeled
"plan 3950 resumed here".

If no start was recorded, as with steps carried before this change, the row has no bar.
When the earlier plan is known, it says "Done in plan 3861, before this run". Follow that
link to see the earlier plan's Timeline in the same dialog. If its tasks have been cleared,
the dialog says so.

## Keys

**Graph**, **Timeline** and **Table** are one radio group: Tab stops on the chosen one, and the
arrow keys move round them. The Timeline scrolls in its own box, a region named Timeline that Tab
stops on, so the arrow keys scroll it too; in the **View graph** dialog the box fills the room the
dialog has left. The Timeline's rows are text, read in order: each step's name, then
its words. The bars and the line are drawn only, hidden from screen readers. In Windows high
contrast, bars are drawn in the text's color, waits hollow, and the line in the highlight color.

## How it is drawn

`planTimeline.of(steps, { parts, run, now })` works out what the Timeline shows, with no DOM.
`steps` are the plan's steps in plan order, each
`{ id, status, said, peer, carriedPlan, startedMs, endedMs, waits, failure }`: its status as its card shows it
and says it, the peer it runs or ran on, its task's `carried_from.plan` if carried,
its card's `started_ms` and its task's `finished_ms`,
its card's `waits` (`{ kind, since_ms, until_ms }`) and why it failed. `parts` are the layout's,
each `{ key, title, progress, steps }`, and `run` is the plan's `{ plan, startedMs, endedMs }`. It gives:

- `start`, `end` and `going`: the axis includes the plan, its steps and their waits. Carried
  waits are clipped to their bars. While the plan runs the axis ends at now and spans at least
  a minute unless there is a carried bar. Once the plan ends the axis ends with it. The times
  are null before anything started.
- `now`: where the line for now is, in percent along the rows, while the plan goes.
- `resume`: the position and label of the resume line, or null.
- `axis`, `label`, `parts`, `rows`, `timed` and `waited`.
- Each row is `{ id, status, carriedPlan, bar, waits, label, title, text }`. `bar` is `{ left, width }`, in
  percent. Its `waits` are `{ kind, open, ms, left, width, text }`, in percent of the bar.

`planTimeline.draw(box, timeline, onTimeline)` draws it in `box`. `onTimeline(plan)` opens the
earlier plan in the same dialog. Where each bar goes is set through the
CSSOM, as the page's Content-Security-Policy forbids style attributes.
