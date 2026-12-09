# Skills: where they live and which one wins

A **skill** is a set of instructions a model follows in a plan step: the procedure, the
rules and the output format, in Markdown with front matter:

```markdown
---
name: house-style
description: How this repository's code is written and checked
---
Run `make lint` before you finish. Keep functions under 50 lines.
```

Proofkin puts a step's skills in its prompt (`### Skill: <name>` and the text after the
front matter), so every peer and provider works the same way.

## Where skills live

| Where | What | Who changes it |
| --- | --- | --- |
| **Built in** | [skills/](../skills) in Proofkin itself: `implement-change`, `code-review`, `security-review`, `diagnose`, `split-move`, `release-notes`, `release-batch`, … (`proofkin skill list`) | Proofkin's releases |
| **Profile** | `<profile>/skills/<name>.md`: your own (`proofkin skill add` or **Plugins & tools › Skills**) | You, for the plans your profile runs |
| **Plugins** | The `SKILL.md` files of your enabled plugins: by name when no other skill has it, always as `<plugin>.<skill>` | The plugin's authors |
| **Repository** | `.proofkin/skills/<name>.md` at the top of a repository (a peer's shared folder), tracked by git and versioned with its code | The repository's contributors, through its reviews |

A step names built-in, profile and plugin skills with `skill=a,b` (or through its `agent=`),
and the boss (the requester) puts their text in the prompt. Repository skills needn't be
named: they go with **every model task in their folder**, plan steps included, whichever peer
runs it. The peer that runs the task reads them from the task's own workspace (its worktree,
at the commit it works on, with earlier work applied), so a step always follows the skills of
the code it changes. Chat questions and lead turns don't get them.

A step in a linked repository's folder may still name one of the repository's skills that no
built-in, profile or plugin skill has (`skill=proofkin-dev`). For the plan check and when the
plan starts, the boss finds it in `.proofkin/skills/` of its clone of the repository (the
repository linked as the step's folder); the step sends its name with no text, and the peer
that runs it puts the repository's skill in the prompt. Before it looks, the boss brings that
clone up to the repository's latest commit, as a task's agent does before a task starts, so a
skill the repository added since the clone was made is found with no `repo sync`. It never
moves a clone whose update would overwrite local changes, that has another branch checked
out, or whose branch has commits the repository's hasn't, nor one a task works in. It looks
in such a clone as it is, and the plan check warns once that it reads an old copy, with the
clone's commit, how long ago that was made, and why; the feed says so once
([the boss's linked clones](../README.md#linked-clones)). That warning alone doesn't stop the
plan, but a skill the old copy lacks still fails the check. A repository's skills are named
only in its own folder. A name that no source has fails the plan check, and the error names
each source checked:

```text
there is no skill 'nope': no built-in, profile or plugin skill has that name (see proofkin skill list), and the clone of acme/app, the repository linked as folder 'app', has none in .proofkin/skills/
```

A linked repository's folder can also have a skill its owner saved with
[Learn this repository](../README.md#learn-this-repository): that one is kept with the
folder's share, not in the repository, and goes only with tasks whose steps name no skills.

Learn this repository also drafts a **repository** skill: pick **In the repository** and
name it, and your model drafts it from the repository's docs and build files, starting from
the file the repository keeps it in, if there is one (its front matter stays). You review
it, and **Open the pull request** proposes it as `.proofkin/skills/<name>.md` (or over its
file) on a new `proofkin/skill-…` branch from the default branch, for the repository's
maintainers to review and merge like code.

## Which one wins

For a step's `skill=` names, on the boss: a **profile** skill replaces a **built-in** one of
the same name; a **plugin** skill gets the short name only when no built-in or profile skill
has it; a name none of them has is a **repository** skill's, if the step's folder's
repository keeps one by that name.

On the peer that runs the step, a **repository** skill of the same name as one of the step's
skills **takes its place**: its text is where the requester's was, and the requester's text
is left out. So a repository's `implement-change` replaces the built-in `implement-change`
and your profile's `implement-change` in every step in its folder.

**Unless you say so.** A profile skill of yours overrides the repository's of the same name
when its front matter says `overrides: repository`:

```markdown
---
name: release-notes
description: Our release notes, whatever the repository says
overrides: repository
---
Write the notes for our customers: ...
```

Then the step follows your skill and the repository's skill of that name is left out. Only
your own profile skills can say this: a built-in or plugin skill never overrides a
repository's. The other repository skills still go with the step.

In short, for a name a step follows: **your profile skill with `overrides: repository`**,
then **the repository's**, then **your profile's**, then **the built-in**, then **a
plugin's**.

## Who your skills go to

Your profile skills have a **sharing scope**, as knowledge topics do: `private`, `own` (your own
peers), `peers` (your own and the peers and squads it names) or `any` (#1551). A step's `skill=`,
or its `agent=`, puts one in the prompt of the peer that gets the step only within its scope.
See [Sharing your knowledge with peers](knowledge-sharing.md) for the whole of it.

- Each keeps `any` until you give it another scope, a new one too, so nothing that worked stops.
- A `private` skill goes into no step's prompt, not even by name. The step runs without it, and
  its card names it by its name, size and hash.
- An `own` or `peers` skill that a step would take to a peer outside its scope waits for your
  approval first: share it once, widen its scope for good, refuse and run the step without it,
  or stop the step. The plan check warns of it. Delegated knowledge approvals never cover a
  skill.
- A skill left out of a peer's prompt is left out by name too. In a repository's folder, that
  repository's own skill of the same name still goes, as every repository skill does.
- A peer that gets one follows it for that task only: it can't keep it.

Change a skill's scope by opening it under **Knowledge › Skills** or in **Plugins & tools**, under
**Sharing**, or with `PUT /api/scopes/skills/{name}`. Built-in, plugin and repository skills
have no scope: built-in and plugin skills go with every step that names them, and repository
skills with every model task in their folder, as before.

## What the model gets, and what the evidence says

Repository skills that don't replace one of the step's go first among its instructions:

```text
Follow these instructions:

### Skill: house-style (from the repository, .proofkin/skills/house-style.md)
Run `make lint` before you finish. ...

### Skill: implement-change
...
---
<the step's task>
```

The peer's signed output names each repository skill by its SHA-256, and says what became
of it:

```text
**Repository skill** `house-style` (`.proofkin/skills/house-style.md`): SHA-256 `1a2b3c4d5e6f…`
**Repository skill** `implement-change` (`.proofkin/skills/implement-change.md`): SHA-256 `…`, instead of the requester's skill of that name
**Repository skill** `proofkin-dev` (`.proofkin/skills/proofkin-dev.md`): SHA-256 `…`, which the step names (the requester has no skill of that name)
**Repository skill** `release-notes` (`.proofkin/skills/release-notes.md`): SHA-256 `…`, not used: the requester's skill of that name overrides it
**Repository skill** left out: .proofkin/skills/big.md: it is over 64 KB; skills go into prompts, keep them short
```

## Rules for repository skills

- A skill is a `.md` file directly in `.proofkin/skills/`. Its name is its front matter's
  `name:`, else its file name, and uses letters, digits, `-`, `_` or `.`.
- Each is at most 64 KB, and all of a repository's at most 128 KB together; one that has no
  instructions after its front matter, or a second file with the same name, is left out.
- **Links aren't followed**: a link in `.proofkin/skills/` (or `.proofkin` or `skills`
  being one) is left out, so a repository can't bring a file from elsewhere on the peer
  into a prompt.
- Whatever is left out is named in the signed output, with why; the step still runs.
- They are instructions, trusted like the code: review changes to them as you review code.
  A peer never approves a pull request that touches `.proofkin/**` on its own (see the
  never-approve paths in the [README](../README.md)), and a model's file tools can't read or
  change `.proofkin/`: people change a repository's skills, and commit them (Learn this
  repository's draft is only proposed, by a pull request its owner opens).
- Beside its skills, a repository can keep its plan conventions in
  `.proofkin/plan-conventions.md`. The plan drafter applies them to the plans it drafts for
  the repository's folders (see [plan-conventions.md](plan-conventions.md)).

## Built-in skills from practice

The built-in skills are generic: each says when it applies and what it checks, and works in
any repository. What is specific to one repository goes in that repository's own skill.

- `diagnose`: why a step or pull request failed or stalls. It gives each common stall its
  signal and its safe fix: CI that never started, a step waiting on its own `proofkin`
  status, a ship step waiting on paused peers, and a plan waiting on an issue that stayed
  open after its work was done.
- `code-review`: inline threads only for real findings; never what a running round (a CI
  fix, a merge, a review round) is already doing; each comment judged against the code and
  the tests before it is fixed or resolved, and a person's thread never resolved without a
  fix or evidence.
- `split-move`: a large file split as a plain move, verified by a script: the same tests by
  name, path-only edits outside the split, and parts that concatenate byte-identical to the
  original.
- `release-batch`, beside `release-notes`: a batch released in order: version gates, the
  bump, the tag, the assets verified, the boss deployed, then the workers upgraded.
- [skills/lead.md](../skills/lead.md), the lead's instructions (not a step skill): the
  owner's rules. Proofkin drafts the plans and merges the pull requests, review threads
  aren't resolved without a fix or evidence, waits are released promptly, machines aren't
  overloaded, and paused peers count as unavailable.

The tests in `src/skills.rs` check every file in [skills/](../skills):
`every_skill_file_has_its_name_and_description_and_links_only_to_what_exists` checks that
each is a built-in skill (or the lead's), has front matter with its own name and a
description, and that its links and the skills it names exist. A link to this repository's
`blob/main/` must name a file that is in it.
`the_skills_from_practice_load_and_are_offered_where_they_apply` checks that these skills
load and are offered where they apply: in the skills the plan drafter lists, as the peer
review's skill (`code-review`), and in the lead's instructions.

## This repository's own skill

Proofkin keeps one itself: [.proofkin/skills/proofkin-dev.md](../.proofkin/skills/proofkin-dev.md),
the conventions and checks for changing Proofkin, its Rust agent runtime and its web UI. It
goes with every step in a folder of this repository: where the code is (`src/plan/`,
`src/agent/`, `src/main/` by `#[path]`, the parts of `ui/app/` served as one `/app.js`), how to
build and run only the tests a change adds, how web UI tests load the page, how to check that a
split is a plain move, and the release gates (`changed_tests::SINCE`). It used to live only in
one owner's profile; a profile skill named `proofkin-dev` now gives way to it, so remove that
copy (`proofkin skill remove proofkin-dev`). Plans may keep naming the skill
(`skill=proofkin-dev`) in this repository's folders: with no profile copy, the boss finds it
in its clone of the repository, which it brings up to date first. The test
`the_repositorys_proofkin_dev_skill_goes_with_its_steps_and_names_only_what_exists` in
`tests/agents.rs` checks that it loads and goes with a step here, and that every path it names
exists; `a_step_may_name_a_skill_only_its_folders_repository_keeps_and_its_worker_follows_it`
checks that a step may name it with no profile copy.

## Older peers

A peer older than repository skills (v0.56.1) doesn't read them, so a step that names a skill
only its repository keeps runs there without it: the plan check warns when such a peer could
run the step. A boss older than them doesn't tell the peer where its skills are in the
prompt: a repository skill of the same name then goes first among the instructions, next to
the boss's (the signed output says so).
