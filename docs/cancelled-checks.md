# Cancelled checks

A check run on a pull request's head can be cancelled: a person cancels a run, or a
concurrency group cancels a run that another run supersedes. On #1715, `ci`'s call of
windows.yml (`windows / test-windows`) was cancelled while windows.yml's own run for the
`windows` label ran its `test-windows` (issue #1717). GitHub counts a cancelled check run as
failed: it calls the pull request `UNSTABLE`, or `BLOCKED` for a required check. But a
cancelled run isn't a failure to fix: it never gets a CI-fix round. A pull request step and the
boss read it by its job instead:

- **It counts for nothing once another run of its job replaced it**: a run of the same job on
  the head, run directly or through a calling workflow, that passed, failed or still runs
  ([more](#a-cancelled-run-that-another-run-replaced)).
- **Until one does, it holds the merge, and the step re-runs its job once**, saying so on its
  card ([more](#the-step-re-runs-its-job-once)). A head whose only run of a required check, or
  of a check a label starts, was cancelled is never merged
  ([more](#a-cancelled-run-that-no-other-run-replaced)).
- **If the re-run is cancelled too, or GitHub refuses it, the card says a person is needed**,
  and Retry re-runs the job ([more](#when-a-person-is-needed)). A cancelled check that isn't a
  GitHub Actions job needs a person at once, without Retry.

## One job, more than one run

A GitHub Actions check run runs one job of one workflow file: a job of its own workflow run's
file, or, through a job of that workflow that calls another
(`uses: ./.github/workflows/windows.yml`), the job of the called workflow that its name gives
after the calling job's, as GitHub names it `<calling job> / <its job>`. So `ci`'s
`windows / test-windows` and windows.yml's own `test-windows` are two runs of one job. A
`test-windows` job of another workflow is another job, though it has the same name. A check
run of another app than GitHub Actions, or of a workflow run GitHub doesn't list on the head,
can't be told apart by its job: no other run replaces it, and it replaces none.

windows.yml runs the Windows tests in five parts at once, `test-windows (part 1)` to
`test-windows (part 5)`, once `test-windows-build` built them, with fmt and clippy in
`fmt-clippy`, and then its `test-windows` job
checks the claims on every part's results (#2059, #2883, #4567). Each part is a job of its own: `ci`'s
`windows / test-windows (part 1)` and windows.yml's own `test-windows (part 1)` are two runs
of one job, and parts 2 to 5 are others. `test-windows` runs whatever the parts ended with
and fails unless every part passed, and the UX check's `ux` aggregate does the same for its
shards (`ux-shard`): a cancelled or skipped part or shard fails its aggregate rather than
leave it skipped, which branch protection and a merge queue would take as passed (#2883). The
boss reads that aggregate's failure as a failed check, which comes before a cancelled one, so
the step gets a CI-fix round rather than re-run the cancelled part. Re-run the cancelled part's
or shard's job on GitHub instead: GitHub re-runs its aggregate with it, as a job that needs it.

Only once a GitHub Actions check run on the head was cancelled, Proofkin reads which workflow
each run on the head is of, from GitHub Actions' list of the head's workflow runs, and, when a
check run's name says it ran through a calling job, which jobs call another workflow, from the
workflows on the repository's default branch. A pull request step reads the calling jobs once
per head.

## A cancelled run that another run replaced

When another run of the same job on the same head passed, failed or still runs, the cancelled
run counts for nothing: that run counts for the job.

- While it runs, the step waits for it: *waiting for GitHub checks to pass on `d38eed2`*.
- Once it passed, the step calls the pull request ready and the boss merges it, though GitHub
  still calls it `UNSTABLE` for the cancelled run.
- If it failed, it is a failed check, which a CI-fix round fixes as any other
  ([CI fixes](ci-fix-logs.md)).

A skipped run, as of a workflow whose jobs run for another label, replaces nothing, and
neither does another cancelled one.

## A cancelled run that no other run replaced

It neither passed nor failed. It gets no CI-fix round, and it holds the merge as a failed
check does, whether the check is required, is one of
[the checks a label starts](pull-request-steps.md#labeled-checks), or neither:

- The step doesn't call the head ready, whether GitHub calls it `CLEAN`, `UNSTABLE` or
  `BLOCKED`, and re-runs the check's job (below). The plan view shows the head's CI as
  pending, not failing ([plan view data](plan-view-data.md)).
- The boss never merges a head whose only run of a required check, or of a check a label
  starts, was cancelled. A cancelled run of a check a label starts did appear, so the boss
  doesn't go on without it after the 5 minutes it waits for one. If the boss finds such a run
  when it checks a ready head, as when a run was cancelled after the step called the head
  ready, it leaves the merge to you and says which: *the boss left the merge to you:
  `windows / test-windows` was cancelled on `d38eed2` and no other run replaced it*. Once a
  run of the job passed, **Try the merge again** on the step's card has the boss check the
  head again and merge it.
- A failed check comes first: while one failed, the step waits for its CI-fix round.

The boss watching a pull request without its peer reads a cancelled check run as GitHub counts
it, as failed, whether or not another run replaced it: it re-runs nothing, doesn't merge the
head, and waits for a peer or a person, as for a failed check.

### The step re-runs its job once

The step re-runs the cancelled job, with the jobs that need it, through GitHub Actions'
"re-run a job" API (`POST /repos/{owner}/{repo}/actions/jobs/{job_id}/rerun`; a GitHub
Actions check run's ID is its job's), with the GitHub account of the folder's agent. It isn't
a CI-fix round, and spends none of the pull request's rounds. Its card names the check and the
head at each stage:

- Before it re-runs anything, the step must know which job the run is, from GitHub Actions'
  list of the head's workflow runs, and whether it re-ran it before, from its earlier comments
  on the pull request. While it can't read them, it waits: *waiting for
  `windows / test-windows` to run again: it was cancelled on `d38eed2` and no other run
  replaced it*.
- GitHub re-runs no job of a workflow run that hasn't finished, as while ci.yml's other jobs
  still run. When it refuses while the run hasn't finished, the step reads the run at each
  look, and re-runs the job once the run has finished: *`windows / test-windows` was cancelled
  on `d38eed2` and no other run replaced it: re-running it once its workflow run finishes*.
- Once GitHub took the re-run: *re-ran `windows / test-windows`, cancelled on `d38eed2`:
  waiting for it*. While the re-run runs, the step waits for it as for any check: *waiting for
  GitHub checks to pass on `d38eed2` (re-ran `windows / test-windows`)*. Once it passed, the
  step calls the head ready and the boss merges it; if it failed, it gets a CI-fix round.
- If a call to GitHub fails, the card says so, and the step asks again at its next look:
  *`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it: couldn't
  re-run it, trying again: …*.

The step re-runs each job once per head on its own, whichever of its check runs was cancelled,
and once more for each Retry. Once it re-ran `ci`'s `windows / test-windows`, a cancelled run
of windows.yml's own `test-windows`, the same job, waits for a person, while a `test-windows`
job of another workflow gets a re-run of its own. Each re-run it says in a comment on the pull
request (*Re-ran `windows / test-windows`: it was cancelled on `d38eed2` and no other run
replaced it.*), which saves it with its job: neither a later poll nor a restart of the folder's
agent re-runs it again. It reads back only the comments of its own GitHub account. If GitHub
doesn't take the comment, the step's progress says so: *re-ran `windows / test-windows`, but
couldn't say so on the pull request, so after a restart it may re-run it again: …*. Only a
re-run GitHub confirmed counts: if its answer was lost, a later cancelled run of the job may be
re-run once more.

With more than one check run cancelled that no other run replaced, the card names one at a
time, one whose job the step can re-run first, and goes on to the next once GitHub reports
the first one's re-run.

### When a person is needed

The step waits for a person when a run of the job was cancelled again after it re-ran it (its
re-run, or another):

*`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it: re-run it,
or press Try another round*

It waits for a person too when GitHub refused to re-run the job though its workflow run
finished. The card says what GitHub said, once and on one line:

*`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it: GitHub
refused to re-run it (Resource not accessible by integration (HTTP 403)); re-run it, or press
Try another round*

The step then asks GitHub no more on its own, doesn't call the head ready, and the boss doesn't
merge it. **Try another round** on its card (Retry: `POST /api/pr/retry`, or
`proofkin pr retry <PR> --profile <boss>`) re-runs the cancelled job through the same API,
once each time you ask, and the card goes on as above. Or re-run the job on GitHub, or start
another run of its workflow on the head: once a run of the job passed, the merge goes ahead,
and if it failed, it gets a CI-fix round.

The step re-runs only GitHub Actions jobs. A cancelled check run of another app waits for a
person at once, without Retry: *`build` was cancelled on `d38eed2` and no other run replaced
it: re-run it; the step re-runs only GitHub Actions jobs*. So does a check run of GitHub
Actions that isn't a job of the repository's workflows, as one an action made, once the step
has read the head's workflow runs.
