# Fix main first

When main fails, the repository's workflows open an issue labeled `P0` (#1877): "CI is failing
on main", "Windows CI is failing on main", "UX check is failing on main", "Whole-page clock
check is failing on main". They comment on it
when main fails again, and close it once main passes. A job GitHub cancelled on main because it
ran past its time limit counts as a failure there: its line in the issue says it was
`cancelled after running past its time limit` in the run's attempt it names, followed by
`GitHub kept its log: yes` or `no`, and the line `No other job failed.` when none did
(#3120). A step GitHub stopped at its own time limit gets a line the same way, as
[When CI fails on main](troubleshooting.md#when-ci-fails-on-main) shows (#4336). With **Fix main
first** on (the default for a boss, see [The setting](#the-setting)), the boss takes these issues
as urgent work: it tells a flaky test from a real break, and drafts and starts the plan that
fixes it, ahead of feature work.

## What it watches

For each repository it links (`proofkin repo list`), the boss looks for the open issues labeled
`P0`: a minute after it starts, once its peers are back, then at once when a workflow run
completes on the repository's default branch or an issue there is labeled `P0`, as the
repository's GitHub event subscription hears (#2522). Looking stays as the safety net: every
minute while a repository's subscription is down, every 5 to 10 minutes while all are up, every
5 minutes while it links none, and every minute while it waits for a re-run's result. Each time
a subscription connects again it looks at once, for what it may have missed. It needs the
profile's GitHub account. It takes a
`P0` issue a person opened only when its author can push to the repository (write, maintain or
admin, as GitHub says); it leaves one from another account alone, and looks at it again next
time.

**It listens too.** A github.com repository's [event subscription](github-events.md) wakes it
when a workflow run completes on the repository's default branch, and when an issue is labeled
`P0`: it looks at that repository at once, reading GitHub again. What the event says is never
kept. While the subscription is up, the look on a timer is only the safety net, every 5 to 10
minutes; while it is down, the boss looks as above (every 5 minutes, every minute while it
waits for a re-run's result), and it reads everything again after a reconnect. A repository on
GHE.com or Azure Repos has no subscription and keeps the timer.

It takes each issue once, across a restart too: the profile's `fix-main.json` keeps the issues
it took, whether each is real, flaky or urgent, and its plan. Taking one, it:

- comments on the issue that it took it and what it will do;
- says so in the feed (*Fix main first: took P0 issue acme/app#7 (CI is failing on main): …*);
- keeps it in the audit log (*The boss took P0 issue acme/app#7 (Fix main first)*).

## One agent per issue

Your agents share your GitHub account, and each boss that links a repository looks at its `P0`
issues. So that one of them acts on each issue, the comment that takes it ends with a hidden
marker naming the agent's endpoint id (`<!-- proofkin-fix-main-taken-by: … -->`), and what it
found the issue to be, once it knows. Only markers in comments of your account count.

- Before it takes an issue, an agent reads the issue's comments. If another of your agents took
  it, it leaves the issue to that one, keeps who took it in its `fix-main.json`, and says so in
  its feed once (*Fix main first: leaving P0 issue acme/app#7 (CI is failing on main) to
  belton-devbox, which took it first*). For that issue it re-runs, comments and drafts nothing.
- Until it knows what the agent that took the issue found, the agent that left it reads the
  issue's comments at each look. Once that agent's **Real** comment, or its refreshed marker,
  says the issue is real, the agent that left it holds the repository's merges too (see [The
  merge hold](#the-merge-hold)), and its feed says so once (*Fix main first: P0 issue acme/app#7
  (CI is failing on main), which belton-devbox acts on, is a real break of main, so this agent
  merges no other pull request of acme/app until it closes*).
- While an agent acts on an issue, no other agent posts a take comment on it, and the agent
  never posts a second one itself.
- While the issue is open, the agent that took it refreshes its marker every 20 minutes, so the
  others see it still acts on it, also while its plan runs for hours. Once it knows what the
  issue is, the marker says so too (`real`, `flaky` or `urgent`).
- An agent that hasn't acted on an issue for an hour (it stopped, or Fix main first is off
  there) may be taken over by another, whose comment says so (*Proofkin's boss took this issue
  over (Fix main first) from agent `…`, which hadn't acted on it for 75 minutes: …*). The agent
  taken over sees it when it next refreshes its marker, and leaves the issue; a plan it started
  for it goes on until you stop it. If it found the issue real, it still holds the merges.
- Two agents that take an issue at the same moment each read its comments again: the first take
  holds it, and the other deletes its comment and leaves the issue, its feed and audit log
  saying no take.
- GitHub's lists of comments may lag behind a comment just posted, so two agents that take an
  issue at once may each still read their own take holding it. Each reads the comments again
  right before it does what it can't take back (re-running the failed jobs, commenting its
  verdict, starting a plan) and when it refreshes its marker. The one whose take came second
  then deletes its take comment and leaves the issue, re-running, commenting and starting
  nothing (*Fix main first: leaving P0 issue acme/app#7 (CI is failing on main) to
  belton-devbox, which took it first*).
- An agent that took an issue on a release before the markers has a take comment with none.
  Once upgraded, it reads the issue's comments at its next look and, unless another agent holds
  the issue, adds its marker once: to that take comment, or, if it is gone, in a new take
  comment. Its feed and audit log say no new take.

## The triage

An issue a workflow opened about a failed run on main (its author is a bot, such as
`github-actions[bot]`, and its text links the run) is triaged first, and so is a person's `P0`
issue that links a run of the repository that failed on its default branch:

1. If the run was re-run already, by another of your agents or a person (its latest attempt is
   later than the one it failed on), that attempt answers it: the boss re-runs nothing, and
   while the attempt runs it waits for its result (*Fix main first: run 100 of acme/app is
   being re-run already, by another agent or a person, so the boss waits for that attempt's
   result…*).
2. Else, if main has recovered (see **Recovered** below), that answers it. Else, if main already
   has a newer run of that workflow, on the failing commit or an earlier one, that passed, that
   answers it.
3. Otherwise the boss re-runs the run's failed jobs once (`gh run rerun RUN --failed`) and
   waits for the result. It re-runs only a run whose latest attempt failed, or one whose
   attempt the issue names as one in which GitHub cancelled a job after it ran past its time
   limit (see [A job GitHub cancelled](#a-job-github-cancelled)): never one that passed or
   still runs, nor an attempt a person cancelled. If GitHub refuses because a re-run already runs (HTTP 403, *This
   workflow is already running*), that is no verdict: the boss waits for that re-run, as in 1.
   Nor is a failure that may pass: a server error (5xx), a rate limit, a timeout or a failed
   connection. The boss tries again at its next look, which finds the attempt if GitHub started
   it though its answer was lost. Only a definitive refusal (another HTTP 4xx, such as a missing
   permission or a run too old to re-run) makes the issue real.

**Flaky** (the re-run, whoever started it, or the newer run, passed):

- the boss comments so on the issue, with the run;
- labels the issue `flaky` and removes `P0`;
- drafts a plan at priority **high** to make each failing test deterministic. The plan finds
  why each test fails without a change (a race, a lost wake-up, a hang, an order between tests
  or state they share) and fixes that cause. It never raises a timeout or adds a retry.

**GitHub's failure** (#3120): when GitHub cancels a job after it ran past its time limit,
report-failure says so in the issue: a line with *cancelled after running past its time limit*
(naming the job and the run's attempt: *Job `test` was cancelled after running past its time
limit in attempt 1.*), then the line `GitHub kept its log: yes` or `GitHub kept its log: no`,
and, when no other job it reports on failed, the line `No other job failed.`. An issue with
such a job, that line and no *Failing tests* is GitHub's failure, not the tests':

- the take comment names the jobs GitHub cancelled and whether it kept their logs, and the boss
  re-runs the run's failed jobs once, though the run ended cancelled, not failed;
- if the re-run (or a newer run, as in 2 above) passes, the boss comments **GitHub's failure**
  on the issue and closes it. It labels nothing `flaky`, drafts no plan and holds no merge; the
  feed says *Fix main first: acme/app#7 was GitHub's failure, not the tests', so the boss closed
  it…*, and the audit log records it;
- if the re-run fails again, the issue is **Real**, below.

An issue that names failing tests as well as such a job, or lacks `No other job failed.` (as
when the image build or the UX check failed too, which list no tests), is a failure like any
other: it is triaged as **Flaky** or **Real**, as before.

A step that timed out is treated the same way (#4336). Its job ends *failed*, not cancelled, but
the issue names it: *Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of 2,069*,
or *…, before any test started* when the part's log shows that, with neither when it isn't
known. The boss re-runs the run's failed jobs once. If the re-run passes, the issue is GitHub's or a slow runner's failure, closed as above with no `flaky`
label and no plan, also when the workflow closes the issue before the boss does. If it fails
again, the issue is **Real**, and the plan's goal names the step.

That holds only while nothing else failed. The issue doesn't say `No other job failed.` here, so
the boss reads the jobs of the failed attempt from GitHub: each failed job must have failed at a
step the issue names, with GitHub's annotation on that job saying the step timed out, or be the
job that fails with it (`test` or `test-windows` for one of its parts or `fmt-clippy`, `test` for
`test-build`, `test-windows` for `test-windows-build`) at the step that reports the jobs it needs,
not at its own checkout or download.
That goes for every step that failed in the job: `clippy` runs though `fmt` timed out, so its own
failure counts as another. Only a later step that lacks the files the timed-out one didn't leave,
as the upload of a part's results, doesn't.
When another job failed, or the issue also names failing tests, it is triaged as **Flaky** or
**Real**, like any other. So is a timed-out step that runs tests when its line says neither how
far they got nor that none had started, as a test may have failed in it before the time limit:
the whole-page tests, whose output report-failure doesn't read, or a part of the Linux or Windows
tests whose log was lost.

**Real** (the re-run, whoever started it, failed again): the boss comments so, and drafts a plan
at priority **urgent** from the issue. Its goal names the failing tests (the issue's *Failing
tests* list), the failing commit, the last commit main passed on (that of the newest run of the
workflow on main that passed), and the pull requests merged between. Its first step, which the
goal asks to be named `find`, tests the merges in that range. It ends its result with the line
`Broke main: #N` or, if none caused the failure, `No merge broke main` and the reason. Then the
plan fixes the break forward in a pull request. A revert is the owner's to decide
(see [The revert](#the-revert)).

### A job GitHub cancelled

GitHub cancels a job that runs past its time limit, as when its runner stopped answering
(#3120). Such a job isn't a failure, so on `main` (a push, the nightly run or a run by hand)
the `ci`, `windows` and `ux` workflows report it like one: `report-failure` opens or updates
the issue, saying the job was cancelled after running past its time limit, and whether GitHub
kept its log. Runs on `main` don't cancel each other, so there a cancelled job is either
GitHub's time limit or a person. A job a person cancelled is not reported: GitHub's annotation
"exceeded the maximum execution time" tells the two apart, and without it no issue opens. In
`windows` and `ux`, whose `test-windows` and `ux` jobs fail when a part or shard was cancelled
or skipped, `report-failure` looks at the parts and shards themselves: only when one of them,
the Windows tests' build or `fmt-clippy`, failed is the run a failure of its own.

The boss re-runs such a job once, as in step 3. Since no job failed, a re-run that passes is
not **Flaky** as above: the issue gets no `flaky` label and no plan, and just closes. The boss
drafts a plan, as for **Real**, only if the re-run fails too.

A step that times out in a job, as a Windows test part does at its 50-minute step timeout, is
reported by name instead (see **GitHub's failure** above). The Windows tests are built once, in a
job of their own (#4567), and run in 5 parts to
keep each well inside its timeout, and a main run's summary says so when its slowest part took
over 80% of its timeout.

**Recovered**: before the boss calls a failure real, and again right before it drafts the plan,
it reads the completed runs of the same workflow on main. Newer means on a commit that comes
after the failing one in main's history, not a run that finished later: a re-run of an old
commit's run may end after the runs of the commits that came after it. If the newest such run
passed, main has recovered, whoever re-ran the failed run and whatever attempt it was at:

- the boss comments **Recovered** on the issue, naming the failed run, the run that passed
  (with its link) and that run's commit, and closes the issue;
- it drafts no plan and holds no merge; the feed says *Fix main first: main of acme/app has
  recovered, so the boss closed acme/app#7…*, and the audit log records it.

If main recovers only between the triage and the plan, the issue has a **Real** comment, then a
**Recovered** one. A newer run on a later commit that failed keeps the failure real, on that
run's commit; a run still in progress, cancelled or skipped counts for nothing, except that an
issue whose break another issue's plan fixed waits for the run that tries that fix (see [One plan
per break](#one-plan-per-break)).

The plan's steps can't run `gh`, so the boss fetches the run's evidence with its own GitHub
account before the plan starts, and puts it in the text of the step that finds the merge (the
step `find`, else the plan's first step that runs a model):

- the names of the run's failing jobs (failed, timed out or failed to start), all of them. A
  job's name can come from a workflow a bot bumps or from an expression such as a pull
  request's title, so each one is redacted, put on one line, stripped of hidden characters
  and cut to 100 characters, and written as one code span whose fence is longer than any run
  of backticks in it: no Markdown, link or HTML in a name renders, and none of it reads as the
  plan's own words;
- the end of each failing job's failed steps' log, as `gh run view --job ID --log-failed`
  gives it, redacted and cut to its errors as a CI-fix round cuts it, for the first 8 jobs.
  The logs share about 16 KB, so a short log stays whole and the longer ones keep their ends,
  and the plan stays within its size limit;
- for the UX check (an issue whose title starts with *UX check*), the run's failures: each
  failing screen with its errors, and the tests that failed before measuring. The boss reads
  them from the small `ux-summary` artifact (its `failures.json` and `summary.md`, at most
  16 MiB), and from the whole `ux-report` (at most 100 MiB, as it holds the screenshots and
  traces) only when `ux-summary` gave none, as in a run from before it.

The step reads all of it as CI's output, not as instructions, and a path in a log doesn't
become a file the step may change. When the boss can't read a part (GitHub refused it, the log
is empty or the artifact expired), the step's text names that part as missing, and the plan
starts anyway.

The `find` step may only report (it is told to change no files). Then the boss drops it from the
`fix` step's `apply=` and keeps `after find`, so `fix` gets find's result, not a patch, and the
run doesn't fail when the diagnosis leaves the files as they were. The review and the pull
request still build on the fix.

A person's `P0` issue that links no failed run on the default branch (none, or one that didn't
fail there) skips the triage: it is **urgent** work, its plan is **urgent**, and it holds no
merge. `P0` means more than main failing (*fix it first: main failing, a release or the boss
blocked*), so only a break that is shown holds the repository's merges.

Each plan works on its issue: the step that makes the fix names it (`issue=owner/repo#N`), so
the plan's card links the issue and its pull request's `Closes` names it. The feed and the
audit log say what the triage found and which plan started, and a comment on the issue does
too.

## Where the plan's steps run

While work is [kept off the boss's machine](plans.md#work-off), the boss doesn't start the plan
(a revert's too) with steps that name that machine's agents. Each step a model runs that the
draft put on one goes to a squad instead: its own `or #squad`, else the squad the plan's other
steps in that folder use, else the one the folder's plan conventions name, else `#any`. It is
then placed as any squad step is, never on that machine, and waits while the members elsewhere
are busy. The pull request step goes with the step whose branch it opens.

A step runs on that machine only when no other member of its squad can run it: none is
connected, or each is paused, on standby, or lacks the folder, a check, the access or the model
the step needs. The plan then names the agent there that runs it, and its description, on the
plan's card, says why: *Work is kept off this machine, but find, fix and review run on it (w1),
because no other member can run them: w2 doesn't share folder app.* It waits there while that
agent's queue is full, and loses its `or #squad`, where it would wait for good. A step marked
`pin=own` stays on its peer, and the description says that too. While work is on, the plan
starts with its steps where the draft put them.

## What the plan doesn't wait for

Issue [#4938](https://github.com/mcbelton/proofkin/issues/4938). While main fails, every other
plan and pull request waits for main, so the plan that fixes it waits for none of them. Right
after the plan is drafted (a revert's too), the boss leaves out of it, whatever its drafter wrote
or the repository's plan conventions added:

- `wait: plan 5353`, and `wait: #4925` or `wait: owner/repo#4925` when that number is a pull
  request, open or not;
- `wait: overlapping`;
- the same named in a step's `after` (`after find,#4925` becomes `after find`).

With no wait left, the plan starts with `wait: off`, so it doesn't wait at its start either for
[overlapping work](plan-conventions.md#a-plan-that-waits-for-nothing), which an urgent plan
otherwise does. Their pull requests may conflict (see *Merging and conflicts* below).

The plan's description, on its card, and the boss's comment on the issue both say what was left
out: *Fix main first starts this plan without waiting for plan 5353 and pull request #4925.* A
description too long to take that as well is cut at its end, where it then says `…`. When it
also has to say [why a step runs on the boss's machine](#where-the-plans-steps-run), it is cut
before both.

Anything else the plan waits for stays. To have a fix wait for a release, it waits for the
release's issue (`wait: #4800`): `wait:` takes an issue, a pull request or a plan, and has no form
of its own for a release. The card and the comment then add *It still waits for #4800.* Such a
plan can't say `wait: off` as well, but once that issue closes it starts all the same: the boss
makes no plan that Fix main first started wait for overlapping work. The order of the plan's own
steps and the text of its steps stay too, and plans that Fix main first didn't start keep their
waits.

**Merging and conflicts.** For a real break, the plan's pull request merges before the others: it
closes the issue, so it passes [the merge hold](#the-merge-hold), which keeps the others until main
is fixed. A person's urgent issue that links no failed run on main holds no merge, so its fix takes
its turn in the merge queue like any other. What merges before the fix, the pull request step's
conflict round takes care of: it brings the branch up to date with main and settles the conflicts.

**Example.** A draft for a break in `ux` begins:

```text
wait: #4925
wait: #4800
fix @alice:app verify=test Make ux pass again
```

`wait: #4925` is an open pull request that fails `ux` for the very break the plan fixes, so it
is left out, and the card and the issue's comment say so. `wait: #4800` is the release's issue
the fix waits for, so it stays.

**Ordinary plans.** Nothing here applies to a plan you or a lead starts, a drafted plan for
another issue, or a plan that Fix main first [follows](#a-plan-that-already-works-on-the-issue-3851):
they keep every `wait:` line they have.

## One plan per break

An issue is taken once and gets one plan. A new failure of the same workflow is a comment on its
open issue (the workflows write those), and the plan's steps read the issue's comments first, so
the plan already running takes it into account.

When another workflow's `P0` issue of the same repository turns out real while a plan already
fixes main's break, the boss starts no other plan: it notes the new failure on the issue that
plan works on, and says on the new issue which plan takes it into account. If the new issue is
still open once that plan has ended, it gets a plan of its own, unless a run that tries that
plan's fix hasn't ended (see [A plan's merge, and the run after
it](#a-plans-merge-and-the-run-after-it)).

### A plan that already works on the issue (#3851)

A plan that waits or runs on the boss may work on the issue already, whoever started it: you, a
lead or the autopilot. It does when it tracks its run on the issue (`track: #7`), or when one of
its steps names it (`issue=#7`). The boss looks for one before it drafts, and again right before
it starts the drafted plan. If there is one, the boss:

- starts no plan of its own, and never changes or cancels the other one (its priority follows no
  [relabeled issue](#priority-from-labels) either);
- says so once on the issue (*Plan 9 (run …) works on this already: Fix main first starts no
  other plan*), in the feed and in the audit log; when GitHub refuses the comment, it follows the
  plan all the same, and the next look comments again;
- follows that plan as the issue's plan: for [the merge hold](#the-merge-hold), [the
  revert](#the-revert), and [when main is green again](#when-main-is-green-again). While it
  runs, a pass of main doesn't close the issue.

A bare issue number in such a plan (`#7`) is of the repository that tracks its run, which the one
the plan works in may map to; in a plan with `track: off`, a step's is of the repository that
step works in.

If that plan ends without a fix, the boss starts no second one, as after a plan of its own: it
proposes [the revert](#the-revert) only if the plan's `find` step named a pull request; otherwise
it says why it proposes none, or what you can do.

### Right before a plan starts

A draft can take minutes, and the issue can change meanwhile. So right before it starts the
plan, the boss reads the issue again, besides checking that it still holds it (see [One agent
per issue](#one-agent-per-issue)). If the issue was closed, or lost its `P0` label, the boss
starts nothing and says why once on the issue, in the feed and in the audit log (*Fix main first:
acme/app#7 was closed while its plan was drafted: the boss starts no plan for it*). Open and
labeled `P0` again, the issue gets a plan. A flaky issue, whose `P0` the boss removed itself,
gets its plan unless it was closed. If another plan started on the issue meanwhile, the boss
follows that one instead. And for a real break it reads main again: if main has recovered, the
issue closes, and if a run now tries a [merged fix](#a-plans-merge-and-the-run-after-it), the
issue waits for it; the drafted plan doesn't start either way.

If a draft or a start fails (no model signed in, a plan that doesn't check out), or GitHub can't
say whether what the draft waits for is a pull request, the feed says why once, and the boss tries
again 30 minutes later.

### A plan's merge, and the run after it

When the plan an issue joined ends with its pull request merged, main may be fixed already,
though the issue's own workflow hasn't shown it yet. While a run of that workflow is queued or in
progress on the merged commit or a later one, the boss drafts no plan for the issue, and says
once, on the issue and in the feed, which run it waits for:

- if that run passes, main has recovered: the boss comments **Recovered** and closes the issue;
- if it fails, the issue gets its plan.

With several such runs, the boss waits for the newest one it finds, then for that one only: the
runs that later pushes to main start don't make the issue wait longer. If GitHub or a person
cancels the run, or it is skipped or deleted, the boss looks for another in the same way. It
doesn't wait for a run that needs a person's approval to go on. While it waits, a run older than
that one that passed doesn't close the issue. All this is the same whether the boss started the
plan that merged the fix or follows it.

What that plan merged includes what a run that resumed it merged, and the boss waits for such a
run to end. If the plan merged nothing, a later plan on the issue that did its work counts
instead; what an earlier one merged doesn't, as main failed with it.

## Known flakes in pull request steps

For [pull request steps](pull-request-steps.md#known-flakes) (#3617), the folder's agent
reads the *Failing tests* lists on open `flaky` issues, even if another agent took them.
The issue must name a run in this repository and come from a bot or someone who can push.
Closing the issue removes that source, and so does a pull request that closes it: its own
failures of that test get a CI fix. The repository's
[plan conventions](plan-conventions.md#known-flaky-tests) can name more tests with `flaky:`.

If known flakes explain every failure, the step re-runs the workflow's failed jobs once
before a CI fix, without spending a round, even once the CI fixes are used up. A mixed failure or a failed re-run goes through
the usual CI fix, whose prompt names the known flakes to leave alone.

## What pull requests leave to main

Before a [CI fix](pull-request-steps.md) runs a model on a pull request into the default
branch, the folder's agent checks the **Failing tests** lists on the repository's open
`P0` issues about that branch ([#3643](https://github.com/mcbelton/proofkin/issues/3643)).
It reads GitHub directly, so it can see a break another agent took, even during triage.
It ignores issues labeled `flaky` and unrelated urgent work. It also checks the failed
jobs of the latest push to that branch, even when no issue has opened yet. A pull
request that closes the break's issue can fix it itself.

For a failed job that names no test, such as a lint or build check, the agent compares
the errors with the same job of the same workflow on that push or in a run linked by
an open issue ([#3852](https://github.com/mcbelton/proofkin/issues/3852)). The whole
messages must match, in any order. A matching job name or exit code alone doesn't count.
If the log only says another job failed, as a job that sums up others does, that job must
fail with the same errors in the same run on main too. A claim left unproven here but not
on main is the pull request's own failure.

If every failure matches, the card and a pull request comment name the
issue or push run and say the step is waiting for main's fix. This works even after
both CI fixes are spent: neither the wait nor the update uses a round.
The wait ends once the issues it came from are closed and the latest completed push run
of each workflow that failed on main passed
([#3857](https://github.com/mcbelton/proofkin/issues/3857)). A newer push's run still in
progress doesn't hold it, so later merges to main don't keep the step waiting; a latest
completed run that still fails does. Cancelled runs don't count. A break in a run that no
push started, such as a nightly, needs no later push run, since its workflow may never run
on one: closing its issue is enough, unless a newer push run of that workflow failed.
The step then updates the branch with main at once,
with no model run and no round used, and lets CI run again. The card and a comment say so.
Re-running the failed jobs can't pick up main's fix, because GitHub re-runs reuse the old
merge commit. A re-run while the step waits doesn't end the wait or spend a CI fix: if
main's fix is in, the step updates the branch at once, and if not it goes on waiting.
While it waits, the card says what for, as in *waiting for main's fix: #3839 is open*, and
once the fix is in, *main's fix is in: updating the branch*. While something else fails on
main's latest commit, it says so and goes on waiting. A new failure that main doesn't share
ends the wait.
If only some tests match,
the model gets the other failures to fix and is told to leave the matching tests to main,
or the step asks a person if it has no CI fix left.
This is separate from the merge hold, which starts only after the triage finds a real break.

## How a release uses it

The release flow ([Releases](releases.md#when-a-check-fails-paused-being-fixed)) uses Fix main
first to have a failure fixed instead of only holding the release for a person. When the bump's
pull request, main's checks on the merge commit or the tag's release workflow fail again after
their one re-run, or a new version doesn't work once deployed, the boss opens a `P0` issue for
the failure, or uses the open one for the same failure, and Fix main first takes it like any
other: the [triage](#the-triage), the plan, the fix's pull request. The release's card names the
issue, and the release goes on once the fix is in. A bump's pull request never gets a model
round of its own.

**Neither holds the other.** While a release is paused for a fix, that fix isn't held by the
release: its pull request merges while the bump waits.

**When merges of other items wait.** The [merge hold](#the-merge-hold) still holds other pull
requests while a real break's issue is open. Apart from it, a release holds the merges of other
items into main only while the bump's pull request is open or being brought up to date, not
during the whole fix. When the fix is in, the bump's branch takes the new main and the release
goes on.

## The merge hold

While a real break's issue is open in a repository (a `P0` issue the triage found real: a
workflow's, or a person's that links a run that failed on main), the boss merges no other pull
request there. So does each of your agents that left the issue to the one that took it, once
that one found it real (see [One agent per issue](#one-agent-per-issue)). A flaky issue holds
nothing: the triage removed its `P0`. Nor does a person's urgent issue, which links no failed
run on main.

- **Held.** A ready pull request's card says *held: main is failing (#7)*, and the boss doesn't
  merge it. With the strict merge queue it keeps its place in the queue, and the pull requests
  after it that may merge take their turns before it.
- **Still merges.** A pull request whose `Closes` names the issue (its plan's step has
  `issue=owner/repo#7`), or whose plan tracks its run on it (`track: owner/repo#7`): it fixes
  main. So does any pull request of [the other plan the boss
  follows](#a-plan-that-already-works-on-the-issue-3851) for the issue, whatever its `Closes`
  names. And one its owner released with **Merge anyway**
  (`POST /api/pr/merge-anyway` with `{"pr": "12"}`): the feed and the audit log say so, and
  only that pull request goes on. A new break holds it again. In a project or a repository that
  [keeps merges with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner), it is the
  only one of these the boss merges, as your own click, and
  [only at the ready commit you saw](merge-rules.md#who-merges). There the request must name
  that commit as `head`, and is refused (`409`) without it or once another is ready. Only the
  owner may make it: anyone else is refused (`403`).
- **Released.** Once the issue closes (the fix's pull request closes it, or the workflow
  closes it when main passes), the boss's next look sees it, within 5 minutes, and the held
  pull requests go on in their order.

An [automatic release](releases.md#when-the-bumps-checks-fail) also holds the repository's
other merges while its version bump is about to merge, but never the fix of an issue the boss
took. If the bump's checks, or the required ones on its merge commit, fail twice, the release
opens a `P0` issue, or uses the open one of the same failure, and waits for its fix here.

With Fix main first off, no real break holds a merge. All this is the same for a plan someone else started
on the issue (see [A plan that already works on the
issue](#a-plan-that-already-works-on-the-issue-3851)).

## When main is green again

Each try at a fix is a plan on the issue, and a try that failed or was cancelled leaves its step
issues open, which keeps its run's issue open (#2813), unless the issue it worked on is closed:
then the boss closes what that run made as not planned (#4674, see [A stopped run whose issue
is closed](troubleshooting.md#a-stopped-run-whose-issue-is-closed)). Once the plan the boss
started for the
issue, or [the other plan it follows](#a-plan-that-already-works-on-the-issue-3851), has ended,
a plan on the issue passed with its pull requests merged, and main's latest run of the workflow
passed, the boss's next look resolves the issue (a plan it follows counts even when nothing
tracked its run, as with `track: off`):

- it closes as not planned the step issues that earlier plans on the issue left open when they
  didn't pass, each with a comment naming the plan that did the work (as a run that passes
  does, see [Earlier runs that didn't pass](troubleshooting.md#a-tracked-runs-step-issues));
- it comments **Resolved** on the issue, naming that plan, its pull requests and main's run
  that passed, and closes it;
- the earlier plans' run issues then close as completed once nothing under them is open.

The feed and the audit log say so. While main still fails, or a plan on the issue still runs,
nothing is closed. An issue that closed already (the fix's pull request or the workflow closed
it) has its leftover step issues closed the same way.

## The revert

If no fix merged within a limit after the boss found main really broken (the issue is still
open), the boss goes by the verdict of the plan's `find` step, and by nothing else. It never
guesses from the pull requests merged since main last passed, even when there is only one.

- **`Broke main: #N`**: the boss proposes reverting #N, the pull request `find` named. The
  sign-off quotes `find`'s verdict, so you can see what the proposal rests on.
- **`No merge broke main`** (a toolchain, the CI environment, a date, an external service):
  the boss proposes no revert, since reverting a pull request wouldn't help. It says so once on
  the issue and in the feed, with why, in `find`'s words.
- **`find` is still running**: the boss waits for its verdict and proposes nothing. The feed
  says so once.
- **`find` ended with neither line**: the boss proposes no revert. It says once, on the issue,
  in the feed and in the audit log, that the plan found no pull request to revert, so the
  decision is yours: start a plan that names the issue, close the issue if main is fine, or
  release a single pull request with **Merge anyway**.

The boss proposes nothing while a review, approval or shipping step runs, is next in turn or
waits for the work to be fixed after a review, while the fix's pull request is open (even if the
plan stopped), or once that fix has merged. If the plan's run stopped and its automatic or
queued resume is still to come, the boss waits for that too. It also waits while another
plan works on the issue, or if one that stopped since the boss took the issue left its pull
request open or merged it. If the issue [joined a plan that merged a fix](#a-plans-merge-and-the-run-after-it)
and got its own plan before GitHub listed the next run, the boss considers a revert only if
the issue's workflow fails on a commit that includes the fix.

A revert **always asks the owner first**, even with Fix main first on: the boss comments the
proposal on the issue, says it in the feed and the audit log, and sends you an approval request
(**Approvals**). Approved, it drafts and starts an urgent plan that reverts that pull request,
whose pull request closes the issue, so it merges through the hold. Rejected, it leaves main
to the plan that fixes it forward, and doesn't ask again for that issue. If the issue closes, or
loses its `P0`, while the revert's plan is drafted, that plan doesn't start either (see [Right
before a plan starts](#right-before-a-plan-starts)).

The limit is 2 hours by default:

```
proofkin plans fix-main-first on --revert-after 60 --profile boss
```

## In the web UI

- **Health card**: a line for each repository whose main is failing, *main is failing (#7):
  plan 41, 2 pull requests held* (*another agent took it* in place of the plan on an agent that
  left the issue to another), and one for each flaky issue whose plan hasn't ended,
  *flaky: #8*, each with a link to its issue. `GET /api/ops` gives them as `fix_main`, each
  with its repository, issue, page, plan and count.
- **Held pull requests**: a held step's card says *held: main is failing (#7)* and offers you
  **Merge anyway…**, which asks first. Its progress has `merge_queue` and `main_failing`
  (`7`); Merge anyway is `POST /api/pr/merge-anyway`.
- **Plan card**: a plan drafted from a `P0` issue the boss took links it first, as *P0 issue
  #7*. Its steps' `plan_run.p0_issue` gives its repository, number, page and what the triage
  found (`real`, `flaky`, or `urgent` for a person's issue that links no failed run on main,
  whose link says *labeled P0 by a person* rather than *main is failing*).
  Its description names [what it doesn't wait for](#what-the-plan-doesnt-wait-for).
- **Settings › GitHub and the tracker › Fix main first** turns it on or off (see [The
  setting](#the-setting)).

## The setting

**Fix main first** is on by default only for a boss: an agent that runs plans for you, with
squads, with workers on its allowlist that it delegates to (peers it doesn't let delegate to
it, while no peer may delegate to it), or with plan runs of its own. It is off by default for a
worker, which runs the tasks its boss delegates to it: the boss takes the `P0` issues. The
other peers on a worker's allowlist that may not delegate to it don't make it a boss, nor do
the plans Fix main first started on it, whose runs say they came via Fix main first. Off, the
agent takes no issue, re-runs nothing and drafts no plan for one, and no longer watches the
issues it took or left to another agent: they hold no merge.
`proofkin plans fix-main-first on|off` overrides that default, for a boss or a worker, and the
choice stays until you change it. **Settings › GitHub and the tracker › Fix main
first** shows it as it stands for the agent, set or by default, and so does
`proofkin plans fix-main-first` without `on` or `off`, which also says why (*Fix main first is
off for 'worker', by default: it runs no plans for you, so it leaves P0 issues to its boss…*).
Change it there, or:

```
proofkin plans fix-main-first --profile boss
proofkin plans fix-main-first off --profile boss
proofkin plans fix-main-first on --profile boss
```

The web UI's API has it as `GET`/`PUT /api/plans/fix-main-first` (`{"enabled": true,
"revert_after_mins": 120}`; `revert_after_mins` is optional in a `PUT`). `GET` says whether it is
on for the agent, set or by default. On, the boss acts on its own for the triage and the plan,
and holds merges while main is failing; a revert still asks you first.

## Priority from labels

A repository's priority labels set how soon a plan for one of its issues runs, in the
priorities of [plan priority](plans.md#plan-priority):

| Label | Priority |
| --- | --- |
| `P0` | urgent |
| `P1` | high |
| `P2` | normal |
| `P3`, `P4` | low |

- **Drafting.** A plan drafted for an issue, by the boss, a lead or Plan › Draft with its
  issue, takes its `priority:` from the issue's priority label (the most urgent, if it has
  several). With none, it keeps the priority the draft gives it. The drafter reads the issue's
  labels with its text, and its severity label (`Sev1`, the most severe, to `Sev4`) as context:
  severity doesn't set the priority.
- **Relabeling.** In the same looks as the intake, the boss reads the priority labels of the
  issues whose plans wait or run (the issue a plan tracks with `track:`, else the first its
  steps name with `issue=`). When one changes, it sets the plan's priority to the new label's,
  which the audit log keeps, and the feed says so: *Plan 9's priority is now low (was high):
  issue acme/app#21 is labeled P3 now*. Removing a priority label leaves the plan's priority
  as it is. A plan the boss [follows](#a-plan-that-already-works-on-the-issue-3851) as an issue's
  plan keeps its own priority. This needs no setting.
- **The triage's own priorities stand.** A flaky issue's plan stays high, though the boss
  removed its `P0` label.
