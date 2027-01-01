# Internet P2P

Agents connect with [iroh](https://iroh.computer):

- **Identity:** each profile has an ed25519 key, created on first use and kept in its
  secret store. Its public half, the **endpoint id**, is the agent's address. QUIC/TLS
  proves every connection really comes from that key. `proofkin peers rotate-key` replaces
  it, and a recovery key kept offline revokes it
  ([Rotating and revoking keys](#rotating-and-revoking-keys)).
- **Reachability:** agents behind home or office NAT connect directly using UDP hole
  punching; if that fails, traffic goes through public iroh relays over HTTPS (still
  end-to-end encrypted; the relay can't read it). Agents are found by endpoint id through
  iroh's DNS address lookup, so nobody needs a public IP or open ports. A profile can name
  self-hosted relays and lookup instead of n0's public ones
  ([Enterprise networks and GitHub policies](#enterprise-networks-and-github-policies)).
- **Allowlist (mutual):** an agent only opens ordinary peer connections to or from keys on
  its profile's allowlist (`<profile>\peers.json`). Unknown keys are refused
  (`! refused connection from <id>`). Both sides must allowlist each other.
  The separate [invite exchange](#add-a-worker-on-another-machine) can add a new key, and
  the [key exchange](#rotating-and-revoking-keys) can move an entry to the key its old key
  names, or drop it.
- **Delegation rights:** a peer may make your agent run LLM tasks (on your accounts) only if
  you allowed it with `--delegate`, and at most `--tasks-per-hour` in any hour
  ([the hourly limit](#hourly-limit): by default 60 for [one of your own
  peers](#your-own-peers), 5 for [another person's peer](#another-persons-peers)), within
  the [caps](#peer-usage) you set it per day and per month.
- **Discovery:** connected agents share each other's addresses; an agent auto-dials every
  allowlisted peer at startup and every 30 seconds, so the mesh reforms after restarts.

<a id="hourly-limit"></a>**The hourly limit.** Your agent runs at most `--tasks-per-hour` of
a peer's tasks in any hour: it counts the tasks it admitted from the peer in the last hour,
and each frees its place an hour after it was admitted. Unless you name the limit when you
allow the peer (`peers allow ... --tasks-per-hour N`, or **Change…** in the web UI's
Allowlist), it gets:

| Peer | Tasks an hour |
| --- | --- |
| Marked as [one of your own](#your-own-peers) (`peers allow ... --own`), and the entries `proofkin join` and [digital workers](accounts-and-profiles.md#digital-workers) make | 60 |
| [Another person's](#another-persons-peers) (`--other-person`) | 5 |
| Neither | 20 |

- **A pull request step counts once.** Its CI-fix, review and conflict rounds count as the
  step's one task: a round of a step your agent admitted in the last hour, on the step's
  branch, neither counts again nor is refused at the limit. A new step's task counts, as does
  the same step in another run or on another branch, which is another pull request.
- **The peer knows where it stands.** With its load and in its answer to each task, admitted
  or refused, your agent tells the peer its limit, how many of its tasks it admitted in the
  last hour, when the next one leaves the hour and which of them were pull request steps. A
  refusal for the limit
  (`w1 refused the task: boss reached its limit of 20 tasks per hour`) is marked apart from
  other refusals. A boss uses this to [send no plan step a member would
  refuse](plans.md#plan-hourly-limit).
- **A change applies while the agent runs.** When the profile's agent is running,
  `peers allow` asks it to take the peer's new entry. It applies the new limit and grants
  from the peer's next task (the tasks it admitted in the last hour still count), tells a
  connected peer its new limit at once, and the command says *The running agent applies it
  from bob's next task, and tells bob its hourly limit now.* An agent that can't take it,
  such as one on an older release, leaves the change for its restart, and the command says
  *The running agent couldn't take it now (…): the change waits for the agent's restart.*
  Restart the agent to apply it then. A change in the web UI applies at once.
- **After the upgrade.** Once, when the agent first loads its allowlist, each peer marked as
  your own whose limit was the old default of 20 gets 60. Another limit you chose stays. If
  you had chosen 20 for one of your own peers, set it again with
  `peers allow ... --tasks-per-hour 20`.

`lib::trust::own_peers_get_sixty_tasks_an_hour_by_default_and_a_chosen_limit_stays` checks
the defaults and the one-time raise (claim HOURLY-QUOTA-OWN-DEFAULT),
`lib::agent::quota::a_pull_request_steps_rounds_count_once_in_the_hourly_window` that a
step's rounds count once (claim HOURLY-QUOTA-ROUNDS-ONCE),
`lib::agent::quota::a_pull_request_task_on_another_branch_counts_as_a_new_task` that a task
of the step on another branch counts (claim HOURLY-QUOTA-ROUNDS-BRANCH),
`lib::agent::quota::answers_report_the_hourly_quota_and_mark_a_refusal_for_it` what the peer
is told (claim HOURLY-QUOTA-REPORT), and
`lib::agent::quota::a_running_agent_takes_a_changed_quota_from_the_saved_allowlist` that a
running agent takes a changed limit (claim HOURLY-QUOTA-LIVE-ALLOWLIST).

<a id="peer-usage"></a>**What peers' tasks use of your accounts.** A peer that may delegate
runs its tasks on your model accounts. Your agent records, per peer and day (this machine's
calendar), the tasks it ran for it, their model use as the provider reported it (tokens read
and written, GitHub Copilot premium requests, cost) and the time they took, in
`<profile>\peer-usage.json`, keeping about three months. `proofkin peers usage --profile P`
shows each peer's use today, this month and in the last 7 days, with its caps:

```text
profile 'alice': what peers' tasks used of its model accounts
  bob  6f1c2a9e0b
    today         3 tasks · 41,200 tokens in (30,000 cached), 2,050 tokens out, 3 premium requests · 6 minutes
    this month    52 tasks · 690,000 tokens in (512,000 cached), 31,400 tokens out, 52 premium requests · 1 hour 40 minutes
    last 7 days   12 tasks · 160,000 tokens in (118,000 cached), 8,100 tokens out, 12 premium requests · 25 minutes
    caps          20 tasks a day, 5,000,000 tokens a month
```

In the web UI, each peer's details under **Settings > Peers and allowlist** say what its
tasks used today and this month, and its caps. Every 7 days the feed sums up who used how
much of your accounts in the week before, for example **In the last 7 days, peers' tasks
used your accounts: bob: 12 tasks · 160,000 tokens in (118,000 cached), 8,100 tokens out, 12
premium requests · 25 minutes; carol: 1 task · 40 seconds**. A week in which no peer ran a
task has no summary.

**Caps.** You can cap what a peer's tasks use per day and per month (this machine's
calendar), in tasks, in tokens (read and written) and in GitHub Copilot premium requests:

```sh
proofkin peers caps bob --tasks-per-day 20 --tokens-per-month 5000000 --profile alice
proofkin peers caps bob --profile alice         # show bob's caps
proofkin peers caps bob --off --profile alice   # remove them
```

The options are `--tasks-per-day`, `--tasks-per-month`, `--tokens-per-day`,
`--tokens-per-month`, `--requests-per-day` and `--requests-per-month`. The caps you give
replace the peer's caps, and a cap of 0 refuses all its tasks. In the web UI, **Caps…** in
**More…** on a peer in the allowlist sets the same caps, each empty field no cap. A running agent
applies them to the peer's next task. Tasks still running count toward the task caps;
tokens and premium requests count once a task finishes, so tasks already running when a
peer reaches a cap on them may still go past it. At a cap, your agent refuses the peer's new
tasks before they run, saying why, for example **alice refused the task: bob reached its cap
of 20 tasks a day on alice's accounts; its tasks are taken again tomorrow**, and tells you in
the feed, once per cap and day or month: **bob reached the cap of 20 tasks a day you set on
its use of your accounts: its tasks are refused until tomorrow**. Refused tasks count for
nothing, and other peers' tasks still run.

A dropped connection doesn't fail tasks at once. If a connection is replaced (for example
both peers dialed each other at once) or comes back after a drop, running tasks carry on
and their results arrive over the new connection. After 2 seconds the peer shows as
disconnected and its tasks say they are reconnecting (a connection back to it still in
its handshake is waited for first, up to 10 seconds). A plan checked or started meanwhile
(`/plan`, the web UI, MCP, A2A or a team step) waits for a peer that is reconnecting, up to
the same 10 seconds, instead of finding it not connected.

Connected peers show the Proofkin version they announce in the web UI's **Peers** list
and in `/peers`. An earlier release is marked **older than this boss**. For an older
peer running v0.39.0 or later that allows requests from this boss, choose
**Upgrade to vVERSION** or run `proofkin peers upgrade <name> --profile boss` to ask
it once to install the boss's exact version. If the peer hasn't allowed the boss,
the card and command say how to turn on permission (the button and the hint are under
the card's **Details**). On a peer from before v0.39.0,
run `proofkin --upgrade` on the peer, then restart its agent instead.

In the peer's web UI, find the boss in **Allowlist**, choose **Change…**, turn on
**Let boss upgrade this agent**, and save. Or run `proofkin peers upgrades boss on --profile worker`
on the peer's machine. Turn the setting off to withdraw permission. Neither change needs a
restart. Only allowlisted peers can get this right. It's off by default, including when you
accept the defaults in `proofkin join`; that review asks about upgrades separately.
An allowed peer keeps taking tasks while it waits for an idle moment, for up to six hours.
A task it served counts until its result has been written to its requester's connection, or
that connection has closed and the requester didn't connect again within a few seconds (at
most 10 minutes for a requester that stays connected but doesn't read), so a large result
isn't lost to the restart. A result it kept and sends again to a requester that asks again
counts too, and so does a pull request step that stops between its looks, while it answers.
It checks the release download for its platform, tries the new binary, and restarts with
the same arguments. If a sign-in service runs the agent, the service starts the new binary.
A terminal agent started by hand keeps serving after the shell takes back its input;
it prints its new process ID. You'll see **Upgrading when idle** on its card and the request,
result and restart in both feeds. If the peer doesn't answer within 10 seconds, the boss's
feed says so and tells you to run `proofkin --upgrade` on the peer. Source builds can't
replace themselves. Peers that don't report a version are treated as up to date for routing.

A newer release replaces a request the peer is still waiting on: when a boss on v0.53.0
asks a peer waiting to install v0.52.0, the peer waits for v0.53.0 instead, so it installs
one release, not two, and the feeds say **worker will upgrade to v0.53.0 when idle (instead
of v0.52.0)**. If another boss had asked for v0.52.0, its feed says its request was
replaced. A request for the same or an older release is refused as before (**this agent
already has an upgrade request**). The boss's request keeps the time of the first one, and
the peer's card says how long it has waited (**waiting 1 h 5 min to upgrade to v0.53.0 when
idle**). That start time survives the boss's restart (#2898): the wait doesn't begin again
from zero, so the drain time below counts from the first request.

The peer's card, and **Settings › Peers**, also say what holds the upgrade, for example
**waiting 3 h to upgrade to v0.56.24: step `review` of plan 2558 runs on it**. What can
still hold it is a step's own run, or a pull request round in progress; a pull request step
between its looks doesn't.

<a id="upgrade-waits-for-results"></a>

A task counts as running until its result has reached its requester, not just until the
model or its checks end. A peer asked to upgrade or restart when idle therefore waits while
it writes a result, such as one with a large patch over a slow connection, and restarts only
once the requester has it (#3219). The step ends done on that peer instead of starting over
on another one, with its model work paid for twice. As it stops to restart, or goes offline
(whoever asked, including when it stays up in standby), it says goodbye on each connection it
closes and waits, up to 30 seconds, until each peer has received all it sent before it closes
the connection.

When a peer comes back from its upgrade, a step the boss sends to it again stays there. The
upgrade messages the peer reports when it connects ("is installing", "upgraded to",
"is restarting on"), some from before its restart, don't count as another restart, so the
boss doesn't give the step up as **came back without it a second time**. If a step is lost
anyway, because its peer restarted to upgrade before the result reached the boss, the feed
says why: **worker restarted to upgrade to v0.53.0 before step review's result reached the
boss**.

A busy peer may never be idle. A pull request step it follows doesn't keep it busy, though:
between its looks at its open pull request it holds no work, so the peer upgrades then
rather than once the pull request merges, days later. As it restarts, the step answers that
the peer is installing an upgrade, the boss waits for it to come back and sends the step
again, and the new release goes on following the same pull request from the same branch,
its rounds where they were (#2782). Once its request has waited an hour, the boss **drains**
it: no new squad, `#any` or fallback steps go to it, so its accepted work ends and it
can upgrade. A step a model runs or a team step named for it (`@worker`) that becomes ready then
[waits for the upgrade](#pinned-steps-wait-for-the-upgrade) (#4163). The work it already has
goes on. So does work that follows its own and only it can run: the pull request step for
a branch it holds, and the step following its open pull request again (its CI-fix, conflict and review
rounds). That step's card says **worker is draining to upgrade to v0.53.0, but takes this
step: only it holds its branch**. A pull request another member can take over goes there
instead. The peer's card says **draining to upgrade to v0.53.0 · 2 steps left** (including
work it reports for other agents). The feed says so once, and a squad whose only members
drain waits, saying why. The drain continues through a replacement request, retries and
restart, and ends when the peer upgrades or the upgrade fails. Change the time with
`proofkin plans upgrade-drain <minutes> --profile boss`, or turn draining off with
`proofkin plans upgrade-drain off --profile boss`.

<a id="pinned-steps-wait-for-the-upgrade"></a>
**Steps pinned to a draining peer wait for its upgrade** (#4163), so that one after another
they don't keep it on the old version. A step a model runs or a team step, pinned to the peer
(`@worker`), that becomes ready while it drains isn't started there. Its card says
**waits for worker to upgrade to v0.56.39 (2 steps still run there)**. With **Steps** closed,
hover over the step to see why it waits. Use **Move to…** to send it elsewhere. The peer's
card names the waiting steps by plan through installation and restart: **step docs of
plan 4 waits for the upgrade**. A moved step leaves that list.
Once the peer's running steps end, it upgrades, and the step starts there on the new version.
The step starts on the old version anyway:

- when the upgrade fails: the peer refuses it, can't restart onto it, gives up an installation
  that isn't done after 12 minutes, or is still refused by another upgrade of its install after
  the last retry. Squad steps may go to it again too;
- when no upgrade has come 30 minutes after the peer's last running step ended. A step that
  only waits in the peer's queue doesn't count as running; a team step that waits for its
  members does, also another boss's. This time is fixed. The other steps pinned to the peer
  then start there too, without waiting again.

While the peer is away to restart onto the upgrade, a step with no fallback of its own waits
on, for as long as a running step waits for a lost connection (900 s). If the peer isn't back
by then, the step [follows its squad](plans.md#plan-move), as when its peer stays away, once
its `move-after=` minutes are over too. Both count from when the peer went away. A
`pin=strict` or team step, which follows none, stops, also when the peer went away before it
said it restarts, and the boss resumes it by itself.

A step with a fallback (`@worker or #devboxes`) moves to its squad after its `move-after=`
minutes, as while it waits for a free slot. Time already spent waiting for a slot counts.
Before the drain, steps start there as usual. Pull request steps don't wait for the upgrade
this way.

The boss keeps each wait in `peer-upgrades.json` in its profile, so a restart of the boss
neither resets how long the peer has waited nor starts its drain hour again. A retry it was
about to make goes on too, 30 seconds after the peer is connected again. It also keeps
what holds the upgrade off (#2898): each of its plan steps the peer runs (plan and step),
and each of its pull request steps' rounds in progress there (the pull request and the
round, such as "review round 1 of 3"); a pull request step between its looks holds nothing.
A hold kept from before the restart stays until the boss sees it end, sees its step or pull
request again holding by something else (another round, or none between its looks), or
until the peer says it runs none of the boss's tasks. The page's peer state shows them as the
`upgrade_wait`'s `since` (Unix seconds) and `holds`, and the peer's card and its row in
Settings › Peers say them in words: **waiting 3 h to upgrade to v0.56.24: step review of
plan 2558 runs on it**. A round names its pull request (**review round 1 of 3 of pull
request #42**), and several holds are all listed (**… and step build run on it**).

A peer whose pull requests' rounds come one after another may never be between rounds.
Once its request has waited 3 hours (from the wait's `since`), the boss hands each of its
squad pull request steps to another member of the step's squad, round and all (#2898): the
peer stops the round in progress and hands on what it changed and hadn't committed, and
its model's answer, as when its owner moves the step (#1670), and the member it goes to
goes on from there. The round leaves the peer's `holds` as the boss asks it to stop, so
once its rounds are gone it upgrades. The boss gives a round only to a member that pushed
to the step's folder's repository with that repository's own account (see
[Repository accounts](repository-accounts.md); on Azure Repos its agent checks the account the
repository was connected to through the Azure CLI); a member that can't push, hasn't said, or
checked with another account (an older release) never gets one, and nor does a member that
waits to upgrade too. With no such member online, the rounds stay on the peer and the step's
card says why. Steps named for the peer (`@worker`) stay. A round that merges the pull
request's base branch in, or resolves the conflicts that merge brought, finishes on the peer
first, and the step moves once it is back between rounds or in a review or CI-fix round. The feed
says once that the peer's rounds go to other members, and the page's `upgrade_wait` shows
`rounds_drain`.
Change the time with `proofkin plans upgrade-round-drain <minutes> --profile boss`, or
turn it off with `proofkin plans upgrade-round-drain off --profile boss`.

**Upgrade now** on the card, offered when the peer lets this boss control it, does what
`proofkin --upgrade` does on the peer, after asking: the peer stops the tasks it runs for
peers, installs the boss's release and restarts, without waiting for an idle moment (work
of its own still ends first). A peer that doesn't let the boss control it refuses.
What to check after an upgrade or a restart is in
[After a deploy or upgrade](troubleshooting.md#after-a-deploy-or-upgrade).

<a id="shared-install-upgrades"></a>

**Agents that share one install.** Several agents may run from one install's binary, such
as profiles on one machine started from the same `proofkin`. When a boss asks them to
upgrade together (by hand, with automatic peer upgrades or with a lead's `upgrade_peers`),
they all end on the boss's version, and the release is installed once:

- An agent whose install's binary already runs the version asked for, as when another
  agent of the install just installed it, restarts onto it without looking the release up,
  downloading or installing it again. Both feeds say so: **worker upgraded to v0.53.0; its
  install already had this release, so it restarts onto it without downloading it again**.
- An agent that finds another proofkin process installing a release there waits for it, up
  to 2 minutes, then restarts onto the release it installed. If that isn't the version it
  was asked for, it goes on and installs that version as usual. If the 2 minutes pass
  first, it refuses with **`<path>` is being upgraded by another proofkin process; try
  again**.
- When a peer refuses with that "try again", the boss asks it again by itself after 30
  seconds, up to 3 times, the same way it asked (**Upgrade now** stays now). Its feed shows
  each retry: **Will ask worker again to upgrade to v0.53.0 in 30 s (retry 1 of 3): another
  proofkin process was upgrading its install**, then **Asked worker to upgrade to v0.53.0
  (retry 1 of 3)**. If the third retry is refused too, it stops and says **Stopped asking
  worker to upgrade to v0.53.0: another proofkin process was still upgrading its install
  after 3 retries**; ask again once nothing installs there. A peer that runs the version
  by the time a retry is due isn't asked again, nor one someone asked again meanwhile (that
  request stands); one that is gone gets **Could not ask
  worker again to upgrade to v0.53.0: worker is not connected**. A retry still waiting
  when the boss restarts isn't made. Other refusals aren't asked again, including GitHub's
  limit on requests (**…or try again then**), which 30 seconds wouldn't change.

`proofkin --upgrade` on the command line doesn't wait: it still refuses at once while
another process installs there. Tests
`two_agents_of_one_install_asked_together_both_end_on_the_new_version` and
`an_agent_asked_for_the_version_its_install_has_restarts_without_downloading` in
`tests/upgrade.rs`, `an_agent_waits_for_another_install_up_to_the_limit_then_finds_its_release`
in `src/upgrade.rs`, and
`the_boss_asks_again_after_a_try_again_refusal_and_stops_after_the_last_try` in
`src/agent/peer_upgrade.rs` (claim UPG-SHARED-INSTALL).

While a peer installs an upgrade (10 to 15 seconds), it refuses new tasks with **This agent
is installing a Proofkin upgrade; try again shortly**, a machine stop. A plan step it
refuses so doesn't fail: it waits for the peer to come back, up to the plan step's grace
for a lost connection (15 minutes, below), and is then sent again. Its card says
**waiting for worker to finish installing a Proofkin upgrade; waiting up to 900 s for it
to come back**. A squad step that isn't tied to that peer may go to another member
instead. If the peer doesn't come back in time, the step fails with a machine stop
(**worker was installing a Proofkin upgrade and didn't come back within 900 s**), so the
boss [resumes the plan by itself](plans.md#what-the-boss-does-by-itself). The boss knows this
refusal from peers on older versions too, by its words. Tests
`a_plan_step_refused_by_a_peer_installing_an_upgrade_waits_and_goes_once_it_is_back`
and `a_plan_step_whose_peer_stays_away_after_its_upgrade_fails_as_a_machine_stop` in
`tests/upgrade.rs`, and `an_older_peers_upgrade_refusal_is_a_machine_stop` in
`src/plan.rs` (claim UPG-1264).

A pull request step whose branch's member isn't connected, or installs or restarts onto an
upgrade, doesn't go elsewhere or fail at once either: only that member has the branch, so the
step waits for it within the same grace, its card saying so (**waiting for worker to
reconnect: it holds the branch from step review**), and opens its pull request there once it is
back. On a squad, one whose member isn't back in time, or was removed from the allowlist,
fails saying how to ship it: a resume makes the branch again from the work the run kept, on
another member, and opens the pull request there (#2176), or, if no other online member can
make that branch, waits for its member again, for at least 2 hours of its absence if the boss
resumed the run by itself (#4013). Meanwhile the boss doesn't ask that
member to upgrade when idle while such a step is about to take its branch: it asks once the
step has taken it (#2111, [When the member holding a pull request's branch is
away](pull-request-branch-holder.md)).

The **task grace** is 60 seconds by default (`PROOFKIN_TASK_GRACE_SECS`). Every confirmed
reconnect ends the outage; a later drop gets its own grace (a plan step's drops share one,
below). Only awake time counts, so sleep doesn't use up a peer's grace. If the peer stays
away, the ordinary tasks you gave it fail and the ordinary tasks it gave you stop. The
worker's activity and the stopped task's result say **stopped: boss was gone for 60 s**,
rather than **cancelled by boss**, which means the requester actually sent a cancellation.

<a id="plan-step-reconnect"></a>

For a **plan step**, the requester waits up to 15 minutes (900 s) of its own awake time for
the worker to reconnect before failing the step. Its card says **lost the connection to
worker; waiting up to 900 s for it to come back**. The 15 minutes count the worker's time
away over its drops while the step waits (#2260): the worker coming back ends the wait, but
not what it used of the 15 minutes, so a worker that keeps dropping and coming back doesn't
hold the step forever. A drop less than 15 minutes (of awake time) after the worker came
back waits only for what is left, and the card says so: **lost the connection to worker
again; waiting up to 420 s more for it to come back, 900 s in all**. A worker that stayed
connected 15 minutes or longer after coming back gets the whole 15 minutes again for its
next drop, as for its first, so a long step isn't failed for drops hours apart. Once the
worker was away 900 s in all, the step fails with **peer disconnected before returning a
result**, which after two or more drops that added up says how many (**…: its connection
dropped 3 times while the step waited, 900 s away in all**). Only the time away counts
toward the 15 minutes; the step's `timeout=`, if it has one, counts as usual.

When the worker comes back, it says which of the requester's tasks it holds: running,
queued, or done with the result kept. A step it still has goes on there. One it came back
without (its agent restarted meanwhile, say) doesn't wait on a card that no longer changes:
it is sent to the worker again at once, as new work, if the worker can still take it, and
only once. The step's card in **Tasks** and on [the plan graph](plans.md#the-plan-graph) says what
became of it, and so does the feed (`Plan run <run>: step <step> ...`):

| What became of it | Its card | The feed |
| --- | --- | --- |
| The worker still has it, and it goes on there | *worker is back and still has it*, then what the worker says of it | Nothing |
| The worker came back without it, and it is sent there again | *sent again to worker, which came back without it* | `sent again to worker, which came back without it` |
| The worker came back without it and can't take it any more: it no longer serves the step's provider, or no longer shares its folder | The step fails: *worker came back without it and can't take it again: worker doesn't serve copilot*, or *…: worker shares no folder 'app' with you* | A warning: `not sent again to worker, which came back without it: worker doesn't serve copilot` |
| The worker came back without it a second time | The step fails: *worker came back without it a second time* | A warning: `not sent again to worker, which came back without it a second time` |

A sending counts once it reached the worker: the worker said something of the step. If the
connection the step went on again is lost before then, such as the loser of the two
connections both sides dial as the worker comes back, the step is sent to the worker again
(up to 3 times) rather than given up as one it came back without a second time.

When the worker came back on a newer release, it restarted onto an upgrade before the step's
result reached the requester, and the feed warns so too: `<worker> restarted to upgrade to
v0.56.28 before step <step>'s result reached the boss`. The upgrade messages a worker reports
again as it connects, from before its restart (*is installing*, *upgraded to*, *is restarting
on*), don't count as another restart, so a step sent to a worker back from
[an upgrade when idle](#upgrade-waits-for-results) stays there. A worker back on a newer
release counts as one that lost its connection even when its new connection replaces the old
one before the requester saw that one drop. A worker that says, as it comes back, that it still
has the step sent to it again shows that sending reached it.

A step that fails this way moves as one whose worker stayed away does: on a squad, it goes
to another member at once, its card saying **moved here** and why (*moved here: worker:
worker came back without it and can't take it again: …*). A worker on an older release
doesn't say which tasks it holds: its steps are sent to it again, as before.

A worker you remove from the allowlist isn't waited for, even while its connection is lost
and the requester waits for it to come back: its steps move at once, as [a gone peer's
steps](plans.md#plan-gone-peer) do (**worker was removed from the allowlist**).

If a plan step's requester drops instead, the worker keeps running the step within its own
limits for up to 24 hours without the requester.
The worker keeps the step's result for 24 hours after it finishes. When the requester
reconnects and sends the same request, the worker sends the latest progress or the
kept result without starting over. If the requester reconnects but doesn't ask again
within two minutes, the worker stops the step with **stopped: boss no longer waits for
it**. A step the requester names as one its kept runs still wait for after a restart waits
up to 30 minutes instead ([a plan run goes on after its agent restarts](plans.md#plan-resume)). A
[lessons repair round](skills.md#a-repair-round-outlives-a-boss-restart) the boss names as
it connects is kept the same way, for up to the boss's 2-hour wait, and ends once on rejoin
(#2848). If
the requester stays away for 24 hours, it says **stopped: boss was gone for 24 h**.

An agent that stops on purpose (Ctrl+C, or **Stop** on a digital worker) says so first:
the tasks it runs for you fail at once ("worker stopped before it finished the task"),
and it cancels the tasks it gave its peers, except requests saved to
[resume a plan after restart](plans.md#plan-resume). A plan's steps on it move at once
([A gone peer's steps](plans.md#plan-gone-peer)).

## Running an agent unattended

On the agent's machine, sign in as the profile's owner and install a sign-in service.
It uses the Proofkin binary you run this command with, so use the installed copy. No
administrator rights are needed. Give the usual agent start options after `--`, without
`--profile`; the service adds it. If you omit `--name`, it uses the profile name.

```powershell
proofkin service install --profile worker -- --ui --ui-port 7420
proofkin service status --profile worker
proofkin service uninstall --profile worker
```

Add options like `--providers copilot --serve` if the agent normally takes tasks from
peers. Run install again to replace the saved options. Install first checks that the
service, which runs the agent with `PROOFKIN_HOME` set to the profile's home, finds the
endpoint id `proofkin peers id --profile worker` gives; otherwise it refuses and shows both
ids. If the profile already has an agent
running, stop that copy to let the service take over. The service doesn't open a browser;
run `proofkin open --profile worker` to open its web UI. The service restarts the agent
after a failure (waiting from 5 seconds up to 5 minutes between repeated failures) or an
upgrade, but not after a clean exit. Its standard output and errors go to `service.log`
in the profile folder. Proofkin rolls that file at 10 MB, keeping one copy as `service.log.1`.
Status checks the scheduler, lists the saved options and says whether the agent is running.
Uninstall stops the service and removes the entry and saved options, not the profile or its log.
Uninstall the service before deleting the profile.

The service uses the `PATH` from the shell you install it from, followed by any additional
entries from the scheduler. Run install again after moving tools such as Node.js, `gh`, or
the Copilot CLI so the service can find them.

Windows uses a Task Scheduler task, Linux a systemd user unit, and macOS a LaunchAgent.
Stopping the service lets a gh that is renewing a sign-in finish; a Linux unit installed by an
older Proofkin does so once you run `proofkin service install` again (see
[When gh renews a sign-in](repository-accounts.md#when-gh-renews-a-sign-in)).
On Windows, nothing opens at sign-in. An entry installed by v0.42.0 briefly opens a
terminal window until you run `proofkin service install` again for that profile with
the same start options.
On Linux, if the service should run before you sign in or after you sign out, run
`loginctl enable-linger` yourself if your system allows it. Proofkin doesn't enable lingering.

## Online, paused or offline

In the peer's web UI, find the boss in **Allowlist**, choose **Change…**, turn on
**Let boss set this agent's availability**, and save. Or run `proofkin peers control boss on`
on the peer. Either way, no restart is needed. Your digital workers already let you do this.
A grant covers availability and limits (**Let boss change this agent's limits, within your
ranges**; see `proofkin agent limits`). To grant only one, turn off the other in the
dialog, or run `proofkin peers control boss on --availability` (or `--limits`). A grant for
availability only refuses limit changes, and the boss's card then offers no **Machine
limits…**; one for limits only refuses availability changes. Grants made before keep both,
bounded by the owner's ranges.
While your request is still in effect, the boss shows
**paused at your request** or **offline at your request**.
If the peer's owner paused it instead, it says **paused by its owner**.

A controlled peer in standby won't take new work. The boss refuses tasks with
**offline (standby)** when it didn't request the change. Plan steps wait for the peer
to come back online; squads and automatic resume use the same reason. When you choose
**Offline when idle**, the feed says the peer is going offline when idle, with any
steps left, then that it went offline.

Plans can make the same requests. `night offline @belton-devbox` waits for running steps
to finish and succeeds when the peer is on standby; `night offline @belton-devbox now`
stops those steps so they can resume automatically when the peer comes back online.
The step card names the action and peer, for example **Step night · Take offline → belton-devbox**.
The peer's audit log names the plan run and step that asked.

For a peer reporting **restarts on its own**, a sign-in service keeps its agent running.
**Offline** still leaves it on standby so **Online** can bring it back; it doesn't stop
the process or remove the service. Only the owner on that machine can install or remove
the service. There's no listener that lets the boss start a stopped process remotely.

Without control permission, a peer card has no **Availability** menu or **Machine limits…**,
and a line under its actions says why and how to allow them, for example: "belton-devbox2
doesn't let this boss set its availability or its limits. To allow it, run
`proofkin peers control boss on --profile <its profile>` on it (add `--limits` or
`--availability` for only one)." The card fills in your boss's name. When a grant covers
only one of them, the line names the one it doesn't cover. The card offers **Pause** only if
the peer serves a provider, shares a folder with you, or can answer your chat questions. As
its title says, **Pause** only stops your agent from sending it new work: the peer isn't
told, and its own availability doesn't change. **Paused by you** means just that. The card
keeps **Resume** for a peer you paused this way, even if it no longer offers work.

## Connect two machines

```powershell
# Alice (machine A), runs a worker that serves Copilot
proofkin auth login copilot --profile alice --gh-user alice
proofkin peers id --profile alice          # prints alice's endpoint id + ticket; send it to Bob

# Bob (machine B, anywhere on the internet)
proofkin peers id --profile bob            # send bob's ticket to Alice
proofkin peers allow <alice-ticket> --profile bob

# Alice allowlists Bob and lets him delegate up to 10 tasks per hour
proofkin peers allow <bob-ticket> --profile alice --delegate --tasks-per-hour 10

# start both; they find each other by key, no IPs or --peer needed
proofkin --name alice --providers copilot --serve        # machine A
proofkin --name bob                                      # machine B
```

Then on Bob's agent: `/delegate copilot@alice <prompt>`. It runs in Alice's shared
`.proofkin-data` folder, read-only; see [Shared folders](security-model.md#shared-folders) to share a repository.

A ticket (`p2pa1...`) contains the endpoint id, a suggested name and known addresses. A
bare endpoint id works too (add `--name`). A running agent prints its ticket at startup and
with `/ticket`.

| Peers command | Description |
| --- | --- |
| `proofkin peers id --profile P` | Show P's endpoint id and ticket |
| `proofkin peers allow <ticket-or-id> --profile P [--name N] [--other-person\|--no-other-person] [--own\|--not-own] [--delegate [--access LEVEL [--allow-shell]] [--share data,FOLDER]] [--tasks-per-hour N] [--m365 LABELS\|off [--m365-tools]] [--github LOGIN\|--no-github] [--agents NAMES\|--no-agents]` | Allowlist a peer (re-run to change its rights). `--other-person` marks it as another person's machine, which gets [least privilege by default](#another-persons-peers) and needs `--allow-shell` for `--access full`; `--no-other-person` marks it as one of yours; without either the mark is kept. `--own` marks it as [one of your own](#your-own-peers), `--not-own` takes that mark back. `--tasks-per-hour` is its [hourly limit](#hourly-limit): 60 by default for one marked as your own, 5 for another person's, 20 otherwise. A running agent takes the change from the peer's next task, or the command says it waits for the agent's restart. `--m365 General,Public,unlabeled` lets it receive Microsoft 365 content with those labels, `--m365-tools` lets its tasks use your Work IQ (read only), `--m365 off` removes the grant; without `--m365` a grant is kept. `--github` sets the login its owner says it has: it is shown, and flagged when it disagrees with the account the peer proves ([Proven GitHub accounts](#proven-github-accounts)); [pull request steps](pull-request-steps.md) ask the proven account to review. Without it a login set before is kept |
| `proofkin share add <name> <folder> --profile P [--access LEVEL] [--worktrees] [--tasks N] [--check NAME=COMMAND ...]`, `share list`, `share tasks <name> <N or any>`, `share checks <name> --ci NAMES`, `share checks <name> --detect [--try] [--yes]`, `share checks <name> --try`, `share remove <name>` | Folders peers' tasks may use ([Shared folders](security-model.md#shared-folders)), with optional per-task git worktrees, task limits and checks ([EDD with agents](evidence-driven-development.md)), the checks their pull requests' CI also runs, the checks their files propose, and trying checks once on the default branch ([Proposed checks](evidence-driven-development.md#proposed-checks-and-try-checks)) |
| `proofkin share reviews <folder\|owner/repo> on\|off --for boss[,carol] [--engine skill:code-review\|skill:<custom>\|agent:<role>\|copilot-review] [--model M] [--approve off\|ask\|auto [--never-approve GLOBS] [--max-lines N] [--per-hour N] [--comment-only] [--confirm-person LOGINS]] --profile P` | Review those peers' pull requests on that repository with your own GitHub account; off by default ([peers that review](pull-request-steps.md)). It says whether the running agent took the change and told its connected peers, or that it applies at the next start, and for each peer named whether it can use these reviews or the step that is missing. `--approve` also approves them, by asking you or automatically on conditions; off by default. `--comment-only` posts the automatic decisions as comments, never approvals; `--confirm-person` confirms `auto` for another person's agent |
| `proofkin share approve-auto [allowed\|forbidden] --profile P` | Allow or forbid this profile's automatic approvals (`--approve auto`), or show whether they are allowed and what forbids them. `forbidden` turns every `auto` into `ask`. An enterprise forbids them with `PROOFKIN_APPROVE_AUTO=forbidden` or a managed settings file ([peers that approve](pull-request-steps.md)) |
| `proofkin peers list --profile P` | List allowlisted peers and their rights, who paused them (owner pauses are live), the GitHub account each proved and when (a typed login that disagrees is flagged), why one is paused until it proves its account again, explicit another-person marks, and ignored peer IDs |
| `proofkin peers control <name> on\|off [--availability] [--limits] --profile P` | Let this peer set P's availability and change its limits within P's ranges, or withdraw that permission (off by default); `--availability` or `--limits` grants only that |
| `proofkin peers pause <name> --profile P` | Ask a controlled peer to pause (**paused at your request**); otherwise privately stop sending it new work from P (**paused by you**) |
| `proofkin peers offline <name> [--now] --profile P` | Put a controlled peer on standby or stop a digital worker; finish accepted work first unless `--now` |
| `proofkin peers online <name> --profile P` | Bring a controlled peer back from standby or pause, or start a digital worker |
| `proofkin peers resume <name> --profile P` | Let P send new work to that peer again if its owner hasn't paused it |
| `proofkin peers ignore <id> --profile P` | Refuse that full endpoint ID without a notice; `peers allow` clears the ignore. A running agent closes its connections within seconds ([Changes beside a running agent](#changes-beside-a-running-agent)) |
| `proofkin peers upgrades <name> on\|off --profile P` | Allow or refuse upgrade requests from this peer (off by default) |
| `proofkin peers own <name-or-id> on\|off --profile P` | Mark that peer as one of your own machines or agents, or take the mark back ([Your own peers](#your-own-peers)): your own peers get your linked repositories' folders without a GitHub check, also one a check suspended ([Linked repositories follow GitHub's permissions](security-model.md#linked-repositories-follow-githubs-permissions)), and your MCP servers, Microsoft 365 grants and automatic approvals without being named or confirmed; on also takes back a mark that it is another person's. A running agent uses it within seconds, as after the web UI's **Change…**, and the command says so: if no agent runs, it applies at the next start, and if the running one doesn't confirm it, once you restart it |
| `proofkin peers machine-readings <name> on\|off --profile P` | Share this machine's processor, memory and disk readings and their last hour with another person's peer, or stop (off by default; your own peers always get them). Without them it gets only free task slots and whether there's room ([Another person's peers](#another-persons-peers)). A running agent uses it within seconds, as after the web UI's **Change…** ([Changes beside a running agent](#changes-beside-a-running-agent)) |
| `proofkin peers upgrade <name> --profile P` | Ask a connected older peer to install this agent's exact version |
| `proofkin peers github <name-or-id> <login>\|--off --profile P` | Set (or forget) the GitHub login an allowlisted peer's owner says it has, without changing its rights. It is only shown: pull request steps ask the account the peer proves. A running agent uses it within seconds ([Changes beside a running agent](#changes-beside-a-running-agent)) |
| `proofkin peers verify <name-or-id> --profile P` | Check that peer's GitHub account now through the running agent: a connected peer proves it again; for one that isn't connected, GitHub is asked whether it still finds the account it proved |
| `proofkin peers mine [--add ACCOUNT] [--remove ACCOUNT] --profile P` | List or change your own GitHub accounts (`LOGIN` on github.com or `HOST/LOGIN`; a personal and an enterprise one, say): a peer that proves one of them is your own machine |
| `proofkin github signing-key [--add] --profile P` | Show the SSH signing key P's agent proves its GitHub account with (made on first use); `--add` registers it to the account as a signing key (needs `proofkin github grant admin:ssh_signing_key`) |
| `proofkin peers usage --profile P` | Show what each peer's tasks used of P's model accounts today, this month and in the last 7 days (tasks, tokens, premium requests, cost and time), with its caps ([usage and caps](#peer-usage)) |
| `proofkin peers caps <name-or-id> [--tasks-per-day N] [--tasks-per-month N] [--tokens-per-day N] [--tokens-per-month N] [--requests-per-day N] [--requests-per-month N] [--off] --profile P` | Show a peer's caps, set them (they replace its caps; 0 refuses all its tasks) or remove them with `--off`. A running agent applies them to the peer's next task; past a cap, its new tasks are refused and you are told |
| `proofkin peers remove <name-or-id> --profile P` | Remove a peer. A running agent closes its connections within seconds, and the tasks it gave the peer stop ([Changes beside a running agent](#changes-beside-a-running-agent)) |
| `proofkin peers revoke <name-or-id> --profile P` | Drop a peer at once and tell it: its key is ignored from then on, its connections close, and its owner's feed says P dropped it. If the running agent doesn't answer, the command says to restart it |
| `proofkin peers rotate-key [--grace 24h] --profile P` | Replace P's identity key: each allowlisted peer moves its trust, with its grants, to the new key, and the old key works there until the grace period ends ([Rotating and revoking keys](#rotating-and-revoking-keys)) |
| `proofkin peers recovery-key --out FILE --profile P` | Make P's recovery key, once, when you set P up; keep the file offline |
| `proofkin peers revoke-key --recovery-key FILE [--profile P] <ticket-or-id>...` | Revoke the key that recovery key recovers on each named peer, from any machine with the file; `--profile` reaches them through P's own relays and lookup |
| `proofkin invite [NAME] --profile P [--share FOLDER[=OWNER/REPO]] [--check NAME=COMMAND] [--model MODEL] [--effort LEVEL] [--expires TIME]` | Make a single-use invite and print its `proofkin join` command |
| `proofkin invite --list --profile P` | Show invite names, status, and expiry, not their codes |
| `proofkin invite --revoke NAME --profile P` | Take back an invite without removing a peer that already joined |
| `proofkin join <CODE> [--profile NAME] [--yes] [--start]` | Review a machine invite, set up a worker, and optionally start it |

### Changes beside a running agent

`peers own`, `machine-readings`, `github`, `ignore` and `remove` change P's saved
allowlist, and then leave P's running agent a request that names the peer. The agent reads the
peer's saved entry and uses it, so its next save keeps the change
([#4420](https://github.com/mcbelton/proofkin/issues/4420)). So does `peers allow`, in its own
words. Each of the others says what came of it:

- *The running agent uses it now*: nothing is left to do.
- *No agent is running*: the change applies when the agent next starts.
- *The running agent didn't confirm that it uses the change*: it is saved, but the agent may
  still use what it had. Restart it. An agent from before this does so for a peer you removed or
  ignored, so restart it before you count on that.

**LAN or VPN without internet services:** `--network local --listen <IP:PORT>` uses direct
IP connections only (no relays, no DNS lookup); exchange tickets from running agents
(`/ticket`), since they contain the IP addresses. The allowlist works the same.

Internet mode uses the public relay and DNS lookup services run by n0 (iroh's maintainers)
for connection setup. They see endpoint ids and IP addresses, never message contents. To
keep those on your own servers, run iroh's relay and lookup yourself and name them with
`proofkin network set` ([Enterprise networks and GitHub policies](#enterprise-networks-and-github-policies)):
the profile's agents then never contact n0's services.

## Enterprise networks and GitHub policies

Enterprise networks often don't allow endpoint ids and addresses to reach a third party,
and enterprise GitHub adds refusals of its own. Proofkin handles both.

**Self-hosted relays and lookup.** Run [`iroh-relay`](https://github.com/n0-computer/iroh/tree/main/iroh-relay)
and [`iroh-dns-server`](https://github.com/n0-computer/iroh/tree/main/iroh-dns-server) on
your network, then name them in each profile, on every machine:

```powershell
proofkin network set --profile alice --relay https://relay.corp.example `
    --lookup https://dns.corp.example/pkarr --lookup-domain dns.corp.example
proofkin network show --profile alice    # self-hosted: relays https://relay.corp.example; lookup ...
proofkin network clear --profile alice   # back to n0's public relays and lookup
```

- `--relay` (repeatable) is a relay server's URL. Agents fall back to it when a direct
  connection fails. With no relay, peers connect directly only.
- `--lookup` is the lookup service's pkarr URL. Agents publish their addresses there (direct
  addresses too, since the server is yours) and look peers up by endpoint id.
- `--lookup-domain` is the lookup service's DNS domain. Peers are also looked up with DNS
  queries for `_iroh.<id>.<domain>`. With no lookup at all, peers are reached at the
  addresses in their tickets.
- Once a profile names any of them, its agents use only those: no n0 relay, lookup server
  or DNS name (`*.iroh.link`, `*.n0.computer`) is contacted. Without them, internet mode
  works as before.
- They apply in internet mode. `--network local` stays direct-only.
- A digital worker without its own uses its owner's. Restart the agent to apply a change.
- `proofkin join` uses the joining profile's settings, so run `proofkin network set` for it
  first. So do `proofkin peers rotate-key` and `peers revoke`; `peers revoke-key` uses those
  of the profile its `--profile` names. `proofkin doctor --profile P` prints the
  `network services` line and checks that the profile's relay is reachable.

The test `lib::network::an_agent_with_self_hosted_relays_and_lookup_uses_them_and_never_n0s`
gives an agent a fake relay, a fake lookup service and a DNS resolver that records every
name. It dials a peer by endpoint id only, and checks that the relay and lookup were asked
and that no n0 name was looked up.
`lib::network::without_self_hosted_services_an_agent_looks_up_n0s_relays_and_lookup` checks
that a profile without them still uses n0's services.
`lib::network::self_hosted_services_must_be_web_urls_and_a_dns_domain` checks that a relay
or lookup that isn't an http(s) URL, or a domain that isn't a DNS name, is refused (claim
NET-10).

**GitHub policies.** With `--profile`, `proofkin doctor` asks GitHub about each linked
repository with the profile's account. Each result says in words what it found and what to
do:

| GitHub's answer | What doctor says to do |
| --- | --- |
| The account can push | Nothing (`OK`) |
| SAML single sign-on: the token isn't authorized for the organization | Open GitHub's authorization link (from its `X-GitHub-SSO` answer), signed in as the account, and authorize the token |
| IP allow list: this machine's address isn't on it | Run the agent on a network it allows (e.g. over the VPN), or ask an owner to add the address |
| Conditional access: the identity provider refuses this address | Run the agent on a network the policy allows, or ask your identity administrators |
| Enterprise boundary: an Enterprise Managed User (login `handle_shortcode`) and a repository outside its enterprise (a public one) | Link a repository inside the enterprise, or sign the profile in with an account that may contribute there |
| Read access only, no access (404), or a token GitHub refuses (401) | Ask for write access, check the linked name, or sign in again |

```text
  MISS github shop (SAML single sign-on) GitHub refused: the acme organization requires SAML single sign-on, and this account's token isn't authorized for it. Open https://github.com/orgs/acme/sso?authorization_request=… signed in as the account, authorize the token, then try again
```

- **Peers.** A serving agent asks GitHub the same about its shared folders' linked
  repositories, at start and every hour, and tells its peers. The boss's **Peers** list
  shows a warning chip for each refused folder in those words. A check that failed for a
  moment (GitHub, or the network to it: a TLS handshake timeout, a connection reset, no
  answer, HTTP 502, 503 or 504) is made again by itself, three minutes later or as soon as a
  peer connects, so its chip says when (*app: GitHub answered: … TLS handshake timeout;
  checking again at 9:30 PM*) instead of asking for `proofkin doctor`, which a refusal for
  signing in, a permission or a policy still asks for.
- **Pushes, pull requests and merges.** When GitHub refuses one for any of these policies,
  the error says the same words instead of GitHub's raw answer. A push isn't retried, since
  waiting doesn't help.

The tests:

- `lib::setup::doctor_says_sso_ip_allow_list_and_enterprise_boundary_refusals_of_linked_repositories`
  and `lib::github_policy::repository_checks_say_sso_ip_allow_list_and_enterprise_boundary_refusals_in_words`
  check doctor's words with fake GitHub answers.
- `github::a_push_refused_for_sso_ip_allow_list_or_enterprise_boundary_says_what_to_do`
  checks a push GitHub refuses.
- `lib::github_policy::git_graphql_and_merge_refusals_are_said_in_words` checks merges and
  API answers.
- `ui::a_peer_whose_repository_github_refuses_shows_what_to_do_in_a_warning_chip` checks
  the Peers list, and
  `ui::a_peers_github_check_that_failed_for_a_moment_says_when_its_agent_checks_again` its
  chips for a check that failed for a moment.

The enterprise-boundary and conditional-access refusals are recognized by their wording
("Enterprise Managed User", "outside … enterprise", "conditional access"). GitHub doesn't
document an exact text for them.

**GitHub event subscriptions.** With `--profile`, `proofkin doctor` also has an `events` row
for each linked repository, and for each other one the running agent's parts hold (#2522). The
running agent keeps its subscriptions in the profile's `github-events.json`; doctor reads them
only while that same agent process runs. The boss holds one forward for each repository and
relays the events a worker's step needs over the peer channel
([#2803](https://github.com/mcbelton/proofkin/issues/2803), [GitHub events](github-events.md)),
and a row says `listening` only once the forward has printed its ready line (30 seconds to do
so, else the row says it looks instead; a late line counts from then). A repository whose subscription isn't running is
checked here: whether gh has its webhook extension, and whether the repository's account is an
admin of it, as `gh webhook forward` needs.

| The row says | Mark | What to do |
| --- | --- | --- |
| `listening since 2026-12-15 12:00:00 UTC; heard check_suite 3, pull_request 1` | `OK` | Nothing |
| `looks every 60 s instead: gh has no webhook extension; run: gh extension install cli/gh-webhook` | `MISS` | Run that command |
| `looks every 60 s instead: the repository's account may not manage its webhooks (…)` | `MISS` | Ask an admin of the repository to make its account an admin, or connect it with one |
| `looks every 60 s instead: gh webhook forward works only on github.com, not GitHub Enterprise` (GHE.com), or `it's on Azure Repos, …` | `OK` | Nothing: its parts look instead |
| `looks every 60 s instead: its subscription hasn't started (…)`: no part needs it now, or the agent isn't running | `OK` | Nothing: it listens once a plan, a follow or the Inbox needs it |
| `looks every 60 s instead: its subscription ended, and it connects again soon (…)` | `OK` | Nothing: it reconnects by itself |
| `looks every 60 s instead: its subscription started but isn't forwarding events yet (…)`: gh hasn't printed its ready line within 30 s | `OK` | Nothing: it listens from the moment gh says it forwards |
| `looks every 60 s instead: another agent holds this repository's webhook forward, and GitHub allows only one; it tries again every 10 minutes (…)`: `Hook already exists` | `OK` | Nothing, or stop the other agent's forward if this one should listen: it tries again about every 10 minutes, give or take 30 s, never a day later |
| `the boss holds this repository's webhook forward and sends this agent's pull request steps their events; …` (on a worker) | `OK` | Nothing: the boss's forward listens for its steps |

`GET /api/plans/github-events` gives the same, from the agent's own subscriptions, and
Settings' GitHub events card reads it as `events` on `GET /api/repo-accounts` (a list of the
same rows):
`{"repos": [{"repo": "github.com/acme/app", "state": "listening", "since": 1765800000,
"heard": {"check_suite": 3}, "holders": 1, "reconnects": 1}, {"repo": "github.com/acme/lib",
"state": "looking", "why": "no_extension", "says": "gh has no webhook extension", "fix": "gh
extension install cli/gh-webhook", "holders": 1, "reconnects": 0}]}`. `why` is one of
`no_extension`, `no_right`, `ghe_com`, `azure_repos`, `disconnected`, `not_started`,
`not_ready` (gh hasn't said it forwards within 30 s, or its daily renewal's new forward
hasn't yet), `held_elsewhere` (another agent holds
the repository's forward) or `relayed` (the boss holds it and sends this worker's pull request
steps their events: its hello says `"relays_events": true`, and it sends a step's events and
whether its forward listens as `pull_events` messages,
[#2803](https://github.com/mcbelton/proofkin/issues/2803)); `since` is
in seconds since 1970. When another agent holds the forward (`Hook already exists`), the row is
`looking` with that as its `says`.

The tests: `lib::setup::doctor_shows_each_linked_repositorys_event_subscription_or_why_it_looks`
checks doctor's row in each state,
`lib::github_events::shown::doctor_reads_the_subscriptions_only_the_running_agents_process_kept`
that doctor reads only the running agent's, and
`lib::ui::settings::the_github_events_setting_shows_each_repositorys_subscription` the route.

## Proven GitHub accounts

A peer's name is your alias for its key, and a GitHub login typed for it is only what its
owner says. So peers **prove** which GitHub account (host and login) their owner signs in
with, and only proven accounts are used, but for
[reviews by your own peers](#reviews-by-your-own-peers).

```powershell
proofkin github signing-key --add --profile alice   # once: register alice's agent's signing key
proofkin peers mine --add octocat --add mycorp.ghe.com/octocat_corp --profile alice
proofkin peers verify bob --profile alice           # check bob's account now
```

- **How.** When two agents connect, each sends the other a challenge. The other signs a text
  naming both endpoint IDs, the challenge's nonce, the time and its account, with an SSH
  signing key its owner registered to the account (`proofkin github signing-key`, kept in
  the profile's secret store). The agent that asked fetches the account's signing keys from
  GitHub (`GET /users/{login}/ssh_signing_keys`) and checks the signature, and asks GitHub
  whether it still finds the account and whether it is suspended. No token is sent to the
  peer: each agent asks GitHub with its own sign-in if that is on the account's host, else,
  on a GHE.com or GitHub Enterprise Server host, with the account of a repository
  [connected](repository-accounts.md) there, whose token goes only to that host. GHE.com
  answers no call without one, so a peer's account there stays unproven until you sign in or
  connect a repository there. On an Enterprise Server host where you have neither, nor one of
  your own accounts, a proof is refused. The proof holds only for that pair of endpoint
  IDs and for 5 minutes, so it can't be replayed to a third agent or kept for later.
  Enterprise Managed Users, who can't create public content, can register signing keys.
- **Shown apart.** `peers list`, the web UI's **Allowlist** and `/api/state` (`proven`:
  host, login and `proven_ms`) show the proven account apart from the typed one. A typed
  login that disagrees is flagged (`github_flagged`) and not used.
- **Only proven accounts are used.** Pull request steps ask a peer to approve, or another
  person's peer to review, for its sign-offs or `reviewers=`, only with the account it proved
  (at your own account's host when you're signed in to GitHub); the plan check says who
  hasn't proven one. A peer that reviews or approves pull requests for you
  ([peers that review](pull-request-steps.md)) does so
  only as the account it proved at the repository's host: an offer made as another login
  isn't used. The step's card says why, for a peer the boss would have asked to review.
- <a id="reviews-by-your-own-peers"></a>**Reviews by your own peers.** For reviews only, a peer that your own records say is yours
  needs no proof to review as one of your own GitHub accounts on the pull request's host: a
  digital worker you run, or a peer you marked with `proofkin peers own NAME on`. Your accounts
  are the one your profile signs in with, those `proofkin peers mine` lists, and those `gh`
  signed in that you [connected](repository-accounts.md) a repository to. With any other account
  it proves it first. So does another person's peer, even when it names your account. Approvals
  always take a proven account. In `/api/state`, each peer's `review_offers` lists the
  repositories it offers to review as `{repo, usable, missing}`: `missing` says why your agent
  doesn't use the offer and the step to take, and is empty when `usable` is true. The peer is
  told the same of its own offer, but never about your accounts or your other peers. So only
  your own peers hear that you have no account on the repository's host, or that a work
  repository stays off their machine. (Claims
  `PEER-REVIEW-OWN-ACCOUNT-4770` and `PEER-REVIEW-STANDING-4770` in
  [evidence/claims/4770-own-worker-reviews.json](../evidence/claims/4770-own-worker-reviews.json),
  and `PEER-REVIEW-STANDING-SAID-4770` in
  [evidence/claims/4770-review-standing-said.json](../evidence/claims/4770-review-standing-said.json).)
- **Your own accounts.** A peer that proves the GitHub account your profile signs in with, or
  one `proofkin peers mine` lists as yours, is [your own](#your-own-peers) unless you marked
  it as another person's (`owners_own` in `/api/state`, **yours** on the allowlist).
- **Checked again.** A peer proves its account again on every reconnect and every day while
  connected; for a peer that isn't connected, GitHub is asked every day whether it still
  finds the account. When GitHub no longer finds the account, reports it suspended, or the
  proof fails (or a peer that proved an account sends none, or one by a key that isn't
  registered on GitHub), the peer is **paused until it
  proves its account again**: it gets no tasks, shared folders, Microsoft 365 content,
  factory agents, reviews, approvals, control or upgrades, though it can still connect and
  chat. The reason goes to the feed and the audit log. Its grants are kept: **Change…** and
  `peers allow` still edit them, and it gets them back when it proves its account again
  (`peers resume` can't end this pause). A peer whose owner set up no signing key, or made one
  and never registered it, proves no account, and nothing changes for it
  ([#4823](https://github.com/mcbelton/proofkin/issues/4823)); nor does it when GitHub can't be
  reached.

The claim `PEER-ACCOUNT-PROOF-1204` in
[evidence/claims/1204-peer-accounts.json](../evidence/claims/1204-peer-accounts.json) names the
tests: `lib::account_proof::a_proof_for_the_pair_is_accepted`,
`lib::account_proof::a_proof_for_another_endpoint_an_expired_one_or_one_not_made_by_the_account_is_refused`,
`lib::account_proof::an_account_github_no_longer_finds_or_reports_suspended_is_refused`,
`lib::account_proof::signatures_are_ssh_signatures_as_ssh_keygen_makes_them`,
`lib::plan::pull_requests::a_typed_github_that_disagrees_with_the_proof_is_flagged_and_not_asked_to_review`,
`lib::trust::a_peer_proven_as_one_of_the_owners_accounts_counts_as_the_owners_own`,
`lib::trust::a_peer_reviews_and_approves_only_as_the_account_it_proved`,
`lib::trust::a_held_peer_has_no_grants_until_released_and_keeps_its_owners_edits_meanwhile`,
`lib::trust::github_accounts_parse_only_plain_hosts_and_logins`,
`lib::agent::peer_accounts::a_suspended_or_missing_account_pauses_the_peer_and_stops_its_shares`,
`lib::agent::peer_accounts::a_peer_that_no_longer_proves_the_account_it_proved_is_paused`.
Accounts on a connected repository's host:
`lib::agent::peer_accounts::a_peer_proves_its_account_on_a_connected_repositorys_enterprise_server` and
`pull_reviews::a_boss_on_another_host_proves_and_asks_peers_with_the_repositorys_connected_account`.

## Add a worker on another machine

On the boss, start the agent and run:

```powershell
proofkin invite laptop --profile boss --share shop=acme/shop --check 'test=npm test' --expires 24h
```

Send the printed `proofkin join` command privately to the new machine. Each `--share` names
an empty folder to create there, or a repository to clone if you give `=OWNER/REPO`.
Each `--check NAME=COMMAND` is for all invited folders. `--model` and `--effort` set the
worker's defaults. Without a name, Proofkin generates one. Invites normally last 24 hours;
the limit is 7 days. For a boss using `--network local`, issue the invite after the boss
starts so it has its address.

If the checks use Rust, install rustup and prepare the toolchain before joining:

```powershell
rustup toolchain install stable --profile minimal -c clippy -c rustfmt --no-self-update
```

For other stacks, install what the checks run: Node.js and the package manager, Python, Go,
the .NET SDK or a JDK. After joining, `proofkin doctor --profile <name>` names each one that is
missing or older than the repository asks for, and how to get it
([Other stacks' tools](lifecycle.md#other-stacks-tools)).

On the worker, install Git and sign a fresh profile in to a provider. For repositories,
install the GitHub CLI and sign in. For example, to use Copilot:

```powershell
gh auth login
proofkin auth login copilot --profile laptop --gh-user YOUR-LOGIN
proofkin join <CODE>
```

The invite's name is the default profile; pass `--profile NAME` to use a different local
profile. Sign in that profile first. Join uses the first provider signed in on it (Copilot,
Claude, then Codex). For repositories it uses the profile's GitHub account if set, or the
active GitHub CLI account on github.com. The worker uses its own accounts, not the boss's.

Join shows the boss's name and endpoint id, folders, and check commands, then asks before
setting up anything. Continue only if you trust the boss and the commands. After you agree,
join runs `--version` on the first word of each check command and shows the version beside
the command. Each probe has 10 seconds. An unclear program, such as a quoted command or
a shell builtin, is shown as *not checked* and doesn't stop join. For `cargo <subcommand>`,
join also runs `cargo <subcommand> --version` and tells you how to add missing `clippy` or
`rustfmt` components. `--yes` skips the prompt, not the review or prerequisite checks.

If a check program can't run `--version` successfully within 10 seconds, join lists it with
the checks that need it. If a required tool or sign-in is missing, no worker setup is saved.
Repositories are linked like `proofkin repo link`, with a worktree per editing task and pull
request steps enabled. Each invited folder gets the listed checks and allows one editing task
at a time. A [work repository](work-repositories.md#what-makes-a-repository-a-work-repository)
is linked only on a [company-managed machine](#company-managed-machines-and-work-repositories):
join refuses one before it sets anything up, saying so (run `proofkin agent device managed
--profile NAME` first when the machine is managed and its agent can't tell). The invite says
which of its repositories the boss's accounts make work ones, as the joining profile marks no
account of its own.

The boss admits the worker for chat only. Once the boss accepts, the worker allows the
boss to delegate tasks with full access in the invited folders only. Join prints the start
command, or starts the worker in the terminal if you pass `--start`. If the boss refuses or
can't be reached after preparation, the local setup can remain, but the boss gets no access.
If join fails or is interrupted while setting up a folder, run the same `proofkin join`
command again after fixing any problem. Join clears what it made for the unfinished folder,
keeps the prepared folders, and finishes the rest. If the boss didn't answer, retry once the
boss is online.
On retry, join fast-forwards the prepared clones when it can, as before a task.
The profile must still have no peers and only those folders, at their original paths. A different
invite can't reuse that setup.

**Where the worker's builds run.** `proofkin doctor --profile <name>` also checks the profile's
work folders (its worktrees, clones and toolchain caches) for the worker's OS, and
`proofkin setup work-drive --profile <name>` moves them where builds run fast: onto a Dev Drive
on Windows, off `/mnt/` in WSL, out of Spotlight and Time Machine on macOS ([what doctor
says](doctor-work-folders.md), [work drive](work-drive.md)). Run the setup once
`proofkin join` has finished and before the worker starts: it refuses while the profile's agent
runs, so not with `--start`. A script that joins workers, such as the kit's `join-worker.ps1`,
is the place to offer it ([from a worker's join
script](work-drive.md#from-a-workers-join-script)). A worker whose agent runs in WSL is
counted with its Windows host's agents ([WSL and its host](wsl-host.md)).

In the boss's web UI, use **Allowlist → Invite a machine…** to create an invite, copy
its one-time join command, or revoke an open invite under **Open invites**.
The boss's activity feed reports the join or refusal. Run `proofkin invite --list --profile boss`
to see status, or `proofkin invite --revoke laptop --profile boss` to cancel an unused invite.
Revoking a used invite doesn't change either allowlist. To stop the boss from delegating
work, remove the boss from the worker's allowlist.

## Your own peers

One rule says whether a peer is **your own** or another person's (#1325). Linked
repositories' folders, MCP servers, Microsoft 365 content, automatic approvals, the plans
your model writes, whose plans' priority jumps your agent's queue ([plan
priority](plans.md#plan-priority)) and the [sharing scopes](knowledge-sharing.md) of your
knowledge all follow it. A peer is your own when:

- it is one of your digital workers, or, on a digital worker, the agent it works for;
- you marked it as yours: `proofkin peers own <peer> on --profile P`, `peers allow ... --own`,
  or ticking **This is one of my own machines or agents** in its **Change…**. `proofkin join`
  marks the boss a machine invite set the profile up for;
- it [proved](#proven-github-accounts) one of your GitHub accounts (the one your profile signs
  in to GitHub with, or one `proofkin peers mine` lists), unless it is paused until it proves
  its account again.

A peer you mark as [another person's](#another-persons-peers) never is, whatever it proved.
A GitHub login typed for a peer (`peers github`, `--github`) makes no peer yours: it is only
shown, and flagged when it disagrees with the proof. Every other peer is another person's.

**After the upgrade.** Before #1325, a peer whose typed login was yours counted as your own for
MCP servers, Microsoft 365 and approvals, and v0.55.1's `proofkin join` kept its boss in a list
of its own. Once, when the agent starts, each peer typed with your login, and the boss in that
list, is marked as your own, unless you marked it as another person's, so nothing that worked
stops. The feed names them: `A GitHub login typed for a peer no longer makes it your own: ...
are now marked as your own: desk. If one is another person's, take that back: proofkin peers
own NAME off --profile P`. A login typed later marks no peer.

`lib::repo_access::one_rule_says_whether_a_peer_is_the_owners_own_for_folders_mcp_m365_and_approvals`
checks that a peer that proved your account is your own for all four, and that a peer with
only your login typed, or one marked as another person's, isn't.
`lib::trust::the_one_time_migration_marks_typed_owner_logins_and_joined_bosses_as_own_and_names_them`
and `lib::trust::the_profiles_own_marks_migration_runs_once_and_returns_the_feed_item` check
the migration (claim OWN-PEERS-1325).
`lib::trust::a_peer_that_proved_the_profiles_own_account_is_the_owners_own` checks that a peer
that proved the account your profile signs in with is your own with no account listed by
`peers mine`, but not while it is paused until it proves it again (claim
OWN-PEERS-PROVEN-ACCOUNT-1325).

## Another person's peers

Mark a peer that is another person's machine, not one of yours, with `--other-person`
(`proofkin peers allow <ticket> --profile P --delegate --other-person`), or tick **This is
another person's machine** when you add or change it in the web UI's Allowlist. A new entry
for another person's peer starts with least privilege. Your own peers keep the defaults
they always had, but for a higher [hourly limit](#hourly-limit):

| | Your own peer | Another person's peer |
| --- | --- | --- |
| Access of its tasks (`--access`) | `read-only` | `workspace-write`: may edit files, not run shell commands |
| Tasks an hour (`--tasks-per-hour`) | 60 when marked as yours (`--own`), else 20 | 5 |
| Upgrades (`peers upgrades`) | off | off |
| Availability and limits (`peers control`) | off | off |
| This machine's readings (`peers machine-readings`) | sent | not sent: only free task slots and whether there's room |

Change any of them as for other peers. Each Allowlist entry's `origins` in `/api/state` says,
for its tasks an hour, access, folders, upgrades and control, whether it is the default for
its kind of peer (this table's, with `data` as its folder; `read-only` access for a peer that
may not delegate) or set for that peer and modified, with the default (`fallback`) its Reset
gives it: `POST /api/trust/{id}/reset` with `{"setting": "tasks_per_hour"}` (or `access`,
`shares`, `can_upgrade`, `can_control`) gives that one grant its default and leaves the others
(#2622). The web UI's Allowlist lists each grant in the peer's **Details** with where it comes
from (**Default:** or **Set for this peer**, then **Modified** with its own **Reset**), and
shows the modified ones on its row too, each with its **Reset**; a Reset that
gives the peer more than you set, such as more tasks an hour, asks first.
`full` access lets a peer's tasks run shell commands
on your machine (in [the shell sandbox](security-model.md#the-shell-sandbox-full), with no network), so for
another person's peer it needs an explicit choice: `--access full --allow-shell`, or ticking
**Let another person's tasks run shell commands on this machine** in the dialog. Without it,
`peers allow` and the web UI refuse and change nothing. Allowing the peer again keeps its
mark; `--no-other-person`, or unticking the box, makes it one of yours. `peers list` and the
Allowlist show **another person's** on such a peer.

`lib::trust::a_new_entry_for_another_persons_peer_gets_least_privilege_defaults` checks both
columns' defaults, and
`ui::another_persons_peer_gets_least_privilege_and_full_access_only_by_explicit_choice` that
the web UI refuses full access for another person's peer without the choice (claim
SEC-PEERS-1).

**Machine readings by choice.** An agent sends its [machine's readings](accounts-and-profiles.md#machine-telemetry)
to your own peers: processor use, memory, disks and the work running there, with their last
hour, and which [tools its models' shell](lifecycle.md#a-windows-worker-and-its-shell) has.
Processor use over time can show when someone is at the machine, so another person's
peer gets only what scheduling needs: this agent's free task slots, whether there's room
for a task now and, on Windows, whether it has the PowerShell 7 that Copilot's shell needs (or
is bringing it) and what helps, which a task it refuses for that says too. Room means a slot is
free past the tasks waiting, and by its last reading the
machine is neither short of memory or disk nor at its task budget. Its boss places work by
that room. On the boss, the peer's card under **Connected peers** says whether it has room
now, and the machines' notes, like `proofkin machines`, say *machine readings not shared with
this agent: it sends only its free slots and whether it has room*. To share them with one
such peer, tick **Share this machine's readings with it** when you add or change it in the
Allowlist (it applies at once). Or run
`proofkin peers machine-readings carol on --profile P`, which a running agent uses within
seconds; `off` stops. `peers list` says *gets this machine's readings* on such a peer, and
its **Details** on the Allowlist say **Gets this machine's readings**. Allowing the peer
again, or a key rotation,
keeps the choice; removing the peer forgets it. Your machine limits go with the readings:
another person's boss that may change them (`peers control`) shows them, and the ranges you
allow, in **Machine limits…** only once you share the readings with it.

`agents::another_persons_boss_gets_slots_and_room_but_no_machine_history_unless_opted_in`
connects a worker to another person's boss. The boss gets slots and room but no machine or
history, and `proofkin machines` says why, until the worker's owner opts it in; then it gets
both. `lib::agent::slots::a_load_without_the_machine_says_its_slots_and_whether_there_is_room`,
`lib::capacity::a_peer_withholding_its_machine_has_room_by_what_it_says` and
`lib::plan::forecast::a_member_withholding_its_machine_readings_is_placed_by_its_room` check what such a
peer sends and how the boss places work by it.
`lib::trust::machine_readings_go_to_own_peers_and_to_another_persons_only_once_opted_in` and
`lib::trust::a_rotated_key_keeps_the_machine_readings_choice` check the default and that the
choice is kept (claim MACHINE-READINGS-1).

## Company-managed machines and work repositories

A member's hello tells its bosses whether its machine is **company-managed**, and which
Microsoft Dev Box it is ([#2311](https://github.com/mcbelton/proofkin/issues/2311),
[#886](https://github.com/mcbelton/proofkin/issues/886)). **Work repositories** and Microsoft 365
content stay on managed machines; personal and open-source work goes to every member as before,
with no setting needed. [docs/work-repositories.md](work-repositories.md) has the whole
rule; this is what to know and what to run.

- **The agent finds out as it starts.** On Windows it reads `dsregcmd /status`: the machine is
  managed when it is Entra joined, domain joined or enrolled in mobile device management (MDM,
  as the MDM enrollments Windows keeps list it), and personal when it is none of those. One only
  Entra *registered* (a work account added to it) and not enrolled is unknown, as `dsregcmd`
  names the tenant's MDM whether it enrolled the machine or not. On macOS it reads `profiles
  status -type enrollment`: managed when it is
  enrolled in MDM. Elsewhere, or when the command fails or says nothing it can read, the machine
  is **unknown**, which counts as not managed for work that stays on managed machines. So a
  Linux machine, even a company's, is unknown until its owner says what it is.
- **Its owner can say, and what they say wins over detection.** `proofkin agent device
  managed|personal --profile P` sets it, `proofkin agent device --profile P` shows what the
  agent tells and how it knows, and `--clear` goes back to what the agent finds out. A Dev Box
  doesn't say on the machine which one it is, so its owner names it: `proofkin agent devbox
  --dev-center NAME --project NAME --name NAME --profile P` (`--clear` forgets it). Naming it
  lets a boss [wake it](#waking-a-members-dev-box) when work waits for the member, if its owner
  turns that on. A running
  agent tells its bosses when it starts again, and a digital worker goes by its owner's settings
  where it sets none.
- **What the boss learns.** Every boss learns whether the machine is managed or personal, and
  how the member knows it (found on the machine, or set by its owner). Only a boss that gets the
  machine's readings learns the Dev Box: your own bosses always, another person's once you share
  them (`proofkin peers machine-readings`). The boss keeps it in its allowlist, so it knows while
  the member is offline. A member on an older release tells neither, so it is unknown, with no
  Dev Box, until it upgrades.
- **Where it shows.** A peer's card under **Connected peers** says in its **Details** whether its
  machine is company-managed, personal or not known to be managed, how that is known, and its Dev
  Box (`device` and `devbox` of each peer in `GET /api/state`). `proofkin doctor` shows the same
  for this machine, for each profile: how it found out (`dsregcmd /status`, `profiles status
  -type enrollment` or your setting) or why it is unknown and the command that sets it, then the
  Dev Box.
- **What stays on managed machines.** A repository connected with a work account is a work
  repository: one on a GitHub Enterprise host such as GHE.com, one on Azure Repos, or one reached
  with a GitHub account you mark as work (`proofkin github work LOGIN --profile P`). Its folder
  is never cloned on a personal or unknown member, `proofkin repo connect <url> --squad S` leaves
  such members out, naming each and why, squad placement skips them (for plan steps and for
  tasks you send to a squad), and the plan check refuses a step pinned to one
  ([Squads and plans](plans.md#squads-and-plans), [Connect a repository](lifecycle.md#connect-a-repository)). So do
  the steps and sign-offs given its steps' results, its pull requests' peer reviews and
  approvals, and tasks you send by hand, which a member that isn't managed also refuses itself
  ([more](work-repositories.md#what-stays-on-managed-members)). Work
  IQ and other Microsoft 365 content never go to one either, with a grant or without: a member
  on such a machine serves its own Work IQ (`mcp=workiq`) to no peer's task
  ([more](work-repositories.md#microsoft-365-content)).

```powershell
proofkin agent device managed --profile devbox2     # a company machine the agent can't read, such as a Linux one
proofkin agent device personal --profile laptop     # your own laptop, though a work account is on it
proofkin agent devbox --dev-center contoso-dc --project proofkin --name devbox2-box-1 --profile devbox2
proofkin github work alice-contoso --profile boss   # the repositories this GitHub account reaches are work
```

Each skip and refusal says why and what to do
([the messages](troubleshooting.md#what-the-messages-mean)); the tests that check them are
listed in [docs/work-repositories.md](work-repositories.md#tests).

## Waking a member's Dev Box

A member that is a Microsoft Dev Box goes away when the Dev Box stops (auto-stop, hibernation or
its owner). The boss can start it again and follow the start until it runs, so work that waits
for the member isn't stuck until someone does it by hand
([#886](https://github.com/mcbelton/proofkin/issues/886)). It is **off by default**, and the
owner of the boss turns it on for each member:

```powershell
proofkin peers devbox-wake belton-devbox on --profile boss
proofkin peers devbox-wake belton-devbox off --profile boss
```

`proofkin peers list` shows *may start its Dev Box* for a member that has it on. It needs the
boss to know which Dev Box the member is: its owner names it on the member
(`proofkin agent devbox`, see [Company-managed machines and work
repositories](#company-managed-machines-and-work-repositories)), and the boss learns it as
there: always from your own members, from another person's only once they share their machine's
readings with you. Until then the command says so, and nothing is started. A member with no Dev
Box is never woken, whatever the setting.

- **What it uses.** **Your** Azure sign-in on the boss's machine, and the pinned [Dev Box MCP
  server](security-model.md#microsoft-dev-box---devbox), which the boss installs on first use and checks before
  each use. It needs Node.js 18 or later and the Dev Box User role on the member's project. If
  node or the sign-in is missing, or the sign-in doesn't have the Dev Box, the wake fails and its
  card says why. The server it runs is its own, not a folder's: tasks never get it from this
  setting. Once waking is on for a member, `proofkin doctor` on the boss checks that install and
  needs the sign-in, as it does for a folder's Dev Box server.
- **When the boss wakes a Dev Box**, only while the member isn't connected:
  - a plan step the member was running waits for it to come back, in its reconnect grace;
  - a plan step pinned to the member waits for it;
  - squad work the member could take is queued on another member or waits at the boss for one,
    and every other member of the squad that could take it is full (no free slot, machine
    budget, queue, hourly limit or folder). Only the members squad placement would put the work
    on count: a personal or unknown member isn't woken for a work repository's steps or
    Microsoft 365 content, and doesn't count as a member that could take them. A squad step
    that fails at once, as no member of its squad is connected, wakes nothing.
- **How it wakes.** It reads the signed-in user's dev boxes, starts the member's only if it
  isn't running, and asks how the start goes every 15 seconds, for up to 30 minutes, until it
  runs or fails. It starts a Dev Box **at most once every 15 minutes**, counted per Dev Box, so
  two members that share one, and every profile and agent on the machine, count together (the
  last starts are kept in `mcp/devbox-starts.json` in Proofkin's own folder). Members that are
  the same Dev Box, as agents of one machine are, share one wake: the steps of each follow it. A
  start that fails isn't tried again before the 15 minutes pass. A member that comes back while
  its Dev Box is being woken has it read again the next time it is away.
- **It never stops, restarts or hibernates a Dev Box.** The waker makes three calls only: the
  read (`devbox_resource` with `operation=read`), the start (`devbox_action` with
  `action=start`) and `get_operation_status`; any other call is refused before it reaches the
  server.
- **The step's card follows the wake.** A step pinned to the member says *belton-devbox is not
  connected; waking belton-devbox's Dev Box `beltoalb` (checking it…)*, then *(starting…)*, then
  *belton-devbox's Dev Box `beltoalb` is running*. A step the member was running says *lost the
  connection to belton-devbox; waking belton-devbox's Dev Box `beltoalb` (starting…); its 900 s
  wait for it to come back starts once it runs*. A squad step queued on a full member adds the
  wake to its placement line (*…; waking belton-devbox's Dev Box `beltoalb` (checking it…)*),
  and one that waits at the boss adds it to its waiting line, which follows the wake as a pinned
  step's does (*waiting: every member of #devs that can run it has a full queue: w1's queue is
  full, 2 of 2; waking belton-devbox's Dev Box `beltoalb` (starting…)*).
  When the start fails, the card says why: *couldn't wake belton-devbox's Dev Box `beltoalb`:
  its start failed: …*, or that it was started less than 15 minutes ago and when it may be
  again, that it wasn't running 30 minutes after it was asked to start, or what is missing (the
  Azure sign-in, Node.js 18 or later).
- **The reconnect grace starts once the Dev Box is running.** The 900 s a step waits for its
  member to come back (15 minutes of awake time, see [a step's reconnect
  grace](#plan-step-reconnect)) doesn't count the time spent waking the Dev Box: it starts when
  the Dev Box runs, and the card says how much is left (*waiting up to 900 s for belton-devbox to
  come back*). If the start fails, that time counts after all, so the grace runs from the drop
  as it does without waking, and the card says how much is left of it.

Waking doesn't change who runs the work: when the Dev Box runs, the member's agent connects
and the step goes on there.

The tests that check it are `devbox_woken_when_step_waits_for_away_member`,
`devbox_woken_when_squad_work_queued_and_others_full`,
`devbox_woken_while_squad_work_waits_and_its_card_says_so`, `devbox_not_woken_when_wake_off`,
`member_without_devbox_never_woken`, `step_card_says_waking_devbox`,
`reconnect_grace_starts_when_devbox_running`, `devbox_shared_by_members_woken_once_for_both`
and `devbox_woken_again_after_its_member_came_back` for the boss, `devbox_wake_off_by_default`,
`devbox_waker_starts_and_follows_until_running`, `devbox_started_at_most_once_per_15_minutes` and
`devbox_waker_never_stops_or_hibernates` for the waker, and
`doctor_checks_the_devbox_wakers_install_and_sign_in` for doctor (claims in
`evidence/claims/886-devbox-wake.json`, `evidence/claims/886-devbox-wait.json` and
`evidence/claims/886-devbox-ui-doctor.json`).

## Unusual delegation

A running agent watches what each peer delegates to it, and warns you when that is well above
the peer's usual, before the peer's `--tasks-per-hour` stops it. The feed says **Unusual
delegation: ...** and the web UI's **Health** panel lists the warning for a day when:

- the peer's tasks in the last hour pass the most it delegated in any earlier hour of the
  last week and reach twice that (at least 10), or the last task its hourly limit allows if
  that comes first; at most once an hour per peer. A peer with a limit of 3 an hour and no
  earlier tasks is warned about with its 3rd task, before its 4th is refused.
- a task uses more access than every earlier task of the peer (at least 3) used, such as
  `full` after `read-only` tasks.

An agent learns each peer's usual in memory: after a restart it learns it again.
`lib::unusual::unusual_delegation_is_warned_about_before_the_limit` and
`agents::unusual_delegation_warns_the_owner_before_the_hourly_limit` check that the warning
comes before the hourly limit refuses the peer (claim SEC-UNUSUAL-1).

## Rotating and revoking keys

A profile's key reaches every peer that allowlists it, within each grant. Three commands
limit what a stolen or misused key can do:

- **Rotate:** `proofkin peers rotate-key --profile boss [--grace 24h]` makes a new identity
  key, and the old key signs a successor statement that names it. Proofkin sends the
  statement to each allowlisted peer at once, and the agent shows it to each peer it dials
  until that peer has answered once since the agent started, so peers that were offline get
  it later. A peer that trusts the old key moves its entry to the new key, with its name,
  grants, shared folders, Microsoft 365 grant, GitHub account, control grant, recovery key
  and whether it is another person's peer, and its feed says so. The GitHub account the old
  key [proved](#proven-github-accounts) goes with it, and so does a pause until it proves its
  account again. The old key keeps working there as the new one until the grace period ends
  (default 24 hours, from `0s` to `30d`); then the peer closes the old key's connections and
  refuses it from then on. A statement the old key didn't sign moves nothing, and nor does one
  for a key the peer never allowlisted; a peer that already allowlisted the new key keeps that
  entry. Restart the agent to connect with the new key (`peers id` shows it). A profile whose
  key comes from `PROOFKIN_IDENTITY_FILE` changes it in that file instead.
- **Revoke with a recovery key:** when you set up a profile, run
  `proofkin peers recovery-key --out boss-recovery.key --profile boss` and move the file,
  readable only by you, to offline storage. A profile makes one recovery key. Once its agent
  (re)starts, its hello tells each peer the recovery key's public half; a peer keeps the
  first one it hears for that key, and moves it with the key on a rotation. If you lose the
  machine, run `proofkin peers revoke-key --recovery-key boss-recovery.key <ticket-or-id>...`
  from any machine that has the file (add `--profile P` to reach the peers through P's own
  relays and lookup, as below). Each named peer that receives the revocation drops
  every key that recovery key recovers, with the old keys that still worked as them, ignores
  them from then on, and says so in its feed. A revocation the recovery key didn't sign is
  refused. Run the command again for peers it couldn't reach.
- **Drop one peer:** `proofkin peers revoke <name> --profile P` takes a peer off P's allowlist
  at once, ignores its key and closes its connections, then tells it, so its owner's feed
  says P dropped it. `peers allow` takes it back.

Successor statements and revocations travel on their own protocol, which any key may use, at
most 10 requests a minute per key: only their signatures decide what they change. `rotate-key`
and `revoke` reach peers through the profile's own relays and lookup when it has them
([Enterprise networks](#enterprise-networks-and-github-policies)), and `revoke-key` through
those of the profile `--profile` names; without them, through n0's public ones.

`lib::trust::rotation_moves_trust_and_grants_to_the_new_key`,
`lib::trust::the_old_key_is_refused_after_the_grace_period` and
`lib::trust::a_successor_statement_not_signed_by_the_old_key_is_refused` check the allowlist;
`agents::a_successor_statement_moves_a_peers_trust_and_grants_to_the_new_key` and
`agents::the_old_keys_connection_closes_when_its_grace_period_ends` check a running peer
(claim SEC-KEYS-1).
`agents::a_revocation_signed_with_the_recovery_key_drops_the_key_on_the_peers_that_receive_it`
and `agents::revoking_a_peer_drops_it_at_once_and_tells_it` check both revocations (claim
SEC-KEYS-2).
