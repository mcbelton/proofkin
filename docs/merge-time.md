# Merge time and timeouts

Issue [#1943](https://github.com/mcbelton/proofkin/issues/1943). On a busy night of merges, a
step can spend most of its `timeout=` bringing main in and resolving the conflicts that
brings, through no fault of its own. On 2026-12-10 a review used its 2 h `timeout=` that
way: its plan failed, and a plan waiting for it waited for a person. So the time a step
merges counts apart from its timeout, as the time it waits in a queue does
([#1629](../README.md#squads-and-plans)).

## What counts apart

A step's `timeout=` leaves out the time its member says the step merges its base branch in
or resolves the conflicts that brings:

- a step's work brought up to date with the repository's newer commits, from the moment the
  update leaves conflicts to the end of its model's run resolving them (*the model is
  resolving conflicts from the repository update*);
- a pull request step's round that merges its base branch into its branch, whether GitHub
  reports a conflict or the boss's merge queue asks for the update: the merge, its model
  resolving conflicts, the checks the merge runs, a fix commit for what the merge broke, and
  the push.

Its member says so with each progress it reports then (`merging` in the step's progress).
The clock stops, as it does while the step waits in a queue, and starts again once its member
reports anything else that counts, such as its model working again; its checks after the
model count apart too ([check time and timeouts](check-time.md)). That time is neither time
it ran nor time it waited: the card says it apart, *Timeout: ran 16 min of its 1 h, not
counting 25 min merging its base branch*. While its member merges, the card's Timeout line
adds *merging its base branch now, which doesn't count*.

## Up to as long as its timeout

The time a step merges counts apart only up to as long as its `timeout=`. Its member's
conflict loop uses up no attempts, and a Claude or Codex run has no limit of its own, so a
merge that doesn't end (resolving conflicts, then bringing main in and resolving again for as
long as main moves, or a run that hangs) would otherwise hold its slot with nothing to stop
it. Once a step has merged as long as its timeout, the time it merges counts toward its
timeout, as the time it runs does: a step runs at most twice its timeout in all, not counting
the time it waits, is paused or runs its checks. While it merges then, the card's Timeout
line says *merging its base branch now, which counts: it has merged as long as its timeout*.
A step with `timeout=1h` whose model works 40 minutes, then whose member stays merging, is
cancelled two hours after it started (*ran 1 h of its 1 h, not counting 1 h merging its base
branch*), and runs again as below.

## A timeout while it merges

A member of an older release doesn't say when a step merges, so its timeout still counts that
time, and a step that has merged as long as its timeout counts the time it merges from then
on (above). If the step's timeout cancels it while what its member said last shows it merges
(it says so, or its words do: *the model is resolving conflicts from the repository update*,
*resolving pull request conflicts*, *fixing what the merge broke*, or *update: merging main
...*), the boss runs it again by itself, once, with **twice the timeout it ran with**, at most
7 days, the longest a `timeout=` may be: a step with `timeout=2h` runs again with
`timeout=4h`. A pull request step goes on with the pull request it followed. Its card and
result say so: *run again with timeout=4h: its timeout=2h cancelled it while it merged its
base branch*.

Its timeout cancelling it a second time fails it, as any timeout does; [Resume…](../README.md#run-resume)
can then give it a new timeout. A step its timeout cancels while it runs its checks runs
again the same way ([check time and timeouts](check-time.md)), once in all; while it does
anything else, it fails as before.

A restart of the boss while the step runs again starts its clock over, as for any step, with
the timeout the plan gives it.
