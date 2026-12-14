# Changelog

## Unreleased

### Where a run's models spent their time (#2470)

The run ledger now keeps, for each model attempt, where its time went, as the member that ran
it measured it:

- tool calls by kind (shell, reads, edits, MCP and other) and the shell's by class (build,
  test, git and other);
- the provider's time for each model turn, with its time to the first token, retries and
  waits on rate limits, where the provider reports them;
- the member's load while the model ran: processor (average, peak, and how often it was at or
  above 90%), available memory and its other tasks;
- each check's build time apart from its run time.

`proofkin runs stats` and the web UI's **Performance** view show these per run, for example
"shell 41 min (test 28, build 11), edits 2 min, reads 3 min, model turns 14 min", and
`GET /api/runs/stats` answers them in each run's `timing` (`null` for a run whose members
didn't time its attempts, such as one from an older worker).

The ledger keeps only totals: never a command or its arguments, a command's output, or a
file's contents.

Three new bottleneck flags read them, each with the fix it suggests:

- `shell_tests`: a step's models spent at least 25% of their model time, and at least
  5 minutes, running tests in their shell. Tell the model to run only the tests it adds or
  changes, by name, and leave the suite to the pull request's CI (`checks: ci`).
- `loaded_machine`: a member's processor was at or above 90% in at least 25% of the samples
  (one every 30 seconds, at least 4) taken while the run's models ran there. Lower that
  machine's task budget (`proofkin agent limits --machine-tasks`), or run the steps on a less
  loaded member of their squad.
- `rate_limits`: the run's model turns waited 5 minutes or more in all on their providers'
  rate limits. Run the steps that waited one after another, or on members signed in with other
  accounts.

See [the run ledger](docs/run-ledger.md#time-inside-a-model-attempt) and
[what each flag suggests](docs/plan-conventions.md#what-a-runs-bottleneck-flags-suggest).

### A locked build cache no longer fails a task (#2469)

When a task starts in a worktree, Proofkin moves the build cache saved by the last task back
into it. If that move fails, for example because a file is still open on Windows, Proofkin now
retries it three times, 500 ms apart, and stops as soon as it works.

If the cache stays locked, the task still runs, with a full build instead of the cache. Its
progress and its result say why:

    couldn't restore the build cache <name> (<error>): building from scratch

The old cache is left as it was, and housekeeping cleans it up later. A build check that
really fails still fails the task. See [Housekeeping](docs/housekeeping.md).

### Steps get an issue's text and the comments people wrote on it (#2460)

A step with `issue=#N` now gets the issue's title and body and the comments people wrote on it
by the time the run starts or resumes (newest first, secrets redacted, 10,000 characters in
all, with a note of how many older ones were left out). A step whose own text names another issue of the plan (`#N`, `owner/repo#N` or
the issue's address) gets that issue's text too. Each issue is given once, and issues the plan
doesn't name aren't given.

Comments from the run's own tracking and from apps are left out. Comments a person wrote from
the same account are kept.

A task's sandbox has no network, so telling a step to run `gh issue view` can't work. The plan
check now warns about a step that tells its task to run `gh` or another command that needs the
network, and the plan still runs:

    it tells its task to run `gh issue view`, which needs the network: a task's sandbox can't
    run it. Say in the step what it needs instead; its task gets the text and comments of the
    plan's issues it works on (issue=#N) or names (#N)

Mentioning such a command only to say not to run it is fine. The plan drafter is told not to
write such steps. See [Plan conventions](docs/plan-conventions.md).

### A resumed run still links the original pull request (#2468)

A pull request step that ends with its pull request now keeps the pull request's number, link
and how it ended (merged or closed) in its saved run record and report. When you resume the
run, the step is reused as it ended: Proofkin opens and follows no pull request for it, and
both the step's card and its part's header link to the original one, for example
`Pull request #2401 · merged`. They no longer say "Pull request not open yet".

A run saved before this change has no pull request number. Its reused step links nothing and
says how the pull request ended, for example `Pull request merged, its number not kept`.
