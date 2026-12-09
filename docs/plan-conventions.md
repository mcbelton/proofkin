# Plan conventions

A repository can say how plans for it are written: the squad its steps run on, where their
checks run, the checks each step runs, whether a plan waits for overlapping work, and how
many steps a change gets. These are its **plan conventions**. They live with its code in
`.proofkin/plan-conventions.md`, beside its [skills](skills.md) (`.proofkin/skills/`), so
they are versioned and reviewed like the code.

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
steps: 3-5
---
- Each step runs only the tests it adds or changes.
- A change gets steps that each change one area, then an independent review against its
  issue's **Done when**, then its pull request.
```

| Key | What it does | Plan text it gives |
|---|---|---|
| `squad: name` | Steps in the folder run on this squad (`#name` also works) | `#name:folder` as who runs the step |
| `checks: local\|ci\|auto` | Where checks run (see `checks:` in the plan format). With `ci`, the review rounds and CI fixes of the repository's pull requests also run only the tests they add or change ([details](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)) | A `checks:` line |
| `verify: a, b` | The checks each model step in the folder runs | `verify=a,b` on each model step |
| `wait: overlapping` (or `off`) | The plan waits for running plans and open pull requests that change the same files | A `wait: plan N` or `wait: #N` line for each one; for a running plan that shares the files only through its open pull requests, a `wait: #N` line for each of them |
| `steps: N` or `steps: M-N` | How many steps a change gets: at most N, or M to N | None: the model is told it, and the plan check warns |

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
   repository's conventions and its text.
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
     agent and each open pull request of the repository that changes the same files as its
     steps. It can wait for a pull request only in the plans' tracker repository. These are
     the same overlaps the plan check warns about, with their **Run after it** fix already
     applied. When the files a running plan shares come only from its open pull requests,
     the plan gets their **Wait for #N** fixes instead: a `wait: #N` line for each, so it
     waits for those pull requests to merge rather than for the whole plan. `plan draft` on
     the command line sees no running plans, only open pull requests.
   - With `wait: overlapping`, a plan that already waits for an open pull request of a
     running plan, such as `wait: #1082` for plan 175's, gets no `wait: plan 175` for the
     files #1082 changes, even where plan 175's commits changed them. It still gets
     `wait: plan 175` when files named in the text of plan 175's steps overlap with its
     own, as those steps may still change them.
   - A comment says which conventions changed the plan:
     `// Plan conventions of proofkin (mcbelton/proofkin, .proofkin/plan-conventions.md) applied`.

The plan is still yours to change before **Run plan**. Conventions only shape the draft,
except `checks: ci`, which also guides the review rounds and CI fixes of the repository's
pull requests, whatever the plan's own `checks:` line says.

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
| With `wait: overlapping`, a running plan or open pull request changes the same files and the plan could wait for it | `(wait: overlapping)`, on the overlap warning | **Run after it**, or, when the files come only from a running plan's open pull requests, **Wait for #N** for each of them, then **Run after plan N** |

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
- A plan waits (`wait:`) for the running plans and open pull requests that change the same
  files.
- Each step runs only the tests it adds or changes, by name, never the whole suite.
- A change gets steps that each change one area (the Rust code in `src/`, the web UI in
  `ui/`, the docs), then an independent review against its issue's **Done when**, on
  another peer than the one that did the work, then its pull request.
```

Like skills, plan conventions are trusted like code. A peer never approves a pull request
that touches `.proofkin/**` on its own, and a model's file tools can't change them. People
change them and commit them.
