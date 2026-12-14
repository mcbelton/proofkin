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
