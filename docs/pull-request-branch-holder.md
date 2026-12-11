# When the member holding a pull request's branch is away

A pull request step opens its pull request from the branch the work before it committed, on
the member that made it. Only that member can open it: no other member of the squad has that
branch. Until #2111, a pull request step whose member wasn't connected when its turn came
failed at once, and a plan of a squad wasn't resumed on its own. That happened most when the
boss had asked its members to upgrade when idle: the member that just finished the review
restarted onto the upgrade in the same second, and the pull request step after it failed.

## The step waits for the member

A pull request step whose branch's member isn't connected waits for it, as a running step
waits for its peer to reconnect: up to 15 minutes (900 s) of the boss's awake time. This holds
for a step on a squad whose member made the branch, and for a step pinned to the member that
made it. Its card says what it waits for:

> waiting for belton-devbox-ai2, which has the branch from step review, to come back

Once the member is back, the step opens its pull request from it, as it would have. If the
member isn't back in time, the step fails with what it failed with at once before:

- on a squad: **no online member of squad #devboxes can run it: belton-devbox has no
  committed branch from step review; …**, with why each connected member can't run it. The
  boss doesn't resume this by itself: [resume the run](troubleshooting.md#resuming-by-hand)
  once the member is back, and its pull request step opens the pull request there;
- pinned to the member: **belton-devbox-ai2 is not connected**, a machine stop that the boss
  [resumes by itself](../README.md#what-the-boss-does-by-itself).

A member that comes back ends the wait; if it goes away again, the step gets 15 minutes
anew. A member removed from the allowlist doesn't come back: the step fails at once, as
before, even if it was already waiting for it. A step that follows an open pull request again
isn't one of these: another member can take its pull request over.

## Restarting for an upgrade

While the member installs an upgrade this boss asked it for, stops its tasks to install one
now, or says it restarts onto one, the step isn't sent to it: it would be refused, or cut
short by the restart. It waits for the upgrade to end, within the same 15 minutes, as the
member goes away to restart and comes back on the new release. Its card says so:

> waiting for belton-devbox-ai2, which has the branch from step review, to finish its upgrade
> and come back

The step may be sent to the member in the moment it begins to install, before the boss hears
so, as when it restarts in the same second the work before the step ends. The member refuses
it, and the step waits for it to come back as a step refused that way does (its card says
**waiting for belton-devbox-ai2 to finish installing a Proofkin upgrade; waiting up to 900 s
for it to come back**), then as above once the member has gone to restart. If the member
isn't back within 15 minutes of the refusal, the step fails as a machine stop
(**belton-devbox-ai2 was installing a Proofkin upgrade and didn't come back within 900 s**),
which the boss [resumes by itself](../README.md#what-the-boss-does-by-itself).

The peer's `upgrade_status` in `GET /api/state` is `restarting` from the moment it says it
restarts until its connection ends. Once it connects again, its restart is over: if it goes
away later, a step waits for it to come back, not for an upgrade. An upgrade another boss
asked for, or one its owner started on its machine, the boss doesn't hear of: the step waits
for the member to come back all the same.

## The boss holds back the upgrade

The boss doesn't ask a member to upgrade when idle while a pull request step of one of its
running plans is about to take the branch that member holds: the steps before it are done,
it hasn't started, and it isn't paused or following an open pull request. Idle, the member
would restart at once, before the step took the branch. This holds for every request to
upgrade when idle: **Upgrade to vVERSION**, `proofkin peers upgrade <name>`, a lead's
`upgrade_peers` and automatic peer upgrades. The request waits at the boss, and its feed says
for what:

> Will ask belton-devbox-ai2 to upgrade to v0.56.12 once step ship of plan 1510 has taken the
> branch it holds from step review

The member's card says **Upgrading when idle** meanwhile (its `upgrade_status` is
`waiting`), and asking again answers that it already has a request. Once the step has taken
the branch, the boss asks the member: the step's task is with it first, so it upgrades once
that is done. It asks it too once the step is no longer about to take it (it was paused, say,
or its run ended). **Upgrade now** isn't held back: the member stops its tasks and restarts
at once, and the step waits for it as above.

Only a request asked while the step is about to take the branch waits. A request the member
already has, such as one asked while the work before the step still ran, isn't taken back:
the member upgrades once it is idle, which may be as soon as that work ends, and the step
waits for it as above.

## Tests

- `upgrade::a_pull_request_step_waits_for_the_member_holding_its_branch_and_opens_it_there_once_back`
- `upgrade::a_pull_request_step_whose_branchs_member_stays_away_fails_as_before`
- `upgrade::a_pull_request_step_waits_for_the_member_holding_its_branch_to_restart_onto_its_upgrade`
- `upgrade::a_pull_request_step_waits_for_the_member_that_restarts_onto_its_upgrade_as_its_review_ends`
- `upgrade::the_boss_asks_the_member_holding_a_branch_to_upgrade_once_its_step_has_taken_it`
- `lib::plan::holder_waits` and `lib::agent::upgrade_holds` unit tests (claims in
  `evidence/claims/2111-pull-request-branch-holder.json`).
