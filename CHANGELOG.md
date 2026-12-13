# Changelog

## Unreleased

### Fixed

- A resumed run keeps the merge holds and step holds of the steps it reuses or runs again,
  with the same who, from where and since when (#2454). Before, a hold was lost when a run
  resumed, and the boss could merge a pull request someone had held. This holds for an
  automatic resume, **Resume…** and a lead session's `resume_run`. The audit says each hold
  carried over from plan N's run, and the boss merges only once a person releases it. If a
  hold can't be carried over, the resumed pull request step holds its merge itself and says
  why. A run saved before this change kept no holds with its record: its resume holds the
  merge holds the audit log says it had, but not its step holds, which weren't audited. See
  [holds on a resumed run](docs/troubleshooting.md#holds-on-a-resumed-run).
