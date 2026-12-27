# When the member holding a pull request's branch is away

A pull request step opens its pull request from the branch the work before it committed, on
the member that made it. That member holds the branch: it did the step whose branch has all
of the pull request's work (step review in the examples below) and committed it there. Only
that member can open the pull request: no other member of the squad has that branch. Until
#2111, a pull request step whose member wasn't connected when its turn came failed at once,
and a plan of a squad wasn't resumed on its own. That happened most when the boss had asked
its members to upgrade when idle: the member that just finished the review restarted onto the
upgrade in the same second, and the pull request step after it failed. Until #2176, a step on
a squad whose member stayed away could open its pull request only once that member was back.

## The step waits for the member

A pull request step whose branch's member isn't connected waits for it, as a running step
waits for its peer to reconnect: up to 15 minutes (900 s) of the boss's awake time, whether
the member restarted, lost its connection or was taken offline by its owner. This holds for a
step on a squad whose member made the branch, and for a step pinned to the member that made
it. Its card says what it waits for:

> waiting for belton-devbox-ai2 to reconnect: it holds the branch from step review

While the member is offline, the card also says what you can do meanwhile:

> belton-devbox-ai2 is offline: it holds this step's branch; start its machine, or Resume later

Once the member is back, the step opens its pull request from it, as it would have. In a run
the boss resumed by itself, the step [waits longer](#how-long-an-automatic-resume-waits). In
any other, if the member isn't back in time, the step fails:

- on a squad, saying how to ship it without that member: **belton-devbox-ai2 holds the branch
  from step review and is offline: resume with `ship: again` to ship it from the kept work on
  another member**. The boss doesn't resume this by itself: resume the run as it says, and the
  step [ships from the kept work](#shipping-from-the-kept-work) on another member. If no other
  online member can make that branch, it says so instead (**…, and no other online member can
  make that branch: resume once belton-devbox-ai2 is back**), as a resume would
  [wait for that member again](#a-resume-waits-for-the-only-member-that-can-ship-it);
- pinned to the member: **belton-devbox-ai2 is not connected**, a machine stop that the boss
  [resumes by itself](plans.md#what-the-boss-does-by-itself). Resumed, it waits for that
  member again: only a step on a squad ships from the kept work.

A member that comes back ends the wait; if it goes away again before it has the step, the
step gets 15 minutes anew. Once the member has the step, the step waits for it as any step a
member runs does: up to 15 minutes in all over its later drops, whole again once it stays back
that long, a clock of its own ([more](internet-p2p.md#plan-step-reconnect)). A step that follows
an open pull request again isn't one of these: another member can take its pull request over.

A member removed from the allowlist doesn't come back, so the step doesn't wait for it: it
fails at once, even if it was already waiting for it. On a squad, it says so:
**belton-devbox-ai2 holds the branch from step review and is no longer on the allowlist:
resume with `ship: again` to ship it from the kept work on another member**. Pinned to the
member, it fails at once as before.

## A resume waits for the only member that can ship it

Until #4013, a run whose pull request step is on a squad wasn't resumed, by the boss itself or
by hand, while the member holding its branch was offline and no other online member could make
that branch: the resume was refused with **belton-devbox can't make the branch in step
review**, though that step was done. That is so when the step that made the branch has
`pin=strict`, or the other members can't run it. Now the new run starts and its other steps
run. Only the pull request step waits for the member, as [above](#the-step-waits-for-the-member)
and with the same card: 15 minutes in a run you resume, and
[longer](#how-long-an-automatic-resume-waits) in one the boss resumes by itself. So it does when
no member of its squad is online, when the step is pinned to that member, and when the member
leaves only once the new run has started. So it does too when the other members could make the
branch but may not have the step's work, as those not on a company-managed machine for a work
repository, if the member holding the branch may. Once the member reconnects, the step opens
its pull request there, with no alert to the owner.

If another member that can make the branch connects before that, or is added to the squad, the
pull request ships from the [kept work](#shipping-from-the-kept-work) there. A branch made with
`pin=strict` stays on its member: the step that made it isn't run again elsewhere, even from its
kept work.

In a run the boss resumes by itself, the step waits for that member too while another member
could make the branch but can't take its kept work now: it is paused, runs a release that is too
old, its folder isn't shared with `--worktrees`, or it may not receive the work's Microsoft 365
labels. If one can take it before the member is back, the pull request ships from the kept work
there.

While it waits, the step is **Waiting**, on its card, in the plan's graph and in the run's
summary, not **Paused**: it goes on by itself. A step whose member its owner paused is still
**Paused**.

If the step itself stopped on that member, an automatic resume, which keeps a squad step off
the member it stopped on, still sends it back there: no other member has the branch.

The resume is still refused if that member is no longer on the allowlist, or no longer in the
step's squad. It is refused too if the step would wait for that member and that member may not
have the step's work or its Microsoft 365 labels, even though another member may.

## How long an automatic resume waits

Until #4013, a run the boss resumed by itself gave up on the member after 15 minutes, and
became yours to resume, though the member was only asleep or its machine off. Now its pull
request step, on a squad or pinned to the member, waits until the later of:

- 2 hours after the member left;
- half an hour after the member's usual return, if it left during one of the
  [usual absences](usual-absences.md) the boss has learned, a night's sleep say, or up to
  2 hours before one. The usual return is a typical time: some days the member is back later.

A usual absence at another time of day doesn't count, however long. A member usually away
23:00–07:00 that leaves at 21:00 is waited for until 07:30; one that crashes at 10:00, until
12:00.

The time counts from when the boss last saw the member leave, not from the resume, and by the
clock: time the boss's machine slept counts too, so the step may be given up on soon after it
wakes. If the boss didn't see it leave, as when it is still connected and installing an upgrade,
the time counts from when the step began to wait.
The step waits at least 15 minutes of the boss's awake time, though: the member may be about to
connect when the boss itself was down. Until then the run goes
on: no other automatic resume is used up, you aren't alerted, and Tasks lists the step under
**Waiting**, not **Needs you**. A step pinned to the member no longer holds the resume back for
up to an hour either: the new run starts, and the step waits there. That is also so for a resume
the boss picks up over an hour late, as when it was down.

Past that limit the run is yours. The step fails, and the feed says so at once, while the run's
other steps go on: `run <id> needs the owner:` with the same reason, which names the member and
since when it has been away:

> belton-devbox2 has been offline for 2 h 5 min (since 01:35): it holds the branch from step
> review; resume once belton-devbox2 is back

If another online member can make the branch and take its kept work, it ends with **resume with `ship: again` to ship
it from the kept work on another member**. For a member that was installing an upgrade, it
starts with **belton-devbox2 hasn't come back from its upgrade for …**, also if it is still
connected, its upgrade not done: the step isn't sent to it. The boss doesn't resume the run
again by itself.

## Shipping from the kept work

A run keeps the work each step committed as a patch, `runs/<id>/<step>.patch` in the boss's
profile folder, unless it is over 4 MB. A run that resumes a pull request step on a squad,
reusing the step that made its branch, doesn't wait for the member holding that branch again
while it is offline, hasn't come back from its upgrade, or is no longer on the allowlist
(#2176), if another online member can make that branch. That member makes it again from that
patch, and the pull request opens there.

Resume the run with the pull request step run again where the plan put it, as its failure
says (`ship: again`; see [resuming by hand](troubleshooting.md#resuming-by-hand)):
**Run it again**, the default, in **Resume…**; `proofkin runs resume <id> --profile boss`;
or `POST /api/runs/{id}/resume` with `{"steps": {"ship": {"how": "again"}}}`. A resume the
boss makes by itself, after a machine stop, does the same. Then:

1. Step review runs again, from its kept patch, on an online member of the pull request step's
   squad that can run it and take the pull request step, never the member holding the branch.
   That member needs edit access in the step's folder, shared with `--worktrees`, and v0.56.14
   or later: a release before would run its model on the work, so it isn't sent it. The work
   goes with the Microsoft 365 labels of the result it was kept from, as earlier work does: a
   member without a grant for them isn't sent it.
   Meanwhile the pull request step's card says what it waits for:

   > waiting for step review to be made again from its kept work: belton-devbox-ai2 holds its
   > branch and is offline

2. The member applies the patch to its folder as it is now and commits it as it was, without
   the model: its card says **committing its kept work as it was, without the model**. Its
   result, signed as any step's, says **Committed this step's work, kept from an earlier run,
   as it was: no model ran.** The step's card and result say why it ran again: **made again
   from its kept work for step ship: belton-devbox-ai2 holds its branch and is offline**.
3. The pull request step opens its pull request on that member, from the branch it just made.

Step review's model doesn't run on the patch unless it no longer applies cleanly: the
repository moved on, and merging the patch onto it left conflicts. The model then resolves
them on that member, told that the step's work is done and to change nothing else. The step's
checks still run on the work, as on any attempt: one that fails fails the step, or, with an
attempt left (`attempts=`), its model works on the next one, told what failed.

While the member holding the branch is online, the resumed step opens its pull request there,
as before: nothing is made again.

If no member can take the kept work in a run you resumed, or making the branch again fails,
the pull request step fails saying why. Step review then ends as it did in the run resumed, its kept work there for
another resume:

- **belton-devbox-ai2 holds the branch from step review and is offline, and no member can make
  it again from the kept work: no online member of squad #devboxes can run it: …**, with why
  each member can't, such as **belton-devbox runs v0.56.13: it would run its model on the kept
  work (v0.56.14 commits it as it was)** or **its kept work needs edit access in a folder
  shared with --worktrees; 'proofkin' on belton-devbox isn't**. Upgrade that member, or share
  its folder that way, then resume the run again;
- **belton-devbox-ai2 holds the branch from step review and is offline, and making it again
  from the kept work on belton-devbox failed: …**, with why: the step failed there, or was
  refused there before its task was sent, such as **step 'review' gets Microsoft 365 content
  (labels: Confidential) that belton-devbox may not receive: …**, which names the command that
  grants them. If it stopped for the machine (its member stopped, say), this is a machine stop
  too, and the boss resumes it by itself.

A run that kept no patch of that work (it was over 4 MB) can't ship it on another member, and
the failure says so. Resumed, the step waits for the member holding the branch again:

- **belton-devbox-ai2 holds the branch from step review and is offline, and the run kept no
  patch of that step's work for another member to ship it from: resume once
  belton-devbox-ai2 is back**;
- **belton-devbox-ai2 holds the branch from step review and is no longer on the allowlist, and
  the run kept no patch of that step's work for another member to ship it from**: only that
  member, once allowed again, can ship it.

## Restarting for an upgrade

While the member installs an upgrade this boss asked it for, stops its tasks to install one
now, or says it restarts onto one, the step isn't sent to it: it would be refused, or cut
short by the restart. It waits for the upgrade to end, within the same 15 minutes, as the
member goes away to restart and comes back on the new release. Its card says so:

> waiting for belton-devbox-ai2, which has the branch from step review, to finish its upgrade
> and come back

Once it has gone to restart, the step waits for it so even if another member of the squad is
paused.

If it isn't back within the 15 minutes, the step fails as above; on a squad, saying
**belton-devbox-ai2 holds the branch from step review and hasn't come back from its upgrade:
resume with `ship: again` to ship it from the kept work on another member**.

The step may be sent to the member in the moment it begins to install, before the boss hears
so, as when it restarts in the same second the work before the step ends. The member refuses
it, and the step waits for it to come back as a step refused that way does (its card says
**waiting for belton-devbox-ai2 to finish installing a Proofkin upgrade; waiting up to 900 s
for it to come back**), then as above once the member has gone to restart. If the member
isn't back within 15 minutes of the refusal, the step fails as a machine stop
(**belton-devbox-ai2 was installing a Proofkin upgrade and didn't come back within 900 s**),
which the boss [resumes by itself](plans.md#what-the-boss-does-by-itself).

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
that task is between its looks at the pull request (see [below](#the-member-upgrades-while-it-follows-the-pull-request)).
It asks it too once the step is no longer about to take it (it was paused, say,
or its run ended). **Upgrade now** isn't held back: the member stops its tasks and restarts
at once, and the step waits for it as above.

Only a request asked while the step is about to take the branch waits. A request the member
already has, such as one asked while the work before the step still ran, isn't taken back:
the member upgrades once it is idle, which may be as soon as that work ends, and the step
waits for it as above.

## The member upgrades while it follows the pull request

Until #2782, a member following an open pull request for its step was busy until the pull
request was merged or closed, which can take days, so it never upgraded meanwhile: after six
hours it refused the upgrade (**this agent did not become idle within 6 hours**). Now the
step holds the member busy only while it looks at its pull request and runs its rounds and
checks. Between its looks, the member is idle as far as an upgrade goes: it installs one it
was asked for, or found itself, and restarts. Its branches stay: the branch is on GitHub and
in its clone, and housekeeping keeps a branch with an open pull request. A round that waits
to try again with checked work an earlier try kept, as when GitHub failed for a moment after
its checks passed, still holds the member busy until that try: only the step has that work.
Going offline when idle is not an upgrade: it waits for the step to end, as for any accepted
work.

As the member restarts, the step answers the boss as a member installing an upgrade does
(**This agent is installing a Proofkin upgrade; try again shortly**), not as a member its
owner stopped. The boss's step waits for the member to come back, its card saying so, and
sends the step to it again on its new release. There the step finds the pull request it
opened and follows it on, its review and CI-fix rounds where they were: what each round did
is kept on the pull request itself.

## A peer that holds branches upgrades between rounds

A draining peer (the boss gives it no new squad, `#any` or fallback steps once its request
has waited an hour: `proofkin plans upgrade-drain`, and the steps a model runs pinned to it
[wait for its upgrade](internet-p2p.md#pinned-steps-wait-for-the-upgrade)) still takes the work only it can do: the
pull request step and the rounds (CI fix, conflict, review) of a branch it holds.

Its pull request steps don't hold off its upgrade between their looks ([above](#the-member-upgrades-while-it-follows-the-pull-request)),
so such a peer upgrades once nothing else runs on it: no other task, and no look, round or
check of a pull request step. It then:

- **keeps its branches**: the branches stay on GitHub and in its clone through the restart;
- **resumes their rounds on the new version**: each step it held answers that it is
  installing an upgrade, the boss waits for it to come back, as for a member that restarts
  (above), and sends the step to it again, which follows the same pull request on.

Several held pull requests whose rounds come one after another could still keep one work
slot held, so that the peer is never idle. So after a **drain limit** (3 h by default,
configurable), the boss hands the peer's pull request rounds to another member of its squad,
as it does new squad steps for a draining peer, and the peer upgrades between the rounds
(#2898). The other member must be able to push to the pull request's branch with the
repository's own account; one that can't doesn't get the round, which stays with the peer.
The round's kept work and its replies go with it, so the member carries on from where the
peer's round was.

While the peer waits, its card and **Settings › Peers** say how long it has waited and what
holds it, for example **waiting 3 h to upgrade to v0.56.24: step `review` of plan 2558 runs
on it**: a step's own run, or a pull request round in progress. The wait keeps its start time
across a boss restart.

A CI-start count survives an upgrade restart: a step that waits for its owner after two
failed CI starts ([When a pull request's CI doesn't start](ci-start.md)) makes no new
attempt on the new release.

Until it upgrades, the peer may run an older version than its install's binary, as when agents
share one install and another upgraded it. A round's checks tool still runs at the agent's
own version: the agent starts it from the binary it runs from while that can still be
started (on Linux and Windows). Otherwise the install's binary refuses to serve it, and the
round runs without the checks tool and says why ([a step or round without the checks
tool](troubleshooting.md#a-step-or-round-without-the-checks-tool)).

## Tests

- `upgrade::a_pull_request_step_waits_for_the_member_holding_its_branch_and_opens_it_there_once_back`
- `upgrade::a_pull_request_step_whose_branchs_member_stays_away_fails_saying_how_to_ship_it`
- `upgrade::a_pull_request_step_waits_for_the_member_holding_its_branch_to_restart_onto_its_upgrade`
- `upgrade::a_pull_request_step_waits_for_the_member_that_restarts_onto_its_upgrade_as_its_review_ends`
- `upgrade::the_boss_asks_the_member_holding_a_branch_to_upgrade_once_its_step_has_taken_it`
- `pull_reviews::an_agent_following_a_pull_request_upgrades_between_its_looks_and_hands_the_step_back`
- `lib::agent::peer_upgrade::a_task_that_sets_its_work_aside_lets_an_upgrade_install_and_waits_for_it`
- `lib::plan::holder_waits` and `lib::agent::upgrade_holds` unit tests (claims in
  `evidence/claims/2111-pull-request-branch-holder.json`).

Waiting for the only member that can ship it (#4013, claims in
`evidence/claims/4013-resume-waits-for-branch-holder.json`):

- `upgrade::an_automatic_resume_waits_for_the_offline_member_holding_a_pull_requests_branch_as_other_steps_run`
- `upgrade::a_resumed_pull_request_step_only_its_offline_member_can_ship_fails_saying_to_resume_once_it_is_back`
- `lib::plan::checking::a_resumed_pull_request_step_waits_for_the_offline_member_holding_its_branch`
- `upgrade::a_resumed_pull_request_step_waits_for_its_strictly_pinned_branchs_member_that_leaves_as_the_run_starts`
- `upgrade::an_automatic_resume_waits_for_its_branchs_member_while_the_other_member_cant_take_the_kept_work`
- `upgrade::an_automatic_resume_waits_for_the_member_holding_its_branch_past_the_grace_and_goes_on_once_it_is_back`
- `upgrade::an_automatic_resume_is_the_owners_once_the_member_holding_its_branch_is_away_for_over_2_hours`
- `upgrade::an_automatic_resume_gives_a_member_usually_away_for_longer_than_2_hours_its_usual_absence`
- `lib::plan::holder_waits::an_automatic_resume_gives_up_on_a_member_by_the_time_of_day_it_is_usually_away`
- `ui::tasks_are_grouped_by_status_with_filters_sorts_and_the_find_on_top`
- `ui::a_peers_model_refusal_shows_on_its_card_until_the_boss_no_longer_reports_it`
- the tests that the claims in `evidence/claims/4013-holder-wait-review.json` name.

Shipping from the kept work (#2176, claims in
`evidence/claims/2176-pull-request-kept-work.json`):

- `upgrade::a_resumed_pull_request_step_ships_from_the_kept_work_on_another_member_while_its_branchs_member_is_offline`
- `upgrade::a_pull_request_step_whose_branchs_member_is_gone_fails_at_once_and_ships_from_the_kept_work_once_resumed`
- `upgrade::a_resumed_pull_request_step_opens_its_pull_request_on_its_branchs_member_while_that_is_online`
- `upgrade::kept_work_isnt_sent_where_its_labels_may_not_go_and_its_pull_request_step_says_why`
- `agents::kept_work_is_committed_as_it_was_without_the_model_unless_it_no_longer_applies`
- `agents::a_resumed_pull_request_steps_kept_work_that_conflicts_is_resolved_on_the_member_that_ships_it`
- `lib::resume::a_resumed_pull_request_step_ships_from_the_kept_work_of_the_step_that_made_its_branch`
- `lib::plan::remakes::a_branch_made_again_from_kept_work_keeps_that_work_if_making_it_fails`
