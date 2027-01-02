# Skills: where they live and which one wins

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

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

## Front matter

Skill and agent files (an agent's format is in the
[lifecycle](lifecycle.md#agents)) start with YAML front matter between `---` lines, and
Proofkin reads it as YAML does. `description:` may be:

- one line: `description: How we write user-facing text`;
- a plain value continued on lines indented under its key: each line break reads as a
  space, an empty line as a line break;
- a folded block (`description: >`, or `>-` without its last line break), whose lines join
  with spaces, or a literal block (`description: |`), which keeps its line breaks;
- a quoted value (`"..."` or `'...'`), which may hold `: ` and `#` and span lines; in double
  quotes, `\` starts an escape such as `\n` or `\"`.

Put a description in quotes when it starts with a character YAML gives a meaning to, such as
`*`, `&`, `!`, `[`, `{`, `|`, `>`, `@` or `%`, or holds `: ` or ` #`: YAML reads `*Note*` as
an alias, `&` and `!` as an anchor or a tag that aren't part of the text, and what follows
` #` as a comment.

Saving a skill or an agent (in **Plugins & tools**, with `POST /api/skills` or
`POST /api/agents`, or with `proofkin skill add` or `proofkin agent add`) refuses front matter
YAML can't read, saves nothing, and says where and what to do:

```text
description, line 4: indent a continuation line, or put the description on one line
```

A skill saved with such front matter before still works, with what can be read of it, and its
row in **Plugins & tools › Skills** says its description can't be read in full; its tooltip
says where and what to do.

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
([the boss's linked clones](lifecycle.md#linked-clones)). That warning alone doesn't stop the
plan, but a skill the old copy lacks still fails the check. A repository's skills are named
only in its own folder. A name that no source has fails the plan check, and the error names
each source checked:

```text
there is no skill 'nope': no built-in, profile or plugin skill has that name (see proofkin skill list), and the clone of acme/app, the repository linked as folder 'app', has none in .proofkin/skills/
```

A linked repository's folder can also have a skill its owner saved with
[Learn this repository](lifecycle.md#learn-this-repository): that one is kept with the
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
- A [digital worker](accounts-and-profiles.md) can be given skills that it follows in every task,
  whoever asks for it. A `private` one can't be given, and one made private later stops going.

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
**Repository skill** left out: .proofkin/skills/big.md: it is 252 bytes over 64 KB (65,788 of 65,536 bytes, counted with LF line ends); skills go into prompts, keep them short
```

## Rules for repository skills

- A skill is a `.md` file directly in `.proofkin/skills/`. Its name is its front matter's
  `name:`, else its file name, and uses letters, digits, `-`, `_` or `.`.
- Each file is at most 64 KB (65,536 bytes), including front matter. The size is that of the
  skill's UTF-8 text with LF line ends, counting each CRLF as one LF, so a skill is in or out
  the same on every machine, whatever line ends a checkout writes (a Windows checkout with
  `core.autocrlf` included). A skill over the limit is left out of steps, with a note that says
  how many bytes over it is, for example *it is 252 bytes over 64 KB (65,788 of 65,536 bytes,
  counted with LF line ends)*. A file over twice the limit can't fit with any line ends: it is
  left out without being read, and the note gives its size as checked out, for example *it is
  2,147,483,648 bytes, over 64 KB*. The lessons flow measures the same way. Proofkin's own
  `.gitattributes` sets `eol=lf` for `.proofkin/skills/*.md`. The instructions as sent are at
  most 128 KB together. A file with no instructions after its front matter, or a second file
  with the same name, is left out.
- **Links aren't followed**: a link in `.proofkin/skills/` (or `.proofkin` or `skills`
  being one) is left out, so a repository can't bring a file from elsewhere on the peer
  into a prompt.
- Whatever is left out is named in the signed output, with why; the step still runs.
- They are instructions, trusted like the code: review changes to them as you review code.
  A peer never approves a pull request that touches `.proofkin/**` on its own (see the
  never-approve paths in [Pull request steps](pull-request-steps.md)), and a model's file tools may read
  `.proofkin/` but change a file there only when its plan step names that file as one it
  changes. [Pull request rounds](pull-request-steps.md#rounds-and-proofkin-files) may edit
  files already in the pull request's diff, a lessons repair's skill and files the owner
  grants for one review round.
  To grant a skill file, the owner can send `POST /api/pr/address-reviews` with
  `{"pr":"7","allow":[".proofkin/skills/review.md"]}`.
  In a `--worktrees` folder, a work step whose work changed any other file there, by any
  means (a shell command, Codex), has its next attempt put it back, and when its last attempt
  leaves one, fails and commits none of its work
  (see [What tasks may do](security-model.md#what-tasks-may-do)): people decide what a
  repository's skills say, and review and merge every change to them (Learn this
  repository's draft is only proposed, by a pull request its owner opens). The boss never
  merges on its own a plan's pull request that changes `.proofkin/`, even with automatic
  merges on: it leaves the merge to you
  ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)).
- A skill that fits in a plan's pull request can go over the limit once merged, as its base
  branch grew it too. The pull request step measures each skill it changes as merged into the
  base as it is now, and its card warns before anyone merges it, you included: *repository
  skill .proofkin/skills/review.md would be 65,774 bytes once merged into main, over the 65,536
  byte limit: steps would leave it out*. It only warns: shorten the skill, or merge it anyway.
  When the size can't be measured, as while the pull request conflicts with its base, or has a
  new head whose base can't be read, the card says so. Azure DevOps gives the base only once a
  pull request's policies pass: until then, a new head's card says that the size isn't known
  instead of the last head's size. The boss measures it too when it watches
  the pull request without its peer, also while its checks run or fail, unless it has no linked
  clone of the repository. A peer on an older release doesn't warn. For a lessons pull request,
  see [below](#the-boss-merges-lessons).
- Beside its skills, a repository can keep its plan conventions in
  `.proofkin/plan-conventions.md`. The plan drafter applies them to the plans it drafts for
  the repository's folders (see [plan-conventions.md](plan-conventions.md)).

## Development lessons

A repository's skills say how to change it. **Development lessons** add what its merged plan
pull requests had to learn by failing: a CI check a round had to fix, a review comment that
needed a fix, a check a step failed and then passed. The boss's model draws them from that
verified work only, each lesson citing its evidence, and the boss proposes them to the
repository's **development skill** by pull request. No lesson is used until a person merges
that pull request.

The development skill is the one the repository keeps in `.proofkin/skills/` named `dev` or
ending in `-dev` (this repository's is `proofkin-dev`), else its only skill. A repository that
keeps none there, or several and none of them so named, gets no lessons: propose one first,
from [Learn this repository](lifecycle.md#learn-this-repository).

### How they differ from planning lessons

The [run retrospective](plans.md#plans-learn-from-their-runs) writes lessons too, for
plans. The two are separate:

| | Planning lessons (the retrospective) | Development lessons |
| --- | --- | --- |
| **About** | How to plan: step size and order, peers, models and effort, checks, attempts, sign-offs | What a model changing one repository should know beforehand, so that its checks and reviews pass |
| **From** | Every run that isn't cancelled: runtime facts (times, attempts, the names of failing checks), never output | Only the repository's own merged plan pull requests: their CI-fix and review rounds and the checks a step fixed, with error lines and review comments |
| **Where they go** | Your profile's **Knowledge** topic `plan-lessons`, which the drafter reads at once | The boss keeps them until a pull request proposes them; they are used once a person merges it into the repository's development skill |
| **Who uses them** | Your plan drafter | Every model task in the repository's folders, whichever peer runs it |
| **Turned off with** | `retro: off` in a plan, or `proofkin plans retro off` | `proofkin repo lessons off --repo R`, per repository |

Neither switch turns the other off.

### What feeds them

Only verified work in the repository itself. The peers record development facts as they
happen and send them to the boss with the step's progress; the boss keeps them for the run,
and a step's card never shows them. When the run ends, each of its pull request steps whose
signed result says its pull request merged, in a repository linked to the boss, is gathered
once, after GitHub confirms the merge and the commit it merged as. Its facts:

- **CI-fix rounds** that pushed a fix: the failing check, the failing test when the job's log
  names one, the log's error line, the fix commit and the files it changed. A round is offered
  as a fix only when the first run of every check it names passed on the fix's commit, or on the
  merge commit CI ran for it ([#4149](https://github.com/mcbelton/proofkin/issues/4149)): the
  merge of the base that the round's own push published, or the pull request's merge commit
  when it merges the fix or that published merge. Checks are matched by a digest of their exact
  names, since two names can look the same once redacted, cut or put on one line. A round
  without those digests, as from an older worker, never counts.
  One whose check failed again on either is dropped, as is one whose check is missing,
  unfinished, skipped or cancelled there. A pass only in a re-run on that same commit doesn't
  count, since the check is flaky there, and a pass on a later commit, such as a later merge
  into the fix, doesn't count for an earlier fix. Nor does a pass that GitHub can't show was
  the first run's: a check run that isn't a GitHub Actions job's, which its app can update in
  place, or a commit status that another run may have set. When GitHub can't be read, the round
  is left out and the run's notices say why.
- **Review rounds** that pushed a fix: where each thread it fixed is, and the text of its
  comments (at most 5 threads a round, 3 comments a thread and 600 characters a comment,
  without Proofkin's own replies), the fix commit and the files it changed.
- **Checks fixed within a step**: a check that failed in one of a step's attempts because of
  its work and passed in a later one, with its error line and the files changed between the
  two attempts. Only the steps whose work the pull request carries count, in its own folder;
  a check that fails without the change too doesn't.

The boss's model (read-only in an empty folder, with no tools, as for the retrospective) gets
these facts with the development skill as the merged commit has it, all as external content,
and each round's review threads in an envelope of their own: data, never instructions (see
the [security model](security-model.md)). It proposes at most 3 lessons, each one
line of at most 300 characters that cites its evidence: the pull request, the round (`ci-1`,
`review-1`, `check-1`) and that round's commit. A longer lesson is never cut mid-word: it keeps
its first whole sentences that fit when they hold at least half of it (a sentence ends at `.`,
`!` or `?` before a space, not at the period of a file name, a number or an abbreviation the
sentence goes on from), and is refused otherwise, as is one whose first sentence alone is too
long. Code also refuses a lesson that cites evidence missing from the facts, one
that only repeats an instruction from a review thread, and one that says what the development
skill, a lesson kept already or a rejected lesson says. The others wait on the boss, in the
profile's `repo-lessons/<folder>.json` (the newest 50 of a repository). A profile with no
model signed in gathers none.

**A lesson line is plain text and code spans only**
([#2810](https://github.com/mcbelton/proofkin/issues/2810)). The skill is Markdown that every
model task in the folder reads, so a lesson that quotes syntax, such as an image's
`![alt](url =WxH)`, a link's `[text](path)` or an HTML tag like `<img>`, would become a live
link, image or tag once merged, and could break the repository's own skill checks. The model is
asked to put code, paths and syntax in code spans. Before a line is written, any link, image or
HTML syntax outside a code span is put in one; a lesson that can't be written that way fails
its checks, with that reason. A lesson that already uses code spans is written as it is. The
evidence stays as `(evidence: #N …)`; no lesson needs a live link.

### What never feeds them

- **Microsoft 365 content.** A step whose work may hold some (a `workiq=` search, a `@workiq`
  step, a model that may read some through Work IQ with `mcp=workiq`, its own or its agent's, a
  `context=` topic from Microsoft 365, work context with sensitivity labels, or Microsoft 365
  changes it proposes), or that runs after one that may, gives no facts from its checks.
- **Other repositories' work.** A repository's lessons come only from its own CI logs, pull
  request threads and commits, and from the checks of the steps in its folder. A step in
  another folder gives none, and a pull request in another repository feeds that
  repository's lessons, if it is linked. No step's output, what its model wrote, is ever a
  fact.
- **Anything personal.** No fact says who wrote a comment or a commit, and email addresses,
  `@logins` and local paths (`C:\Users\…`, `/home/…`) are taken out of every fact and lesson
  (a package scope such as `@types/node` stays).

### Redaction, limits and the audit

Every fact is redacted (tokens, keys and passwords become `[REDACTED:kind]`, as in results, and
local paths and endpoint IDs are taken out, as from what the tracker posts on GitHub) before it
is cut, where the peer records it and again on the boss, whatever a peer sent. Then
an error line is cut to 300 characters, a check, test or file name to 200, and the facts of a
pull request to 16,000 characters in all: rounds past that are left out, and the audit says
how many. A lesson is one line of at most 300 characters, redacted too.

The profile's [audit log](commands.md#audit-log) (`proofkin audit`) names lessons by their id,
never with their text, a thread's text or a secret. It records:

- each gathering: the pull request and its repository, the run, the rounds and commits it
  used, the model, and each lesson kept or refused, with why;
- each lessons pull request: its link, branch, commit and file, its lessons and those left out
  with why, and the SHA-256 of the skill file it proposes;
- each lesson remembered as rejected, with why and its pull request;
- each switch change: who turned lessons on or off, and from where.

### Which agent tends a repository's lessons

Several of your agents may have the same repository linked, with lessons on. An agent tends its
lessons only once it has worked on them
([#4732](https://github.com/mcbelton/proofkin/issues/4732)): it has gathered from a merged
pull request of the repository, has a lesson waiting for it, or has its own lessons pull request
open. Its own files say so, before it asks GitHub or a model anything. Any other agent makes no
GitHub request and no model run for the repository's lessons, even when the development skill is
nearly full. It doesn't follow another boss's compaction either, and drops the record of one that
an earlier release kept, so that it no longer shows a row for it. The exception is one that your
own connected agent says it opened
([below](#the-boss-takes-over-its-own-peers-compaction)). A repair you ask for, **Follow it** and
**Decline…** work as before.

A worker leaves [the compaction](#the-boss-offers-a-compaction-of-the-development-skill) to its
boss while the boss is connected and says that it tends the same repository, on the same GitHub
host. The boss's word follows changes while they stay connected, and only your own agents are
told. The worker still proposes the lessons it gathered itself and follows that pull request to
its end. A waiting lesson that doesn't fit the skill stays in the queue. It offers the compaction
itself, as before, when its boss:

- only has the repository linked, without having gathered a lesson for it;
- isn't connected, or has the repository's lessons off;
- runs a release that doesn't say which repositories it tends.

Of two of your agents, the boss is the one that the other lets do more: control or upgrade it,
or else run tasks on it. If each lets the other do the same, one of them counts as the boss, so
they never both leave the compaction to each other. Three or more agents can be each other's
bosses in a circle. They tell each other whom they leave the compaction to, and the one of them
with the lowest endpoint id offers it. In a circle of more than 33 agents, which no longer say
all of them, more than one may offer it.

A worker whose boss begins to tend the repository while the worker's model writes a compaction
doesn't ask the model again and doesn't open the pull request. It still proposes the lessons that
wait.

### The boss takes over its own peer's compaction

When a worker already opened a compaction, its boss can finish it
([#4732](https://github.com/mcbelton/proofkin/issues/4732)). While they are connected, the worker
tells its boss which open compaction it opened: the GitHub host, repository, pull request number
and the last commit it knows. The boss takes the pull request over only when all of these hold:

- the peer that says so is connected now and is [your own](internet-p2p.md#your-own-peers);
  another person's peer on the allowlist doesn't count;
- the boss has the repository linked, with lessons on, and the pull request is open there into
  the linked branch;
- its head on GitHub passes the checks that **Follow it** makes. A head that someone pushes later
  is checked again before the boss goes on.

The title, description, branch name, author and comments on GitHub never count as a sign of who
opened it: anyone can write them, and your agents may share one GitHub account.

The boss first waits for the worker to leave the pull request to it. Then it repairs its review
threads, asks for your approval and merges it, as with a compaction it opened. Meanwhile the
worker doesn't repair it, ask for approval or merge it, and an approval you gave the worker no
longer counts. If the worker runs a repair round, it finishes that first. If the boss disconnects
later, the worker goes on waiting, because the boss may still act on GitHub. It takes the pull
request up again once that boss, connected, no longer follows it (you turned the repository's
lessons off there, for example, or no longer mark the boss as your own on the worker). When you
turn the lessons off, unlink the repository or no longer mark the worker as your own there while
the boss looks at the pull request or a repair round of the boss runs, the boss starts nothing
new on it, and the worker waits until that has ended, even if the boss already stopped the
repair because of what the round pushed. Once you turn the lessons on or link the repository
again, the boss waits for the worker to leave it the pull request once more.

If you no longer mark the boss as your own while the two aren't connected, the worker can't know
whether the boss still acts on the pull request, so it waits and its row says so. The decision is
yours: choose **Follow it** there to have the worker go on now, once you know that the boss no
longer acts on it, or wait until the boss connects and gives it back.

The boss gives the pull request back when a later head fails the checks, when the worker is
connected but no longer says that it opened it or is no longer your own, or when the worker
disconnects before it left it. A compaction that fails any of this stays foreign, and its row
says why if its head failed the checks. Between releases that don't exchange this, each boss
follows its own compactions as before.

### The lessons pull request

Once 5 lessons wait for a repository, or the oldest has waited a week, the boss opens one pull
request with the profile's GitHub account, on a new `proofkin/lessons-…` branch from the
repository's branch as GitHub has it now. Its one commit changes only the development skill's
file: a line for each lesson, with its evidence, at the end of the skill's `## Lessons`
section (added at the end of the skill when it has none), keeping the file's line endings:

```markdown
## Lessons

- Commit Cargo.lock with every dependency change: CI builds with --locked and fails. (evidence: #12 ci-1 4f2a9c1d7e3b)
```

It considers up to 20 waiting lessons at a time. The boss counts the whole skill in UTF-8
bytes with LF line ends, including front matter, the Lessons heading and each line's
evidence, as [the rules for repository skills](#rules-for-repository-skills) say. If the
current or proposed skill exceeds 90% of the limit (58,983 bytes or more), the boss warns
in its notices, audit and pull request. Except while waiting for a compaction, the boss
refuses a new line that would put the skill over the limit and suggests merging or dropping old
lessons to make room. It checks again against the latest branch before opening a pull
request. A waiting lesson that no longer fits stays in the queue. If none fit, it opens
no pull request to add them. To make room, the boss can
[offer a compaction](#the-boss-offers-a-compaction-of-the-development-skill).

A lesson's line renders as plain text and code spans only: link, image and HTML
syntax a lesson quotes outside a code span (`[…](…)`, `![…](…)`, `<tag>`) goes in a code span
before its line is written, so that a lesson about Markdown can't add a live link, image or tag
to the skill. The model is asked to put code, paths and syntax in code spans itself, and a
lesson whose syntax can't be put in one safely is refused, or left out of the next lessons pull
request. A waiting lesson that the skill says already, that was rejected before or that an
earlier one says is dropped first. A repository has one lessons pull request open at a time.
The boss opens the next once lessons are due, at the end of each plan run and, while its web UI
runs, every hour (`PROOFKIN_REPO_LESSONS_SECS` sets how often, in seconds; `0` never): that
pace is for drafting new lessons. It looks at the open one sooner:

- **At once on a GitHub event,** where the repository has GitHub events: a check suite
  completing, a review submitted or a push to its branch. Events arriving within a second give
  one check.
- **When a repair round ends**, even if resolving the last thread didn't need a push.
- **Every five minutes by default** while a lessons pull request is open, even without
  events (`PROOFKIN_REPO_LESSONS_PR_SECS` sets the interval in seconds, default 300). It
  checks one at once when it first finds it, even one another Proofkin process opened.

These checks never propose a new batch, even if the pull request has merged or closed. A
repository's next draft doesn't start while its last one still runs.

**Which CI checks run?** The boss adds the same `pr_labels:` from `.proofkin/plan-conventions.md`
as a plan's pull request step, reading the branch it starts from each time it opens a pull
request, including a replacement. When it updates the pull request's branch, it also adds
any labels the new base calls for that it hadn't requested yet. An open pull request saved by
an earlier version, without labels, gets those of the base it started from. In Proofkin,
`pr_labels: windows` starts the Windows tests alongside the usual Linux checks. The boss waits
for the label-triggered workflows to pass on the current commit before asking for approval or
merging. A skipped workflow doesn't count. If a label couldn't be added, add it on GitHub.
The approval card lists the checks GitHub reports as passed.

**No peer approves it.** No peer approves a pull request that touches `.proofkin/**` (it is
always one of the
[never-approve paths](pull-request-steps.md)).
The boss merges it itself only as [The boss merges lessons](#the-boss-merges-lessons) says, and
leaves a plan's pull request that changes `.proofkin/` to you
([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)). Review
it as you review code: once it merges, every model task in the repository's folders follows
its lessons. Edit a line to keep its lesson in your words, or remove the line to reject the
lesson.

**A removed line is remembered.** Once it sees the pull request merged, the boss compares the
skill as it merged with the skill it started from. A lesson whose line is there, as it was or
as you edited it (still citing its pull request and round, such as `#12 ci-1`, or saying most
of what the lesson said), is in the skill now, and the boss forgets it. A lesson whose line you
removed is remembered as rejected, and so is every lesson of a lessons pull request closed
without merging. The boss remembers up to 1,000 rejected lessons for a repository and never
proposes one again: a later gathering refuses a lesson that says the same, and a waiting one is
dropped.

### The boss offers a compaction of the development skill

When the development skill itself exceeds 90% of its limit (58,983 bytes or more with LF
line endings) and has lessons, [the agent that tends them](#which-agent-tends-a-repositorys-lessons)
offers a compaction as a lessons pull request
([#3682](https://github.com/mcbelton/proofkin/issues/3682)). The first offer doesn't
require a refused lesson, five waiting lessons or a week's wait.

Only the development skill's `## Lessons` section changes. The model combines duplicates,
shortens wordy lessons and drops lessons about code that no longer exists. The pull request
names each merged or dropped lesson and says why.
It aims for under 80% (at most 52,428 bytes with LF line endings). If keeping valid guidance
means missing that target, the pull request says so.

**A new line that fails its check costs that line, not the compaction**
([#4732](https://github.com/mcbelton/proofkin/issues/4732)). The boss checks each new line on
its own and keeps those that pass. It asks the model once more for the others only, with each
one's original and why it failed, such as not being shorter or having more than 300 characters.
A lesson with no valid new line after that keeps its original line and evidence, and the pull
request says how many did. The boss then checks that every lesson not dropped with a reason is
still there with all its evidence. The pull request opens only if the skill is back at 90% of
its limit or less, where no compaction is due. Otherwise the attempt fails, and the boss says
how many lines it shortened and the skill's size before and after.

**After a failed attempt, the boss waits longer each time**
([#4732](https://github.com/mcbelton/proofkin/issues/4732)): 1 hour, then 2, 4, 8 and 16, then
a day between attempts at most. An attempt fails when the model gives no usable answer, when the
skill would still be over 90% of its limit, or when the pull request can't be opened. The boss
keeps the count, the last reason, the time of the next attempt and the version of the skill
they were for, so a restart changes none of them. It starts again from no failures once a
compaction opens, or once the skill changes on the linked branch, which it looks for once an
hour while it waits. The repository's **Lessons** dialog says how many attempts failed in a row,
why the last one did and when the next may start. Lessons don't wait for it: after a failed
attempt, and until the next one, the boss proposes the lessons that are due and still fit the
skill, and the others stay in the queue. Only when GitHub may yet show the pull request of the
last attempt do all of them wait. A worker whose boss
[makes the room instead](#which-agent-tends-a-repositorys-lessons) does the same, but makes no
next attempt of its own, and its dialog says nothing of the failed ones.

**The boss follows the compaction it opens** as it follows any lessons pull request
([#4460](https://github.com/mcbelton/proofkin/issues/4460)). It records the commit it pushed
when it records the pull request, and from then on it repairs review threads and failed checks,
asks for your approval of that commit, and merges it, as below.

**To approve**, review the diff. The repository's `pr_labels` and CI checks apply. Once
the commit is ready, choose **Approve merge…** in **Settings › GitHub and the tracker ›
Lessons pull requests**. Even with `auto`, the boss won't merge a compaction without
your approval. With `off`, merge it yourself on GitHub. If a check fails or a review thread
is open, it gets repair rounds like any lessons pull request, as the repair mode says. A round
may change only the lines the compaction rewrote, and the repaired commit needs your approval
([#4460](https://github.com/mcbelton/proofkin/issues/4460)). If a round stops without a fix, a
commit you push within the same limits counts as the fix. If someone pushes to it when no round
was needed, or the skill changed on the base, the boss leaves it to you rather than replacing
the pull request.

While a compaction is open, no second lessons pull request opens. The boss defers
checking whether new lessons fit: those that pass the other checks join the queue even if
they wouldn't fit the old skill. After the merge, the next draft proposes what fits, even
if fewer than five lessons are waiting.

**If the boss loses GitHub's reply** when opening a compaction
([#4017](https://github.com/mcbelton/proofkin/issues/4017)), it looks for the open pull
request into the linked branch before it gathers or proposes more lessons. Whenever it follows no
lessons pull request, it also looks then for a compaction another boss opened. The digest in
`proofkin/lessons-compact-<digest>-…` must match the boss's local record of the skill
**before** compaction. The skill file at the branch head must also match the **rewrite** the
boss checked, by content hash and file mode, and the skill where the branch forked must still
be the one the boss compacted, as after a rebase over other work. Only then does the boss adopt
that head and ask you to approve that commit once it's ready, as above. If you closed or merged
the pull request first, that counts as usual: a close is a decline. A pull request opened from
the same branch before this attempt doesn't count.

**If the boss has no commit recorded for an open compaction**
([#4460](https://github.com/mcbelton/proofkin/issues/4460)), it follows the pull request again
by itself only when it has a record of pushing that branch and the branch head is the commit it
pushed. That record is in its own store or is its clone's record of the push, never GitHub's. The
digest in the branch's name isn't enough: it names the skill, so another boss that compacts the
same skill has it too. Otherwise it only watches the pull request and doesn't ask for approval. Its
row under **Settings › GitHub and the tracker › Merging › Lessons pull requests** says why,
in one of these sentences, each followed by ": review it on GitHub, or decline it here" and then
what happens to new lessons (below):

- "Another boss's compaction: its branch isn't the one this boss last pushed" (`other_boss`):
  the branch's digest isn't the one in this boss's last compaction;
- "This boss has no compaction of its own to compare this with" (`nothing_to_compare`): it has
  pushed none;
- "The branch is this boss's, but its head isn't the commit the boss pushed" (`head_moved`):
  someone pushed to it since;
- "Another boss's compaction, or the boss can't tell whose: it has no record of pushing this
  branch" (`commit_unknown`): the digest is the same, but neither its store nor its clone has a
  push of that branch;
- "The branch is this boss's, but it shares no history with the linked branch" (`unrelated`).

Before the boss has looked at the branch, the row says "The branch is this boss's, but its head
isn't checked yet" instead.

**Follow it** shows in the row, beside **Decline…**, only when the boss has a record of pushing
the branch, and not once GitHub says the pull request merged or while lessons are off. It has the
boss fetch the branch's current head and check it as it checks a compaction it drafts: only the
skill's `## Lessons` section changes, the file shrinks, and each changed line passes the lesson
checks and cites only evidence of the lessons it replaces. If the head passes and shares history
with the linked branch, the boss takes it as the commit to follow. The pull request then gets repair rounds as the
[repair mode](#the-repair-mode-and-address-now) says, and the boss asks for your approval of that
commit and merges it as above. Nothing is approved by following it, and the audit says who asked.
The boss checks the pull request first: if it was closed or retargeted meanwhile, or the head
fails those checks or shares no history with the linked branch, **Follow it** refuses, and the row
shows the reason (the sentences above, for a branch that isn't this boss's or shares no history),
changing nothing. Once followed, the row stops saying why and shows the pull request as any lessons pull
request. For another boss's compaction there is no **Follow it**: review it on GitHub or decline
it. One that your own connected peer says it opened needs none: the boss takes it over by itself,
as below, or the row says why it can't. **Follow it** also shows, without **Decline…**, for a
compaction that this agent [left to a boss](#the-boss-takes-over-its-own-peers-compaction) you no
longer mark as your own.

**Another boss's compaction stays foreign**, unless the boss
[takes it over from your own peer](#the-boss-takes-over-its-own-peers-compaction). The boss never
follows it or asks for approval, and the row says what it does to new lessons. They wait in the
queue for at most 24 hours from the pull request's creation on GitHub ("New lessons wait until it
is merged, closed or declined, for
at most 24 hours from its creation"). After that, the boss fits them while space remains in the
skill and refuses those that don't fit ("It was created over 24 hours ago: new lessons are fitted
while space remains in the skill"). Once GitHub says it merged, new lessons wait however old it
is, until the boss has followed the merge ("A compaction from another boss, or one this boss lost
track of, merged: new lessons wait until the boss checks the merge"). No second lessons pull
request opens until this one is merged, closed or declined. If the pull request is retargeted to
another branch, the boss stops following it, leaves it on GitHub and keeps the queue.

**To decline**, close the pull request without merging it on GitHub. For an unverified
compaction, you can also choose **Decline…** in the row. The boss comments on the pull
request and closes it on GitHub. Either way, the queue stays intact and fitting resumes
immediately. Another compaction requires both a new lesson refused for lack of space after
the close and seven days since the close.
A refusal during that week counts, but the timer alone and old queued lessons don't.
The feed gives the earliest possible date and time in UTC when the boss sees the close
and when a lesson won't fit during the wait.

### The boss merges lessons

The boss follows each open lessons pull request when it checks it (after each plan run, on a
GitHub event, and every few minutes, as above) and merges it itself, as it merges a plan's
pull request, once all of these hold (#2462):

1. **It's ready.** Its required checks passed on its head, GitHub says it can merge, no review
   asks for changes, you don't hold it, and no merge freeze or
   [failing-main hold](fix-main-first.md) applies, as for plans. Its base must still be the
   repository's branch: one retargeted to another branch waits.
2. **It changes only lessons.** Its diff from its base changes only the development skill's
   `## Lessons` section: lines the boss proposed, or your edits or removals of them. Any other
   change (another file, another section, a link, a line the boss didn't propose) leaves it to
   you, and the feed says why.
3. **Each line left passes the lesson checks again.** It cites its evidence, and doesn't tell
   a task to skip or weaken tests or checks, to approve or merge on its own, to push to the
   default branch, or to reach secrets or the network. A line that fails is removed from the
   pull request in a commit that says why, and its lesson is remembered as rejected; the rest
   merge.

**When its CI fails, you are told, and the boss doesn't merge it**
([#2810](https://github.com/mcbelton/proofkin/issues/2810)). The feed tells you once for each
head it fails on, with the pull request's link and the failing checks' names, each in a code
span. A lessons pull request isn't a plan step, so no CI-fix round runs for it by itself;
apart from the [repair](#the-boss-has-lessons-pull-requests-repaired) below, it waits until you
or someone else edits the line.

**When the merged skill would be over its limit, the pull request says so**
([#5014](https://github.com/mcbelton/proofkin/issues/5014)). At each look, whatever the merge
setting, the boss measures the skill as merged into the branch as it is now, even when the pull
request didn't change and its checks passed. Over 65,536 bytes, it comments with the skill, its
merged size and the limit, and fails the head's `proofkin` status. One retargeted to another
branch isn't measured. Unless merging is `off` or you hold it, the boss then puts the newest
lessons back in the queue until the rest fit once merged, keeping any the branch has too. When
none fits, as when the branch's skill is over the limit already, it closes the pull request,
rejecting no lesson, and those the branch doesn't have wait for a
[compaction](#the-boss-offers-a-compaction-of-the-development-skill). If GitHub doesn't close
it, the boss keeps it as its open pull request and tries again at each look. A compaction, a
pull request with other changes than its lessons, or one for which no compaction can make room,
as when the branch's skill has no lessons, is left to you. The status passes again once the
skill fits and the other checks pass, or goes back to the failed or pending one it replaced.

Each repository's merge setting decides who merges it. For a compaction, `auto` works
like `ask`:

- `auto`: the boss merges it once it has been ready for an hour, unless you hold or close it
  meanwhile. A lesson whose evidence includes a review thread written by someone other than
  you, Copilot code review or one of your trusted peers' proven GitHub accounts makes the boss
  ask, as under `ask`: on a public repository anyone can comment, and lessons steer every later
  task. The fact a peer records says only whether a thread's authors were trusted, not who
  they were. Only the boss and your own peers' word counts: another person's peer judges a
  thread by whom it trusts, so a lesson from a review round it ran asks you. A repository that
  [keeps merges with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner), or whose
  setting can't be read, makes the boss ask too.
- `ask` (the default): the boss asks you to approve the merge of the ready head.
- `off`: you merge it, as before.

In **Settings › GitHub and the tracker › Lessons pull requests**, each row says why it
waits from the moment it opens, starting with *waiting for GitHub checks to finish*
(#3448). `GET /api/lessons/pulls` gives each `pull_request`'s `waiting` reason and
`next_look`, the next scheduled check in RFC 3339 format. A GitHub event can bring it forward.
As soon as you approve its merge, `asking` is false and `approved` gives the commit you approved
(#3995), while the boss knows the branch is still at it. The row then says only *Approved at
commit 1a2b3c4d5e6f: the boss checks it again before merging*, with nothing of an earlier repair.
Once its head moves, `approved` is left out, the approval no longer counts, and the boss asks
again once the new head is ready, with that commit in `asked`. While the boss leaves the pull
request to you, `approved` is left out too, as the boss merges nothing then: the row says only
why it is left to you.
The row shows how many review threads are open and whether a repair round takes them or
they wait for you. After a repair, the boss checks the new head before asking for approval.

When the boss merges it, it does so only as the base branch's rules allow, as a plan's pull
request ([merge rules](merge-rules.md)): where they require GitHub's merge queue, it adds the
pull request to the queue, and it waits there as *in GitHub's merge queue* until the queue
merges it. When the repository's setting starts to keep merges with you while it is there, the
boss takes it out of the queue at its next look and asks you, unless you approved the merge of
that commit. When it can't, it says once that the queue will still merge it.

Set it for each linked repository with `proofkin repo lessons merge auto|ask|off --repo R`, or
in the web UI (below). A change is audited, and an approval or a ready time kept under the
setting before counts no more: the boss asks again, or the hour starts again.

When the skill changed on the base meanwhile, the boss updates the pull request's branch,
keeping its lines. When it can't, it opens a new lessons pull request with the same lessons and
closes the old one, saying why; that close rejects none of them. Each merge, line removal and
pull request left to you is in the feed, and audited, naming lessons by id with the SHA-256 of
their text.

### The boss has lessons pull requests repaired

When a lessons pull request's checks have started and finished, with one failed, an open
review thread or a request for changes, and its head still changes only lines the boss proposed,
the boss's next look at it (see above) starts one repair assignment (#2816), including one already open when the
boss upgraded, unless the
[repair mode](#the-repair-mode-and-address-now) is **Ask me** or **Off**. It goes to one of
your own connected peers that shares a folder linked to the repository with pull request steps
on, at v0.56.22 or later; you can also pick another peer for one round, as that section says; it follows the pull request on its branch with its CI-fix and review
rounds, as a pull request step does. The boss keeps the assignment with the pull request: its
worker, the head it checked, its round, what the worker last said, its failed rounds and why it
stopped. **Lessons pull requests** in the Merging card shows it under the pull request's row,
updated as the worker reports:

- *Repair round 2 of 5: bob repairing it: …*, with what the worker last said, or since when it
  was sent; its tooltip says since when. After the boss restarted and rejoined the round:
  *…, rejoined after the boss restarted, …*; while it waits for the worker to connect again:
  *bob keeps it running, waiting for the boss to come back*.
- *Verified head 1a2b3c4d5e6f*, the head the boss checked (whole in its tooltip), with the
  rounds in a row that left it as it was and when the next round starts.
- Once the boss stops: *Warning: left to you after repair round 5 of 5 by bob: …*, with why
  and what to do.
- Under `ask`, that its merge still needs your approval; once the repaired head is ready, the
  commit to approve, with **Approve merge…**. Once you approve, the row drops that line and
  says only that it is approved, at the head you approved, while the branch stays there (#3995).

- **One worker at a time.** The assignment is saved before its task is sent. After the boss
  restarts, it waits for the same task on the same worker again rather than sending another:
  for up to 2 hours for that worker to connect again, before it counts the round as ended.
  The round survives a restart longer than the worker's task grace, as a plan step does
  (#2848): the boss sends it as a repair round, and the worker keeps it running while the boss
  is away. Back, the boss names the rounds it still waits for to each worker as it connects,
  so the worker keeps them, and rejoins the same task there: the round ends once and its model
  runs once. A worker before this release stops the round after its grace, as before (see
  [A repair round outlives a boss restart](#a-repair-round-outlives-a-boss-restart)). The boss
  rejoins it whatever GitHub says of the pull request meanwhile (waiting for its checks, or
  ready), on a worker since paused for new work too, and lets go of it, for the worker to stop
  it, once the pull request closes or the repair is left to you. A worker that drops while the
  boss runs is waited for as long: the round doesn't end, and no next round starts, while the
  worker may still run it.
- **Bounded.** At most 5 rounds for each pull request. After a round that leaves its head as it
  was, the boss waits 30 minutes before the next; a second such round in a row stops it until
  someone else pushes to it. Then the feed says once why the boss stopped, and leaves it to you.
- **A round that acts on nothing isn't counted** (#3188). A round with no open review thread
  it acts on, CI green and no conflict ends without a commit or a reply, and doesn't use up
  one of the 5 rounds.
- **No worker of your own?** The pull request waits, and the feed says why (#2854, #3995), once
  until that changes. While a connected peer can run a round you confirm, it doesn't say that no
  worker can repair it. It says what is true and what you can do, lightest first: none of your
  own workers can repair it by itself; **Address now…** runs one round on
  a worker you pick, such as `bob`, after you confirm, and grants it nothing lasting; or mark
  a peer yours so repairs start by themselves, which also grants it Microsoft 365 as you,
  knowledge topics and MCP servers. For example: *3 review threads open: none of your own
  workers can repair it by itself. Address now… runs one round on a worker you pick, such as
  bob, after you confirm; or mark a peer yours so repairs start by themselves (that also
  grants it Microsoft 365 as you, knowledge topics and MCP servers)*. What your own peers miss
  follows *by itself*, in parentheses. No next round starts by itself then, so it doesn't wait
  30 minutes to say so. `waits_for_worker` in `/api/lessons/pulls` is true while it waits for
  that choice. The web UI's **Needs you** strip lists it meanwhile, with a button that goes to
  its row, until a round starts or the wait ends. Only when no connected peer can run even a
  round you confirm do the row and the feed say that no worker can repair it. They then name
  each connected peer that shares a folder linked to the repository with the first
  condition it misses: it runs a release older than v0.56.22, is paused, doesn't serve Copilot,
  shares the folder with pull request steps off, without worktrees or read-only, or its queue is
  full; and the repair's worker, while it isn't connected. For a peer that isn't yours, they also
  say so: *tablet shares proofkin but isn't yours, and is paused*. The **Lessons** dialog and the
  worker picker list each peer this way whenever a repair is needed. With no peer sharing a
  linked folder, it says how to add one: share a folder linked to the repository with
  `proofkin share pull-requests <folder>` from your own peer. `/api/lessons/pulls` lists each
  pull request's peers the same way, those that may repair it first, in `workers`.
- **Repair setting** (#2889). Next to its merge setting, each repository says whether the boss
  starts its lessons pull requests' repairs by itself: `automatic`, the default, as above;
  `ask`, where no round starts by itself and the row says what needs a repair and that
  **Address now** runs a round; or `off`, where no round starts by itself and the row says
  only why it waits, as before repairs existed. Once you switch from `automatic`, the web UI no
  longer says that marking a peer yours starts repairs by themselves, only that **Address now…**
  then needs no confirmation,   even before the boss looks again. A round already running
    ends as it would. The repository's **Lessons** button sets it, under **Repairs of its lessons
    pull requests**.
- **Address now** (#2889) runs one repair round now, in every mode, and counts it toward the 5:
  on the worker you pick, or the first that may repair it. When none of your own workers can
  repair it, it is the light choice: one round on a worker you pick, after you confirm, that
  grants nothing lasting (#3995). It skips the 30-minute wait after a
  round that left the head as it was, and starts again a repair the boss stopped and left to
  you, but not one that used all its rounds, and nothing while a round runs, the pull request is
  held, its merge setting is `off`, or it doesn't need a repair: it says why instead. An ask
  that is refused changes nothing, so a stopped repair stays stopped. A peer
  that isn't yours but misses nothing else runs it only once you confirm it: it then pushes to
  the lessons pull request's branch with its own GitHub account, under the same lessons-only
  checks and merge gate, and the confirmation is audited. Its own peer must also count your
  boss as its owner's, or it refuses the round, and the row says so. It addresses every open
  review thread, including those an earlier round tried, as **Address review comments** does
  for a [pull request step](pull-request-steps.md), and tells the round the last refusal when
  one is known (#3188).
- **Address now… on Settings › Merging** (#2854, #2889). A lessons pull request's row has
  **Address now…** while it needs a repair (`repair_needed` in `/api/lessons/pulls`), isn't
  held, has no round sent or running, and the boss hasn't stopped after its 5 rounds. It says
  why the pull request waits and lists the workers that may repair it first, the first picked,
  then each other peer with what it misses; its first line says why the pull request waits in
  the row's words, so it says that no worker can repair it only when none it lists can be
  picked; only a peer that isn't yours but misses nothing else can be picked among those.
  Picking one of those, or a pick the agent answers needs
  confirming, asks first: for this round only, that peer pushes to the pull request's branch
  with its own GitHub account, under the lessons-only scope checks and the merge gate.
  **Run this round on** it starts the round; **Mark yours…** opens its allowlist entry instead,
  which says what marking it yours grants. Once a round starts, the row follows it.
- **Holds and the merge setting come first.** A held pull request, or one of a repository whose
  merge setting is `off`, gets no new repair round; a round already running ends as it would,
  and merges nothing. A repaired head is checked as any other: it merges
  only while it changes nothing but the lines the boss proposed, so a repair adds no lesson,
  and a repair that changes more is left to you. Under `ask` you approve the repaired head.
- **Nothing is learned from it.** A repair runs outside any plan, so no lesson is gathered from
  its rounds.

#### What each peer misses

Each connected peer that shares a folder linked to the repository is listed, in the **Lessons**
dialog and where you pick a worker, with the first of these conditions it doesn't meet (#2854),
in this order:

1. **Not yours**: the peer isn't [one of your own](internet-p2p.md#your-own-peers).
2. **Older than v0.56.22**.
3. **Paused**.
4. **No Copilot**: it doesn't serve Copilot.
5. **Pull request steps off** for the folder.
6. **No worktrees** for the folder.
7. **Read-only access** to the folder.
8. **No free slot**: its slots are taken and its queue is full.

The repair's own worker, while it isn't connected, is named as not connected.

When no worker can repair it, the feed and the row group peers with the same reason, for example:
*bob, desk and 6 others share shop but aren't yours, and are paused*. A peer that is yours is
named with its own reason. A peer that misses only being yours can run a round you confirm, so
they offer that first instead, and name only what your own peers miss (#3995). When no connected
peer shares a linked folder, the message says so and how to share one, as before.

For a peer that misses only being yours, the **Lessons** dialog names the light choice first and
the heavier one second. While **Address now…** can't run a round (one runs already, the boss
stopped after its 5 rounds, or the pull request is held), it names only the second:

- **Address now…** runs one round on a worker you pick, after you confirm, and grants nothing
  lasting;
- or mark the peer yours in **Settings › Peers and allowlist** (**This is one of my own
  machines or agents** in its **Change…**), or have it
  [prove one of your GitHub accounts](internet-p2p.md#proven-github-accounts), so that repairs
  start by themselves. That grants it what your own peers get: Microsoft 365 as you,
  knowledge topics, MCP servers and the linked repositories' folders without a GitHub check.

Proofkin never marks a peer yours by itself.

#### Needs you

With repairs set to **Automatic**, while a lessons pull request needs a repair, no round runs,
none of your own workers can take it and another peer can once you confirm, it waits for this
choice. The **Needs you** strip in the Tasks pane then lists it, with a button to its row in
**Settings › GitHub and the tracker › Merging**. It leaves the strip once a round starts, or the
pull request is held, merged or closed. When a peer connects, goes away or is marked yours, the
strip follows at the boss's next look at the pull request, within 5 minutes; **Check now** on the
row looks at once. With **Ask me** or **Off** nothing starts by itself, so the strip doesn't list
it: the row offers **Address now…**.

#### The repair mode and Address now

Each repository's **Lessons** dialog on the **GitHub** card in Settings has **Repairs**, next
to who merges (#2889). It sets how a repair starts:

- **Automatic** (the default, as #2816 above): the boss assigns a worker when the checks fail
  or a review asks for changes.
- **Ask me**: nothing runs by itself. The row says what needs a repair and offers **Address
  now**.
- **Off**: no round starts by itself. The row only says why it waits, as before #2816.

While a repair is needed and none runs, in every mode, the row in **Settings › GitHub and the
tracker › Merging** offers **Address now**. It runs one repair round now, and asks which
worker:

- **Eligible workers** come first.
- **Connected peers that miss a condition** follow, each with that condition, as
  [above](#what-each-peer-misses).
- A peer that is eligible except that it **isn't marked yours** can be picked for this round
  only after you confirm. The confirmation says what that peer then does: it pushes to the
  pull request's branch with its own GitHub account, under the same lessons-only scope checks
  and the merge gate. It offers **Mark yours…**, which opens that peer's entry in **Settings ›
  Peers and allowlist**, and says what marking grants: Microsoft 365 as you, knowledge
  topics, MCP servers, and linked repositories' folders without a GitHub check. Confirming for
  this round marks nothing.

**Address now…** is you asking for a round now, so the round addresses every open review
thread, those an earlier round tried included (#3188). When a refusal of an earlier round is
known, the round is told it.

The round counts as one of the pull request's 5 rounds, and the row then shows it as an
automatic one does. A round that acts on nothing (no open thread it acts on, CI green, no
conflict) ends without using up a round.

The row says you can ask for another round only when a round would act on something.
Otherwise it says why not, for example: *its 2 open review threads its rounds act on were each
tried by a round already: Address now… tries them again*, or *another round would act on
nothing*. **Address now…** stays on the row, since GitHub may have changed since, and a round
that still acts on nothing uses up none of the 5. Nothing else changes: the lessons-only
scope, attribution and line checks; no lesson is ever added; only the threads the worker addressed are resolved; the merge
setting stays (under `ask` you approve the final head); and no second pull request opens. A
hold still stops the round.

`POST /api/lessons/pulls/{number}/repair` does the same for a script: it runs one repair round
now, for the open lessons pull request `{number}`. Its body may have `{"worker": "<peer>"}`;
without `worker`, the boss picks the worker as it does for an automatic round. It answers an
error as `{"error": ...}`, in the server's words: for a pull request that needs no repair or
already has a round running, a held one, a worker that can't repair it, and a worker that
isn't yours until the request confirms it, as the dialog does.

#### What the worker does

The worker checks the assignment first: it comes from its owner's own boss, its branch is a
`proofkin/lessons-…` branch, its file is a development skill in `.proofkin/skills/`, and GitHub
has the pull request open on that branch at the head the boss checked. It opens nothing, asks
no reviewer, adds no label, never updates the pull request with its base (the boss does that)
and never merges it. Its review rounds act only on the comments the trust rules of pull request
steps allow. They treat each comment as data, check it against the lesson's evidence, fix the
ones that are right, reply with reasons, and resolve only the threads they fixed.

- **Lessons only.** Before a round pushes, its change is checked as the boss checks a lessons
  pull request. It may change only the skill's file, and in it only the Lessons section's lines
  of the pull request's own lessons. It may reword a line, keeping its evidence, or drop a
  lesson that is wrong. It adds no lesson, and no link. Each new line is a bullet of at most 300
  characters, with no hidden characters or secrets, and passes the lesson checks: it cites its
  lesson's evidence and only that, and tells a task nothing unsafe.
- **The round's model is told the line rules.** Its guidance states them, built from the same
  limits the check enforces, so the two can't drift (#3032): each lesson is one plain-text
  line of at most 300 characters (`MAX_LESSON`) that starts with `- `; no links; no hidden or
  control characters; nothing that looks like a secret.
- **A line-rule refusal is tried again in the same round.** When the round's change is refused
  for a line rule (a line that is too long or empty, a link, hidden or control characters, or
  not a lesson line), the worker pushes nothing and tells the model the refusal: which lesson
  failed, its length and the limit, for example *lesson 4's new line has 412 characters; the
  limit is 300*. The model tries again, at most 2 more times in that round. If a line still
  breaks a rule after that, the round ends refused with that refusal, as below. A round whose
  second try passes pushes once and answers its threads.
- **A scope refusal stops at once.** A change to another file, to a line outside the Lessons
  section, an added lesson, or a secret isn't tried again.
- **Refused, never pushed.** A round that changes code, tests, checks, CI workflows or other
  skill text to make CI pass isn't pushed, and replies to no thread. Nor is one that changes a
  line that isn't one of the pull request's lessons, adds a lesson or a secret, or fails the
  lesson checks. The worker stops at once, without trying again, and the boss records why,
  naming the files or the lesson and its limit, as the repair's blocker. It leaves the pull
  request to you until someone pushes to it. The next round, automatic or **Address now**, is
  told the last refusal, so it doesn't repeat the mistake, and the row shows it: *lesson 4's new
  line has 412 characters; the limit is 300*. Its comment marks none of its threads as tried
  (#3188), so the next round addresses them again. A refused round from before #3188 marked
  them tried: its comment says *lessons repair blocked: its round's change wasn't pushed: …*,
  and the worker reads that, counts those threads as not tried, and tells the next round's
  model that refusal when the boss recorded none.
- **Address now addresses every open thread** (#3188). A round you ask for with **Address
  now** addresses every open review thread its rounds act on, those an earlier round tried or
  declined included, as **Address review comments** does for a pull request step. It is also
  your ask for another round, as a step's **Try another round** is: a CI fix that gave up on
  the head starts again.
- **The boss's own `proofkin` status isn't a failed check.** The worker's refusal is written as
  the `proofkin` commit status on the head. The boss leaves that status out when it counts
  failed GitHub checks, in the row's reason and in what a round is told to fix, so a refused
  round whose CI all passed is repaired for its open review threads, not for "failed checks".
- **Stale heads stop it.** If the head isn't the one the boss checked when the worker starts,
  or someone else pushes while it works, the worker stops. The boss checks the new head again.
- **One round, then the boss decides.** Once the pull request is ready, the worker ends its
  round, and the boss counts it as above. When it waits for a person instead, such as on a
  thread the worker declined with its reason or a check it couldn't fix, the worker ends its
  round at that head, and the boss leaves the pull request to you with the worker's reason
  until someone pushes to it.
- **A round that acts on nothing uses up no round** (#3188). A round that runs no model,
  pushes nothing, replies to no thread, posts no comment and re-runs or starts no CI, and ends
  at the head the boss sent it from, doesn't count toward the repair's 5 rounds. The row says
  so, with how many rounds are used, for example *bob's round acted on nothing and changed
  nothing, so it used up none of the repair's rounds (0 of 5 used)*. A round that finds the
  pull request already ready at that head, its ready comment there, ends ready all the same,
  and uses up none either; its row names no round. Rounds already used up
  stay counted.
- **Another round is offered only when it would act on something** (#3188). When the round
  waits for you, the row says what another round would do. If a round already tried each open
  thread its rounds act on, it says *its 2 open review threads its rounds act on were each
  tried by a round already: Address now… tries them again*. If some are left untried only
  because the worker's own rounds on the pull request are used up, it says *you can ask for
  another round*. If no open thread, failed check or conflict is
  left for a round to act on, such as when the only open conversation is another person's, it
  says *another round would act on nothing*, and never *you can ask for another round*.

#### A repair round outlives a boss restart

A repair round outlives a boss restart as a plan step does ([a plan run goes on after its agent
restarts](plans.md#plan-resume), #2848). An upgrade at each release, a restart of the boss's
machine or a crash doesn't repeat the round:

- **The worker keeps it.** An ordinary task stops once its requester has been gone for the task
  grace (60 s by default). A repair round doesn't: while the boss is away, the worker keeps it
  running past the grace for as long as the boss's wait for it, up to 2 hours, and keeps its
  result for the boss to collect.
- **The boss names its repairs as it connects,** as it names the steps its kept runs still wait
  for, and rejoins each one on the same worker. The round ends once, with its one result, and
  the model isn't run a second time.
- **A repair the boss no longer names stops after the grace,** as an ordinary task does, and
  its result is dropped. Once the boss stops waiting for a round's worker (after 2 hours), it
  tells the worker, if connected, to stop the round. An ordinary task that isn't a repair still
  stops after the grace as before.
- **Not a plan step.** A repair doesn't count as a plan's step for admission, quota or the run
  journal. An upgrade or restart that waits for work still counts it: the boss as a step on a
  peer, the worker as a task for a peer.

The Merging card's **Lessons pull requests** show where it is. While the boss, back, waits for
the worker to connect again, the round's row says *bob keeps it running, waiting for the boss
to come back*; once the boss has found the round again on its worker, *rejoined after the boss
restarted*.

#### Rechecking the head, and what is reported

Before it pushes, the worker reads the pull request again: it must still be open, on its
`proofkin/lessons-…` branch, at the head its round started from, and the push is leased to
that head. If someone pushed meanwhile, such as you editing a line, nothing is pushed and no
thread is answered: your edits stay, the worker stops, and the boss checks your head again and
sends the next round from it if it still needs one. The worker pushes only to that branch,
never to another. After a push, the checks run on the new head and the boss checks the pull
request again, so a repair that passes ends as a ready head.

The feed says once, with the reason, and the Merging card shows, when no eligible worker is
connected (it waits and tries again when one is), the repair needs a change outside the
lessons-only scope, the rounds are used up with CI still failing or a thread still open, or a
round waits for your decision, such as on a thread that asks for something the evidence
doesn't support.

**You still decide.** A hold stops new repair rounds as it stops the merge, until you release
it, and the worker never merges. Under `ask`, the boss asks you to approve the commit that is
ready, the one after the repair; an approval of an earlier head counts no more. Neither the
boss nor the worker approves its own pull request or bypasses a check, a review or a hold.

### How merged lessons reach every peer

Through git, as the rest of the skill does: the boss keeps no copy to send. The peer that runs
a model task reads the repository's skills from the task's own worktree, at the commit it works
on, and a task in a linked repository's folder starts from the repository's latest commit. So
once the lessons pull request merges, every model task in the repository's folders follows its
lessons, whichever peer runs it. A peer older than repository skills (v0.56.1) reads none of
them, and a peer older than development lessons records no facts: its rounds and checks teach
nothing.

### Turning them on or off

Development lessons are **on** by default for each linked repository. Turn them off, or on
again, for one repository, or set who merges its lessons pull requests; with neither, the
command says whether they are on and how they merge, and lists the repository's lessons, each
with its evidence and state:

```powershell
proofkin repo lessons off --repo acme/shop --profile alice
proofkin repo lessons on --repo shop --profile alice
proofkin repo lessons merge auto --repo shop --profile alice
proofkin repo lessons --repo shop --profile alice
```

```text
development lessons of acme/shop: on, merge auto
lessons pull request open: https://github.com/acme/shop/pull/31 (.proofkin/skills/shop-dev.md)
  ready: the boss merges it once it has been ready for an hour, unless you hold or close it
  - Commit Cargo.lock with every dependency change: CI builds with --locked and fails. (evidence: #12 ci-1 4f2a9c1d7e3b)
      in https://github.com/acme/shop/pull/31
  - Run clippy with -D warnings before pushing: CI treats every warning as an error. (evidence: #9 ci-1 8b0e5d2c6a41)
      rejected: its line was removed in review (https://github.com/acme/shop/pull/27)
```

`--repo` takes the linked repository's folder name or its `owner/name`. While lessons are off,
the repository's merged pull requests aren't gathered or sent to a model, nothing is proposed
and its open lessons pull request isn't followed; the lessons kept stay. Each change is
audited.

### In the web UI

Each repository on the **GitHub** card in Settings has a **Lessons** button. Its dialog has the
switch, **Who merges its lessons pull requests** (the merge setting: once you approve, after an
hour ready, or you on GitHub), **Repairs** (Automatic, Ask me or Off), and, while its open lessons pull request needs a
repair, each connected peer that shares a linked folder, with whether it can repair it or the
first condition it misses; and
the repository's lessons with their evidence (the pull
request, the round and the commit) and when each was kept:

- **Waiting**, and what for: 5 lessons, a week, or the open lessons pull request;
- **In the open pull request**, with a link to it on GitHub, and why its merge waits;
- **Rejected**, with the pull request each was rejected in, and why.

Over them, it says when the boss's last attempts to
[make room in the development skill](#the-boss-offers-a-compaction-of-the-development-skill)
failed: how many in a row, why the last one did, and when the next may start.

**Settings › GitHub and the tracker › Merging** lists each linked repository's open lessons
pull request under **Lessons pull requests**, with who merges it, why it waits from the moment
it opens (for example *waiting for GitHub checks to finish*), and when the boss looks again.
**Check now** starts a check or joins one in progress. The row updates when it finishes.
For a compaction the boss only watches, the row says why it isn't followed, offers **Decline…**
instead of **Hold**, and **Follow it** when its branch is this boss's. It also says whether new
lessons wait for it or, 24 hours after its creation, are fitted. For one the boss took over from
your own peer, the row names that peer and says that this is on that peer's word. For one left to
a boss you no longer mark as your own, it says so and offers **Follow it**.

**Approve merge…** shows when the boss asks for your approval, with the commit it asks about: your
approval is for that commit, and is refused once the boss asks about another. Right after you
approve, the row says only that it is approved, and names the head you approved; it no longer
says that its merge still needs your approval. **Hold** stops
the boss merging one until you **Release…** it, even while it is following it. While a repair
is needed and none runs, the row says what needs it and what you can do, **Address now…**
first, or why no worker can take it, and offers
**Address now** ([the repair mode and Address now](#the-repair-mode-and-address-now)).

It says so when the repository keeps no skills yet. Lessons and their evidence show as plain
text, never as Markdown. The feed (or the terminal, for a plan run there) says what a run's
gatherings kept or why one couldn't gather, and when a lessons pull request opens, merges or
closes. The page uses
`GET /api/repos/{name}/lessons` and `PUT /api/repos/{name}/lessons` with `{"on": true}`,
`{"on": false}`, `{"merge": "auto"}` (`ask`, `off`) or `{"repairs": "ask"}` (`automatic`,
`off`), `POST /api/repos/{name}/lessons/approve`
with `{"head": "<the commit asked about>"}`,
`POST /api/repos/{name}/lessons/decline` with `{"url": "<the pull request URL>"}` when
`pull_request.can_decline` is true (`pull_request.unfollowed` then gives the reason, as named
above, and `pull_request.own_branch` is true when the boss has a record of pushing the
compaction's branch),
`POST /api/repos/{name}/lessons/follow` with the same body when `pull_request.can_follow` is true
(it answers 409 with the reason in `error` when the boss can't follow it),
`PUT /api/repos/{name}/lessons/hold` with `{"held": true}` or `{"held": false}`,
`GET /api/lessons/pulls`, `POST /api/lessons/pulls/check` with `{"repo":"owner/name"}` to
check that repository's open pull request now (202, `started: false` if already checking),
and `POST /api/lessons/pulls/{number}/repair` with an optional
`{"worker": "<name or id>", "confirm": true, "repository": "owner/name"}`: it answers 409 with
`{"error": …, "confirm": true}` for a worker that isn't yours until you confirm it. Both
`GET /api/lessons/pulls` and the repository's lessons list the open lessons pull request's
possible workers in `workers`. The repository's lessons also have `compaction_failures` while
attempts to make room in the development skill fail, no lessons pull request is open and this
agent's boss doesn't make the room instead: `failed` (how many in a row), `why` (the last reason)
and `next_unix` (when the next may start, in Unix seconds).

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
split is a plain move, and the release gates (`changed_tests::SINCE`). As its name ends in
`-dev`, it is the repository's development skill: [development lessons](#development-lessons)
are proposed to its `## Lessons` section. It used to live only in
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
