# GitHub events

Issue [#2522](https://github.com/mcbelton/proofkin/issues/2522). Proofkin used to look at GitHub
on a timer: each plan pull request step, Fix main first, the tracker and the Inbox's GitHub
source, each on its own. Now the agent listens to GitHub's events for each repository it
needs, and an event wakes the part it is about at once. Looking stays as the safety net.

## One subscription per repository

The boss keeps one event subscription for each linked github.com repository
(`proofkin repo list`), for itself and all its workers
([#2803](https://github.com/mcbelton/proofkin/issues/2803)). It is the boss's, not a follow's,
and the parts below share it:

- It starts when a plan, a follow or the Inbox needs the repository, and stops when none of
  them does. Whichever part needs it first starts it: a plan's pull request step, Fix main
  first, the tracker and merge rules do as the Inbox does.
- **Workers don't run their own.** GitHub allows one `gh webhook forward` for a repository
  (it makes a repository hook named `cli`), so the boss holds it, and a plan's pull request
  step that runs on a worker (`#devboxes`, for example) is woken through the boss. The boss
  sends the worker the events its step needs, matched by pull request number, or by head or
  branch for an event that names no number, such as a CI event. It sends them over the peer
  channel, and the worker's step reads its pull request at once, as the boss's own steps do.
  An event for a pull request no worker's step owns goes to no worker. The relay carries the
  same cut-down delivery as the wake does (see [What each event wakes](#what-each-event-wakes)):
  never the payload.
- It runs `gh webhook forward` (gh's webhook extension, `cli/gh-webhook`) with the account the
  repository is reached with: the one it was connected to (`proofkin repo connect`), else the
  profile's own GitHub account, as plan pull request steps use. It is outbound only: it needs
  no public URL, no open port and no Dev Tunnel.
- GitHub allows only one forward for a repository, so the parts share it. An event wakes
  only the parts it is about.
- It counts as listening only once gh says it forwards (`Forwarding Webhook events from
  GitHub...`), not when gh starts ([#2803](https://github.com/mcbelton/proofkin/issues/2803));
  see [When it counts as listening](#when-it-counts-as-listening).
- It is renewed every 24 hours, and within about 10 minutes once gh gives another token for its
  account ([When gh renews a sign-in](repository-accounts.md#when-gh-renews-a-sign-in)), each
  time once the forward it replaces has stopped. While it is renewed, it doesn't count as listening: its parts look every 60 s until the new forward is ready.
  When it ends, it
  connects again a minute later, and if it ends again soon, five minutes later. When it can't
  connect 3 times in a row, it tries again a day later, and says so. While gh has no webhook
  extension, it checks for it every five minutes instead, so it listens within five minutes
  of the install. After each connect, every part that uses it reads GitHub again, for what it
  missed.
- **Another agent holds the forward.** When the forward fails with `Hook already exists`
  ([#2803](https://github.com/mcbelton/proofkin/issues/2803)), another agent process (on this
  machine or another, or a hook made by hand) already holds the repository's one forward. It
  says so: *another agent holds this repository's webhook forward, and GitHub allows only one*,
  not that it can't connect. It never waits a day for this: it tries again about every 10
  minutes, give or take 30 s at random so agents that lost together don't try together. The
  holder is another process, so it can't tell the moment that one lets go: it listens at the
  first try after. Until then, its parts look every 60 s.

## When it counts as listening

It is **Listening** only once the forward is ready, not when gh is started. `gh webhook
forward` prints `Forwarding Webhook events from GitHub...` to its error output once its
connection is made, just before it activates the hook, and only then does the subscription
count as listening:

- **Startup timeout: 30 seconds.** Until that line comes, it doesn't count as listening, and
  its parts look every 60 s, as they did before the subscription
  ([looking is the safety net](#looking-is-the-safety-net)). Without the line within 30
  seconds, Settings and doctor show **Looking**: *its subscription started but isn't forwarding
  events yet*. The forward isn't stopped for it.
- **A late line counts from then.** If the line comes after the 30 seconds, the subscription
  listens from that moment: its *since* time is when the line came, its parts slow down to
  5 to 10 minutes, and each reads GitHub again once, for what it missed.
- A forward that fails at startup, such as with `Hook already exists`, never shows as
  listening, not even until gh exits.

## One forward for the boss and its workers

GitHub allows one forward per repository, so the boss and its workers share one
([#2803](https://github.com/mcbelton/proofkin/issues/2803)):

- **The boss holds it.** When a worker runs one of the boss's plan pull request steps and says
  it has opened its pull request, the boss holds the repository's forward for that step, as it
  does for its own parts. The worker starts none for that step: Settings and
  `proofkin doctor` show the repository as *the boss holds this repository's webhook forward
  and sends this agent's pull request steps their events* (`OK`). If one of the worker's own
  parts holds the repository too, such as its own Inbox, that part starts the worker's own
  forward, as before.
- **The boss sends the step its events** over the peer channel: only those about the step's pull
  request, by its number, head commit or branch, and the repository's merge rule events; and of
  each only its kind, action, repository, pull request and issue numbers, branch, commit and
  label, never its payload. The event wakes the step as one its own forward heard would. The
  step's progress says its pull request's head as it last read it, at once when it changes, so
  the boss follows a head a round or a base merge pushed while CI still runs.
- **The step looks as the boss listens.** While the boss says its forward listens (it says so
  at least every 30 s), the step looks every 5 to 10 minutes; once the boss says it doesn't, or
  hasn't said for 90 s, the step looks every 60 s. After the boss's forward reconnects, the step
  reads its pull request again.
- **Older agents** don't take part. An older boss relays no events, and an older worker's hello
  doesn't say it takes them (`relays_events`), so the boss relays it none and holds no forward
  for its steps: that worker starts its own forward, as before.

What an event says is still never kept, logged or given to a model, on the boss or the worker.
If the boss can't run the forward (gh has no webhook extension there, or its account can't
manage the repository's webhooks), the worker doesn't start its own: its step looks every 60 s.

## What each event wakes

| Part | Events | What it does |
| --- | --- | --- |
| [Plan pull request steps](pull-request-steps.md) | `check_suite`, `check_run` and `workflow_run` completed; `pull_request` (synchronize, closed, reopened, ready for review, base edited); `pull_request_review`; `pull_request_review_comment`; `pull_request_review_thread` | The step that owns the pull request reads it at once: its state, checks and threads. On a worker, the boss relays the event to it first. Events for other pull requests don't wake it. |
| [Fix main first](fix-main-first.md) | `workflow_run` completed on the default branch; issues labeled `P0` | The boss looks at the repository's `P0` issues and main's runs at once. |
| The tracker and the steps that read issues | `issue_comment` on a plan's issues ([#2460](https://github.com/mcbelton/proofkin/issues/2460)) | The plan's tracker and the steps that name the issue read its comments again. |
| [Merge rules](merge-rules.md) | `repository_ruleset`, `branch_protection_rule` and `merge_group` ([#2496](https://github.com/mcbelton/proofkin/issues/2496)) | The steps that wait on the repository's base branch read its rules and merge queue again. |
| [The Inbox's GitHub source and follows](inbox.md#follows) | Pull request, review, check suite and push events, as before | The follow reads its pull request again. |

An event only wakes the part it is about, and that part reads GitHub again, as it does at each
of its looks. What an event says is never kept, logged or given to a model: Proofkin uses only
its kind, its repository and the pull request or issue it names, to pick whom to wake. When
the boss relays an event to a worker's step, it is the same: the worker gets that cut-down
delivery, to wake the step, and never the payload.

## Looking is the safety net

An event can be lost, and a repository may send none of the kinds above, so the parts go on
looking:

- **While the subscription is up** (it has printed its ready line), they look every 5 to 10
  minutes instead of every 60 s. A
  plan pull request step, which looked every 60 s, now reads its pull request on an event
  and otherwise every 5 to 10 minutes. The tracker's board still looks every 60 s: its cards
  may be other repositories' issues, and moving one sends no event of the repository.
- **While it is down** (it hasn't connected or isn't ready yet, it ended, another agent holds
  the forward, or it can't run), they look every 60 s,
  as before the subscription. A look that was slowed speeds up as soon as the subscription
  drops.
- **After a reconnect**, everything reads again.

So a CI result or a review lands in a step within seconds while the agent listens, and within
a minute when it doesn't, and what GitHub never sends an event for is still found.

## What Settings and `proofkin doctor` show

**Settings › GitHub and the tracker** has a **GitHub events** card with a row for each linked
repository, and each other one a part of the agent holds:

- **Listening**: since when (in your local time; the moment the forward printed its ready
  line), and the events heard since then, by kind and
  count (*check_suite (12), pull_request (5), pull_request_review (1)*). It shows no event's
  content. A forward that has started but not printed its ready line isn't Listening.
- **Looking**: its parts look every minute instead, and why it doesn't listen:
  - gh has no webhook extension: *run `gh extension install cli/gh-webhook`*;
  - gh isn't installed;
  - the repository's account can't manage the repository's webhooks (it needs admin rights
    there);
  - another agent holds the repository's webhook forward (`Hook already exists`): *another
    agent holds this repository's webhook forward, and GitHub allows only one; it tries again
    every 10 minutes*;
  - the repository is on GHE.com or Azure Repos, which this doesn't support;
  - no plan, follow or Inbox source needs it now;
  - its forward started but hasn't printed its ready line within 30 s: *its subscription
    started but isn't forwarding events yet*;
  - on a worker, the boss holds the repository's webhook forward and sends this agent's pull
    request steps their events;
  - or gh's own last words, when the forward ended.

`proofkin doctor` has the same row for each repository linked to the profile, with the same
reasons: OK while it listens or looks for a reason with no fix (including another agent
holding the forward, which fixes itself), MISS while gh has no webhook
extension or the account can't manage the repository's webhooks, with the fix:

```text
proofkin doctor --profile boss
...
  MISS events github.com/acme/app looks every 60 s instead: gh has no webhook extension; run: gh extension install cli/gh-webhook
  OK   events github.com/acme/shop listening since 2026-12-15 09:12:30 UTC; heard check_suite 12, pull_request 5
  OK   events github.com/acme/lib looks every 60 s instead: another agent holds this repository's webhook forward, and GitHub allows only one; it tries again every 10 minutes (gh webhook forward ended: error creating webhook: HTTP 422: Validation Failed …: Hook already exists on this repository)
```

The boss's machine needs the extension too: it holds the forward for its workers' pull request
steps, and Fix main first and the tracker run there. gh has no webhook extension until you
install it. A worker needs it only for its own parts, such as its Inbox: the boss relays the
events of the boss's steps it runs.

## What isn't supported

- **GHE.com.** `gh webhook forward` doesn't support it. Its repositories look on a timer.
- **Azure Repos.** Its pull requests look on a timer, as they do. Azure Repos service hooks
  aren't used.
- **A public receiver**, a classic repository webhook or a GitHub App's. It needs an
  anonymous public endpoint, which a private Dev Tunnel isn't, so Proofkin has none.

A repository on any of these shows **Looking** with its reason, and nothing changes
for it: its parts look at their usual pace.
