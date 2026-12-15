# GitHub events

Issue [#2522](https://github.com/mcbelton/proofkin/issues/2522). Proofkin used to look at GitHub
on a timer: each plan pull request step, Fix main first, the tracker and the Inbox's GitHub
source, each on its own. Now the agent listens to GitHub's events for each repository it
needs, and an event wakes the part it is about at once. Looking stays as the safety net.

## One subscription per repository

The agent keeps one event subscription for each linked github.com repository
(`proofkin repo list`). It is the agent's, not a follow's, and the parts below share it:

- It starts when a plan, a follow or the Inbox needs the repository, and stops when none of
  them does. Whichever part needs it first starts it: a plan's pull request step, Fix main
  first, the tracker and merge rules do as the Inbox does.
- It runs `gh webhook forward` (gh's webhook extension, `cli/gh-webhook`) with the account the
  repository is reached with: the one it was connected to (`proofkin repo connect`), else the
  profile's own GitHub account, as plan pull request steps use. It is outbound only: it needs
  no public URL, no open port and no Dev Tunnel.
- GitHub may allow only one forward for a repository, so the parts share it. An event wakes
  only the parts it is about.
- It is renewed every 24 hours, once the forward it replaces has stopped. When it ends, it
  connects again a minute later, and if it ends again soon, five minutes later. When it can't
  connect 3 times in a row, it tries again a day later, and says so. While gh has no webhook
  extension, it checks for it every five minutes instead, so it listens within five minutes
  of the install. After each connect, every part that uses it reads GitHub again, for what it
  missed.

## What each event wakes

| Part | Events | What it does |
| --- | --- | --- |
| [Plan pull request steps](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan) | `check_suite`, `check_run` and `workflow_run` completed; `pull_request` (synchronize, closed, reopened, ready for review, base edited); `pull_request_review`; `pull_request_review_comment`; `pull_request_review_thread` | The step that owns the pull request reads it at once: its state, checks and threads. Events for other pull requests don't wake it. |
| [Fix main first](fix-main-first.md) | `workflow_run` completed on the default branch; issues labeled `P0` | The boss looks at the repository's `P0` issues and main's runs at once. |
| The tracker and the steps that read issues | `issue_comment` on a plan's issues ([#2460](https://github.com/mcbelton/proofkin/issues/2460)) | The plan's tracker and the steps that name the issue read its comments again. |
| [Merge rules](merge-rules.md) | `repository_ruleset`, `branch_protection_rule` and `merge_group` ([#2496](https://github.com/mcbelton/proofkin/issues/2496)) | The steps that wait on the repository's base branch read its rules and merge queue again. |
| [The Inbox's GitHub source and follows](inbox.md#follows) | Pull request, review, check suite and push events, as before | The follow reads its pull request again. |

An event only wakes the part it is about, and that part reads GitHub again, as it does at each
of its looks. What an event says is never kept, logged or given to a model: Proofkin uses only
its kind, its repository and the pull request or issue it names, to pick whom to wake.

## Looking is the safety net

An event can be lost, and a repository may send none of the kinds above, so the parts go on
looking:

- **While the subscription is up**, they look every 5 to 10 minutes instead of every 60 s. A
  plan pull request step, which looked every 60 s, now reads its pull request on an event
  and otherwise every 5 to 10 minutes. The tracker's board still looks every 60 s: its cards
  may be other repositories' issues, and moving one sends no event of the repository.
- **While it is down** (it hasn't connected, it ended, or it can't run), they look every 60 s,
  as before the subscription. A look that was slowed speeds up as soon as the subscription
  drops.
- **After a reconnect**, everything reads again.

So a CI result or a review lands in a step within seconds while the agent listens, and within
a minute when it doesn't, and what GitHub never sends an event for is still found.

## What Settings and `proofkin doctor` show

**Settings › GitHub and the tracker** has a **GitHub events** card with a row for each linked
repository, and each other one a part of the agent holds:

- **Listening**: since when (in your local time), and the events heard since then, by kind and
  count (*check_suite (12), pull_request (5), pull_request_review (1)*). It shows no event's
  content.
- **Looking**: its parts look every minute instead, and why it doesn't listen:
  - gh has no webhook extension: *run `gh extension install cli/gh-webhook`*;
  - gh isn't installed;
  - the repository's account can't manage the repository's webhooks (it needs admin rights
    there);
  - the repository is on GHE.com or Azure Repos, which this doesn't support;
  - no plan, follow or Inbox source needs it now;
  - or gh's own last words, when the forward ended.

`proofkin doctor` has the same row for each repository linked to the profile, with the same
reasons: OK while it listens or looks for a reason with no fix, MISS while gh has no webhook
extension or the account can't manage the repository's webhooks, with the fix:

```text
proofkin doctor --profile boss
...
  MISS events github.com/acme/app looks every 60 s instead: gh has no webhook extension; run: gh extension install cli/gh-webhook
  OK   events github.com/acme/shop listening since 2026-12-15 09:12:30 UTC; heard check_suite 12, pull_request 5
```

The boss's machine needs the extension too: plan pull request steps, Fix main first and the
tracker run there, and gh has no webhook extension until you install it.

## What isn't supported

- **GHE.com.** `gh webhook forward` doesn't support it. Its repositories look on a timer.
- **Azure Repos.** Its pull requests look on a timer, as they do. Azure Repos service hooks
  aren't used.
- **A public receiver**, a classic repository webhook or a GitHub App's. It needs an
  anonymous public endpoint, which a private Dev Tunnel isn't, so Proofkin has none.

A repository on any of these shows **Looking** with its reason, and nothing changes
for it: its parts look at their usual pace.
