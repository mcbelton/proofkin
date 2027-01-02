# Check time and timeouts

Issue [#2004](https://github.com/mcbelton/proofkin/issues/2004). After each model attempt,
the runtime on its member runs the step's checks or [reuses a verified pass on the same
tree](#a-check-the-model-already-ran). On a busy machine that takes a while: `changed` alone
can take 7 minutes, and fmt and clippy 3 more. On 2026-12-10 a review with `timeout=60m` whose model finished its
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
  without the change (not a claims check whose build timed out,
  [below](#the-claims-checks-build-and-tests));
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
each check keeps its own limit on its member (30 minutes a run for a step's checks; the claims
check's build and its tests get 30 minutes each, [below](#the-claims-checks-build-and-tests)),
and a check that runs out of time stops the task without using an attempt. So a step whose model
finishes within its `timeout=` isn't cancelled while its checks run, however long they take.
Like a wait in a queue, a wait for a check slot or for the machine's resources has no limit.
The boss counts them apart too when it estimates how long a step should take, to place it
around a member's [usual absence](usual-absences.md#how-a-steps-expected-length-is-estimated):
its timeout caps only its model's half hour, not its checks' usual time.

## When `changed` would take too long

Issue [#2790](https://github.com/mcbelton/proofkin/issues/2790). A change to core files can
make `changed` select most of the suite, more than its 30 minutes allow, though the folder's
CI runs the whole suite on the pull request. So, where that CI runs the tests:

- **`changed` leaves them to CI** when the tests it would run are estimated at over 10 minutes.
  The estimate is made of how long the selected tests took, not how many they are: a few
  tests that run in real time against a fake GitHub can take longer than most of the suite
  (issue [#4668](https://github.com/mcbelton/proofkin/issues/4668)). It is made of:
  - **The worker's own recorded times**, by test or by test binary (`pull_reviews`, `ui`,
    `workers`…), from its earlier runs of `changed` and `test`. A test with no recorded time
    counts as the median of its binary's.
  - **With no such times**, the time of the worker's last `changed` that ran the same
    binaries.
  - **With neither**, the tests run and their times are recorded. The 30 minute limit of
    `changed` still ends a run that is too long, and the next run of the same selection is
    then left to CI ([more](#how-changed-estimates-its-time)).

  Over 10 minutes, the step passes on fmt and clippy, the check says *left to CI: changed
  selects N of M tests*, why, and which test binary made the selection too long, and the
  step's record lists `changed` as left to the pull request's CI, whose verdict on the merged
  head then decides the step's claims. A review round leaves them to CI too, and says so in its
  report and replies; a CI fix runs them. Where the folder's CI doesn't run tests, `changed`
  runs them as before.
- **The recorded times are kept across restarts** with the worker's check history, bounded in
  size. A test that no longer exists is dropped when its binary next runs all its tests
  ([more](#how-long-each-test-binary-takes)).
- **After a round's first pass, a merge of the base costs little.** Where the pull request's CI
  runs the folder's tests, a `changed` on the same change with only the base merged in runs
  only tests in files that both the change and the merge changed: the change's own selected
  tests there, plus any test the merge itself changed. That CI runs the rest on the merged
  head ([more](#what-changed-runs-after-a-merge)).
- **A `changed` that times out after the model finished is a warning**, not a failure. The
  step ends done with the warning on its card and in the pull request's description, and CI
  decides. A test that fails, or a build error, still fails the check. This includes the
  **first push** (#3833): if `changed` times out checking the merge with the latest base,
  the step opens the pull request. Its card and the description say "`changed` timed out
  on this worker; CI decides." The merged head's CI decides the affected claims. A review
  round does the same (#3365), with the warning in its comment, card and replies. A CI fix's
  `changed` timeout still stops its try. On the first push as in review rounds and CI fixes,
  a timeout that stops checks on a loaded worker waits 10, 30 and 30 minutes without
  spending a try. Further stops count toward the usual three tries
  ([details](pull-request-steps.md#the-first-push-follows-the-rounds-rules)).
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

## How `changed` estimates its time

Issue [#4668](https://github.com/mcbelton/proofkin/issues/4668). The number of tests says
little about their time: 6% of a suite can take 40 minutes, and 40% of it 3. So `changed`
estimates how long its tests take on the clock from the times below:

- **A binary's tests run at the same time**, as many as the machine has processors (or
  `RUST_TEST_THREADS` says), each starting once one before it has finished. The estimate
  follows that, so it is far less than the sum of the tests' times. `cargo test` runs the
  binaries one after another, so their times add up. Each of a package's programs is such a
  binary, and a test name that two of them have runs in both.
- **Each test counts as the median of its last three recorded times**, whichever runner said
  them, and one with none as the median of its binary's tests.
- **A binary with no test times** has no median. The time of the last `changed` that ran the
  same binaries counts then, if it is longer than the other binaries' tests take. A run that
  ended with a failed test doesn't count, as it can have ended early.
- **With neither**, the tests run, however many of the suite's they are, and their times are
  recorded.

When the time limit stopped the last run of exactly the same tests after more than 10 minutes,
they take at least that long, even if those that finished were quick. The next run leaves them
to CI, saying *the time limit stopped their last run on this worker after 30 min*, until each
of them has passed in a later run, in each of a package's programs that has it. A stop after 10
minutes or less doesn't say that they take longer than that, so they run again.

## What `changed` runs after a merge

Issue [#4668](https://github.com/mcbelton/proofkin/issues/4668). A pull request round merges
its base again when the base moved while the round ran. If `changed` had passed in that round
on the pull request's change, only the base was merged in since, and the pull request's CI
runs the folder's tests, it runs again only for what the merge changed:

- **the change's own tests** in files the merge changed too, and
- **tests the merge itself changed** in those same files.

It runs no other test the merge brings: the pull request's CI runs those, and the change's
tests in the files the merge left alone. So a test that breaks only because of merged code in
another file is found by CI, not here. The 10 minute estimate applies to this smaller
selection. The output says *Selected only what the merge of the base changed since* and the
commit the check passed on. The round's report repeats that, and says when `changed` ran no
test on the merge or left its tests to CI.

`changed` selects as on a first pass when:

- the pull request's CI doesn't run the folder's tests, so nothing would run those left out;
- it didn't really pass in this round: it failed, was stopped, was left to CI or had no test to
  run;
- its pass covered only part of the pull request's change: a round's own check selects from
  what the round changed, so it counts only when the pull request had changed no Rust file
  before the round;
- the change differs from the one that passed: the checkout isn't exactly Git's merge of the
  base into it, for example after an edit or a resolved conflict, or it has an untracked file;
- the merge changed how the tests are built, which can break any of them: a `Cargo.toml`,
  `Cargo.lock`, `build.rs`, Cargo's configuration (`.cargo`) or the toolchain file, anywhere in
  the repository;
- Git can't say what the merge changed.

The merge that opens a round, and the one that only updates a pull request's branch, come
before any pass in that round, so they select as on a first pass too.

## How long each test binary takes

Issue [#4668](https://github.com/mcbelton/proofkin/issues/4668). The worker reads how long the
tests took from the output of `changed` and of the check that runs the folder's whole suite
(`cargo test` or `cargo nextest run`, with options only), and keeps it in its Proofkin home, in
`check-slots/test-times/`. For each folder of a repository, whichever worktree it ran in, it
keeps:

- **each test binary's last five runs**: their time on the clock, with the binary's tests in
  parallel, how many tests ran and whether those were all it has. `cargo test` runs the
  binaries one after another, so a run takes the sum of its binaries' times;
- **each test's last three times**, over both runners. `cargo test` doesn't say how long a test
  took, so this is the most it can have taken: from when a thread was free for it, as the tests
  before it finished, to its own finish. `cargo nextest` says each test's own time, but no
  binary's. It names a program, not its file, so the times go to the `path` of the program's
  `[[bin]]` table, or to where Cargo looks for that name; with no such file, none are kept. A
  test that failed or was stopped keeps its earlier times: how soon it failed isn't how long it
  takes;
- **the last 30 runs** of `changed` and of the suite: the time their binaries ran, without the
  build or the wait for a slot, which binaries those were and which took longest, whether a
  test failed, and, for `changed`, a hash of the tests it selected.

A run its time limit stops keeps the times of the tests that passed, and marks the run and
the binary it stopped as taking *at least* as long as they ran. A run that is cancelled, or
whose output can't be read, records no time for what it didn't say, and never fails the check
for it. Runs on the commit a change started from aren't recorded.

When a binary runs all its tests, those it no longer has are dropped; a run of some of them
drops none. `cargo nextest` doesn't name the tests it skips, such as ignored ones, so its run
drops tests only when it skipped none and its output named every test. A run of the whole
suite drops the binaries whose file is gone. `changed` drops none, as the file can be on
another branch. The worker keeps at most 500 binaries and 20,000 tests for a folder, and 50
folders, those that ran last.

## The claims check's build and tests

Issue [#3802](https://github.com/mcbelton/proofkin/issues/3802). The claims check
(`python scripts/evidence.py --no-gates`, or with `--cargo-test`) builds the claims' test
binaries first, as `changed` does: one `cargo test --locked --no-run` in the folder, then
the original command. The build and the tests each get their own limit
(30 minutes for a step's checks), so a slow build no longer uses up the time the tests need.
Before, one limit covered both, and a claims check that ran out of time while building then
ran the same slow build again on the base commit and learned nothing: 60 minutes of a
126-minute review. This applies to the claims check as the runtime and the `run_check` tool
run it, on a folder with a `Cargo.toml`; a command of another kind that an owner calls
`claims` runs as before. Cargo still checks freshness when the original command runs, so the
test runner can use the built binaries.

The result says which part ran out of time, in the card, the run report and the Proof:
*timed out building the tests* or *timed out running the tests*. Its output includes the
two times (`claims build: 412000ms; tests: 38000ms`), which the [tool's report](#what-run_check-reports)
and the run's timings read, and the check's time is their sum.

- **A build that times out doesn't run the base.** Building the starting commit wouldn't
  tell us whether a test failed. Where a step allows timeouts to go to a pull
  request whose CI runs the folder's tests, the check says *the claims' tests didn't build in
  time on this worker; CI decides* (⚠️), the step doesn't fail on it, and its record lists
  `claims` as left to the pull request's CI, with the build attempt kept in its signed
  evidence. The pull request step then signs the merged head's CI, which decides the step's
  claims, as for a [`changed` that times out](#when-changed-would-take-too-long). A review
  round's comment says so too. Without that CI, or in a CI-fix round, the timeout still
  blocks the attempt, with no base run.
- **Tests that time out after a successful build, or that fail, still run the base**, as
  [before](evidence-driven-development.md#checks-that-fail-without-the-change): that shows
  whether the change made a test hang or fail. A build that fails with an error (an exit code)
  is a failure the change may have caused, so it compares with the base too.

A claims check is never [reused](#a-check-the-model-already-ran) from the tool's earlier run:
it runs again after the model, on the final tree.

## CI's strict latency gates

Issue [#4185](https://github.com/mcbelton/proofkin/issues/4185). The `ci` workflow's `latency`
job holds three times to strict limits on every push to `main` and every pull request but those
that [change only skills or the version](troubleshooting.md#how-long-ci-takes), each in a step
of its own:

| Gate | Fails at | Tests |
| --- | --- | --- |
| The chat memory's context build ([#2324](https://github.com/mcbelton/proofkin/issues/2324)) | a p95 of 150 ms or more | one, in `tests/chat_memory_latency.rs` |
| The first view's load budget ([#3182](https://github.com/mcbelton/proofkin/issues/3182)) | more than 1.5 s for its GETs in all, or over its request, byte or Settings limits | two, in `tests/ui.rs` |
| A Tasks progress event's draw ([#3184](https://github.com/mcbelton/proofkin/issues/3184)) | a median above twice the time of the [runner's fixed work](web-ui.md#reading-only-what-is-on-screen) ([#5269](https://github.com/mcbelton/proofkin/issues/5269)), more than one card made or drawn, or over 5,000 elements on the page | one, in `tests/ui.rs` |

**One release build.** Before, the first gate was a unit test and the others integration
tests. Cargo builds the library in one way for its unit tests and in another for the tests
under `tests/`, so the job built it in release twice, one after the other. In the 30 runs of
2026-12-26, those builds took 12.2 to 20.0 and 12.4 to 20.4 minutes, and the job 25.5 to 39.8,
about 32 as a rule. Now all three are integration tests: one step builds both test targets with
one `cargo test --release --no-run`, and the gates run from that build. A gate for which Cargo
compiles anything again fails, so a second build can't come back unnoticed.

**Each gate alone.** The gates measure time, so nothing else runs beside one: not the build,
another gate or the rest of the suite, and a gate's own tests run one at a time. In the `test`
job's run of the suite the same tests hold only to loose ceilings, or measure nothing.

**The times.** The job's summary, on the run's page on GitHub, has a line for the build and for
each gate with how long it took and whether it passed, also when it failed. A gate that fails
fails the job, and those after it still run. A gate names its tests exactly and fails unless
every one of them ran and passed, so a renamed test can't leave a gate that checks nothing.
`scripts/ci_timed.py` does this; what a gate measured is in its step's log.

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

## Quick checks

Issue [#3797](https://github.com/mcbelton/proofkin/issues/3797). A check that is light skips
the machine's queue for check slots and starts at once. Before, fmt, which needs about 14 s of
CPU and 0.5 GB, waited 12.7 and 20.7 minutes in two steps behind builds that held every slot,
because one run of 31 s on a loaded machine ended its quick lane for its next five runs. The
rule measured how busy the machine was, not how heavy the check is. Now a check counts as
quick by its own typical cost.

The workers and the `run_check` tool keep, for each check name and command, the last five runs
on the machine (`check-slots/durations.json`). A check is quick when it has five runs, all
finished and none an overrun, and **either**:

- **the median of the five runs' times is under `quick_secs`** (30 seconds; that is, at least
  three of the five), or
- **its CPU time (`cpu_millis` in the cost the check records) is under `quick_secs` and its
  peak memory is under 1 GiB**, in the same way, for at least three of the five.

So one slow run on a busy machine no longer takes a light check out of the quick lane: fmt
runs of 14, 23, 18, 25 and 45 s stay quick. A check whose median is over 30 s, and whose cost
isn't light, still waits for a slot. A run with no measurement of its CPU or memory never
counts as light by cost. Runs that took a slot count too, so a check can qualify by cost
even if it has always waited behind builds.

A check that runs `e2e-changed.mjs` ([#5195](https://github.com/mcbelton/proofkin/issues/5195))
is never quick: it passes at once for a change without browser tests, and the next change can
need a build and browsers.

An overrun still counts: a quick check still running after 60 seconds is recorded as slow
right away, so its next run takes a slot, and the check stays out of the quick lane until five
later runs have pushed that one out of its history. Set `PROOFKIN_CHECK_SLOTS_QUICK_SECS` in a
worker's environment to change the 30-second cutoff, for both rules; `0` makes every check
take a slot ([check slots](accounts-and-profiles.md)).

A check that waits for a slot says how long it waited, as before: the card says *waiting for
a check slot on this machine (3 checks running)* while it waits, and a `run_check` result says
how long the wait was, apart from the time the command ran. A quick check shows no wait.

## What `run_check` reports

Issue [#3800](https://github.com/mcbelton/proofkin/issues/3800). In 23 sessions of the office
workers, a model's turns took 15% of the time and its `run_check` calls 80%: a call that named
a few tests took 10 to 30 minutes, nearly all of it building, and a review that checked one
call at a time waited for each build in turn. The tool now shows where the time goes and
builds once.

- **Build and run time, apart.** Each result says *built in 16 min; ran in 21 s*, with the
  number of runs (*tests passed (2 runs, ...)*). The build is the time of the test binaries'
  build (`cargo test --no-run`) or of a build-only check such as clippy; the run is the time
  of the tests. The time a call waited for a check slot (*waited 4.2 s for a check slot on
  this machine*) or for another call's build is shown apart, and in neither time. A check
  whose output doesn't say how long its build took shows its whole time as the run.
- **One build for the tests a call names.** A call that names Rust tests from several targets
  builds all those targets in one `cargo test --no-run`, so Cargo builds them in parallel,
  then lists and runs each target's tests. Its tool description tells the model to name every
  test in one call, after its last edit, rather than one call per target.
- **Overlapping calls share a successful test build.** The tool handles calls in order.
  When it reads another request during a build in the same workspace, it reports the wait:
  *waited 38.2 s for this task's build and reused its result*. With the same Cargo command,
  it prebuilds only missing targets. It still lists and runs the requested tests, and Cargo
  checks freshness. A failed build isn't reused.
- **Review steps check once.** This repository's plan conventions
  (`.proofkin/plan-conventions.md`, see [plan conventions](plan-conventions.md)) tell the
  drafter to put this in every review
  step's prompt: make all edits first, then check once, with one `run_check` call naming the
  claims' tests and the tests of the files the review changed, across all targets. A review
  doesn't run again the tests that earlier steps' checks passed on files it didn't change:
  the runtime checks the final tree after it, and the pull request's CI runs the whole suite.
- **Documentation only since a pass.** The worker's prompts and the tool tell the model in
  both plan steps and pull request rounds not to run tests or claims again if it has edited
  only `docs/**` or `*.md` since the last passing check. This changes what the model asks
  for, not which checks the runtime or CI requires.

The runtime records separate times when Cargo reports the split or the
[claims runner](#the-claims-checks-build-and-tests) measures it.

## A check the model already ran

Issue [#3798](https://github.com/mcbelton/proofkin/issues/3798). A model runs its checks with
`run_check` on purpose, to fix a failure in the same session. The runtime then ran the same
checks on the same tree again: a review's last edit at minute 6, clippy (742.7 s) and fmt by
the tool on that tree, then fmt, clippy and `changed` again by the runtime. Reviews spent a
median of 7.5 minutes (p90 22.5) in the runtime's checks over 10 days. The tool is Proofkin's
own process, which the worker starts outside the model's sandbox and which runs the check
commands as the runtime does, so its passing result on a tree is as good as the runtime's on
that tree, as long as the tree is the same and didn't change while the check ran.

For a model step's checks (`verify=`) after its model, the runtime reuses a passing result of
the task's own tool when **all** of these hold:

- The tool kept a record of the run in a file in Proofkin's home, which the model's sandbox
  can't write, for the task: the model's own report is never evidence.
- The run passed (exit code 0), finished, wasn't left to CI and didn't fail without the
  change.
- The tool fingerprinted the workspace before the check started and again when it ended, and
  the two match. The fingerprint covers the checkout's commit and index entries and the
  contents of tracked and non-ignored untracked files, including sibling packages. It reads
  the files themselves, not cached contents or file dates. A link, a submodule, a special
  file or an unreadable input means the check runs again.
- Right before the runtime would run the check, it fingerprints the workspace again, and it
  is the same. It also has to be the same check command, the same environment the check
  inherits (including `PATH`, flags and overrides, so a toolchain another `rustup` proxy
  selects counts), the same `cargo-nextest` version for a check that runs it, the same
  Proofkin version and the same folder. A check that ran before can change the tree, such as
  `deps` updating `Cargo.lock`, so the runtime looks again before each check.

Anything else runs as before: a failed run, a different tree, a check the tool didn't run.
Not reused, ever:

- tests the model named, the claims check, the claims gate and `perf`;
- a built-in check other than `changed`. `changed` is reused only when the tool ran `changed`
  itself from the same starting commit with the same CI policy and all its selected tests
  passed. An empty selection, a subset or tests left to CI don't qualify.

The record and the card say so, with the time of the tool's run: *clippy: passed (reused the
checks tool's run at 14:02:11 UTC on this tree)*, in the run report, the step's result and the
Proof. The note is the first line of the check's signed output, so the signed evidence says it
too; the check keeps its command, exit code, time and output from the tool's run. The time it
took is already in the model's session, so the step's timings don't count it again as a check
after the model. A pull request's own rounds, which have no tool record, run their checks as
before.

Set `PROOFKIN_REUSE_TOOL_CHECKS=0` in the worker's environment to turn this off: every check
runs again after the model.

The evidence is as strong, because a reused result still counts only for the identical tree:
hashed before and after its run, and again after the model; the same command and environment;
run by Proofkin's worker outside the sandbox, not reported by the model. A tree that changed
after the tool's run, or during it, makes the runtime run the check again.
