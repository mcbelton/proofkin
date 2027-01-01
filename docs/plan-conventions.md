# Plan conventions

A repository can say how plans for it are written: the squad its steps run on, where their
checks run, the checks each step runs, the checks that run even when a change doesn't touch
their files, whether a plan waits for overlapping work, how many
steps a change gets, the labels its pull requests get, and the model and reasoning effort
each kind of work runs on. These are its **plan
conventions**. They live with its code in `.proofkin/plan-conventions.md`, beside its
[skills](skills.md) (`.proofkin/skills/`), so they are versioned and reviewed like the code.
A plan's steps may read them; a step changes the file only when it names
`.proofkin/plan-conventions.md` as a file it changes, and the boss then leaves the merge of
its pull request to you, even with automatic merges on
([changing them with a plan](#changing-them-with-a-plan)).

When the profile's model [drafts a plan](plans.md#drafting-a-plan-with-a-model), the
drafter applies them to every plan for the repository's folders. Your goal needs no
conventions note, and drafting from an issue works the same way.

What to write in them comes from the plans' runs: each run's
[bottleneck flags](#what-a-runs-bottleneck-flags-suggest) say where it waited, or spent premium
requests it needn't have, and which conventions would have helped.

## The file

The file is Markdown with front matter, like a skill:

```markdown
---
squad: devboxes
checks: ci
verify: fmt, clippy
force: clippy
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

| Key | Since | What it does | Plan text it gives |
|---|---|---|---|
| `squad: name` | v0.56.1 | Steps in the folder run on this squad (`#name` also works). A step pinned to a peer whose peer stays away moves to it, when the plan's other steps in the folder use no squad ([Steps that need their machine](#steps-that-need-their-machine)) | `#name:folder` as who runs the step |
| `checks: local\|ci\|auto` | v0.56.1 | Where checks run (see `checks:` in the plan format). With `ci`, the review rounds and CI fixes of the repository's pull requests also run only the tests they add or change, and a CI fix runs the failing tests CI named, by name, leaving the whole suite to CI ([details](pull-request-steps.md)). With `ci` and a `verify:` that names neither `test` nor `claims`, the whole suite is left to CI: drafts give no model step `verify=test` or `verify=claims` ([The whole suite in CI](#the-whole-suite-in-ci)) | A `checks:` line |
| `verify: a, b` | v0.56.1 | The checks each model step in the folder runs. `hooks` runs the repository's own pre-commit and commit-msg hooks from the base branch ([the `hooks` check](evidence-driven-development.md#the-hooks-check)) | `verify=a,b` on each model step |
| `force: a, b` | v0.56.29 | A comma list of checks, as in `verify:` (`force: clippy, fmt`; a name that isn't a check's is refused). The steps in the folder run them even when a step's change touches none of their files, where its worker would otherwise sign them as not affected without running them, such as `clippy` on a Markdown-only change ([checks a change doesn't affect](evidence-driven-development.md#checks-not-affected)). A forced check is signed passed or failed, never not affected. As a step's `force=` adds its checks to its `verify=`, `force:` adds its checks to `verify:`, so each model step runs them | `verify=` with them on each model step, as `verify:` gives; the boss forces them on each step it sends that runs them, after the step's own `force=` |
| `wait: overlapping` (or `off`) | v0.56.1 | The plan waits for the running plans that have started and the open pull requests that change the same files, but not for an overlap only in the shared docs ([Overlaps that make no plan wait](#overlaps-that-make-no-plan-wait)) | A `wait: plan N` or `wait: #N` line for each one, added to the draft and again when the plan starts (**Run without waiting** starts it without them); for a running plan that shares the files only through its open pull requests, a `wait: #N` line for each of them |
| `shared: a, b` | v0.56.5 | The shared docs, as `CODEOWNERS` patterns: with `wait: overlapping`, an overlap only in them makes no plan wait. Without the line, README.md and CHANGELOG.md; `shared: []` names none | None |
| `steps: N` or `steps: M-N` | v0.56.1 | How many steps a change gets: at most N, or M to N | None: the model is told it, and the plan check warns |
| `code_timeout: 90m` | v0.56.43 | Minimum for code steps ([Timeouts by role](#timeouts-by-role)) | `timeout=` on code steps with a shorter limit |
| `docs_timeout: 30m` | v0.56.43 | Minimum for documentation steps | `timeout=` on docs steps with a shorter limit |
| `review_timeout: 75m` | v0.56.43 | Minimum for review steps | `timeout=` on reviews with a shorter limit |
| `fan_in_timeout: 45m` | v0.56.39 | Minimum for [fan-in (join) steps](evidence-driven-development.md#fan-in-steps) for up to three branches. Each branch past three adds 5 minutes ([A fan-in's timeout](#a-fan-ins-timeout)) | `timeout=` on joins with a shorter limit, including those added before a pull request |
| `ship_timeout: 3h` | v0.56.43 | Minimum for pull request steps | A longer `timeout=` on pull request steps that set a shorter one |
| `pr_labels: a, b` | v0.56.6 | The labels each pull request step in the folder adds to the pull request it opens, after its own `labels=`, so that the workflows those labels start run before the merge ([Labels for pull requests](#labels-for-pull-requests)) | None: the model is told them, and the boss gives them to each pull request step when it sends it |
| `flaky: a, b` | v0.56.38 | Extra [known flaky tests](#known-flaky-tests) by test ID, such as `pull_reviews::a_test` | None: the folder's agent reads them when a pull request's check fails |
| `models: kind model effort, ...` | v0.56.16 | The model, the reasoning effort or both that each kind of work in the folder runs on: `mechanical`, `docs`, `code` or `design`, as the [model policy](model-policy.md) tells them apart, then a model's name and an effort in either order (`docs claude-sonnet-5.5 high`, `design max`). They hold over the policy's picks, for the steps and for the CI-fix and review rounds of the repository's pull requests ([The owner's models](#the-owners-models)) | None: the model writes them as each step's `model=` and `effort=`, and the plan check warns |

**Since** is the first release that reads the key. A repository can rely on a key only once
every agent that drafts or checks its plans runs that release or later. An agent that doesn't
know a key skips just that key. The plan check and the drafter each warn once per unknown key
and name the reading agent's version. **Releases through v0.56.39** instead leave out the
whole file on an unknown key.

For a bad `squad:`, `steps:`, `*_timeout:`, `flaky:` or `models:` value, the agent
leaves out just that key. The plan check and the drafter each report the reason once, even
if several steps or repositories give the same warning. The report of a pull request's CI-fix
or review round says why `models:` was left out.

Settings › Shared folders and Get started's **Set up more** also say which keys of a linked
repository's file are left out, and why.

A bad `checks:`, `verify:`, `force:` or `pr_labels:` value still leaves out the whole file:
these decide where checks run, which must run and which workflows a label starts. So does a
bad `wait:` or `shared:` value: together they decide which overlaps hold the plan. The draft's
problems say why the file was left out. The file is at most 16 KB, and a link (for `.proofkin`
or for the file) isn't followed.

The time the runtime runs a step's `verify=` checks after its model, those a `verify:`
convention adds among them, counts apart from the step's `timeout=`, on each attempt
([check time and timeouts](check-time.md)): a convention that adds a slow check, such as
`changed`, doesn't use up the timeouts of the steps it adds it to, and each check keeps its
own limit.

The text after the front matter covers everything else, in the repository's own words. The
model follows it. Proofkin doesn't enforce it.

### The whole suite in CI

Issue [#2835](https://github.com/mcbelton/proofkin/issues/2835). Conventions with
`checks: ci` and a `verify:` that names neither `test` nor `claims` (the checks that run the
whole suite) leave the whole suite to the pull request's CI. The drafter tells the model that
each model step runs only the conventions' checks, with `changed` for the tests it adds or
changes, and takes `test` and `claims` out of the `verify=` of each model step it drafts in
the folder. It keeps them on a step that would be left with no check, and where a
`// decision:` line of the plan says why it runs the whole suite (a line that names
`verify=test` or `verify=claims`, or says the suite runs on the worker or locally; one that
leaves it to CI, such as "the pull request's CI runs the whole suite", doesn't count). The
plan check warns of a model step that still runs them, names the step
and offers **Remove verify=test**; with such a `// decision:` line, the warning names it.
Conventions whose `verify:` names `test`, or that don't say `checks: ci`, keep each step's
checks as they are.

### Timeouts by role

Issue [#4402](https://github.com/mcbelton/proofkin/issues/4402). Each timeout setting is
optional. Give it one positive time, as for `timeout=` (such as `90m` or `2h`, at most `7d`).
The minimum applies even in a new folder with no measured times. The drafter is told each
minimum, and Proofkin raises shorter timeouts in the draft. A longer `timeout=` stays. A
step without a `timeout=` gets one only when its default is shorter than the minimum: a
Copilot step, which has an hour, with a minimum over an hour. Claude, Codex and pull request
steps have no limit by default, so they get none: it would only shorten them. For a plan you
write by hand, the plan check warns and offers a fix instead of changing the plan.

A pull request step is **ship**. Among model steps in the folder, one that applies several
steps' work (`apply=a,b`) is a **join**. Naming a step `join` alone doesn't make it one.
Otherwise, a step whose name starts or ends with the word `review` or `reviews` (such as
`api-review`), or whose task starts with the word `Review`, is a **review**. A remaining
step named `docs` or starting with `docs-`, `docs_` or `docs.` is **docs**. The rest are
**code**. Names ignore case and use `-`, `_` or `.` between words. Sign-offs, team,
`@workiq` and availability steps get none of these minimums.

Beside `fan_in_timeout:`, which stays the join's, a repository can state a floor for each other
role of a step: `code_timeout:`, `docs_timeout:`, `review_timeout:` and `ship_timeout:`, each a
time as a `timeout=` writes it:

```markdown
---
fan_in_timeout: 45m
code_timeout: 90m
review_timeout: 60m
---
```

- The floor applies without measured times. It holds for a role with fewer than 10 passing
  steps in the folder too, where there is no p90 to go by.
- It never lowers a longer timeout: a step whose `timeout=` is above the floor keeps it, and
  a step with no limit stays without one.
- Where the folder has a [measured p90](plans.md) for the role, the draft uses the higher
  of the floor and the p90 rounded up to a multiple of 5 minutes, up to `7d`. A p90 of
  73 minutes with `review_timeout: 60m` gives a review at least 75 minutes; a p90 of 40
  minutes gives it at least 60. Like the floor, it adds no `timeout=` to a step whose
  default is at least as long.
- A bad value leaves out just that key, as for `fan_in_timeout:`.

### A fan-in's timeout

Issue [#3827](https://github.com/mcbelton/proofkin/issues/3827). A fan-in (join) step
resolves conflicts between its branches and runs its checks on a busy worker, so it often
runs longer than a 15 or 20 minute `timeout=`, and each timeout costs a rerun of the whole
join. A repository's conventions can state the timeout its fan-ins need in a settings line of
`.proofkin/plan-conventions.md`:

```markdown
---
fan_in_timeout: 45m
---
```

A fan-in of N branches then needs at least `fan_in_timeout` plus 5 minutes for each branch
past three: 45 minutes for up to three branches, 55 for five, 65 for seven. The branches are
the steps it names in `apply=`; one that it only runs `after` doesn't count. The drafter tells
the model this rule, and a join that the conventions add before a pull request step gets that
`timeout=` when it is over the hour the join has by default.

The plan check warns when a fan-in step's effective timeout is shorter than that. The
effective timeout is the step's own `timeout=`, or the default step timeout when it sets none:
an hour for Copilot, the longest one of its runs may take. So with `fan_in_timeout: 45m`, a
Copilot fan-in with no `timeout=` is warned of only from seven branches. Claude and Codex runs
have no default limit, so their fan-ins with no `timeout=` aren't warned of. The warning names
the step and the minimum, ends with `(fan_in_timeout: 45m)`, as
[How the plan check warns](#how-the-plan-check-warns) describes, and offers to set the
minimum. It warns only about steps in folders whose repository's conventions have the
`fan_in_timeout:` line. The separate p90 warning applies with or without that line.

A `timeout=` is at most 7 days. Where the minimum for a fan-in's branches is longer, such as
four branches with `fan_in_timeout: 7d`, no `timeout=` meets it: the warning says so and offers
no fix, and a join that the conventions add gets `timeout=7d` and the same warning. Join fewer
branches, or shorten `fan_in_timeout:`.

## Where the drafter finds them

The drafter reads the file from the boss's clone of each repository linked to the profile
(`repo link`). It reads them in the web UI, in `plan draft` and in the `draft_plan` MCP
tool. A step follows the conventions of the repository its folder is linked to. That is the
repository its peer (or each connected member of its squad) reports for the folder, or else
the linked repository with the folder's name.

A plan in a [project](plans.md#projects-an-app-of-several-repositories) follows the
conventions of that project's repositories only, and none when they have none
([#4421](https://github.com/mcbelton/proofkin/issues/4421)). This holds for a draft for a
project, or of a change to a plan that has a `project:` line, for the plan check, and for
what the boss gives the steps as the plan runs, such as `pr_labels:`. Another linked
repository's conventions are neither told to the model nor applied, even to a step in a
folder of that repository. A plan in no project follows those of every linked repository its
folders are in.

When only peers hold one of the project's repositories, so that none of the boss's linked clones
is of it, its conventions are read from the copy that
[Connect a repository](connect-repository.md) keeps for the boss (`repo-connect/reading` in the
profile). The boss brings that copy up to date first, as it does a linked clone. A
[work repository](work-repositories.md)'s copy is read only on a company-managed machine. If the
conventions of one of the project's repositories can't be read, the draft goes on without them,
and its first lines name the repository and say why:

```text
// Drafted by copilot (claude-opus-5.5): Export the orders as CSV
// Drafted without the plan conventions of acme/web, which weren't read: no clone of it is linked here, and Connect a repository has no copy of it
```

They say so too when the file is there but can't be used, and the draft's problems then have the
error. A repository that was read and has no conventions gets no such line. To have them read,
connect the repository (`proofkin repo connect`) or link it (`proofkin repo link`), then draft
again.

Before it drafts, the boss fetches each of these clones, as a task's agent does before a task
starts, and the drafter reads the file as the repository's default branch has it on origin
(`origin/main`), at the commit the fetch brought: not from the clone's working copy, which
may be behind, have local changes or have another branch checked out
([#2277](https://github.com/mcbelton/proofkin/issues/2277)). So a draft follows the
conventions the repository has now, with no `repo sync`. The draft's first lines name the
commit it read, one line for each repository whose conventions it read:

```text
// Drafted by copilot (claude-opus-5.5): Export the orders as CSV
// Drafted with the plan conventions of acme/shop at 1a2b3c4 (origin/main)
```

If the fetch fails, the line names the commit `origin/main` was last fetched at, and the
draft's problems warn about the clone (below). A clone with no `origin/main` is read at its
own `main`, and its line ends with `(main)`; a linked folder that isn't a repository of its
own is read from its files, as before, with no commit to name.

The boss brings each of these clones up to date before it reads them: it fetches the
repository's branch and moves the clone up to it where that is safe. Before a draft it
updates the clone of every linked repository; before the plan check, the clone of each
repository the plan's folders use, and of each repository of its project; and while it runs,
every linked clone every 10 minutes.
Connect a repository's copies of the projects' repositories are updated every 10 minutes too, as
a [scheduled](plans.md#scheduled-plans) or resumed run reads them as they are, and before a draft
or a check of a plan in their project. `proofkin schedule add` does so for a plan in a project
even when no web UI runs.
An update reuses a fetch from the last minute, so a plan checked as you type doesn't fetch
each time. A clone on Azure Repos is updated with the account its repository was connected
with, as a task's is.

It never moves a clone whose update would overwrite local changes, that has another branch
checked out, or whose branch has commits the repository's hasn't, nor one a task works in.
Such a clone, or one it can't fetch, is read as it is wherever its working copy is read,
such as by the plan check; the drafter reads origin's branch as above. The draft's problems
and the plan check warn once for the clone, naming it, its commit, how long ago that was
made, and why, and the feed says so once:

```text
Reading an old copy of folder 'shop' (acme/shop): its clone in /home/alice/.proofkin-repos/alice/shop stays at commit 1a2b3c4, made 3 days ago, not brought up to date with its repository: it has branch fix-login checked out, not main
```

It is a warning: the plan still runs, and the plan check compares it with the conventions of
the clone as it is. See
[the boss's linked clones](lifecycle.md#linked-clones).

### In a project

Issue [#4421](https://github.com/mcbelton/proofkin/issues/4421). Which repositories' conventions
a draft and a plan check use depends on whether the plan is for a
[project](plans.md#projects-an-app-of-several-repositories):

- **With a project** (`project` in the draft's request, `--project` in `plan draft`, or
  `project:` in the plan), they use the conventions of that project's repositories only, and
  none when those have none. The conventions of any other linked repository, such as one the
  project doesn't name, reach neither the prompt nor the plan: no squad, `verify=`, claim,
  `checks:` line, wait or model setting from it. Nor do they appear in the draft's header, or
  as a departure warning in the plan check, so a plan that the project's own repositories
  allow is not warned against another repository's rules. A documentation-only plan for a
  project whose repositories have no Rust therefore gets no Rust claim and no
  `verify=changed` from a repository outside it.
- **Without a project**, they use the conventions of every repository the profile links, as
  before.
- **When the model picks the project** of a draft asked for in none, its prompt had every linked
  repository's conventions, but the draft gets, and its header and warnings name, that
  project's only. The header says which of the project's repositories weren't read. To have the
  model told only the project's conventions, ask for the draft in that project.
- **The header names the ones used.** The draft's `// Drafted with the plan conventions of
  ...` lines name only the repositories whose conventions it read, so with a project they name
  only that project's repositories.

When only peers hold a project's repository, with no clone of it on the boss ([Connect a
repository](connect-repository.md) with peers only), its conventions are read from the copy
Connect reads, at its commit, and the header line names that commit. When that copy can't be
read, the draft says the conventions of that repository weren't read, in its header, rather
than leaving it out as it does for a repository that has none. The plan check warns of each such
repository of the plan's project in the same words, in the web UI, the console's `/plan` and
`proofkin schedule add`, and gives the error of a file that can't be used:

```text
Checked without the plan conventions of acme/web, which weren't read: no clone of it is linked here, and Connect a repository has no copy of it
```

## How the drafter applies them

1. **It tells the model.** The prompt gets a **Plan conventions** section with each linked
   repository's conventions and their text ([in a project](#in-a-project), only its
   repositories'), the model and effort each kind of work gets among them (`models:`), which
   the model writes as each step's own ([The owner's models](#the-owners-models)).
2. **It applies them to the plan the model writes**, before the plan check, so the check
   sees the plan you'll run:
   - A step in the folder runs on the conventions' squad (`#squad:folder`), unless your
     goal, or the plan you asked to change, names the peer or squad it runs on.
     Sign-offs, team steps, `@workiq` steps and steps with a fallback squad keep who runs
     them. If the profile has no squad of that name, the steps stay where they are, with a
     warning.
   - Each model step in the folder gets the conventions' `verify=` checks it doesn't
     already have.
   - Each step with a [minimum timeout for its role](#timeouts-by-role) gets at least that
     much time. One whose default is long enough, or that has no limit, gets no `timeout=`.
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
     `wait: plan 175` when files that the text of plan 175's steps says they change overlap
     with its own, as those steps may still change them.
   - A comment says which conventions changed the plan:
     `// Plan conventions of proofkin (mcbelton/proofkin, .proofkin/plan-conventions.md) applied`.
     The commit they were read at is named in the draft's first lines
     ([where the drafter finds them](#where-the-drafter-finds-them)).

The plan is still yours to change before **Run plan**. Board items' **Plan it** applies them
the same way to the plan it writes, without a model, and adds a pull request step where they
ship through pull requests
([Board items](board-items.md#plan-it-and-the-plan-conventions)). Conventions only shape the draft,
except `checks: ci`, which also guides the review rounds and CI fixes of the repository's
pull requests, whatever the plan's own `checks:` line says, `models:`, which those rounds also
pick their model and effort within ([The owner's models](#the-owners-models)), and
`pr_labels:`, which the boss gives every pull request step in the repository's folders when it
sends it ([Labels for pull requests](#labels-for-pull-requests)), and `flaky:`, which the folder's agent reads
when a pull request's check fails ([Known flaky tests](#known-flaky-tests)).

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
values, so `models:` is left out, with a warning that says the form that works. The whole
`models:` key is also left out for a kind of work the policy doesn't know, a kind with neither
a model nor an effort or with two of either, a word that is neither a model's name nor an
effort, or a kind given twice.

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
  model=claude-sonnet-5.5 effort=high (docs work)**. A step whose agent sets a model
  (`agent=`, the `model:` of its agent's file) runs on that model, so it isn't warned and gets
  no fix that would override it ([#2340](https://github.com/mcbelton/proofkin/issues/2340)).
- **A pull request step's CI-fix and review rounds** take them too, for the kind of work each
  round is (a fix of the claims alone is `mechanical`, a review on documentation `docs`), as
  the round's checkout of the pull request has them, where the peer running the round offers
  them ([pull request rounds](model-policy.md#pull-request-rounds)).

## Recommended Factory agents

Beside the conventions, the plan check and the drafter recommend a proven
[Factory agent](agent-factory.md#recommended-agents-in-plans) for a model step it suits
([#3048](https://github.com/mcbelton/proofkin/issues/3048)), with the matching rules Lead
uses ([#3046](https://github.com/mcbelton/proofkin/issues/3046)). It does so when a plan is
created and when it is edited.

- Each recommendation says why the step matches and which access the agent's release asks
  for (folder access, MCP servers, checks and Microsoft 365 sources). **Accept** it to write
  `agent=name@version` on the step, **Change** it to pick another proven agent that suits
  the step, or **Decline** it to keep the step as it is.
- A step that already has an `agent=` is never recommended another one. A step with no
  match gets no recommendation.
- A pinned release is the one the preview shows and the one that runs. The run rechecks that
  it is still eligible and never substitutes another: an unavailable release is reported on
  the plan check and the step's card with the reason, and the step doesn't start.
- A step's `agent=` that sets a model is already treated as having one, as in
  [The owner's models](#the-owners-models), so an accepted agent needs no `model=` fix.
- The step's signed task evidence names the release it ran as: the agent, its version, the
  release's manifest hash and who released it.

## Steps that need their machine

A step a model runs, pinned to a peer on your allowlist (`build @w1:app Build it`), doesn't
fail when its peer is offline, on standby or asleep
([#1943](https://github.com/mcbelton/proofkin/issues/1943)).
It waits a grace period, `move-after=N` minutes on the step (1 to 1440, 10 by default),
then moves to a squad it can run in: the squad most of the plan's other steps in its folder
run on or fall back to, else the folder's `squad:` convention, else `#any`, the peers that
share the folder with the access the step needs. Its card says where it moved and why
([a pinned step follows its squad](plans.md#plan-move)). When the step makes the branch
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
the boss's [automatic resume](plans.md#what-the-boss-does-by-itself) gives that peer up
to an hour to come back. `pin=strict` takes neither `or #squad` nor `move-after=`, and the
plan check refuses it on a squad step, a sign-off, a pull request step and a team step.
`pin=own` works the same, and also refuses a peer that isn't your own or isn't on a
company-managed machine, for the steps after it too. `pin=own:devboxes` also refuses one that
isn't in squad `#devboxes`.

When the model drafts a plan, a step runs on the `squad:` convention unless your goal names
its peer or the step says `pin=strict`: plan conventions leave a `pin=strict` step on its
peer, and the plan check doesn't warn that it departs from `squad:`. So name the peer in
your goal (`run the benchmarks on @w1 with pin=strict`) to have the model write it that way.
The text after the front matter can say which of the repository's steps need their machine,
and the model follows it.

## A member at its hourly limit

Each member runs at most its owner's [hourly limit](internet-p2p.md#hourly-limit) of the boss's
tasks in any hour: by default 60 when the member's owner allowed the boss as one of their own
peers (`proofkin peers allow <boss> --delegate --own`), 5 when the boss is another person's
peer, and 20 otherwise. A pull request step's CI-fix, review and conflict rounds on its branch
count once, as the step's task. The member's owner changes the limit with
`--tasks-per-hour N`, and a running agent applies it from the boss's next task
([while the agent runs](internet-p2p.md#hourly-limit)).

The boss keeps where each member's limit stands, from the member's reports and the tasks it
sent since, and sends no member a step the member would refuse for it
([members' hourly limits](plans.md#plan-hourly-limit)):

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

With `wait: overlapping`, three kinds of overlap add no `wait:` line. The plan check still
lists the first two, as notes that say why, with no fix to wait for them.

**Only in the shared docs.** Most plans change README.md with their docs, so waiting for
every overlap there would run a repository's plans one at a time. When the only files a plan
shares with a running plan or an open pull request are shared docs, it doesn't wait for it.
If their pull requests then conflict there, the later one's
[pull request step](pull-request-steps.md)
updates its branch and resolves the conflict. An overlap in any other file still adds its
wait, even with shared docs beside it: its warning counts the files it shares and how many of
them are shared docs, for example *Shares 2 files with plan 1381 (Track runs in Azure Boards),
1 of them a shared doc, which makes no wait: ...*, and lists the files under it, those that
make the plan wait first, then the shared docs, apart
([#2739](https://github.com/mcbelton/proofkin/issues/2739)). The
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

Drafts change only the shared docs the repository has. The drafter reads which of them, a
pattern without a wildcard, no file on the repository's branch matches, such as a
CHANGELOG.md the default list names in a repository that keeps none, and is told no step
changes or creates it. A draft whose step changes one anyway goes back to the model with an
error such as *CHANGELOG.md isn't in acme/app: this step would create it*, unless the owner's
goal or note names the file.

A file a step names by its name alone, such as `70-live.js`, counts as the path the plan
names that ends with it, such as `ui/app/70-live.js`: an overlap names it once.

Before a step has a commit, the files it changes are a guess from its text: a path counts
only in a *Change*, *Add … to*, *Edit*, *Remove … from*, *Create* or *Fix what you find in A,
B and C* sentence, or a list under one, such as *Change src/mcp.rs: …*. A path a sentence only cites, such as *the claims file
that scripts/evidence.py reads* or *as src/x.rs does*, or says not to change, such as *don't
change src/x.rs*, makes no overlap at all, so no wait. Once a step has a commit, the files
that commit's diff changed replace the guess, and a step with an open pull request counts
that pull request's diff
([which paths count](plans.md#plans-that-wait-and-plans-that-touch-the-same-files)).

**With a plan that hasn't started.** A plan running here none of whose steps has started,
because its `wait:` lines still hold it, makes no plan wait: a plan that waited for it would
also wait for everything it waits for. Instead, when a plan that hasn't started is about to
start (its `wait:` lines are met, or it has none), the same check runs again before its first
step is sent, against the plans that have started by then, and the plan waits for each one it
overlaps. Plans that reach their start at once go in order: the higher
[priority](plans.md#plan-priority) first, then the order their owner set by hand in the
Plans view, then the one run first; the check makes the plan wait as well for each
overlapping plan ahead of it. Those waits hold it as its `wait:` lines do: its card says what
it waits for and the files that make it wait (*Waiting for plan 1381 (Track runs in Azure
Boards) to finish and merge its pull requests: both change ui/app/70-live.js*), as does the
tooltip of its `wait:` line in the plan view, and **Start without waiting** starts it anyway,
next to **Not a real overlap** on each wait made from an overlap. A `wait: plan N` line and a
wait added with **Run after it** name their files the same way, without the shared docs. Each
wait the check adds keeps, for each of its files, the step of each plan whose sentence says it
changes the file, with that sentence, which its card shows under the wait, so that you can
tell a real overlap from a path a step only cites; **Not a real overlap** on one that isn't
real clears it alone, and the check doesn't make the plan wait for the same again unless they
share another file by then
([#2346](https://github.com/mcbelton/proofkin/issues/2346),
[clearing a wait](plans.md#plans-that-wait-and-plans-that-touch-the-same-files)). So
whichever of two overlapping plans starts first goes first, and the other waits for it: they
never run at once. The plan check's note says so, for example: *Shares 1 file with plan 668
(Attach images): plan 668 hasn't started, so it makes no plan wait: whichever of the two
starts first goes first, and the other waits for it when it starts, as the plan conventions of
proofkin (mcbelton/proofkin) say (wait: overlapping)*, with the file it shares under it.

**With a plan that can't change files any more.** Once every pull request a running plan
opened has merged, and none of its remaining steps can change files, it makes no
plan wait: a plan that only waits for a sign-off after its pull request step holds nobody. A
wait the check at a plan's start added for it ends then too, and the waiting plan's card says why
([when it ends](plans.md#plans-that-wait-and-plans-that-touch-the-same-files),
[#4172](https://github.com/mcbelton/proofkin/issues/4172)). A sign-off whose approver can send
back a step that can change files (it follows that step, and isn't `changes=0`) still makes
them wait, as does any step left that can change files, whatever files its text names. A
`wait: plan N` line, also one a
draft got for an overlap, still waits for the whole plan.

Any other overlap, with a plan that has started or with an open pull request, adds its wait.

**With a pull request the plan supersedes.** A pull request a `supersedes:` line names
(`supersedes: #2502`) makes no wait, whether the overlap would add it or a `wait:` line
writes it: it closes only after this plan's pull request merges, so a plan that waited for it
would wait for ever. The plan check refuses a `wait:` line for one. Its overlap with the plan
isn't listed as a wait. The plan's pull request names the superseded ones, and the boss
closes each that is still open when ours merges
([pull requests a plan supersedes](pull-request-steps.md#pull-requests-a-plan-supersedes)). The
drafter writes the line when the goal says the plan takes over pull requests, naming each one
the goal names.

### A plan that waits for nothing

Issue [#2577](https://github.com/mcbelton/proofkin/issues/2577). The conventions add the
overlap waits when the plan starts, so deleting a drafted plan's `wait:` lines doesn't stop
them, and neither does its [priority](plans.md#plan-priority): an urgent plan waits for
overlapping work too. A plan with the line `wait: off` waits for nothing: drafting adds no
`wait:` line to it, and the check at its start makes it wait for nothing, so it runs beside
the overlapping work, and their pull requests may conflict. `wait: off` can't go with
another `wait:` line, and the line is kept with the plan, so it holds after a restart or a
resume. **Run without waiting** on the plan check's overlap warning, beside **Run after it**,
replaces the plan's `wait:` lines with it. For a plan with `wait: off`, the warning says it
waits for nothing, and **Run after it** replaces that line with the wait. A plan that already
waits for overlapping work starts at once with **Start without waiting** on its card; an
urgent plan's card says, in the line under its title, what it waits for and why, with that
button. The conventions' own `wait: off` is different: it turns the overlap waits off for
every plan of the repository. The plans [Fix main first](fix-main-first.md) starts never wait for
overlapping work: they get `wait: off` from the boss, or, when they wait for something else, such
as a release's issue, start once that is over
([what the plan doesn't wait for](fix-main-first.md#what-the-plan-doesnt-wait-for)).

### A plan that takes over pull requests

Issue [#2529](https://github.com/mcbelton/proofkin/issues/2529). A plan that redoes another
pull request's work, such as a Dependabot update whose CI fails, names it on a `supersedes:`
line: `supersedes: #2502, #2506` (`#N` in the repository of its steps' folders, or
`owner/repo#N`). Those pull requests make no wait: `wait: overlapping` adds none for them,
when the plan is drafted or when it starts, and the plan check shows no overlap with them,
since each closes only once the plan's own pull request merges. The other open pull requests
that change the same files still make it wait. The plan check refuses an entry that isn't
`#N` or `owner/repo#N`, one named twice, and a `wait:` line for one of them. When the goal
says the plan takes over pull requests, the drafter writes the line, naming each one the goal
names, and no `wait:` for them.

The plan's pull request names them in its description, after the issues it closes:
*Supersedes #2502, #2506.* (`#N` in its own repository, `owner/repo#N` in another). Once it
merges, the boss checks on GitHub that it merged from its step's branch, then comments on
each superseded pull request of the same repository that is still open, *Superseded by #N,
which merged*, with its link, and closes it. A Dependabot or Renovate pull request gets the
comment only, since its bot closes it itself once the update is on the base branch, and would
take one closed for it as the update declined. One whose comment fails stays open. Those already
merged or closed stay as they are, and so do those of another repository, which no pull
request of the plan replaced. Only the boss's own runs close them, not a team run it leads
for a peer, and only on GitHub: on Azure Repos `#N` names a work item, so the description
doesn't name them either. A peer before v0.56.19 opens the pull request without the line,
and the step's card says so; the boss still closes them.

The boss can also write such plans for a linked GitHub repository's Dependabot and Renovate
pull requests: turn it on per repository in Settings › Merging or with
`proofkin repo deps on --repo R`, and it takes over, every half hour, each whose CI fails;
`proofkin repo deps take N --repo R` takes one over now. The plan's first step that runs a
model gets the pull request's failing jobs and the ends of their logs in its text. A major
version update waits for its owner. One whose CI passes needs no plan: the boss merges it
once its diff changes only the packages it names. See
[Dependency bots' pull requests](pull-request-steps.md#dependency-bots-pull-requests).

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
waits for every part of the Windows tests and then for `test-windows`, which checks the
claims on their results (#2059). A check run from them that failed gets a CI-fix round with
its job's log, like any failed check ([Labels](pull-request-steps.md#pull-request-labels) and
[the checks a label starts](pull-request-steps.md#labeled-checks)).

The line names at most 10 labels, each at most 50 characters, with no comma. On Azure Repos,
they are the pull request's tags, and start no pipeline
([Reviewers and tags](azure-devops.md#tags)). A peer on a release before v0.56.6 opens its pull
requests without the labels: the step's card says so when the boss sends it to one.

## Known flaky tests

`flaky: pull_reviews::a_test, ui::another_test` names tests of the repository that are known
to be flaky (#3617), for the repository's pull requests. The agent already knows the tests
named in the open `flaky` issues of [Fix main first](fix-main-first.md#known-flakes-in-pull-request-steps);
this line adds more. A test is a **known flake** if either names it. If the conventions can't
be read, the issues alone count.

When known flakes explain every failure, the pull request step re-runs the workflow's failed
jobs once, before any CI-fix round and without spending one. Its card names the tests and
their [sources](pull-request-steps.md#known-flakes). Any other failure, or a
re-run that fails again, starts a CI fix as usual, and its prompt names the known flakes it
must leave alone ([Pull request steps](pull-request-steps.md)). The line doesn't change
drafted plans. Take a test off the line once its fix has shipped: it is an ordinary failure
again.

## How the plan check warns

A plan you write by hand, or change after drafting, is checked against the conventions of
its steps' folders too, read from the boss's clones once it has brought them up to date (see
[Where the drafter finds them](#where-the-drafter-finds-them)). A plan with `project:` is
checked against its project's repositories' conventions only ([in a project](#in-a-project)).
The plan check warns where it
departs from them, and never refuses to run it. Each departure warning ends with the convention it is
about, as the file writes it, and offers a fix where there is one. Warnings show where the
plan check's other warnings do: under the plan in the web UI (the composer and the plan
editor), and in the console's `/plan`.

| Departure | Warning ends with | Fix |
|---|---|---|
| A step in the folder runs on another peer or squad (not a sign-off, team or availability step, or one that falls back to the squad). Only when the profile has the squad. | `(squad: devboxes)` | **Run on #devboxes:folder**, which moves each such step of the folder there, unless the step falls back to another squad (`or #squad`); none where the plan wouldn't parse with them there |
| A model step lacks some of the `verify:` checks | `(verify: fmt, clippy)` | **Add verify=...** |
| With `checks: ci` and a `verify:` without `test` or `claims`, a model step runs the whole suite (`verify=test` or `verify=claims`). The warning names the step, and the plan's `// decision:` line that says why, if it has one ([The whole suite in CI](#the-whole-suite-in-ci)) | `(checks: ci)` | **Remove verify=...**, when the step keeps other checks |
| The plan's `checks:` line, or the profile's default when it has none, runs checks elsewhere | `(checks: ci)` | **Set checks: ...** |
| In a folder whose conventions ship through pull requests (`checks: ci` or `pr_labels:`), no step opens a pull request: the warning says the work stays on the workers' branches | `(checks: ci)`, else `(pr_labels: windows)` | **Open a pull request on #devboxes:folder**, which adds `ship after <its last steps> pr #devboxes:folder labels=windows <title>`; work on separate branches is joined first (`join after a,b #devboxes:folder apply=a,b verify=... Join the work of a and b`, with the `timeout=` that `fan_in_timeout:` gives it when that is over an hour), and the pull request comes after the join and the last steps. None when no such plan parses |
| A step's effective timeout (its `timeout=`, or when it sets none, an hour for a Copilot model step and no limit for Claude, Codex and pull requests) is shorter than [its role's minimum](#timeouts-by-role). No warning for a role without a minimum. | The setting, e.g. `(review_timeout: 75m)` or `(fan_in_timeout: 45m)` | **Set timeout=...**, the minimum for the role, including any extra time for a join's branches. None when that is longer than the 7 days a `timeout=` may be: the warning says so |
| A change has more or fewer steps than `steps:` allows. A change is a pull request step and the steps it comes after. A plan without one is one change. | `(steps: 3-5)` | None |
| A model step names neither a model nor an effort (`model=`, `effort=`), nor does its plan (`model:`, `effort:`), nor does its agent set a model (`agent=`), where `models:` gives kinds of work their own | `(models: docs claude-sonnet-5.5 high, design max)` | **Add model=... effort=... (docs work)**, one for each kind of work |
| With `wait: overlapping`, a running plan that has started, or an open pull request, changes the same files, not only shared docs, and the plan could wait for it | `(wait: overlapping)`, on the overlap warning, which counts the files it shares and lists them under it, those that make the plan wait first and the shared docs apart, then says that the conventions add this wait when the plan starts, even without a `wait:` line, so deleting its `wait:` lines doesn't stop it | **Run after it**, or, when the files come only from a running plan's open pull requests, **Wait for #N** for each of them, then **Run after plan N**; and **Run without waiting**, which replaces the plan's `wait:` lines with `wait: off` ([A plan that waits for nothing](#a-plan-that-waits-for-nothing)) |

The check offers a fix for every convention warning it can fix, the squad's among them (**Run
on #devboxes:proofkin**). Each warning that applying the conventions resolves also offers
**Apply the conventions**, which does them all at once: the squad, `verify=` (less the checks
that run the whole suite where CI runs it), the `checks:` line and the pull request step with
its `pr_labels:`, as the drafter applies them. It replaces the plan only if it is still the
text the check read; one you edited since keeps your edit, and its new check offers the fix
again. The `models:` warning has only its own fix, and a warning it can't fix, such as a step
count outside `steps:`, shows without one. **Plan it** on a board item ([Plan it and the plan
conventions](board-items.md#plan-it-and-the-plan-conventions)) already writes its plan with
the conventions applied, though the check still reports skipped keys. The
plan a person writes by hand, or an older **Plan it** plan, gets these warnings and fixes.

An overlap that makes no plan wait, only in the shared docs or with a plan that hasn't
started, shows as a note with no fix
([Overlaps that make no plan wait](#overlaps-that-make-no-plan-wait)). Those only in the
shared docs fold into one info note at the end of the check, which ends with the `shared:`
line, `(shared: README.md, CHANGELOG.md)` for a file without one. One with a plan that
hasn't started ends with `(wait: overlapping)`.

## What a run's bottleneck flags suggest

Issue [#2267](https://github.com/mcbelton/proofkin/issues/2267). The boss keeps a
[ledger of each plan run](run-ledger.md), `runs/<id>/metrics.json`: where each step's time went
(the plan's waits, a free slot, its member, its model, each check, the pull request's CI), how
often it was placed, moved or cancelled, and what its tasks used. It never holds a prompt or an
output. From a run's ledger the boss finds the run's **bottlenecks**: where it waited, tried a
step again or spent premium requests that a different plan would have saved. Each is a
**flag**. It has its evidence (the step, round, member, model, check or wait it is about, its
numbers and the threshold they passed), says what it found in words (`says`) and gives the
change that would have helped (`fix`), in the plan's own terms. `proofkin runs stats` prints a
run's flags under it, the web UI's **Performance** view shows them, and `GET /api/runs/stats`
answers them as `runs[].bottlenecks` ([Stats](run-ledger.md#stats)).

What a flag suggests is what a repository's conventions decide: how large a step is, how many
attempts it gets, which model each kind of step runs on, where checks run and how much capacity
its squad has. The flags say which of them cost a run most. People write the conventions.

### They go to the retrospective as facts

When a plan finishes without being cancelled, the boss gives its
[retrospective](plans.md#plans-learn-from-their-runs) the run's flags with the other facts
about the run: `bottlenecks`, each flag with its evidence, `says` and `fix`, or `null` for a run
that kept no ledger. A flag keeps only names, counts and times, and words of the boss's own:
never a prompt, an output or what a person said. The model is asked to learn from the flags the
conventions plans should follow: how large a step is, how many attempts it gets, and which
model each kind of step runs on. Its lessons go to the `plan-lessons` topic, and the drafter
reads up to 20 of them as advice for the plans it writes: pinned lessons first, then the most
confirmed, then the newest. With `retro: off` in a plan, or `proofkin plans retro off`, there is
no retrospective, so no model gets the flags; they still show in the stats.

A flag changes no plan and no conventions file, and a lesson doesn't change the plan check.
Conventions are written by people: a flag that keeps coming back in `proofkin runs stats`, or a
lesson that later runs keep confirming, is what to write in `.proofkin/plan-conventions.md`,
so that the drafter applies it to every plan it writes for the repository's folders.

### What each flag finds

A run's flags come from what its ledger says the run recorded itself, not from the runs it
resumes, in this order. Each threshold is a named constant in `src/run_bottlenecks.rs`.

| Flag | Raised when | Its evidence |
|---|---|---|
| `placed_often` ([#2266](https://github.com/mcbelton/proofkin/issues/2266)) | A step, or the rounds of its pull request once it is open, was placed on a member more than 3 times within 10 minutes: the busiest 10 minutes of its placements count. A sign-off isn't placed on a member. | `step`; `rounds`, whether they were its pull request's rounds; `members`, in the order placed; `placements` and `within_ms`; the `moves` and `refusals` between them; `more_than` (3) and `window_ms` (10 minutes) |
| `many_cancellations` | 3 or more of the run's tasks were cancelled by their step's timeout or by a pause. Cancelling the run isn't counted. | `cancellations`, `by_timeout` and `by_pause`; `steps`, the most cancelled first; `at_least` (3) |
| `model_time_cap` | A task's model ran into the cap on one model run, 1 hour, in an attempt, and the task went on in another attempt or ran out of them. A last attempt that went on once past the cap and then finished isn't flagged. The attempt ran at least 55 minutes before its model timed out: a model that timed out sooner (its provider's request timing out, or a provider without the cap) didn't run into it. A pull request's rounds try again their own way and aren't counted. | `step`, `member` and `model`; `attempts`, those used, and `capped`, those the cap stopped; `finished`; `cap_ms` (1 hour) |
| `suite_in_round` ([#2246](https://github.com/mcbelton/proofkin/issues/2246)) | A round of a pull request step ran the folder's whole test suite on its member, its `test` check or the claims gate's `claims`, though the pull request's CI runs the checks: a CI-fix round of the step shows it does. | `step`, `round`, `round_kind`, `member` and `model`; `check`, `runs` (how often it ran in the round) and `ms` |
| `member_wait` ([#2260](https://github.com/mcbelton/proofkin/issues/2260)) | A step waited for its member, away, paused or reconnecting, more than its grace, 15 minutes, in all. A sign-off doesn't wait for a member, nor does an availability step that waits for its peer to finish its work. | `step`; `member`, the one it waited for most once placed there (`null` when it waited at the boss); `waited_ms`; `grace_ms` (15 minutes) |
| `slot_waits` | The run's steps waited 30 minutes or more in all for free slots or hourly limits. | `waited_ms`; `places`, each member they waited at (`null` for the boss) with its `ms`, the longest first; `at_least_ms` (30 minutes) |
| `slow_check` | A check took more than 2 times its member's median for it, and at least 5 minutes more. The median is of the member's last 5 passing runs of the check in other runs, in the 14 days before this one started, and needs 3 of them: a check with fewer isn't flagged. A step's slowest run of the check on a member counts. | `step`, `round` (when it ran in a pull request's round), `member` and `model`; `check`, `passed` and `ms`; `median_ms` and `earlier_runs`, the runs it is of; `times` (2), `margin_ms` (5 minutes) and `needs_runs` (3) |
| `docs_on_costly_model` | A model step changed only documentation on the run's most expensive model: the one whose tasks report the most premium requests per attempt in the run, when that is more than 1, a standard model's. A run whose tasks report no premium requests has none. | `step`, `member` and `model`; `files_changed`; `premium_requests`, the step's; `premium_per_attempt`, the model's in the run; `more_than` (1) |
| `shell_tests` ([#2470](https://github.com/mcbelton/proofkin/issues/2470)) | A step's models ran tests in their shell for at least 25% of their model time and at least 5 minutes, as their members [timed each attempt](run-ledger.md#time-inside-a-model-attempt). | `step`, and the `member` and `model` of the task whose models ran tests the longest; `test_ms`, `model_ms` and `share_percent`; `at_least_percent` (25) and `at_least_ms` (5 minutes) |
| `loaded_machine` ([#2470](https://github.com/mcbelton/proofkin/issues/2470)) | A member's processor was at or above 90% in at least 25% of the load samples its member took, one every 30 seconds and at least 4, while the run's models ran there beside other tasks: not an attempt that ran alone, busy with its own builds and tests. | `member` and `steps`; `busy_samples`, `samples` and `share_percent`; `cpu_avg`, `cpu_peak` and `other_tasks_peak`; `busy_cpu` (90), `at_least_percent` (25) and `at_least_samples` (4) |
| `rate_limits` ([#2470](https://github.com/mcbelton/proofkin/issues/2470)) | The run's model turns waited 5 minutes or more in all on their providers' rate limits, where the providers report them. | `waited_ms` and `retries`; `waits`, each step on a member with its `ms`, the longest first; `at_least_ms` (5 minutes) |

### What they suggest

**Step size.** One Copilot model run stops after an hour, and its step goes on only in another
attempt, or, once, past its last attempt while its model is still at work: it acted in the last 5 minutes or changed files ([model picks](model-policy.md#the-policy)). `model_time_cap` says a task ran into that
cap, and suggests splitting the step into smaller steps whose model each finishes within the
hour. `many_cancellations` suggests the same for steps whose `timeout=` cancelled their tasks:
smaller steps that each finish within it. In the conventions, `steps: M-N` sets how many steps
a change gets, so a change cut into smaller steps needs room for more of them, and the text
after the front matter can say when to split (*a step that needs more than an hour of its
model's time is split*).

**Attempts and time limits.** A model run that stops at the cap uses up an attempt, and the next
one goes on from what it changed. `model_time_cap` suggests one more attempt than the task
used, `attempts=3` for a task that used 2, up to the 5 a step may have; a task that used 5 is
only told to split the step. `many_cancellations` suggests a longer `timeout=` where timeouts
cancelled at least as many tasks as pauses did and, where pauses cancelled more, holding the
steps before they start with a sign-off (`approve`) or a `wait:` line, rather than pausing them
while they run: each pause cancels its task. No key sets attempts or time limits. The text
after the front matter can say which steps get how many (*a step whose model needs more than an
hour gets `attempts=3`*), and the drafter follows it. Proofkin doesn't enforce it.

**Models for each kind of step.** `docs_on_costly_model` suggests a cheaper model for a step that
changed only documentation: the cheapest the run used, else `model=claude-sonnet-5.5`. That is
a kind of work `models:` gives its own model. `models: docs claude-sonnet-5.5 high` has the
drafter give every documentation step in the folder that model and effort, and the review and
CI-fix rounds of its pull requests take it too, unless the goal, a plan's own `model:` or a
step's `model=` names another ([The owner's models](#the-owners-models)). The same line gives
`mechanical`, `code` and `design` work theirs.

**Where checks run.** `suite_in_round` suggests leaving the suite to the pull request's CI:
`checks: ci`, so that the review and CI-fix rounds of the repository's pull requests run only
the tests they add or change, and `verify=fmt,clippy,changed` on the step that makes the
branch, which a `verify: fmt, clippy, changed` convention adds to each model step of the folder
(with the folder's own names for its checks). A folder's owner says which of its checks the
pull request's CI also runs (`proofkin share checks <folder> --ci claims,test`), and `checks: ci`
leaves those to it. `slow_check` suggests running the step where the check runs at its usual
speed, on another member of its squad (`#squad:<folder>`) than the slow one, or leaving the
check to CI the same way. `shell_tests` says a step's model spent much of its time running
tests in its shell, and suggests telling it to run only the tests it adds or changes, by name:
the text after the front matter can say so for every step of the folder, with `checks: ci` for
the suite.

**Capacity.** `slot_waits` says where adding capacity helps most. Where the steps waited longest
at a member: raise its machine's task budget (`proofkin agent limits --machine-tasks`) or its
hourly limit for this boss, or add a member on another machine to the squads the steps run on.
Where they waited at the boss, for a member with a free slot: add members to the squads, or
raise their machines' budgets. `placed_often` suggests keeping the step on one member, pinned
there (`@w2:<folder>`, or `pr @w2:<folder>` for a pull request step), so that it waits for a
free slot instead of moving back and forth, or the same added capacity. `member_wait` suggests a
fallback squad (`or #squad` after who runs the step) or a shorter `move-after=`, without
`pin=strict`, so that a step whose member stays away moves. A pull request step waits for the
member that holds its branch, so the steps whose work it ships should run on members that stay
connected until its pull request opens ([when the member holding a pull request's branch is
away](pull-request-branch-holder.md)). The `squad:` convention is where a repository names the
squad its steps run on, and where a pinned step moves to ([Steps that need their
machine](#steps-that-need-their-machine)). A member's budget and limits are its owner's to set
([A member at its hourly limit](#a-member-at-its-hourly-limit)): the flag says where they would
help. `loaded_machine` says a member's machine was too busy while the run's models ran there,
and suggests fewer tasks at once on it (`proofkin agent limits --machine-tasks`) or another
member of the squad. `rate_limits` says the run's model turns waited on their providers' rate
limits, and suggests running the steps that waited one after another (`<step> after <other>`),
or on members signed in with other accounts.

### Writing down what they teach

A repository whose runs kept raising these flags might write:

```markdown
---
squad: devboxes
checks: ci
verify: fmt, clippy, changed
steps: 4-6
models: docs claude-sonnet-5.5 high
---
- A step whose model needs more than an hour is split into steps that each finish within it,
  or gets `attempts=3`.
- Steps whose work goes to a pull request run on members that stay connected until it opens.
```

## Changing them with a plan

What `.proofkin/` holds tells every later step what to do, so a plan changes it only on
purpose ([#2300](https://github.com/mcbelton/proofkin/issues/2300)):

- **A step names each file it changes.** A task may read the conventions and the skills
  there. Its model may change a file there only when its step's own words name the file as
  one it changes (`Add a rule to .proofkin/plan-conventions.md`), counted as for the plan's
  [overlap warnings](plans.md#squads-and-plans): in a sentence that says the step changes
  it, so a path after *Read first*, *Follow* or *see* is only read, and one a sentence only
  cites (*as .proofkin/plan-conventions.md asks*) or says not to change (*don't change X*,
  *never touch X*, *leave X as it is*) doesn't count
  ([#2443](https://github.com/mcbelton/proofkin/issues/2443)). *Fix what you find in A, B
  and C* names each path it lists. Its file tools are refused
  any other file there, saying why. The earlier work it applies (`apply=`, `base=`) may
  change the files the steps that made that work name and changed in the commit the boss
  recorded for them, along its own chain: each step a
  fan-in merges is checked by its own chain's names, and `base=RUN:STEP` by the earlier run's
  steps, never by the names of every step in the plan. A name whose step didn't change the
  file covers no other step's change to it, and a file several of those steps changed needs
  every one of them to name it ([#2899](https://github.com/mcbelton/proofkin/issues/2899)). So a
  review step that applies such a
  change takes it without naming the file, but changing that file further still needs its
  own words to name it, as do putting it back as it was and resolving a merge conflict in it:
  earlier work that conflicts there fails the step before its model starts, saying to name
  the file ([#2795](https://github.com/mcbelton/proofkin/issues/2795)). Other tasks change
  nothing there, except pull request rounds (below). Credentials and tool configuration
  stay refused even when named
  ([What tasks may do](security-model.md#what-tasks-may-do)).
- **A pull request's rounds change what its pull request changes**
  ([#3975](https://github.com/mcbelton/proofkin/issues/3975)). A pull request step's review
  round or CI fix may change the `.proofkin/` files its pull request already changes against
  its base when the round starts. A review comment or a CI log never widens that list.
  The owner can grant an extra file for one review round with `POST /api/pr/address-reviews`
  and `{"pr":"7","allow":[".proofkin/plan-conventions.md"]}`. When the sandbox forces a
  decline, the reply names the file and rule. The boss leaves the thread open for a person
  instead of asking for a redo. You can also fix the file by hand and use
  **Address review comments**
  ([what a round may change](pull-request-steps.md#rounds-and-proofkin-files)).
- **The plan check and the drafter know it.** The plan check refuses a model step that asks
  to change a path no task may change, with the reason its task would be given, with or
  without an extension (`.env`, `.git/hooks/pre-commit`), and passes one that names the
  `.proofkin/` files it changes ([Plan check messages](troubleshooting.md#plan-check-messages)).
  The drafter is told those paths too, and that a step changes `.proofkin/` files only by
  naming each one.
- **A person merges the pull request.** The boss leaves it to you, with automatic merges on
  too ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)).
  Only [lessons pull requests](skills.md#the-boss-merges-lessons) that change nothing but the
  development skill's lessons does the boss merge itself.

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

The drafter lays out steps that need nothing of each other's work, such as areas that don't
depend on each other, in parallel, and joins their work in a
[fan-in step](evidence-driven-development.md#fan-in-steps) before the review; steps that build on each other's
work stay in order. The pull request after the review opens one pull request with all of it.
The fan-in keeps, with the run, which version of each earlier step's work each step started
from, so after a sign-off asks for changes and the boss restarts, is upgraded or resumes the
run, the join keeps the rework or shows conflicts, never undoes it. A run saved before this
was kept merges the earlier work in full.

A fan-in whose checks fail after its merge gets another attempt, told the failing check's
output, as other steps' retries are (#2974). Two branches can merge without a textual
conflict and still not build together, such as one adding a struct field while the other
writes a literal of that struct. A fan-in with no `attempts=` gets 2; an explicit
`attempts=N` keeps its count. Every attempt after a failed check runs on the plan's code
model: the model the first applied step names (in `apply=` order), or the peer's default code
model if none of them names one, not the light model the conventions give the join. The
retry may change what the failure names, such as a missing field or a renamed function, but
nothing unrelated. A fan-in whose checks pass keeps one attempt on its light model, and its
report names the checks it ran: it never says a target compiles without having run a check
that builds it. A fan-in that runs out of time moves to the code model too, in the boss's
automatic resume, which picks the model most of the applied steps use
([more](plans.md#what-the-boss-does-by-itself), #3830).

Like skills, plan conventions are trusted like code. A peer never approves a pull request
that touches `.proofkin/**` on its own, the boss never merges one on its own, and a model's
file tools change them only as [a plan step names them](#changing-them-with-a-plan). People
review and merge every change to them.
