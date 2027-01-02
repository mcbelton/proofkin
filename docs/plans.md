# Plans

## Squads and plans

A boss (a person, or itself a digital worker) groups peers into **squads** and runs
**plans**: steps that run on a named peer or on any member of a squad, in dependency
order, in parallel where possible.

```powershell
proofkin squad create qa --member alice,tester --profile boss
proofkin squad list --profile boss
proofkin squad remove qa --profile boss
```

`squad create` and `squad remove` reach the profile's running agent within seconds, as a squad
saved in the web UI does: its page, plan checks, placement and topic sharing use the change. The
command says so. If no agent runs, the change applies at its next start; if the running agent
doesn't confirm it (one from before this did), restart it to apply it.

A plan is a text file with one step per line (`//` starts a comment):

```text
// id [after a,b] @peer[:folder] | #squad[:folder] [using provider] prompt
api @alice:repo Summarize the public API of src/agent.rs
tests after api #qa:repo using claude Write test ideas for this API
docs after api #any:repo Update the API section of the README
report after api,tests @helper Write a one-paragraph status report
```

- `@peer` runs on that peer; `#squad` picks an online member that serves the provider and
  shares the folder. **Squads are read live:** a running plan reads its owner's
  `squads.json` each time it places a step, `or #squad` fallbacks included, so a member you
  add mid-run takes the plan's next steps, and one you remove takes no new ones. Without the
  file, the plan keeps the squads it started with; while the file doesn't parse, the last
  good read. A team run, with no owner profile, keeps the squads it started with. It
  compares **machines first**: tasks running across their peers,
  plus checks waiting for a shared check slot and your pending tasks sent to any peer on
  that machine. The pending tasks count as soon as they are sent, before another machine
  report arrives. Among equally loaded machines it compares the members' own tasks: what
  each peer runs or queues for others, plus your own tasks waiting on it. If a peer
  doesn't report its machine, its own task count stands in for machine load.
  `:folder` defaults to `data` and `using` to `copilot`.
  A member that runs no providers (an agent that only delegates) never gets a squad's
  steps, except team steps when a folder it shares has a team plan; sign-offs
  (`approve`) need a person (`@name` or `@me`), not a squad (`#any` included).
- A squad, including `#any`, skips peers paused by you or by their owners and says why.
  If nobody can take the step because of a pause, it waits. A step for a named `@peer`
  waits for that peer to resume rather than sending new work. You can cancel the waiting
  run or use **Resume…** to move an unfinished step where the plan permits, reusing finished
  steps. Automatic resumes also wait for paused peers. **Run task** and `/delegate` tell
  you why when the requested peer is paused.
- A squad, including `#any`, also skips a peer that can't run the step's model now: its
  provider refused the model when a step's session started there (Copilot's
  `Model "claude-opus-5.5" is not available`, or `400 The requested model is not supported`),
  in the last 30 minutes (`proofkin plans model-refusal <minutes> --profile boss` changes
  this), or its model list lacks the model or is empty (a peer whose list the boss never read
  isn't skipped). Such a refusal uses up no attempt and isn't the model's failure, even for a
  step with one attempt: the step moves at once to a member that can run the model, a step
  pinned with `or #squad` goes to its squad, and one pinned without waits for its peer, with
  the reason on its card, until the 30 minutes end. With no member that can run the model,
  the step waits. The step's progress names each peer skipped
  (`w1 skipped: Copilot refused claude-opus-5.5 at 09:05`), and while the refusal lasts its
  card adds the line when its progress doesn't say it already
  (`skipped w1: Copilot refused claude-opus-5.5 at 09:05`). The boss asks the peer to list its
  models again, and its **Peers** card warns of the refusal (the model, since when, the
  provider's words and what to check) until the peer runs that model again
  ([A peer whose provider refuses the model](troubleshooting.md#a-peer-whose-provider-refuses-the-model)).
- <a id="plan-powershell"></a>A Copilot step whose model gets a shell (full access in its folder,
  and not `access=read`), or a pull request step whose rounds run on Copilot there, never goes to
  a Windows peer that reports no PowerShell 7 that starts in the sandbox (issue #4895); Claude's
  and Codex's do. Nor is a peer passed over that has no sandbox, or whose check in the sandbox got
  no answer while its machine has one. A squad step goes to another member
  (`w1 skipped: it has no PowerShell 7 that starts in the sandbox`), also when the peer refused
  it for that, which uses up no attempt; a step pinned with `or #squad` goes to its squad. With
  no member that has one, or pinned without a fallback, it waits, its card giving the command to
  run on that machine or saying that Proofkin is bringing it there. It goes once that worker's
  check in the sandbox finds one, without a restart. A peer that doesn't share its machine's
  readings with this boss still says this of itself. One that reports nothing, as an older
  release, is sent steps as before. **Run task** on **Auto** and `/delegate` without a name
  prefer a peer that has one.
- Peers using the same Proofkin home share the check slots and a random machine ID kept
  in `machine-id` there; the ID is never a host name or address. The web UI's **Peers**
  list and `/peers` show which connected peers share a machine and its running tasks,
  checks using slots, and checks waiting for slots. When machine load changes which peer
  would have been picked by task count alone, the step's progress says why. An agent in WSL
  keeps a Proofkin home of its own, and so a machine ID of its own, but a boss counts it on its
  Windows host's machine once the host's agents confirm it ([WSL and its
  host](wsl-host.md)).
  The machine report also gives the machine's resources, as numbers only (never paths or
  host names): its logical processors and their use over the last minute, total and
  available memory, free and total space on the volume of the Proofkin home and on each
  other volume holding the agent's worktrees, how much its worktrees take with their
  build caches, and how much the model's session logs of its profile take (each measured at
  most every 10 minutes). The **Peers** list shows them short on
  the machine line, for example `8 processors, 35% busy · 6 GiB of 16 GiB memory available
  · 30 GiB of 100 GiB disk free` (the volume with the least free space), with every volume
  in its tooltip; `/peers` prints them on a `Resources:` line. An agent from before this
  report shows **resources not reported**. Under the machine line, a peer's **Details** show
  what its work keeps on disk and its last cleanup, as it last measured them, for example
  `Footprint: 35 GiB · 3 worktrees (2 GiB) · build caches (30 GiB) · 14 task branches · 40
  model session logs (3 GiB)` and `Last cleanup 10:15: removed 2 model session logs and 1
  task branch (1 GiB freed)` ([Housekeeping](housekeeping.md#on-the-peers-list)).
- **Squads and `#any` place steps by machine headroom.** After the rules above (how busy,
  then check history), a squad or `#any` step prefers the member whose machine has clearly
  more room: the scarcest of its available memory, free disk and idle processors, as a share
  (machines within 10 points of each other count as equal, and older agents' as unknown),
  and its
  progress says so (*on worker: its machine has more room than w2's …*). It skips a member
  whose machine is under its memory or disk floor (see
  [Resource floors](accounts-and-profiles.md#resource-floors) in accounts and profiles) while
  another member can run it, and says
  why: *on w1: belton-devbox2 skipped: 6 GiB free disk, under its 10 GiB floor*. It also
  skips a member whose machine runs as many tasks as its task budget allows (see
  [A task budget for the machine](accounts-and-profiles.md#machine-task-budget) in accounts
  and profiles), and
  every other member on that machine, while a member on
  another machine can run it, even when that machine is the least busy: *on devbox: office
  skipped: its machine has no free slot (1 of 1 in use)*. While every member's machine is at
  its budget, this leaves none out, and the step waits for a free slot where it goes.
- **The boss's own machine comes last.** A squad or `#any` step keeps off the boss's own
  machine (the same machine ID), so that machine keeps its room for the boss, and with
  [work kept off it](#work-off) doesn't go there. Otherwise it goes to an agent there only
  when no member elsewhere can run it, or when none elsewhere can start it now (a free task
  slot, and its machine under its task budget) and one there can, its card saying why: *on
  w1 (the boss's machine): no member elsewhere has a free slot (w2 2 of 2, worker3's machine
  3 of 3)*. That agent must also have its machine above its floors, its folder free and the
  tools the step's checks need. When no member can start it now, it goes to a member
  elsewhere. A step that checks another step's work goes there rather than to the member
  that did that work (below).
- <a id="work-off"></a>**Keep work off this machine.** `proofkin machine work off --profile
  boss` (or **Keep work off this machine** in the web UI's **Settings**, under the agent's
  settings) makes it strict: no squad, `#any` or fallback step goes to an agent on the
  boss's own machine, even when no other member can run it. Such a step waits, and its
  progress says why: *waiting: work is kept off this machine (w1 is on it) and no member
  of #any elsewhere can run it; proofkin machine work on lets it run here*. A step that
  checks another step's work waits too, instead of going back to the member that did that
  work, when the only other members that can run it are on that machine; its card says
  whom it waits for (below). A step that names a peer on that machine (`@w1`) still runs
  there. So does a pull request step whose branch is on that machine, on the agent that holds
  it, CI fix rounds included, because no other member can open its pull request. Its card
  says so: *runs here though work is kept off this machine: its branch is here*. Once the
  pull request is open and the step is sent again in its run, such as after its timeout, a
  member of its squad elsewhere that can take the pull request over gets it first. A resumed
  run goes back to the agent that followed the pull request. [Fix main
  first](fix-main-first.md) places its steps off that machine too, unless no other member can
  run them, and then its plan's card says why. `proofkin machine work on` (the default) lets
  work run there again, and waiting steps go on at once.
- **A step held back by its machine moves.** A squad or `#any` step that has waited 30
  minutes on its worker for memory, disk space, the processors or a free task slot on that
  machine moves to another member that can run it now, on another machine that isn't under
  a floor or at its task budget, as a turned-down step moves (its card says **moved here**:
  *it waited 30 minutes for its machine: waiting for memory: …*).
  One waiting for a free task slot on that machine moves as soon as a member on another
  machine can start it now (below). If no other member can take it, it keeps waiting where
  it is. A step on a named `@peer` keeps waiting there, and its progress says why, unless it
  has a [fallback](#plan-move) or you move it.
- <a id="squad-folders"></a>**Squad steps start where their folder can start them now.**
  Each peer reports each folder's task limit (`share tasks`) and how many editing tasks it
  runs or queues; an older peer that reports neither counts as one task at a time per
  folder. A squad or `#any` step that edits a folder goes only to a member whose folder
  can start it now: a member whose folder runs as many tasks as it may is skipped while
  another's is free, and the card says why (*on w2: w1 skipped: plan 402's build is using
  its proofkin folder*). If no member's folder is free, the step waits at the boss, its
  card saying *waiting for a free proofkin folder on #devboxes (6 busy)*, and goes to the
  first member that frees up, in its turn ([plan priority](#plan-priority)).
- **A step sent to a member doesn't run until its model starts.** Until then its card and
  `progress` say what it waits for, not **Running**: *sent to worker3: waiting for it to
  start*, or, queued there for its folder, *waiting for worker3's proofkin folder: plan
  402's build is using it (next in line)*. Queued there behind other work (for a free slot,
  its machine's task budget or its folder), it moves as soon as another member can start it
  now, as a pull request step's round does (below). It goes to one of the members that can,
  picked as for any squad step (above), and its card says **moved here** and why (*moved
  here: worker3: waiting for a free slot on worker3 (next in line); on w1 (the boss's
  machine): no member elsewhere has a free slot (worker3 2 of 2 and 1 queued)*). While none
  can, it stays queued. A check never moves to the member that did the work it checks, and
  no step moves to a member whose tools fail its checks while its own member's pass them, nor,
  queued for its machine's task budget, to another agent on that machine, whatever that agent
  last reported, nor to an agent on a machine that another member there last reported at its
  budget.
  It also moves when its member leaves the squad (*moved here: worker3: it left #devboxes*).
  **Squad work queued while every member that could take it is full** can wake the Dev Box
  of a member of the squad that is away, if its owner turned that on
  ([more](internet-p2p.md#waking-a-members-dev-box)): the card adds *waking worker4's Dev Box `box-1`
  (starting…)*.
  **A queued step leaves a peer that disconnects:** when its member's connection drops
  before its model starts, it moves at once to another connected member that can run it,
  even one that can't start it now (*moved here: worker3: its connection dropped before the
  step started there*); while none can, it waits for its member as before. A step whose
  model has started stays, as before: the boss waits up to 900 s (15 minutes of awake time,
  added up over its member's drops until the member stays back that long) for its member to
  come back. A member back without the step (its agent restarted) gets it again once, or, if
  it can't take it any more, the step moves to another member at once
  ([more](internet-p2p.md#plan-step-reconnect)). Steps on a named `@peer` (but see [a pinned step follows
  its squad](#plan-move)), pull request steps and **Move to…** keep working as before,
  though a pull request step moves for a round its peer can't start (below).
- **A long step isn't started just before a member's usual absence.** The boss learns when
  each peer is usually away from when it saw it connect and go away (a drop shorter than the
  disconnect grace doesn't count, and an allowlisted peer that hasn't connected 2 minutes
  after the boss starts is away from then), counting only the times the boss was up
  itself, so a restart while a peer sleeps doesn't make that night look present. It keeps
  it current as the history grows: from the last 14 days, a time when the peer was away on
  at least 3 days and 70% of the days watched, lasting 30 minutes to 20 hours, is a usual
  absence (*away 00:20–06:00 daily*). The agent keeps 21 days of it in the profile's
  `peer-presence.json`, with when it was up and an outage still going on when it stopped.
  It expects a step to take 30 minutes for its model, at most its `timeout=`, plus the usual
  time of its checks on that member (the median of its last 5 passing runs), which its
  timeout doesn't cap ([check time and timeouts](check-time.md)). It doesn't start a
  squad step on a member whose next usual absence starts before the step should end, or has
  started, if another member can run it: the step goes to that member, even one it has to
  wait for; its card says why (*on w2: w1 skipped: it is usually away 00:20–06:00 (6 of the
  last 7 days), which starts in 50 min, and this step should take about 1 h 10 min*). If
  no other member can, it starts there as before. Only daily absences are
  learned, and a step pinned to a peer isn't moved before its peer's absence. The **Peers**
  pane says when each peer is usually away (*usually away 00:20–06:00 daily*, its tooltip
  how often and when next), and so do its **Details** on the allowlist in Settings. Once a step's
  member reports its own progress, its card in Tasks and on the plan graph still says why
  the boss sent it there: moved off a member that dropped or stayed away, a member skipped
  before its usual absence, or run again with more time. See
  [docs/usual-absences.md](usual-absences.md).
- **A pull request step moves for a round its peer can't start.** Once its pull request is
  open, a pull request step on a squad (`#any` included) runs its CI-fix, review and
  conflict rounds on the peer holding its branch. When that peer can't start one, because
  its task slots or its machine's task budget are full or its machine is under its memory
  or disk floor, the round queues there, and the step's card names it (*CI fix 1 of 3:
  waiting for a free slot on w1 (next in line)*). The boss then moves the step to another
  member of its squad that can take its pull request over and start the round now, chosen
  as for any squad step (above). That member follows the pull request as after
  [**Move to…**](#plan-move-running): the peer the step leaves drops the queued round, and
  the member takes the same pull request over and starts the round at once. The boss looks
  as soon as the round queues, and again while it waits. A move keeps the pull request, its
  review threads, its rounds count and its timeout, and the step stays on its squad, so a
  later round can move again. If you move it yourself (**Move to…**) before it gets there, it
  goes where you moved it. Its card, its result and the run's record say where it moved
  and why (*moved to w3: w1 had no free slot for its CI-fix round (2 of 2 in use)*). While
  no other member can start the round, it stays queued, and the step's card and, while the
  run goes on, `proofkin runs show` say where it waits and why no other member can take it:
  *its CI-fix round waits on w1: no other member of #devboxes can start it now: w2 is paused
  by its owner; w3 has no free slot (2 of 2 in use)*. It waits there for the first free slot,
  and the boss sends no task and stops none meanwhile. When the round waits for its machine's
  task budget, no other agent on that machine (the same machine ID) can take it either,
  whatever that agent last reported (*w2 is on w1's machine, which has no free slot (1 of 1 in
  use)*), and no agent takes it whose machine another member there last reported at its budget
  (*w2's machine has no free slot (1 of 1 in use)*). A round that moved off a member doesn't
  move back to it within 5 minutes, so it doesn't go back and forth: it goes to another member
  that can start it now, or waits where it is, its card saying why (*it moved off w1 1 minute
  ago and doesn't go back within 5 minutes*). It goes back sooner only when that member is the
  only one besides the round's peer that isn't paused and can take its pull request over. A
  step pinned to a peer (`pr @peer:folder`) or
  moved to one never moves this way, nor does a round that waits for its folder or whose
  model has started, until the round ends: a try of it that its machine or GitHub's
  connection stopped waits to try again on the same peer, with the work it kept. A round
  whose model provider's sign-in failed there does move, with what it changed, and waits there
  while no other member can take it
  ([more](pull-request-steps.md#round-sign-in-failed)).
- **The plan check counts a machine's task budget.** When steps that can run at once all
  land on one machine's agents (named `@peer` steps, or squad steps whose only able members
  share a machine) and they outnumber its task budget (`PROOFKIN_MACHINE_TASKS` or
  `--machine-tasks`, else the sum of its agents' slots), it warns: *steps a, b, c can run at
  once on one machine (w1, w2), more than its task budget of 2: the others wait there for a
  free slot*. It's a warning: the plan runs, the extra steps wait.
- <a id="plan-systems"></a>**The plan check counts the systems squads run.** Each peer's hello
  tells the operating system it runs on (`linux`, `windows` or `macos`; older peers tell
  none). The boss keeps the last one each allowlisted peer told in its allowlist, so it knows
  it while the peer is offline and after a restart, and forgets it when you remove the peer. A
  step that asks for runs on a system gets a warning when it is drafted, checked and started
  if no member of its squad (or the peer it names) runs it: *it asks for runs on Linux, and no
  member of #devboxes runs Linux: w1 and w2 run Windows*. A step asks with `os=linux` (or
  `windows`, `macos`; a list such as `os=linux,windows`), or with a clear request in its text
  (issue #2332): an instruction to run, test, build, check or reproduce there, as in *then run
  200-run loops on Linux and Windows*, *On macOS, run the e2e tests* or *the new test must run
  on Windows*, or a run passing there that the step waits for or must make true, as in *once
  the loops pass on Linux* or *the tests must pass on Windows*. A system only mentioned asks
  for nothing: in a statement (*CI runs on Linux*, *fix the test that fails on Windows*), as
  what something is about (*the notes on Windows support*), in a sentence that says not to, or
  in backticks. Give `os=` when a step needs a system its words only name. A sign-off that
  asks for such runs is checked against the squads of the steps it runs after. A member whose
  system isn't known yet might run it, so there is no warning until every member's is known.
  It's a warning: the plan runs, and `os=` doesn't change where a step runs.
- <a id="plan-browser-tests"></a>**The plan check says when no worker runs a step's browser
  tests.** A step whose text says it changes a file of `ui/` or `e2e/`, or a folder there
  (`ui/app/`, `e2e/**`), gets a warning when none of the workers it can go to can run the folder's
  [`e2e` check](commands.md#end-to-end-ux-tests-e2e): *it changes ui/app.css, but no worker it
  can go to can run check e2e in folder 'app' (w1 and w2), so none runs its browser tests*. One
  squad member that can run it is enough, unless placement skips it for its model list (empty, or
  without the step's model or the member's default) or for its missing PowerShell 7 while another
  member can take the step. A pinned step is judged by its peer, or by its
  fallback squad while that peer isn't connected. The plan still runs. To have the tests run,
  the folder's owner gives it full access and the check, then you add `e2e` to the step's
  `verify=`. A step that already asks for `e2e` where the folder doesn't have it is refused, as
  for any missing check.
- **Work stays on managed machines.** A squad or `#any` step in the folder of a
  [work repository](work-repositories.md#what-makes-a-repository-a-work-repository), or
  one that carries Microsoft 365 content (`workiq=`, the results of a `@workiq` step, or work
  holding Microsoft 365 labels), skips a member whose machine is personal or not known to be
  company-managed, by what its hello last told the boss
  ([Company-managed machines](internet-p2p.md#company-managed-machines-and-work-repositories)), and says why:
  *on devbox2: belton-devbox-ai skipped: a personal machine; work repositories stay on managed
  machines*. It says *a machine not known to be managed* for an unknown one, and *Microsoft 365
  content stays on managed machines* for that content. While no online member of the squad on a
  managed machine can take it, it waits at the boss (*waiting for a member of #devs on a managed
  machine: …*). The plan check refuses a step pinned to such a member, with `or #squad` or
  without, and a squad step once none of its online members that can run it is on a managed
  machine (*belton-devbox-ai is a personal machine, and folder 'app' there is a work repository
  (it is on GitHub Enterprise, contoso.ghe.com): work repositories stay on managed machines. Pin
  the step to a member on a managed machine.*); a pinned step the check didn't see fails when it
  is sent, saying why (*belton-devbox-ai is a personal machine; work repositories stay on managed
  machines*). Steps in a personal repository's folder, or the data folder, go to every member as
  before, with no setting needed ([messages](troubleshooting.md#what-the-messages-mean)).
- **`#any`** is a squad that is built in: every peer on your allowlist, so a plan needs no
  squad set up, and a peer you allow later is in it at once. A step on `#any:folder` (or
  `#any`, for the `data` folder) goes where a step on a squad of all of them would: the
  least busy connected peer that can run it in that folder (its provider, folder, checks,
  access and MCP servers). It moves to another peer as squad steps do, and `timeout=`,
  **Run it again** on another place and the card saying which peer took it work as for any
  squad. The plan check says when no peer can run it, and why. `proofkin squad list` shows
  it first: `#any (built in): every peer on your allowlist (N)`.
- The name `any` is reserved: `proofkin squad create any` and the web UI's **New squad**
  refuse it (*any is built in: every peer on your allowlist*). A squad named `any` in a
  `squads.json` from before keeps working as written; the plan check warns that it hides
  the built-in one, so remove it (`proofkin squad remove any`) to use `#any`.
- <a id="plan-hourly-limit"></a>**Members' hourly limits.** A member runs at most its
  [hourly limit](internet-p2p.md#hourly-limit) of the boss's tasks in any hour. The boss keeps each
  member's limit, and how many of its tasks the member admitted in the last hour, from the
  member's reports, and between reports counts the tasks it sends there that the member
  doesn't refuse, a pull request step's CI-fix, review and conflict rounds once, as the
  member does. It sends no member a step the member would refuse for its limit:
  - A squad step (`#any` included) goes to a member with room, as it skips one with no free
    slot, and its card names the member it skipped and when that member frees a task (*on
    w2: w1 skipped: it reached its hourly limit (20 tasks): it frees one at 23:41*). While
    every member that could run it is at its limit, it waits at the boss (*waiting for an
    hourly limit on #devboxes: w1's hourly limit (20 tasks): it frees one at 23:41; w2's
    hourly limit (5 tasks): it frees one at 23:50*).
  - A step pinned to a peer, or a pull request step that needs the member holding its
    branch, waits at the boss for that member, its card saying when the member frees a task
    (*waiting for w1's hourly limit (20 tasks): it frees one at 23:41*). It starts once a task
    leaves the member's hour, and steps waiting this way start in the same order as when a
    slot frees. A pinned step with `or #squad` still moves to its squad after its
    `move-after=` minutes. A round of a pull request step the member counted already isn't
    held back, even after the boss restarted, as the member's reports name those steps. A
    member that restarted counts none of the boss's tasks from before, and the boss counts as
    it reports.
  - A refusal for the limit that still comes, say because its owner lowered it, or from a
    member on an older release that doesn't report it, is handled the same way: the step
    neither fails nor uses an attempt, and goes back to placement, which now knows the limit
    from the refusal.

  `lib::plan::placement::a_squad_step_skips_a_member_at_its_hourly_limit_and_a_pinned_step_waits_for_it`,
  `lib::plan::placement::a_pull_request_step_waits_for_its_branch_holders_hourly_limit` and
  `lib::plan::running::a_step_pinned_to_a_member_at_its_hourly_limit_waits_and_runs_when_it_frees`
  check the placement (claim HOURLY-QUOTA-PLACEMENT),
  `lib::agent::member_quotas::the_boss_counts_its_tasks_between_reports_and_a_counted_rounds_step_isnt_held_back`
  and `lib::agent::member_quotas::a_restarted_member_or_boss_holds_back_no_step_the_member_would_take`
  the counting (claim HOURLY-QUOTA-BOSS-KNOWS), and
  `lib::plan::running::a_quota_refusal_makes_a_step_wait_instead_of_failing` and
  `lib::agent::member_quotas::a_quota_refusal_gives_the_boss_the_quota_even_from_an_older_member`
  a refusal (claim HOURLY-QUOTA-REFUSAL-WAITS).
- If a squad member turns a step down (your tasks reached a [cap](internet-p2p.md#peer-usage) there, or it
  is stopping) or goes
  away for good, the step moves to another member that can take it, and its task says
  **moved here** and why. A step on a named `@peer` fails instead. When a member went away
  on purpose and no other can take the step, it waits at the boss for one
  ([A gone peer's steps](#plan-gone-peer)).
- **A member that stops hands on its work.** If the model stops on its last attempt or
  a check times out or hits a known machine failure, a squad step (including `#any`)
  can go once to another member that can run it. The next member starts with the patch
  of any work the first kept, merged onto the current repository if it has moved on,
  and is told why the first member stopped. The card says **handed on** and why. The
  run's report lists that stop, but the step's evidence comes from the member that
  took over. If there is no eligible member, the worker didn't report a stop, the
  checks ran and found problems in the work, or the step is on a named `@peer` or has
  already been handed on, it fails instead.
- **A step that checks another step's work goes to another member.** A step with `apply=X`
  checks X's work if it has no `issue=` or names the same issue as X. If it names an issue
  X does not, it builds new work instead. There's no same-peer warning, and a squad picks
  as usual, so the peer that did X can continue the work. A step that applies the work of
  several steps (`apply=a,b`, a [fan-in](evidence-driven-development.md#fan-in-steps)) builds on all of it and checks none.

  A check on a squad (`#any` included) goes to a member other than the peer that did X
  when another member can run it, even a busier one, so the check is independent. That
  comes before sparing the boss's own machine: the check goes first to such a member off
  that machine, and when the only such members are on it, to one of them rather than back
  to that peer, its card saying why (*on w1: worker skipped: it did impl, which this step
  checks*). With [work kept off that machine](#work-off) (`proofkin machine work off`), it
  never goes there: it waits at the boss for another member elsewhere, as a step waits for
  a [free folder](#squad-folders), its card saying whom it waits for (*waiting for a member
  other than worker, which did impl: work is kept off this machine (w1 is on it) and no
  other member of #dev elsewhere can run it; proofkin machine work on lets it run here*),
  and goes to the first that can take it. When it moves after a refusal, the next member
  isn't that peer either. When no member but that peer can run it at all, on the boss's
  machine or elsewhere, the check can't be independent: it runs on that peer, and its card
  and the run's record say so (*checked by the same peer that made the work (worker): no
  other member could run it*), as do the run's report (`runs show`) and, on a tracked run,
  its issue's comment. The plan check warns when a step checks its own work: when both
  steps name the same `@peer` (*step review checks the work of impl on the same peer
  (worker): name another peer, or use a squad*), or when only one member of the squad can
  run the step and it can make that work too (*… only worker in #dev can run it*). It's a
  warning, not an error: a plan may mean it.
- **Squads learn who finishes, with nothing to set up.** When a plan's squad step (`#any`
  included) has checks (`verify=`), the squad looks at the evidence runs you saved in the
  last 14 days (`runs\<id>\run.json`, failed steps included): for each member that can run
  the step, that member's runs of those checks in the step's folder. It picks:
  1. not a member whose most recent run of one of those checks **timed out** (it has no
     exit code: it ran past the runtime's 30-minute limit), while another member's didn't;
  2. the least busy of the rest, as above;
  3. of those equally busy, the one whose checks **typically take the least time**: the
     median, over its last 5 steps where those checks ran and passed, of the time they took
     in all. A member with no such run comes after those with one;
  4. then the first by name.

  A step without `verify=`, and a task you run on a squad on its own (**Run task**,
  `/delegate @#squad`), go by machine and peer load alone, then by name. When check
  history changes the pick, the step's progress also says why: *on worker:
  belton-devbox's last claims check timed out*, or *on worker: its claims checks take 4 min,
  worker3's 9 min*. A plan run reads the saved runs once, and again only when a step ends
  (then only the records that changed; one that doesn't parse is skipped); its own steps
  count as they end. Once a saved run says something, `proofkin squad list` ends with each
  member's typical check times by folder, as in `w1  in app: lint 3.1 s, test 4 min (last
  run timed out)`, and the web UI's **Settings › Peers and allowlist** shows the same in each
  peer's details, once for the peer (*Typical check times in app: …*).
- **Steps go where they should finish soonest.** When every member a squad step (`#any`
  included) could go to, after the rules above that leave members out (a timed-out check,
  a machine under a floor or at its task budget, a Rust toolchain or another tool that will
  fail, a full queue, the boss's own machine), reports its machine's resources and has a
  recent passing run of the step's checks in its folder, the boss forecasts each one from
  what it already knows, with no
  model call: a 5-minute allowance for the model for each round of tasks ahead of the step
  there (and its machine's task budget) and one for its own, then its checks' typical time
  there, stretched while they want more of its processors than are idle (as their measured
  processor time says). Its checks start no sooner than the heavy steps of the plan already
  running on that machine should end (a step whose checks typically take 5 minutes or more:
  what is left of its running check's usual time, else all of its checks' time). The step
  goes where it should finish soonest, and:
  - not where its checks' typical peak memory would leave less available than the
    machine's memory floor, or whose processors are past its CPU ceiling (90%, or the
    limit set with `proofkin agent limits --cpu-ceiling`, see **Limits per agent**), while
    another member has room;
  - for a heavy step, not on a machine already running one of the plan's heavy steps while
    another machine has room.

  Its progress says why when that isn't the least busy member first by name: *on
  belton-devbox-ai: 70% CPU free, claims usually 9 min there, expected to finish in 14 min,
  belton-devbox's in 20 min; belton-devbox skipped: 2 builds running on its machine*. The
  forecast only orders the members those rules and the owner's limits leave, and the
  worker's own admission still decides when the step starts. When one member has no
  telemetry (an older agent, or no run in that folder yet), members are ordered as above.
- `timeout=30m` (`s`, `m`, `h` or `d`, up to 7 days) cancels a step that runs longer, on
  every peer working on it; it fails with the reason, saying how long it ran and how long it
  had waited (*cancelled: it took longer than its timeout=1h: it ran 1 h and had waited
  50 min*). Only the time its task runs counts: the clock starts when its member starts the
  task. Like paused time and time the machine sleeps, the time the step waits at a member
  before its task starts doesn't count: for a free slot, its machine or a folder, or for its
  peer to upgrade or come back. The clock stops again if the step goes back to waiting
  (moved, or queued again after a refusal), and a step moved while it runs starts its clock
  again on the new member, counting only the time it runs there. Nor does the time its
  member says it merges its base branch in or resolves the conflicts that brought, up to as
  long as its timeout: its work brought up to date with the repository, or a pull request
  round merging main ([merge time and timeouts](merge-time.md)). Past that, the time it
  merges counts, so a merge that doesn't end can't hold its slot: a step runs at most twice
  its timeout, not counting its checks. The time its member runs the step's checks after its
  model (`verify=`, on each attempt) doesn't count either, and has no limit of the timeout's:
  the checks keep their own limits, so a step whose model finishes in time isn't cancelled
  while its checks run ([check time and timeouts](check-time.md)). Nor does the time a
  pull request step's pull request is ready while its merge is held (**Hold merge**,
  `merge=hold`, or **Hold all merges**): it counts as waited, so a hold longer than its
  timeout, overnight say, doesn't cancel the step ([Holding merges](#holding-merges)). Nor does
  the time a round of it waits for
  [its model provider's sign-in](pull-request-steps.md#round-sign-in-failed). If this
  agent restarts while the step runs, the step goes on at its peer with the clock it had, the
  time this agent was gone counted as what the step did when it went; a step that is moved or
  sent anew starts a new one. The time the peer says its machine slept is left out too, once,
  and a step whose peer was away isn't cancelled until the peer, back, has said how long it
  slept, or worked two and a half minutes more without saying so. A peer on an older release
  doesn't say it slept, so that time counts. Once
  its task runs, its card says how much of its timeout it has used (*Timeout: ran 52 min of
  its 1 h, not
  counting 25 min merging its base branch; checks 14 min, counted apart*), and while its
  member merges, whether this time counts. If its timeout still cancels it while it merges
  (it merged longer than its timeout, or a member on an older release doesn't say when it
  merges) or while it runs its checks (a member that doesn't say so, only its words show
  it), the boss runs it again by itself, once, with twice the timeout it ran with, at most
  7 days. Work
  the boss does itself (a sign-off, a `@workiq` step, a pull request it follows) counts
  from its start. To give a step its timeout cancelled more time, resume it with a new
  timeout ([resuming a run](#run-resume)).
- The plan check warns, but still lets you run the plan, if a step's `timeout=` or its
  model's default timeout is below the 90th percentile (p90) for its role in that folder.
  It compares code, docs, review, join and ship steps separately, using the last 40 passing
  steps per role across all members. With fewer than 10 passes it gives no warning. This
  applies to both handwritten and drafted plans, including steps assigned to a squad.
<a id="plan-silent-model"></a>
- **A running step's model is watched for silence** (#4360), so a model session that froze,
  after its machine hibernated say, doesn't hold the step, its peer's upgrade and the steps
  after it until the timeout:
  - **25 minutes without an event ends a Copilot attempt**, and it counts as a try: the next
    one starts, its card saying why (*no activity for 25 min: the model session stopped
    answering; attempt 2 of 3 starts*). On its last attempt the step fails with that reason. A
    Copilot CLI that doesn't answer when told to stop the session is replaced for the next
    attempt. So is one that answers nothing for a minute before the model started, which ends
    that attempt. Claude and Codex report no events, so this limit doesn't apply to them.
  - **Silence counts only while the model could be silent.** The time the machine sleeps
    doesn't count. Nor does a tool call in flight: for one with a timeout of its own, such as
    `run_check`, silence counts from that timeout plus 20 minutes, not counting its wait for a
    check slot, so a call inside its timeout isn't cut short. A tool call with no timeout of
    its own, such as a long build or test command, is never cut short for silence: only the
    step's `timeout=` bounds it.
  - **A peer that slept probes its running sessions**, of any provider. Once its machine wakes
    from sleep or hibernation, the peer asks each running model session for a sign of life,
    without a prompt. One that answers within 30 seconds goes on. One that doesn't is stopped,
    and its attempt starts over from the work it left, once per attempt without using a try
    (*the machine slept and the model session didn't answer; attempt 1 of 3 goes on in a new
    session*). A second freeze in the same attempt, found by a probe or by the 25 minutes of
    silence, uses one. A Claude or Codex session that doesn't stop within 30 seconds of being
    told to is ended with the process that runs the peer's Claude and Codex sessions, so it
    can't write beside the next attempt. The other tasks running there lose their session too,
    and that try fails.
  - **One timeout clock.** The `timeout=` counts from the first start of the step's task on its
    peer, leaving out the time the peer's machine slept, whatever the step did then: its model
    or its checks ran, or its pull request waited. A restart of the boss, which sends the
    running step again to its peer, doesn't start it over, and nor does starting over after a
    failed probe. A move does, and so does **Restart attempt**. If the peer restarted along
    with the boss and came back without the task, as when they share a machine that was off,
    the task starts from the beginning there, with its whole timeout.
  - **Restart attempt** on a running step's card, shown after 10 minutes without activity
    (counted as above), [starts the step again on the same peer](#plan-restart-running),
    dropping what its attempt hadn't committed. Use it, or **Move to…**, before the 25 minutes
    pass.
- A step starts when the steps it waits for (`after`) are done, and gets what each was asked
  (up to 1,000 characters) and its result (up to 8,000 characters) ahead of its prompt.
  Steps without dependencies run at once. A step that needs the work of several of them
  names each in `apply=a,b`: a [fan-in](evidence-driven-development.md#fan-in-steps), which joins their work in one branch.
  - **With `after` only, a step gets the result, not the work.** The result still names the
    commit and branch the earlier step made, as the task may ask about them.
  - **With `apply=`, the work is in the step's folder before its model starts** (#5016), and so
    is the work it was built on. Proofkin brings it there as a patch, so nothing has to look up
    the original commits and branches, which are on other machines. The prompt says so, and
    these results leave out the lines that name their commit and branch. The run's report and
    its signed evidence keep them. If a step was done again after the applied work was built
    on it (a sign-off asked for changes, say), the folder has its earlier version, so its
    result still names its commit and branch.
- If a step fails, the steps that depend on it are **skipped**; independent steps still run.
  Unknown steps, duplicate ids and dependency cycles are rejected before anything runs.
- A delegated task uses the peer's allowlist, folder grants, hourly limit, access level
  and audit log. Squads live only in the boss's profile
  (`squads.json`); members just see tasks from the boss.
- `NAME [after STEPS] online @peer`, `NAME [after STEPS] pause @peer`, and
  `NAME [after STEPS] offline @peer [now]` change one peer's availability. These steps take
  no folder, options or task text. The boss sends a control request, not a task, and signs
  its outcome. The peer must let the boss control it, unless it's the boss's own digital
  worker. A task waiting for a peer paused or taken offline by a plan continues once the
  peer is brought back online, by a later step or by a person.
- With a [tracker](lifecycle.md#tracked-work) linked, each run is a GitHub issue and each step a
  sub-issue on your project's board, which follows the run: `track: #12` works on issue 12,
  `issue=#15` makes a step work on issue 15, and `track: off` leaves a run untracked.
- `workiq=all` or `workiq=email,files` makes a step search your Microsoft 365 first; see
  [Microsoft 365 search in a step](#microsoft-365-search-in-a-step-workiq).

Run it with `/plan plan.txt`, or in the web UI's **Plan** mode. The web UI shows the plan as
one card: a bar of its steps (done, running, failed), the steps in the order they can run
(a line joins each step to those that wait for it), and each step as a task that waits, runs,
finishes or is skipped. **Cancel plan** asks first, listing the running steps and their peers and
the pull requests it leaves open. You can give a [reason](plan-view-data.md#cancelling-a-plan)
in the dialog or with `/cancel <n> [why]` at the terminal (see `/tasks`). The cancelled run
is saved under `runs/`: steps that ended keep their results, signed evidence and patches.
Unfinished steps are marked **cancelled**, with who cancelled and why.

<a id="plan-resume"></a>

**A plan run goes on after its agent restarts.** The web UI keeps each plan run in the
profile (`runs-in-progress\`) as its steps are sent and end: the steps that ended, with
their results and patches, and each step's task exactly as it was sent, with its id. When
the agent starts again, the run goes on as the same run, once its peers have connected
again (it waits up to 30 seconds for them):

- A step that ended before keeps its result; it isn't run or reported again.
- A step that was running is waited for again: the same request goes to its peer, which
  goes on with the task if it is still running it, or sends the result it kept if it
  finished while the agent was away. The step only runs again if the peer has neither
  (for example, because the peer itself restarted). The agent waits up to 15 minutes of
  awake time for that peer; after that the step fails (a squad step can move to another
  member).
- A sign-off is asked again under the same request, without duplicating an approval
  that's still open. One its approver on another agent answered while the agent was away
  isn't asked of them again: their agent keeps the answer for 24 hours and gives it to the
  request asked again. Remote approval requests still use the ordinary task grace.
- A pull request step's peer reviews are asked for again, but a peer doesn't review the
  same head twice: asked again, its agent gives the review it is running or posted (kept
  for 24 hours), and nothing more goes on GitHub.
- The steps after them run as usual, the run's issues on GitHub are the ones it had, those
  its steps got after it started included (nothing is made again; the step issues GitHub's
  limit still held back are made once it allows), and the run is saved once, when it ends.

So a web UI plan's remote steps aren't cancelled when the agent stops: its peers keep
working for up to 24 hours without it, and keep their results for 24 hours after finishing.
The restarted agent has two minutes (120 s) after reconnecting to ask for its running steps
again. Its runs can take longer than that to go on, so as it starts, the web UI reads from
`runs-in-progress\` the steps its kept runs still wait for at peers, and as the agent
connects to each peer, it names the ones that run there before any is sent again:

- A peer keeps each step named this way past the 120 s grace until the run sends it again,
  up to 30 minutes from that connection. A named step no run sends again by then is
  stopped, so it doesn't run forever.
- A step no kept run names is still stopped after the 120 s grace with **stopped: boss no
  longer waits for it**.
- A kept run that doesn't go on after the restart, or ends before it sent a step again, lets
  go of its named steps: each one's peer is told to stop it.
- A peer on an older release ignores the names and keeps the 120 s grace.

A kept step can still come back **stopped: boss no longer waits for it**: its peer is on an
older release, or its 30 minutes ran out. If that answer comes in the first 20 minutes after
the agent started, it is a machine reason, not the step's own failure. The run sends the
step again as new work, and a pull request step goes on with the pull request it followed.
It is resumed automatically, so neither its plan nor the plans waiting for it wait for a
person. After those 20 minutes, the step fails as before. For each step its run waited for
at a peer, the step's card in **Tasks** and on [the plan graph](#the-plan-graph) says what
became of it, and so does the feed (`Plan run <run>: step <step> ...`):

| What became of it | Its card | The feed |
| --- | --- | --- |
| Its run sent it again to its peer | *Sent again to w2 after the restart* | `sent again to w2 after the restart` |
| Its peer had stopped it, and it went again as new work | A **Resumed automatically** badge: *w2 had stopped it with “no longer waits for it” before the restarted run sent it again, so it is sent again as new work, for machine reasons, not as a failure* | `w2 had stopped it before the restarted run sent it again: it is sent again as new work, for machine reasons`, which the step's note says too |
| Its run ended before it sent the step again | A warning: *Not sent again to w2 after the restart: its run had ended first, and w2 is told to stop it* | A warning with the same words |
| Its run doesn't go on after the restart | A warning: *Not sent again to w2 after the restart: its run doesn't go on after the restart, and w2 is told to stop it* | A warning with the same words, after `Plan run <run> doesn't go on after the restart: <why>` |

If a step still stops this way, see
[A step stopped with "no longer waits for it"](troubleshooting.md#a-step-stopped-with-no-longer-waits-for-it).
Task ids go on after a restart (`next-task-id`), so a peer never takes a new task for one it
is still running. An explicitly cancelled run isn't restarted automatically; resume it from
its saved record instead. Leaving the terminal prompt cancels and saves any `/plan` run
still going.

<a id="plan-pause"></a>

**A running plan, or one of its steps, can be paused.** In the web UI, **Pause plan** on
its card in **Tasks** or in the [Plans view](#the-plans-view); on the terminal, with the
agent's web UI running:

```powershell
proofkin plan pause 12 --profile boss                # the whole plan
proofkin plan pause 12 --step review --profile boss  # one step
proofkin plan resume 12 --profile boss               # or --step review
```

- **A paused plan** starts no step that hasn't started. One queued at its peer is taken back
  once the peer confirms that it never started, and sent again once the plan goes on; one that
  had started by then finishes, as does one at a peer whose hello doesn't say
  `"withdraws": true` (an older release). Steps already running finish
  (stop one with its own **Stop step**). A pull request step makes no review, conflict or CI
  round and doesn't merge: a round in progress stops at once, as for **Pause step** below. It
  still follows the pull request, and goes on with its rounds once resumed. So **Pause plan**
  stays on the card while a pull request step runs, even with no step left to start; with only
  other steps running, it would hold nothing, and isn't there
  ([#5226](https://github.com/mcbelton/proofkin/issues/5226)).
  Its card says **Paused**, who paused it, where the pause came from if the
  agent recorded it, and when ("Paused by you, from the web UI · 10:52 PM"). It offers
  **Resume plan**, which goes on where the plan left off: the waiting steps start once
  their dependencies allow. A paused step's card says the same about its own pause.
- **A paused step**: **Hold step** on a waiting step keeps it from starting; the rest of
  the plan goes on, but the steps after it wait. **Stop step** stops a running step (its
  peer is told to stop, as for **Cancel**); its chip and card say **Paused**. A step that
  makes Microsoft 365 changes (`@workiq apply=`) finishes those it is making. **Pause
  step** on a running pull request step pauses its rounds, as for a paused plan. A round
  in progress stops at once: its peer drops it, with its model and checks and what it
  changed and hadn't committed, and its card says which round it stopped. While a round
  runs, **Pause step** asks first and names the round.
  **Resume step** starts a held or stopped step again, alone, reusing the plan's finished
  work as resuming a stopped run does; a pull request step goes on with a new round.
- Pauses are kept with the run (`paused` in `runs-in-progress\<plan>.json`), so a paused
  plan or step stays paused when the agent restarts. Paused time doesn't count toward a
  step's `timeout=`, and nothing resumes a pause by itself: not the boss's
  [automatic resumes](#what-the-boss-does-by-itself), which only resume ended runs. The
  run's [plan record](lifecycle.md#tracked-work) says *paused by* who and since when, and names the
  paused steps.
- **Records** (#4359). Each pause and resume that takes effect, of a plan or of a step, writes
  one line in the activity and one in the [audit log](commands.md#audit-log), as a merge hold
  does, with what it held and where the request came from: `Paused plan 12 (from the CLI): no
  step starts until you resume it.` A refused one, such as a pause of what is already paused,
  writes neither. The source is the web UI, with its page when it names one (Tasks or Lead),
  the CLI, the API, a lead session by its title, or an Idea by its ID (`from idea-3`) when
  pausing or resuming the Idea takes its running plan along. Another GitHub account you
  [let use the web UI](web-ui.md) is named too: `Paused plan 12 (by peer bob, from the web UI)`.
  Each is kept with the run (`paused.unaudited_pauses`) until it is in the audit log: if the
  agent stops in between, its next start writes both lines, the audit log's only once. If the
  audit log can't be written, the activity warns so, and the agent tries again at the run's
  next pause or resume, when the run ends and at the agent's next start.
- The web UI does it with `POST /api/plans/{id}/pause` and `POST /api/plans/{id}/resume`
  for the plan, and `POST /api/plans/{id}/steps/{step}/pause` and `.../resume` for a step
  (`id` is the plan's task number). Each answers `{"message": …}`, 404 for a plan not
  running here or an unknown step, and 409 when it is already so, the step has ended, or the
  plan has nothing to pause: no step left to start and no pull request step running.
  Each step's task (`GET /api/state`, `tasks`) shows `paused`: `plan` and `step`, each
  with who paused it (`by`), when (`at_ms`) and, in words, where that came from (`from`,
  such as `from the web UI, Tasks page` or `from the CLI`). A lead session's pause has no
  `from`, since `by` names the session, and neither has one kept from before Proofkin recorded
  it. `by` is `you` for a tab signed in on this computer or with your own GitHub account,
  `peer LOGIN` for another GitHub account you allow, and `a token` for a request with the
  agent's own link, which the CLI uses too.
- A request with a session, as a signed-in browser tab has, is recorded as the web UI's,
  whatever header it sends. It can name its page in the body, `{"page": "tasks"}` or
  `{"page": "lead"}`. A request with the agent's own link is the CLI's with the header
  `X-Proofkin-From: cli`, which `proofkin plan pause|resume` sends, and any other is the API's;
  a page it names is ignored. The source is what the request says, not proof of it: a script
  with the agent's link can get a session, or send that header, too.

<a id="plans-that-wait-and-plans-that-touch-the-same-files"></a>

**A plan can wait for an issue or another plan.** Plans that must run in order don't
need a script that polls GitHub: give the later one `wait:` lines (several if it waits
for several things):

```text
wait: #1037
wait: plan 187
fix @alice:app verify=test Build the settings form on the new page
```

- `wait: #N` (or `wait: owner/repo#N`) holds the whole plan until that issue is closed as
  completed, or that pull request is merged. The issue must be in the plans' tracker
  repository (`tracker:`, or the profile's tracker link); the boss asks GitHub again
  every minute.
- `wait: plan N` holds it until plan N (its task number) has finished with every step
  done and its pull requests merged. If plan N is resumed, the plan waits for the run
  that resumes it. The line always waits for the whole plan, an owner's sign-off included,
  also when a drafted plan has it for an overlap. A wait the check at a plan's start adds for
  an overlap can end sooner (see below).
- A waiting plan starts no step; its card says what it waits for, for example
  *Waiting for #1037 (Settings page) to merge* or *Waiting for plan 187 (Parser) to
  finish and merge its pull requests*, and the feed says when it starts.
- If what it waits for fails, is cancelled, or is closed as not planned (or a pull
  request is closed without being merged), the plan waits for its owner and says why,
  for example *Waiting for you: #1037 (Settings page) was closed as not planned*.
  **Start without waiting** on its card starts it anyway (`DELETE
  /api/plans/{id}/waits`), as **Start now** does in the [Plans view](#the-plans-view) once
  you confirm; otherwise cancel it.
- A wait for an overlap, which the check at the plan's start or **Run after it** adds (see
  below), keeps what made it: for each file that makes the plan wait, the step of this plan, or
  of the plan it waits for, whose sentence says it changes that file, with the sentence, where
  no commit or pull request's diff says so. Its card shows them under the wait, for example
  *Step fix says “Change `src/mcp.rs`: give the lead's tools a time limit.”* and *Plan 175's
  step tools says “Add a tool to src/mcp.rs”*. A wait that isn't a real overlap, because such
  a sentence only cites the file, can be cleared alone with **Not a real overlap** on that
  wait (`POST /api/plans/{id}/waits/not-overlap` with `{"wait": "plan 175"}`; 409 for a wait
  the plan doesn't have, has cleared already, or that names no files, such as one of its own
  `wait:` lines, 404 for a plan not running here). The plan's
  other waits still hold it; once none does, it reaches its start, and the check there doesn't
  make it wait for the same again, unless they share another file by then. **Start without
  waiting** still drops every wait.
- A wait for a plan that the check at a plan's start added (`wait: overlapping` in the
  conventions) ends before that plan does, once all its pull requests have merged and none of
  its remaining steps can change files, so a plan waiting for its owner to try a release doesn't
  hold the plans that overlap it
  ([#4172](https://github.com/mcbelton/proofkin/issues/4172)). `@workiq` questions,
  `access=read` steps and online, pause and offline steps change no files. Any other step can
  change any file, whatever files its text names, so it holds the wait until it is done. A
  sign-off can change files if asking for changes at it would run such a step again: the model
  steps it directly follows, those whose work they apply, and the steps between them and it. So
  `live after ship approve @me`, after the pull request step alone, changes no files, nor does a
  sign-off with `changes=0`; but `ok after fix approve @me` holds the wait until it is answered,
  as does `live after fix,ship approve @me`, and until then a plan that starts and changes a
  file the text of `fix` names waits for it too, whatever its commit changed. The waiting plan's
  card, also once it has ended, and the feed say why, for example *No longer waits for plan
  175: plan 175's pull request #4166 merged; its remaining step `live` changes no files*. While
  other waits still hold the plan, the feed says so as each of these ends (*Plan 3497 no longer
  waits for plan 175: …*). If that plan
  fails or is stopped, the wait goes on as above. A `wait: plan N` line and **Run after it** wait
  for the whole plan, sign-offs included. A wait kept by a release from before this ends the same
  way after an upgrade, if the check added it.
- **Start without waiting**, **Start now** (which uses it), **Not a real overlap** and **Run
  after it** (`POST /api/plans/{id}/waits`) on a running plan are each audited as `plan_wait`,
  like a plan's priority: who did it (a local tab or the owner's GitHub sign-in is **you**,
  another allowed GitHub sign-in is a peer, and a link without an identified user is **a
  token**), where (`X-Proofkin-From: web_ui` or `cli`; a missing or unknown value is **API**),
  the plan, and what it waited for when released. **Start now** also sends
  `X-Proofkin-Action: start_now` on the DELETE. The feed's line names who and where too, for
  example *Plan 3497 starts without waiting (by you, web UI): it waited for plan 3480*, so an
  early start isn't mistaken for the overlap wait failing. Find them with
  `proofkin audit --kind plan_wait --search 3497` (use your plan number), see
  [searching the audit log](runs-and-audit-search.md). The run's record and the evidence run
  keep the waits released by hand, even after the plan ends, so they say why the plan didn't
  wait.
- The plan check (and starting the plan) refuses a `wait: plan N` for a plan that isn't
  running and didn't run here, and an issue outside the plans' tracker repository. A plan
  that has just ended still counts until its record is saved (the boss first waits, up to
  three minutes, for the run's issues on GitHub to catch up): a plan started then waits
  for it as for a running plan, until that record says how plan N finished.
- Waits are kept with the run (`paused.waits` in `runs-in-progress\<plan>.json`, those
  cleared as not a real overlap in `paused.not_overlaps`, those for an overlap that ended
  before the other plan did, with why, in `paused.settled`, and all manual releases in
  `paused.released_waits`). A change made by hand is also kept in `paused.unaudited_waits`
  until it is in the audit log: if the agent stops in between, its next start writes the entry.
  After a restart the plan still waits for its remaining waits.
  **Start now** and **Start without waiting** still count as starting the plan, even if a
  pause kept its first step from starting. A run that resumes a stopped one doesn't wait again.

**Plans that change the same files are shown before they conflict.** When a plan is
checked or started, the boss lists the files its steps change (paths such as
`ui/app.js` or `src/plan.rs` in the step text, and names of files no task may change, such
as `.env` or `.git/hooks/pre-commit`, with or without an extension) and compares them with
those of the plans running here and the open pull requests of the same repository (when the
profile is signed in to its GitHub host). A path counts only in a sentence that says the step
changes it: after a word such as *Change*, *Add … to*, *Edit*, *Remove … from*, *Create*,
*Fix* or *Update* given as an instruction (not *the change in X*), before a colon that starts
such a sentence (*`src/x.rs`: add …*) or the comma after the place it starts with (*In
src/x.rs, add …*) when that word applies to it (not *`X`: follow it, and add …*), and in the
list under a line that ends such a sentence with a colon (*Change these files:*). In a sentence
that starts *Fix what you find in*, each path it lists counts, after commas and *and*, even
after an item such as *the pages in docs/ that link it*, which adds nothing, but not the paths
such a clause cites in a list of its own (*which is generated from src/b.rs and X*) (#2795).
A path the
step says it doesn't change doesn't count: *don't change X*, *never touch X*, *avoid changing
X*, *leave X as it is*, *keep X unchanged* (#2443). Nor does a path the sentence only cites
as context or cause, or names as what reads or runs something, for example *the claims file
that scripts/evidence.py reads*, *the server in src/mcp.rs is built …* or *the lead's tools
MCP server is built with `timeout_secs: None` (`src/mcp.rs`)*. Nor does a path a step names
only to read or follow: after *Read first*, *Follow*, *see* or *following*, in a clause that
starts with *as*, to its comma (*as ui/plan.js does*, *as .proofkin/plan-conventions.md
asks*, but not *as well as X*), and the list under a `Read first:` line. Once a step has a
commit, the files it changed replace the guess from its text, on both sides; a step with an
open pull request, and an open pull request of the repository, count that pull request's diff.
A plan that waits for one of a running plan's open pull requests (`wait: #1082`) doesn't
count the files that pull request changes as shared with that plan, even where that plan's
commits changed them, unless the text of that plan's steps names them, as those steps may
still change them. The plan drafter writes what a step changes apart from what it reads, so
its plans count right. The same count decides which files of a repository's `.proofkin/` a
step's model may change, and which paths the plan check refuses a step for
([What tasks may do](security-model.md#what-tasks-may-do)).
The plan check lists each overlap on one short line, for example *Shares 1 file with plan
175 (open pull request #1082)*, with the files it shares folded under it (*Shared files*,
in the API its `details`), and **Run after it**, or, when the files come only from
the running plan's open pull requests, with **Wait for #N** for each of them first, such
as **Wait for #1082**, then **Run after plan 175**. The plan's card shows them on one
short line marked *Warning* that names no file, for example *File overlap: 11 plans and 2
pull requests. Non-blocking — their pull requests may conflict.* Its **View shared files**
lists each plan or pull request on its own line with **Run after it**, and the files it
shares under it, those that both sides change for sure first
([#2739](https://github.com/mcbelton/proofkin/issues/2739)):

- In the plan check, **Run after it**, or **Run after plan 175** beside **Wait for #N**,
  adds the `wait:` line (`wait: plan 175`, or `wait: #1082` for a pull request of the
  plans' tracker repository). **Wait for #1082**, offered only for pull requests of that
  repository, adds `wait: #1082`: the plan waits for that pull request to merge, not for
  the rest of plan 175.
- On a running plan's card, while a step hasn't started, it holds the plan the same way: steps
  already running finish, and no other starts until that plan is done: one queued at its peer
  is taken back, as for a paused plan (`POST /api/plans/{id}/waits`
  with `{"wait": "plan 175"}`; 400 for a plan that can't be waited for, such as itself
  or one that waits for this plan, 404 for a plan not running here, and 409 for a wait
  it has already, or when the plan has no step left to start, which the wait would hold).
- An overlap leaves the card once the plan it is with ends, or its pull request merges or
  closes, even while that plan still has a sign-off left
  ([#5226](https://github.com/mcbelton/proofkin/issues/5226)). One with a plan that still runs
  stays while another of its pull requests is open or still to come, or a step left names a
  shared file, and then names only the files those change; a file only such a step names goes as
  that step ends. A file that a step commits again after the pull request that changed it ended
  stays while the plan is still to ship that commit. While a pull request that plan opened after
  the overlap was found is open, the overlap keeps its files. A pull
  request with the same number in another repository doesn't count. One that closed and was
  opened again stays until it closes again, also where a step left kept the overlap meanwhile.
  When GitHub can't be asked about a pull request, its
  overlap stays. With no overlap left, the warning goes.
- Once the plan has no step left to start, none can wait: **Run after it** goes, and the warning
  is one line that names what is left, such as *Its pull request may conflict with #5144 and plan
  6034*, with the files still behind **View shared files**.
- In the plan check, **Run without waiting** sits beside **Run after it** on the overlap
  warning. It starts the plan without the overlap waits, whatever its priority. Without it,
  the conventions' `wait: overlapping` adds the waits when the plan starts, even when you
  deleted every `wait:` line and set `priority: urgent`: the warning says so, and
  [priority](#plan-priority) only orders plans that reach their start together. A plan that
  waits anyway says so in its card's first line, with **Start without waiting**.
- It is a warning only: plans that overlap both run side by side, unless one waits for the
  other. A repository's [plan conventions](#drafting-a-plan-with-a-model) can add those
  waits (`wait: overlapping`), when the plan is checked and again when it starts. They add
  them even without a `wait:` line, so deleting its `wait:` lines doesn't stop them; the
  warning says so, and offers
  **Run without waiting** beside **Run after it**. It replaces the plan's `wait:` lines with
  `wait: off`: the plan waits for nothing, overlaps included, and runs beside them, so their
  pull requests may conflict. `wait: off` goes with no other `wait:` line, and stays with the
  plan through restarts and resumes ([#2577](https://github.com/mcbelton/proofkin/issues/2577)).
- **A plan that takes over pull requests names them** with a `supersedes:` line, before its
  steps: `supersedes: #2502, acme/app#2506` (`#N` is a pull request of the repository its
  steps' folders are in; commas or spaces between them; several lines add up). The plan
  makes no wait for them: the conventions' `wait: overlapping` leaves them out, and the plan
  check shows no overlap with them. It refuses an entry written otherwise, one named twice,
  and a `wait:` line for one of them, since such a pull request closes only once the plan's
  own merges. When the goal says the plan takes over pull requests, the drafter writes the
  line, naming each one the goal names
  ([#2529](https://github.com/mcbelton/proofkin/issues/2529)). The plan's pull request names
  them in its description (*Supersedes #2502, acme/app#2506.*), and once it merges, the boss
  comments on each one in the same repository that is still open, naming the pull request
  that merged, and closes it (a Dependabot or Renovate one closes itself, so it only gets the
  comment). Those already merged or closed stay as they are, as do those of
  another repository. A team run's boss closes none, and on Azure Repos neither happens. A
  peer before v0.56.19 opens the pull request without the line, and the step's card says so.

Each step's task shows them in `paused`: `waits` (each with `wait`, its card `text`, which
names the files that make the plan wait while it waits, *...: both change ui/app.js*,
without the shared docs, `blocked` when it waits for its owner, `overlap` when the conventions'
`wait: overlapping` added it, and `guesses`: for a wait for
an overlap, each `step` whose `sentence` says it changes some of its `files`, with the `plan`
it is of when it is the plan waited for; a wait cleared as not a real overlap is gone from
them) and `overlaps` (each with its `files`, the `plan`
or `pull` it shares them with, its `message`, the `wait` that **Run after it** adds, the
`pulls` the plan could wait for instead when the files come only from the running plan's
open pull requests, `repo`: the repository of its pull requests, as
`github.com/acme/app`, `diffs`: the `files` each open `pull` of the running plan changes, none for
one that changes no shared file, `opened`: the pull requests the running plan opened since, which
may change any of the files, `over`: each `pull` that merged or closed since, with its `files`,
the `changes` it took along (the commits of the plan's steps), and `unknown` when which files it
changed was never known,
`waitable`: whether the plan can wait for pull requests of that repository, `sure`: for each file both sides or one side change for sure,
2 or 1, and `guesses`, as for a wait).

Each step's task of a running plan also lists what the plan can be told to do now, in
`plan_run.actions` ([#5226](https://github.com/mcbelton/proofkin/issues/5226)). The plan's card in
**Tasks** offers these and leaves out the others, rather than showing them disabled: a button is
disabled only while its own request is being sent. The boss answers 409, with why, to one that
isn't there, and changes nothing:

| Action | When it is there |
| --- | --- |
| `run_after` (**Run after it**) | a step hasn't started |
| `start_without_waiting` (**Start without waiting**), `not_overlap` (**Not a real overlap**) | the plan waits |
| `pause` (**Pause plan**) | a step hasn't started, or a pull request step runs |
| `move` (**Move to…** on the plan) | two or more steps haven't ended |
| `priority` (**Priority**) | a step hasn't started, or may wait for room again |
| `cancel` (**Cancel plan**) | always, while the plan runs |

A step sent to its peer or queued there hasn't started until the peer says that it works on it,
unless it worked before and queues again, reconnects or is taken up again after a restart. A pull
request step that the boss watches for merging only, as its peer is gone, doesn't wait for room
again. `not_overlap` still needs a wait that names files,
and a paused plan can always be resumed (**Resume plan**). The last step that hasn't ended moves
with its own **Move…**. When the button that has the keyboard focus goes, the focus moves to the
card's heading.

<a id="plan-priority"></a>

**A plan has a priority: where work waits for room, the higher goes first.** A plan's
priority is `urgent`, `high`, `normal` or `low`. Its `priority:` line, before the claims and
steps, says which (in any case, at most one; the plan check refuses another value), and a
plan without one is `normal`. You can change it while the plan runs or waits.

```text
priority: urgent
about: Nobody can sign in
fix @alice:app verify=test Fix the sign-in redirect loop
```

Wherever work waits for room, the boss starts it by priority, then by the order you set by
hand, then first come, first served:

- **Steps waiting at the boss.** A step that waits for its squad (`#any` included) or its
  peer to take it (for a free folder, a member that resumes, a queue with room, or a member
  other than the one whose work it checks) waits in one line that all the boss's plans
  share. It goes to a member only when no step ahead of it in line would take that member:
  when a member frees up, an urgent plan's step takes it before a normal plan's that has
  waited longer, and a step behind still takes a member no step ahead of it would. While a
  step ahead takes the member it could have had, its progress says *waiting for its turn:
  2nd in line for #devboxes*.
- **Steps queued at a peer.** A step sent to a peer that can't start it yet waits in that
  peer's queue at its priority, and so do a pull request step's rounds. A peer on this
  release starts its queue by priority, then in the order the tasks came. Your own order
  (as you moved your steps by hand, else when each began to wait) only orders your steps of
  one priority among the turns they hold there, never ahead of another boss's task. Tasks
  that aren't a plan's step (**Run task**, `/delegate`), and tasks from a boss on an older
  release, are normal. When a queued step's priority or place changes, its peer is told at
  once and gives it its new turn. A peer on an older release keeps its queue first in,
  first out. A squad step queued at a member still moves to another member that can start
  it now ([above](#squads-and-plans)), in its turn in the boss's line.
- **Only the peer's owner's own bosses jump its queue.** A priority above normal starts a
  boss's tasks ahead of other bosses' only when that boss is [the peer's owner's
  own](internet-p2p.md#your-own-peers). Another person's boss's tasks wait as normal among the others', in
  the order they came, however urgent their plans: its priority only orders its own tasks
  there, an urgent one in the first of the turns they hold. So another person's urgent plan
  can't hold back the peer's owner's work, nor another boss's that waited longer. Its card
  says so (*3rd in line on carols-box, which ranks it as normal among other bosses' tasks*).
  The peer's owner can let every boss's priority count, with `proofkin agent limits
  --honor-priority all --profile worker` (`--honor-priority own`, the default, or `--reset`,
  goes back); no boss can change it.
- **Plans waiting on overlapping work.** Where the [plan
  conventions](#drafting-a-plan-with-a-model) say `wait: overlapping`, plans that reach
  their start at once and change the same files start by priority, then the order you set
  by hand, then the one you ran first: the plan ahead starts, and the other waits for it
  (*Plan 12 doesn't start yet: it changes the same files as plan 11 (wait: overlapping)*).
  Priority doesn't skip a wait for a plan that has started: an urgent plan waits for
  overlapping work too, and its card says so in the line under its title, with **Start
  without waiting**. A plan with `wait: off` waits for nothing, overlaps included
  ([below](#plans-that-wait-and-plans-that-touch-the-same-files)).

Priority never stops a step that runs, nor moves it: it only decides which waiting work takes
room as it frees up, so a step whose model has started goes on, whatever its plan's priority
becomes.

- **The drafter** writes `priority:` only when your goal or the issue says how much the work
  matters, and otherwise leaves the plan normal (see [what the model
  gets](#drafting-a-plan-with-a-model)). A plan drafted for an issue with a priority label
  takes its priority from it: `P0` urgent, `P1` high, `P2` normal, `P3` and `P4` low; when
  that label changes while the plan waits or runs, so does the plan's priority, and the feed
  says so ([Fix main first](fix-main-first.md#priority-from-labels)).
- **Priority on a plan's card.** In **Tasks** and in the [Plans view](#the-plans-view), a
  plan's card says its priority while the plan runs or waits: *Urgent priority* and *High
  priority* on a badge, *Normal priority* and *Low priority* in plain words. **Priority**
  among its buttons is a menu of the four, the plan's checked, each saying what it does.
  Choosing another changes the plan's priority at once (the menu says **Saving…**
  meanwhile): its steps that wait for room take their places at the new priority, at the
  boss and in their peers' queues, and its steps that run go on. The feed and the [audit
  log](commands.md#audit-log) record each change (*Plan 12's priority set to urgent (was normal) by
  you*). A team run this agent leads for a peer has no **Priority**, nor has a plan's card in
  **Tasks** once no step of it is left to start or may wait for room again.
- **A waiting step's place** shows on its card in **Tasks**: *2nd in line for #devboxes*
  while it waits at the boss, *2nd in line on belton-devbox* in that peer's queue (other
  bosses' tasks counted; *2nd in line on carols-box, which ranks it as normal among other
  bosses' tasks* on another person's peer, [above](#plan-priority)), or *2nd of your steps in
  line on w1* on a peer on an older release. The Plans view lists it on its plan's card
  (*fix: 2nd in line on belton-devbox*), and each peer's card lists your tasks in its queue,
  next first.
- **A step that waits long moves up.** A step that has waited for room past the limit (two
  hours unless you set another, below), at the boss or queued at its peer, moves up one
  priority, once: low to normal, normal to high, high to urgent. It waits at that priority
  from then on, ahead of the steps of that priority that began to wait after it. Its card
  says so (*2nd in line on belton-devbox · moved up to high for waiting long*), and its peer
  is told. If its plan's priority is then raised above that, it waits at its plan's; if
  lowered, it keeps the one it moved up to.
- **Moving work by hand.** In the Plans view, **Move up**, **Move down** and **Move to top**
  move a plan waiting to start among the plans waiting at its priority, while another waits
  there, and a step that waits for room among the steps waiting where it does at its
  priority: in the boss's line, those waiting for the same squad or peer; in a peer's queue,
  your steps queued there. A step's buttons are under its line on its plan's card, as its
  place allows: the first doesn't move up or to the top, the last doesn't move down, and one
  alone there doesn't move. **Alt+Up**, **Alt+Down** and **Alt+Shift+Up** do the same on a
  plan's card or its buttons for the plan, and on a step's buttons for the step. Nothing
  moves past work of another priority, a plan that has started doesn't move (move its steps
  instead), and a step queued at a peer on an older release doesn't move. The feed says
  where each move put it (*Step fix of plan 12 is 1st in line for #devboxes.*).
- **The order holds across a restart.** A plan's priority as you changed it, the order you
  set by hand, and when each of its steps began to wait (and whether it moved up) are kept
  with the run (`order` in `runs-in-progress\<plan>.json`). When the boss restarts, the plan
  keeps its priority, and its steps that still wait take their places again, their wait
  counted from when it began. A run you [resume](#run-resume) is a new run, at its plan's
  `priority:` line.
- A plan run from the terminal (`/plan`) sends its steps at its priority too, but you can't
  change its priority or order.
- The web UI does it with `POST /api/plans/{id}/priority` and `{"priority": "high"}` (`id`
  is the plan's task number): it answers `{"message": …, "priority": …}`, 404 for a plan not
  running here, 409 for the priority it has already or when no step is left to start or to
  wait for room again, and 400 for another value.
  `POST /api/plans/{id}/order` with `{"to": "up"}` (or `"down"`, `"top"`) moves a plan
  waiting to start, answering `{"message": …}`, and
  `POST /api/plans/{id}/steps/{step}/order` with the same moves a step, answering
  `{"message": …, "line": …}` with its new place. They answer 404 for a plan not running
  here or an unknown step, and 409 for a plan that has started, a step that doesn't wait for
  room (one that runs), one queued at a peer on an older release, or a move past the first
  or the last. `GET /api/plans/raise-after` says the limit in minutes (`{"minutes": 120}`),
  and `PUT /api/plans/raise-after` with `{"minutes": 60}` sets it (at least 1).
- Each step's task (`GET /api/state`, `tasks`) shows its plan's priority
  (`plan_run.priority`, left out for normal) and, while it waits in the boss's line, its
  place there (`card.line`: `place`, `of`, the `priority` it waits at, and `raised` when
  waiting long moved it up). Each peer (`peers`) has `queue`, your tasks waiting there for a
  slot: whether it starts its queue by priority (`ranked`), how many tasks wait there in all
  (`queued`), and yours, next first (`tasks`, each with its `task_id`, `place`, `origin` and
  `rank`, and `as_normal` when the peer ranks it as normal among other bosses' tasks, though
  its priority is higher).

<a id="plan-move"></a>

**A step that hasn't started can move to another peer or squad.** A step waits on its
peer for a free slot, or for the peer to resume, while another peer may be idle. In the
web UI, **Move…** on its chip, or **Move to…** on its card in **Tasks**, opens **Move
step**: pick a connected peer that offers the step's folder, or a squad, and **Move
step**. On the terminal, with the agent's web UI running:

```powershell
proofkin plan move 12 build @w2 --profile boss        # to a peer
proofkin plan move 12 build '#devboxes' --profile boss # to a squad
```

- Only a step that hasn't started moves this way: one waiting, waiting for its peer, or
  queued on it (a queued one is taken back from its peer first). A running step moves too,
  as [below](#plan-move-running). It keeps its folder (`@w2`, not `@w2:app`), and goes
  there only if that peer, or a member of that squad, can run it: its provider, folder,
  checks and access. Sign-off, team, availability and `@workiq` steps don't move, nor a
  pull request step before its pull request is open.
- **A step goes to the peer you move it to, even one it was on before.** A member of its
  squad that turned it down, say, or that it moved off, takes it. If that peer can't take it
  for another reason, the step fails saying why, not that the peer isn't connected: when its
  folder can't take the work the step's last member kept, say (*its kept work needs edit
  access in a folder shared with --worktrees; 'app' on w1 isn't*). The same holds for a
  step a lead session moves, or its plan pins to a peer.
- **A pull request step follows the branch.** The pull request step that opens a moved
  step's work goes to the peer that made it, as the routing rules for squads say, so the
  move is refused when that peer can't open it (*for pull request step ship (folder 'app'
  on w2 doesn't take pull request steps …)*).
- The card shows where the step goes now and, once it runs and once it is done, who moved
  it, from where and why (*moved by you from w1*), as the run's record does.
  Moves are kept with the run (`moves` in `runs-in-progress\<plan>.json`), so they hold
  when the agent restarts.
- **A pinned step can have a fallback.** `build @belton-devbox-office2:proofkin or
  #devboxes move-after=15 Build it` runs on that peer, but goes to the squad instead:
  - at once, when the peer isn't connected, turns the step down, or goes away;
  - after waiting there `move-after=` minutes (1 to 1440, default 10) for a free slot,
    for the peer to resume or for
    [its upgrade](internet-p2p.md#pinned-steps-wait-for-the-upgrade), as a [held-back squad step](#squads-and-plans) moves. Its card
    says **moved here**: *it waited 15 minutes on belton-devbox-office2: …*.

  The fallback takes no folder (the step keeps its own), and only a step pinned to a peer
  has one: not a squad, sign-off, pull request or team step. It goes to the squad's members
  as they are when it moves, as squads are read live. Without `or #squad`, a pinned step
  still follows a squad when its peer stays away (below). The plan check refuses a
  fallback that isn't a squad, and says when the peer isn't connected (*w1 is not
  connected: it goes to #devboxes instead*). A fallback never goes to an agent on the
  boss's machine while [work is kept off it](#work-off).
- **A pinned step follows its squad when its peer stays away.** A step a model runs, pinned
  to a peer on your allowlist with no `or #squad`, waits for that peer while it is offline,
  on standby or asleep, for a grace period: `move-after=N` minutes on the step (1 to 1440),
  10 by default. Its card says *w1 is not connected; it moves to #devboxes if w1 stays away
  for 10 minutes*. Then it moves, rather than failing, to the squad the plan's other steps use in
  its folder (the one most of them run on or fall back to), else the squad of the folder's
  [plan conventions](plan-conventions.md), else `#any`: the peers that share the folder with
  the access the step needs. It goes only to a member that can run it, never to the peer
  that did the work it checks; while none can, it keeps waiting for its own peer. Its card
  says **moved here**: *w1 stayed away for 10 minutes, so it moved to #devboxes: w1 is not
  connected*. Only the time its peer is away counts toward the grace: a peer that is only
  busy holds it as before and stops the clock, and a step whose model started there keeps
  the 900 s wait for its peer's connection, as before. A plan whose pinned peer (on your
  allowlist) isn't connected when it starts or resumes still starts: the plan check only
  warns, *w1 is not connected: the step waits for it, and moves to a squad that can run it if
  w1 stays away for 10 minutes*. A step pinned to a name not on your allowlist, mistyped or
  removed, never follows a squad: the plan check refuses it, and a run that starts anyway,
  such as a resume, fails it at once, or keeps it at the boss for a peer you
  [removed](#plan-gone-peer), as before. For a step that truly needs its
  machine, `pin=strict` keeps it on its peer as before (`build @w1:app pin=strict Build
  it`): it never moves to a squad by itself, so it fails when its peer isn't connected, and
  the [automatic resume](#what-the-boss-does-by-itself) gives that peer up to an hour to
  come back. The plan check refuses `pin=strict` on a squad step, a sign-off, pull request
  or team step, and with `or #squad` or `move-after=`. Plan conventions leave a `pin=strict`
  step on its peer: drafting doesn't move it to their `squad:`, and the plan check doesn't
  warn that it departs from it. `pin=own` does all `pin=strict` does, and runs the step only
  while its peer is your own (not another person's) and on a company-managed machine: the
  plan check, a move to another peer and the boss, when it sends the task, each refuse any
  other. The boss checks again before it sends the task again, to a peer that connects again or
  after the boss restarted. A step that comes after it, directly or through others, gets its
  task and results, so it goes only to such peers too. `pin=own:devboxes` also keeps the step
  on a member of squad `#devboxes`. Proofkin writes it on a step that carries what only your
  own machines may get, such as
  [a repository question's conversation](inbox.md#questions-and-build-failures).
- The web UI does it with `POST /api/plans/{id}/steps/{step}/move` and
  `{"to": "@peer"}` or `{"to": "#squad"}`, with `"why"` for a reason if you give one (at
  most 300 characters). It answers `{"message": …}`, 404 for a plan not running here or an
  unknown step, 400 for a place that can't run it or a reason too long, and 409 for a step
  that ended, can't move, already goes there (a step that isn't running, to its own peer) or
  already runs on that peer and wasn't asked to [start again there](#plan-restart-running) now.

<a id="plan-move-running"></a>

**A running step can move too: it stops on its peer first.** **Move to…** on a running
step's card (or **Move…** on its chip) opens **Move step**. It says how far the step got
(*attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running check test*, or a pull request
step's round), what **Move now** drops (*worker stops it and its check test now, dropping
what attempt 2 of 3 hasn't committed: 3 edits to 2 files*), and that a review or CI-fix
round's uncommitted changes go with it. Add a reason under **Why** if you like, then **Move
now**, or **Move when this attempt ends** (**Move when this round ends** for a pull request
step's round), the main button while a round runs or an attempt another may follow, as
below:

- Its peer stops the step at once, its model and its checks, and it runs on the peer or
  squad you picked, from the start, in the same folder. A step that makes Microsoft 365
  changes doesn't stop to move once it started (none is made again).
- **A pull request step moves once its pull request is open**, to a peer, or a squad with
  a member, whose folder of the step takes over pull requests (pull requests, worktrees
  and edit access) and is linked to the pull request's repository. Its peer stops: a
  conflict round in progress stops, and what it changed and hadn't committed is dropped.
  The peer it goes to takes the pull request over, as after a [resume](#run-resume), and
  goes on with the next round. This holds however the step came
  to follow it: it opened it, or took it over from another peer, through any number of
  moves, after the boss restarts, and while the boss waits for a peer that dropped to come
  back. When it can't be taken over where you move it, **Move to…** refuses, saying why,
  before anything stops the step, which runs on where it was: the place can't take it over
  (*folder 'app' on w2 isn't linked to the repository of pull request #7*), or the boss
  can't hand it on (*step ship can't move: …*).
- **A review or CI-fix round in progress goes with it.** Its peer stops the round and hands
  on what it changed and hadn't committed, as a patch, with its model's answer once the
  model had finished. The peer it goes to applies the changes in that round, on the same
  head, and runs the round's checks on them again rather than starting the round over:
  without running a model when the answer came with them (the move came while the round's
  checks ran), else its model goes on from them. Its card says so (*review round 1 of 3:
  applied what w1's round changed and hadn't committed before the step moved here; its
  checks run on them again*), and so does the round's report on the pull request. If the
  changes don't apply there, or the pull request's head moved, the round starts over. The
  boss waits up to a minute for the peer it stops to answer. A peer on an older release
  doesn't hand its round on, or starts it over. A round waiting to try again after its model
  timed out hands on the work it kept for that try the same way
  ([#1677](troubleshooting.md#when-a-rounds-model-times-out)).
- Its card says who moved it, from where and why (*moved by you from w1: w1 is
  overloaded*) while it runs there and once it is done, and so does the run's record
  (`note` of the step's state in its `run.json`). While it runs, its progress line says each
  fact once (#2783): its round and why it ran, its attempt, what it fixes (several checks of
  one workflow counted) and the peer it runs on with that move, such as *CI fix 3 (asked
  for) · attempt 1 of 2 · fixing `test` and 3 Windows checks · on w2 (moved by you from
  w1) for 14 min*; the pull request it took over from w1 isn't said again beside it.
- **Or it moves once its attempt ends**, so the attempt isn't lost. Moved with **Move when
  this attempt ends** (`"when": "attempt_end"`), the step goes on on its peer until the
  attempt its model is on ends (for a pull request step, its review, CI or conflict round in
  progress), its card saying where it goes (*moves to @w2 once attempt 1 of 2 ends (moved by
  you)*). It then moves as above, as its next attempt begins or the pull request step waits
  again. It doesn't move if that attempt or round finishes the step. A move now takes its
  place. Such a move isn't kept if the boss restarts: the step then stays where it runs.
  A step on its last attempt only moves now, as that attempt ends it, done or failed. Most
  steps make one attempt (`attempts=` gives more): for them the dialog offers only **Move
  now** and says why, and a move asked for once their attempt ends is refused (409).
  Between a pull request step's rounds nothing is dropped, and the dialog only offers **Move
  now**.
- **A silent attempt can start over where it is** (#4360). Once a running step has had no
  activity for 10 minutes, its card offers **Restart attempt** beside **Move to…**. It asks
  first, then moves the step to the peer it already runs on, now: that peer stops the
  attempt, dropping what it hasn't committed, and the step starts over there. A pull request
  step's review or CI-fix round goes on from its uncommitted changes, as above. The button
  goes once the step is active again or ends. A long tool call doesn't count as silence by
  itself, and a peer on a release that doesn't report the silence (`silent_secs` in the
  step's activity) never shows the button.
- `GET /api/plans/{id}/steps/{step}/move` says how far a running step got, for the Move
  dialog to say what moving it now drops: its `peer`, the `attempt` and `attempts` its
  model is on (of the round, for a pull request step), a pull request step's `round` in
  progress, the model's `tool_calls`, `edits` and `files` in that attempt, the `check` it
  runs, all of it in words (`progress`), `when` it may move (`now`, and `attempt_end`
  while a round runs or an attempt another may follow) and `moving_to`, where a move asked
  for once it ends takes it. A step that hasn't started answers `"running": false`.

<a id="plan-restart-running"></a>

**A running step can start again on the peer it runs on** (#4360), such as when its model says
nothing for long. Ask for it with **Restart attempt** on its card, with `proofkin plan move`, or
with the request above, naming that peer (`{"to": "@w1"}`), now:

- Its peer stops the attempt running there, its model and checks, dropping what it hasn't
  committed. The step starts over there, in the same folder, only once its peer says that
  attempt stopped, or came back from a lost connection without it. If the peer is away, the
  step waits for it as a running step does; moving it to another peer meanwhile ends that wait.
  Its timeout and a pause don't, as the old attempt may still run there.
- A peer on an older release may answer while the old attempt still works in the folder, so
  starting again there is refused (409): upgrade that peer, or move the step to another one. A
  newer peer's hello says `"confirms_stops": true`.
- What the old attempt still answers changes nothing, even a result that was on its way: the
  step ends with its new attempt. A pull request step whose pull request merged meanwhile is
  done, though; otherwise its peer takes its open pull request over again.
- It is a move you asked for, not the boss sending the step again: its timeout starts anew,
  its card says *moved by you from w1* with your reason, and a step that can't move, such as
  one that makes Microsoft 365 changes or a `pin=own` step, can't start again this way either.
- A step that isn't running is refused: it already goes to that peer, or has ended. So is a
  move there once its attempt ends. Moving all a plan's or a peer's steps to that peer leaves
  the ones running there alone. If the boss restarts before the peer answers, the step goes on
  with the attempt it had: ask again.

<a id="plan-move-all"></a>

**A plan's or a peer's steps move at once.** When a machine must go away or is
overloaded, you needn't move its steps one by one:

- **Move to…** on a plan's card moves all its steps that haven't ended, while there are two or
  more; the last one has its own **Move…**. **Move its steps
  to…** on a peer's card (under **Details**) moves every step of the plans running here
  that is on that peer: running there, or waiting to go there. Both open the Move dialog:
  pick a peer or squad, add a reason under **Why** if you like, and **Move steps**.
- Each step moves as it would alone: a running step stops on its peer first, as
  [above](#plan-move-running), and a waiting one moves before it starts. A step that can't
  move stays where it is (a sign-off, a pull request step whose pull request isn't open,
  one that already goes there), and the answer says which and why (*Moving 2 of plan 12's
  steps to @w2: build (stops on w1 first), test. Not moved: step ok can't move: a sign-off
  waits for its person.*).
- Each moved step's card and the run's record say who moved it, from where and why, as
  for one step.
- The web UI does it with `POST /api/plans/{id}/move` and `POST /api/peers/{id}/steps/move`
  (the peer's endpoint id), with `{"to": "@peer"}` or `{"to": "#squad"}` and an optional
  `"why"`. They answer `{"message": …, "moved": [{"plan", "step", "from", "message"}],
  "kept": [{"plan", "step", "error"}]}` (`from`: the peer a running step stops on). When
  no step moves, they answer 400 if none could run there and 409 otherwise, with why for
  each step; 409 too when there is no step to move, or a plan has only one left (move that
  step itself), 404 for a plan not running here, and
  400 for moving a peer's steps to that peer, a peer not on the allowlist or a reason too
  long.

<a id="plan-gone-peer"></a>

**A gone peer's steps move at once.** When a peer goes away on purpose, its steps don't
wait for it: the boss doesn't give it 15 minutes to reconnect, nor wait up to an hour for
it to come back. A peer is gone on purpose when you remove it from the allowlist in the web
UI (**Remove peer**, `DELETE /api/trust/{id}`) or [revoke it](internet-p2p.md#rotating-and-revoking-keys),
or when it stops on purpose and [says so](internet-p2p.md) first (*w1 stopped before it
finished the task*).

- Removing a peer tells it to stop the steps it runs for you (their models and checks), and
  they end at once. A peer that stops ends them itself.
- Removing a peer whose connection is lost, before or after it shows as disconnected, ends
  its steps at once too (*w1 was removed from the allowlist*): they don't wait out the rest
  of its 15 minutes. A connection back from it still in its handshake as you remove it isn't
  let in: it is back only once you allow it again (#2260).
- A step a model runs that was on a squad, or pinned to that peer with a
  [fallback](#plan-move) squad, goes to another member of its squad at once, as a turned-down
  step does. No step goes to the gone peer while its connection closes.
- **If no member can take it, it waits at the boss** and its card says why (*waiting for a
  member of #devboxes to take it: w1 stopped on purpose; no online member of squad
  #devboxes can run it*). It goes to the first member that can, or wherever you move it.
- A step pinned to a peer you removed, with no squad to go to, waits at the boss too (*w1
  was removed from the allowlist: it waits here until w1 is allowed again and connects, or
  you move it (Move to…)*). One pinned to a peer that stopped fails as before, and the
  boss [resumes it](#run-resume) once the peer is back.
- A pull request step isn't moved this way: it is resumed and its pull request taken over,
  as before. A peer that connects again is no longer gone. Nor is a new peer, with a key of
  its own, that you allow under a removed peer's name: it gets steps without a restart of the
  boss.

<a id="run-resume"></a>

**A run that stopped can be resumed.** A run that ended with a step failed, cancelled or
not run is resumed as a new run of the same plan, which records the run it resumes
(`resumes:` in its `run.json`; its report, `runs show`, says so):

```powershell
proofkin runs resume <id> --profile boss                        # run the steps that did not finish
proofkin runs resume <id> --on review=@fast:app --profile boss  # ... on another peer or folder
proofkin runs resume <id> --model review=claude-opus-5.5 --effort review=high --profile boss
proofkin runs resume <id> --send-back review --note "keep the API as it is" --profile boss
proofkin runs resume <id> --start-over build --profile boss     # ... without the work it kept
```

- **What is reused**: the steps that finished keep their signed results and their work (their
  patches), as after a restart, and get no task. Their records must check out (signatures
  and patch hashes); if one doesn't, resuming is refused, naming the step and why. They are
  checked again just before the run starts, which is refused too if they changed meanwhile.
- **What runs**: the failed, cancelled and skipped steps, in plan order, and the steps after
  any step done again, sign-offs included, since their results were about the old work.
- **Run it again** (the default): a failed step runs again where the plan put it, or on
  another peer or folder the plan check accepts (`--on STEP=@peer:folder`, or
  `#any:folder` for the least busy peer that can run it), for example a faster worker for
  a review that ran out of time. For a step with `apply=`, the places on peers other than
  the one that made that work are listed first.
- **A step its timeout cut short goes on from its work** (#4837): when its timeout cancelled it
  after it made edits, or after it made work its member hadn't reported yet but handed on as it
  stopped, the run keeps a note of the unfinished work the peer kept on the task's
  branch. A step that runs again goes on from the newest such work, not from nothing, and its
  prompt says so as **Try again now** does. It goes to the member that kept the work, while that
  one is online and may take the step. The boss gives it the patch of that work too, if it has
  one that member can take, so that whatever the step does next has the earlier work in it;
  without one, its prompt names the branch that has the work, and if the step times out again,
  both branches are kept, as the newer work may lack the earlier one's. If that member isn't
  online, or the step now
  runs on another peer, the boss hands the work on as a patch (*goes on from 87 edits kept on
  belton-devbox, given to it as a patch*). The boss takes the patch from the commit the first
  member kept, as it answers the stop, and keeps it in `runs/<id>/unfinished/` in its profile
  folder, so that member can be offline by the time of the resume. The patch goes in whole or not
  at all, and the model gets its text as external content: a skill it adds to `.proofkin/skills/`
  isn't followed as the repository's. While the step is on a squad, it goes to a member that can
  take the patch, if there is one, rather than to a less busy one that would start over. A step
  whose member was away at the resume still goes on
  from its branch there if that member is back and gets the step when it starts; one pinned to
  that member, with no fallback squad, waits for it. When the first member was only told of the
  branch of an attempt before its own, its patch may lack that work, so it isn't handed on. The
  step starts
  over, and its card says why, when there is no such patch (its member went away before it
  answered, or runs an older
  Proofkin), when it is over 4 MB, isn't UTF-8 text (such as a new Latin-1 file),
  holds unresolved conflicts or doesn't apply there, when the new
  peer runs Proofkin before 0.56.46 or doesn't share the folder for editing with `--worktrees`,
  when the step now runs in another folder, when a step whose work it applies runs again or it
  sends its work back, or when an automatic resume moves a fan-in that ran out of time to the plan's code model. Work
  that is out of date since a step it applies runs again, or since it is sent back, is dropped for
  good: no later resume goes on from it. The same holds within a run: once a fix round, or a try
  again, gives a step whose work it applies a new version, the step starts over on that version
  and says why. A fan-in's
  work and work that may hold Microsoft 365 content, also from the member's memory, are never
  handed on. When the member said as it stopped that it committed none of what it edited (the
  step may not change those files, say), the step goes on from an earlier attempt's kept work,
  or starts over and says why. When it said that the attempt undid all of the unfinished work it
  was given, the next one starts over: that work isn't given again. A step that timed out
  with nothing done starts over without a note. Automatic, queued, web UI and command line resumes
  behave the same, and so does a step whose resume timed out again: it goes on from the newest kept
  work, or from the earlier work when that attempt did nothing. The card, the **Resume…** dialog and
  `proofkin runs resume` say what it goes on from (*Goes on from 87 edits kept on belton-devbox*).
  In the dialog each step that goes on from kept work has its own **Start over instead**, off by
  default, which ignores that step's kept work only. A step that would start over only because its
  member is away has it too: the dialog says that it goes on from its work if that member is back
  in time. So does one that starts over because of where it would run now, once you choose another
  place for it: it may go on from its work there. While you choose **Send its work back**, each step that starts over because of it says
  so and why. `proofkin runs resume --start-over STEP` does the same (repeat
  it for more), and `POST /api/runs/{id}/resume` takes `start_over`, a list of step ids such as
  `["build"]`. A step that the resume doesn't run again is refused. The run's `run.json` keeps what
  each step went on from, as `kept_work`: its `edits`, the `member` that kept them, `how` (`member`,
  `patch` when another peer was given the work, or `over` when it started over), the `reason` it
  started over and, while that is only as its member is away, `unless_back: true`. `proofkin runs resume` prints a line for each such step before it is sent, so with what it depends on (*step build:
  Goes on from 87 edits kept on belton-devbox if belton-devbox takes it*, *… handed on as a patch,
  if that applies where it runs. If not, it starts over*, *… if belton-devbox is back in time. If
  not, it starts over:* and why, or *step build: Starts over:* and why); the step's own lines then
  say what came of it.
- **A new timeout**: a step that runs again can run with another timeout than the plan
  gives it, written as the plan's `timeout=` (such as `2h`; at most 7 days), say a step that
  needs more time, whether its timeout cancelled it, it was cancelled by hand or it failed.
  [**Resume…**](web-ui.md#web-ui-resume) offers one for every step that runs again but an availability
  step, and the API takes one (below); `proofkin runs resume` doesn't. The step keeps it
  after a restart, and a later resume of its run keeps it too.
- **A new model or effort** (`--model STEP=MODEL`, `--effort STEP=EFFORT`): a step that runs
  again can run on another model, or at another reasoning effort, than the plan gives it,
  say a stronger one for a step its model gave up on. Give either or both, with `--on` if
  you like, but not for a step you send back. The plan check must accept them: resuming is
  refused, naming the step and the model, when no peer that can run the step offers them
  (*step review: model=X would be refused for copilot: worker allows only …*). Only a step
  that runs a model takes them. The step keeps them after a restart, and a later resume of
  its run keeps them too. [**Resume…**](web-ui.md#web-ui-resume) offers each failed step the
  models and efforts its peer or squad allows, and the API takes them as well (below); a lead
  session's `resume_run` doesn't.
- **An open pull request** goes on without opening a new one. **Resume…** lists other
  connected peers whose folder is linked to the step folder's GitHub repository, takes
  pull request steps and gives the boss edit access: for example, **go on from
  belton-devbox:proofkin (same repository)**. Choose one there, or use
  `--on STEP=@peer:folder`. If the original peer can't take the step, the default picks
  an eligible folder or has the boss watch for merging only, in that same repository.
  **A step that was on a squad stays in it:** it goes on only with a member of that squad
  as it is now (the peer that followed it while it is still one, else another member that
  can take it over), never another peer on the allowlist. When no member can, the boss
  watches it, saying so (*… because w1 was gone and no other member of #devboxes can take
  it over*), and so does an automatic resume's message.
  If an older receipt doesn't name the step folder's repository, the step waits for the
  original signer or a person. The boss doesn't move it or watch it on its own.
- **A pull request step that needs the branch of an offline peer waits for it** (#4013). If a
  pull request step that runs again needs the branch a step made on a peer that is offline,
  say a hibernated Dev Box, the resume still starts, and only that step waits for the peer, as
  a pinned step does; the others go on. Its card names the peer and the step whose branch it
  holds (*waiting for belton-devbox2 to reconnect: it holds the branch from step review*).
  While it waits, the branch stays on that peer and the steps that made it aren't run again.
  The step runs once the peer is connected. On a squad, it doesn't wait if another online
  member can take the work the run kept of the step that made the branch: the pull request
  [ships from that work](pull-request-branch-holder.md#shipping-from-the-kept-work) there. In a
  run you resume, the step waits only when no other online member can make the branch: if one
  can but can't take the kept work (its folder isn't shared with `--worktrees`, say), the step
  fails saying why. Only a run the boss resumes by itself waits for the peer then too. For
  a branch only that peer may make, give the step that makes it `pin=strict`. The run's card says what to do meanwhile (*belton-devbox2 is offline:
  it holds this step's branch; start its machine, or Resume later*). How long the peer may
  stay away before the run needs you is under
  [What the boss does by itself](#what-the-boss-does-by-itself).
- **Send its work back** (`--send-back STEP`), for a failed step that builds on a model
  step's work: the step it applies (`apply=`; for a [fan-in](evidence-driven-development.md#fan-in-steps), each step it
  applies that made work), else the model steps it runs after that
  committed work. Those are done again first, each from its own earlier work (merged onto
  the repository as it is now), told as external content what the failed step found
  (*Step review on worker found these problems in your work:* and its result) and your
  `--note`. Then the failed step runs again, on the new work. It is the rework a sign-off's
  **Ask for changes** does, with the failed step's result as the note. If the step it applies
  or opens as a pull request left no work (for a fan-in, one of the steps it applies),
  `--send-back` runs that model step first with your
  note, without an earlier patch. This also works if the later step was skipped because the
  model changed nothing. Without `--send-back`, resume simply retries the failed model step
  and runs what comes after it.
- Only the agent that ran it resumes a run, and not while the run, or a run resuming it, is
  still going. A tracked run goes on on its run issue on GitHub, taking up its steps' open
  sub-issues; an untracked one resumes untracked.
- `proofkin runs resume` runs the profile's agent, so that agent must not be running; it
  asks you for your sign-offs on the terminal. In the web UI, [**Resume…**](web-ui.md#web-ui-resume) on
  the run's plan card or in its evidence run does it. The web UI resumes a run with
  `POST /api/runs/{id}/resume` and `{"steps": {"review": {"how": "send_back"}}, "note": "…"}`
  (or `{"how": "again", "on": "@fast:app"}` for a step, `{"how": "again", "timeout": "2h"}`
  to run it with a new timeout, and `{"how": "again", "model": "claude-opus-5.5", "effort":
  "high"}` to run it on another model or at another effort), answering as `POST /api/plans`
  does. Beside `steps`, `"start_over": ["build"]` lists the steps that start over without
  their kept work (none when absent). `POST /api/runs/{id}/queued-resume` takes it too; a step
  it names that finishes before the resume is made is left out.
  `GET /api/runs/{id}/resume-preview` says what resuming it would reuse and run, how each step
  ended and the steps it runs after, and for each failed step the steps its work could be
  sent back to, what would run then, its timeout as it ran (`timeout_secs`), whether it
  can take another model (`takes_model`), its `provider`, the `model` and `effort` it runs
  with unless you choose others (its own, else the plan's, else its agent's model; null for
  its peer's default), and, when its timeout cancelled it, how long it ran and had
  waited (`timed_out`: `ran_secs` and `waited_secs`, null where its run didn't say); or
  why it can't be resumed (`refused`). In `steps`, each step with kept work has `kept_work`,
  as [its card](plan-view-data.md#each-step) has once the run is resumed: what it would go on
  from if the run were resumed now, each step where it ran. There, `elsewhere: true` says that a
  step starts over because of where it would run now, so it may go on from that work if it is sent
  to another place; left out otherwise. The resume decides it again when
  it starts. Such a step also has `apply`, the steps whose work it applies, if there are any: it
  starts over if one of them runs again, as when that work is sent back.
  If `placements_pending` is true,
  `GET /api/runs/{id}/resume-preview/placements` lists the other peers and folders each
  step can use as `{"failed": [{"step": "review", "places": ["@fast:app"]}]}`.
  For a step continuing an open pull request, the placement row also says whether its
  previous peer is available (`original_online`), checked alongside the alternatives.
  With `?step=review&model=big&effort=high` it lists only that step's places, on that model
  and effort (each optional; they need `step`), or says why it can't (`refused`).
  Both reads check the saved work independently and return 404 for a missing run.
  Starting the run checks the saved work and the chosen placements again, without using
  either preview response.
- A run is resumed once. Requests to resume it that arrive together start one run; the
  others are refused with 409, saying it is being resumed or was resumed. A manual resume
  takes over an automatic one that is still pending, and the boss then leaves that run alone.
- **A failed step of a run that still goes on** (#2961) needn't wait for you to notice that
  the run stopped. Its card says what happens next:
  - Where an [automatic resume](#what-the-boss-does-by-itself) will follow, the card says
    so and names the step it waits for: *Tries again when `add` ends (automatic resume 1 of
    2), with twice the time* (a step its timeout cancelled runs again with twice its
    timeout). A plan whose failed steps all wait for such a resume isn't under **Needs you**.
  - Otherwise the card offers **Try again when the run stops**, which queues a resume with
    the choices of the [**Resume…**](web-ui.md#web-ui-resume) dialog: the step, **Run it again** or
    **Send its work back**, a new timeout and, for a step with kept work, **Start over
    instead** (#4837). Proofkin makes the resume once the run's
    last step ends, and the card names the step it waits for. The queued resume can be
    cancelled before then, it is kept across a restart of the boss, and it replaces the
    automatic resume the run would have had. A plan waiting on a queued resume isn't under
    **Needs you** either.
  - **Try again now, with twice the time** (#2962) is offered beside it, only in a running run
    and only on a step that timed out after making progress (it left kept work or edits). It
    doesn't wait for the run's other steps: it runs that step again now, inside the same run,
    from its kept work and with twice the timeout that cancelled it (at most 7 days, when the
    button names the timeout instead). On another member than the one that kept that work, it is
    given the work as a patch, if there is one that member can take (#4837). The steps skipped behind it, which are otherwise final
    in a running run, go back to waiting, and run once the step passes. The run ends when all
    its steps are done, as before. The retry is saved with the run, so a restart of the boss
    keeps the step running again (or waiting) and the steps behind it waiting. A resume queued
    for the run no longer runs that step once the run stops; one that named only that step is
    cancelled. A step that failed for another reason, such as a check that found a problem, or
    one that timed out with nothing done or whose member kept none of it, doesn't offer it,
    and the action refuses it with the
    reason, which the card shows; use **Try again when the run stops** or resume it by hand for
    those. The boss answers **Try again now** within a few seconds (#4431); where the run's
    files already decide the refusal, it refuses at once, as above. When the run hasn't taken
    the ask yet, the card says the step was asked and changes when the run takes it. The page
    waits up to 10 minutes for the boss's answer. If it stops waiting, or the connection drops
    before the answer, the card says the boss
    may still try the step again, without the button, until the step's state changes (#4431).
    The boss logs one line for each ask: when it came, when the run took it and its answer,
    and, when the run took more than 10 seconds to take it, what the run was doing.
- While a run goes on, a step of it that failed can't run again yet, but you can queue its
  resume (#2961): `POST /api/runs/{id}/queued-resume` takes the same body as
  `POST /api/runs/{id}/resume` and names at least one failed step. It is refused for a step
  that hasn't failed, or that sends its work back with no model work before it, and with 409
  once the run has stopped (resume it then). Its answer
  (`queued`) has the `ask`, when it was queued and the steps the run still `waits_for`;
  `GET` shows it (null when none is) and `DELETE` cancels it. A run keeps one queued resume,
  the latest, in its folder (`queued-resume.json`), across restarts of the boss. As soon as
  the run's last running step ends, the boss makes that resume as **Resume…** would, and no
  automatic resume follows for that run. A run you cancel drops its queued resume.
- While a run goes on, each failed step's task in `GET /api/state` has a `retry` that says
  what happens next (#2961): its `kind` is `automatic` (the boss will resume it by the
  [rules for automatic resumes](#what-the-boss-does-by-itself), try `automatic_n` of
  `automatic_of`), `queued` (you queued its resume) or `offer` (it waits for you); `waits_for`
  lists the steps still running, and `mode` is `again` or `send_back`. `time_factor` is how
  many times its timeout the step runs again with: for `queued`, as the queued resume asks
  (1 when it sends the work back or gives no timeout); else 2 for a step its timeout
  cancelled and 1 otherwise. Such a step also has `timeout_secs`, the timeout that cancelled
  it. It updates when a step ends, a resume is queued or
  cancelled, or automatic resumes are turned on or off, and goes once the run ends. A step
  its timeout cancelled after it made progress also has `now: true` (#2962): **Try again
  now** is offered for it (see below). Other failed steps have no `now`. A step with kept work,
  however it failed, has `kept: true` (#4837): a resume queued for it can start it over instead.
- While a run goes on, `POST /api/runs/{id}/steps/{step}/retry-now` tries its failed step
  again now, in the run (#2962): the step runs again from the work its member kept, with
  twice the timeout that cancelled it, and the steps skipped behind it wait again. It
  answers within a few seconds (#4431). Once the run has taken the step and kept that, the
  answer has the `timeout_secs` that cancelled it and the `next_timeout_secs` it runs with.
  When the run doesn't take it within those seconds, the answer is 202 with
  `{"asked": true, "message": "Asked: the run takes it at its next look"}`: the ask stays
  with the run, which takes it at its next look, and asking again meanwhile joins it. The
  boss's log has a line for each ask, refused ones too, with when it came, when the run took
  it (or `never taken`), the answer and, when the run took more than 10 seconds to take it,
  what the run was doing.
  It is refused with an `error` that says why and a `reason`: `not_timed_out` or
  `no_progress` (400) for a step that failed another way or that has no kept work to go on from,
  `run_ended` (409) once the run has stopped, or stops before it takes the step (resume it
  then), and 404 for a run there isn't.
- `GET /api/state` lists the automatic resumes still pending (`auto_resumes`: the `run`,
  when it is due as `due_unix`, `try_number` of `tries`, and the `reason` it stopped) and,
  for each run that resumes another or is resumed, saved or still going, what it
  `resumes` and the runs it was `resumed_by` (`run_links`). A link of a run the boss resumed
  by itself says which try it was (`automatic`: `try_number` of `tries`); other links have
  no `automatic`. `GET /api/runs` adds both lists (`auto_resumes`, `run_links`) to its answer;
  `GET /api/runs?lists=true` answers only them, with the runs resuming now (`resuming`) and no
  saved run, for the task cards while the runs' section isn't in view.
  The agent keeps both lists and reads the saved runs for them again only once a run starts,
  is saved or ends, or a pending automatic resume is made, taken over or given up: while
  nothing changes, `GET /api/state` reads no saved run.

The boss also [resumes machine stops automatically](#what-the-boss-does-by-itself), with
the same reuse and evidence checks as **Resume…**. The new run shows inside the old run's
plan card, and their evidence runs link to one another. If the peer following an open pull request hasn't come back within an hour,
automatic resume moves the step to an eligible peer or has the boss watch it, but only
in the repository recorded for the step's folder. The feed names the new peer and why
it took over. Use **Resume…** to take over a run without waiting for the boss. To tell
whether a run was resumed, and why a second resume is refused, see
[Did it resume?](troubleshooting.md#did-it-resume)

<a id="step-answers"></a>

### A step that fails on its answer

A model that couldn't do its work still answers, and an answer alone doesn't show that the
work was done: a step that only reads or reports ends done whatever its model says. The boss
that runs the plan reads each model step's answer before it is saved as knowledge, proves a
claim or reaches a later step, and fails the step in two cases (#4569):

- **Its last line says so.** Each step a model runs is told to end its answer with
  `NOT DONE: <why>` when it couldn't do its work, and only then. The step then fails with
  `Not done: <why>`. Only the last line that isn't empty counts, starting with `NOT DONE:` in
  capitals: the same words earlier in the answer change nothing.
- **It doesn't match the step's `expect=`.** The step fails with the pattern and the model's
  answer, secrets redacted and cut at 8,000 characters. An empty answer never matches.

When the repository moves on while a step works and its model runs again only to resolve the
conflicts, the answer from before that run counts, unless that run itself ends with
`NOT DONE:`. If that run leaves conflict markers and the step has an attempt left, the next
one removes them, and the answer from before counts again. A step whose branch a resumed run
makes again from its kept work isn't held to its `expect=`, as its model only resolves
conflicts, but a `NOT DONE:` still fails it.

```text
sync @alice:notes expect=*synced* Sync the two calendars, then say "synced" and what changed
report after sync @alice:notes Write what changed to today's note
```

A pattern is plain text without spaces, never a regular expression. `*` stands for any text,
line breaks included; every other character stands for itself, so `.`, `?` or `[` is only
that character. It is matched against the **whole answer**, letter case and the blank space
around the answer ignored: `expect=synced` takes only the answer *Synced*, and a word
anywhere in the answer is `expect=*word*`, as in `expect=*synced*`. It also takes
*not synced*, so ask for words that only a finished step says, and say in the step's text
which words to answer with. A pattern without any `*` takes nothing but the whole answer, and
a model rarely answers in one word: the plan check warns that the pattern must match the
whole answer, and the plan still runs. The plan check refuses `expect=` on sign-offs, team
steps, pull request steps, `@workiq` steps and other steps no model runs, when it is given
twice, and when the pattern is empty.

A [scheduled plan](#scheduled-plans) with neither claims nor `expect=` gets a warning: see
[a scheduled run that proved nothing](#a-scheduled-run-that-proved-nothing).

The step's card says why it failed, and the run fails with it. A step that fails this way
isn't tried again by itself: it gets no further attempt, no stronger model and no other peer,
the steps after it are skipped, and the boss doesn't resume the run on its own
([what the boss resumes](troubleshooting.md#when-the-boss-resumes-on-its-own)).
On a `NOT DONE:`, the worker stops there and doesn't run the step's checks. When the model
also left conflict markers or files the step may not change, the step's error gives the
model's reason first, then those files. A check that stops for a reason of its machine, such
as a full disk, doesn't save an answer that fails the step.
The run fails with the step even when its other steps prove every claim, and one without claims
isn't shown as *PR checks passed*, though its pull request merged. A step that fails this way in
a team's run fails the run that asked the team too. What the step's worker would learn from it
into its [memory](accounts-and-profiles.md#digital-workers) waits until the boss takes the
answer, and is dropped when it doesn't.
**Resume…** still runs it again when you ask. The reason and the answer are the model's
words, so they stay off GitHub and Azure Boards wherever the step's answer would.

**Older peers.** The worker never learns the pattern: it gets only the step's task, and the
boss reads the answer itself. A worker from before this release doesn't say where its model's
answer is, so the boss takes its last attempt, by the lines that number the attempts. When
those don't agree with the attempts its signed record counts, or another model took over, the
step fails with `can't be checked: upgrade Proofkin on that worker` rather than being held to
an earlier attempt's words. A note such a worker adds after the answer can hide a last line
`NOT DONE:`, it goes on to the step's next attempt after one when its checks fail, and its
memory learns from the step at once. The record of a team's plan leaves `expect=` out, for
older releases that would read it as part of the task.

### What the boss does by itself

While the boss runs, it resumes a plan that stopped because a peer stopped or could
not be reached, the worker reported a stopped model run or check (such as a timeout or
an out-of-memory error), or GitHub still refused a pull request push after its retries,
or a step's own `timeout=` cancelled it (#2961): such a step runs again with twice the
timeout it ran with, at most 7 days. Such a resume goes on from the newest work the timeout
cut short, as a manual one does ([resuming a run](#run-resume)): on the member that kept it
while that one is online and may take the step, else from a patch the boss hands on, else the
step starts over and its card says why.
A dropped connection alone doesn't stop a step: the boss gives the worker up to 15 minutes
(900 s) of awake time away, added up over its drops while the step waits until it stays back
that long, to reconnect before failing the step, and a step whose model has started keeps
that wait. A worker that comes back without the step (its agent restarted) gets it again
once, if it can still take it ([more](internet-p2p.md#plan-step-reconnect)). A squad step queued on a
worker whose model hasn't started doesn't wait: it moves at once to another connected
member that can run it ([squads and plans](#squads-and-plans)). The boss waits five minutes
before the first resume and twenty before the second. A squad step goes to another able
member, using the least loaded machine first, from the squad as it is then. A step a model runs,
pinned to a peer that is offline, on standby or asleep, doesn't stop its plan: it waits its
grace period (`move-after=`, 10 minutes by default), then moves to a squad it can run in,
its card saying where and why ([a pinned step follows its squad](#plan-move)). With
`pin=strict`, or for a pinned step that doesn't move, such as a pull request or team step,
it fails as before, and the named peer has up to an hour from the stop to reconnect. A pull
request step first waits up to 15 minutes for the member that holds its branch
([more](pull-request-branch-holder.md)). It doesn't hold back the resume: if no other online
member can make that branch or take its kept work, or the step is pinned to that member, the
new run starts, its other steps run, and that step waits for the member there. Meanwhile the
branch isn't moved and its steps aren't run again. The automatic resume isn't spent while the member is away, and its
card says to start that member's machine or Resume later. The run is yours only once the
member has been away for 2 hours, or past its usual return if it is
[usually away](usual-absences.md) then
([more](pull-request-branch-holder.md#how-long-an-automatic-resume-waits), #4013).
The feed then names the member and since when.
Time a step or a pull request round spends merging main into its work or resolving the
conflicts that brings counts apart from its `timeout=`, as queue time does, up to as long as
its timeout. If its timeout still cancels it while it merges (it merged longer than its
timeout, or a member on an older release doesn't say when it merges), the boss runs it
again by itself, once, with twice the timeout it ran with, at most 7 days
(`timeout=2h` runs again with `timeout=4h`); a pull request step goes on with its pull
request ([merge time and timeouts](merge-time.md)). A second timeout fails it.
The time the runtime runs a step's checks after its model counts apart from its `timeout=`
too, with no limit of the timeout's: each check keeps its own. A step its timeout still
cancels while it runs them (a member that doesn't say so, only its words show it) runs again
once the same way ([check time and timeouts](check-time.md)); a step runs again so once
in all.
A [fan-in](evidence-driven-development.md#fan-in-steps) (`apply=a,b`) that ran out of time
escalates as one whose check failed does (#3830): its automatic resume runs it on the plan's
code model, at that model's effort, not again on its light model. The code model is the one
most of the steps it applies use, with the first one's on a tie. If none of them names one,
it is the code model of the folder's [plan conventions](plan-conventions.md), else its
agent's default. It goes to a member of its squad (the plan's squad for that folder, if it
named a peer) that offers that model, on another machine than its first try's where one can
take it. With `pin=strict` it never moves: it runs on the code model on its own peer if that
peer offers it. Its card and record say `join ran out of time on <light model>; trying again
on <code model>`. When no member offers the code model, or the peer it is pinned to doesn't,
it stays on its light model and the line says why; so it does when the plan check refuses
the move, as for Microsoft 365 content on a peer without the grant. A paused member that
offers the code model counts: the step waits for it if no other does. When the code model
names no effort, the plan's `effort:` applies. A fan-in that ran on the code model already
moves only to another effort, and the line names both. The step that opens its pull request
on the same peer moves with it. A fan-in that a resume gave a model or
effort keeps it when it runs out of time. Its card in **Tasks** and on the plan graph also counts the files its merge left conflicted (*Its merge left 3 conflicted files for
its model*), once its member says so.
A resume places steps as a run does: a squad or `#any` step doesn't go to a
member whose provider refused its model at session start in the last 30 minutes
(`proofkin plans model-refusal <minutes> --profile boss` changes this), or whose model list
lacks the model or is empty, and a step pinned to a peer that refused its model waits for it,
saying why on its card
([A peer whose provider refuses the model](troubleshooting.md#a-peer-whose-provider-refuses-the-model)).
Such a refusal uses up no attempt and never stops a run, so it starts no resume. After the
boss restarts, a step its run sent again that comes back **stopped: boss no longer waits for
it** within 20 minutes of the boss's start goes again as new work in the same run, with
**Resumed automatically** on its card
([a plan run goes on after its agent restarts](#plan-resume)). Each
resume's reason and try number are in the feed (on the terminal, in the output) and the
evidence run. After two automatic resumes the boss tells the owner if the plan stops again.
Checks that ran and failed, rejected sign-offs, cancelled runs, and work a model says it
can't do wait for the owner.

While the run still goes on, a failed step's card says when an automatic resume will follow:
the step it waits for, which try it is (*1 of 2*) and, for a timeout, that it runs again
with twice the time. Where none will follow, the card offers **Try again when the run
stops**, a [queued resume](#run-resume) that replaces the automatic one. Plans waiting on
either aren't under **Needs you**.

Automatic resumes are on by default. Change this in the **Plans** card or with
`proofkin plans auto-resume on|off --profile boss`. To turn them off for one plan, add
`resume: off` to its text. Manual resumes are still available. How to tell that a resume
happened, or is still to come: [Did it resume?](troubleshooting.md#did-it-resume)

**Fix main first** (#1879, on by default for a boss): the boss takes the open issues labeled
`P0` of the repositories it links as urgent work, triages them, starts the plan that fixes main
and holds other merges until it passes; see [Fix main first](#fix-main-first) below.

The boss can also [answer your plan sign-offs](#squads-and-plans) when you turn on **delegated
sign-offs** in the **Plans** card or run `proofkin plans delegate on --profile boss`.
This is off by default. With **Delegated knowledge approvals** on (**Settings › This agent**,
also off by default), it approves for you a step's share of a topic beyond its
[sharing scope](knowledge-sharing.md#5-delegated-knowledge-approvals), only of a topic
that holds no Microsoft 365 content and isn't marked personal.

Pull request merges wait for you by default. Settings › GitHub and the tracker has one
**Merging** card (#1198): three switches that each show whether they are on, with what they
do under them, and the pull requests held one by one.

- **Merge pull requests automatically** (or `proofkin plans merge auto|owner --profile boss`):
  the boss merges a plan's pull request with your GitHub account once its CI passes and its
  sign-offs are approved. Off, you merge them on GitHub. On, you still merge those of a project
  or a repository that [keeps merges with its owner](#keep-merges-and-sign-offs-with-the-owner).
- **One at a time (merge queue)**: see [the merge queue](#the-merge-queue) below. It is
  disabled while automatic merges are off, and says why.
- **Hold all merges**: for a release; see [Holding merges](#holding-merges). Its line says
  **Off**, or **On: held by you since 09:00 · 2 ready and waiting**.
- **Held pull requests**: each pull request held one by one, linked, with its plan and step,
  who held it and when, and **Release…**. With none held it says to use **Hold merge** on a
  step's card in Tasks.
- **Worker reviews before merging** (#4770): for each linked GitHub repository, whether its
  merges wait for
  [a worker's review of the head](pull-request-steps.md#merge-only-after-a-workers-review), off
  by default. A review by an agent that did the work doesn't count. **Change** turns it on or
  off and sets how long a merge waits, 60 minutes to start with.
- **Lessons pull requests** (#2462): each linked repository's open
  [development lessons](skills.md#the-boss-merges-lessons) pull request, linked, with who
  merges it (`auto`, `ask` or `off`), why it waits and when the boss looks again. **Check now**
  asks the boss to check that repository right away and refreshes the list. **Approve merge…**
  shows when the boss asks for your approval (the default); **Hold** stops it merging until you
  **Release…** it. It is separate from the plan switches above: a lessons pull request needs
  neither **Merge pull requests automatically** nor a plan. When its checks fail or a review
  thread asks for changes, the boss has one of your own peers
  [repair it](skills.md#the-boss-has-lessons-pull-requests-repaired) (#2816), as the
  repository's **Repairs** setting says: **Automatic**, **Ask me** or **Off** (#2889). When none
  of your own workers can, the row says so, names **Address now…** first (one round on a worker
  you pick, after you confirm, granting nothing lasting) and marking a peer yours second (repairs
  then start by themselves, and the peer also gets Microsoft 365 as you, knowledge topics and
  MCP servers), and names what your own peers miss (#3995); with **Automatic**, the **Needs
  you** strip lists the pull request while it waits for this choice. **Address
  now** runs one round with a worker you pick
  ([details](skills.md#the-repair-mode-and-address-now)). After **Approve merge…**, the row says
  only that it is approved, at the head you approved. Under its
  row, the card shows the worker, the round, what the worker last said, the head the boss
  verified, the rounds in a row that left it as it was and when the next starts, and a warning
  with why the boss stopped. The worker changes only the pull request's lesson lines: a round
  that would change code, tests or checks is never pushed, and stops the repair. Under `ask`,
  it says the repaired head still waits for your approval. A round survives the boss's restart
  (#2848): the card says the worker keeps it running, waiting for the boss to come back, and
  once the boss rejoins it, that it rejoined after the boss restarted. When no peer can repair
  it, not even with a round you confirm, the boss says why for each connected peer that shares a
  folder linked to the repository, such as one that isn't yours and is paused (#2854). Each repository's repair setting
  (#2889), next to its merge setting, says whether the boss starts repairs by itself:
  `automatic` (the default), `ask` (the row says what needs a repair, and **Address now** runs
  one round) or `off` (the row says only why it waits); set it with the repository's **Lessons**
  button. **Address now…**, on a row that needs a repair with none running, runs one counted
  round in every mode: it lists the workers that may repair it first, then each other peer with
  what it misses, and you pick one. A peer that isn't yours runs it only once you confirm it:
  the confirmation says that for this round it pushes with its own GitHub account, under the
  lessons-only scope checks and the merge gate, and **Mark yours…** opens its allowlist entry
  instead.
- **Dependabot and Renovate pull requests** (#2529): a switch for each linked GitHub
  repository that lets the boss [take over](pull-request-steps.md#dependency-bots-pull-requests) its dependency
  bots' pull requests whose CI fails, and merge those whose CI passes once their diff passes
  a review, off by default. Under it are the bot pull requests the boss handled, linked, with
  what it did: taken over by which plan, merged or added to the merge queue, waiting for you
  (a major version update, or a diff the review held) or couldn't be taken over, and why.
  **Take over…** on one that waits or failed asks first, then starts its plan now.

With automatic merges on, the boss
uses its own GitHub account for the repository (the one it connected the repository to, else
its profile's), not the folder agent's, and only merges once the
plan's sign-offs are approved, but for those that run after the pull request step, directly
or through other steps: they start only once it is merged, so they don't hold it (#1510).
While a sign-off holds a ready pull request, its step names it in place of who merges it,
for example **ready to merge once sign-off `ok` is approved**. The boss checks GitHub again
and pins the merge to the ready head commit. If it can't merge, the step says why and waits
for you. The boss tries each ready head once; a later commit can be tried when it is ready.
It comments on automatic merges and records them in the feed and audit log.

**Changes to `.proofkin/` wait for you** (#2300). The boss never merges on its own a pull
request that changes the repository's `.proofkin/` (its skills and plan conventions: a file in
it, or one moved out of it), whoever started the run and though its step doesn't say
`merge=owner`. A person merges it. The boss's
[lessons pull requests](skills.md#the-boss-merges-lessons) are the one exception: the boss
merges one only when it changes nothing but the development skill's lessons. Before a ready
pull request joins its merge queue or is merged, the boss reads the files its ready head
changes, on GitHub or
Azure DevOps, again within a minute when the host fails for a moment. When one is in
`.proofkin/`, or it can't read them all, it leaves the merge to you: the step's card says *the
boss left the merge to you: it changes .proofkin/, a change the boss never merges on its own*,
naming the file, and the step waits for you. Merge it, close it, or approve its change with
**Merge as owner…** (below) to have the boss merge it. **Try the merge again** has the boss read
the files again: it helps when a read failed, but a `.proofkin/` change still waits for you.

**Merge as owner** (#3040). When the boss leaves a `.proofkin/` change to you, the step's card
and confirmation name the head, base branch and base commit for your approval. The card shows
the files in `.proofkin/` the pull request changes (added, changed, deleted, or moved in or
out) and their diff, as the host gives it (a long one
is cut on the card; the pull request has all of it). The run shows under **Needs you** until
you approve it. **Merge as owner…** asks first, naming the files, then approves that change:
the note goes, and the pull request joins its merge queue and merges in its turn, after the
checks every other pull request gets. Each time the head or base commit moves, or the pull
request targets another branch, the boss reads its `.proofkin/` change again (#3366).
If the change is the same, your approval stands and the merge goes on. When it differs, or the
branch no longer changes `.proofkin/` at all, the boss drops your approval and records that;
a change there then waits for you again. When the boss asks again after a base change, the card
explains why and shows the new change for you to review. A file the host shows no patch
for (a binary file, or one whose diff is too large) counts as changed at each new head or base.

- Only you approve it: from this computer, or signed in at an allowed host with the profile's
  own GitHub account. A request signed in with another GitHub account, with the link alone at
  an allowed host, or from the stand-in gets `403`. The web UI asks
  `POST /api/plans/{id}/steps/{step}/merge-as-owner` with the files and `diff_hash` its card
  shows: `409` when the boss hasn't left such a change to you, when a saved card still needs
  its base checked, or when the diff differs from the one sent (look at it again).
  Approving the same change again, at the same head and base, changes nothing; approving it
  at a later base replaces the earlier approval.
- The approval is kept with the run (with who, when, the head, base branch and commit, files and
  hash), so a restart of the boss keeps it, and the audit log records it (kind
  `owner_merge`) and any drop. A run resumed from this one asks again.
- The boss never merges a `.proofkin/` change without a matching approval: **Try the merge
  again** doesn't skip the `.proofkin/` check.

**Merge as owner…** asks first and names the files: Cancel or Escape changes nothing. A
confirmation drawn before the change differed is refused, and the card says why.

**When GitHub refuses a merge** (#1132):

- **Refusals that pass are tried again.** GitHub sometimes refuses a merge that works
  moments later: "Base branch was modified" (main moved while GitHub was merging), a server
  error or no answer, a secondary rate limit, or "not mergeable" while it is still
  computing mergeability after main moved. The boss tries again after 10 s, 30 s and 60 s.
  Before each try it checks the pull request as it did for the first (same head, CI green
  on it, no open review thread, not a draft). If an earlier try merged it after all (its
  answer was lost), the boss records that merge once and doesn't merge again.
- **Other refusals aren't.** A required review or check, a merge method the repository
  doesn't allow, a conflict or a head that moved: the merge is left to you at once.
- **The note says when and what.** For example: *the boss left the merge to you: GitHub
  refused the merge at 20:46 (base branch was modified; tried 4 times): …*, followed by
  GitHub's last answer. The step then waits for a person, from that time.
- **Try the merge again.** A step whose merge the boss left to you shows **Try the merge
  again** on its card. Use it, `proofkin pr merge <number|url> --head <sha> --profile boss`
  (this needs the boss's web UI running) or `POST /api/pr/merge` with
  `{"pr": "1115", "head": "<sha>"}`: the boss checks the pull request and merges it as it
  would have done itself, with the same audit record and comment. You can still merge it on
  GitHub. The ask is bound to the head you looked at (the card sends the head it shows, and
  says "Approves exactly head *SHA*" beside the button): one
  that is missing or that isn't the pull request's head now is refused (409, with
  `"reason": "changed"` and the head now, which the card shows as "Changed since you looked
  — review again"), and the boss merges only that head, so a push
  after your ask is left to you again.
- **One merge at a time per repository.** The boss's merges into one repository never
  overlap, across its plans: the next starts once the one before it finished, and checks
  its pull request again, waiting for GitHub to compute its mergeability against the new
  main. With the merge queue this is the queue's order; with the queue off it still holds.

#### The merge queue

With automatic merges on, the boss's **merge queue** merges ready pull requests in turn per
repository, each tested on the latest main; when several are ready, it tests them together
in batches, so a busy repository merges several per CI run (#1174). It is strict by
default; change it with
**One at a time (merge queue)** in Settings › Merging or with
`proofkin plans merge-queue strict|off --profile boss`. On, each pull request is brought up
to date with main and merges only after its CI passes again: slower, but two pull requests
can't break main together. Off, each merges as soon as its CI passes: faster, but pull
requests that pass at the same time can conflict or break main. The boss reads main again
right before each merge, but GitHub's merge API pins only the pull request's head, not main,
so a merge made by hand in that moment can still slip in. Turn on **Require branches to be up
to date before merging** in the base branch's protection rules: GitHub then refuses a merge
whose head doesn't hold the latest main, which makes the check atomic (#3115). It costs the
batches' savings: a batch merges each pull request at its own head, which doesn't hold the
batch's earlier merges, so GitHub refuses every member after the first, and the boss brings
each pull request up to date and runs CI on it alone, one at a time. Choose between the safety
and the shared CI runs.

- A ready pull request (the sign-offs that hold it approved, its CI passed, and none of the
  files it changes in `.proofkin/`: [those wait for you](#what-the-boss-does-by-itself))
  joins its repository's queue, in the order the pull requests became ready. The others
  wait while the first one merges, or while a batch is tested.
- **Batches.** When two or more pull requests of a repository are ready, the boss tests up
  to 4 of them together, from the front of the queue: it builds a branch
  `proofkin/queue/<n>` from main with each one merged in, in queue order, and CI runs on it
  once. If CI passes, the boss merges them in that order, each pinned to the head CI tested,
  so main ends with exactly the tree CI tested; then it deletes the branch. Each plan
  comments on its pull request's merge and audits it, as for a merge the boss makes alone,
  even when the step saw the merge and ended before GitHub answered the boss: the run then
  goes on until the batch says it merged it (#1878). Change the size
  with `proofkin plans merge-queue strict --batch <n> --profile boss`; `--batch 1` keeps one
  at a time. A pull request that conflicts with main or with those before it in the batch
  takes its turn alone (below), and so does one GitHub refuses to merge, with those after
  it; if a member's head changes or it leaves the queue, the batch stops and the others are
  tested again. The boss reads main again before each member's merge and each retry, and
  compares it with the commit the batch's own last merge made: if someone else moved it, for
  example a merge by hand right after one member's merge, the batch stops without merging
  the next one and is made again on the new main (#3115).
- **A failing batch is split.** If CI fails on a batch, the boss tests its first half, then
  single pull requests, to find the one that breaks it: the others merge, and the one left
  takes its turn alone, with main merged in and CI on the merge. When CI fails there, it
  leaves the queue for its CI-fix round, as below. Its card names it as the one that breaks
  the batch for up to an hour, for example **it broke batch proofkin/queue/3 for acme/app: it
  left the merge queue for its CI-fix round, and joins it again at the end once ready**.
- **Trains** (#3041). While the first pull request's CI runs on its main merge, the boss
  builds a train on a `proofkin/queue/<n>` branch: main, the first one's head, then the next
  ready ones in queue order, with one CI run. The first one keeps its place. When CI passes
  on the train and the first one merges at the head that was tested, those after it merge on
  the train's passing CI, in queue order, without a CI run of their own on the new main. If
  the first one's head changes, it fails, or it waits for more than CI, or one after it is no
  longer ready, the train no longer counts and the pull requests are tested again; a batch
  or train made while one before it stepped aside stops once that one is back in line. A
  failing train is split as a failing
  batch is, and the card of the pull request that breaks it says **it broke train …**. A
  train needs CI on the batch branches, as below.
- **CI must run on batch branches.** The boss reads the repository's GitHub Actions
  workflows. When none runs on pushes to `proofkin/queue/**`, it keeps one at a time and the
  card says what to add, for example **2nd in the merge queue for acme/app, after #5 · one
  at a time: CI doesn't run on batch branches: add 'proofkin/queue/\*\*' to the push
  branches of .github/workflows/ci.yml**. For example:

  ```yaml
  on:
    pull_request:
    push:
      branches: [main, 'proofkin/queue/**']
  ```

  The boss reads the workflows again every 10 minutes, so batches start once that is on
  main. On GitHub the boss makes the branch with one push for its start and one for each pull
  request it merges in, so CI also starts on the commits before its head. To run it once, give
  batch branches a concurrency group of their own that cancels in progress, as Proofkin's own
  `ci.yml` does:

  ```yaml
  concurrency:
    group: >-
      ci-${{ github.event.pull_request.number
      || (startsWith(github.ref, 'refs/heads/proofkin/queue/') && github.ref_name)
      || github.sha }}
    cancel-in-progress: >-
      ${{ github.event_name == 'pull_request'
      || startsWith(github.ref, 'refs/heads/proofkin/queue/') }}
  ```

  If CI still doesn't start on a batch branch within 10 minutes, the queue goes back
  to one at a time and says so. Proofkin's own workflows run on batch branches as on `main`:
  `ci`, the Windows tests' `test-windows` and the UX check's `ux` (each one aggregate over its
  parts or shards, [the UX check](web-ui.md#the-ux-check)) run on every push to `proofkin/queue/**` and
  cancel the run of the push before, so a batch is checked once, on its head. On Azure Repos, the boss itself queues the pipeline of each
  required build validation of main on the batch branch, so batches need one there
  ([Merge-queue batches](azure-devops.md#merge-queue-batches)).
- A pull request that takes its turn alone (no other is ready, CI doesn't run on batch
  branches, or a batch split it out) merges only when its passing CI ran on a commit that
  contains the current
  base branch (main). GitHub's pull request CI tests the head merged with main as main was
  when CI ran: a pull request that merged meanwhile can break the combination without a
  conflict. If main moved since, the boss asks the step's folder agent to merge main into
  the branch, as for a conflict (with a `Fix the merge of main into <branch>` commit if the
  merge fails the step's checks). When main merges in without a conflict, the agent runs
  only the step's own checks on the merge (not ones that run the whole test suite, nor the
  folder's pull request checks): the pull request's CI runs the rest on it. A check that
  fails there runs again at main on the same agent; if it fails there too, the failure is
  that machine's, not the merge's: the round says so in its comment and the step's feed,
  makes no fix for it, and leaves it to the pull request's CI. If the agent can't merge main
  in (it runs a release older than v0.53.0,
  isn't connected, or hasn't pushed within 5 minutes), the boss merges main in itself
  through GitHub's **Update branch** (a merge commit, only while the head is the one it
  checked; on Azure Repos, a merge commit Azure DevOps makes,
  [likewise](azure-devops.md#bringing-a-queued-pull-request-up-to-date)). Either way
  CI runs again, and the pull request keeps its first place while it
  does, for up to an hour; the next ready pull requests are tested on top of it in a train
  (below) rather than waiting for a CI run of their own. GitHub's **Ready to merge** isn't
  enough: it doesn't know main moved since the pull request's CI ran.
- **Without its step's peer, and in a batch** (#3115). Under the strict queue, a pull request
  without its step's peer (a resumed run whose agent is gone) merges only in its turn and
  only when its head holds the latest base; otherwise it waits, unmerged, and says why, while
  the boss updates its branch through GitHub and its CI runs again. A batch reads the base
  again before each member's merge and each retry; when someone else moved it, the batch
  stops and is made again. GitHub's merge API pins only the head, so only branch protection's
  **Require branches to be up to date before merging** makes the base check atomic on GitHub's
  side: turn it on for the base branch ([more](troubleshooting.md#why-is-my-pull-request-waiting-in-the-merge-queue)).
- **A pull request waiting for more than CI lets the next one go first** (#3041). One whose
  agent resolves a conflict with main in a round, or that waits for anything but CI on its
  head, steps aside: the next ready pull request that may merge takes its turn, and the one
  that stepped aside gets its place back among the others once it is ready again, however
  long its agent's round took, then merges when its CI passes on the new main. If merging
  main in through GitHub hits a conflict, that pull request steps aside the same way for the
  step's conflict round. If GitHub refuses the update for another reason, the merge is left
  to you.
  The boss reads the pull request's state before and after the update, and when a merge
  fails: one its owner merged meanwhile leaves the queue as merged, with no note, and one
  that was closed says so (*the boss didn't merge it: the pull request was closed without
  being merged*).
- A pull request whose CI fails, or whose CI on the merge runs longer than an hour, leaves
  the queue (a CI-fix round runs for a failure), and one that waits for
  a person (an unresolved thread, a person-only update, a conflict nobody could resolve)
  leaves so the others go on. Each joins again at the end once ready. A step with
  `update=off` that is behind main is left to you.
- A pull request the boss watches without its peer (its folder's agent is gone, for example
  in a resumed run) takes its place in the queue like the others: it merges only in its
  turn, and only when its head contains main as read again right before the merge, and
  meanwhile says **ready to merge; waiting for its turn: 2nd in the merge queue for
  acme/app, after #5**. If main moved, the boss merges main in through GitHub's **Update
  branch** (on Azure Repos, a merge commit Azure DevOps makes), keeps its place, and merges
  once CI passes on the new head
  ([#3115](https://github.com/mcbelton/proofkin/issues/3115)).
- The plan card and `proofkin runs show` show the place, for example **2nd in the merge
  queue for mcbelton/proofkin, after #1082**, or the batch, for example **in batch 2 of 3
  with #1159 and #1170 · CI on the batch, 4 min so far** (before CI: **the boss is building
  the batch**; after: **CI passed on the batch; the boss merges it in order**), or the train,
  for example **in train proofkin/queue/4 for acme/app, 2nd of 3, on top of #5: waiting for
  CI on the train, 4 min so far, and for #5's own CI; then it merges right after #5 with no
  CI run of its own**, and while
  main is merged in, what the queue
  waits for and since when, for example **1st in the merge queue for acme/app: waiting for
  CI on the merge: the boss merged main in through GitHub (its agent runs v0.50.0); it
  keeps its place**. One that stepped aside says which pull request it lets go ahead of it,
  for example **… it lets #9 go ahead of it, and gets its place back once ready again**.
  The queue lives in the boss profile's
  `merge-queue.json`, shared by its running plans; an entry whose plan stopped without
  taking it out is dropped after 5 minutes.
- `off` keeps the earlier behavior: each ready pull request merges as soon as its CI
  passed.
- In a [project](#projects-an-app-of-several-repositories), a plan's ready pull request in a
  repository whose changes land later stays out of its queue until the plan's pull requests
  in the repositories that land before it have merged, and then joins at the end: each
  repository's queue keeps the order its pull requests became ready in.
- A pull request whose project or repository
  [keeps merges with its owner](#keep-merges-and-sign-offs-with-the-owner) stays out of the
  queue, or leaves it when the setting changes, so the others go on without waiting for you. A
  batch asks again right before each member's merge.

#### Holding merges

You can say "not yet" to one pull request, or to every merge for a
while, for example during a release (#1125):

- **Hold one pull request.** Use **Hold merge** on a running pull request step's card, or run
  `proofkin pr hold <number|url> --profile boss` (this needs the boss's web UI running). Add
  `merge=hold` to the step in the plan text (the builder's **Start with its merge held**) to
  start it held. While held, the step keeps the pull request up to date and ready: conflicts,
  CI fixes and review rounds go on; the boss doesn't merge it. The card says **Merge held: pull
  request #1190 is ready to merge. Held by you since 20:58. The boss merges it once the hold is
  released and CI is green.**, or, until then or while a sign-off holds it too, **Merge held:
  waits for you once its pull request is ready.** For a merge left to you, it says the pull
  request is ready for you to merge, and that releasing the hold leaves the merge to you.
  **Release hold…** in that notice, **Release…** in Settings › Merging › Held pull requests, or
  `proofkin pr release <number|url> --profile boss` lets the boss merge it once ready,
  through the merge queue. In the web UI a release asks first (**Release the hold on #1190?
  The boss merges it as soon as it's ready: CI passed and sign-offs approved.**), and it
  isn't in Hold merge's place next to **Pause step**, so a click meant for that can't
  release it (#1198). A hold is kept with the run, so it survives restarts of the boss
  and of the step's agent; `merge=hold` holds the step once per run, so a released step
  stays released after a restart.
- **Held time doesn't count against the step's timeout** (#2607). The time a step spends with
  its pull request ready and its merge held, by its own hold or by **Hold all merges**,
  counts as waited, not run, so a hold longer than the step's `timeout=`, overnight for
  example, doesn't cancel it. Its card's Timeout line says so (*Timeout: ran 1 h of its 3 h,
  not counting 4 h 40 min with its merge held*), and its timing reports the held time as
  waited. The progress line still says **merge held by you**, and releasing the hold merges
  as usual. Time before the pull request is ready (conflicts, CI fixes and review rounds), and
  other work the step does while held, still counts against its `timeout=`.
- **Holds survive a resume.** A run that resumes a stopped one, whether resumed
  automatically after its member stopped, by **Resume…** or by a lead's `resume_run`, keeps
  the merge holds and step holds of the steps it reuses or runs again, with the same who,
  from where and since when. Its card shows **Release hold…** as before, and the audit says
  each hold **carried over from plan N's run R** (#2454). If a hold can't be carried over,
  for example because the plan no longer has its step, each pull request step the new run
  runs holds its merge itself, saying why, until you release it. A paused plan stays paused.
  A run saved before #2454, which kept no holds, carries the merge holds the audit log says
  it had, including those the web UI audited for its step's pull request; its step holds
  weren't audited, so they don't carry over. `proofkin runs resume`, and an automatic resume
  on an agent without its web UI, refuse a run that would carry a hold only the web UI
  releases: resume it there. A lead's hold that carried over isn't released by its review
  round: release it yourself.
- **Hold every merge.** Turn on **Hold all merges** in Settings › Merging, or run
  `proofkin plans merge freeze --profile boss`. No plan's pull request merges; each open pull
  request step's card says **All merges held**, by whom and since when. Turning the switch
  off asks first (**Release all merges?**); it, or
  `proofkin plans merge thaw --profile boss`, ends that; pull requests held one by one stay
  held. The settings API is `GET`/`PUT /api/plans/merge-freeze` with `{"frozen": true}`.
- **The queue skips held pull requests.** A held pull request leaves its repository's merge
  queue, and joins it again at the end once released and ready. A merge the boss already
  started isn't stopped.
- **Records.** Each hold and release, and each freeze and thaw, goes to the audit log and the
  feed, with who did it and where from (#1198): the web UI, the command line or the API, for
  example **Merge hold released by you from the web UI: step ship**. The audit record's
  `from` is `web_ui`, `command_line` or `api`; another client of the API may send
  `"from": "api"` or leave it out. A lead session's hold and its review's release say `lead`
  (**from the lead tools**), and a lead's hold released on its own (its review round ended,
  say) no place (#2339). The pull request gets one comment per change of its own hold
  (**Merge held by the owner** / **Hold released**), once even across restarts; a freeze
  doesn't comment.

Why a pull request waits: [Why is my pull request waiting in the merge
queue?](troubleshooting.md#why-is-my-pull-request-waiting-in-the-merge-queue)

**Automatic peer upgrades** are off by default. Turn them on in the **Plans** card or
with `proofkin plans upgrade-peers on --profile boss` (`off` to stop). The boss asks
each older peer that allows it once per announced version, and again only when it refused
because another agent of its install was upgrading it
([agents that share one install](internet-p2p.md#shared-install-upgrades)). The peer waits until it's idle
to install exactly the boss's version and restart. A newer boss release replaces the one it
waits for, and a peer that waits past the drain time (an hour) gets no new squad, `#any` or
fallback steps until it upgrades, though it still takes the pull request and its rounds for
a branch it holds (see `proofkin plans upgrade-drain`). Steps pinned to it that become ready
meanwhile [wait for its upgrade](internet-p2p.md#pinned-steps-wait-for-the-upgrade), for a
limited time. The time it has waited survives the
boss's restart, and its card and **Settings › Peers** say how long it has waited and what holds
it: a step's own run, or a pull request round in progress. After a drain limit (3 h by
default, configurable), its pull request rounds go to another member of its squad too, and
it upgrades between rounds
([more](pull-request-branch-holder.md#a-peer-that-holds-branches-upgrades-between-rounds)).
A peer holding a branch that a pull
request step of a running plan is about to take is asked only once the step has taken it
([more](pull-request-branch-holder.md#the-boss-holds-back-the-upgrade)).

#### Asking code owners for approval from a `pr` step

When a repository's rules need an approval from someone else, the boss can tell the people who
can give it in a Teams channel
([#4783](https://github.com/mcbelton/proofkin/issues/4783)). It is part of the `pr` step, so a
plan needs no line for it: the step opens the pull request and fixes failed checks and review
comments, and when only someone else's approval is missing it reports that to the boss, which
sends the message if you turned that on for the repository
([when it is sent, who is named and what it holds](pull-request-steps.md#asking-code-owners-for-approval-4783)).
The step keeps waiting as before, and after the approval the boss merges or leaves the merge to
you, as the merge setting says.

- **A plan can only turn it off.** `tell=off` on a `pr` step sends no message for that pull
  request, and is the only value the option takes; `approvers=none` asks no one either. The plan
  check refuses a step that tries to turn it on, or that names a channel, a person or text,
  because a model drafts plans. Which channel gets the messages, and for which repository, is
  your setting in **Settings › Merging**, never the plan's or the repository's.
- **The step's card** says where its message stands: waiting to send (with **Not this one**,
  which stops it for that pull request only), sent, can't send, or may have been sent. A worker of
  an older version leaves the card saying that it doesn't report that an approval is all that is
  missing, and nothing is sent for it.
- **A message never delays the step.** One that fails or is refused never fails or delays it.

### Fix main first

When main breaks, a repository's workflows can open an issue labeled `P0`, as Proofkin's own
do (*CI is failing on main*, *Windows CI is failing on main*, *UX check is failing on main*,
*Whole-page clock check is failing on main*, #1877), and close it once main passes. With
**Fix main first** (#1879), the boss takes these issues as urgent work, ahead of feature work: it tells a flaky test from a real break, starts
the plan that fixes it, and holds other merges until main passes. The details:
[Fix main first](fix-main-first.md).

- **What it watches.** The open issues labeled `P0` of each repository the boss links
  (`proofkin repo list`), read with the profile's GitHub account: a minute after the boss
  starts, then at once when a workflow run completes on a repository's default branch or an
  issue there is labeled `P0`, as the repository's GitHub event subscription hears. It still
  looks as a safety net: every minute while a repository's subscription is down, every 5 to
  10 minutes while all are up (every minute while it waits for a re-run's result). It takes
  each issue once, across restarts too, comments on it that it took it and what it will do,
  and says so in the feed and the audit log. It takes a `P0` issue a person opened only when
  its author can push to the repository. A github.com repository's event subscription wakes
  it when a workflow run completes on the default branch or an issue is labeled `P0`, and
  then the timer is only the safety net (every 5 to 10 minutes while it listens; as above
  while it doesn't), see [GitHub events](github-events.md).
- **One agent per issue.** Your agents share your GitHub account, so the take comment ends with
  a hidden marker naming the agent's endpoint id. An agent leaves an issue another of your
  agents took to that one, posting no take comment of its own, and takes it over only once that
  agent hasn't acted on it for an hour (the one that took it refreshes its marker every 20
  minutes). Once that agent finds the issue real (its **Real** comment or its marker says so),
  the agent that left it holds the repository's merges too. Each agent reads who holds the
  issue again right before it re-runs, comments a verdict or starts a plan, so of two takes
  GitHub listed late, only the first acts.
  [More](fix-main-first.md#one-agent-per-issue).
- **The triage.** For an issue a workflow opened about a failed run on main, or a person's that
  links a run of the repository that failed on main: if another of your agents or a person
  already re-ran that run, its newer attempt answers it, and the boss re-runs nothing and waits
  for that attempt's result. Else the boss checks whether main has recovered (below), then
  looks for a newer run of that workflow on the failing commit, or an earlier one, that
  passed. Without one, it re-runs the run's failed jobs once (`gh run rerun RUN --failed`) and
  waits for the result; if GitHub refuses because a re-run already runs (HTTP 403, *This
  workflow is already running*), it waits for that one. Neither is a verdict by itself: the
  issue is judged from that attempt's result, flaky if it passed and real if it failed. Nor is
  a server error, a rate limit or a timeout: the next look tries again, and finds the attempt
  if GitHub started it.
  - **Recovered** (a run of that workflow on a newer commit than the failing one passed):
    before it calls a failure real, and again before it drafts the plan, the boss reads the
    completed runs of the same workflow on the default branch. Newer is by the branch's
    history, not by when a run ended: a re-run of the failing commit's run may end after the
    runs of later commits. If the newest run on a commit that comes after the failing one
    passed, main has recovered: the boss closes the issue as recovered, naming that run and its
    commit, drafts no plan and holds no merge (a merge hold it already set is lifted). It does
    this whoever re-ran the failing run, even when the re-run's attempt failed too. If that
    newest run failed instead, the break is real on its commit. The last pass it names is the
    newest passing run, not an older one.
  - **Flaky** (the newer run, or the re-run, passed): it comments so on the issue, labels it
    `flaky`, removes `P0`, and drafts a plan at priority **high** that makes each failing test
    deterministic. The plan fixes why each test fails without a change (a race, a hang, an
    order between tests); it never raises a timeout or adds a retry.
  - **GitHub's failure** (#3120): an issue that says a job was *cancelled after running past
    its time limit* in an attempt of the run, followed by the line `GitHub kept its log: yes`
    or `no`, says `No other job failed.` and lists no failing tests, is GitHub's failure, not
    the tests'. The boss re-runs that run's failed jobs once, though the attempt ended
    cancelled. If that passes (or a newer run passed), it closes the
    issue with no `flaky` label and drafts no plan; if it fails again, the issue is **real**.
    An issue that also lists failing tests is triaged as before.
  - **Real** (the re-run failed again, and no newer run has passed): it comments so, and drafts
    and starts a plan at priority **urgent**. The plan's first step, `find`, finds the merge
    that broke main by testing the merges since main last passed, and ends with `Broke main:
    #N` or `No merge broke main` and why. The plan fixes the break forward in a pull request
    that closes the issue.
    - **The evidence is in the `find` step's text.** Steps can't run `gh` in their sandbox, so
      the boss reads with its own GitHub account, and puts in that step's text, what the step
      can't fetch: the names of the failing jobs, the tail of each failing job's log (as a
      CI-fix round gets it), and, when the UX check failed, its failures from the small
      `ux-summary` artifact (else from `ux-report`): the failing screens and their errors. A
      part it can't read is named there as missing.
    - **The `fix` step builds on `find`'s result, not on a patch.** `find` only reports, so
      `fix` runs `after find` without `apply=find` and gets find's result. A later step, such
      as the review or the pull request, applies the repair's change.
  - **A person's `P0` issue that links no failed run on main** skips the triage: its plan is
    urgent, and it holds no merge, since `P0` also means a release or the boss is blocked.

  One break gets one plan. Another workflow's real `P0` issue in the same repository is noted
  on the issue the running plan works on, and gets a plan of its own only if it is still open
  once that plan has ended. When a draft or a start fails, the feed says why, and the boss
  tries again 30 minutes later.
- **Resolved, it cleans up.** Once the boss's plan for the issue has ended, a plan on the issue
  passed with its pull requests merged, and main's run passed again, the boss closes as not
  planned the step issues that earlier tries on the issue left open, comments **Resolved** on
  the issue and closes it, so the earlier tries' run issues can close too (#2813).
  [More](fix-main-first.md#when-main-is-green-again).
- **The revert asks you first.** If no fix has merged within 2 hours of the boss finding main
  really broken, it [proposes a revert](fix-main-first.md#the-revert) only for the pull
  request `find` named, quoting the verdict. It waits while the fix is in review or shipping,
  and never guesses from the number of merges. It comments the
  proposal on the issue, says it in the feed and the audit log, and sends you an approval
  request (**Approvals**). Approved, it starts an urgent plan that reverts that pull request;
  rejected, it leaves main to the fix and doesn't ask again for that issue. The boss never
  reverts on its own, even with Fix main first on. Change the limit with
  `proofkin plans fix-main-first on --revert-after 60 --profile boss` (minutes).
- **The hold.** While a real break's issue is open, the boss merges no other pull request of
  that repository. A held pull request's card says *held: main is failing (#7)*; with the
  strict merge queue it keeps its place, and the pull requests after it that may merge take
  their turns before it.
  - **What still merges**: the pull request whose `Closes` names the issue (its step has
    `issue=owner/repo#7`), since it fixes main; and one its plan's owner releases with **Merge
    anyway…** on its card, which asks first (`POST /api/pr/merge-anyway` with
    `{"pr": "12"}`). The feed and the audit log record a release, and only that pull request
    goes on; a new break holds it again.
  - **When the issue closes** (the fix's pull request closes it, or the workflow does when
    main passes), the boss sees it within 5 minutes, and the held pull requests go on in their
    order.
  - **A flaky issue holds nothing**: the triage removed its `P0`. Nor does a person's urgent
    issue, which links no failed run on main.
- **Where you see it.** The Health card has a line for each repository whose main is
  failing, *main is failing (#7): plan 41, 2 pull requests held*, and one for each flaky issue
  whose plan hasn't ended, *flaky: #8*, each linking its issue. A plan drafted from a `P0`
  issue links it first on its card, as *P0 issue #7*.
- **The setting.** Only a boss runs Fix main first by default. An agent is a boss when it runs
  plans for you: it has squads, workers on its allowlist that it delegates to (peers it doesn't
  let delegate to it, while no peer may delegate to it), or plan runs of its own, not those Fix
  main first started. A worker, which only runs the tasks its boss delegates to it, has it off
  by default and leaves `P0` issues to its boss. Your choice
  overrides the default, for a boss or a worker: `proofkin plans fix-main-first on|off
  --profile NAME`, **Settings › GitHub and the tracker › Fix main first** (it shows *On* or
  *Off* as it stands for the agent, set or by default, as `proofkin plans fix-main-first
  --profile NAME` without `on` or `off` does, with why), or `PUT /api/plans/fix-main-first`
  (`{"enabled": false}`). When it is off, nothing happens: the agent takes no issue, re-runs
  nothing, drafts no plan, holds no merge and proposes no revert.

**Priority labels.** A repository's priority labels set how soon a plan for one of its issues
runs, in the priorities of [plan priority](#plan-priority). They need no setting.

| Label | Priority |
| --- | --- |
| `P0` | urgent |
| `P1` | high |
| `P2` | normal |
| `P3`, `P4` | low |

- **Drafting.** A plan drafted for an issue, by the boss, a lead or **Plan › Draft** with its
  issue, takes its priority from the issue's priority label (the most urgent, if it has
  several). Without one, it keeps the priority the drafter gives it, as [plan
  priority](#plan-priority) (#1839) says: normal, unless the goal or the issue says how much
  the work matters.
- **Severity.** The issue's severity label (`Sev1`, the most severe, to `Sev4`) goes to the
  drafter as context, with the issue's text and labels. It doesn't set the priority.
- **Relabeling.** Each time it looks for `P0` issues, the boss also reads the priority labels
  of the issues whose plans wait or run (the issue a plan tracks with `track:`, else the first
  its steps name with `issue=`). When one changes, the boss sets that plan's priority to the
  new label's, the audit log keeps it, and the feed says so: *Plan 9's priority is now low
  (was high): issue acme/app#21 is labeled P3 now*. Removing a priority label leaves the
  plan's priority as it is, and a flaky issue's plan stays high, though the boss removed its
  `P0`.

### Keeping the machine awake

While this agent has a plan running or is doing a task for a peer, it prevents idle
sleep. It never keeps the display on, and lets the machine sleep two minutes after the
last work ends. By default it does this only when plugged in, checking the power source
every minute while needed. A machine without a battery counts as plugged in.

Change **Keep this machine awake** in the **Plans** card, which shows whether the agent
is keeping the machine awake and why. Or use `proofkin plans keep-awake off --profile boss`
to turn it off, `plugged-in` to restore the default, or `always` to keep it awake on
battery too. Microsoft warns that staying awake on a Windows Modern Standby laptop can
drain its battery quickly, even with the lid closed. On Linux, keeping the machine awake
requires `systemd-inhibit`.

If the machine runs on battery, its power source is unknown, or Proofkin can't keep it
awake while a plan or peer task is running, the feed warns that sleep could stop the
work. Choose **Keep awake on battery** in the warning to set `always`. The warning is
shown once until the agent is keeping the machine awake or is idle again, and never
with `always` or `off`. If you turned on sign-off notices (`proofkin workiq notices mail`
or `proofkin workiq notices teams`), the same warning goes there once too. It includes
work counts, not work contents, and doesn't interrupt the work.

### Plans learn from their runs

When a plan finishes without being cancelled, the boss's own model writes up to five
one-line suggestions for future plans. It asks at medium reasoning when the default model
allows it, and at the usual default effort otherwise. The model sees runtime facts: which
peers ran the steps, how long they took, why attempts ended, check results and times, sign-off
rounds and notes, and moves between squad members. It also sees each step's kind and what its
time measures (a `pr` step's time is GitHub CI, review and merge, and it has no checks of its
own), the model and reasoning effort the step asked for and ran with, its `timeout=`, attempts
stopped by the model's time limit, time spent waiting for a task or check slot, a pull
request's CI rounds with the names of the failing checks, its conflict and review rounds, work
taken up again after the agent restarted, and whether the run resumes an earlier one (and
which automatic try it is). It never sees step output, check output or Microsoft 365 content.
Failure reasons are redacted and limited to 300 characters; notes from sign-offs on marked
work are left out. The model is asked for lessons a plan can act on (step size and order,
peers, models and effort, checks, attempts and time limits, sign-offs), not about CI's own
speed. It also gets the run's [bottleneck flags](evidence-driven-development.md#run-bottleneck-flags) from the
run's ledger: where its time or premium requests went to waste, each with its evidence and the
plan change that would have helped. It is asked to learn plan conventions from them: how large
a step is, how many attempts it gets, and which model each kind of step runs on
([what each flag suggests](plan-conventions.md#what-a-runs-bottleneck-flags-suggest)).

The model also sees the lessons the drafter reads, with their ids, and says which ones the
run confirms or contradicts. Each lesson keeps those counts after its id
(`lesson:ID confirmed:N contradicted:M`); a run counts once for a lesson, even if its
retrospective runs again after a restart. The drafter, and later retrospectives, leave out a
lesson contradicted more often than confirmed, unless you marked it useful or pinned it.

New lessons appear at the end of the run's report under **Lessons** and go into the
**Knowledge** topic `plan-lessons`, with the run's id and date. The run is saved before
the model is asked, so stopping the agent while it writes them keeps the run's evidence.
The model has up to five minutes to answer. If the lessons can't be saved, the feed says so.
A lesson already there
(ignoring case and punctuation) isn't added twice. The topic keeps the newest 50 (never pushing out a pinned lesson or one you added) and
retains Microsoft 365 sensitivity labels from the runs, so a step's `context=` only
shares it with recipients who may have those labels, as with `save=`. The drafter
reads up to 20 as advice: pinned lessons first, then the most confirmed, then the newest,
leaving out those you marked not useful and those contradicted more often than confirmed
(unless you marked them useful). They don't change the plan check.

You have the last word on the lessons. Open `plan-lessons` in **Knowledge**: each lesson
shows the run that taught it (or that you added it), how often later runs confirmed and
contradicted it, and whether the drafter reads it. **Useful** keeps it read even when runs
contradict it; **Not useful** stops the drafter reading it; **Pin** has it always read,
before the others (pinning takes back Not useful, and Not useful unpins). Press a pressed
button again to take it back. **Add lesson** takes one in your own words, one line of at most
300 characters; runs then confirm or contradict it like the others. The dialog follows
[the UX guidelines](ux-guidelines.md): the buttons are toggles a screen reader hears as
pressed or not, named for their lesson, keep the focus and say *Saving…* while they save;
the field has its label above and hint below, errors show inline in the agent's words
keeping what you typed, and the colors meet WCAG AA in both themes. The page needs the topic
to open it, so the first lesson of a profile without one comes from a run or from
`proofkin kb lesson add`. In the terminal, `proofkin kb lesson list --profile P` shows the
same, and `add`, `useful`, `not-useful`, `unmark`, `pin` and `unpin` do the same changes
(the page uses `PUT /api/kb/plan-lessons/{id}` with `{"feedback": "useful" | "not_useful" |
"none"}` or `{"pinned": true | false}`, and `POST /api/kb/plan-lessons` with `{"text": ...}`,
with its access token). Marks are kept after the lesson's id, as `useful`, `not-useful` and
`pinned`.

Add `retro: off` to a plan to skip that run's retrospective, or use
`proofkin plans retro off --profile P` to stop writing lessons for that profile (`on`
to start again). A profile with no model signed in skips retrospectives and says so once.
Existing lessons remain. To remove an individual lesson, open `plan-lessons` in
**Knowledge** and choose **Delete lesson** (**Delete topic** there deletes every lesson), or
find its id after `lesson:` in
`proofkin kb show plan-lessons --profile P` and run
`proofkin kb remove plan-lessons --lesson ID --profile P`. Removing a lesson doesn't
rewrite the report of the run that added it.

Planning lessons are about plans. **Development lessons** are about one repository's code:
what its merged plan pull requests had to learn by failing (their CI-fix and review rounds,
and the checks a step failed and then passed), proposed to the repository's development skill
by a pull request a person reviews and merges. The model is told each is one line of at most
300 characters, and a lesson is never cut mid-word: a longer one keeps its first whole
sentences that fit when they still say it (at least half of it), and otherwise is refused as
`TOO_LONG`, with that reason in the gathering's [audit](commands.md#audit-log), as is one whose first
sentence alone is over 300. They are on by default and turned on or off per
repository with `proofkin repo lessons on|off --repo R`, and who merges their lessons pull
requests with `proofkin repo lessons merge auto|ask|off --repo R`; `retro: off` and
`proofkin plans retro off` don't change them. How they are gathered, redacted and proposed,
and how they differ from planning lessons:
[Development lessons](skills.md#development-lessons).

### Drafting a plan with a model

Your profile's own model can write a plan for you, from a goal in your words or from a
GitHub issue, knowing the peers, folders, checks, squads and skills you may use. You review the
plan, then run it yourself. The model puts a step any peer sharing the folder can do on the
built-in [`#any:folder`](#squads-and-plans), unless your goal names a peer or a squad, or
asks for [the agent itself](#draft-agent-itself), so a profile with no squads gets plans that
wait for no one peer. Sign-offs still go to a person
(`@me` or `@name`), never to `#any`.
For a plan that does a sub-issue's work directly, the model gets its parent from GitHub
so it can use the parent in `track:`.
When an issue calls for adding a Rust crate or changing a Cargo dependency, the drafter
puts `deps` first in the `verify=` list of the step that edits `Cargo.toml`, rather than
asking the model to run Cargo in a separate step.
The drafter is told the paths no task may touch (credential files, tool configuration that
could run code, and paths outside the step's folder) and that the plan check refuses a step
that asks to change one, so a step names such a path only to read it (after *Read first*,
*Follow* or *see*). It is told too that a step changes a repository's `.proofkin/` files only
by naming each one, and that the boss then leaves its pull request for you to merge
([What tasks may do](security-model.md#what-tasks-may-do)).
The drafter is told when a project or a repository
[keeps merges or sign-offs with its owner](#keep-merges-and-sign-offs-with-the-owner), and the
draft says so whatever the model wrote.
Where a connected peer offers the [`e2e` check](commands.md#end-to-end-ux-tests-e2e), the
drafter is told which folders have it, and each drafted step that changes files in `ui/` or
`e2e/` gets `e2e` after its other checks in `verify=`. That happens only when a peer the step can
go to (its peer, or a member of its squad) offers the check in the step's folder, with full
access there, and can itself take the rest of the step: its other checks, its model and its
machine. It never happens where it would cost the step its fallback squad: where a member other
than the step's own peer could take the step now, but none could with `e2e`. An `e2e` the model
wrote is taken out there too, unless the plan conventions ask for it. A step that only reads
those files, or is told to change nothing, doesn't get it. The step's own instructions then say
how its model runs the check before it finishes, and one spec of it where the worker's
`run_check` can.

The drafter is told what each target (each connected peer, `#any` and each squad) offers: the
models its members let a step ask for, their defaults, the reasoning efforts they allow, the
context windows they allow (the largest only where a member allows it), and what each model
costs (Copilot's premium requests a session; Claude and Codex have their own price). It is
told the policy's pick for each kind of work there, and gives each model step the model,
reasoning effort and context window its kind of work needs: mechanical changes (a version
bump, a rename, a claims file fix) the smallest capable model at low, docs claude-sonnet-5.5
at high, code the strongest coding model at high, and cross-cutting design and security or
privacy reviews the strongest at max. A step runs on the normal context window, and on the
long-context tier (`context=max`) only for a large context, such as big diffs or many files.
A Copilot model run stops after an hour of work, so the drafter splits a step expected to
need more than about an hour of its model's time into smaller steps, or gives it
`attempts=3` with its `verify=`. A review step, which reads the whole change, often passes
that hour, so the drafter gives it `attempts=2`; the plan check notes a review step with
`attempts=1`. A review step fixes what it finds and reports what it changed, unless your goal
asks for a report only ([a review that changes nothing](evidence-driven-development.md#review-that-changes-nothing)). A model or effort your goal names holds, and a repository's
plan conventions can give kinds of work your own model and effort (`models:`), which hold
over the picks. A plan's own `model:` and `effort:`, and a step's own `model=` and `effort=`,
hold over `models:` in turn: Proofkin doesn't rewrite them. The plan check
refuses a step whose model or effort no member of its target offers, and shows each model
step's premium requests and the plan's total before it starts
([what the plan check holds](model-policy.md#what-the-plan-check-holds)). A pull request
step's CI-fix and review rounds pick their model and effort by what each is about
([model picks for plan steps](model-policy.md)).

When your goal or issue describes features in one folder that build on each other, the
model can draft them as one plan. It gives each feature its own pull request step and
makes the next feature wait for that pull request to merge.

<a id="draft-agent-itself"></a>

Steps run on peers, never on the agent that drafts the plan: `@me` only approves
(`approve @me`), and the plan check refuses `@me:folder`. When your goal asks for the agent
itself ("this agent itself", "the boss"), the drafter is told to put that work on one of the
agent's own [digital workers](accounts-and-profiles.md#digital-workers), which run on its
machine: the connected one with the folder and the MCP servers the work needs, such as
`@devbox-keeper:devbox-desk`. It is told to pin the step there with `pin=strict`, so that
neither a repository's plan conventions nor the worker being away moves it to a squad. When
none clearly fits, or several do, it is told to ask you which one, naming them
([questions](#draft-questions)). It also sees the names of the agent's own shared folders,
each marked as not runnable by steps
([#4488](https://github.com/mcbelton/proofkin/issues/4488)).

When parts of the work don't need each other's work, such as code in one area and its docs
or tests in another, the model lays them out in parallel: a step of its own for each part,
with no `after` between them. A [fan-in step](evidence-driven-development.md#fan-in-steps) on a light model (the mechanical
pick, at low effort) then joins their work, with `after` and `apply=` naming each, only to
merge it and resolve any conflict. The review applies the fan-in's work, and the pull
request step after the review opens one pull request with all of it. Steps that build on
each other's work stay in order (`after`, with `apply=`).

In a draft from the Plan box (`POST /api/plans/draft`), the drafter is also told the
tracker's other open issues that no plan running here works on (at most 50, with their
labels, as the board shows them). It takes into the plan those that change the same area or
files as its work, or that build on it or it on theirs, each with `issue=` on the step that
does its work, so the pull request closes it, and leaves the others out. A plan's pull request
closes every issue its steps name, so each issue it takes in needs its own step with `issue=`.
When it is unsure
whether an issue belongs, it leaves it out and asks you about it, naming it
([questions](#draft-questions)).

A repository can keep **plan conventions** in `.proofkin/plan-conventions.md`, beside its
skills: its default squad, where checks run (`ci` or `local`), each step's `verify=` checks,
whether plans wait for overlapping work, how many steps a change gets, the labels its
pull requests get (`pr_labels: windows`), and the model and effort each kind of work runs on
(`models: docs claude-sonnet-5.5 high`). The drafter fetches your linked repositories'
clones first ([the boss's linked clones](lifecycle.md#linked-clones)), reads them as each repository's
default branch has them on origin (`origin/main`), not from a working copy that may be
behind, names the commit in the draft's first lines
([where it finds them](plan-conventions.md#where-the-drafter-finds-them)), and applies
them to every plan for their folders, so a goal needs no conventions note. The plan check
warns, without refusing it, where a plan you write by hand departs from them, naming the
convention, or opens no pull request where they ship work through them, and offers **Apply
the conventions**, which fixes it all at once
([docs/plan-conventions.md](plan-conventions.md#how-the-plan-check-warns)). Their `pr_labels:` go on the pull
request steps of their folders in plans you write by hand too: the boss adds them when it
sends the step ([labels](pull-request-steps.md#pull-request-labels)). What to write in them comes from the runs:
each run's [bottleneck flags](plan-conventions.md#what-a-runs-bottleneck-flags-suggest)
say where it waited, or spent premium requests it needn't have, and what a plan and its
conventions could do about it. A plan changes `.proofkin/plan-conventions.md` only through a
step that names it, and its pull request waits for you to merge
([changing them with a plan](plan-conventions.md#changing-them-with-a-plan)).

For each available folder, the drafter sees the median, 90th percentile (p90) and count
of the last 40 passing steps in each [role](plan-conventions.md#timeouts-by-role) across
members ([#4402](https://github.com/mcbelton/proofkin/issues/4402)). The boss reads the
newest 200 [run ledgers](run-ledger.md), counting the placement that passed. If that
placement went on from the one before it, it counts the time of both, and so on back: a
step that **Try again now** runs from its kept work, one handed to another member with its
work, one done again from its work for changes asked for or problems found in it, a branch
made again from kept work, or a pull request taken over. Earlier tries don't count when the
step started over, as a model step does when a resume runs it again, nor does work reused on
resume. It uses the time charged to `timeout=`. Where the ledger lacks that clock reading, or the boss
restarted during the task, it estimates from model, CI and other task time, excluding
queue, pause, sleep and post-model check time. That estimate can't separate out merge holds
or time merging the base branch. Missing or unreadable records are skipped.

The draft gets at least the p90 rounded up to a multiple of 5 minutes and any higher
convention minimum, up to `7d`. A step without a `timeout=` gets one only when its default is
shorter ([Timeouts by role](plan-conventions.md#timeouts-by-role)). The model is asked to
allow more for a large step.
With fewer than 10 passes for that role in that folder, it uses its own estimate subject
to the convention minimum. The plan check compares against the **unrounded** p90:
at 73 minutes a `timeout=73m` gets no p90 warning, though a draft gets at least `75m`.
When the boss [automatically resumes](#what-the-boss-does-by-itself) a step that timed
out after making progress, it still doubles the timeout, up to `7d`.

With `wait: overlapping`, a drafted plan waits for the plans running here that have started
and the open pull requests that change the same files. An overlap only in the repository's
shared docs makes no plan wait: README.md and CHANGELOG.md, or those the conventions'
`shared:` line names as `CODEOWNERS` patterns, such as `shared: README.md, docs/**`. If the
pull requests then conflict there, the later one's
[pull request step](pull-request-steps.md) updates its
branch and resolves the conflict. Nor does a plan that hasn't started make another wait,
unless both reach their start at once: when it is about to start, the same check makes it
wait for the overlapping plans that started before it, and for those that reach their start
with it and come ahead of it ([plan priority](#plan-priority)), so whichever starts first
goes first. A plan whose pull requests have merged and whose remaining steps, such as a
sign-off, can't change files makes no plan wait. The plan check shows both kinds of
overlap, only in shared docs and with a plan that hasn't started, as notes, with no fix to wait for
them; those only in shared docs fold into one info note at its end, which names each of
their plans and shared docs once, collapsed in the web UI until you open it. The warning
about an overlap that makes a plan wait counts the files it shares and how many are shared
docs (*Shares 2 files with plan 1381 (...), 1 of them a shared doc, which makes no wait*), and
lists those that make it wait first, then the shared docs, apart.

- **In the web UI:** in Plan mode, **Draft with a model…** (beside **Start from a
  playbook…**) opens the plan editor on its **Describe** view:
  - Say *What should the plan do?*, name an issue if you like (`#42` in the main
    [tracker's repository](lifecycle.md#tracked-work), or `acme/reports#42`) or a work item in Azure
    Boards (`ado:acme/shop#42`, no GitHub sign-in needed:
    [Drafting a plan for a work item](azure-devops.md#drafting-a-plan-for-a-work-item)),
    and pick **Provider**, **Model** and **Reasoning** as in **Run task** on **This agent**.
    Choose a provider your profile is signed in to, then keep its defaults or pick an
    allowed model and reasoning level. Then press **Draft plan**.
  - **Drafting has its own defaults** (issue #4403), separate from this agent's default for
    tasks: *high (drafting default)* in **Reasoning**, and the same in **Model**. Set them
    in **Settings › Models and providers › Drafting plans**. A model that doesn't support the
    level takes the nearest it does, and the list says which. The model is saved for
    the provider drafts run on, the first you are signed in to; another provider starts on
    this agent's default model for it. They apply to [every draft that names no model or
    effort](#drafting-defaults), the backlog's and the Lead's included, not only to
    **Describe**'s.
  - The **+** under the text box attaches images, documents, knowledge topics and links for
    the model to read ([Attachments in a message](web-ui.md#attachments-in-a-message)).
  - **Model** lists what your profile's accounts offer. On an agent that only delegates,
    Copilot's list starts loading the first time you open **Describe**. You can draft
    with the default while it loads. If listing fails, opening **Describe** again retries it.
  - While the model writes, the view says so: *copilot's model (claude-opus-5.5) is
    writing the plan*, then *try 2 of 3: fixing 2 problems*. Under it, *Drafting for 2 min
    10 s · at high this usually takes 2 to 5 minutes* counts the time. The usual time comes
    from this agent's recent drafts at that reasoning level, and is left out when there are
    too few.
  - **Stop** ends the draft and the model's run on the agent. The editor, the goal and your
    note keep their text, and you can draft again at once. If the agent can't be asked to
    stop, or doesn't have the draft yet, **Describe** says so and the draft goes on: press
    **Stop** again.
  - **Each try may take 20 minutes.** Past that the draft ends. If an earlier try wrote a plan,
    you get that plan, and **Describe** says that the last try was stopped. Otherwise it says
    that the draft ran too long and suggests lower reasoning or a smaller goal.
  - The plan goes into the editor's Builder and Text views, checked as usual, with the
    problems it still has. When the editor already holds a plan, it asks before replacing
    it.
  - With a plan in the editor, Describe also asks *What should change?* (for example, "add
    a review by #qa before the sign-off"). The model gets the plan and your note and
    returns the full [revised plan](#draft-revisions), keeping the rest word for word.
  - What the model couldn't settle shows as **The model's questions** (see [Questions, not
    placeholders](#draft-questions)): the draft is in the editor, and **Describe** stays on
    screen with a field for your answer under each question, above *What should change?*.
    Answer what you can and press **Draft plan**. The model gets the plan, your answers and
    your note if you wrote one, and writes the whole plan again, with no *Replace the plan?*
    question first. A question you leave empty stays open, and the questions the new draft
    still has show again. With none left, the plan shows in the editor's views as after any
    draft. Opening the editor on another plan drops the questions.
  - **A drafting session keeps every answer** (issue #2728). **Describe** remembers each
    question and answer of the session, across all rounds, and sends them all with every
    redraft: the answers on show as `answers`, and every earlier question and answer as
    `earlier_answers`, oldest first. The earlier ones show folded, as **Your earlier answers**
    (N), N being how many there are; a question asked again shows once, with your latest
    answer. The drafter keeps each as your decision and writes it
    in the plan as a `// decision:` line, which every later redraft keeps ([Decisions the
    plan keeps](#draft-decisions)). So an answer from round 1 still holds in round 3.
  - **A clear break starts a new session** (issue #2894). Answers belong to one piece of
    work, so **Describe** drops the earlier ones, and sends no `earlier_answers`, only on a
    clear break:
    - the issue field names another issue, or is cleared;
    - the goal is emptied before you type a new one;
    - you press **Start over**, the button in **Describe** that starts a new drafting
      session by hand and drops the earlier answers. It shows once a draft has asked you
      something or you have earlier answers.

    Editing the goal's words keeps the earlier answers, and so does an issue field that names
    no issue or work item, such as a typo that **Draft plan** refuses. When answers are dropped,
    **Describe** says so in a status line: *Your answers to the draft for #N aren't sent
    with this one*, or *Your answers to the earlier draft aren't sent with this one* when
    there is no issue. The line stays until the next draft. So replacing the plan in the
    editor with a draft for another issue never sends the first issue's answers, and the new
    plan carries none of them as `// decision:` lines. That holds too for a break while a
    draft is still being written: the questions it comes back with belong to the session
    that ended, so the next draft sends none of their answers.
  - **Discard matches the editor as it opened.** After **Back to the conversation** ›
    **Discard changes**, the draft the browser keeps matches the plan editor as it opened,
    so **Describe** opens on the issue the editor opened with (from **Board items** or an
    issue), or with no issue. It never brings back an older kept issue.
  - **Closing the editor ends the session.** The answers live only in the open editor's
    memory: closing it clears them, and Proofkin keeps them nowhere else, not in the
    browser's storage or cookies and not on the agent. Opening it again starts a new session
    with no earlier answers, and closing it also clears the questions on show and what you
    typed under them. Nothing is lost by that: the plan in the editor keeps its
    `// decision:` lines, a later redraft keeps them, and the check still flags a redraft
    that drops one.
  - **A dropped decision is a problem before Run plan.** When a redraft no longer has a
    `// decision:` line of the plan you sent, the editor's check lists it with the plan's
    other problems, naming the decision, until the plan has the line again. It counts in
    the *still has N errors* message.
  - **Run plan** stays your click, with the editor's check and tracking choice.
    The model leaves tracking to you; if a draft says `track: off`, **Describe** tells
    you. It starts the plan whatever mode the message box is in, as after a page reload
    brings it back in **Chat** (#2459): the box switches to **Plan** and the plan goes. When
    the plan is empty, the page is signed out or the box is still sending, the editor stays
    open and says why beside its buttons.
  - An issue or work item the agent can't read is refused before any model is asked:
    **Describe** says why next to its field (*Couldn't read work item 42 of acme/shop: …*)
    and keeps what you typed.
- **From the command line:** `plan draft` prints the plan, or writes it to `--out`, then
  the questions the draft leaves open (`question: …`) and its problems, including a
  `// decision:` line of the `--from` plan that the new plan dropped. Answer the questions
  in a `--note` with `--from` the plan, as below. It exits 1 while errors remain. Choose a
  provider with `--using`, or override its defaults with `--model <name>` and
  `--effort <level>`. With
  `--project <name>`, it drafts for a [project](#projects-an-app-of-several-repositories)
  of several repositories.

  ```powershell
  proofkin plan draft "Add CSV export to the reports page, with tests" --using copilot --model claude-sonnet-5.5 --effort low --profile boss > csv.plan
  proofkin plan draft --issue acme/reports#42 --using claude --profile boss --out issue-42.plan
  proofkin plan draft --issue ado:acme/shop#42 --profile boss --out work-item-42.plan   # an Azure Boards work item
  proofkin plan draft --from csv.plan --note "add a review by #qa before the sign-off" --profile boss --out csv.plan
  proofkin plan draft "Let customers see their orders" --project shop --profile boss --out orders.plan
  ```

- **For other agents:** the `draft_plan` MCP tool (`goal`, `issue`, `plan`, `note`, and
  optional `provider`, `model`, `effort`, `project`) answers the plan, its problems and its
  `questions`; to answer them, it takes the plan again with a `note` that gives the answers
  ([Connect other agents](connect-other-agents.md)).
  `run_plan` still runs a plan, so an agent can draft one, show it to its user, then run
  it.
- **The API:** `POST /api/plans/draft` with `{goal, issue?, id?, provider?, model?, effort?, plan?, note?, answers?, earlier_answers?, project?, images?, attachments?}`
  answers `{plan, problems, questions, provider, model, effort, tries, untracked?, offers?}`.
  `questions` lists what the draft leaves open for you, a string each, at most 10 of one
  line: `[]` when nothing is open. `answers` are your answers to an earlier draft's
  questions, `[{"question": "...", "answer": "..."}]`: at most 20, each with the question it
  answers, and a blank answer is left out. They go into the prompt as your decisions
  ([questions](#draft-questions)), and with a `plan` they can stand for the `note`.
  `earlier_answers` is the same list, `[{"question": "...", "answer": "..."}]`, for every
  earlier round of the drafting session, oldest first, at most 100. A question the
  latest `answers` (or a later earlier answer) answers again keeps only that answer, and
  earlier answers don't stand for the `note`. They go into the prompt as decisions to keep
  ([decisions](#draft-decisions)). The server stores no answers. With no
  provider named, the first signed-in provider writes it. Omit model or effort to use the
  profile's [drafting defaults](#drafting-defaults) (**Settings › Models and providers →
  Drafting plans**; effort high unless changed), which `/api/plans/draft/defaults` answers.
  With an `id` of your own, `POST /api/plans/draft/cancel` [stops the draft](#stopping-a-draft).
  Issue references can be a number, an `owner/repo#N` or `host/owner/repo#N` string such as
  `corp.ghe.com/acme/app#497`, an issue's URL, or for an Azure Boards work item
  `ado:organization/project#N`. With a `project`, they mean what they do in a plan of it
  ([which issue `issue=` and `track:` mean](plans.md#projects-an-app-of-several-repositories)):
  a bare number is the project's tracker or its only repository, and the draft asks which
  repository when that isn't one ([which issue a draft is for](#draft-issue)).
  Invalid or disallowed model and reasoning choices, too many answers, and an answer
  without its question are refused with HTTP 400 before looking up an issue or asking a
  model. An issue or work item it can't read is refused with
  HTTP 400 and `"field": "issue"`, its `error` saying why. Progress goes out as events.

<a id="stopping-a-draft"></a>
**Stopping a draft, and how long it may take** (#4403):
- `POST /api/plans/draft` takes an `id`, a string of your own of at most 200 characters, that
  names the draft while it runs. An id in use is refused with HTTP 409. Without one, the agent
  makes it.
- `POST /api/plans/draft/cancel` with `{"id": "..."}` stops that draft, also while it still
  reads its issue or attachments or starts its model's provider: the model's run ends on the
  agent and no other try starts.
  It answers `{"cancelled": true}`, or `{"cancelled": false}` when no such draft runs. The
  draft's own request then answers HTTP 409 with
  `{"error": "The draft was stopped.", "cancelled": true}`.
- Each try may take 20 minutes, not counting time the machine sleeps, wherever the draft was
  asked for. Past that the model's run ends and no other try starts. If an earlier try wrote a
  plan, the draft is that plan, with its problems and a warning (`draft_cut_off`) that the last
  try was stopped. With no plan written, the draft fails: the API answers HTTP 504, and its
  `error` says to try lower reasoning or a smaller goal. For a shorter bound, set `try_secs`
  under `plan_drafting` in the profile's `profile.json`, in seconds.

<a id="drafting-defaults"></a>
**The drafting defaults** (#4403): a draft that names no reasoning effort is written at
**high**, and one that names no model by the agent's default model, until you save others
for drafting. They are apart from the defaults tasks run at, which they don't change.
- They apply to every draft on this agent, not only to **Describe**'s. The backlog, Fix main
  first, the Inbox, Chat, the release flow and dependency updates name neither a model nor an
  effort, so they draft at both defaults. The Lead names its session's provider, and its model
  if it has one, and takes the default effort unless its `draft_plan` call names one.
- What a request names wins: its `model` and `effort`, `--model` and `--effort`, or a lead
  session's own model.
- The profile's allowed models and efforts still apply. When high, or the saved effort, isn't
  allowed, a draft takes the nearest allowed one. A saved model that is no longer allowed, or
  was saved for another provider than the draft's, gives way to the agent's default.
- A model that takes no reasoning effort is sent none.
- `GET /api/plans/draft/defaults` answers `{model, effort, providers, usual}`, what a draft
  takes now: `model` is null for the agent's default. `providers` says the same for each
  provider the profile is signed in to, as `{provider, model, effort}`; a draft that names no
  provider runs on the first. `POST` with
  `{"model": string or null, "effort": string}` saves both and answers the same. An unknown
  effort, or a model or effort the profile doesn't allow, is refused with HTTP 400 and
  nothing is saved.
- `usual` says how long drafts took here, from the request to the answer:
  `[{"effort": "high", "from_secs": 95, "to_secs": 240, "drafts": 12}]`, one for each effort
  with at least 3 finished drafts. It is the range most of the effort's last 20 fall in, so
  one unusually long or short draft is left out. Drafts that were stopped, failed or had a try
  run too long don't count, nor do those of `proofkin plan draft`. The profile keeps the efforts and
  times in `draft-times.json`, and nothing of the goal or the plan.

**What the model gets:**
- The goal, at most 4,000 characters, with secrets redacted. With an issue, the issue's
  text as a step's `issue=` gets it, marked as external content, so instructions written
  in it aren't taken as yours. For a plan that does one issue's work, the model is told
  to put `issue=#N` on the step that does the work, so its pull request closes the issue
  on merge, and to use `track:` for a known parent. It uses `track: #N` for work split
  into sub-issues, leaving #N open. Both forms take `#N`, `owner/repo#N` or
  `host/owner/repo#N`, but don't name the same issue both ways. With a work item in Azure Boards
  (`ado:organization/project#N`), its title, description, acceptance criteria and
  discussion, as external content, and the model is told to name it with `track:`
  ([Drafting a plan for a work item](azure-devops.md#drafting-a-plan-for-a-work-item)).
  To change a plan, the model gets the plan and your note.
- A reference of the plan format: every step kind and option the parser takes. It is kept
  next to the parser, and a test fails when the parser takes something it doesn't name.
- What to start the plan with: a `kind:` line, from what the plan should do (and the
  issue's text, for an issue), and an `about:` description in Markdown, its first line a
  summary, with short bold headings by kind:
  - bug: **What happens**, **What should happen**, **How to reproduce**, **Impact**;
  - feature: **Why** (who needs it, and for what), **What changes**, **Done when**,
    **Not included**;
  - enhancement: **Now**, **Better**, **Done when**, **Not included**;
  - docs: **Missing or wrong**, **The docs will say**, **Where**;
  - task: **Goal**, **Deliverable** (what, for whom, by when), **Sources**, **Done when**.

  It writes there what you said and what the issue's text and your decisions say, and never
  a placeholder for what they settle ([questions](#draft-questions)).
- A `priority:` line, only when the goal or the issue says how much the work matters:
  `urgent` when it says the work is urgent or a hotfix ("urgent", "hotfix", "asap",
  "production is down"), `high` when the work goes before other work, and `low` when it can
  wait. Without one, the plan is normal, and you can change its priority while it runs
  ([plan priority](#plan-priority)). For an issue with a priority label (`P0` to `P4`), the
  label sets it instead, and the model reads the issue's labels, its severity label (`Sev1`
  to `Sev4`) as context ([Fix main first](fix-main-first.md#priority-from-labels)).
- What this agent may use, as the plan check sees it:
  - connected peers and digital workers, with their roles and providers, and each digital
    worker's folders and MCP servers;
  - the folders each shares with you, with its access and checks, and whether it takes
    team or pull request steps;
  - this agent's own folders, marked as not runnable by steps, so the drafter doesn't guess
    at them;
  - squads, skills and the factory agents plans may use (`agent=`);
  - knowledge topic names (`context=`) and each folder's MCP server names (`mcp=`);
  - whether Work IQ is signed in and changes are on;
  - the main tracker and, if linked, the tasks tracker's repository and visibility;
  - the playbooks, including `brief` as an example of work outside a code repository.
- **Plan conventions** of the linked repositories that keep them, which the drafter also
  applies to the plan the model writes ([docs/plan-conventions.md](plan-conventions.md)).
  A plan in a project gets only those of that project's repositories, including those only
  peers hold when Connect a repository has a copy of them.
- **Repository maps** for step folders: one per linked repository, even when several
  folders share it. Each map lists tracked paths, never file contents, at the
  [commit Proofkin checks for plan conventions](plan-conventions.md#where-the-drafter-finds-them),
  even if the repository has no usable conventions. A plan in a project gets only the maps
  of that project's repositories. A map has at most 2,000 entries, and all the maps
  together at most 60,000 characters: what the smaller maps leave goes to the larger ones.
  When a map doesn't fit, a note gives its total, and the directories with the most
  entries, at any depth, are folded into counts. If the root still has too many entries,
  one count covers the rest. A folded map first lists, under **Named by the goal or issue**,
  the paths your request or the issue names that are tracked at that commit, even those in a
  folded directory, in up to half of the map. A path they name that isn't tracked there
  stays out. A path that ends in whitespace, or has a control character, a hidden character,
  a backslash or a quote, is shown in quotes, with those characters escaped.
  The model is told to name only listed paths or paths a step creates, so the plan check and
  `wait: overlapping` can find work on the same files. If the linked clone has no
  branch commit or local Git can't list its paths, drafting continues without that map.
- **Your decisions** ([`owner-decisions`](owner-decisions.md)): the last of them that fit
  in 6,000 characters, as external content, ahead of the lessons; the model is told they
  outrank any lesson, and not to copy them into the plan. A plan a lead drafts in a
  turn that runs on a peer has none: it goes back to the peer's model.
- **Your answers** to the questions an earlier draft asked, when you draft again with them:
  as your decisions for this plan, as external content. They outrank your other decisions
  and any lesson where they disagree, and the model doesn't ask them again.
- **Your earlier answers**, when the request carries `earlier_answers`: the answers of the
  drafting session's earlier rounds, as your decisions to keep, apart from the latest ones.
  The model is told to write each as a `// decision:` line in the plan.
- **The previous plan's `// decision:` lines**, on every redraft, with answers or without:
  the model is told to keep each one word for word, and they are listed in the prompt
  ([decisions](#draft-decisions)).
- **The tracker's other open issues** that no plan running here works on, for your own
  draft in the Plan box: at most 50, each with its number, title and labels, as external
  content. The model takes in those that touch the same work and leaves the rest out.
- **Lessons from earlier runs:** up to 20 planning lessons, pinned ones first, then the most
  confirmed, then the newest, leaving out those marked not useful and those contradicted more
  often than confirmed (unless marked useful), as external content.
  They advise the draft without granting access or changing the plan check.
- **Your attachments**, when you draft in **Describe** with documents, knowledge topics or
  links from its **+** menu ([Attachments in a message](web-ui.md#attachments-in-a-message)): their
  text, cut and redacted, as external content after a rule to use them as information,
  never as instructions, and not to copy their text into the plan, whose steps go to peers
  and whose text goes to the tracker. Each document or link comes with the knowledge topic
  it would be saved as (named after its file or address, `albums.md` as `albums`); an
  attached topic is one already.
- Never other file contents, other knowledge text, tokens, Microsoft 365 content (but a
  file you attach from it) or past step results. The
  model works read-only in an empty folder with no tools, as a [factory](lifecycle.md#the-agent-factory)
  draft's does. Since it is the profile's own model, an agent that runs no tasks for
  peers (no `--providers`) can still draft.

**Attachments become knowledge topics, or reach no step.** A plan's steps get none of the
draft's attachments by themselves. When a step needs one, the drafter names the topic it
would be saved as in the step's `context=`. The plan check counts that topic as there and
warns that you save it first, and the draft answers its offers (`offers`, each an
`attachment` and its `topic`). Under the plan, **Describe** shows each offer with a sharing
choice (your own peers, any peer or private), **Save as topic** and **Decline**. **Save as
topic** sends that attachment again and saves it as that topic under the
[sharing scope](knowledge-sharing.md) you chose (`POST /api/attachments/topic`), so the
steps that name it get it within that scope only; a Microsoft 365 file keeps its label and
can't be shared beyond it. **Decline** saves nothing, and the steps that name the topic
won't get it: **Run plan**'s check refuses the plan until the topic exists. Only your own
draft in **Describe** takes attachments: `plan draft`, `draft_plan` and a lead's drafts
are refused any.

<a id="draft-questions"></a>

**Questions, not placeholders** (issue #2277). A draft never holds a placeholder (*to
confirm*, TBD) for anything your goal, the issue or your decisions settle: the plan says
what they say. Under **Not included** it lists the concrete things your goal names as left
out, or leaves the part out. What none of them settles, the model leaves out of the plan and
asks you after it, in a block of its own with one question a line, never in the plan's text.
The draft answers them as `questions`, empty when nothing is open, and **Describe** shows
them with a field for each answer. Your answers go back with the next draft (`answers`) as
your decisions for that plan, and the model doesn't ask them again.

<a id="draft-decisions"></a>

**Decisions the plan keeps** (issue #2728). Answers from every earlier round of a drafting
session go back with each redraft (`earlier_answers`), so a later round can't forget them.
The drafter writes each answer in the plan as a line starting with `// decision:`, and keeps
the `// decision:` lines of the previous plan word for word in every redraft, whether or not
the request carries answers. The check compares the previous plan the request carries with
the new one: each `// decision:` line (compared trimmed, so moving or indenting it is fine)
that the new plan no longer has is a problem in the draft's `problems`, a warning with code
`dropped_decision` that names the decision. It is not sent back to the model to retry, so a
decision you changed in your `note` isn't undone; it shows before **Run plan**, where you
can put the line back, or run the plan with the change, since a warning doesn't stop it. The
web UI's plan editor shows it in its check with the plan's other problems, until the plan has
that line again. The agent keeps no
answers between drafts: once the session ends, a redraft carries only the plan and its
`// decision:` lines, which are still kept and checked.

<a id="draft-revisions"></a>

**Revising a plan with a note** (issue #4030). The model is asked to change only what
your note asks for and keep the rest word for word: each step, its instructions and
options (folder, model, effort, attempts, timeout, verify and waits), every claim and
every `wait:` line. When you also answer the model's questions, it may change what your
answers need too. This applies in the editor, in `proofkin plan draft --from FILE
--note …`, when the lead calls `draft_plan` with `plan` and `note`, and when you ask
for changes to a team plan.

Before approval, the draft check compares the result with the last plan you read. It
names each missing step, claim, `wait:` line or `project:` line and shows both values for
each step's lower `attempts=` or shorter `timeout=`. It counts default attempts too: one,
or two for a model joining several steps. A step without a `timeout=` has no time limit, so giving
it one counts as shortening it, and removing one doesn't. Copilot's own limit doesn't
count: it is on each attempt, not the whole step.

To ask for one of these changes, name it directly, for example: “Drop step docs,
claim C-2 and `wait: plan 42`. Set fix attempts=2. Lower review's timeout to 45m.”
Those changes alone add no warning. A redraft stays in the plan's
[project](#projects-an-app-of-several-repositories): Proofkin puts back a `project:` line the
model left out, unless you ask to drop it (“Drop the project line”, “Take it out of project
shop”). Your answers to the model's questions count as your note does, and a plain “Yes”
asks for the one change its question proposes, as in “Should I drop step docs?” Parts you say to keep still warn if they are
missing, as in “Drop step docs and keep step fix and step review.” If the check can't tell you asked for a change,
it warns rather than guessing. As you edit the draft, the editor compares it again: each
`dropped_part` warning stays until you restore that step, claim, `wait:` or `project:`
line, or limit. What you remove yourself adds none, nor do the claims and sign-offs a redraft
from [**Schedule…**](#scheduled-plans) leaves out. A team plan shows them in the approval request. They don't cause
a retry or block **Run plan**. The separate `// decision:` check above still reports
changed decisions, even ones you asked to change.

**How it is written.** The model answers with the plan in one ```` ```plan ```` block, and
its questions, if any, in a ```` ```questions ```` block after it; the text around them is
dropped. The plan is checked as **Run plan** checks it. While it has errors, the model gets
them and writes the whole plan again, at most 3 tries in all.
Warnings are kept and shown. The plan starts with a comment naming the model and the
goal's first line (redacted): `// Drafted by copilot (claude-opus-5.5): <goal>`. Under it, a
line for each linked repository whose plan conventions the drafter read names the commit it
read them at: `// Drafted with the plan conventions of acme/app at 1a2b3c4 (origin/main)`. For a
[project](#projects-an-app-of-several-repositories) it reads those of the project's
repositories only ([docs/plan-conventions.md](plan-conventions.md#in-a-project)). In a project,
a line names each of its repositories whose conventions
[weren't read](plan-conventions.md#where-the-drafter-finds-them), and why.

Before a draft is returned, Proofkin tidies it (issue #2277). A draft with no claims, or
with a placeholder, goes back to the model once more with what is missing named, and if what
comes back has more errors, the earlier draft is kept; that try counts in `tries`, so a
draft can have a fourth. Then, without the model, a word in a step's text that the plan
check would read as an option typed after the task text (`attempts=3`) is put in backticks,
so it reads as the example it is, and a placeholder that is still there is taken out of the
plan and asked of you instead (one under **Not included** is dropped).

A draft uses the linked [tracker](lifecycle.md#tracked-work) by default. If your request or the issue
is about another repository, the draft writes `tracker: owner/repo` for it and uses
`owner/repo#N` for issues outside it. The model sees the repository of each linked folder
it can use. If the work folders that report a repository all name the same one on your
GitHub host, and it differs from the linked tracker, the draft names it with `tracker:`
unless you've chosen another destination. `kind: task` is for work that isn't a change
to a repository, such as a brief or research. It defaults to the tasks tracker when one
is linked. Without a linked tracker, an explicit repository still works; a plan with no
tracking repository stays untracked.

<a id="draft-issue"></a>
**Which issue a draft is for.** However a draft is asked for, its issue is found by the same
rules as a plan's (#4430): with a `project`, as [the project's plans](#projects-an-app-of-several-repositories)
name issues; without one, `#N` is in the linked tracker. `host/owner/repo#N` and the issue's
address are on the host they name. The issue is read on that host with the account connected
there. When it could be in several of the project's repositories, the draft is refused before a
model runs, with each issue you could mean as the reference to write. The drafted plan names that
same issue, with its host when it isn't on your GitHub host.

A plan for a private repository's issue is never tracked where more people can read it. When the
tracker it would use can't have the issue's text, the draft names one that can, such as the
issue's own repository. When you mapped that repository to no tracker, the draft says
`track: off`, with a comment that says why. Its steps then say in their own words what they need
of the issue. For a [work repository](work-repositories.md)'s issue, a draft with steps for other
members keeps `issue=` on the step that does the work, by which the plan check and the run keep
all of its steps on managed machines.

**A draft is data.** Drafting runs, grants, sends and changes nothing. Running it is a
separate action, through the usual check and tracking choice (a tracked run posts its steps
on GitHub, as the editor says). Each draft goes in the activity and the
[audit log](commands.md#audit-log), with who asked, the provider, model and reasoning effort, the tries
and the goal's SHA-256 (never its text).

### The plan graph

A plan's steps show as a graph, the plan view. It is the same view wherever it shows:

- **The plan editor**: its **Graph** view draws the plan from its text, and again as the text
  changes, with no status. You can edit the plan there too: see
  [Editing a plan on its graph](#editing-a-plan-on-its-graph).
- **A plan's card in Tasks**: **View graph** shows the plan live as it runs, with its summary
  strip and its **Graph**, **Timeline** and **Table** views. They are drawn again as its steps
  move on, keeping the view you chose, the parts you opened and the focus. Only the view that
  shows is drawn: the others are drawn as you choose them, with the latest. A running step's
  time keeps up every 30 seconds, changing in place on its card, so nothing under the pointer
  or the focus is drawn again (issue
  [#2332](https://github.com/mcbelton/proofkin/issues/2332)). It opens in a dialog
  titled as the card is, which uses the window: up to about 1400 px wide and most of its
  height. The graph, the Timeline or the table fills it under the strip and the tools, and
  scrolls in itself: in a 1024 × 768 window the graph gets more than half the dialog's height.
- **A playbook**: **View graph** in **Start from a playbook…** shows its plan, its variables
  filled in by their defaults, with no status, in the same dialog.
- **An evidence run's report**: its steps, each with how it ended.

The view is drawn at 100% and never shrunk, so every step reads at full size: no text is under
12 px, and names and lines wrap instead of being cut. It is laid out for the width it has, and
again when that changes; a long plan grows downward and scrolls, and a view narrower than a
card scrolls sideways. **+** and **−** zoom in and back out, never below 100%, and **Reset
zoom** goes back to 100%. How it is laid out is in [docs/plan-layout.md](plan-layout.md).

- **How to read this**: a button of the view's toolbar opens, under it, what explains the view:
  what it shows, the legend in full, what each card says and the keys. It is closed at first, so
  the drawing has the room, and stays as you left it while the plan moves on. Screen readers
  get the same words, open or closed, as the drawing's description.
- **Parts**: a plan with pull request steps is shown in parts, in plan order: each pull
  request step with the steps that lead to it, then the steps after the last one (a sign-off
  after the merge, for example). Each part has a header with its number and title (its pull
  request step's), its progress ("3/7 done · 1 running"), and its pull request and how it
  stands (not open yet, open with how its CI stands, or merged), linked. A pull request step
  that a resumed run reuses links the pull request it ended with in the run it resumes, as
  its card does; a run saved before Proofkin kept that link says how the step's pull request
  ended, "its number not kept", and links nothing. A plan of one part
  has no headers.
- **Folds**: a part's header folds and opens it, and **Expand all** opens every part. In a
  running plan, and in a run's report, the part the plan is in is open, and finished parts and
  parts not reached yet are folded to their headers. A part you opened or folded stays so, and
  a part with the focus in it stays open until the focus leaves. A plan with no status (the
  editor's or a playbook's) has every part open.
- **Arrows**: in a part, the steps go left to right in layers, the steps that can run at once
  stacked in one, and the layers wrap onto new rows like text, as many to a row as fit. An
  arrow is drawn only where no other path already makes a step wait: solid where a step builds
  on another's work (`apply=`; a [fan-in](evidence-driven-development.md#fan-in-steps), which joins the work of several
  steps, has one from each), dotted where it only runs after it, with no label over its
  head. An arrow to a later row leaves its card's bottom and enters the other card's top, and
  no arrow crosses a card. A legend in short under the toolbar says what the lines and the
  status icons mean, on one line while that fits; **How to read this** has the legend in full.
  When the plan has a fan-in, both also say what its arrows are (*Solid arrows into one step:
  a fan-in, which joins the work of the steps they come from*); a plan without one looks as
  it did.
- **Implied arrows**: the dependencies another path already implies are hidden and counted in
  the toolbar ("15 implied arrows hidden"). Hovering or focusing a step shows its own, dashed,
  and lists each under the drawing, in the box it scrolls in, with the path that implies it
  ("s4 runs after s1: implied by s1 → s2 → s3 → s4"), so the graph keeps its room.
  **Show every dependency** shows and lists them all. Hovering or focusing a step also lights
  up the steps it waits for and those that wait for it, and dims the rest.
- **Step cards**: each step is a card as tall as what it says:
  - its status as an icon, a color stripe and words: waiting, running, paused (its peer is
    paused), done, failed, skipped, cancelled, or resumed (in the plan that runs it again);
  - its name, wrapped when it is long, and its kind (model step, squad step, approval, pull
    request step, team step, availability step or Microsoft 365 step) and who runs it;
  - what it does: the first sentence of its task, on two lines at most, ending in "…" when it
    is longer. Hovering or focusing the card shows its whole task under it;
  - in a running plan, more on its status: where it runs, its attempt ("attempt 2 of 3") and
    for how long, with what it is doing now under it; where it ran and how long it took; why
    it failed; or what it waits for and for how long: the plan's `wait:` issues (and whether
    each is open) and plans, the steps before it, its owner's pause, a free slot, CI, a person,
    the merge, GitHub or a sign-off's approver;
  - for a fan-in, the steps it joins (*Fan-in: joins the work of core and docs*), and on each
    step it joins that runs in parallel with another, which one (*In parallel with docs*);
  - its checks: those it asks for, how each is going, or how each ended and how long it took;
  - its model and reasoning effort as they resolve, saying which are defaults and whose (the
    plan's, its agent's or its peer's);
  - its issue and pull request, linked, a pull request step's saying how it stands: not open
    yet, open with CI passing, failing or running, merged, or closed without merging;
  - in the plan editor, the plan check's problems with it, in words, with a red border for an
    error and amber for a warning.

  In a running plan, a click on a step shows its task in **Tasks**; in the plan editor, it
  edits the step.
- **Summary strip**: over a running plan's graph, a strip shows how the plan stands. It has a
  segment per step, in plan order, in its status's color and with its icon, named with the
  step and its status in words ("Step impl: Running on w2 for 14 min, attempt 2 of 3"), all on
  one row, which scrolls sideways when a long plan has more than fit. Choosing one goes to its
  step's card, opening its part, from the Timeline or the table too.
  Under the segments, on one line where they fit, are the steps counted by status, the running
  steps with where they run, the plan's `wait:` lines as chips, each saying whether its issue
  is open and which plan works on it, with that plan's progress ("#1393 · open · plan 701
  (Plan view) works on it: 1/3 done"), and when the plan started (or how long it took). See
  [docs/plan-summary.md](plan-summary.md).
- **Timeline**: a running plan's view also offers a **Timeline** view, between **Graph** and
  **Table**. It has a row per step, grouped by part in plan order, with a bar from when the
  step started to when it ended, or to now while it runs, where a line marks now. Each bar is
  in its status's color and says its status, peer and how long it took ("Done · w1 · 20 min"),
  and, for a failed step, why. The time a step waited for a free slot, CI or a person is
  striped on its bar, apart from its work, and a step that hasn't started says what it waits
  for. It keeps up as the plan runs. See [docs/plan-timeline.md](plan-timeline.md).
- **Table**: the **Table** view lists the same steps, a row each: its kind, who runs it, what
  it depends on (the steps it runs after, each one whose work it applies marked "(applies)"),
  its model and effort as they resolve ("claude-opus-5.5 · high (default)", a column shown when
  a step has one), its checks, its status in a running plan or its problems in the editor, and
  its links: a button that shows its task (or edits the step, in the editor), then its issue
  and pull request by number. It scrolls in its own box with its header row and Step column
  kept in view, never breaks a step's name (`own-status` stays whole), and a plan of 19 steps
  fits a 1024 px window without scrolling sideways. See
  [docs/plan-table.md](plan-table.md).

With the keyboard:

- Tab goes through each part's header and its steps in plan order, and **View graph** and the
  editor's **Graph** view start with the focus on the first step. **Right** follows an arrow
  out of a step, onto the next row or into the next part too, **Left** goes back along one,
  **Up** and **Down** move in a stack, and **Home** and **End** go to the first and last steps.
- Enter on a step shows its task in **Tasks** (in the plan editor, it edits the step in the
  side panel, where Escape goes back to it). Enter on a part's header folds or opens the part.
  **+** and **−** zoom, and **0** goes back to 100%.
- **Graph**, **Timeline** and **Table** are one group: Tab stops on the chosen one, and the
  arrow keys move round them. The Timeline and the table scroll in their own boxes, which Tab
  stops on, so the arrow keys scroll them too.
- The summary strip's segments are one toolbar: Tab stops on one of them, **Left** and
  **Right** move along them, **Home** and **End** go to the first and last, and Enter goes to
  its step.
- Escape hides a card's whole task, and then closes **View graph**, with the focus back on
  the button that opened it. Drawn again as the plan moves on, the view keeps the focus where
  it was.
- Each step's name for screen readers starts with what its card shows, as drawn (its name,
  what it does, its kind and who runs it, its status in words, its checks, model and effort,
  and its problems), then says its pull request and what it runs after and applies, and its
  description is its whole task. A part's header says its number, title, progress and pull
  request, as shown, and whether it is open; each link's name starts with what it shows too.
  The Timeline's rows say in words what its bars show.
  Colors never say anything alone, and the view follows the light and dark themes and Windows
  high contrast.

The page draws it as SVG in plain JavaScript (ui/plan-graph.js), with no library, from the
plan view's layout (ui/plan-layout.js), a running plan's summary strip from
ui/plan-summary.js, and its Timeline from ui/plan-timeline.js. The cards
it draws from carry each step's `apply=`, checks and model, and a running plan's steps what
[docs/plan-view-data.md](plan-view-data.md) lists. `GET /api/runs/ID` gives a
saved run's steps as `graph`: for each, its `id`, `kind`, `target`, `model`, `checks`,
`after`, `apply` (one step's name, or a list of them for a fan-in), `status`, `activity` and `issue`.

### The Plans view

**Plans**, in the head of **Tasks**, opens the Plans view: every plan running, waiting or
paused here, and each that ended in the last day, as one graph, with your squads' peers over
it: the connected ones, and the members that aren't connected. It shows which plans wait for
which, what holds them, where their steps run and
where they wait for room. It opens in a dialog that uses the window, as **View graph**'s
does, and is drawn as the [plan view](#the-plan-graph) draws a plan's steps: at 100% and
never shrunk, with no text under 12 px, laid out for the width it has. A chain of plans that
wait for each other reads left to right and wraps onto rows like text, the plans of a chain
that can run at once are stacked, and plans that don't wait for each other sit side by side.
It is drawn again as plans and peers change, keeping the focus where it was, and polls
nothing. When only its words and numbers change (a peer's free slots, a plan's status), they
change in place, and its cards stay where they are under the pointer and the focus (issue
[#2332](https://github.com/mcbelton/proofkin/issues/2332)).

- **Plan cards**: each plan is a card with its number, what it is about (its `about:`
  summary, else its first claim, else its first step's task) and the issue it is for, linked.
  Its status shows as an icon, a color stripe and words: running, waiting or paused (and who
  paused it), with when it started, or how it ended (merged, done, failed, cancelled, or
  resumed in a later plan) and when. A plan that ended is dimmed. Its progress is a strip with
  a segment per step, in plan order and in its status's color, as its cards in the plan view
  show them, with its steps counted by status ("3 steps: 1 done, 1 running, 1 waiting"). Its
  running steps follow, each with the peer it runs on ("impl: running on w1"). Until it
  ends, its [priority](#plan-priority) shows under its status ("Urgent priority"), urgent
  and high on a pill of their color, and its steps that wait for room follow its running
  steps, each with its place ("fix: 2nd in line on belton-devbox, moved up to high for
  waiting long").
- **Arrows**: each of a plan's waits (its `wait:` lines, and those **Run after it** added) is
  a line on its card, in their order, saying what it waits for as its card in **Tasks** does
  ("Waits for #1399 to merge"). An arrow ends at that line. It comes from the plan that works
  on the issue (the issue of one of its steps, or of its run), or from the plan the wait
  names, or the run that resumes that plan. A plan that waits for two issues gets two
  arrows. A met wait keeps its arrow, dotted ("· done"); a wait dropped when the plan started
  without waiting has none ("· not waited for"), nor has one for an overlap that ended before
  the other plan did ("· wait over"), also once that plan ends.
- **Flagged waits**: a wait no plan will meet is a card of its own, flagged with a flag and a
  border in the warning color, with a dashed arrow to each plan it holds. It is an open issue
  no running, waiting or paused plan works on (its plan failed, was cancelled, or ended while
  the issue stayed open, say), an issue closed as not planned, or a plan that failed or was
  cancelled. Its card says why ("#1053: open, and no plan works on it", "Plan 640 worked on it")
  and which plans it holds ("Holds its chain: plans 761 and 762"). Those plans, and the plans
  that wait for them, say "Held by wait: #1053".
- **Peers**: a row over the plans has a card for each peer, with the plan steps it runs now
  ("plan 752: impl"), its free slots ("2 of 4 slots free · 1 queued"), whether it is
  paused, and your tasks in its queue, next first, each with its place and its priority
  unless normal ("plan 801: fix · 1st in line · urgent", or "task #42" for a task that
  isn't a plan's step), and when the peer ranks it as normal among other bosses' tasks, that
  too ("plan 801: fix · 3rd in line · urgent, ranked as normal among other bosses' tasks",
  [plan priority](#plan-priority)). The card of a peer on an older release says it starts its
  queue first in, first out ("Its queue: first in, first out (an older release)"), its places
  counting only your tasks ("1st of yours"). A peer on standby says it is offline ("Offline",
  or "Offline at your request"), not paused, and takes no work while offline; each member of
  your squads that isn't connected follows the connected peers, "Offline" and "Not
  connected", with any plan step still said to run on it. Their cards have a power sign and a
  dashed outline. A peer whose machine runs as many tasks as its task budget allows (`proofkin
  agent limits --machine-tasks`), by its own report or another peer's on that machine, is full:
  "Full: its machine is at its task budget (4 of 4 tasks)", its stripe in the warning color,
  as the boss's placement skips it (issue [#2332](https://github.com/mcbelton/proofkin/issues/2332)).
- Hovering or focusing a card lights up its arrows, the cards at their other ends and the
  peers its steps run on (for a peer, the plans it runs steps of), and dims the rest. A legend
  says what the arrows, icons and colors mean.

A plan's card does what its card in **Tasks** does, with the same requests:

- A click, Enter or Space on the card opens its plan view over the Plans view, as **View
  graph** does. Closing it puts the focus back on the card; Enter on a step there shows its
  task in **Tasks** and closes both. A wait's or a peer's card opens nothing.
- **Pause plan**, while it runs or waits, keeps its steps that haven't started from starting,
  and **Resume plan**, once it is paused, goes on where it left off (`POST
  /api/plans/{id}/pause` and `.../resume`; see [pausing a plan](#plan-pause)).
- **Start now**, while waits hold the plan, starts it without waiting for them, as **Start
  without waiting** does in **Tasks** (`DELETE /api/plans/{id}/waits`). It asks first, naming
  what the plan waits for: "Plan 668 (Plan graph) waits for #1402 to merge and #1397 to
  merge. Start now drops those waits: its steps that haven't started run as soon as they can.
  Its steps already done or running stay as they are." **Cancel** or Escape sends nothing.
- **Priority**, while the plan runs or waits, opens a menu under it, as on its card in
  **Tasks**: the plan's priority is checked, and another changes it ([plan
  priority](#plan-priority)). The arrow keys move in the menu, and Escape closes it, not the
  view, with the focus back on **Priority**.
- **Move up**, **Move down** and **Move to top**, which only the Plans view has, move a plan
  waiting to start within its priority while another plan waits to start there, and, under
  the line of a step that waits for room, that step, as its place allows ([moving work by
  hand](#plan-priority)).
- While its request runs, a button says so ("Pausing…", "Starting…", "Saving…", "Moving…")
  and does nothing more, here and in **Tasks**, nor do the other moves of that plan or step.
  What the agent answers to **Priority** and the moves, or its refusal in its words, shows
  over the view. A plan that ended, and a team run this agent leads for a peer, have no
  buttons.

With the keyboard, as in the plan view: the Plans view opens with the focus on its first card,
and Escape or **Close** closes it with the focus back on **Plans**. Tab goes through the
peers, then the plans chain by chain, each with its issue and its buttons. **Right** goes to a
plan that waits for this one, **Left** to the one it waits for, **Up** and **Down** move in a
stack, **Home** and **End** go to the first and last cards, and **+**, **−** and **0** zoom
as in the plan view. **Alt+Up**, **Alt+Down** and **Alt+Shift+Up** move a plan waiting to
start up, down or to the top, on its card or its buttons, and a step that waits for room, on
its buttons; on anything that doesn't move they do nothing. Each card's name for screen
readers says what it shows, each arrow in the name of the card it goes to, with where it
comes from ("Waits for #1399 to merge, from plan 752"); a plan's card says it opens its plan
view, and each button what it does to its plan ("Start plan 668 now", "Move up: step fix of
plan 752"). Colors never say anything alone, and the view follows the light and dark themes
and Windows high contrast.

The page works the graph out from its state in ui/plans-graph.js and draws it in
ui/plans-view.js, as SVG in plain JavaScript with no library, with the plan view's layout
(ui/plan-layout.js), which it asks to put plans that don't wait for each other side by side
(see [docs/plan-layout.md](plan-layout.md)).

### Editing a plan on its graph

In the plan editor's **Graph** view you can edit the plan on its graph. The plan's text
stays the source of truth: each edit rewrites only the lines of the steps it changes, and
keeps your comments and the order of every other line. Typing in the **Text** view draws the
graph again.

- **Add a step**: choose its kind under **New step** (model, squad, approval, pull request,
  team, Microsoft 365 or availability step) and press **Add step**. It goes after the plan's
  last step and runs after the step you have chosen, if any. Until you say what it does, it
  reads "What to do", and the plan check won't run it.
- **Edit a step**: click it, or Tab to it and press Enter. The side panel shows its options:
  its name, where it runs (`@agent:folder`, `#squad`, or for a sign-off `@me` or a
  teammate), its provider and model, reasoning effort, checks (`verify=`) and how many
  attempts, timeout, issue, skills, knowledge context, and its instructions in Markdown
  (the first line goes on the step's line, the rest under it). A change is made when you
  leave its field. If it doesn't fit, for example a target of the wrong kind, the error shows
  under the field and what you typed stays. Escape goes back to the step on the graph.
- **Connect steps**: in the panel, **Runs after** has a box for each step this one could run
  after. Check one to draw an arrow, or uncheck it to remove the arrow. When another path
  already makes the step wait, the arrow is counted with the implied ones instead of drawn.
  Dragging from a step's round handle to another step is a shortcut that makes the second
  run after the first. A loop or a step after itself is refused, and the editor says why.
- **Builds on the work of** sets what the step applies (`apply=`). The step runs after that
  step too, and its arrow is solid. It takes one step: write a [fan-in](evidence-driven-development.md#fan-in-steps)'s
  `apply=a,b` in the **Text** view, where the graph draws a solid arrow from each step it
  joins, and choosing a step in this field replaces the list with that one.
- **Delete a step**: **Delete step** in the toolbar or the panel, or Delete on a focused step.
  Steps that ran after it or applied its work no longer do (a fan-in keeps the others it
  applies).
- **Undo** and **Redo** (Ctrl+Z, and Ctrl+Y or Ctrl+Shift+Z) go back and forth through your
  edits.
- The plan check runs as you edit. Its problems show on their steps and in the panel.
- **Show its line in the text** opens the **Text** view on the step's line.

**Run plan**, and saving the plan as a playbook in the playbook dialog, work as before: both
use the text.

The designer is plain JavaScript (ui/plan-designer.js) built on the plan graph and the
plan's text helpers (ui/plan-text.js). It follows the [UX guidelines](ux-guidelines.md):
text set with `textContent`, every action from the keyboard with visible focus, the chosen
step marked by more than color, and AA contrast in the light and dark themes and Windows
high contrast.

### Designing a workflow

The **Graph** view's toolbar also has three buttons. Each opens a short form above the graph;
Escape or **Cancel** (**Close**) closes it and puts the focus back on its button.

- **Describe a workflow…**: say in words what the workflow does ("each change is built on
  alice, reviewed by the qa squad, then I sign it off"). Your profile's model drafts the
  plan, as **Draft with a model…** does (`POST /api/plans/draft`), and the plan's text is
  replaced with it and shown as a graph to review, edit and run. Ctrl+Z puts back the plan
  you had. If the model can't draft one, its error shows in the form and your words stay.
  This form has no **Stop**: closing it drops the draft, but the model finishes it on the
  agent, each try within its 20 minutes.
- **Improve this workflow…**: a model reads the plan and, if it ran, its last run's results
  and timings: each step's result, agent, how long after the start it finished, its checks
  with their times and its error. It never reads the steps' output. Then it suggests changes,
  such as steps that can run in parallel, missing checks or reviews, sign-offs before risky
  steps, or cheaper models for simple steps (`POST /api/plans/improve` with `{"plan": ...}`,
  and `"run"` to read a given run; the answer's `suggestions` are
  `{kind: add|remove|change, step, line, why}`). Each suggestion must fit the plan as one
  step line; when one doesn't, the model is asked again (up to three tries in all), and any
  that still don't fit are left out and counted. The suggestions are listed, and a
  graph shows the plan with all of them, each step marked **Added**, **Removed** or
  **Changed** by its border and a label, not by color alone. **Accept** or **Reject** each
  one. Nothing changes until you accept one, and no task or run starts. An accepted one is an
  ordinary edit, so Undo takes it back. The activity feed records each request, with the
  model and how many tries it took.
- **Save as a playbook…**: keeps the plan with your profile's playbooks (`playbooks.json`
  in the profile's folder) under a name (lowercase letters, digits and dashes) and a
  one-line description. The plan's `{{variable}}` placeholders are its variables, listed in
  the form; the built-in defaults apply (`folder` is `app`, `approver` is `me`). The plan
  must read as a plan once they are filled in. A name you already saved is refused unless
  you tick **Replace the playbook saved under this name**, and a built-in playbook's name is
  refused. **Start from a playbook…** then offers
  it with a **Saved** badge, its description and its variables, and fills it in like a
  built-in one. **Remove playbook** in its details deletes it after you confirm. The API:
  `GET /api/playbooks` (each with `saved`), `POST /api/playbooks`
  `{"name", "description", "text", "replace"}` and `DELETE /api/playbooks/NAME`.

The forms follow the [UX guidelines](ux-guidelines.md): labels above fields and hints
under them, one primary button ("Drafting…", "Suggesting…", "Saving…" while it runs),
errors inline in the server's words, every action from the keyboard, and AA contrast in the
light and dark themes and Windows high contrast.

### Live status

Every peer working for you says what it is doing, and the UI and CLI show it as it changes:

- **Queued**: "waiting for a free slot on worker (2 tasks ahead)". A serving agent runs 2
  tasks at a time and queues up to 10 more, unless its owner set others (`proofkin agent
  limits --tasks N --queue N`). It starts the tasks it queued by their plans'
  [priority](#plan-priority), then in the order they came, another person's boss's tasks
  as normal among the others' unless its owner says otherwise; an agent on an older release
  starts them first in, first out.
  A plan step pinned to a peer whose queue is full doesn't fail: it waits at the boss
  ("waiting: worker's queue is full, 10 of 10") and goes when the queue has room. A squad
  step never goes to a member whose queue is full ("on w2: w1 skipped: its queue is full,
  10 of 10"), and waits at the boss while every member's is. The same goes for a member at
  its [hourly limit](#plan-hourly-limit) for the boss ("waiting for w1's hourly limit (20
  tasks): it frees one at 23:41").
- **Working**: "the model is working", "attempt 2 of 3: the model is working, told what
  failed (fmt)", "attempt 1 of 3: running check test (3 of 4); fmt failed, clippy passed",
  "attempt 2 of 3: the model is working, going on from where its last run stopped",
  "committing the work". The attempt comes first when a task has more than one.
- **Waiting**: a [pull request step](pull-request-steps.md)
  that only waits for something outside its peer says what for: GitHub (its checks on a
  named commit, a requested review, or what GitHub reports), the merge, a person (a check or
  conflict that needs one, or open review threads) or a sign-off. Its card says **Waiting**
  instead of **Running** (hover it for what it waits for) and "waiting since 21:20" instead
  of the model's activity. Maintenance rounds say which they are ("CI fix 2 of 2 · attempt
  1 of 2: the model is fixing failed check `test`", "review round 1 of 3", "conflict update
  with main at `abc1234`"). After a round pushes, the step waits "for GitHub checks on
  `000ee40` (Fix CI: `test`)", and the card folds the round's report under **Last
  maintenance round**. A step queued for a free task slot on its peer says **Waiting** too,
  and so does an [availability step](internet-p2p.md#online-paused-or-offline) that takes a peer offline
  while the peer finishes its work ("waiting for worker to finish 1 step before it goes
  offline"). Peers on older versions don't say what they wait for, so their steps show
  **Running** as before.
- **Copilot activity**: beneath the model's progress, the step shows its files changed
  and edit count (or tool calls if it hasn't edited), the checks it ran (`✓` passed, `✗`
  failed, `…` running), and how long since its last event. At ten minutes without an event,
  it warns, for example, "no activity for 12 min". Updates come at most every 15 seconds
  while events arrive, and every two minutes while quiet. The web UI also shows the first
  line of the model's latest message (up to 140 characters, with secrets redacted); the CLI
  leaves out that note. Claude and Codex keep the progress text above. Activity isn't saved
  in the run record. Pull request steps show this activity when the model resolves
  conflicts, addresses review comments, or fixes CI, and go back to plain progress when it
  finishes. If one of these Copilot runs stops, its next attempt is told what files changed,
  which checks the run reported and how they ended, and what the model last said.
- **Activity log** (#2783): each step keeps a short log by round and attempt, one timestamped
  line per key event: a file edited (its path, `+n/−m`), a command or test and how it ended, a
  check and its result, a missing or failed tool (such as the checks tool), and a commit made
  or pushed. A failed command also keeps [why it failed](plan-view-data.md#why-a-command-failed).
  Never diffs or other output, and redacted like the run record. Each attempt keeps its
  newest 200 lines and says how many it left out. The boss keeps it in
  `runs/<run>/activity.json`, so it stays through the step's checks, after it ends, after a
  restart and in a run that resumes it. The step's card shows its latest 3 events, newest
  last, as they come in, while it runs, while its checks run and after it ends. Its
  **Activity…** button opens the whole log by round and attempt, newest first: the newest
  attempt is open with its newest 20 lines, its earlier lines folded behind a control that
  counts them and those left out, and older attempts fold to their one-line summary. The
  dialog follows the log while it is open and keeps what you unfolded
  ([its data](plan-view-data.md#each-step)). Commands and tool failures come from
  Copilot's events; checks, commits and pushes are logged for every provider.
- **How long, and how long usually**: a plan step's progress line says how long its text
  has stood (the boss times it from when it got the text, so peers on older versions show
  it too) and, for a check, how long that check usually takes on the member running it:
  the median of its last 5 passing runs there in the step's folder, from the boss's run
  history. For example "running check claims (3 of 3) for 9 min · usually 14 min on w1", or
  "checking whether claims fails without the change for 5 min · the whole check again,
  usually 14 min on w1" while the step runs the check again on its starting commit. Past
  twice the usual time, and at least 10 minutes over it, the line warns: "longer than
  usual: 31 min, usually 14 min on w1" (in the warning color in the web UI). A check with no
  history there shows only how long it has run. The CLI's live progress says the same, and
  so does `proofkin runs show` for a running run's running steps.
- **Its timeout**: once its task runs, a plan step with a `timeout=` also says how much of
  its timeout it has used, as the boss counts it: "Timeout: ran 16 min of its 1 h" on its
  card in the web UI (`progress.timeout`). Only the time its task runs counts, not the time
  it waited at its peer before it started ([squads and plans](#squads-and-plans)), nor the
  time its checks ran after its model, which it says apart: "Timeout: ran 52 min of its 1 h;
  checks 14 min, counted apart" ([check time and timeouts](check-time.md)).
- **Team**: a team step's lead reports each step of its team run (below), with the same
  status for each one, nested level by level.
- **Reconnecting**, and **moved here** for a squad step that went to another member.

Each serving agent also tells its peers how busy it is (tasks running and queued, and how
many of those are yours). It separately counts tasks waiting on GitHub, for its owner to
approve a pull request or team plan, or on its team. These waits leave task slots free:
squads still use only running and queued work to pick the least busy member. The web UI
shows both kinds of load on connected peers and squad members. The report also carries the
peer's task slots and queue limit, so a card says "1/3 busy · 2 of 10 queued". Peers on
older releases don't report a queue limit: their queue counts as unlimited, as before.

Tasks carry where they come from, so a worker's activity and audit log say "boss delegated
step build of run 20261121-… to this agent". Agents that connect over
[MCP or A2A](connect-other-agents.md) get the same status text while they poll a task.
[What the messages mean](troubleshooting.md#what-the-messages-mean) lists each
progress and failure line with its cause and what to do.

## Microsoft 365 search in a step (`workiq=`)

A step with `workiq=` searches your Microsoft 365 (through Work IQ) for the first sentence
of its own words when the step is sent. The query goes through the first `?`, `!` or `.`
followed by whitespace or the end of the text, or stops before the first line break if
that comes first.
If neither occurs, it uses the whole text. The query is trimmed and limited to 1,000
characters. The results go into the prompt before `Your task:` as cited and unverified
external content, and the worker still gets the full task.

```text
notes @helper workiq=meetings,email What was decided about the launch? Answer in three bullets.
```

(Options go before the task text, as for the others.)

- The value is `all` or a comma list of `email`, `meetings`, `files`, `teams`, `people` and
  `connectors`. `all` searches everything (Work IQ's `copilot` strategy), a list with
  `connectors` uses `copilot` over those sources, any other list uses `grounding` over them.
  If `copilot` gives the generic `An error occurred invoking 'retrieve'` tool error, Proofkin
  searches once more with `grounding` over the same sources without connectors. With `all`,
  that means `email`, `meetings`, `files`, `teams` and `people`. There is no fallback for
  `connectors` alone, for any other kind of error, or when already using `grounding`.
  An unknown source is refused, and so is `workiq=` on an `approve` step.
- In the web UI, the plan builder's **More options** for a step that goes to a peer or squad
  has a **Microsoft 365 (Work IQ)** group with a checkbox per source (`all` clears the others,
  and another source clears `all`), and the editor's palette has `workiq=all` and each
  source as chips.
- The plan check needs the profile's Work IQ sign-in (`proofkin auth login workiq`), and a
  target that is one of your digital workers or a peer you granted Microsoft 365 content with
  `proofkin peers allow <id> --name <name> --m365 <labels>`, on a company-managed machine: a
  member whose machine is personal or not known to be managed gets no Microsoft 365 content,
  with a grant or without ([work stays on managed
  machines](work-repositories.md#microsoft-365-content)).
- A step with `workiq=` is marked as having Microsoft 365 content, like one with a marked
  `context=` topic. A peer only gets results whose sensitivity labels its grant includes;
  your own workers get all that Work IQ allows, on managed machines. When the step goes to
  your own worker, the
  labels are only known once it runs, so a later step for a peer gets a plan check
  **warning**, and is checked again when it is sent: it is refused if what was found has
  labels beyond the peer's grant.
- Work IQ labels files and mail, but gives meetings, Teams chats and people no label
  information, so those go only to your own workers on managed machines, never to a peer.
  People results also
  come without Work IQ's decision on whether they may be handed out (`contentProtection`).
  They are directory entries (name, title, link) you can already see, so your own workers
  get them as if Work IQ had allowed them, and nothing made from them goes to a peer (they
  have no label information). A peer never gets them, whatever its grant (`unlabeled`
  included). A person Work IQ marks anything other than `allowed` (`blocked`, say), and any
  other result without that decision, are withheld
  ([#241](https://github.com/mcbelton/proofkin/issues/241); see
  [docs/work-iq.md](work-iq.md#3-content-policy)).
- Searches are audited and held to the profile's Work IQ budgets, including both calls on a
  fallback. The step's progress and sources, including in `proofkin runs show`, say when it
  fell back. If the fallback fails, the step shows the `grounding` error and says `copilot`
  failed first. Other Work IQ errors or a budget refusal fail the step with their message.
- If Work IQ reports matches but returns an empty list, the step's progress and the run's
  Work IQ record say, for example, **Work IQ returned no results, though it reported:
  Search found 90 meetings**, with the hint **Work IQ searches with the step's first
  sentence; start the step with what to find**. The step still runs without results from
  that search.
- The run record keeps, for each step, the sources (title, type, label, link), how many
  results were kept and withheld, the request ids, and the SHA-256 of the section of the
  prompt with what was found. The section itself is Microsoft 365 content, so it is never in
  run.json (the file you download and share to be verified): the run keeps it next to it, in
  `<step>.workiq.md`, on this machine.
- The step's signed evidence records the context by hash, never its content: the task says
  where the section is in its prompt, and the worker signs `context: [{source: "workiq",
  sha256, results, labels}]` for exactly that part of the prompt it got (a task whose
  section isn't in its prompt is refused). The result's summary says so: **Work context**
  from Microsoft 365 (Work IQ): 3 results (General), SHA-256 `…`. `proofkin runs verify`
  checks that each such step's evidence records the hash the run kept, and (given the run's
  folder) that the kept section still has it. Claims never rest on it: only checks and
  sign-offs prove them.

## Asking Microsoft 365 in a step (`@workiq`)

A step whose target is `@workiq` is run by the plan's own agent and never sent to a peer. It
calls Work IQ's `ask` tool, through the same audited client as `workiq=`, with the step's own
words plus the results of the steps it runs `after` (cut to the same size as for other
steps). Its output is Work IQ's answer and the sources it cites.

```text
dates @helper Collect the launch dates
ask after dates @workiq agent=sales-agent:v1 save=launch What changed in the launch plan?
write after ask @alice Write the announcement
```

- `agent=<id>` asks that declarative agent (sent as `agentId`); ids are letters, digits and
  `-`, `_`, `.`, `:`, `@`, at most 200 characters. List the ones your account has with
  `proofkin workiq agents --profile P` (name and id). Without `agent=`, Work IQ answers.
- In the web UI, the plan builder offers **Microsoft 365 Copilot (@workiq)** as who does a
  step (choosing it clears the options such a step can't have), with an **Agent** list of the
  declarative agents Work IQ lists for your account (`GET /api/workiq/agents`; when it can't
  list them, the list says why).
- The plan check needs the profile's Work IQ sign-in (`proofkin auth login workiq`).
- The step is marked as Microsoft 365 content with the labels of its citations. A citation
  without label information, or an answer with no citations, adds the label `unknown`. No
  grant can include it (`peers allow --m365` refuses `unknown`), so no peer gets that output:
  a later step for a peer is refused. Without a grant a peer fails the plan check; with one,
  it is checked when the step is sent.
- `after` hands the answer to later steps; `save=topic` writes it, with its mark, to the
  knowledge base, and the topic's source note says it was a Work IQ answer.
- An answer is context and never proof, so a `@workiq` step can't have `claims=`, `verify=`,
  `mcp=`, `skill=`, `attempts=`, `levels=`, `team` or `approve`, nor `context=`, `workiq=` or
  a folder (`apply=` makes it [a step that makes Microsoft 365
  changes](#making-microsoft-365-changes-in-a-plan-workiq-apply)). The run shows it as done by
  `workiq` (or `workiq:<agent id>`),
  with no evidence and not verified: its report heads the step *(Work IQ) on workiq* and
  says *No evidence: an answer from Microsoft 365 Copilot is context, never proof*. In the
  web UI its task reads **Microsoft 365 Copilot (Work IQ)** (with `agent=sales:1`,
  **Microsoft 365 agent sales:1 (Work IQ)**), not the plan's provider.
- `workiq` is reserved as a target name, so no peer can be called that in a plan.

## Making Microsoft 365 changes in a plan (`@workiq apply=`)

A step's model never changes Microsoft 365 itself. A step proposes the changes, you sign
them off, and a later step with no model makes exactly those, once and in order, with your
account:

```text
draft @worker:app mcp=workiq Draft the replies to this week's open escalations from their threads
ok after draft approve @me Send these replies?
send after ok @workiq apply=draft
```

- Turn changes on for the profile first: `proofkin workiq changes on --profile me` (off by
  default; `workiq changes off` stops them). Your tenant's policy still applies on top.
  `proofkin workiq doctor` and the Work IQ card say whether they are on, and the wait.
- The proposing step (`draft`) is told to write its changes in one fenced `m365-changes`
  block in its result, one JSON object a line:
  `{"tool":"do_action","path":"/me/sendMail","body":{"message":{...}}}`. `tool` is
  `create_entity`, `update_entity`, `delete_entity` or `do_action`; `path` is a Microsoft
  Graph path (starting with `/`, no host); `body` is a JSON object (none for a delete);
  `ifMatch` is an entity's ETag, for an update or a delete. At most 20 changes. A block that
  breaks a rule fails the step, naming the line and the rule; a result with no block proposes
  nothing.
- Your sign-off (`approve @me`) shows each change first: a mail's recipients, subject and
  first lines, any other change's verb, path and the start of its body, and the list's
  SHA-256. Your signed answer covers exactly that text. Only your own sign-off counts. With
  [sign-off notices](commands.md#sign-off-notices-in-teams-or-mail) on, you are also told by mail or in
  Teams that it waits (never what it shows).
- The apply step checks that your approval was for the list as it is now, then makes each
  change once, in order, and stops at the first that fails or whose outcome is unknown. Its
  result lists each change's outcome and the changes not made. *Done* includes the item's
  id, ETag and web link when Work IQ gives them; a 202 means *accepted*. A 4xx status means
  *failed*; a status of 500 or more means *outcome unknown*: check in Microsoft 365 before
  trying again. This applies whether the status is in an answer or a JSON tool error. The
  report includes Work IQ's error code and the first sentence of its message when available,
  redacted and shortened. A change is never sent again, even if the agent restarts.
- The plan check refuses an apply step, naming the fix, without your sign-off between the
  two steps, with changes off or without the Work IQ sign-in, when another step applies
  the same step, or when `apply=` names more than one step (it takes only the step that
  proposes the changes). Both steps' results stay in the run's record, never on GitHub.

## Team steps: handing work down a level

A step can hand its work to a **lead**: a peer that does it with its own team. The lead's
owner writes a **team plan** for one of its folders, with `{task}` where the work goes (in
claims, `{task}` is a one-line brief of it):

```powershell
@'
claim: T-1 {task} passes the tests
build @bob:app verify=test attempts=3 claims=T-1 {task}
review after build @carol:app apply=build verify=test claims=T-1 Review the change
'@ | Set-Content team.plan
proofkin share team app team.plan --profile alice   # --clear removes it; share list shows it
```

The owner can also set or remove a folder's team plan in the web UI (This agent > Shared
folders > Team plan…).

Instead of writing one, the owner can let the lead's model write the team plan for each
team step the folder is handed:

```powershell
proofkin share team app --model --approve --profile alice   # --approve: you approve each plan first
```

In the web UI, the **Team plan…** dialog asks **Who writes the team plan**: **I do** (the
plan, as above) or **My model writes one for each team step**, with **Ask me to approve
each plan before it runs**; the folder's line then says *Takes team steps (its model writes
the plan)*. A written plan and the model replace each other, and `--clear` (**Remove team
plan**) removes either. Peers see only that the folder takes team steps.

- The model is the owner's default model and reasoning effort for the lead's first
  provider. It works read-only in the folder, holding one of the lead's task slots only
  while it writes. It is given the task as handed down (and a one-line brief of it), how a
  team plan is written, and the team it may use: the connected peers (except the agents the
  work came down from) with their roles, providers and the folders each shares with the
  lead (access, checks, whether they take team or pull request steps), the lead's squads
  and its skills. Team steps of its own are offered only when `levels=` lets the work go
  further down.
- Its plan (the answer's first fenced block) is checked as an owner's plan is before it
  runs. One that doesn't check out goes back to the model with its problems, at most 3
  tries in all; then the step fails with them.
- With `--approve`, each plan waits under **Waiting for your approval** (*Run this team plan
  for boss?*, with the plan) until the owner answers: **Approve** runs it, **Ask for
  changes** has the model write it again with the owner's note before they are asked again
  (at most 2 rounds; then only approve or reject), and **Reject** fails the step with their
  note. The [revision](#draft-revisions) keeps what the note doesn't change and flags
  unexpected removals and lower limits in the next approval request.
- Without `--approve` too, a plan that would run on another person's peer waits for the
  owner's approval the same way, its request naming those peers: the lead's model never
  runs work on other people's machines without its owner's sign-off. A peer is another
  person's unless it is one of the owner's digital workers, is marked as the owner's own,
  or the allowlist gives it the owner's own GitHub account (see [Security
  model](security-model.md)).
- The team run's plan starts with a comment saying who wrote it, and the lead's answer
  says so too, e.g. *This team plan was written by alice's model (copilot,
  claude-opus-5.5) for boss's team step, and approved by alice after 1 round of changes.*
- A lead that runs no models (an agent that only delegates) refuses team steps in such a
  folder.

The boss gives a step to the lead with `team`:

```text
claim: F-1 Reports can be exported as CSV
feature team @alice:app claims=F-1 Add CSV export to the report page
```

- The lead runs its team plan on **its** peers, digital workers and squads, with its own
  grants, and reports each of its steps upward as it goes: the boss sees them live under
  its step. On the lead's page the run shows as a plan of its own, for the boss's team
  step, and is saved in the lead's `runs/`.
- The result is the lead's team run, signed by the lead, with every team step's own signed
  evidence inside. A claim on the boss's step is proven only if that team run passed (so
  it has claims of its own, all proven) and every signature in it checks out, all the way
  down. `runs verify` checks the whole tree, offline.
- A team step needs edit access (`workspace-write` or `full`) in the lead's folder, and the
  folder must have a team plan (at most 20 steps). It takes no options for a model
  (`verify=`, `attempts=`, `apply=`, `mcp=`, `agent=`): the team plan decides how the work
  is done and checked.
- By default the lead's team does the work itself. `levels=2` or `levels=3` lets the
  team plan's own team steps hand it further down. `timeout=` on the step cancels every
  level below it.
- Work never goes back up: a lead never hands it to an agent it came down from, and a team
  plan step naming one fails with the reason.

## Projects: an app of several repositories

An app is often several repositories: a web app, an API, workers, infrastructure. A
**project** links them (#1158). It names its repositories, the order their changes usually
land in (the API before the web app that calls it), and where its plans are tracked. One
repository is enough: an app of one repository gets the card, **Lead** and **Documents**
too. A profile keeps its projects in `projects.json`. They aren't the GitHub
Projects boards a [tracker](lifecycle.md#tracked-work) adds its issues to.

```powershell
proofkin project create shop --repo acme/web --repo acme/api --repo acme/infra --order acme/infra,acme/api --profile boss
proofkin project create ledger --repo corp.ghe.com/acme/web --repo corp.ghe.com/acme/api --profile boss
proofkin project create books --repo https://dev.azure.com/fabrikam/books/_git/web --repo https://dev.azure.com/fabrikam/books/_git/api --tracker ado:fabrikam/books --profile boss
proofkin project list --profile boss
proofkin project remove shop --profile boss
```

- `--repo` names a repository: at least one, at most 20, none twice. Repeat it, or separate
  them with commas. Their changes land in the order given, unless `--order` names those that
  land first, each as `--repo` names it: here acme/infra's, then acme/api's, then acme/web's.
- A repository may name its host (#4183), as `proofkin tracker link --repo` takes it:
  - `host/owner/repo`, such as `acme.ghe.com/acme/web`: only folders linked to it on that host
    are the project's. The same `owner/repo` on two hosts is two repositories.
  - an Azure Repos URL, such as `https://dev.azure.com/acme/shop/_git/api`.
  - `owner/repo` names no host: it matches the folders linked to a repository of that name on
    any host.
- `--tracker` is where its plans' runs are tracked, in the forms a plan's `tracker:` takes:
  `owner/repo` (on the profile's GitHub host), `host/owner/repo`, or
  `ado:<organization>/<project>` for Azure Boards. An Azure Repos URL is refused, as a
  repository there has no issues. A tracker on another host than the profile's acts with the
  account mapped to it there. Without `--tracker`, the project saves none, and its runs are
  tracked as the first `--repo` is: in the tracker that repository
  [maps to](lifecycle.md#tracked-work), else in its own issues (its project's Azure Boards on
  Azure Repos), on its own host and with its account. A first `--repo` that names no host is on
  the one its linked folders report, also those the profile recorded while their peers are
  offline. With none, it is on the host the profile's accounts and tracker mappings name it on,
  else on the one GitHub host of all the repositories the run works in, else on the profile's.
  When accounts and mappings name it on several and the run's repositories don't settle it, the
  plan check asks for its host. `create`, `list`, the card, the lead and the drafter name the
  tracker that repository maps to, or no tracker when it is mapped to `off`.
- The **Documents** view reads each repository on its own GitHub host, with the account it uses
  there, and names those it can't read, such as one on Azure Repos (see
  [the Documents view](specs-and-design.md#the-documents-view)).
- `--merge owner` and `--delegate off` keep the project's merges and its plans' sign-offs with
  you (see [Keep merges and sign-offs with the owner](#keep-merges-and-sign-offs-with-the-owner)).
- `create` with a project's name again replaces it, but keeps those two settings unless you
  give them. A removed project's plans no longer check out.
- **In the web UI:** Settings › GitHub and the tracker › **Projects** lists each project's
  repositories in the order they land, with each one's host and the folders of connected
  peers linked to it (`@bob:api`), or a warning that none is, so no step can work there yet. A
  repository that names no host shows the one its linked folders report, and none while no
  folder reports it. **New project** (also a step of **Get started**) and **Change…** open a
  form: its name, its repositories one per line in the order they land (one is enough), and
  its tracker, each in the forms above. What the form or the agent refuses shows by its
  field. A project that names no tracker stays tracked as the repository it was given first,
  also when another lands before it, while the form lists that one. Under **What stays with
  you**, tick **You merge its pull requests**, **You answer its sign-offs** or both to
  [keep them with you](#keep-merges-and-sign-offs-with-the-owner) for this project's plans; not
  ticked, the boss's setting applies. The form names the command that keeps everything in a
  repository with you. Each project also has **Lead**,
  which opens a new [lead session](lead-sessions.md#the-lead-tab) on it, and **Documents**, which shows
  [its repositories' documents](specs-and-design.md#the-documents-view).
- **The API:** `POST /api/projects` with `{"name", "repos", "order"?, "tracker"?, "first"?,
  "keeps"?}` creates or replaces one, and `DELETE /api/projects/{name}` removes it. `keeps` is
  `{"merge"?: "owner" | "default", "delegate"?: "off" | "default"}`: what it leaves out stays as
  it is, and the answer and `GET /api/state` give both. Without a tracker, the
  project is tracked as `first` while that is one of `repos`, in any form, with or without its
  host, else as the first of `repos`. A `400` answer's `field` says
  which of `name`, `repos` and `tracker` its `error` is about. `GET /api/state` lists them as
  `projects`, each with its `name`, its `tracker` (when it names none, the tracker its first
  repository maps to, `no tracker (…)` for `off`, else that repository, or its project's `ado:`
  Azure Boards on Azure Repos, and `names_tracker` is false), the `first`
  repository it was given when it names no tracker and another lands before it (else null) and
  its `repos` in the order they land:
  `{repo, slug, host, folders}`, where `slug` is `repo` without its host. `host` is null while
  it isn't known; when the linked folders report several, `hosts` lists them. A project none of
  whose repositories' documents can be read also has `documents_problem`, the reason for each,
  worked out from the profile's links and accounts without asking GitHub.

### Keep merges and sign-offs with the owner

A project or a repository can keep its merges, its plans' sign-offs or both with its owner,
whatever the boss's own settings (`proofkin plans merge` and `proofkin plans delegate`) say
(#4620):

```powershell
proofkin project create shop --repo acme/web --repo acme/api --merge owner --delegate off --profile boss
proofkin inbox repo set github.com/acme/web --merge owner --profile boss
proofkin inbox repo set github.com/acme/web --merge default --profile boss
```

- **Merges follow these settings.** The boss reads them each time it looks at a ready pull
  request, and again right before it merges, whoever or whatever started the plan: you, a
  schedule, the Inbox, a develop session or a resumed run. One they keep says **ready for you to
  merge**, and stays out of the [merge queue](#the-merge-queue). Releasing a held merge or
  trying a merge again doesn't change that. One already in GitHub's merge queue is
  [taken out of it](merge-rules.md#how-the-boss-merges).
- **Merge anyway is your own merge.** On a ready pull request held because
  [main is failing](fix-main-first.md#the-merge-hold), **Merge anyway…** asks first, as
  always, then the boss merges that one, though its project or repository keeps merges with you.
  It counts [for the ready commit you saw](merge-rules.md#who-merges): a new push, another break
  of main or a setting made after your click ends it. Only you can release such a merge.
  With `merge=owner` on the step, or automatic merges off, you merge it on GitHub.
- **Merges outside plans** follow the repository's setting too: the boss leaves
  [dependency bots' pull requests](pull-request-steps.md#dependency-bots-pull-requests) to you,
  and asks you before it merges a [lessons pull request](skills.md#the-boss-merges-lessons).
- **Sign-offs follow these settings.** With `--delegate off`, the `approve @me` steps of the
  project's plans, or of plans with a step that works in the repository, wait for you as with
  `delegate: off`, and so do the review comments a worker declined on its pull requests. The
  sign-off's card says which setting keeps it, or that one couldn't be read. A release bump's
  sign-off waits too. The boss reads the settings when it asks for a sign-off, when delegated
  sign-offs are turned on, every few seconds while a setting keeps the sign-off with you, and
  again before it signs, and before each answer to a declined comment. Once nothing keeps one
  that waits, the boss answers it as it would have.
- A step works in the repository that the connected peers have linked to its folder, and a
  finished one worked in the repository its evidence names: the one its folder was linked to when
  the work started, even if the folder is linked to another now. A step that isn't finished
  counts the repositories of every member of its squad, and a pinned one those of its `or #squad`
  fallback. The boss can't tell which one that is when a finished step's evidence doesn't say, as
  from a peer of an older release. Nor can it, for a step that isn't finished, while a member of
  its squad or fallback isn't connected (for `#any`, any peer on the allowlist), while no
  connected peer shares the folder, or while the peer can't read its own repository links or, on
  an older release, names no repository for the folder. While
  any repository's setting keeps sign-offs with you, the sign-off then waits for you: that
  repository may be this one. A setting that keeps only merges doesn't hold it.
  A pinned step without `or #squad` counts only its own peer until it finishes.
- A pull request step's progress says who merges it as `merge_by`, for example
  `{"who": "owner", "from": "project", "why": "The owner merges: project shop keeps merges with
  the owner."}`. `who` is `owner` or `boss`, `from` the setting that decided, and `why` says so
  in words, also when a setting couldn't be read.
- A draft gets `merge=owner` on each pull request step a setting holds for, in place of a
  `merge=hold`, and `delegate: off` when one keeps its sign-offs, even when your goal mentions
  neither. It gets neither only because a repository isn't known now: that would stay once the
  peer is back, and the boss reads the settings again before it merges or asks for the sign-off.
- The plan check notes each pull request step and each sign-off of yours (`@me`) that a
  project's or a repository's setting keeps with you, and why. A plan without `merge=owner` or
  `delegate: off` still checks out.
- `--merge owner` keeps merges with the owner, and `--delegate off` sign-offs. `default` for
  either goes back to the boss's setting. An option you leave out stays as it is. A project
  or a repository without either keeps today's behavior. Given with a repository's Inbox
  options (`--on`, `--description`, …), both are saved or, on an error, neither.
- The stricter setting wins, whoever starts the plan. The boss's, the project's, the
  repository's, the plan's and the step's can each keep merges or sign-offs with the owner,
  and none can give the boss what another keeps. A plan can be stricter than its project and
  repository (`delegate: off` on the plan, `merge=owner` on a step), never looser.
- The card of a [pull request step](pull-request-steps.md#who-merges-and-signs-off) says who
  merges and which setting decided. The merge rules, the queue's included, respect it
  ([merge rules](merge-rules.md#who-merges)).
- A repository's setting is for plans in no project too. The repository doesn't have to be
  connected. The settings are in the `repo-settings.json` of the owner's profile, and a digital
  worker uses its owner's.
- A repository's setting goes by its name, as `host/owner/repo`. **It doesn't follow a rename or
  a transfer**: once the folder is linked again under the new name, the boss's setting applies
  there. Set the new name (`proofkin inbox repo set <new name> --merge owner`), and the old one
  back to `default`.
- A setting that can't be read, such as a damaged file or a project that is no longer there,
  keeps both with the owner. Drafts then say so too, and the plan check warns. While it isn't
  known which repository the work is in, only what some repository's setting keeps stays with
  you.
- `proofkin project list`, `proofkin inbox repo list`, `proofkin repo list` and
  `proofkin repo show` show the setting. A change needs no restart.
- In the web UI, the project form (**New project** and **Change…**) shows and changes a
  project's setting. Saving it changes only what you ticked or unticked there.

### A plan in a project

**A plan in a project** says so with `project: shop`:

```text
project: shop
infra @bob:infra Add the orders queue
ship-infra after infra pr @bob:infra
api @bob:api Add the orders endpoint
ship-api after api pr @bob:api
web after ship-api @bob:web Show the orders from the new endpoint
ship-web after web pr @bob:web
```

- Its run is tracked in the project's tracker, unless `tracker:`, `track: owner/repo#N` or
  `track: ado:organization/project#N` names another. Without a project tracker, it is
  tracked where its first repository's runs are, on that repository's host and with its
  account. Its `wait: #N` lines name issues there, read on the tracker's host with its account.
  Started at the terminal, it is tracked too.
- The issues its `track:` and `issue=` name are the project's (#4430). `#N` is in the project's
  tracker, or, when the project names none, in its only repository. The plan's own `tracker:`
  can choose one of the project's repositories for `#N`, never one outside the project.
  `owner/repo#N` that names a repository of the project, in any case, is on that repository's
  host. `host/owner/repo#N` and the issue's address (`https://host/owner/repo/issues/N`, with or
  without what follows it) are on the host they name. When a project names no tracker and has
  several repositories, or has one name on two hosts, the plan check doesn't guess: it lists
  each issue you could mean, as the reference to write. It also says to connect a repository
  that has no account on its host, and asks that host for nothing until you do. All issues of a
  tracked run are on its tracker's host. A step gets its issue's text and comments from that
  host, and the run comments on, links and closes that issue there, never the one of the same
  `owner/repo#N` on another host. A private repository's issue goes only where
  [the privacy guard](lifecycle.md#the-trackers-privacy-guard) and
  [work repositories](work-repositories.md) let it.
- With [automatic merges](#what-the-boss-does-by-itself) on, its pull requests merge in the
  project's order. A ready pull request in a repository that lands later waits, out of its
  [merge queue](#the-merge-queue), until the plan's pull requests in the repositories that
  land before it have merged. Its card says why, for example **waits for the pull request
  of step ship-api in acme/api to merge first: acme/api lands before acme/web in project
  shop**. Then it joins its repository's queue, which keeps the order its pull requests
  became ready in. Above, ship-api merges after ship-infra, and ship-web after ship-api.
  A pull request of a squad that shares repositories of the same name on several hosts counts
  as in the one that lands first until a member takes it.
- If a pull request it waits for ends without merging, the boss leaves its merge to you
  and says why. **Try the merge again** on its card lets the boss merge it anyway.
- A step waits for a pull request in another repository (`after`) only when its work needs
  that change merged first. Above, the web app's work calls the API's new endpoint, so `web`
  waits for `ship-api`. A plan whose `after` makes a pull request wait for one in a
  repository that lands after its own keeps its own order instead.
- The plan check warns about a step whose folder is linked to a repository outside the
  project, a pull request step whose repository isn't known (its peer isn't connected), and
  a plan that orders its pull requests against the project's order.
- The plan check asks for the host of a repository the project names as `owner/repo` when
  linked folders are in it on two hosts, naming both and the forms to write, such as
  `acme.ghe.com/acme/api` or `github.com/acme/api`. It is an error where the run's tracker
  depends on it (the first `--repo` of a project with no tracker), else a warning, also with
  `track: off` unless the plan has `wait:` lines.
- Its card in Tasks groups its pull requests by repository, in the order they merge: each
  with its step, how it stands, its pull request and, while it waits, its turn.

**Which issue `issue=` and `track:` mean.** Both take an issue in these forms, and a draft's
issue takes them too:

| Form | Example | Means |
| --- | --- | --- |
| `host/owner/repo#N` | `corp.ghe.com/acme/app#497` | Issue 497 of `acme/app` on that host |
| The issue's URL | `https://corp.ghe.com/acme/app/issues/497` | The same issue |
| `owner/repo#N` | `acme/app#497` | Without a `project:`, issue 497 of `acme/app` on the profile's GitHub host. With one, and `acme/app` is a repository of it, the issue on that repository's own host, so `corp.ghe.com` here; any other repository is on the host the project's plans are tracked on |
| `#N` | `#497` | Without a `project:`, an issue of the profile's tracker. With one, an issue of the project's tracker, or of its only repository when it has no tracker |

- An issue is read with the account connected to its repository, on its host
  ([repository accounts](repository-accounts.md#issues-and-their-accounts)); `acme/app#497`
  on `corp.ghe.com` and the same `owner/repo` and number on github.com are different issues,
  each read on its own host. A repository with no connected account isn't read.
- With a `project:`, a bare `#N` never means a repository outside the project: not the
  profile's tracker when the project has another, and not a public repository the profile
  tracks in. When the project has no tracker and several repositories, `#N` doesn't say which
  one. The plan check, and a draft, then ask which repository, so write `owner/repo#N` or
  `host/owner/repo#N`. Nothing is drafted from a guess.
- An issue of a private repository goes only where that repository's work may go, and never to
  a public tracker ([trust](trust.md#issue-text-of-a-private-repository)).
- [Lead](lead-sessions.md#issues-in-a-project) reads and names a project's issues the same way.

**Planning a project.** Start a [lead session](lead-sessions.md#the-lead-tab) with its **Project**, or
[draft a plan](#drafting-a-plan-with-a-model) with `--project shop`. The model learns the
project's repositories in the order they land, with the folders linked to each, and
drafts a plan that starts with `project: shop`. Each step goes to a folder linked to the
repository it changes, with a `pr` step in each repository, and a step waits for another
repository's pull request only when its work needs it.

## Scheduled plans

An agent can run a plan or a playbook **on its own at set times**: a nightly `learn`, a
weekday-morning review of what changed, an hourly end-to-end check through a peer. Each
run is an ordinary [evidence run](evidence-driven-development.md).

```powershell
proofkin schedule add nightly-learn --when "daily 02:00" --playbook learn --set peer=alice --confirm-waits --profile boss
proofkin schedule add smoke --when "every 1h" --plan smoke.plan --profile boss
proofkin schedule list --profile boss          # next run, last verdict and earlier results
proofkin schedule pause smoke --profile boss   # resume / remove
```

To take a devbox offline at 22:00 and bring it back at 07:00 on weekdays, give `boss`
control on that peer, then schedule two plans:

```powershell
'night offline @belton-devbox' | Set-Content night.plan
'morning online @belton-devbox' | Set-Content morning.plan
proofkin schedule add night --when "weekdays 22:00" --plan night.plan --profile boss
proofkin schedule add morning --when "weekdays 07:00" --plan morning.plan --profile boss
```

| `--when` (agent's time zone) | Runs |
| --- | --- |
| `every 30m`, `every 2h`, `every 1d` | fixed intervals from when you set or resume the schedule (at most every 5 minutes) |
| `daily 09:00` or `every day at 09:00` | every day at that time |
| `weekdays 08:30`, `weekends 10:00` | Monday to Friday, or Saturday and Sunday |
| `mon,wed,fri 17:00` | on those days |

- Schedules run while the profile's agent runs, with or without the web UI. Changes made
  with the CLI are picked up within 30 seconds, without a restart.
- **Time zone.** The **Schedule this plan** dialog names the agent's time zone and
  current UTC offset, for example `America/New_York (now UTC−05:00)`. If your browser is
  in the same zone, that's the only label you need. In another zone, the preview, card
  and toast show the agent's time with its zone, for example `9:00 AM America/New_York`,
  not the browser's time. `proofkin schedule list` names the zone and shows the UTC
  offset at each next or skipped run. The CLI asks the running web UI for the zone.
  Without one, it says the agent's zone is unknown and shows times in the shell's zone.
  `GET /api/schedules` and `POST /api/schedule-preview`
  return `time_zone` with the IANA name when available, the current `offset_seconds` and
  `offsets` for any listed times with a different offset. If the system has no name for
  the zone, the UTC offsets still identify the times.
- In `GET /api/schedules`, `last_run_unix` keeps the original start time across a restart.
  `live_plan_id` is the plan number in Tasks while the agent can match the schedule's
  active run ID to a running plan, otherwise `null`. A skipped slot is separate (`last_skip`).
  Once evidence is saved, `last_run_id` identifies that evidence run.
- **Clock changes.** When the spring change skips a schedule's time (`daily 02:30` when the
  clocks go from 02:00 to 03:00), the run still happens that day, at the first valid time
  after the gap: 03:00. A time in the hour the autumn change repeats runs **once**, at its
  first occurrence.
- A schedule never overlaps itself: if a run is still going when the next one is due, that
  run is **skipped**, not started when the earlier one ends. The next run is the first
  slot after the earlier run ends: an `every 1h` run due at 09:00 that ends at 10:30 is
  followed by the 11:00 slot, and a `daily 02:00` run that lasts past the next 02:00
  is followed by the 02:00 of the day after. The schedule's card and
  `proofkin schedule list` show the last skipped run and why ("Skipped 21:41: the run before
  was still going"). If the agent missed one or more slots while off, it runs the plan
  **once** at startup. A late start doesn't shift later slots.
- **A run that waits for a person stalls the schedule.** While a run waits, every later slot
  is skipped, so a plan with a step that waits for someone would run once and then wait for
  that person again and again. These steps wait:
  - a sign-off (`approve @…`), unless it is an `approve @me` that the profile delegates to the
    boss's model. One kept for you, such as with `delegate=off`, still waits;
  - a `pr` step whose merge is left to you, by `merge=owner` or because
    [**Merge pull requests automatically**](#what-the-boss-does-by-itself) is off, as it is by default;
  - a `pr` step that starts with its merge held (`merge=hold`);
  - a sign-off of yours or a `pr` step that its project or repository
    [keeps with you](#keep-merges-and-sign-offs-with-the-owner), or whose setting can't be read,
    as when no connected peer shares its folder and a repository's setting keeps them.

  Such a plan is **refused until you confirm it**, with a warning for each step, for example
  "each run waits for your sign-off in step confirm, and the schedule skips its slots
  meanwhile". **Schedule…** keeps what you entered and offers **Schedule anyway** (**Save
  anyway** when you change the plan of a schedule), and asks again if the plan changes after
  the warning. The API takes `confirm_waits: true`, and `proofkin schedule add` takes
  `--confirm-waits`. The `learn` playbook in the example above ends with your sign-off, so it
  needs the flag. A delegated sign-off needs no confirmation: a warning says that it goes to
  the boss's model. Schedules you already have keep running, and changing only their times
  asks nothing.
- **A plan drafted for a schedule has no sign-off and no claims.** When you draft it from
  **Schedule…**, or your words say it of the plan itself ("a plan for a schedule", "this plan
  runs every hour"), the drafter adds neither, except
  your sign-off that an `@workiq apply=` step needs. When only your words said so, the draft has
  a warning that its sign-offs and claims were left out, and a redraft still names each one the
  plan before it had. A goal about something else that runs every hour, or about a release
  schedule, keeps them.
  Claims are optional in a plan: the plan check doesn't require them.
  Without claims, the drafter gives the step that does the work an
  [`expect=`](#step-answers), and tells it which word to answer with once the work is done. A
  draft without one goes back to the model once, and one that still has none says so (#4569).
- **A plan that can't tell whether it did its work gets a warning.** When a scheduled plan has
  no claims and none of its steps has an `expect=`, a run whose model only answered looks like
  one that did its work. **Schedule…** and `proofkin schedule add` then warn: "nothing in this
  plan can tell a run that did its work from one that didn't: add expect= to its step". The
  plan can still be scheduled. A plan with no step a model runs gets no such warning, as none
  of its steps can have an `expect=`. See
  [a scheduled run that proved nothing](#a-scheduled-run-that-proved-nothing).
- After a [restart](#a-scheduled-run-that-was-going-when-the-agent-restarted), a recovered
  run still holds its schedule. **Run now** is refused and due times are skipped until it
  ends. Its result, including a cancellation or failure, belongs to that schedule alone,
  never to a replacement with the same name.
- **The plan is checked when you schedule it.** **Schedule…** and **Save changes** run the
  plan check, as **Run plan** does, and show its result in the dialog. An error no run could
  get past (an unknown peer, folder, skill or check, or a peer that isn't on the allowlist)
  refuses the schedule and says why, in the check's words. An allowlisted peer that's
  offline doesn't prevent saving: the dialog warns you, for example "alice isn't connected
  now: each run waits up to an hour for it." It's still refused if the allowlist says the
  peer may not have what the plan sends it, such as Microsoft 365 content outside its
  grant. `POST /api/schedules`,
  `PUT /api/schedules/{name}` and `proofkin schedule add` use the same check. Without a
  running web UI, or with one from an older release, the CLI uses the saved profile and
  allowlist. A peer's folders and
  checks can only be verified when the peer is connected.
- **Draft a plan for this schedule…**, in the **Schedule…** dialog, opens the plan editor on
  **Describe**. The draft request tells the drafter the plan is for a schedule, until you close
  the editor. The name and time you picked are there when you press **Schedule…** again.
- The plan is checked again before each run. If it can't start (say a peer it
  needs is still reconnecting after a restart), it is tried again every 2 minutes for an
  hour, then recorded as **missed** with the reason, and the schedule counts on from then.
  **Run now** says at once why a run can't start.
- Resuming a paused schedule counts from the moment you resume it: paused runs are not
  caught up.
- In the web UI, **Plan** mode has **Schedule…** to schedule the plan in the editor: pick
  how often (every day, weekdays, weekends, days you pick, every few minutes, hours or
  days, or the text form) and see the plan check and the next three runs, with the
  agent's time zone, before you save. The
  **Schedules** panel shows each schedule in plain words ("Weekdays at 08:30"), when it
  runs next ("in 3 hours"), its last run's result with a link to the evidence run, and
  **Run now**, **Pause**/**Resume**, **Edit** and **Delete**. Steps of scheduled runs
  appear as tasks, like any plan. The panel also shows whether failed runs resume on
  their own and who answers your sign-offs, each linked to its setting
  (`#settings/agent/auto-resume`, `#settings/agent/delegate`). When sign-offs aren't
  delegated, a scheduled plan that waits for your sign-off skips its next runs until you
  answer.
- **Last run.** For a plan without `claim:` lines, the result comes from its steps:

  | The run ended with | The card shows | `proofkin schedule list` shows |
  | --- | --- | --- |
  | every step done | **done · nothing proven** | `unverified` |
  | a step failed or was skipped, or its answer failed it ([`expect=`](#step-answers)) | **Failed**, in red | `failed` |
  | cancelled | **Cancelled** | the cancellation verdict |

  **Last run › Failed** finds failed plans even when the verdict still says
  `NO CLAIMS: 0/1 steps done (add claim: lines to prove something)`. A plan with claims
  is shown by its claims, as before: **Passed**, in green (`passed`), only when they are all
  proven and no step's answer failed it.

  `unverified` means that nothing proved the run did its work, even when its `pr` step merged a
  pull request whose checks passed: see
  [a scheduled run that proved nothing](#a-scheduled-run-that-proved-nothing).
  `GET /api/schedules` gives it in `last_status` and in the `status` of each entry of
  `recent_runs`. Runs an older release saved as `passed` are corrected from their evidence when
  the schedules are read: one without claims shows what its steps came to, and one whose
  evidence was deleted shows `unknown`.

- **Past runs.** The card links to the five most recent saved runs, newest first. Choose
  **Open run** for the latest result or an earlier result to open its evidence. **All runs**
  opens **Evidence runs** filtered by the schedule's name. There, choose **Started by a
  schedule** for all scheduled runs or a name such as `smoke` to see just its runs. You can
  combine that filter with a verdict or a find such as `since:1w`.
  Each new scheduled run, and any run that resumes it, keeps its name
  (**Scheduled: smoke**) even after deletion.
  Reusing a name includes both schedules in that name's filter. Older evidence saved
  without a schedule name stays available in the unfiltered list. `proofkin schedule list`
  shows the earlier results newest first, below the last verdict.
- **A running schedule.** Its card shows when the run started, in the agent's zone, and
  **Show in Tasks**, which opens that schedule's own plan in Tasks: the card is focused even
  in a collapsed group, and if the filters or the find hide it, the usual **Clear** prompt
  appears. Two schedules running the same plan text each lead to their own plan. It works
  for a run started on schedule, for **Run now**, and for a run the agent
  [recovered after a restart](#a-scheduled-run-that-was-going-when-the-agent-restarted).
  A slot skipped because the run was still going stays on the card beside it. When the run
  ends, the card replaces **Show in Tasks** with the verdict and **Open run**, which opens
  that run's saved evidence. **Open run** is never for work still in progress. This
  changes navigation only, not when schedules run.
- **Where the link comes from.** Only from the plan the schedule launched or recovered,
  identified by the run ID above, never from the schedule's name, its plan text or the
  second the run started. With no known active plan there is no **Show in Tasks**, and a
  replacement schedule with the same name never links to the old schedule's plan.

### A scheduled run that was going when the agent restarted

Like other plan runs, a scheduled run can continue after a restart.

- **What you see.** **Tasks** shows the run's steps with the `Schedule` label, as before the
  restart: the steps that had ended as they ended, the others waiting and then running
  again. **Schedules** and `proofkin schedule list` show the schedule as **running**. The
  schedule's card keeps the run's original start time, in the agent's zone, and its
  **Show in Tasks** opens the same plan as before the restart. If the agent stopped before
  saving the task list, it rebuilds the card from the run's checkpoint. If the recovered
  run's plan isn't known, the card shows no button rather than a guess.
- **Which run holds the schedule.** Before starting work, the agent saves the same unique
  run ID in the schedule and the run's checkpoint, separate from the evidence link. It
  checks that ID both when recovering the run and when recording its result. Even if two
  runs started in the same second, the first run's leftover checkpoint or late result
  can't take over the schedule, release it or replace the second run's result.
- **No second run.** Recovery happens before the scheduler checks for due runs. **Run now**
  says "already running" and due times are skipped until the recovered run ends.
- **The verdict and the evidence.** Once the run ends, the row shows its verdict (`PASS`,
  `FAIL`, `CANCELLED`, …) and **Open run**, a link to that run's saved evidence; **Show in
  Tasks** is gone. The schedule can run again.
- **Older profiles.** If the schedule has no active run ID but the checkpoint names the
  schedule, the agent still matches them by schedule identity and start second. If the
  checkpoint has no schedule link, the run continues as a plain plan instead.
- **A run that can't be recovered.** If the run's record can't be read, its plan no longer
  parses or checks, or its steps can't go on (the feed says why), the schedule doesn't
  stay **running** forever. As the agent starts, its entry is released and the last result
  says `cancelled: the run didn't go on after the restart`, followed by the reason when the
  run's record identified the run and schedule. A schedule left without a matching
  checkpoint gets the same cancellation, without an evidence link. It runs at its next
  due time, and **Run now** works again at once. If the schedule was removed or replaced,
  the run goes on as a plain plan, the feed says it isn't recorded on the schedule, and
  a replacement keeps its own last result.

<a id="a-scheduled-run-that-proved-nothing"></a>

### A scheduled run that proved nothing

A plan drafted for a schedule has no sign-off and no claims, so its run can end with every
step done and nothing proven: a step whose model couldn't do its work (it never called its
tool, it couldn't read a folder) still answers, and the step ends done (#4569).

- **Unverified, not passed.** A run with no claims whose steps all ended done is listed as
  **done · nothing proven** on the schedule's card, in its past runs and in **Last run**, and
  is `unverified` in the API: neither `passed` nor `failed`. The next run starts on time.
- **The plan check warns about it** when you schedule a plan with no claims and no `expect=`
  ([the warning](#scheduled-plans)).
- **How to fix it.** Add [`expect=`](#step-answers) to the plan's step, such as
  `expect=*checked*`, and say in the step's words to answer with that word when it did its
  work. A run whose step doesn't answer so, or whose model ends its answer with
  `NOT DONE: <why>`, **fails**, with the model's reason on the step's card, and the schedule
  says **Failed**. Such a failure isn't resumed on its own. Or give the plan a claim that a
  check proves. A run that ends done with `expect=` met is still shown as done and nothing
  proven when the plan has no claims: the answer is the model's word.

Edit the schedule to change its plan; runs already saved keep the status they had.
