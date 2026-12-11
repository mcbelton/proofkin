# Fix main first

When main fails, the repository's workflows open an issue labeled `P0` (#1877): "CI is failing
on main", "Windows CI is failing on main", "UX check is failing on main". They comment on it
when main fails again, and close it once main passes. With **Fix main first** on (the default),
the boss takes these issues as urgent work: it tells a flaky test from a real break, and drafts
and starts the plan that fixes it, ahead of feature work.

## What it watches

For each repository it links (`proofkin repo list`), the boss looks for the open issues labeled
`P0`: a minute after it starts, once its peers are back, then every 5 minutes (every minute
while it waits for a re-run's result). It needs the profile's GitHub account. It takes a
`P0` issue a person opened only when its author can push to the repository (write, maintain or
admin, as GitHub says); it leaves one from another account alone, and looks at it again next
time.

It takes each issue once, across a restart too: the profile's `fix-main.json` keeps the issues
it took, whether each is real, flaky or urgent, and its plan. Taking one, it:

- comments on the issue that it took it and what it will do;
- says so in the feed (*Fix main first: took P0 issue acme/app#7 (CI is failing on main): …*);
- keeps it in the audit log (*The boss took P0 issue acme/app#7 (Fix main first)*).

## The triage

An issue a workflow opened about a failed run on main (its author is a bot, such as
`github-actions[bot]`, and its text links the run) is triaged first, and so is a person's `P0`
issue that links a run of the repository that failed on its default branch:

1. If main already has a newer run of that workflow that passed, that answers it.
2. Otherwise the boss re-runs the run's failed jobs once (`gh run rerun RUN --failed`) and
   waits for the result.

**Flaky** (the re-run, or the newer run, passed):

- the boss comments so on the issue, with the run;
- labels the issue `flaky` and removes `P0`;
- drafts a plan at priority **high** to make each failing test deterministic. The plan finds
  why each test fails without a change (a race, a lost wake-up, a hang, an order between tests
  or state they share) and fixes that cause. It never raises a timeout or adds a retry.

**Real** (the re-run failed again): the boss comments so, and drafts a plan at priority
**urgent** from the issue. Its goal names the failing tests (the issue's *Failing tests* list),
the failing commit, the last commit main passed on, and the pull requests merged between. Its
first step finds which merge broke main by testing the merges in that range, and ends its
result with the line `Broke main: #N`. Then the plan fixes the break forward, in a pull
request. It doesn't revert a pull request on its own: a revert is the owner's to decide (see
[The revert](#the-revert)).

A person's `P0` issue that links no failed run on the default branch (none, or one that didn't
fail there) skips the triage: it is **urgent** work, its plan is **urgent**, and it holds no
merge. `P0` means more than main failing (*fix it first: main failing, a release or the boss
blocked*), so only a break that is shown holds the repository's merges.

Each plan works on its issue: the step that makes the fix names it (`issue=owner/repo#N`), so
the plan's card links the issue and its pull request's `Closes` names it. The feed and the
audit log say what the triage found and which plan started, and a comment on the issue does
too.

## One plan per break

An issue is taken once and gets one plan. A new failure of the same workflow is a comment on its
open issue (the workflows write those), and the plan's steps read the issue's comments first, so
the plan already running takes it into account.

When another workflow's `P0` issue of the same repository turns out real while a plan already
fixes main's break, the boss starts no other plan: it notes the new failure on the issue that
plan works on, and says on the new issue which plan takes it into account. If the new issue is
still open once that plan has ended, it gets a plan of its own.

If a draft or a start fails (no model signed in, a plan that doesn't check out), the feed says
why once, and the boss tries again 30 minutes later.

## The merge hold

While a real break's issue is open in a repository (a `P0` issue the triage found real: a
workflow's, or a person's that links a run that failed on main), the boss merges no other pull
request there. A flaky issue holds nothing: the triage removed its `P0`. Nor does a person's
urgent issue, which links no failed run on main.

- **Held.** A ready pull request's card says *held: main is failing (#7)*, and the boss doesn't
  merge it. With the strict merge queue it keeps its place in the queue, and the pull requests
  after it that may merge take their turns before it.
- **Still merges.** A pull request whose `Closes` names the issue (its plan's step has
  `issue=owner/repo#7`): it fixes main. And one its owner released with **Merge anyway**
  (`POST /api/pr/merge-anyway` with `{"pr": "12"}`): the feed and the audit log say so, and
  only that pull request goes on. A new break holds it again.
- **Released.** Once the issue closes (the fix's pull request closes it, or the workflow
  closes it when main passes), the boss's next look sees it, within 5 minutes, and the held
  pull requests go on in their order.

With Fix main first off, nothing is held.

## The revert

If no fix merged within a limit after the boss found main really broken (the issue is still
open), the boss proposes reverting the pull request that broke main: the one the plan's first
step named (`Broke main: #N`, among the pull requests merged since the last pass), or else the
only pull request merged since main last passed. Until it knows which, the feed says so once.

A revert **always asks the owner first**, even with Fix main first on: the boss comments the
proposal on the issue, says it in the feed and the audit log, and sends you an approval request
(**Approvals**). Approved, it drafts and starts an urgent plan that reverts that pull request,
whose pull request closes the issue, so it merges through the hold. Rejected, it leaves main
to the plan that fixes it forward, and doesn't ask again for that issue.

The limit is 2 hours by default:

```
proofkin plans fix-main-first on --revert-after 60 --profile boss
```

## In the web UI

- **Health card**: a line for each repository whose main is failing, *main is failing (#7):
  plan 41, 2 pull requests held*, and one for each flaky issue whose plan hasn't ended,
  *flaky: #8*, each with a link to its issue. `GET /api/ops` gives them as `fix_main`, each
  with its repository, issue, page, plan and count.
- **Held pull requests**: a held step's card says *held: main is failing (#7)* and offers you
  **Merge anyway…**, which asks first. Its progress has `merge_queue` and `main_failing`
  (`7`); Merge anyway is `POST /api/pr/merge-anyway`.
- **Plan card**: a plan drafted from a `P0` issue the boss took links it first, as *P0 issue
  #7*. Its steps' `plan_run.p0_issue` gives its repository, number, page and what the triage
  found (`real`, `flaky`, or `urgent` for a person's issue that links no failed run on main,
  whose link says *labeled P0 by a person* rather than *main is failing*).
- **Settings › GitHub and the tracker › Fix main first** turns it on or off (see [The
  setting](#the-setting)).

## The setting

**Fix main first** is on by default. Off, the boss takes no issue, re-runs nothing and drafts
no plan for one. Turn it off or on in **Settings › GitHub and the tracker › Fix main first**,
or:

```
proofkin plans fix-main-first off --profile boss
proofkin plans fix-main-first on --profile boss
```

The web UI's API has it as `GET`/`PUT /api/plans/fix-main-first` (`{"enabled": true,
"revert_after_mins": 120}`; `revert_after_mins` is optional in a `PUT`). On, the boss acts on
its own for the triage and the plan, and holds merges while main is failing; a revert still
asks you first.

## Priority from labels

A repository's priority labels set how soon a plan for one of its issues runs, in the
priorities of [plan priority](../README.md#plan-priority):

| Label | Priority |
| --- | --- |
| `P0` | urgent |
| `P1` | high |
| `P2` | normal |
| `P3`, `P4` | low |

- **Drafting.** A plan drafted for an issue, by the boss, a lead or Plan › Draft with its
  issue, takes its `priority:` from the issue's priority label (the most urgent, if it has
  several). With none, it keeps the priority the draft gives it. The drafter reads the issue's
  labels with its text, and its severity label (`Sev1`, the most severe, to `Sev4`) as context:
  severity doesn't set the priority.
- **Relabeling.** In the same looks as the intake, the boss reads the priority labels of the
  issues whose plans wait or run (the issue a plan tracks with `track:`, else the first its
  steps name with `issue=`). When one changes, it sets the plan's priority to the new label's,
  which the audit log keeps, and the feed says so: *Plan 9's priority is now low (was high):
  issue acme/app#21 is labeled P3 now*. Removing a priority label leaves the plan's priority
  as it is. This needs no setting.
- **The triage's own priorities stand.** A flaky issue's plan stays high, though the boss
  removed its `P0` label.
