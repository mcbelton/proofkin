# Usual absences

Issue [#1943](https://github.com/mcbelton/proofkin/issues/1943). A machine that sleeps every
night, from about 00:20 to 06:05, drops its peers' connections while it sleeps. A boss that
starts a long step on one of them at 23:30, as at noon, sees it fail when the machine sleeps.
So the boss learns when each peer is usually away and plans around it.

## How absences are learned

- Each agent notes when each peer connects, and each outage: from when it reports the peer
  gone (past the disconnect grace, so a connection that drops and comes straight back isn't
  one) to when the peer connects again. Standby counts: a peer on standby drops its
  connection. A peer on the allowlist that hasn't connected 2 minutes after the agent starts
  is away from that start until it connects.
- It notes too when it is up itself: from when it starts, noting every 5 minutes that it
  still is. Two notes more than 10 minutes apart, as when its machine sleeps, end one time up
  and start another.
- It keeps all of this in its profile's `peer-presence.json` for 21 days. An outage still
  going on when the agent stops goes on when it starts again, until the peer connects.
- With each peer it keeps when it was last connected and the machine it last reported
  ([#4448](https://github.com/mcbelton/proofkin/issues/4448)), as long as the file has the
  peer: see [Offline peers](#offline-peers).
- From the last 14 days (or since it first saw the peer), it counts in ten-minute slots of
  the day, in the boss machine's time zone, the slots it was up for all through: a slot it
  was down for, as while it restarted, counts as neither away nor present, so restarting
  while a peer sleeps doesn't make that night look present. A slot is usually away when the
  peer was away for all of it on at least 3 days, and on at least 70% of the days the agent
  watched it then.
- A run of such slots from 30 minutes to 20 hours long is a usual absence. It starts and ends
  when the outages that cover its first and last slots typically (the median) started and
  ended, to the minute: *away 00:20–06:00 daily*.
- The absences are learned again as the history grows: what a peer did more than 14 days ago
  no longer counts, so a peer that changes its hours gets its new ones within two weeks.

## How a step's expected length is estimated

A step is expected to take half an hour for its model's work, plus the time its checks
(`verify=`) typically take that member in the step's folder: the median of its last five
passing runs, as the boss's evidence runs say. Without such a run there, it takes the longest
another member of the squad typically takes. A step's `timeout=` caps only its model's half
hour, as the time its checks take counts apart from its timeout
([check time and timeouts](check-time.md)): a step with `timeout=20m` whose checks typically
take 25 minutes is expected to take 45.

## Placing a step

A squad step (`#squad` or `#any`) doesn't go to a member when it is expected to outlast the
time before that member's next usual absence, or when that absence has started, if another
member can run it: it goes to that member, even one it has to wait for (queued there behind
its other work), as a run the absence would cut off is worse than a wait. Its card says why:

*on w2: w1 skipped: it is usually away 00:20–06:00 (6 of the last 7 days), which starts in
50 min, and this step should take about 1 h 10 min*

If no other member can run it, it starts as before. A step pinned to a peer (`@peer`) stays
with its peer; while the peer is away it [follows its squad](plans.md#plan-move) after its
grace. Once the member it went to reports its own progress, the step's card in Tasks and on
the plan graph still says why it went there (its card's `placed`, see
[the plan view's data](plan-view-data.md)).

## Waiting for the member that holds a branch

A run the boss resumed by itself waits for the offline member that holds a pull request
step's branch until it has been away for 2 hours. If it left during a usual absence, or up to
2 hours before one, the run waits until half an hour after that absence usually ends, if that
is later. An absence at another time of day doesn't count
([more](pull-request-branch-holder.md#how-long-an-automatic-resume-waits), #4013).

## What the boss keeps of each peer, and where it shows

Besides when a peer was away, `peer-presence.json` keeps the machine it last reported and when
it was last connected ([Offline peers](#offline-peers)). **Settings** › **Peers and allowlist**
shows them ([the layout](web-ui.md)): an offline peer stays under its machine's heading, and
its row says *Offline since* that time. One the boss never saw connect says *Never seen*, under
**Machine not known**. **Sort** by **Last seen** goes by the same time.

## In the Peers pane

A connected peer's card in the Peers pane says when it is usually away after its version:
*Proofkin v0.60.0 · usually away 00:20–06:00 daily*. Its tooltip says on how many of the days
watched, and when the next one starts and ends. Each peer's details under **Settings** ›
**Peers and allowlist** say it too, online or not: *Usually away 00:20–06:00 daily (6 of
the last 7 days)*. A peer with none learned says nothing of it.

The `peers` message the Peers pane reads gives each allowlisted peer in `trusted` a
`usual_absences` list, empty when none is learned. Each has:

| Field | What it is |
| --- | --- |
| `text` | In words: `away 00:20–06:00 daily` |
| `start_minute`, `end_minute` | Its times, in minutes after midnight in the boss machine's time zone; one past midnight ends earlier than it starts |
| `days`, `of` | On how many of the days the boss watched the peer it was away then, and of how many |
| `next_start_ms`, `next_end_ms` | Its next start and end, or the one going on, in Unix milliseconds, for `stamp(...)` |

## Offline peers

Issue [#4448](https://github.com/mcbelton/proofkin/issues/4448). `/api/state` and the `peers`
message give each allowlisted peer in `trusted` two more fields, online or not, which stay the
same when the boss restarts:

| Field | What it is |
| --- | --- |
| `machine_id` | The ID of the machine it last reported, to compare with a connected peer's `machine.id`; `null` if it never reported one |
| `last_connected_ms` | When it was last connected, in Unix milliseconds, for `stamp(...)`: when it went away, or while it is connected, when it connected; `null` if the boss never saw it connect |

The boss saves them when a peer connects, reports another machine or goes away, not on each of
its reports. A few things to know:

- An agent in WSL that joined its Windows host's machine stays on it while the host's agents
  are offline.
- A peer that stops reporting its machine keeps the one it reported last.
- If the boss stopped while the peer was connected, the time is the boss's last note that it
  was up, at most about 5 minutes before it stopped.
- For a peer last seen by an earlier release, the time comes from the outages in
  `peer-presence.json`, where they tell it, and the machine is `null` until it connects again.
