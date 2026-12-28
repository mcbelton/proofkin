# The run performance ledger

Issue [#2267](https://github.com/mcbelton/proofkin/issues/2267). A run's record says how each
step ended and what proves it, but not where the run's time and money went: which steps
waited, for what, how long models and checks took, how often a step was moved, refused or
tried again, and what each task used. So the boss keeps a ledger for every plan run, from this
version on: `runs/<id>/metrics.json`, beside the run's `run.json`. It writes it as the run goes,
each time a step is placed, an attempt or a pull request's round ends, or a task's result
comes, and at most every 15 seconds otherwise, as a whole file put in place at once. When the
run ends, the ledger takes the run's issues from its record and is written one last time.

It keeps only times, counts, ids, member, model and check names, and kinds of ending or
reason, and, for each model attempt, its totals of time by tool kind and shell class, of the
provider's time per turn, of the machine's load and of its checks' build and run times
([below](#time-inside-a-model-attempt)). Never a prompt or an output, a command or its
arguments, a tool's arguments, a file's contents or path, a round's report, or anything of other people's tasks beyond what the boss already keeps: a wait for a
slot says how long it lasted, not whose task held the slot. A name a member reports is kept on
one line, without control characters, so it can't carry a terminal's escape codes into
`proofkin runs stats`.

## What it keeps

The file has a format version (`version`, 1 now), the run's id (`run`), its plan's ID in the
web UI (`plan`), the run it resumes (`resumes`), when it started, was last written and
finished (`started_unix_ms`, `updated_unix_ms`, `finished_unix_ms`), the run's issue (`issue`),
and each step under `steps`, by its id.

For each step:

| Field | What | Where it comes from |
| --- | --- | --- |
| `kind` | `model`, `pull_request`, `sign_off`, `team`, `availability`, `microsoft_365_changes` or `work_iq` | The plan's step |
| `issue` | The step's issue, `owner/repo#N` | The run's tracking (else the step's `issue=`) |
| `ended` | `done`, `failed`, `skipped` or `cancelled`; none while it runs | The step's last state |
| `time` | Its wall time in each run, split (see [the split](#where-the-time-goes)) | The step's states and its member's progress, timed by the boss's clock |
| `executions` | Each placement on a member: the task it was sent as | See below |
| `events` | Each move, cancellation and refusal: `run`, `at_unix_ms`, `kind` (`moved`, `cancelled`, `refused`), `member` and `reason` | How each task ended (see below) |
| `totals` | Its time, executions, attempts, rounds, moves, cancellations, refusals, tool calls, edits, files changed and usage, added up | The fields above |

A step's wall time runs from when it can start (the steps it comes after are done) until it
ends, leaving out the time the boss's machine slept (see
[where the time goes](#where-the-time-goes)). A run that goes on keeps, while a step runs, what
its time goes to now and since when (`open`), so the time up to each write is counted, and a
run that goes on after a restart takes up from there.

For each execution (`executions`):

| Field | What | Where it comes from |
| --- | --- | --- |
| `run` | The run that placed it | The run's id |
| `task` | Its task's id (or its sign-off's) | The task the boss sent |
| `member` | The member it went to | The placement |
| `model`, `effort` | The model and reasoning effort | Its task's result (`model`), else the step's `model=` and `effort=` |
| `placed_unix_ms`, `ended_unix_ms` | When it was placed and ended | The boss's clock |
| `end` | `finished`, `failed`, `stopped`, `refused`, `moved`, `paused`, `timed_out`, `lost`, `cancelled`, `interrupted` or `error` | Its task's result or error, and whether the boss or its owner took it back |
| `resumed_after_restart` | It was taken up again after the boss restarted | The run's journal |
| `continues` | It went on from the kept work, or the open pull request, of the placement before it, rather than start over; measured times then [count both](plans.md) | How the boss sent the task |
| `counted_ms` | Awake milliseconds charged to this placement's `timeout=`, when set; with `resumed_after_restart`, only those since the last restart | The step's timeout clock when the task ends, used for [drafting and checking plans](plans.md) unless `resumed_after_restart` |
| `split` | Its wall time, split | As the step's |
| `attempts` | Each model attempt (see below) | Its member's progress, and its result's evidence |
| `rounds` | A pull request step's rounds (see below) | Its member's progress |
| `pull_request` | Its task followed an open pull request | Its member's progress |
| `tool_calls`, `edits` | Its attempts' tool calls and edits, added up | Its member's activity reports |
| `files_changed`, `docs_only`, `committed` | How many files it changed and whether all were documentation: those its commit changed (`committed`), else the most an attempt's model changed | Its result's signed evidence, else its activity reports; only counts and the yes or no are kept, never the paths |
| `usage` | Input, cached input and output tokens, premium requests, and cost in US dollars; a figure its result doesn't give is left out, and there is no cost unless the result gave one | Its task's result |
| `result_counted` | Its result was taken in: one that comes again, after a restart, counts no more | The ledger |

For each attempt (`attempts`, in an execution or a round): its number (`n`), how it ended
(`end`: `finished`, `checks_failed`, `model_stopped`, `model_timed_out`, `conflict_markers`,
`no_changes` or `interrupted`, as the retrospective's `AttemptEnd`), its `split`, its checks'
results (`checks`: each one's name, time and whether it passed), and its model's
`tool_calls`, `edits`, `files_changed` and `docs_only`. The end and checks come from what its
member's runtime observed, else from its task's signed evidence; the activity from its
member's reports.

For each round of a pull request step (`rounds`): its number, its kind (`ci`, `conflict`,
`review`, or none while it runs), the failing checks a CI round was about, whether it pushed
a change, when it started and ended, its `split` and its attempts. A round starts with the
first work its member reports after the pull request is open (an attempt, a merge, a wait for
a slot or folder, a check), and ends when its member says what kind of round it was.

### Where the time goes

Each `split` has `wall_ms` and its parts, which add up to it, with each check's time by name
under `checks`, which adds up to `checks_ms`:

| Part | What the step waited for or did | How the boss knows |
| --- | --- | --- |
| `plan_waits_ms` | The plan's waits: its `wait:` lines and pauses, a sign-off, or its owner's approval to share knowledge | The run's pauses and waits hold it; a sign-off step's time; a wait for a sign-off |
| `slot_ms` | A free slot or the member's hourly limit: its member's queue or folder, the boss's line, a full queue, a check slot, room on its member's machine | The step waits queued, or its member says it waits for a slot, the machine, a full queue or its hourly limit |
| `member_ms` | The member: paused, away, gone, reconnecting, installing an upgrade | The step waits for its member, or its connection dropped |
| `model_ms` | The model's work (a team step's lead running its team plan; a Work IQ answer) | Its member says its model works |
| `checks_ms`, `checks` | The checks its member ran after the model, each by name | Its member says it runs a check, and which |
| `ci_ms` | The pull request's CI, reviews and merge | Its pull request waits for GitHub, a person or its merge |
| `other_ms` | Anything else: the boss placing it, its member committing, a pull request step opening its pull request, an availability step waiting for its peer to finish its work | Everything else |

A wait for the same task across a restart of the boss counts as what it waited for then.

The time the boss's machine sleeps ([#243](https://github.com/mcbelton/proofkin/issues/243)) is
none of the parts, nor the wall time. What its steps did then, the boss didn't see, and the
limits it holds them to (a step's grace for its member, the cap on one model run) count only
awake time. A ticker tells the ledger every 10 seconds that the machine is awake. When the
ledger next hears from the run or the ticker more than 25 seconds after the machine was last
seen awake (longer than a tick may take, as the boss's waits count a tick), the machine slept
since then. That time goes to `asleep_ms`, beside the wall time, in the step and in the
execution, round and attempt it went to, and their time goes on from then. The stats' shares
and the [bottleneck flags](#bottleneck-flags) leave it out.

### Totals

`totals` adds up all steps, `runs` what each run recorded (this one, and the runs it resumes),
and `issues` the run's issue (all its steps) and each step's issue (its steps). The time of a
run or an issue is its steps' times added up: steps that ran at once each count.

### Time inside a model attempt

Issue [#2470](https://github.com/mcbelton/proofkin/issues/2470). A worker times each model
attempt of a task it runs and sends it with the task's result, in its optional `timing` field
(a list, one entry per attempt; older workers don't send it, and a boss that can't read it
leaves it out):

| Field | What it is |
|---|---|
| `attempt`, `model_ms` | The attempt's number and how long its model ran |
| `calls` | Each tool call (up to 500): its `kind` (`shell`, `read`, `edit`, `mcp`, `other`), a shell command's `class` (`build`, `test`, `git`, `other`) and `ms` |
| `kinds`, `shell` | Calls and time added up by kind, and the shell's by class |
| `turns`, `provider` | Each model call (Copilot) or the model's time between tool calls (Claude, Codex), with time to the first token, retries and rate-limit waits where the provider reports them, and their totals |
| `load` | The machine's processor use (average, peak, samples at 90% or more), available memory (average, least) and its other tasks (most, average), sampled at the start and every 30 s while the model ran |
| `checks` | Each check's time, with `build_ms` and `run_ms` where cargo's output says how long its build took |

A shell command is classed by its first words only, past a `cd`, variable settings and a shell
it is wrapped in: `cargo test` and `cargo nextest` are tests, `cargo build`, `check` and
`clippy` builds, `git` and `gh` git. The timing never keeps a command's arguments or output, a
tool's arguments or a file's contents: only kinds, classes, durations, counts and load numbers.
Durations count only the time the worker's machine was awake: a load sample that comes much
later than asked for marks a suspension, which is left out of the model time, the tool calls
and the turns.

The boss keeps each attempt's totals in its ledger, under the attempt's `timing`: `model_ms`,
`kinds` and `shell` (each kind's and class's `calls` and `ms`), `provider` (the turns' totals),
`load` and `checks`. It never keeps each call or turn, and caps each figure at the longest time
the ledger says, so a malformed result can't overflow its totals. An attempt with no timing
(from an older worker, or a ledger from before) has none, and reads as before. The
[stats](#stats) add the timings up for each run, and three
[bottleneck flags](#bottleneck-flags) read them: `shell_tests`, `loaded_machine` and
`rate_limits`.

## Resumes and restarts

A run that goes on after the boss restarted continues its ledger: the task it takes up again
goes on in the same execution, its round in progress too, and its result counts once, however
often it comes. A run that resumes a stopped one (`proofkin runs resume`, **Resume…**) starts
from that run's ledger, so the steps it reuses keep their history, and the steps it runs again
add theirs: what each run recorded stays under its id (`run` of each execution and event, and
`time` and `runs` by run), so nothing the earlier run counted counts again. The earlier run's
own ledger stays as it was. The new run also keeps the earlier run's merge holds and step
holds of those steps ([holds on a resumed run](troubleshooting.md#holds-on-a-resumed-run)).

## Reading it

`proofkin::run_ledger::RunLedger::load(runs_dir, id)` reads a run's ledger, and `list` all of
them, newest first; `own()` is what the run recorded itself. A missing or malformed ledger
reads as none, and an older one, or one from a newer version, as far as it goes: what it
doesn't have is nothing, and a kind it doesn't know is `other`. Neither fails a run: one
whose ledger, or the ledger of the run it resumes, can't be read starts a new one. A ledger
larger than 16 MB, of more than 250,000 values (objects, arrays and the items in them: reading
one takes up to hundreds of times the memory it takes in the file), or that isn't a file of its
own (a link, a folder, a pipe) or is in a run folder a link leads to, is never read, so it
can't hold up or exhaust the boss: its run starts a new one, which takes its place.

## Stats

`proofkin runs stats` says where the boss's plan runs' time and premium requests went, read
from their ledgers, and the web UI's `GET /api/runs/stats` answers the same, for its
Performance view:

```powershell
proofkin runs stats --profile boss                     # every run
proofkin runs stats --since 7d --profile boss          # the runs that went on in the last 7 days
proofkin runs stats --plan 12 --json --profile boss    # plan 12's runs, as JSON
```

- **Per run**, newest first: its time split into what it went to, largest first (the plan's
  waits, slot and hourly-limit waits, member waits, the model, each check by name, the pull
  request's CI, and anything else), its premium requests by step, largest first, and its
  totals: its steps' wall time added up (steps that ran at once each count), its tasks, those
  done and cancelled, its attempts, rounds, moves and refusals, its premium requests, tokens
  and cost. Then where its models spent their time, as its members
  [timed each attempt](#time-inside-a-model-attempt): its tool calls by kind, the shell's by
  class, its model turns, its machines' load and its checks' builds apart from their runs. Then
  its [bottleneck flags](#bottleneck-flags), if it has any, each with the plan
  change that would have helped.
- **Per day** (UTC) and **per member**: the tasks the runs placed that day or on that member,
  those done and those cancelled (by the run, a pause or a timeout), their premium requests,
  and their model's and checks' hours.

Each run counts only what it recorded itself: a run that resumes another doesn't count that
run's tasks again, and a member's tasks for other bosses are in none of this boss's ledgers.
A sign-off isn't a task: its time is the plan's waits. A task counts on the day it was placed.

```text
Plan runs, from their ledgers: 1 run

Run 20261201-100000-000aa · plan 7 · acme/app#10 · started 2026-12-01 10:00:00 UTC · finished 2026-12-01 14:00:00 UTC
  Time: 2 h 55 min in all, its steps' times added up
    model                              54 min   31%
    CI                                 48 min   27%
    check test                         30 min   17%
    plan's waits                       20 min   11%
    slot and hourly-limit waits         9 min    5%
    member waits                        7 min    4%
    check fmt                           5 min    3%
    other                               2 min    1%
  Premium requests: 45 in all
    ship         30
    build        15
  Tasks: 3 (2 done, 0 cancelled) · 2 attempts · 2 rounds · 1 move · 0 refusals
  Inside its models (2 attempts timed): 50 min of model time
    Tool calls: shell 24 min in 7 calls (test 16 min, build 8 min); edits 1 min in 9 calls
    Model turns: 25 for 8 min, 1 min to their first tokens, 1 retry, 1 min waiting on rate limits
    Load (80 samples): processor 60% on average, 100% at the most, 25% of the time at or above 90%; memory available 7 GiB on average, 2 GiB at the least; other tasks 0.8 on average, 2 at the most
    Check test: 15 min in 2 runs (build 4 min, run 6 min)

Per day (UTC, each task on the day it was placed):
  day          tasks    done  cancelled   premium   model h   check h
  2026-12-01       3       2          0        45      0.90      0.58

Per member:
  member   tasks    done  cancelled   premium   model h   check h
  w1           2       2          0        45      0.83      0.58
  w2           1       0          0         -      0.07      0.00
```

`--since 7d` (the API's `since=7d`) keeps the runs that went on in that time (their ledgers
were written in it), each with all its totals, and counts per day and per member only their
tasks placed in it. A duration is a whole number and a unit: `m`, `h` or `d`. `--plan N`
(`plan=N`) keeps the runs of the plan with that ID, the number on its card in the web UI.
Without either, the stats read every run.

A run without a ledger (one from before ledgers were kept, or not a plan run, such as a task
sent on its own) is left out and counted: `Left out: 2 runs without a ledger`. A ledger that
is malformed, larger than 16 MB, of more than 250,000 values or names another run is skipped
with a note that says where it went wrong, never what it says, and the stats go on with the
others. They read only the ledgers in the boss's runs folder, each in its run's own folder:
never through a link, nor at a path a run id or a plan's ID names. With `--since`, they don't
open a ledger last written before then, except one the check medians of the
[bottleneck flags](#bottleneck-flags) need: one written in the 14 days before the earliest run
they keep started. That way a run's flags are the same whatever time the stats look back to.

`--json` prints what the API answers, with the same field names. Every field is always there:
a figure no task reported (premium requests, tokens, cost) is `null`, never 0.

| Field | What |
| --- | --- |
| `since`, `since_unix_ms` | The duration as given, and since when that is; `null` for every run |
| `plan` | The plan whose runs they keep; `null` for every plan's |
| `runs` | Each run, newest first: `run`, `plan`, `resumes`, `issue`, `started_unix_ms`, `updated_unix_ms`, `finished_unix_ms`, `time_by_part`, `premium_requests_by_step`, `totals`, `timing` and `bottlenecks` |
| `runs[].time_by_part` | Each part of its time, largest first: `part` (`plan_waits`, `slot`, `member`, `model`, `checks`, `ci` or `other`, as the ledger names them), `check` (a check's name, for `checks`) and `ms` |
| `runs[].premium_requests_by_step` | Each step whose tasks reported premium requests, largest first: `step` and `premium_requests` |
| `runs[].totals` | `wall_ms`, `tasks`, `done`, `cancelled`, `attempts`, `rounds`, `moves`, `refusals`, `premium_requests`, `input_tokens`, `output_tokens` and `cost_usd` |
| `runs[].timing` | Its attempts' timings added up ([#2470](https://github.com/mcbelton/proofkin/issues/2470)); `null` when its members timed none (older workers, or a run from before): `attempts` and `model_ms`; `kinds` (`kind`, `calls`, `ms`) and `shell` (`class`, `calls`, `ms`), the longest first; `provider` (`turns`, `ms`, `first_token_ms`, `retries`, `rate_limit_wait_ms`) or `null`; `load` (`samples`, `cpu_avg`, `cpu_peak`, `cpu_busy_percent`, `memory_available_avg`, `memory_available_min` in bytes, `other_tasks_avg`, `other_tasks_peak`) or `null`; `checks` (`check`, `runs`, `ms`, `build_ms`, `run_ms`), the longest first |
| `runs[].bottlenecks` | Its [bottleneck flags](#bottleneck-flags), in their order: each one's `flag` (its kind), its evidence, `says` and `fix`; an empty list when it has none |
| `days` | Each day, newest first: `day` (`2026-12-01`), `tasks`, `done`, `cancelled`, `premium_requests`, `model_ms` and `checks_ms` |
| `members` | Each member, the one with the most tasks first: `member` and the same counts |
| `without_ledger` | How many runs were left out for having no ledger |
| `skipped` | Each ledger skipped: `run` and `why` |

`GET /api/runs/stats?since=7d&plan=12` has the access the Runs view's other data has: the
page's token or a signed-in session, nothing without. A `since` or `plan` it can't read is
answered with 400 and `{"error": ...}` in the same words as the command line's.

### The Performance view

The web UI shows the same stats: **Performance**, under **Evidence runs**, opens **Run
performance**. It asks `GET /api/runs/stats` and infers none of it.

- **Since** and **Plan** are the command's `--since` and `--plan`, empty for every run or every
  plan. **Show runs** asks again and says *Showing…* while it does, and the answer shown stays
  until the new one comes. A filter the agent refuses is said under the form in its words, the
  field it is about marked and focused, what was typed kept.
- **Runs** has a card for each run, newest first: its plan and id, with **Open evidence run**
  when the page lists the run, its issue, the run it resumes, when it started and finished (or,
  for one that hasn't, when its ledger was last written), and its totals; two tables, where its
  time went, each part with its share of the whole, and its premium requests by step, largest
  first (*none reported* when no task reported any); for a run whose members timed its attempts,
  **Inside its models**: a table of its tool calls by kind, each with its calls and time, the
  shell's classes under it, and its model turns, its machines' load and its checks' builds apart
  from their runs; and its [bottleneck flags](#bottleneck-flags),
  each with a name, what it found, its evidence and the fix it suggests. **Per day** and **Per
  member** are the command's two tables.
- The line above the tabs says what the runs are of, how many runs were left out for having no
  ledger and how many ledgers were skipped; the skipped ones are listed under the runs, each
  with why. While no run has a ledger, the view says so, and that the boss keeps a ledger of
  each plan run as it goes; while none matches the filters, **Show every run** clears them.
- With the keyboard, Enter on **Performance** opens it with focus in **Since**. Tab goes on
  through **Plan** and **Show runs** to the open tab and into its panel, the arrow keys, Home
  and End move along the tabs, and Escape closes it, focus back on **Performance**. Its tables
  have captions and headed rows and columns, and [the UX check](web-ui.md#the-ux-check) opens
  it at three widths in both themes.

## Bottleneck flags

Each run's stats name its **bottlenecks**. These are what its ledger shows held the run up,
or spent premium requests where a cheaper model would do. Each flag has its evidence (the
step, round, member, model, check or wait, its numbers and the threshold they passed). It
also says what it found in words (`says`) and gives the plan change that would have helped
(`fix`), in the plan's own terms. `proofkin runs stats` prints them under each run that has
any. `--json` and `GET /api/runs/stats` give them in `runs[].bottlenecks`. The run's
[retrospective](plans.md#plans-learn-from-their-runs) gets them as facts.
[Plan conventions](plan-conventions.md#what-a-runs-bottleneck-flags-suggest) says what each
suggests for a repository's conventions: step size, attempts, the model of each kind of step,
where checks run and capacity.

A run's flags come from what it recorded itself, not what a run it resumes did. They keep
only names, counts and times, and words of their own: never a prompt, an output or what a
person said. Each threshold is a named constant in `src/run_bottlenecks.rs`.

| `flag` | When | Evidence, then its thresholds | Fix it suggests |
| --- | --- | --- | --- |
| `placed_often` | A step was placed more than 3 times within 10 minutes, or its pull request's rounds were once the pull request was open ([#2266](https://github.com/mcbelton/proofkin/issues/2266)) | `step`, `rounds` (they were its pull request's rounds), `members` (in the order placed), `placements`, `within_ms`, and the `moves` and `refusals` between them; `more_than` (3), `window_ms` (10 minutes) | Pin it to the member it ended on (`@w2:<folder>`, or `pr @w2:<folder>`), so it waits there for a free slot instead of moving; or add a member on another machine to its squad, or raise the machine's task budget (`proofkin agent limits --machine-tasks`) |
| `many_cancellations` | 3 or more of the run's tasks were cancelled by their step's timeout or a pause (the run's own cancellation isn't counted) | `cancellations`, `by_timeout`, `by_pause`, `steps` (the most cancelled first); `at_least` (3) | Where timeouts cancelled most, a longer `timeout=` or smaller steps; where pauses did, a sign-off (`approve`) or a `wait:` line that holds the steps before they start |
| `model_time_cap` | A task's model ran into the cap on one model run (1 hour) in an attempt, and the task went on in another attempt or ran out of them; a last attempt that went on once past the cap and then finished isn't flagged. The attempt ran at least 55 minutes before its model timed out: one that timed out sooner (its provider's request timing out, or a provider without the cap) didn't run into the cap | `step`, `member`, `model`, `attempts` (used), `capped` (the attempts the cap stopped), `finished`; `cap_ms` (1 hour) | Split the step into smaller steps whose model each finishes within the hour, or give it one more attempt (`attempts=N`), up to the 5 a step may have |
| `suite_in_round` | A pull request's round ran the folder's whole test suite (its `test` check, or the claims gate's `claims`) on its member, where the pull request's CI runs the checks, as a CI round shows ([#2246](https://github.com/mcbelton/proofkin/issues/2246)) | `step`, `round`, `round_kind`, `member`, `model`, `check`, `runs`, `ms` | Run only fmt and clippy, and the tests a round changes, on the worker, and leave the suite to the pull request's CI: `checks: ci` in the plan or in its folder's [plan conventions](plan-conventions.md), and `verify=fmt,clippy,changed` on the step that makes the branch |
| `member_wait` | A step waited for its member (away, paused or reconnecting) longer than its grace in all, 15 minutes ([#2260](https://github.com/mcbelton/proofkin/issues/2260)) | `step`, `member` (the one it waited for most once placed there; `null` when it waited at the boss), `waited_ms`; `grace_ms` (15 minutes) | A fallback squad (`or #squad` after who runs it) or a shorter `move-after=`, without `pin=strict`. A pull request step waits for the member that holds its branch: run the steps whose work it ships on members that stay connected |
| `slot_waits` | The run's steps waited 30 minutes or more in all for free slots or hourly limits | `waited_ms`, `places` (each `member` they waited at, `null` for the boss, with its `ms`, the longest first); `at_least_ms` (30 minutes) | Add capacity where they waited longest. On a member: raise its machine's task budget (`proofkin agent limits --machine-tasks`) or its hourly limit for this boss, or add a member on another machine to the squads. At the boss: add members to the squads, or raise their machines' budgets |
| `slow_check` | A check took more than 2 times its member's median for it, and at least 5 minutes more | `step`, `round` (when it ran in a pull request's round), `member`, `model`, `check`, `passed`, `ms`, `median_ms`, `earlier_runs`; `times` (2), `margin_ms` (5 minutes), `needs_runs` (3) | Run the step on another member of its squad (`#squad:<folder>`), or leave the check to the pull request's CI (`checks: ci`) |
| `docs_on_costly_model` | A model step changed only documentation on the run's most expensive model: the one whose tasks report the most premium requests per attempt, when that is more than a standard model's 1 | `step`, `member`, `model`, `files_changed`, `premium_requests` (its task's), `premium_per_attempt` (the model's in the run); `more_than` (1) | A cheaper model: the cheapest the run used, else `model=claude-sonnet-5.5` |
| `shell_tests` | A step's models ran tests in their shell (`cargo test`, `cargo nextest`) for at least 25% of their model time and at least 5 minutes, as their members [timed it](#time-inside-a-model-attempt) ([#2470](https://github.com/mcbelton/proofkin/issues/2470)) | `step`, `member` and `model` (of the task whose models ran tests the longest), `test_ms`, `model_ms`, `share_percent`; `at_least_percent` (25), `at_least_ms` (5 minutes) | Tell the step's model to run only the tests it adds or changes, by name, in the step's text or the folder's plan conventions, and leave the suite to the pull request's CI (`checks: ci`) |
| `loaded_machine` | A member's processor was at or above 90% in at least 25% of the load samples (one every 30 s, at least 4) taken while the run's models ran there beside other tasks (not an attempt that ran alone, busy with its own builds and tests) | `member`, `steps`, `busy_samples`, `samples`, `share_percent`, `cpu_avg`, `cpu_peak`, `other_tasks_peak`; `busy_cpu` (90), `at_least_percent` (25), `at_least_samples` (4) | Fewer tasks at once on its machine (`proofkin agent limits --machine-tasks`), or run those steps on a less loaded member of their squad (`#squad:<folder>`) |
| `rate_limits` | The run's model turns waited 5 minutes or more in all on their providers' rate limits, where the provider reports them | `waited_ms`, `retries`, `waits` (each `step` on a `member` with its `ms`, the longest first); `at_least_ms` (5 minutes) | Run the steps that waited one after another (`<step> after <other>`), or on members signed in with other accounts, so fewer model turns share one account's rate limit |

A check's median is that of its member's last 5 passing runs of the check in other runs,
before this one started and within the 14 days before, read from their ledgers. A median
needs at least 3 such runs: a check with fewer isn't flagged. A model's premium requests per
attempt are what its tasks' results report in the run, over their attempts. A run whose tasks
report no premium requests has no `docs_on_costly_model` flag. The last three read only the
attempts their members timed: a run whose members are too old to time them has none of them.

```text
  Bottlenecks: 1
    - Step build's model ran into the 1 h cap on one run in attempt 1 on w1 (claude-opus-5.5), so its task used 2 attempts.
      Fix: Split step build into smaller steps whose model each finishes within 1 h, or give it more attempts (`attempts=3`) so it goes on past the cap.
```

The retrospective of a run that wasn't cancelled gets the run's flags in its facts, as
`bottlenecks` (`null` for a run without a ledger). Its model is asked to learn from them the
conventions plans should follow: how large a step is, how many attempts it gets, and which
model each kind of step runs on.
