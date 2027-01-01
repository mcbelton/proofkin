# Housekeeping: what an agent's work keeps on disk

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

An agent's tasks leave things on its machine: the build caches of their worktrees, their
branches in the folders it shares, and the model's session logs. Each agent cleans them up by
itself, keeping what its running and resumable work uses, by four limits that only its owner
sets (issue #1614). `proofkin worktrees` shows what is there and cleans up now, and the
**Peers** list shows each peer's footprint and last cleanup.

- [What its work keeps on disk](#what-its-work-keeps-on-disk)
- [When it cleans up](#when-it-cleans-up)
- [What it removes](#what-it-removes)
- [What it never removes](#what-it-never-removes)
- [The four limits](#the-four-limits)
- [`proofkin worktrees`](#proofkin-worktrees)
- [On the Peers list](#on-the-peers-list)

In the examples, `worker` is the agent's profile and `app` a folder it shares with worktrees
(`proofkin share add app <path> --worktrees`).

## What its work keeps on disk

| What | Where | Why it is there |
| --- | --- | --- |
| Worktrees | `~/.proofkin-worktrees/<profile>/<folder>/<peer>/<n>`, numbered `1`, `2`, … for each folder and peer that asks | Each editing task in a folder shared with worktrees runs in one, which is removed when the task ends ([Worktrees](evidence-driven-development.md#worktrees)). |
| Build caches | `~/.proofkin-worktrees/<profile>/<folder>/<peer>/.cache/<n>` | A removed worktree's untracked top-level cache folders, its build trees (`target/`, `node_modules/`, `.venv/` and the like), wait there for the next task at that number, so its builds start warm. |
| Task branches | `p2p/<peer>/<task>-<time>` in the folder's repository | Each editing task commits its work on a branch of its own, which stays when its worktree goes. |
| Model session logs | `~/.proofkin/profiles/<profile>/copilot/session-state/<id>/` | Each run of the Copilot CLI for the profile keeps its session's log in the profile's Copilot home. |

With `PROOFKIN_HOME` set, they are under it: `$PROOFKIN_HOME/.proofkin-worktrees/<profile>`
and `$PROOFKIN_HOME/profiles/<profile>`. With a [work folder](work-folder.md) set, the
worktrees and their build caches are in `<work folder>/worktrees/<profile>` instead.
Housekeeping cleans only the Copilot CLI's session
logs: it leaves the profile's Claude and Codex homes as they are.

All of it together is the agent's **footprint**: its worktrees' checkouts, their build trees
left out; their build caches, which are those kept for the next task, the build trees in the
checkouts tasks work in, and those cleared and waiting for the next pass; its task branches,
counted but not sized, since a branch's commits may be its base branch's; and the session
logs.

## When it cleans up

A running agent runs a housekeeping pass:

- a minute after it starts, then an hour after each pass;
- when one of its tasks ends, so that what the task left can go. Passes are at least a minute
  apart: tasks that end within a minute of a pass share the next one.

`proofkin worktrees --clean` runs a pass now, whether the agent runs or not
([below](#proofkin-worktrees)). Two passes never run at once: one waits for the other.

A pass first works out what goes, which is what `proofkin worktrees --clean --dry-run` lists,
then removes it:

- The agent's log has a line for each removal, with its size and why:
  `housekeeping: removed the model session log 4f2c1d9e-… (2.1 MiB): last written 8 days ago; session logs are kept 7 days`.
- The audit log notes each task branch it removed, with why (kind `branch_removed`).
- When the pass removed something, or left a build tree for its worktree's next task, the log
  and the web UI's feed say so in one line:
  `Housekeeping removed 2 model session logs and 1 task branch (1.4 GiB freed)`.
- The profile keeps its last pass in `housekeeping.json`: when it ran, what it removed, the
  build trees it left for their worktrees' next task, and what it couldn't remove or look at,
  with why. `proofkin worktrees` shows it as the last cleanup.

What a pass couldn't remove stays, and the next pass tries again. Each pass reads the limits
anew, so a change made with `proofkin agent limits` applies from the agent's next pass,
without a restart.

Housekeeping keeps the disk from filling up. Under the disk floor, the agent still removes
idle worktrees' build caches at once, the least recently used first, until it has the floor
plus 5 GiB free ([Disk hygiene](accounts-and-profiles.md#disk-hygiene)): that stays the last resort.

## What it removes

A pass removes four kinds of things, each by one of [the four limits](#the-four-limits):

| What | It goes when | Limit (default) |
| --- | --- | --- |
| A model session log | It was last written longer ago than the limit. | `--keep-session-logs` (7 days) |
| A task branch | Its commit is on the folder's base branch; or its task failed or was stopped, or a later task did the same plan step again, or its plan's run ended with its pull request merged or was superseded, longer ago than the limit ([the rules](#task-branches)). A stopped plan step's branch also waits until [no resume needs it](#a-stopped-plan-steps-branch). | `--keep-task-branches` (14 days) |
| An idle worktree's build caches | No task took or left the worktree for the limit. They go whole. | `--keep-idle-caches` (48 hours) |
| A worktree's largest build trees | Its build caches take more than the cap: the largest build tree goes first, then the next, until they take no more than the cap ([over its cap](#a-worktree-over-its-cap)). | `--cache-cap` (40 GiB) |

### Task branches

A pass looks at the local `p2p/` branches of each folder the agent shares with worktrees (a
repository shared as more than one folder, once). A branch with `-left` after a task's branch
name keeps work that couldn't go on that one, and counts as the same task's. The first of these
rules that fits a branch decides:

1. A task works on it (a worktree has it checked out): it stays.
2. A running pull request step follows it, or the result of a plan step that waits for its
   requester to resume names it: it stays.
3. It holds a task's unfinished work (a commit whose subject ends with `(unfinished)`) made
   less than the limit ago: it stays. It also stays while a resume may still need it, and goes
   once the step passed, newer kept work replaced it or the run can't be resumed.
4. Its commit is on the folder's base branch, as the clone last fetched it (`origin/<base>`)
   or has it (`<base>`): it goes. The base branch is the linked repository's branch, else the
   one the folder's checkout is on.
5. It is on the repository (the clone has `origin/p2p/…` for it): it stays, since an open pull
   request may use it.
6. Its task's work is done, as the agent's audit log says, and no later task did the same plan
   step again: it goes once the limit has passed since its plan's pull request merged with its
   work, with every step of the run done, or since later plans superseded the run
   ([below](#a-done-plan-steps-branch)). A superseded run that failed or stopped can still be
   resumed, so the branch of a `pin=strict` step, and of one whose patch the run didn't keep
   (over 4 MB), stays; any other goes only while its boss is connected and has said again that
   the run was superseded. Any branch stays until then, and in every other case.
7. Its task failed, was stopped or was refused, or a later task did the same plan step again:
   it goes once that was longer ago than the limit, and stays until then. The branch of a plan
   step that its timeout stopped also stays while a resume of its run may go on
   from it ([below](#a-stopped-plan-steps-branch)).
8. The audit log doesn't say how its task ended: it goes if it holds unfinished work, and
   stays otherwise. It stays too when the audit log can't be read.

A pass deletes a branch only while it is still on the commit the pass saw, so a commit made
meanwhile keeps it. It deletes the local branch only: it never deletes a branch on the
repository, pushes nothing, and leaves branches outside `p2p/` alone.
`proofkin worktrees --clean --dry-run` lists the branches a pass keeps, each with why.

### A done plan step's branch

A plan step's work is carried forward by a later step (`apply=`), and its pull request is the
one that merges, so git can't see the done steps' work on the base branch. Their branches
stay while a resume of their plan's run may still use them, and go after the limit once none
can. Rule 6 decides, by what the boss says about the run:

- **It goes** `--keep-task-branches` days (14 by default) after the run's pull request merged
  (the last one, if it had several), with every step of the run done, or after later plans
  superseded the run: once the last issue of its work was closed as completed, even if that was
  after the later plan ended. A superseded run may be resumed while its boss is away, so its
  branches go only while the boss is connected to the worker and has said so again since it
  connected. Work the step committed must be in one of those pull requests: the branch
  of a step after the pull request step, or in a folder no pull request step ships, stays, as
  **Open a pull request** on the run's card needs it.
- **It stays** while the run hasn't ended, or failed or stopped and may be resumed, even in a
  step after its pull request merged. It stays too when the run ended without its work
  merged. A `pin=strict` step's branch (only that member may ship that step) and the branch
  of a step whose patch the run didn't keep (over 4 MB) stay with it, even once later plans
  superseded a run that failed or stopped: resuming it needs them. A branch whose boss hasn't
  said its run no longer needs it stays too.

How the worker knows: the boss tells it. It says so also of runs that ended while the worker
was offline, at the worker's next pass, and of earlier runs the boss still has. A resumed run
counts as going on however it was resumed: in the web UI, with `proofkin runs resume`, or by
the boss itself. The worker doesn't ask GitHub during a pass. A pass goes by the boss's last
word, which it checks again right before it deletes the branch. For a superseded run, the
agent's own pass also checks then that the boss is still connected and still says so;
`proofkin worktrees --clean` goes by what the agent said as the command started. The boss tells
a worker in standby too. With an older worker or an older boss, these branches stay as before.

Housekeeping never deletes a branch on the repository, whatever the boss says (rule 5), and
rules 1 to 5 come first.

### A stopped plan step's branch

When a step's timeout stops it after it made edits, its worker keeps them on the step's task
branch, in an `(unfinished)` commit. Trying the step again, or resuming its run, goes on from
that branch, and it is the only copy. So the branch stays, however old, while the run or a
resume of it goes on, and once it ended, while it may be resumed. It goes
`--keep-task-branches` days after its task ended, once the boss says one of these:

- **The step passed**, when tried again in its run or in a run that resumed it.
- **Newer kept work replaced it:** a later attempt was stopped too, after it made edits, so a
  resume goes on from that one's branch. If that attempt was only told of the earlier branch, not
  given its work, its own may lack that work: then both stay. The branch of an attempt that added
  nothing to the earlier work it was given goes too, as that earlier work is still kept.
- **The run can't be resumed any more:** its saved plan can't be read or no longer has the step.

The worker learns it from the boss in the same way as for a done step. The boss also tells it,
as the timeout stops the step, that this is why: if the boss has said nothing more about the
branch, it stays. An earlier attempt's branch also goes once a later attempt of the step in
that run finished, or is itself no longer needed. A step stopped for another reason, such as by
its owner, an upgrade or a restart, goes by the limit alone, as does one whose boss runs an
older Proofkin or couldn't be reached as the timeout ended it, unless the boss says a resume
may need it. So does a stopped task that was no plan step.

### A worktree over its cap

A worktree's build caches are its build trees: in its checkout while a task works in it, and
in `.cache/<n>` between tasks. If a saved cache can't be moved into the next checkout (for
example, a file is still open on Windows), Proofkin retries the move three times, 500 ms
apart. If it still fails, the work starts without that cache. A task says `building from
scratch` in its progress and result; a pull request round (fixing CI, a conflict or review
comments) says it only in its agent's log. The old cache is left intact for housekeeping or
until a later save can move it aside for cleanup and keep the new one instead.

When the caches take more than the cap:

- In an idle worktree, a pass removes the largest build trees from `.cache/<n>` at once.
- In a worktree a task works in, a pass touches nothing while the task runs. It marks the
  largest build trees to clear, and the worktree's next task starts without them, keeping its
  other caches. The next pass removes them and logs their size. Meanwhile the pass says
  `1 build tree past its cap is cleared before its worktree's next task`.

## What it never removes

Whatever their age or size, a pass keeps:

- **A model session that runs now.** Each run marks its session as running while it lasts, so
  no pass removes its log: neither the agent's own nor one `proofkin worktrees --clean` runs.
- **The sessions of a running task, and of a plan step whose result waits for its
  requester** to come back for it (an agent keeps a plan step's result for 24 hours).
- **A task branch in use or still needed:** one a task works on, one a running pull request
  step follows or a waiting plan step's result names, one on the repository, one whose task's
  work is done and whose plan's run hasn't ended with its pull request merged or been
  superseded, or may be resumed (`pin=strict` steps and steps whose patch the run didn't keep
  included), one with a stopped plan step's work that a resume may go on from, one holding
  unfinished work younger than the limit, and one nothing says is no
  longer needed, its boss included ([the rules](#task-branches)).
- **Branches outside `p2p/`, and branches on the repository.** It deletes local task branches
  only, and pushes nothing.
- **What a task works in.** A worktree in use keeps its checkout and its build trees while its
  task runs: build trees past the cap are cleared before its next task, not during this one.
- **Worktree checkouts.** A task removes its own worktree when it ends. One that a stopped
  agent left behind stays, as before: Proofkin skips its number until you remove it with
  `git worktree remove <path>`, once you've saved what you want from it.
- **Your own files.** The checkouts you share, the branches of folders not shared with
  worktrees, and the profile's runs, evidence and audit log stay as they are.

## The four limits

| What it limits | Option | Default | It may be |
| --- | --- | --- | --- |
| How long a model session log is kept after it was last written | `--keep-session-logs DAYS` | 7 days | 1 to 365 days |
| How long a task branch whose work isn't needed is kept after its task ended (a done plan step's: after its plan's pull request merged or its run was superseded), and unfinished work on its branch | `--keep-task-branches DAYS` | 14 days | 1 to 365 days |
| How long an idle worktree keeps its build caches after a task last used it | `--keep-idle-caches HOURS` | 48 hours | 1 to 8,760 hours (a year) |
| How much a worktree's build caches may take before its largest build tree is cleared | `--cache-cap SIZE` | 40 GiB | 1 GiB or more |

Only the agent's owner sets them, on its machine, with `proofkin agent limits` beside its other
limits ([Limits per agent](accounts-and-profiles.md#limits-per-agent)):

```sh
proofkin agent limits --profile worker   # shows them, on its housekeeping: line
proofkin agent limits --keep-session-logs 3 --keep-task-branches 30 --cache-cap 60GiB --profile worker
proofkin agent limits --reset --profile worker   # back to the defaults, with its other limits
```

- They are kept in the agent's profile (`profile.json`) with its other limits. Options left
  out keep their value. Sizes take `MiB`, `GiB` and `TiB` (or `M`, `G`, `T`), and `MB`, `GB`
  and `TB` in powers of 1000. A value out of range is refused, and the command changes
  nothing, the other limits on it included.
- `proofkin agent limits` and `proofkin worktrees` say them in words:
  `session logs kept 7 days; ended tasks' branches 14 days; idle worktrees' build caches 48 hours; build caches capped at 40 GiB a worktree`.
- The running agent uses a change from its next pass; `proofkin worktrees --clean` uses it at
  once.
- **No peer changes them**, not even a boss the agent lets control its limits
  ([What a controlling boss may change](accounts-and-profiles.md#limit-ranges)): `proofkin peers limits`
  and **Machine limits…** carry the machine limits only. A request that names these, or resets
  the limits, leaves them as the owner set them.
- The web UI doesn't show or set them: **This agent › Limits** in Settings has the machine
  limits only.

## `proofkin worktrees`

On the agent's machine, `proofkin worktrees --profile worker` lists what its work keeps on
disk: each worktree (whether a task works in it, the space it and its build caches take, and
when a task last used it), each task branch (when it was committed, and whether it stays or the
next cleanup removes it, with why), each model session log, the least recently written first
(its size, when it was last written, and whether its session runs now), and what it
couldn't look at, with why. Then the footprint, the last cleanup with what that couldn't
remove or look at, each on a line of its own with why, and the limits:

```text
$ proofkin worktrees --profile worker
  app/boss/1  in use    12.4 GiB  used 4 minutes ago
  app/boss/2  idle       9.8 GiB  used 2 days ago
2 worktrees, 22.2 GiB with their build caches
  app: p2p/boss/41-1796030000  committed 9 days ago; the next cleanup removes it: its commit is on main
  app: p2p/boss/57-1796790000  committed 5 hours ago; stays: it holds unfinished work from 5 hours ago, kept 14 days
  app: p2p/boss/60-1796808000  committed 2 days ago; stays: a running task works on it
3 task branches
  4f2c1d9e-8a7b-4c3d-9e2f-1a2b3c4d5e6f     2.1 MiB  last written 2 days ago
  9b0e7a61-2c4d-4f8e-a1b3-5d6c7e8f9a0b     6.4 MiB  last written 4 minutes ago, running
2 model session logs, 8.5 MiB, in /home/me/.proofkin/profiles/worker/copilot/session-state
Footprint: 22.2 GiB in all: worktrees 1.5 GiB, build caches 20.7 GiB, model session logs 8.5 MiB; 2 worktrees, 3 task branches, 2 model session logs
Last cleanup 25 minutes ago: removed 3 model session logs (6 MiB freed)
Housekeeping: session logs kept 7 days; ended tasks' branches 14 days; idle worktrees' build caches 48 hours; build caches capped at 40 GiB a worktree
```

Before the agent's first pass, it says
`No cleanup yet: the agent cleans up hourly and when a task ends`.

**`--clean`** runs a pass now, by the limits, and says what it removed:

```text
$ proofkin worktrees --clean --profile worker
Housekeeping removed 1 task branch and 1 idle worktree's build caches (9.8 GiB freed)
```

It keeps what the running agent's work uses: before it removes anything, it asks the
profile's running agent what its running tasks, and its plan steps whose results wait for
their requesters, use. If the agent runs but doesn't answer within 8 seconds, it removes
nothing and says why. When the agent doesn't run, none of its tasks runs either, and the rules
above decide alone; as no boss is connected then, the branches of superseded runs stay. The
pass is recorded as the agent's own are, so the running agent tells its peers about it within
10 minutes.

**`--clean --dry-run`** lists what a pass would remove now, each with its size and why, then
the task branches it keeps, each with why. It removes nothing and records nothing:

```text
$ proofkin worktrees --clean --dry-run --profile worker
Housekeeping would remove these, 9.8 GiB in all (a dry run: nothing is removed):
  task branch app: p2p/boss/41-1796030000: its commit is on main
  task branch app: p2p/boss/44-1795900000: its plan's pull request #3848 merged 15 days ago; such branches are kept 14 days
  task branch app: p2p/boss/45-1795890000: its plan's run 7c1e was superseded by run 9a4f 15 days ago; such branches are kept 14 days
  the build caches of idle worktree app/boss/2 (9.8 GiB): no task used it for 2 days; idle worktrees keep their build caches 48 hours
It keeps these task branches:
  app: p2p/boss/57-1796790000: it holds unfinished work from 5 hours ago, kept 14 days
  app: p2p/boss/60-1796808000: a running task works on it
  app: p2p/boss/52-1796500000: run 3b8d failed and may be resumed
  app: p2p/boss/53-1796500100: run 3b8d failed and may be resumed, and it didn't keep this step's patch
  app: p2p/boss/54-1796500200: run 3b8d failed and may be resumed, and only this worker may ship this step (pin=strict)
```

A removed branch of a done plan step names its plan's merged pull request, or the run that
superseded its run, and how long ago. A kept one says what it waits for:

- `its plan's pull request #3848 merged 3 days ago, kept 14 days`, or
  `its plan's run 7c1e was superseded by run 9a4f 3 days ago, kept 14 days`: the limit. When
  the boss doesn't know the time, it ends with `, and its boss doesn't know when` instead.
- `its plan's run 7c1e was superseded by run 9a4f 20 days ago, and stays until its boss connects and says so again`:
  the limit has passed, and the run might have been resumed since the boss was last connected.
- `run 3b8d hasn't ended`.
- `run 3b8d failed and may be resumed` or `run 3b8d stopped and may be resumed`, followed where
  it is so by `, and it didn't keep this step's patch` and
  `, and only this worker may ship this step (pin=strict)`.
- `run 3b8d ended without its work merged`: also when its pull requests merged without this
  step's work.
- `its task's work is done and not merged, and its boss hasn't said its run no longer needs it`:
  such as when the boss is older, or hasn't connected since.
- `its boss says run 3b8d needs it, for a reason only a newer release knows`: the boss is newer.

`proofkin worktrees` gives the same reasons.

With nothing to remove, it says
`Housekeeping would remove nothing now (a dry run: nothing is removed).` When the running
agent doesn't answer, a dry run lists anyway, saying that what its resumable plan steps use
may be listed too. `--dry-run` goes only with `--clean`.

## On the Peers list

Each agent tells its peers its footprint and its last pass, as numbers only: never paths,
branch names or session ids. They go with its machine's readings, so your own peers get them,
and another person's peer only once you share this machine's readings with it
([Another person's peers](internet-p2p.md#another-persons-peers)). An agent measures its
footprint after each pass and every 10 minutes between them, and tells its peers when it
changed.

On the boss, each peer's **Details** on the **Connected peers** card show them, under its
machine line:

```text
Footprint: 35 GiB · 3 worktrees (2 GiB) · build caches (30 GiB) · 14 task branches · 40 model session logs (3 GiB)
Last cleanup 10:15: removed 2 model session logs and 1 task branch (1 GiB freed)
```

- **Footprint** gives what the peer's work takes in all, then each part, in the units
  `proofkin worktrees` uses. Its tooltip says what it counts and when the peer measured it.
- **Last cleanup** says when the peer's last pass ran and what it removed, then the build
  trees past their cap it left for their worktrees' next task
  (`; 2 build trees past their cap are cleared before their worktrees' next task`). When the
  pass couldn't remove or look at something, the line ends in amber with how many, and where
  to read why:
  `; 3 couldn't be removed or looked at. On its machine, proofkin worktrees --profile <its profile> says why.`
- Before a peer's first pass, it says `No cleanup yet: it cleans up hourly and when a task ends`.
- A peer on an older release, or one that doesn't share its machine's readings with this
  agent, shows neither line.
- The machine line's tooltip also says what the peer's model session logs take
  (`model session logs take 3 GiB`), beside its worktrees, and `/peers` says it on its
  `Resources:` line (`model session logs: 3 GiB`).

The boss isn't on its own list: for its footprint, run `proofkin worktrees --profile boss` on
its machine.

`GET /api/state` gives the same for each peer, as `housekeeping`: `at`, when the peer measured
its footprint (Unix seconds); `footprint`, with `worktrees`, `worktree_bytes`,
`build_cache_bytes`, `task_branches`, `session_logs` and `session_log_bytes`; and
`last_cleanup`, missing before its first pass, with its `at`, a `count` and `bytes` for each
of `session_logs`, `task_branches` (whose bytes are 0), `idle_caches` and `build_trees`, then
`deferred` (the build trees left for their worktrees' next task) and `failed`. It is `null`
for a peer that reports none.
