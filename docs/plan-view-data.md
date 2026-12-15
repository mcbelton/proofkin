# The plan view's data

The plan view (issue [#1399](https://github.com/mcbelton/proofkin/issues/1399)) draws a plan's
step cards, a summary strip, a Timeline and a table. Its layout is in
[plan-layout.md](plan-layout.md), its summary strip in [plan-summary.md](plan-summary.md),
its Timeline in [plan-timeline.md](plan-timeline.md), and its table in
[plan-table.md](plan-table.md).
This page says what the web UI gets of a plan and its run to
fill them in, and where each part is. The plan graph's step cards (`ui/plan-graph.js`, see
[The plan graph](../README.md#the-plan-graph)) show each step's part of it.

## Where the page gets a plan and its run

A running plan's steps are tasks. `GET /api/state` lists them in `tasks`, and each change comes
as a live message, `{ "type": "task", "task": … }`. A step's task has `plan` (the plan's ID) and
`step` (the step's name). What belongs to the plan as a whole is on each of its steps, as
`paused` already is. A saved run's `GET /api/runs/ID` gives its steps as `graph`, as before.

Times are milliseconds since 1970 by the agent's clock. Fields that would be empty are left out.

## Cancelling a plan

**Cancel plan** shows the steps running now and their peers, the waiting steps that won't run
with their pull requests, and the known open pull requests.
Cancel or Escape closes the dialog without stopping anything. Confirming stops the plan,
not the pull requests; completed steps keep their results.

The optional **Why?** has the same 300-character limit as **Move to…**. The plan card,
cancelled steps, saved run report and GitHub plan record show the reason. A reference such
as `replaced by plan 1942` links to that plan on the card. The terminal's `/cancel <n> [why]`
and a lead's `cancel_task` (`task_id`, optional `why`) can record the same reason.
`DELETE /api/tasks/{id}` accepts an optional JSON body, for example
`{"why":"replaced by plan 1942"}`. An overlong reason returns HTTP 400 without stopping
the plan. An empty request still cancels it without a reason.

When a ready pull request's merge is held, its progress says who held it and that the boss
merges it once the hold is released and CI is green, not that it merges on green. Its card says
since when, and its plan view card for how long. Releasing a hold does not skip reviews,
sign-offs or checks.

## Each step

| What the view shows | Where it is |
| --- | --- |
| Its kind | `card.kind`: `model`, `squad`, `approval` (a sign-off), `pr` (a pull request step), `team`, `availability` or `workiq`. |
| Who runs it | `card.who`, as the plan names them: `@alice:app`, `#qa:app`, `@carol` for a sign-off, the lead of a team step. A step moved before it started names where it goes now. |
| The peer it runs or ran on | `card.peer`, once it was sent. `target` also says `peer:folder` from then on. |
| Why it went there | `card.placed`: what the boss said when it sent it to that peer ([#1943](https://github.com/mcbelton/proofkin/issues/1943)), such as why it moved there (`moved here: w1: its connection dropped before the step started there`, `moved here: w1 stayed away for 10 minutes, so it moved to #any: …`), the members it skipped and why (`on w2: w1 skipped: it is usually away 00:20–06:00 …`), or that it runs again with more time (`run again with timeout=4h: …`). It is kept once its peer's progress says other things, so its card shows the parts its progress or note don't say. Left out while it waits to be sent, and when the boss only said it sent it. |
| Its model and reasoning effort | `card.model` and `card.effort`, each `{ name, from, default }`. `from` is where it comes from, first to last: `step` (its own `model=` or `effort=`), `plan` (the plan's `model:` or `effort:`), `agent` (the model of its `agent=`), or `peer` (its peer's default for the step's provider; for the effort, else the model's own). `default` is true for all but `step`. A step that runs no model has neither. Without one, the peer's default isn't known yet, for example for a squad step before a member has it. The model that did the work, as its peer said, is `model`, such as `gpt-5.1 (high reasoning)`. |
| Its attempt and attempts | `card.attempt` (the one it is on, or ended on) and `card.attempts` (how many it may make), for a step that runs a model. A running step's `progress.attempt` and `progress.attempts` say the same as they change. |
| When it started and ended | `card.started_ms`: when it was first sent to its peer, or a sign-off to its approver. None until then. It ended at `finished_ms`. The task's own `started_ms` is when it last began running, or when its task was made. |
| What it is doing now | `progress.text`, with `progress.phase`, `progress.since_ms` (since when) and `progress.activity`. A sign-off waiting for an answer has `approval_wait`, and a pull request step's last round is `last_round`. Once its task runs, a step with a `timeout=` has `progress.timeout`, how much of its timeout it has used: `{ ran_secs, timeout_secs, text, merging_counts }`, with `text` as its card says it (`ran 16 min of its 1 h`, adding `, not counting 25 min merging its base branch` once it merged, `, not counting 4 h 40 min with its merge held` once its pull request waited ready with its merge held, which counts as waited (#2607), and `; checks 14 min, counted apart` once its checks ran after its model), and `merging_counts` true once it has merged as long as its timeout, after which the time it merges counts. Only the time its task runs counts, and the time it merges past that, not the time its checks run while `progress.phase` is `checking` ([check time](check-time.md)); `progress.merging` is true while its member says it merges its base branch in ([merge time](merge-time.md)). |
| Why it failed | `card.failure`: one line, such as what stopped it (its secrets redacted), `check lint failed`, `pull request #12 closed without being merged`, or the first line of its error. The whole error is `output`. |
| What it waits for | The plan's `wait:` lines, in `plan_run.waits` (below), hold every step that hasn't started. The steps before it are `after`, with each one's `status`. What it waits for now is the last of `card.waits` with no `until_ms`, as `progress.waiting` and `progress.phase` (`queued`) say. A held or paused step or plan has `paused.step` or `paused.plan`, and a held merge has `paused.merge`. |
| What it waited for, with times | `card.waits`, oldest first, each `{ kind, since_ms, until_ms }`. `until_ms` is left out while it still waits. `kind` is `slot` (a free task slot on its peer), `folder` (a free folder), `ci` (its pull request's CI to finish or start), `github` (a review, or what GitHub reports), `merge`, `person`, `signoff`, `retry`, `peer` (its peer to finish its work), `peer_paused` (its peer to resume), `approval` (a sign-off's answer) or `other`. It keeps the last 50. |
| Its place in line | `card.line`, while it waits in the boss's line for room ([plan priority](../README.md#plan-priority)): `{ place, of, priority, raised }`. `place` is its place among the steps that wait for one of its members, 1 next. `of` is what it waits for: `#squad`, or its peer. `priority` is the priority it waits at, and `raised` is true when waiting past the limit moved it up. Left out otherwise. A step queued at a peer for a slot has its place in that peer's `queue` (`GET /api/state`, `peers`). |
| Its checks | The checks it asks for are `shape.checks`. Once it ended, `card.checks` has each one as its signed record says: `{ name, passed, millis }`. While it runs, `progress.activity.checks` says how each is going. |
| Its issue | `issue` (`{ number, url }`). The issue the plan's record is kept on is `plan_issue`. |
| Its pull request | `pull` (`{ number, url }`) once it is open, and for a done step the one it ended with, which the step's finished state and its run's record keep (#2468), so a step a resumed run reuses has it too (none for a run saved before). `card.pull`: `state` is `not_open`, `open`, `merged` or `closed` (without being merged). `ci` is how CI stands on its head as its agent last read it from GitHub (or the boss, when it follows the pull request itself): `not_started`, `pending`, `passing`, `failing`, or `other` from a newer agent. It is passing once its agent found the head ready to merge. It is left out until an agent says. |

## The plan

These are the same on each of its steps.

| What the view shows | Where it is |
| --- | --- |
| What it is about | `plan_run.title`: its `about:` line, else its first claim, else its first step's task, in a line, as the [Plans view](https://github.com/mcbelton/proofkin/issues/1499) names it. A team run this agent leads has none. |
| When it started and ended | `plan_run.started_ms` and `plan_run.ended_ms`. `ended_ms` is left out while it runs. |
| Its priority | `plan_run.priority`: `urgent`, `high` or `low`, as its owner last set it, else as its `priority:` line says ([plan priority](../README.md#plan-priority)). Left out for `normal`. |
| Its `wait:` lines | `plan_run.waits`: its `wait:` lines, then the waits added with **Run after it**. Each is `{ wait, state, text, open, by }`. `wait` is what it waits for (`#12`, `owner/repo#12` or `plan 7`). `state` is `waiting`, `blocked` (it waits for its owner), `met`, or `dropped` (its owner started the plan without waiting, or cleared that wait as not a real overlap). `text` is what the card says. `open` says, for an issue, whether GitHub said it's open. `by` is the plan running here that works on what it waits for, while the plan waits: the plan it names, or the run that resumed it, or for an issue a plan tracked on it or with a step that works on it. It is `{ plan, title, steps, done, failed }`. A run that resumes another waits for nothing, as that run did. |
| What it changes alongside other work | `paused.overlaps`, as before. |

## Where it is made

- [src/ui/plan_view.rs](../src/ui/plan_view.rs) makes `card` and `plan_run`. A step's card
  starts from the plan when its task is made. It then takes in each state the step goes
  through, in `apply_state`, and its peer's defaults once it is sent there. The wait lines are
  made as the plan's waits are looked at (`watch_waits`), and when what it waits for changes.
- A pull request step's agent says how CI stands in each progress it reports
  (`progress.ci`, from each poll of GitHub). Older agents don't say. The boss says it too
  when it follows a pull request itself, in a resumed run where no peer can take it over.
- Both are kept in `tasks.json`, so they are still there after the agent restarts. A wait that
  was going on when the agent stopped ends then.
