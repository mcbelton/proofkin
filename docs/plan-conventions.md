# Plan conventions

A repository can say how plans for it are written: the squad its steps run on, where their
checks run, the checks each step runs, whether a plan waits for overlapping work, how many
steps a change gets, the labels its pull requests get, and the model and reasoning effort
each kind of work runs on. These are its **plan
conventions**. They live with its code in `.proofkin/plan-conventions.md`, beside its
[skills](skills.md) (`.proofkin/skills/`), so they are versioned and reviewed like the code.
A plan's steps may read them; a step changes the file only when it names
`.proofkin/plan-conventions.md` as a file it changes, and the boss then leaves the merge of
its pull request to you, even with automatic merges on
([changing them with a plan](#changing-them-with-a-plan)).

When the profile's model [drafts a plan](../README.md#drafting-a-plan-with-a-model), the
drafter applies them to every plan for the repository's folders. Your goal needs no
conventions note, and drafting from an issue works the same way.

## The file

The file is Markdown with front matter, like a skill:

```markdown
---
squad: devboxes
checks: ci
verify: fmt, clippy
wait: overlapping
shared: README.md, docs/**
steps: 3-5
pr_labels: windows
models: docs claude-sonnet-5.5 high, design max
---
- Each step runs only the tests it adds or changes.
- A change gets steps that each change one area, then an independent review against its
  issue's **Done when**, then its pull request.
```

| Key | What it does | Plan text it gives |
|---|---|---|
| `squad: name` | Steps in the folder run on this squad (`#name` also works). A step pinned to a peer whose peer stays away moves to it, when the plan's other steps in the folder use no squad ([Steps that need their machine](#steps-that-need-their-machine)) | `#name:folder` as who runs the step |
| `checks: local\|ci\|auto` | Where checks run (see `checks:` in the plan format). With `ci`, the review rounds and CI fixes of the repository's pull requests also run only the tests they add or change, and a CI fix runs the failing tests CI named, by name, leaving the whole suite to CI ([details](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)) | A `checks:` line |
| `verify: a, b` | The checks each model step in the folder runs | `verify=a,b` on each model step |
| `wait: overlapping` (or `off`) | The plan waits for the running plans that have started and the open pull requests that change the same files, but not for an overlap only in the shared docs ([Overlaps that make no plan wait](#overlaps-that-make-no-plan-wait)) | A `wait: plan N` or `wait: #N` line for each one; for a running plan that shares the files only through its open pull requests, a `wait: #N` line for each of them |
| `shared: a, b` | The shared docs, as `CODEOWNERS` patterns: with `wait: overlapping`, an overlap only in them makes no plan wait. Without the line, README.md and CHANGELOG.md; `shared: []` names none | None |
| `steps: N` or `steps: M-N` | How many steps a change gets: at most N, or M to N | None: the model is told it, and the plan check warns |
| `pr_labels: a, b` | The labels each pull request step in the folder adds to the pull request it opens, after its own `labels=`, so that the workflows those labels start run before the merge ([Labels for pull requests](#labels-for-pull-requests)) | None: the model is told them, and the boss gives them to each pull request step when it sends it |
| `models: kind model effort, ...` | The model, the reasoning effort or both that each kind of work in the folder runs on: `mechanical`, `docs`, `code` or `design`, as the [model policy](model-policy.md) tells them apart, then a model's name and an effort in either order (`docs claude-sonnet-5.5 high`, `design max`). They hold over the policy's picks, for the steps and for the CI-fix and review rounds of the repository's pull requests ([The owner's models](#the-owners-models)) | None: the model writes them as each step's `model=` and `effort=`, and the plan check warns |

The time the runtime runs a step's `verify=` checks after its model, those a `verify:`
convention adds among them, counts apart from the step's `timeout=`, on each attempt
([check time and timeouts](check-time.md)): a convention that adds a slow check, such as
`changed`, doesn't use up the timeouts of the steps it adds it to, and each check keeps its
own limit.

The text after the front matter covers everything else, in the repository's own words. The
model follows it. Proofkin doesn't enforce it.

A key the drafter doesn't know, or a value it can't use, leaves the whole file out. The
draft's problems then show a warning that says why. The file is at most 16 KB, and a link
(for `.proofkin` or for the file) isn't followed.

## Where the drafter finds them

The drafter reads the file from the boss's clone of each repository linked to the profile
(`repo link`). It reads them in the web UI, in `plan draft` and in the `draft_plan` MCP
tool. A step follows the conventions of the repository its folder is linked to. That is the
repository its peer (or each connected member of its squad) reports for the folder, or else
the linked repository with the folder's name.

The boss brings each of these clones up to its repository's latest commit before it reads
them, as a task's agent does before a task starts, so a draft follows the conventions the
repository has now, with no `repo sync`. Before a draft it updates the clone of every linked
repository; before the plan check, the clone of each repository the plan's folders use; and
while it runs, every linked clone every 10 minutes. An update reuses a fetch from the last
minute, so a plan checked as you type doesn't fetch each time. A clone on Azure Repos is
updated with the account its repository was connected with, as a task's is.

It never moves a clone whose update would overwrite local changes, that has another branch
checked out, or whose branch has commits the repository's hasn't, nor one a task works in.
Such a clone, or one it can't fetch, is read as it is. The draft's problems and the plan
check then warn once for the clone, naming it, its commit, how long ago that was made, and
why, and the feed says so once:

```text
Reading an old copy of folder 'shop' (acme/shop): its clone in /home/alice/.proofkin-repos/alice/shop stays at commit 1a2b3c4, made 3 days ago, not brought up to date with its repository: it has branch fix-login checked out, not main
```

It is a warning: the plan still runs, with the conventions of the clone as it is. See
[the boss's linked clones](../README.md#linked-clones).

## How the drafter applies them

1. **It tells the model.** The prompt gets a **Plan conventions** section with each linked
   repository's conventions and its text, the model and effort each kind of work gets among
   them (`models:`), which the model writes as each step's own
   ([The owner's models](#the-owners-models)).
2. **It applies them to the plan the model writes**, before the plan check, so the check
   sees the plan you'll run:
   - A step in the folder runs on the conventions' squad (`#squad:folder`), unless your
     goal, or the plan you asked to change, names the peer or squad it runs on.
     Sign-offs, team steps, `@workiq` steps and steps with a fallback squad keep who runs
     them. If the profile has no squad of that name, the steps stay where they are, with a
     warning.
   - Each model step in the folder gets the conventions' `verify=` checks it doesn't
     already have.
   - The plan gets the conventions' `checks:` line, unless it already has one or two
     folders' conventions disagree.
   - With `wait: overlapping`, the plan gets a `wait:` line for each plan running on this
     agent that has started and each open pull request of the repository that changes the
     same files as its steps, unless those files are only shared docs
     ([Overlaps that make no plan wait](#overlaps-that-make-no-plan-wait)). It can wait for
     a pull request only in the plans' tracker repository. These are the overlaps the plan
     check offers **Run after it** for, with that fix already applied. When the files a
     running plan shares come only from its open pull requests, the plan gets their
     **Wait for #N** fixes instead: a `wait: #N` line for each, so it waits for those pull
     requests to merge rather than for the whole plan. `plan draft` on the command line
     sees no running plans, only open pull requests.
   - With `wait: overlapping`, a plan that already waits for an open pull request of a
     running plan, such as `wait: #1082` for plan 175's, gets no `wait: plan 175` for the
     files #1082 changes, even where plan 175's commits changed them. It still gets
     `wait: plan 175` when files named in the text of plan 175's steps overlap with its
     own, as those steps may still change them.
   - A comment says which conventions changed the plan:
     `// Plan conventions of proofkin (mcbelton/proofkin, .proofkin/plan-conventions.md) applied`.

The plan is still yours to change before **Run plan**. Conventions only shape the draft,
except `checks: ci`, which also guides the review rounds and CI fixes of the repository's
pull requests, whatever the plan's own `checks:` line says, `models:`, which those rounds also
pick their model and effort within ([The owner's models](#the-owners-models)), and
`pr_labels:`, which the boss gives every pull request step in the repository's folders when it
sends it ([Labels for pull requests](#labels-for-pull-requests)).

## The owner's models

`models:` is the repository owner's own [model policy](model-policy.md): it gives kinds of
work their own model, reasoning effort or both, which hold over the policy's picks for the
folder's steps ([#2269](https://github.com/mcbelton/proofkin/issues/2269)).

Without it, the drafter picks each model step's model, effort and context window by its kind
of work, from what the models of its target's members offer: `mechanical` work (a version
bump, a rename, a claims file fix) the smallest capable model at low effort, `docs` claude-sonnet-5.5
at high, `code` the strongest coding model at high, and `design` (cross-cutting design, security
and privacy reviews) the strongest at max. A step runs on the normal context window, and on
the long-context tier only for a large context. A step expected to need more than about an
hour of its model's time is split, or gets `attempts=3`.

```markdown
---
models: docs claude-sonnet-5.5 high, mechanical gpt-5-mini low, design max
---
```

Each item is a kind of work (`mechanical`, `docs`, `code` or `design`, in any case, with a
colon after it or not), then a model's name, a reasoning effort or both, in either order. A
YAML list works too, a kind on each item (`- docs: claude-sonnet-5.5 high`). A YAML map, a
kind on a line of its own under `models:`, doesn't: front matter keeps a map's keys, not its
values, so the file is left out, with a warning that says the form that works. So is a file
with a kind of work the policy doesn't know, a kind with neither a model nor an effort or with
two of either, a word that is neither a model's name nor an effort, or a kind given twice.

- **The drafter** is told them in the folder's part of its **Plan conventions** section, and
  its **Models** section says that a folder's `models:` hold over the picks there. A step in
  the folder takes the options its kind of work gets, and keeps the pick's others: its
  `context=`, and its model where they give only an effort. Where the step's target doesn't
  offer one of them, it takes the target's pick: the plan check refuses a model or effort no
  member of the step's target offers
  ([what the plan check holds](model-policy.md#what-the-plan-check-holds)).
- **What the owner names holds over them**: a model or effort in the goal, and a plan's
  `model:` and `effort:` lines or a step's own `model=` and `effort=`, in a plan you ask the
  drafter to change or write yourself. A step doesn't say which kind of work it is, so
  Proofkin doesn't rewrite its options from `models:`: the drafter writes them from its kind.
- **The plan check** refuses a model step in the folder whose model or effort, its own or
  from `models:`, no member of its target offers, and shows each model step's premium requests
  and the plan's total ([what the plan check holds](model-policy.md#what-the-plan-check-holds)).
  It warns of a model step in the folder that names neither a model nor an
  effort, in a plan that names neither, as it then runs on its member's defaults. It offers a
  fix for each kind of work, which adds that kind's options, e.g. **Add
  model=claude-sonnet-5.5 effort=high (docs work)**.
- **A pull request step's CI-fix and review rounds** take them too, for the kind of work each
  round is (a fix of the claims alone is `mechanical`, a review on documentation `docs`), as
  the round's checkout of the pull request has them, where the peer running the round offers
  them ([pull request rounds](model-policy.md#pull-request-rounds)).

## Steps that need their machine

A step a model runs, pinned to a peer on your allowlist (`build @w1:app Build it`), doesn't
fail when its peer is offline, on standby or asleep
([#1943](https://github.com/mcbelton/proofkin/issues/1943)).
It waits a grace period, `move-after=N` minutes on the step (1 to 1440, 10 by default),
then moves to a squad it can run in: the squad most of the plan's other steps in its folder
run on or fall back to, else the folder's `squad:` convention, else `#any`, the peers that
share the folder with the access the step needs. Its card says where it moved and why
([a pinned step follows its squad](../README.md#plan-move)). When the step makes the branch
of a pull request step on a squad, the plan check counts the members of the squad it would
move to as able to make the branch, so the plan passes while its peer is asleep, and the
pull request opens from the member that made the branch
([#2063](https://github.com/mcbelton/proofkin/issues/2063)). If that member isn't connected
when the pull request step's turn comes, or restarts onto an upgrade, the step waits up to 15
minutes for it to come back rather than fail at once
([when the member holding a pull request's branch is away](pull-request-branch-holder.md)).

For a step that truly needs its machine, such as one that uses hardware, a tool or files
only that machine has, write `pin=strict`:

```text
gpu @w1:app pin=strict Run the benchmarks on the GPU
```

It never moves to a squad by itself. It fails as before when its peer isn't connected, and
the boss's [automatic resume](../README.md#what-the-boss-does-by-itself) gives that peer up
to an hour to come back. `pin=strict` takes neither `or #squad` nor `move-after=`, and the
plan check refuses it on a squad step, a sign-off, a pull request step and a team step.

When the model drafts a plan, a step runs on the `squad:` convention unless your goal names
its peer or the step says `pin=strict`: plan conventions leave a `pin=strict` step on its
peer, and the plan check doesn't warn that it departs from `squad:`. So name the peer in
your goal (`run the benchmarks on @w1 with pin=strict`) to have the model write it that way.
The text after the front matter can say which of the repository's steps need their machine,
and the model follows it.

## A member at its hourly limit

Each member runs at most its owner's [hourly limit](../README.md#hourly-limit) of the boss's
tasks in any hour: by default 60 when the member's owner allowed the boss as one of their own
peers (`proofkin peers allow <boss> --delegate --own`), 5 when the boss is another person's
peer, and 20 otherwise. A pull request step's CI-fix, review and conflict rounds on its branch
count once, as the step's task. The member's owner changes the limit with
`--tasks-per-hour N`, and a running agent applies it from the boss's next task
([while the agent runs](../README.md#hourly-limit)).

The boss keeps where each member's limit stands, from the member's reports and the tasks it
sent since, and sends no member a step the member would refuse for it
([members' hourly limits](../README.md#plan-hourly-limit)):

- A step on a squad, such as the `squad:` convention's or `#any`, goes to a member with room.
  Its card names the member it skipped and when that member frees a task (*on w2: w1 skipped:
  it reached its hourly limit (20 tasks): it frees one at 23:41*). While every member that
  could run it is at its limit, it waits at the boss.
- A step pinned to a peer, `pin=strict` included, or a pull request step that needs the
  member holding its branch, waits at the boss for that member's hour, its card saying when
  the member frees a task: *waiting for w1's hourly limit (20 tasks): it frees one at 23:41*.
  It starts once a task leaves the member's hour, in the same order as steps waiting for a
  free slot. A pinned step with `or #squad` moves to its squad after its `move-after=`
  minutes, as it does for a free slot.
- A refusal for the limit that still comes, say because the owner lowered it, or from a
  member on an older release that doesn't report it, is handled the same way: the step
  waits or goes to a member with room, and never fails or uses an attempt for it.

So a convention that runs steps on a squad spreads them over its members' limits, while
`pin=strict` steps on one member wait for that member's hour.

## Overlaps that make no plan wait

With `wait: overlapping`, two kinds of overlap add no `wait:` line. The plan check still
lists them, as notes that say why, with no fix to wait for them.

**Only in the shared docs.** Most plans change README.md with their docs, so waiting for
every overlap there would run a repository's plans one at a time. When the only files a plan
shares with a running plan or an open pull request are shared docs, it doesn't wait for it.
If their pull requests then conflict there, the later one's
[pull request step](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)
updates its branch and resolves the conflict. An overlap in any other file still adds its
wait, even with shared docs beside it: its warning names only the files that make the plan
wait, and the shared docs after them, apart, for example *This plan changes ui/app/70-live.js
(README.md too, which makes no wait), like plan 1381 (Track runs in Azure Boards): ...*. The
overlaps only in shared docs fold into one info note at the end of the check, which names
each of their plans and shared docs once, for example: *Like plans 1396, 1406 and 1411, it
changes README.md, which is shared docs and makes no plan wait: updating a pull request's
branch resolves conflicts there, as the plan conventions of proofkin (mcbelton/proofkin) say
(shared: README.md, CHANGELOG.md)*. In the web UI it is an info line after the warnings,
collapsed to what it says until you open it.

The shared docs are README.md and CHANGELOG.md, unless a `shared:` line names others, as
patterns in a `CODEOWNERS` file: for example `shared: README.md, docs/**`. A pattern without
a slash, such as `README.md`, matches that name in any folder, `/README.md` only the one at
the top, and `docs/**` every file under `docs/`. The line replaces the default: with the
line above, an overlap in CHANGELOG.md makes a plan wait again, so name CHANGELOG.md too if
it should stay shared. `shared: []` names none, so every overlap waits. A pattern can't
contain a space.

A file a step names by its name alone, such as `70-live.js`, counts as the path the plan
names that ends with it, such as `ui/app/70-live.js`: an overlap names it once.

**With a plan that hasn't started.** A plan running here none of whose steps has started,
because its `wait:` lines still hold it, makes no plan wait: a plan that waited for it would
also wait for everything it waits for. Instead, when a plan that hasn't started is about to
start (its `wait:` lines are met, or it has none), the same check runs again before its first
step is sent, against the plans that have started by then, and the plan waits for each one it
overlaps. Plans that reach their start at once go in order: the higher
[priority](../README.md#plan-priority) first, then the order their owner set by hand in the
Plans view, then the one run first; the check makes the plan wait as well for each
overlapping plan ahead of it. Those waits hold it as its `wait:` lines do: its card says what
it waits for and the files that make it wait (*Waiting for plan 1381 (Track runs in Azure
Boards) to finish and merge its pull requests: both change ui/app/70-live.js*), as does the
tooltip of its `wait:` line in the plan view, and **Start without waiting** starts it anyway.
A `wait: plan N` line and a wait added with **Run after it** name their files the same way,
without the shared docs. So whichever of two overlapping
plans starts first goes first, and the other waits for it: they never run at once. The plan
check's note says so, for example: *This plan changes ui/app.js, like plan 668 (Attach
images): plan 668 hasn't started, so it makes no plan wait: whichever of the two starts first
goes first, and the other waits for it when it starts, as the plan conventions of proofkin
(mcbelton/proofkin) say (wait: overlapping)*.

Any other overlap, with a plan that has started or with an open pull request, adds its wait.

## Labels for pull requests

`pr_labels: windows` labels the pull request of every pull request step in the repository's
folders, so that a workflow that runs when the label is added, such as the repository's
Windows tests, runs on each one before it merges. It holds for every plan, drafted or
written by hand: when the boss sends a pull request step, it gives the step these labels
after its own (`labels=`), each once whatever its case, as the boss's clone of the repository
has them then. A step in a folder of another repository gets none. The drafting model is
told them too.

The folder's agent adds the labels as it opens the pull request. With automatic merges on,
the boss then waits for a check run from each workflow the labels start to pass on its
ready head before it merges it. It waits up to 5 minutes for one to appear. If none does,
the step's card says so, for example *no check run from `windows.yml` (label `windows`)
appeared on `abc1234` in 5 minutes: the boss merges without it*, and the boss merges once
the other checks passed. While a run of such a workflow hasn't finished, the boss waits for
another check run of it to appear, for up to 5 minutes after its last one finished, as GitHub
adds the check run of a job that needs others only once they finished: for `windows`, it
waits for both halves of the Windows tests and then for `test-windows`, which checks the
claims on their results (#2059). A check run from them that failed gets a CI-fix round with
its job's log, like any failed check ([Labels](../README.md#pull-request-labels) and
[the checks a label starts](../README.md#labeled-checks)).

The line names at most 10 labels, each at most 50 characters, with no comma. On Azure Repos,
they are the pull request's tags, and start no pipeline
([Reviewers and tags](azure-devops.md#tags)). A peer on a release before v0.56.6 opens its pull
requests without the labels: the step's card says so when the boss sends it to one.

## How the plan check warns

A plan you write by hand, or change after drafting, is checked against the conventions of
its steps' folders too, read from the boss's clones once it has brought them up to date (see
[Where the drafter finds them](#where-the-drafter-finds-them)). The plan check warns where it
departs from them, and never refuses to run it. Each warning ends with the convention it is
about, as the file writes it, and offers a fix where there is one. Warnings show where the
plan check's other warnings do: under the plan in the web UI (the composer and the plan
editor), and in the console's `/plan`.

| Departure | Warning ends with | Fix |
|---|---|---|
| A step in the folder runs on another peer or squad (not a sign-off, team or availability step, or one that falls back to the squad). Only when the profile has the squad. | `(squad: devboxes)` | None |
| A model step lacks some of the `verify:` checks | `(verify: fmt, clippy)` | **Add verify=...** |
| The plan's `checks:` line, or the profile's default when it has none, runs checks elsewhere | `(checks: ci)` | **Set checks: ...** |
| A change has more or fewer steps than `steps:` allows. A change is a pull request step and the steps it comes after. A plan without one is one change. | `(steps: 3-5)` | None |
| A model step names neither a model nor an effort (`model=`, `effort=`), nor does its plan (`model:`, `effort:`), where `models:` gives kinds of work their own | `(models: docs claude-sonnet-5.5 high, design max)` | **Add model=... effort=... (docs work)**, one for each kind of work |
| With `wait: overlapping`, a running plan that has started, or an open pull request, changes the same files, not only shared docs, and the plan could wait for it | `(wait: overlapping)`, on the overlap warning, which names the files that make the plan wait and the shared docs apart | **Run after it**, or, when the files come only from a running plan's open pull requests, **Wait for #N** for each of them, then **Run after plan N** |

An overlap that makes no plan wait, only in the shared docs or with a plan that hasn't
started, shows as a note with no fix
([Overlaps that make no plan wait](#overlaps-that-make-no-plan-wait)). Those only in the
shared docs fold into one info note at the end of the check, which ends with the `shared:`
line, `(shared: README.md, CHANGELOG.md)` for a file without one. One with a plan that
hasn't started ends with `(wait: overlapping)`.

## Changing them with a plan

What `.proofkin/` holds tells every later step what to do, so a plan changes it only on
purpose ([#2300](https://github.com/mcbelton/proofkin/issues/2300)):

- **A step names each file it changes.** A task may read the conventions and the skills
  there. Its model may change a file there only when its step's own words name the file as
  one it changes (`Add a rule to .proofkin/plan-conventions.md`), counted as for the plan's
  [overlap warnings](../README.md#squads-and-plans): a path after *Read first*, *Follow* or
  *see* is only read. Its file tools, and the earlier work it applies (`apply=`, `base=`),
  are refused any other file there, saying why, so a review step that applies such a
  change names the file too. Other tasks, such as a pull request step's review and CI-fix
  rounds, change nothing there, and a credential file there stays refused even when named
  ([What tasks may do](../README.md#what-tasks-may-do)).
- **The plan check and the drafter know it.** The plan check refuses a model step that asks
  to change a path no task may change, with the reason its task would be given, and passes
  one that names the `.proofkin/` files it changes
  ([Plan check messages](troubleshooting.md#plan-check-messages)). The drafter is told those
  paths too, and that a step changes `.proofkin/` files only by naming each one.
- **A person merges the pull request.** The boss leaves it to you, as it does the
  [lessons pull requests](skills.md#development-lessons), with automatic merges on too
  ([changes to `.proofkin/` wait for you](../README.md#what-the-boss-does-by-itself)).

## This repository's conventions

Proofkin's own plans follow these rules (`.proofkin/plan-conventions.md`):

```markdown
---
squad: devboxes
checks: ci
verify: fmt, clippy
wait: overlapping
---
- Steps run on `#devboxes:proofkin`.
- Checks run in CI: each step runs `verify=fmt,clippy`; the pull request's CI runs the
  whole suite and the claims gate (`python scripts/evidence.py`).
- A plan waits (`wait:`) for the plans running here that have started and the open pull
  requests that change the same files, but not for an overlap only in the shared docs
  (README.md and CHANGELOG.md).
- Each step runs only the tests it adds or changes, by name, never the whole suite.
- A change gets steps that each change one area (the Rust code in `src/`, the web UI in
  `ui/`, the docs), then an independent review against its issue's **Done when**, on
  another peer than the one that did the work, then its pull request.
```

Like skills, plan conventions are trusted like code. A peer never approves a pull request
that touches `.proofkin/**` on its own, the boss never merges one on its own, and a model's
file tools change them only as [a plan step names them](#changing-them-with-a-plan). People
review and merge every change to them.
