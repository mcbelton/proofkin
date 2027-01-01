# The plan view's data

The plan view (issue [#1399](https://github.com/mcbelton/proofkin/issues/1399)) draws a plan's
step cards, a summary strip, a Timeline and a table. Its layout is in
[plan-layout.md](plan-layout.md), its summary strip in [plan-summary.md](plan-summary.md),
its Timeline in [plan-timeline.md](plan-timeline.md), and its table in
[plan-table.md](plan-table.md).
This page says what the web UI gets of a plan and its run to
fill them in, and where each part is. The plan graph's step cards (`ui/plan-graph.js`, see
[The plan graph](plans.md#the-plan-graph)) show each step's part of it.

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
| Its status | `state`, in the closed set of statuses (#2620): `waiting`, `running`, `paused` (it resumes: its owner paused it or its plan, or it waits for its peer to resume), `needs_you` (an approval its owner gives, a person's look at its pull request, a merge left to them, held, or theirs to make, or a sign-off the boss waits for), `cancelling` (its plan's cancel was asked for and it hasn't stopped yet), `lost_contact` (its connection dropped, or it ended because its peer went away: never `failed`), `done`, `failed`, `timed_out` (its `timeout=` stopped it), `skipped` (it won't run) or `cancelled`. The older `status` (`waiting`, `running`, `done`, `failed`, `skipped`, `cancelled`) stays as it was. A run's graph steps have `state` too, and a run summary has its steps rolled up as `state`: `{ worst, text }`, with `text` worst first in words, such as `1 failed · 2 need you · 5 done`. |
| Why it went there | `card.placed`: what the boss said when it sent it to that peer ([#1943](https://github.com/mcbelton/proofkin/issues/1943)), such as why it moved there (`moved here: w1: its connection dropped before the step started there`, `moved here: w1 stayed away for 10 minutes, so it moved to #any: …`), the members it skipped and why (`on w2: w1 skipped: it is usually away 00:20–06:00 …`), or that it runs again with more time (`run again with timeout=4h: …`). A fan-in that timed out starts with its model's change (`join ran out of time on light; trying again on big`, or why it stays on `light`, #3830). It is kept once its peer's progress says other things, so its card shows the parts its progress or note don't say. Left out while it waits to be sent, and when the boss only said it sent it. |
| The kept work it goes on from | `card.kept_work` ([#4837](https://github.com/mcbelton/proofkin/issues/4837)), in a run that resumes another, for a step whose timeout cut work short there: `{ edits, member, how, reason }`. `edits` is how many edits were kept, 0 when only its changed files are known, and `member` the peer that kept them. `how` is `member` (it goes on there), `patch` (on another peer, given the work as a patch) or `over` (it starts over, and `reason` says why; null otherwise). With `over`, `unless_back: true` says that it starts over only if `member`, which is away, isn't back as the step starts; left out otherwise. It stays once the step ended. Left out for a step without kept work, for one that was skipped and once it is tried again now. |
| Files a fan-in's merge left conflicted | `card.conflicts` (#3830), for a step with `apply=a,b` once its member merged their work: how many files it left with conflicts for its model, 0 for none. Left out for other steps, and from an older member. A running step's `progress.conflicts` says the same. |
| Its model and reasoning effort | `card.model` and `card.effort`, each `{ name, from, default }`. `from` is where it comes from, first to last: `step` (its own `model=` or `effort=`), `plan` (the plan's `model:` or `effort:`), `agent` (the model of its `agent=`), or `peer` (its peer's default for the step's provider; for the effort, else the model's own). `default` is true for all but `step`. A step that runs no model has neither. Without one, the peer's default isn't known yet, for example for a squad step before a member has it. The model that did the work, as its peer said, is `model`, such as `gpt-5.1 (high reasoning)`. |
| Its attempt and attempts | `card.attempt` (the one it is on, or ended on) and `card.attempts` (how many it may make), for a step that runs a model. A running step's `progress.attempt` and `progress.attempts` say the same as they change. |
| When it started and ended | `card.started_ms`: when it was first sent to its peer, or a sign-off to its approver. None until then. `card.ran` is true once work on it began: its peer reported some, not only its place in line, or its approver was asked. It stays true while the step queues again, as a pull request step does between rounds, and once it is cancelled; it is left out for a step only sent. It ended at `finished_ms`. The task's own `started_ms` is when it last began running, or when its task was made. |
| Where a reused step ran | `carried_from: { plan, run, task }` names the original task, even after several resumes. The new task keeps that task's peer, times, waits and attempts. If the original task was already cleared, `task` is null and no start time is available on the card. `resumes` still names the immediately preceding run, and `plan_run.started_ms` is the new plan's own start. Steps that run again have no `carried_from`. |
| What it is doing now | `progress.text`, with `progress.phase`, `progress.since_ms` (since when) and `progress.activity`. A sign-off waiting for an answer has `approval_wait`, and a pull request step's last round is `last_round`, with `rerun` the failed jobs GitHub re-runs since it instead of a CI fix, and why. Once its task runs, a step with a `timeout=` has `progress.timeout`, how much of its timeout it has used: `{ ran_secs, timeout_secs, text, merging_counts }`, with `text` as its card says it (`ran 16 min of its 1 h`, adding `, not counting 25 min merging its base branch` once it merged, `, not counting 4 h 40 min with its merge held` once its pull request waited ready with its merge held, which counts as waited (#2607), and `; checks 14 min, counted apart` once its checks ran after its model), and `merging_counts` true once it has merged as long as its timeout, after which the time it merges counts. Only the time its task runs counts, and the time it merges past that, not the time its checks run while `progress.phase` is `checking` ([check time](check-time.md)); `progress.merging` is true while its member says it merges its base branch in ([merge time](merge-time.md)). |
| What the model did | Its activity log: the latest 3 events under the card, and **Activity…** for the whole log ([below](#a-steps-activity-log)). |
| Why it failed | `card.failure`: one line, such as what stopped it (its secrets redacted), `check lint failed`, `pull request #12 closed without being merged`, or the first line of its error. The whole error is `output`. |
| What it waits for | The plan's `wait:` lines, in `plan_run.waits` (below), hold every step that hasn't started. The steps before it are `after`, with each one's `status`. What it waits for now is the last of `card.waits` with no `until_ms`, as `progress.waiting` and `progress.phase` (`queued`) say. A held or paused step or plan has `paused.step` or `paused.plan`, and a held merge has `paused.merge`. |
| What it waited for, with times | `card.waits`, oldest first, each `{ kind, since_ms, until_ms }`. `until_ms` is left out while it still waits. `kind` is `slot` (a free task slot on its peer), `folder` (a free folder), `ci` (its pull request's CI to finish or start), `github` (a review, or what GitHub reports), `merge`, `person`, `signoff`, `retry`, `peer` (its peer to finish its work), `peer_paused` (its peer to resume), `holder` (the member that holds its pull request's branch to come back, #4013), `upgrade` (its peer to upgrade, #4163), `approval` (a sign-off's answer) or `other`. It keeps the last 50. |
| Its place in line | `card.line`, while it waits in the boss's line for room ([plan priority](plans.md#plan-priority)): `{ place, of, priority, raised }`. `place` is its place among the steps that wait for one of its members, 1 next. `of` is what it waits for: `#squad`, or its peer. `priority` is the priority it waits at, and `raised` is true when waiting past the limit moved it up. Left out otherwise. A step queued at a peer for a slot has its place in that peer's `queue` (`GET /api/state`, `peers`). |
| Its checks | The checks it asks for are `shape.checks`. Once it ended, `card.checks` has each one that ran as its signed record says: `{ name, passed, millis }` with the optional `toolchain` (`rustc`, `clippy`). For `changed`, `warning` names files whose tests didn't run because no Cargo target was known to hold them. `card.left_to_ci` names checks left to CI; when `changed` is one of them, `card.left_to_ci_warning` is its warning of such files. A timeout left to CI also has `timed_out_to_ci: true`, a warning rather than a failure. A pull request step's `note` keeps the [first push warning](pull-request-steps.md#the-first-push-follows-the-rounds-rules) while it waits and after it ends; `progress.opening_warning` has it while the step is under way, and the graph's card shows it then. `card.not_affected` has each check its worker didn't run because its change touches none of the check's files: `{ name, why }` ([checks a change doesn't affect](evidence-driven-development.md#checks-not-affected), #2884). Its card shows those on a line of their own, in italics, as `clippy: not affected (Markdown only)`, never as passed; a forced check ran, so it shows as passed or failed. While it runs, `progress.activity.checks` says how each is going. |
| Its activity log | `card.activity` (#2783), once its member logged something: `latest`, its newest 3 events, newest last, and `rounds`, its whole log by round and attempt, oldest first, each `{ round, attempt, peer, started_ms, summary, left_out, lines }`. `round` names a pull request step's round ("review round 1 of 3"); `summary` is one line such as `3 edits, 1 command (1 failed), 2 checks (1 failed), pushed; 12 earlier lines left out`, and if the sandbox blocked a failed command it counts them by reason, a blocked path first: `3 commands (2 failed: 1 missing permission, 1 ordinary failure)` (#4915); `left_out` counts the older lines it dropped, as each keeps its newest 200. Each line is `{ at_ms, kind, ok, text }`: `kind` is `edit` (a file and its `+n/−m`), `command` (a command or test and how it ended), `check`, `tool` (one missing or failed), `commit` or `push`, and `ok` how one that can fail ended. A failed command's line also has [why it failed](#why-a-command-failed): `command`, and `exit_code` with `output`, or `error`. No diffs nor other output, and redacted. `rounds_left_out` counts older attempts left out past 30. The boss keeps it in `runs/<run>/activity.json`, apart from the run's record, so it stays once the step ended, after a restart and in a run that resumes it. Tasks shows `latest` on the step's card, and `rounds` in its **Activity…** dialog, newest first, each attempt's newest 20 lines open. |
| Its issue | `issue` (`{ number, url }`). The issue the plan's record is kept on is `plan_issue`. |
| Its pull request | `pull` (`{ number, url }`) once it is open, and for a done step the one it ended with, which the step's finished state and its run's record keep (#2468), so a step a resumed run reuses has it too (none for a run saved before). `card.pull`: `state` is `not_open`, `open`, `merged` or `closed` (without being merged). `ci` is how CI stands on its head as its agent last read it from GitHub (or the boss, when it follows the pull request itself): `not_started`, `pending`, `passing`, `failing`, or `other` from a newer agent. It is passing once its agent found the head ready to merge. It is left out until an agent says. |

## A step's activity log

([#2783](https://github.com/mcbelton/proofkin/issues/2783).) A step's card keeps a concise
log of what its model did, so the owner can see it after the card has moved on to its checks.
The live summary line, such as `4 files changed (6 edits) · active 12 s ago`, is replaced when
the checks start; the log is not.

**What it records.** One short line per key event of each attempt, each with its time:

- a file edited, with its path and the lines it added and removed (`+n/−m`), once its edit
  succeeded (an edit that failed is logged as its tool failing);
- a command or test run, and how it ended (its exit code when it failed); one run in the
  background, once a read of its shell says how it ended;
- a check run, and its result: the model's own through the checks tool, and the step's;
- a tool that was missing (the checks tool, and why) or failed;
- a commit made, and a commit pushed.

Edits, commands and tool failures come from Copilot's events; checks, a missing checks tool,
commits and pushes are logged for every provider.

<a id="why-a-command-failed"></a>
**Why a command failed**
([#4447](https://github.com/mcbelton/proofkin/issues/4447)). A failed command's line also has
these fields, each only when there is something to say:

| Field | What it holds |
| --- | --- |
| `command` | The whole command, at most its first 4 KB. |
| `exit_code` | What the command exited with, when it ran. |
| `output` | With `exit_code`: the last 30 lines of its output, at most their last 4 KB. For a command in the background, that is the output of every read of its shell, not only the last. Copilot saves an output too long for its model in a file of the session's own ([long outputs](security-model.md#the-shell-sandbox-full)): its end is read from there, and left out when it can't be read, or when the session has no such file and the output was cut. As a command can print Copilot's note about that file itself, it is also left out when the file is a link or doesn't start as the note shows. |
| `error` | When the shell call itself failed or was refused: the tool's error, at most its first 4 KB. |
| `blocked` | What the sandbox blocked: `network`, `socket`, `path`, or `other` from a newer peer. Only where the Copilot runtime guessed a block and the command's own output names one; `text` then says it in words ([#4915](troubleshooting.md#a-command-that-is-told-as-blocked-by-the-sandbox)). |

One attempt keeps at most 32 KB of them in all, for its newest failed commands: an older failed
line then has only its text and `blocked`. A line from an older peer has none of them, but for
`blocked`, which the boss adds when the output it got still has the runtime's text. The task's
own read (`GET /api/tasks/{id}`) has them; its summary in `GET /api/state` has only `blocked`.

**What it leaves out.** No diffs and no full command or check output: only the one line, and
why a command failed. Secrets are redacted from all of it before it is cut, shown or saved
([trust](trust.md)).

**The cap.** Each attempt keeps its newest 200 lines. Older lines go first, and the attempt
counts them, so its summary says how many it left out (`12 earlier lines left out`). The boss
keeps a step's newest 30 attempts, counting the older ones too, so a long step can't grow the
run's record without limit.

**How long it is kept.** The log belongs to its step, by round and attempt. The member sends
its attempt's log with each progress, and the boss keeps it in `runs/<run>/activity.json`,
beside the run's record. It stays after the round moves on to its checks, after the step ends,
and across a restart of the boss's agent, and a run that resumes it starts from its logs, so a
resumed or continued run shows them too, on the cards of the steps it reuses as well. What the
model logged after its attempt's last progress is sent before its task ends, even when it is
stopped.

**On the card.**

- The latest 3 events show under the step, newest last, and change live, while it runs, while
  its checks run and after it ends.
- A Rust check shows its reported `toolchain` next to the result, for example
  `check clippy passed · rustc 1.100.1, clippy 0.1.100`. The card keeps Rust results
  visible even after they leave the latest three events. When a CI fix reports a different
  `ci_rustc`, its card and **Needs you** keep the round's `rust_note` with both versions
  and what the worker ran or left to CI, even after later checks.
- On the worker, **Settings › This agent › CI's Rust toolchain** lets CI fixes install
  CI's version with rustup. It is off by default. A check left to CI instead is marked
  **left to CI**, not passed ([#3935](https://github.com/mcbelton/proofkin/issues/3935)).
- **Activity…** opens the whole log, grouped by round and attempt, the newest first. The newest
  attempt is open with its last 20 lines; its earlier lines fold behind a control that counts
  them and those left out. Older attempts fold to their one-line summary, and each opens to its
  lines. It works with the keyboard and a screen reader, and it isn't a live region, so a screen
  reader doesn't repeat every edit as it comes. It follows the log while open and keeps the
  folds you opened.
- In that dialog, a failed command's line opens to why it failed
  ([#4447](https://github.com/mcbelton/proofkin/issues/4447)): the whole command, then the tool's
  error, or the exit code and the last lines of the output. Its tooltip has the whole command. A
  line from an older peer, without these, doesn't open.
- The card's status line says each fact once, such as *CI fix 3 (asked for) · attempt 1 of 2 ·
  fixing `test` and 3 Windows checks · on cpc3-peer2 (moved by you from belton-devbox) for
  14 min*. *Moved by you* appears once, with the peer it moved from, and not again in the lines
  that follow.

## The plan

These are the same on each of its steps.

| What the view shows | Where it is |
| --- | --- |
| What it is about | `plan_run.title`: its `about:` line, else its first claim, else its first step's task, in a line, as the [Plans view](https://github.com/mcbelton/proofkin/issues/1499) names it. A team run this agent leads has none. |
| When it started and ended | `plan_run.started_ms` and `plan_run.ended_ms`. `ended_ms` is left out while it runs. |
| Its priority | `plan_run.priority`: `urgent`, `high` or `low`, as its owner last set it, else as its `priority:` line says ([plan priority](plans.md#plan-priority)). Left out for `normal`. |
| Its `wait:` lines | `plan_run.waits`: its `wait:` lines, then the waits added with **Run after it**. Each is `{ wait, state, text, why, open, by, work }`. `wait` is what it waits for (`#12`, `owner/repo#12` or `plan 7`). `state` is `waiting`, `blocked` (it waits for its owner), `met`, or `dropped` (its owner started the plan without waiting, or cleared that wait as not a real overlap). `text` is what the card says. `why` says, for a `met` wait for an overlap that ended before the other plan did, why it ended. `open` says, for an issue, whether GitHub said it's open. `by` is the plan running here that works on what it waits for, while the plan waits: the plan it names, or the run that resumed it, or for an issue a plan tracked on it or with a step that works on it. It is `{ plan, title, steps, done, failed }`. A run that resumes another waits for nothing, as that run did. |
| Who is working on what it waits for | When a step here follows the pull request, `work` on both `plan_run.waits` and `paused.waits` gives its `plan`, `step`, `task` (the link target), `peer`, `running` and `status`. An automatic resume names the previous plan in `resumes_plan`. Before the peer reports `pull.number`, the step's `card.continuing_pull.number` identifies a pull request it took over. For an overlap with a whole plan, `work` shows a step holding it up before one making progress, with its pull request number in `work.pull` if known. |
| Whether the wait needs you | `work.stuck` is true when the step needs a person, ended (failed, cancelled or skipped) with no resume pending or going, is paused (or its plan is), waits for its peer to resume (`peer_paused`, but not `holder` or `upgrade`, which go on by themselves), or waits for a merge by the owner, a hold (its own or **Hold all merges**) to be released or a sign-off. A plan sign-off that holds its merge counts once the owner is asked for it, or it ended without approval, not while it waits for earlier steps. A step whose run just ended doesn't count until the run is saved and any resume of it is known. `work.why` says which. This does not change when the wait ends or remove **Not a real overlap** or **Start without waiting** from the waiting plan. |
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
