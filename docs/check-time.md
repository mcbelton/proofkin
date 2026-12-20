# Check time and timeouts

Issue [#2004](https://github.com/mcbelton/proofkin/issues/2004). After a step's model
finishes, the runtime on its member runs the step's checks, and it runs them again after each
later attempt. On a busy machine that takes a while: `changed` alone can take 7 minutes, and
fmt and clippy 3 more. On 2026-12-10 a review with `timeout=60m` whose model finished its
first attempt in about 45 minutes was cancelled at the hour while the runtime ran its checks:
its finished work was thrown away, its plan failed, and a plan waiting for it waited for a
person. So the time the runtime's checks take counts apart from a step's `timeout=`, as the
time it waits in a queue does ([#1629](plans.md#squads-and-plans)) and the time it merges
its base branch in does ([merge time and timeouts](merge-time.md)).

## What counts apart

A step's `timeout=` leaves out the time its member says it runs the step's checks after its
model:

- the checks the step was given (`verify=`, with those its folder's
  [plan conventions](plan-conventions.md) add), such as fmt, clippy and changed, after each
  attempt's model;
- a failed check run again on the commit the step started from, to see whether it fails
  without the change;
- the wait for a check slot on the member's machine, or for its memory, disk space or
  processors, before a check starts;
- a pull request step's round: its checks after its model. In a round that merges its base
  branch in, they are [merge time](merge-time.md), as before.

Its member says so with each progress it reports then: its phase is *checking*, as in
*attempt 1 of 2: running check clippy (2 of 3); fmt passed*. The clock stops, as it does
while the step waits in a queue, and starts again once its member reports anything else,
such as its next attempt's model working or the work being committed. That time is neither
time it ran nor time it waited: the card says it apart, *Timeout: ran 52 min of its 1 h;
checks 14 min, counted apart* (with merge time too: *ran 52 min of its 1 h, not counting
25 min merging its base branch; checks 14 min, counted apart*). A cancellation still says
only how long the step ran and had waited.

Everything else its task does still counts: its model working on each attempt, the checks its
model runs itself while it works (`run_check`), bringing its work up to date with the
repository (resolving the conflicts that leaves is [merge time](merge-time.md)), and
committing it. A model that itself runs past `timeout=` is cancelled as before, whichever
attempt it is on: a step with `timeout=1h` whose model works 30 minutes, whose checks then
run 20 and fail, and whose next attempt's model works 40 more, is cancelled once its models
have worked an hour, 80 minutes after it started.

## Their own limits

The time the checks take counts apart with no limit of the timeout's, unlike merge time:
each check keeps its own limit on its member (30 minutes a run for a step's checks), and a
check that runs out of time stops the task without using an attempt. So a step whose model
finishes within its `timeout=` isn't cancelled while its checks run, however long they take.
Like a wait in a queue, a wait for a check slot or for the machine's resources has no limit.
The boss counts them apart too when it estimates how long a step should take, to place it
around a member's [usual absence](usual-absences.md#how-a-steps-expected-length-is-estimated):
its timeout caps only its model's half hour, not its checks' usual time.

## When `changed` would take too long

Issue [#2790](https://github.com/mcbelton/proofkin/issues/2790). A change to core files can
make `changed` select most of the suite, more than its 30 minutes allow, though the folder's
CI runs the whole suite on the pull request. So, where that CI runs the tests:

- **`changed` leaves them to CI** when the tests it would run are estimated at over 10 minutes
  (the worker's recorded time for the folder's whole suite, its `test` check, scaled by the
  share of the suite's tests selected), or, with no recorded time, when they are more than a
  third of the suite. The step passes on fmt and clippy, the check says *left to CI: changed
  selects N of M tests*, and the step's record lists `changed` as left to the pull request's
  CI, whose verdict on the merged head then decides the step's claims. Where the folder's CI
  doesn't run tests, `changed` runs them as before.
- **A `changed` that times out after the model finished is a warning**, not a failure. The
  step ends done with the warning on its card and in the pull request's description, and CI
  decides. A test that fails, or a build error, still fails the check. A pull request's
  review round does the same (#3365): it pushes its work, and its comment, card and replies
  say "`changed` timed out on this worker; CI decides." A CI fix's `changed` that times out
  still stops its try
  ([details](pull-request-steps.md#a-review-round-whose-changed-timed-out)). On a loaded
  worker, a review round's or CI fix's check that times out waits for the machine without
  spending a try ([more](pull-request-steps.md)).
- **Its tests get their own time** (issue
  [#3365](https://github.com/mcbelton/proofkin/issues/3365)): building the test binaries
  doesn't count against them ([more](#the-tests-own-time)).
- **The checks tool selects the same tests** as the runtime's `changed` and names any test it
  skipped, saying it ran a subset, so the model isn't told a run passed that the runtime's
  won't.

## The tests' own time

Issue [#3365](https://github.com/mcbelton/proofkin/issues/3365). `changed` first builds the
test binaries (`cargo test --no-run`), then runs the tests. Its tests get their own 30
minutes, which start after the binaries are built, so a slow build, such as on a machine that
is loaded, no longer takes time from the tests: before, one deadline covered both, and the
tests got only what the build left of it (776 seconds on a loaded Dev Box). Each build has a
30-minute limit of its own, so one that hangs still stops. A timeout says which part ran out
of time: *timed out after 1800s building the tests* or *timed out after 776s running the
tests*. Either is a `changed` timeout, left to the pull request's CI as above; a build error
still fails the check.

## A timeout while its checks run

A member that doesn't say it runs a step's checks, only its words show it (*running check
...*, *checking whether ... fails without the change* or *waiting for a check slot*), has
that time counted, so its step's timeout may still cancel it while its checks run. Then the
boss runs it again by itself, once, with **twice the timeout it ran with**, at most 7 days,
as it does for a timeout while it merges: a step with `timeout=1h` runs again with
`timeout=2h`. Its card and result say so: *run again with timeout=2h: its timeout=1h
cancelled it while it ran its checks*.

A step runs again so once in all, whether its timeout cancelled it while it merged or while
it ran its checks. Its timeout cancelling it a second time fails it, as any timeout does;
[Resume…](plans.md#run-resume) can then give it a new timeout. A step its timeout cancels
while its model works fails as before.

A restart of the boss while the step runs again starts its clock over, as for any step, with
the timeout the plan gives it.
