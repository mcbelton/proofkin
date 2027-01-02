# Evidence-driven development with agents

Plans can do evidence-driven development (EDD) across a team: you write down what must be
true (**claims**), agents do the work, and a claim counts as proven only by **evidence that
doesn't rest on a model's word**. That means checks the worker's runtime ran, or a
teammate's sign-off, each signed with the key of the agent that produced it.

**1. Each owner defines the checks for their folder.** Checks are commands such as tests and
linters. Peers see only the check names, never the commands.

```powershell
proofkin share add app D:\src\app --access full --worktrees `
  --check test="cargo test --locked" --check lint="cargo clippy --all-targets -- -D warnings" --profile alice
proofkin peers allow <boss-ticket> --profile alice --delegate --access full --share data,app
```

Not sure which commands build and test the folder? Proofkin proposes checks from its files
(package.json, pyproject.toml, go.mod, a .NET solution, Maven or Gradle, Cargo.toml, a
Makefile, and the steps of its CI workflows), and you pick which to keep, after trying them
once on the default branch: `proofkin share checks app --detect --try --profile alice`, or
**Checks…** in the web UI. See [Proposed checks and Try checks](#proposed-checks-and-try-checks).

Checks in worktrees can reuse their build caches. See **Worktrees** below for where the
caches live and which settings to use.

**2. The boss writes a plan with claims.**

```text
claim: PARSE-1 The parser accepts empty input
claim: PARSE-2 A reviewer signed off the change
fix @alice:app verify=test,lint attempts=3 claims=PARSE-1 Make the parser accept empty input, with a test
review after fix #qa:app apply=fix verify=test claims=PARSE-1 Review the change and check it independently
signoff after review approve @carol claims=PARSE-2 Approve the parser change for release
```

| Plan option (before claims and steps) | What it does |
| --- | --- |
| `tracker: owner/repo`, `tracker: host/owner/repo` or `tracker: ado:organization/project` | Sets the run's [tracking repository](lifecycle.md#tracked-work), on the profile's GitHub host or on the host it names (such as a GHE.com one), even without a tracker link, or the Azure DevOps project whose [Azure Boards](azure-devops.md#azure-boards) track it. It maps nothing: the [privacy guard](lifecycle.md#the-trackers-privacy-guard) still checks it. |
| `track: #N`, `track: owner/repo#N`, `track: host/owner/repo#N`, the issue's address, `track: ado:organization/project#N`, `track: title` or `track: off` | Works on an existing issue, or an existing [Azure Boards work item](azure-devops.md#a-work-item-you-name) (its Tasks go under it), creates a new run issue with a title, or turns off [tracking on GitHub](lifecycle.md#tracked-work). |
| `project: name` | Puts the plan in a [project of several repositories](plans.md#projects-an-app-of-several-repositories): its run is tracked in the project's tracker unless `tracker:`, `track: owner/repo#N` or `track: ado:organization/project#N` names another, and its pull requests merge in the project's order. |
| `retro: off` | Skips the [retrospective](plans.md#plans-learn-from-their-runs) for this run. |
| `delegate: off` | Keeps this plan's sign-offs and declined pull request comments for people, even if delegated sign-offs are on. |
| `checks: local`, `ci` or `auto` | Says where steps whose work goes to a `pr` step run the checks their folder's pull request CI also runs: on the worker, [left to that CI](pull-request-steps.md), or whichever finished them faster. Overrides the profile's `plan checks`. |
| `model: name` | Sets the model for steps that don't have `model=`, e.g. `model: claude-sonnet-5.5`. Use it only when all model steps use the same provider. |
| `effort: level` | Sets reasoning for steps that don't have `effort=`: `minimal`, `low`, `medium`, `high`, `xhigh` or `max`. It can span providers. |
| `context: max` or `context: default` | Sets the context window for model steps that don't have `context=max` or `context=default`: `max`, the largest the step's model offers on its provider, or `default`, the provider's normal one (see [Models](accounts-and-profiles.md#models)). It can span providers. |
| `kind: bug`, `feature`, `enhancement`, `docs` or `task` | Says what kind of work the plan is: `bug` (something that works wrong), `feature` (something new), `enhancement` (something that works, made better), `docs` (documentation only) or `task` (work that isn't a change to a repository, such as a document, research, a decision or an event). Any case, kept in lower case; another value is refused. A tracked run's issues get its [type and label](lifecycle.md#tracked-work). |
| `priority: urgent`, `high`, `normal` or `low` | Says how much the plan's work matters: where its work waits for room, the higher priority starts first, and no step that runs stops. Without it, `normal`. Any case; another value is refused. You can change it while the plan runs or waits; see [plan priority](plans.md#plan-priority). |
| `about: summary`, and the lines indented under it | Describes the plan in Markdown: its first line is the summary, and the lines indented under it continue it, as a step's text does, kept as written. At most 6,000 characters. A tracked run's issue shows it in an **About** section. |
| `wait: #N`, `wait: owner/repo#N` or `wait: plan N` | Holds the whole plan: no step starts until the issue is closed as completed (or the pull request merged), or until plan N has finished with its pull requests merged. See [Plans that wait](plans.md#plans-that-wait-and-plans-that-touch-the-same-files). |
| `supersedes: #N` or `supersedes: owner/repo#N`, several separated by commas | Names the pull requests this plan takes over, such as a bot's that failed CI. They make no wait: `wait: overlapping` adds none for them, and the plan check refuses a `wait:` line for one. The plan's pull request names them in its description, and when it merges the boss closes each that is still open. See [Pull requests a plan supersedes](pull-request-steps.md#pull-requests-a-plan-supersedes) (#2529). |

Use each of these lines at most once, except `wait:` and `supersedes:`, which a plan may have
several of; the pull requests of several `supersedes:` lines add up.
`model:`, `effort:` and `context:` don't apply to sign-offs,
pull requests, team steps or `@workiq` steps. The plan check warns about an unused
choice, and refuses one that no peer a step may go to offers. Comments (`//`) stay out of the run, so say
what a plan is for with `about:`:

```text
kind: bug
about: Empty lines in a step's text go missing
  **What happens**
  The parser drops them.

  **What should happen**
  They are kept as written.
fix @alice:app verify=test Keep the empty lines in a step's text
```

| Step option | What it does |
| --- | --- |
| `verify=a,b` | After the model finishes, the **worker's runtime** (not the model) runs those checks in the task's folder or [verifies a passing tool run on the identical tree](check-time.md#a-check-the-model-already-ran). It records exit codes, durations and the end of their output. The step fails if any check fails. See [the exception for pull requests](#checks-that-fail-without-the-change). For Rust dependency changes use `verify=deps,fmt,clippy` (with the folder's own check names) to update `Cargo.lock` first. A model step whose work goes to a pull request uses `verify=fmt,clippy,changed` to run the tests it adds or edits before its pull request opens (see [the `changed` check](#the-changed-check)). `verify=hooks` runs the repository's own pre-commit and commit-msg hooks on the step's changes, from the base branch's hook config (see [the `hooks` check](#the-hooks-check)). A check whose files the step's change doesn't touch, such as `clippy` on a Markdown-only change, isn't run and is signed as not affected ([checks a change doesn't affect](#checks-not-affected)). |
| `force=a,b` | A comma list of checks (`force=clippy`) the step runs even when its change touches none of their files, so a worker doesn't skip them as not affected ([checks a change doesn't affect](#checks-not-affected)). A forced check is added to the step even when its `verify=` doesn't list it: the step's checks are its `verify=` list plus its forced ones, each once. It is signed passed or failed, never not affected. Not on pull request steps, sign-offs, team steps, `@workiq` steps or `access=read`, which can't have checks. A repository's [plan conventions](plan-conventions.md) can force checks too (`force:`). |
| `attempts=N` | With `verify=`, the model can try up to N times (at most 5). A retry after failed checks gets the failing output. If a later `apply=` or pull request step needs the work and the worktree has no changes, the attempt fails before checks. The retry gets the reason and the previous reply as external content (secrets redacted, at most 2,000 characters). When attempts run out, the model step fails and steps that depend on it are skipped. A no-change failure keeps the last model reply before the reason in the step result and run report. A model run that stops before it finishes (a Copilot run may take up to an hour, not counting its own checks) also uses up an attempt: the next one goes on from what it changed. A Copilot run that reaches that limit on the step's last attempt, having changed files, goes on once more from where it stopped (*going on past the 1 h limit (once)*), and the step's checks then decide as usual; a second time-out fails the step ([a model run that stops](#model-run-stops)). |
| `claims=ID,...` | The claims this step's evidence counts towards. Claims must be defined with a `claim:` line first. |
| `expect=pattern` | What the whole answer of the step's model must match, else the step fails: plain text, letter case ignored, where `*` stands for any text, line breaks included. A word anywhere in the answer is `expect=*synced*`. Given once, one word without spaces, and only on a step a model runs. The step isn't tried again ([a step that fails on its answer](plans.md#step-answers)). |
| `apply=step` or `apply=a,b` | Applies that earlier step's commit (as a patch) in this step's own worktree first, to build on it or check it. The step must run after each step it applies (`after`), and the earlier step must leave changes to apply; reviews and other steps whose work nothing uses can still finish without changes. A step with no `issue=` or with the same issue checks the work independently when possible (see [squads and plans](plans.md#squads-and-plans)). If the repository moved on since that work was made, it is merged onto the repository as it is now, its conflicts left for this step's model (see *Earlier work on a repository that moved on* below). A change in that work to a file in the repository's `.proofkin/` applies only if this step's own words name the file as one it changes ([What tasks may do](security-model.md#what-tasks-may-do)). Needs edit access in a `--worktrees` folder. Several steps (`apply=a,b`) make a [fan-in](#fan-in-steps): it runs after all of them, starts from the first one's commit, merges the others' patches onto it in the order given, and leaves any conflict for its model. |
| `base=RUN:STEP` | Starts from the commit step STEP of an earlier evidence run RUN made, merged or not: its patch, from the run's signed record (which must check out), is applied in this step's worktree first, merged onto the repository as it is now if the repository moved on since (its conflicts are left for this step's model). The plan check says when the run, its step or its patch isn't there. Not with `apply=`; needs edit access in a `--worktrees` folder. A run's card has **Build on it…**, which starts such a plan; the run's card then shows it as *Continued in plan N*, and plan N's card says which run it builds on. |
| `skill=a,b` | Puts those skills (instructions: procedure, rules, output format) in the step's prompt; a skill of your own only within its [sharing scope](knowledge-sharing.md). See [The lifecycle](lifecycle.md) |
| `agent=name` | The step acts as that [agent](lifecycle.md#agents): its instructions come first in the prompt, and its skills and MCP servers are added to the step's own (and its `model:`, unless the step or plan names one). Not on sign-offs. |
| `model=name` | The model the step runs on, e.g. `model=claude-sonnet-5.5` (otherwise the plan's model, the named agent's, or the peer's default). The peer refuses a model its owner doesn't allow, so a squad step goes to another member; the plan check refuses the step when no peer it may go to offers the model: its owner doesn't allow it, or its Copilot model list doesn't have it (see [Models](accounts-and-profiles.md#models)). Not on sign-offs, team steps or `@workiq` steps. |
| `effort=level` | The reasoning effort its model works at: `minimal`, `low`, `medium`, `high`, `xhigh` or `max` (otherwise the plan's effort or the peer's default; a model that supports fewer takes the nearest below, see [Models](accounts-and-profiles.md#models)). The peer refuses an effort its owner doesn't allow, so a squad step goes to another member; the plan check refuses the step when no peer it may go to allows it. Not on sign-offs, team steps or `@workiq` steps. |
| `context=max` / `context=default` | The context window its model runs on: `max`, the largest the model it runs on offers on its provider (after a fallback, that model's), or `default`, the provider's normal one (otherwise the plan's `context:`, else the peer's default, else `max`; see [Models](accounts-and-profiles.md#models)). A peer whose owner doesn't allow the window runs the step on the largest it allows, and the result says so. One window per step. Not on sign-offs, pull request steps, team steps or `@workiq` steps. |
| `context=a,b` / `save=topic` | Puts knowledge base topics in the prompt / saves the step's verified result as a topic. Among `context=`'s items, `max` and `default` (any case) name the context window and every other item is a topic, so `context=max,arch` does both; a topic named `max` or `default` is put in only by `context=all`. Each topic goes to the step's peer only within its [sharing scope](knowledge-sharing.md), and a new topic `save=` makes starts as `own`. |
| `mcp=a,b` | Lets the model use those MCP servers the folder's owner offers you (see [MCP servers](security-model.md#mcp-servers-owner-controlled-tools-for-peers-tasks)) |
| `approve @person` / `approve @me` | Instead of a model, a team member (or you) approves or rejects, seeing the earlier steps' results, or asks for changes: the steps it waits for are done again with their note, then they are asked again. |
| `changes=N` | On a sign-off: how many times its approver may ask for changes (0 to 5, default 2). |
| `team @lead:folder`, `levels=N` | Instead of a model, the lead's team does it, with the folder's team plan ([team steps](plans.md#team-steps-handing-work-down-a-level)). `levels=` (1 to 3, default 1) is how many levels down it may go. |
| `pr @peer:folder` | The folder's agent opens the pull request with the work of the steps before it there, then waits until it is merged ([pull request steps](pull-request-steps.md)). Takes `timeout=`, `issue=`, `reviewers=`, `approvers=`, `labels=`, `update=off`, `comments=off`, `ci=off`, `tell=off`, `draft=on`, `merge=owner` or `merge=hold` and `delegate=off`. |
| `comments=off` | On a `pr` step: leave review threads for people to address. Merge conflict handling is unchanged. |
| `delegate=off` | On a `pr` step: leave review comments the worker declined for a person to decide. |
| `ci=off` | On a `pr` step: leave failing checks for people to fix. |
| `tell=off` | On a `pr` step: send code owners no message that this pull request needs their approval. A plan can only turn it off; the owner sets the rest ([asking code owners for approval](pull-request-steps.md#asking-code-owners-for-approval-4783)). |
| `draft=on` | On a `pr` step: open a draft and mark it ready for review once its checks and reviews allow it. |
| `reviewers=me,carol,octocat` | On a `pr` step: who is asked to review the pull request, by GitHub account (`me`, a peer on your allowlist, a `#squad`'s members, or a GitHub login; `none` asks no one). Peers that review the repository are also sent a review request ([peers that review](pull-request-steps.md)). Without it, those who signed off before it are asked, and one reviewing peer, a code owner if any. |
| `approvers=auto\|ask\|people\|none` | On a `pr` step: who is asked for the approvals its pull request still needs. `auto` (the default where a peer offers approving, else people): peers that approve automatically, code owners first, then those that ask their owners, then people; `ask`: only peers that ask their owners, then people; `people`: people only; `none`: no one ([peers that approve](pull-request-steps.md)). |
| `labels=windows,ci` | On a `pr` step: labels the folder's agent adds to the pull request as it opens it, so that the workflows that run when a label is added run before the merge (at most 10; repeat it to add more). A repository's `pr_labels:` [plan convention](plan-conventions.md#labels-for-pull-requests) adds its own after them. With automatic merges, the boss merges only once a check run from each workflow they start passed, or none appeared in 5 minutes; a failed one gets a CI-fix round ([labels](pull-request-steps.md#pull-request-labels), [the checks a label starts](pull-request-steps.md#labeled-checks)). |
| `timeout=30m` | Cancels the step if it runs longer (`s`, `m`, `h` or `d`, up to 7 days), on every peer working on it. Only the time its task runs counts: not the time it waits at its peer before it starts (for a free slot, its machine, a folder, or its peer to come back), paused time, time the machine sleeps (its peer's too, once the peer says how long), the time its member merges its base branch in or resolves the conflicts that brings, up to as long as the timeout ([merge time and timeouts](merge-time.md)), or the time its member runs its checks after its model, which keep their own limits ([check time and timeouts](check-time.md)). A step that goes on at its peer after this agent restarts keeps its clock; one its peer came back without, having restarted too, starts a new one. A timeout while it merges, or while it runs its checks, runs it again by itself, once, with twice the timeout, at most 7 days. Its card says how much it has used, and **Resume…** can give any step that runs again a new one ([squads and plans](plans.md#squads-and-plans)). |
| `workiq=all` / `workiq=email,files` | Searches your Microsoft 365 (Work IQ) for the step's first sentence when the step is sent, and puts what it finds in the prompt before `Your task:`. `all` searches everything; a list names sources: `email`, `meetings`, `files`, `teams`, `people`, `connectors`. Not on sign-offs. See [Microsoft 365 search in a step](plans.md#microsoft-365-search-in-a-step-workiq). |
| `issue=#15`, `issue=owner/repo#15`, `issue=host/owner/repo#15` or `issue=` and the issue's address | In a [tracked run](lifecycle.md#tracked-work), the step works on the named issue instead of a new sub-issue. A bare number uses the run's repository, and in a [project](plans.md#projects-an-app-of-several-repositories) the project's tracker, else its only repository. The task gets the issue's title and body in front of it (as external content, secrets redacted, cut at 20,000 characters, saying how much was left out), then the comments people wrote on it by the time the run starts or resumes, newest first (each redacted, 10,000 characters in all, saying how many older ones were left out), so the plan needn't repeat them; a comment added while the run runs reaches the tasks sent after the repository's GitHub event subscription hears it (#2522). The run's own tracking comments and apps' comments are left out; those a person wrote from the same account are kept. Each other step whose text names the issue (`#15`, `owner/repo#15` or its address) gets the same text, after its own issue's; one issue is never given twice, and issues the plan doesn't work on aren't given. Its commit is titled with the issue's title, except in another repository than the issue's when the issue's isn't public (#4430). |
| `move-after=N` | On a step a model runs pinned to a peer: how many minutes (1 to 1440, default 10) it waits on its peer before it moves to its squad: with `or #squad`, for a free slot, its [hourly limit](plans.md#plan-hourly-limit), [its upgrade](internet-p2p.md#pinned-steps-wait-for-the-upgrade) or the peer to resume; without, while the peer is offline, on standby or asleep ([a pinned step follows its squad](plans.md#plan-move)). |
| `pin=strict` | On a step a model runs pinned to a peer, without `or #squad` or `move-after=`, for a step that truly needs its machine: it never moves to a squad by itself. It fails as before when its peer isn't connected, and the [automatic resume](plans.md#what-the-boss-does-by-itself) gives that peer up to an hour to come back ([a pinned step follows its squad](plans.md#plan-move)). |
| `pin=own` | As `pin=strict`, and the step runs only while its peer is your own and on a company-managed machine: for a step that carries what only your own machines may get. Steps after it go only to such peers too. `pin=own:devboxes`: only while its peer is in squad `#devboxes` as well. |
| `os=linux` / `os=linux,windows` | The operating systems the step's runs, tests or builds need: `linux`, `windows` or `macos`, in any case; repeat it to add more. The plan check warns when no member of its squad (or the peer it names) runs one, by the system each last told the boss ([the systems squads run](plans.md#plan-systems)); it doesn't change where the step runs. Give it when the step needs a system its words only name: the check also reads a clear request in them (*Run the tests on Linux*), not a mention (*fix the test that fails on Windows*). Not on sign-offs, pull request steps, team steps or `@workiq` steps. |
| `access=read` | The step's task only reads: its member runs its model read-only in the folder, whatever access you have there, with read tools only, no shell and no writes, as it runs a lead's turn. Only a member on v0.56.26 or later runs it; the plan check names an older one. Only on a step a model runs, and not with `verify=`, `attempts=`, `apply=`, `base=` or `mcp=`; its member refuses a task that only reads with MCP servers, checks or earlier work. The Inbox answers a [repository question](inbox.md#questions-and-build-failures) with such a step. |

<a id="review-fix-rounds"></a>
<a id="review-that-changes-nothing"></a>
**A review told to change nothing.** A model step whose words tell it to change nothing
(*change nothing*, *make no changes*, *report-only*, *do not modify any file*; not *change
nothing else*) and that applies other model steps' work (`apply=`) only reports what it
finds. Only an unconditional instruction to the step counts (#3179): not one kept to some
files (*change nothing under `.proofkin/`*, *change nothing in docs/*, *make no changes to
any file under src/*, *in docs/x.md, make no changes*), one for a single case (*if no page
describes it, change nothing*, *if no page describes it, report that, and change nothing*,
*change nothing if the check passes*, or after *unless* or *when*), or what something else
does (*without it, the action changes nothing*, *it changes nothing*, *the task runner reads
the config and changes nothing*). *This step changes nothing*, *you must change nothing*,
*change nothing at all*, *make no changes to files* and *report each finding, if any, and
change nothing* count. When its
checks (`verify=`) fail on that work, the plan doesn't end there: the steps
whose work it applied are done again from their work, told what the review found and the
end of each failing check's output, then the review runs again on the new work (#2531). Its
card says, for example, **reviews again once impl is fixed with what it found (fix round 1
of 2)**. It sends the work back at most 2 times; if its checks still fail, it fails, saying
so, and you choose: its card offers **Fix with these findings**, which resumes the run with
the review sent back, so its findings and the failing checks' output go to the steps whose
work it reviewed once more, next to **Try again**, which only runs the same review again, as
its title says (**Resume…** offers both too). Findings it reports while its checks pass
don't send the work back. The plan check notes such a review when it has checks and one
attempt, since its own retries can't fix the work. A review that fixes what it finds is
usually better: the planner drafts one that changes nothing only when the goal asks for a
report-only review. Fix rounds aren't kept across a restart of the boss.

<a id="fan-in-steps"></a>

**Steps in parallel, and the fan-in step that joins them** (issue #2309). Steps with no
`after` between them run at once, each in its own worktree. A step that needs the work of
several of them is a **fan-in**: it runs `after` each of them and names each in `apply=`, in
the order their work should merge:

```text
claim: F-1 Reports can be exported as CSV
core @alice:shop verify=test claims=F-1 Change src/export.rs: write the report as CSV
docs @alice:shop Change docs/export.md: describe the CSV export
join after core,docs @alice:shop apply=core,docs effort=low timeout=45m Join the work of core and docs: resolve any conflict, and change nothing else
review after join #qa:shop apply=join verify=test claims=F-1 Review the whole change
ok after review approve @carol claims=F-1 Ship the CSV export?
ship after ok pr @alice:shop
```

- It starts only once every step it applies is done. The plan check refuses a step that
  doesn't run after each step it applies, as it does for a step that applies one.
- It starts from the commit of the first step it applies (`core`) and merges the others'
  patches onto it, in the order `apply=` names them (here `docs`). Work they share from an
  earlier step is merged once, but only in the version that is there: work built on an
  earlier version of a step done again since (after a sign-off asked for changes) is merged
  whole, so what changed shows as conflicts rather than being undone. Each step's result
  keeps the SHA-256 of each earlier patch it started from, with the run, so this holds after
  the boss restarts or is upgraded, and when the run is resumed. A step whose result doesn't
  say, as in runs saved before it was kept, is merged whole.
- A conflict between their work is left in its worktree, as for *Earlier work on a
  repository that moved on* below. Its model is told which files have conflicts and how the
  work came together, resolves them, then does its task, so a light model is enough for a
  step like `join`. Its result says how the work came together: "It started from the work
  of step `core`, with the work of step `docs` merged onto it (1 file had conflicts for its
  model to resolve: `README.md`)."
- Its checks can still fail after a clean merge, such as when one side adds a struct field
  and the other writes a literal of that struct without it (#2974). A fan-in with no
  `attempts=` then gets a second attempt (an explicit `attempts=N` keeps its count), told the
  failing check's output. That attempt, and any after it, runs on the plan's code model: the
  model of the first step it applies that names one, in `apply=` order, else the worker's
  default. It may change what the failure names, such as a missing field or a renamed
  function, and nothing unrelated. A fan-in whose checks pass makes one attempt, on its own
  light model. Its result names the checks run on the joined work, by attempt, or says none
  ran, and its model is told not to say a target compiles unless a check it ran built it.
- A fan-in that times out on its light model also moves to the plan's code model, in the
  automatic resume that runs it again (#3830): there the model most of the steps it applies
  use ([what the boss does by itself](plans.md#what-the-boss-does-by-itself)).
- Give it time to resolve conflicts and run its checks on a busy worker: a repository's plan
  conventions can say how much, and the plan check then warns of a shorter `timeout=`
  ([a fan-in's timeout](plan-conventions.md#a-fan-ins-timeout)).
- Its commit has all the work. A step after it applies it (`apply=join`, here a review), and a
  [pull request step](pull-request-steps.md) after it
  opens one pull request with all of it. Where a pull request step has work on separate
  branches, the plan check suggests the fan-in that joins it.
- It goes only to a peer on v0.56.17 or later, whose release merges the work of each step it
  applies: the plan check names a peer that doesn't (*bob runs v0.56.16: it would start from
  the work of core alone (v0.56.17 merges the work of each step it applies)*), and a squad
  leaves it out.
- The [plan graph](plans.md#the-plan-graph) draws a solid arrow from each step it joins, and the
  [drafter](plans.md#drafting-a-plan-with-a-model) lays out independent steps this way.

<a id="checks-that-fail-without-the-change"></a>

A failing owner-defined check is rerun on a clean checkout of the starting commit when
available. The comparison runs once per task or pull request round for that check and
starting commit. Later attempts reuse its result and note. If the check fails there too,
a step feeding a pull request or a review round leaves it to the pull request's CI;
otherwise failed checks still block the work. A claims check that timed out **while building**
its tests isn't rerun there (#3802). Where the step leaves timeouts to a pull request whose
CI runs the tests, the check says "the claims' tests didn't build in time on this worker; CI
decides" and its record lists `claims` as left to that CI. Otherwise the timeout blocks the
attempt ([check time](check-time.md#the-claims-checks-build-and-tests)). One
that timed out running its tests, or failed, is compared as above. A check left to CI this
way shows as ⚠️ with its reason, in the
same words in the pull request's Proof, the run report (`report.md`, `proofkin runs show`) and
the step's result on the plan card: "⚠️ `claims`: exit 1 in 1230.3s; it fails on this worker
without the change too, so the pull request's CI decides" (without "so the pull request's CI
decides" when it blocked its step). A check that passed keeps ✅, and a failure the change
caused keeps ❌. When the pull request step sees the pull request merged, its result (kept in
the run's record) says which of the merged head's CI checks decided and whether they passed.
For the step's claims such a check counts as left to the pull request's CI (#2853): once the
step's other checks pass, they are proven when its folder's pull request step signed that the
merged head's CI passed, pending while that step runs, and unverified otherwise; a failure the
change caused leaves them unverified whatever CI says. The run report says it on the step:
"`test` failed on belton-devbox without the change too; the merged head's CI passed (PR
#2836)". Its signed evidence then also records the merged head's checks, when they passed, as it
does for checks the boss left to CI (issue #2853).

<a id="the-changed-check"></a>

**The `changed` check: the tests a change adds or edits** (issue #1319). A Rust suite can
take 20 minutes or more on a worker, so plans leave it to the pull request's CI; but a
change's own new tests should run before its pull request opens. The built-in `changed`
check does that: `fix @alice:app verify=fmt,clippy,changed ...`. After the model finishes,
the worker's runtime runs it outside the model's sandbox, as it runs `fmt` and `clippy`,
and it runs only:

- the Rust test functions (`#[test]`, `#[tokio::test]`, ...) the step's change adds or
  edits, compared with the commit the step started from;
- the unit tests of the source files under `src/` the change touches: every test function
  in such a file, which is where its `#[cfg(test)]` modules are.

It never runs a whole integration test file under `tests/`, even one the change touches:
there it runs only the test functions the change adds or edits (`tests/ui.rs` alone has
hundreds of tests). Nor does it run the whole suite: CI still does. Each test runs by its
exact name (`cargo test --locked --test ui -- --exact new_test`, `--lib` or `--bins` for
unit tests, `--manifest-path` for a package in a subfolder). When a test fails, the check
runs it on a clean checkout of the commit the step started from too (built into the step's
`target` folder unless `CARGO_TARGET_DIR` says where): a test that fails there as well (a
Windows-only failure, say) doesn't fail the check, which passes saying "Failed on the
commit the step started from (`abc123`) too, so not counted: `tests::x`." A test the change
adds isn't on that commit, so its failure always counts; any other failing test, or a build
error, fails the check, and the step fails before its pull request opens, its model told
what failed when attempts are left. With nothing to run it passes, saying "Nothing to run:
the change adds or edits no Rust test, and changes no source file with unit tests." It
needs full access in the folder and a worker on v0.56.0 or later, which the plan check
says; it isn't run on demand, nor by a merge round. Its output names the tests it ran.

For integration tests, `changed` follows `mod` declarations (including `#[path]`) and
`include!` from `tests/NAME.rs` or `tests/NAME/main.rs` into files under `tests/`. For
example, if `tests/ui.rs` declares `#[path = "ui/pages.rs"] mod pages;`, an edit to
`loads` there runs `pages::loads` in `ui`. If several targets load a shared module, the
check runs its edited tests just once, in the first target by name. A declaration whose
`cfg` is off, also one a `cfg_attr` adds, loads nothing, and neither does one in the body of
a `macro_rules!`. Where a `cfg` the check can't
evaluate, such as a feature, decides in every target whether it loads the file, the check
tries those targets in turn until one's test harness lists the test. It goes on to the next
target if the listed name can also come from another file that target may load. If it can't find a
target for a changed file with tests, such as one no `mod` declares, the step card names
the file and says why its tests didn't run, also when `changed` leaves its other tests to
CI. The result still reflects the tests that ran.

A change to core files can select most of the suite, more than a worker runs in the checks'
time limit (issue #2790). Where the step's work goes to a pull request whose CI runs the
folder's tests (its plan conventions say `checks: ci`, the plan left checks to that CI, or
the folder's CI checks, `proofkin share checks --ci`, include its whole suite), the check
leaves a selection too long for the worker to that CI: one estimated at over 10 minutes from
how long the selected tests took on this worker, not how many they are (what the estimate is
made of, what happens with no recorded time, and the cheaper `changed` after a merge of the
base are in [check-time.md](check-time.md#when-changed-would-take-too-long)). It runs none
of them then and passes, saying "left to CI: changed selects N of M tests", and which test
binary made it too long; the step passes on its other checks, and the pull request's CI runs
the tests. The step's record lists `changed` as left to the pull request's CI (⏭️), not as a
pass, so the pull request step signs its merged head's CI, which decides the step's claims.
Smaller selections, and folders whose pull request CI doesn't run the tests, run as
above. The model's `run_check` tool runs check `changed` the same way: it selects the same
tests and leaves the same selections to CI, reading this worker's recorded test times when it
runs. When it can't find a selected test by name in its target, or a file's tests have no
Cargo target it knows, its answer says it "ran a subset" and names every test and file it
didn't run, so a pass there covers only the tests it ran.

When `changed` passed in a pull request round and the round then merges its base before the
push, the runtime's check runs only what that merge changed, where the pull request's CI runs
the folder's tests
([what it runs after a merge](check-time.md#what-changed-runs-after-a-merge)).

A selection the worker runs can still go past the checks' 30-minute limit. On such a step,
a `changed` that times out after the model finished doesn't fail the step either: the step
ends done, and the check shows as a warning (⚠️ "it timed out on this worker after the model
finished, and the pull request's CI runs the folder's tests, so that CI decides") in the
step's result, the run report and the Proof in the pull request's description. The pull
request step then signs its merged head's CI, which decides the step's claims. A `changed`
timeout on a folder whose pull request CI doesn't run the tests, and other checks' timeouts,
still stop the step as before. Workers do this, and record a `changed` left to CI as such,
only for requesters on the same release or later, which verify these in the signed record.

<a id="checks-not-affected"></a>

**Checks a change doesn't affect** (issue #2884). A check can have a **scope**: the `paths` list
of the files whose change can affect it. Before it runs a check that isn't forced, the worker
compares the files the step's change touches (compared with the commit the step started from,
including new files) with the check's scope. A check without a scope always runs. A built-in
check declares its own scope, so a later one (such as `hooks`) can have its own; today these
have one:

| Check | Files that affect it |
| --- | --- |
| `changed` | Rust code and what builds it: `*.rs`, `Cargo.toml`, `Cargo.lock`, `.cargo/`, `clippy.toml`, `rust-toolchain` and `rust-toolchain.toml` (build scripts, `build.rs`, are `*.rs`) |
| `clippy` | The same files, when the folder's `clippy` check runs only `cargo clippy ...` |
| `fmt` | `*.rs` and `rustfmt.toml`, when the folder's `fmt` check runs only `cargo fmt ...` |

A check with a custom command (another program, or `&&`, `;` or `|`), and every other check,
such as the folder's Node or Python checks, has no scope and runs as before. A folder's own
checks keep running whenever they would.

When none of a scoped check's files is in the step's change, the worker doesn't run it: it
records it as **not affected**, with why ("Markdown only", "changes no Rust code" or "no
change"). A step that only edits Markdown then saves the minutes a `clippy` and a `changed`
would take. The outcome is its own, never a pass:

- the step's signed record lists the check under `not_affected`, with its reason, and the
  signature covers it, so a changed reason fails verification;
- the step's result, the run report, the Proof in the pull request's description and the
  pull request's peer review show it as ⏭️ `clippy`: not affected (Markdown only), apart
  from the checks that ran, and the step's card in the plan view shows it as its own line,
  `clippy: not affected (Markdown only)`, never as passed or failed;
- the step's claims are proven on the checks that ran, or by the record of checks not
  affected when none ran, as when they pass. A step with no checks, and none not affected,
  still proves nothing.

A change that touches one of a check's files runs it as before: Rust code and Markdown in the
same step still run `clippy`. The change is the one the step signs: a renamed file counts as
both its old and its new path, and when `deps` updates `Cargo.lock`, a check that reads it,
such as `clippy`, runs after it. A step can force a check with `force=clippy`, and a repository
can with `force:` in its [plan conventions](plan-conventions.md), a comma list in both
(`force: clippy, fmt`). A forced check runs whatever the change touches and is signed passed
or failed, never not affected. Both add the check to the step's checks: `force=` to its
`verify=` list, and `force:` to the conventions' `verify:` list, which each model step gets.
Only a boss on this release or later asks a worker to skip checks; older workers run
every check.

A not-affected check proves only that the step's change left its inputs untouched. It says
nothing about whether those inputs pass the check: the pull request's CI still runs the
folder's checks on the merged result.

<a id="the-hooks-check"></a>

**The `hooks` check: the repository's own commit hooks** (issue #2523). Proofkin's own git
operations never run a repository's hooks: its worktrees commit with them off, and its clone
updates and pushes run git with them off too, since a hook is the repository's code and a
step's change could rewrite one. A step that should still pass the
repository's pre-commit and commit-msg hooks names the built-in `hooks` check:
`fix @alice:app verify=fmt,clippy,hooks ...`. After the model finishes, the worker's runtime
runs it as it runs the other checks: in a check slot, in the checks sandbox, without the
agent's credentials, with no more network than other checks get, and within the checks' time
limit. Its failure goes back to the model while attempts are left, with the failed hook's
output, like another check's. A folder's [plan conventions](plan-conventions.md) can add it to
`verify:`. It:

- finds the hook setups of the commit the step started from, the way Connect and
  `proofkin doctor` find them (below): pre-commit's `.pre-commit-config.yaml`, hook files in
  husky's `.husky/`, lefthook's config, and a hooks folder committed to the repository that
  `core.hooksPath` names. Scripts only in a clone's `.git/hooks` never run;
- takes their config, and every repository script their hooks run, from that commit's tree,
  never from the step's worktree, so a hook config or script the step changed is not what
  runs. The scripts are those a pre-commit config's local hooks run (a `language: script`
  hook's script or a path its entry names), the paths a lefthook `run` command names, and the
  paths a husky or `core.hooksPath` hook's lines run, alone or after an interpreter such as
  `sh`, `node` or `python`. lefthook reads its config from the copy it runs in, so the copy
  has the base commit's lefthook configs under every name lefthook reads, the files they
  `extends` and its script folders (`source_dir`, else `.lefthook/`), and none the step
  added. A script they run that is missing on the base branch fails the check before any hook
  runs, naming it and the hook that runs it;
- first checks that what they need is installed on the member, as Connect and doctor check
  it: pre-commit and the hook environments its config needs (`pre-commit install-hooks`
  fetches them), lefthook, Node for husky, and the scripts' shell. Checks have no network, so
  if one is missing it fails without running a hook, under "Missing on this worker", naming
  what is missing, on which member, and the command that sets it up. That isn't a fault in
  the step's code, and the model is told not to change the code for it;
- runs them on a scratch copy of the repository with the step's change staged, never in the
  step's folder: pre-commit hooks on the files the step changed, and commit-msg hooks on the
  message the step's commit gets. pre-commit gets a scratch cache seeded from the worker's
  (`PRE_COMMIT_HOME`), so it uses the environments installed there but never writes the
  worker's cache. A hook environment or program found missing only while the hooks run is
  reported under "Missing on this worker" too, apart from the hooks' own failures;
- fails when a hook rewrites files, such as a formatter, naming them: the step's commit
  doesn't get the hook's changes, so the step must make them itself. The next hook runs on
  the step's change as it was;
- runs them only in the worker's OS sandbox, which denies them the network and writes outside
  the check's scratch folder: Bubblewrap (`bwrap`) on Linux and Seatbelt on macOS. Their temp,
  cache and runtime (`XDG_RUNTIME_DIR`) folders are in the scratch folder; everything else, the
  worker's pre-commit cache among it, they can only read. A worker without a sandbox (Windows,
  or Linux without Bubblewrap) launches no hook and fails, naming the hooks it found and why
  it ran none; Connect and `proofkin doctor` still say which hook setup the repository has.
  What a hook can reach beyond that depends on the sandbox
  ([#3362](https://github.com/mcbelton/proofkin/issues/3362),
  [trust and security](trust.md)):
  - **Bubblewrap.** A hook has a network of its own with only loopback, its own process IDs
    and IPC, a new session, a minimal `/dev` and its own `/proc`, and reads the rest of the
    files the worker can read. A read-only bind doesn't stop a connect to a Unix socket, so
    each folder that holds sockets which would let a hook out is hidden behind an empty,
    read-only tmpfs: `/run`, and `/var/run` where it is a real folder (the system's D-Bus,
    systemd, Docker, containerd, Podman and libvirt, WSL's interop with Windows, container
    secrets, every user's runtime folder); `$XDG_RUNTIME_DIR` wherever it is (the session's
    D-Bus, Wayland, audio, SSH and GPG agents, editors' servers, rootless Docker and Podman);
    `/tmp/.X11-unix` and `/mnt/wslg`; tmux's, screen's, Zellij's and Emacs's folders
    (`/tmp/tmux-$UID` or in `$TMUX_TMPDIR`, `/tmp/screens` or `$SCREENDIR`,
    `/tmp/zellij-$UID`, `/tmp/emacs$UID`); rootless Podman's `/tmp/podman-run-$UID` and
    `/tmp/storage-run-$UID`, which it uses without `XDG_RUNTIME_DIR`; the folders of the
    sockets `$SSH_AUTH_SOCK`, `$DOCKER_HOST` and `$CONTAINER_HOST` name, where they are named
    and where they really are; `~/.ssh`, `~/.gnupg`
    and `$GNUPGHOME`; Docker Desktop's, Colima's, Lima's and Rancher Desktop's folders in the
    home folder (`~/.docker/desktop`, `~/.docker/run`, `~/.colima`, `~/.lima`, `~/.rd`);
    Docker Desktop's in WSL (`/mnt/wsl/docker-desktop`, `/mnt/wsl/docker-desktop-bind-mounts`);
    the Nix and Guix daemons' socket folders (`/nix/var/nix/daemon-socket`,
    `/var/guix/daemon-socket`), whose daemons build with the network; and
    LXD's and Incus's (`/var/lib/lxd`, `/var/snap/lxd/common/lxd`, `/var/lib/incus`). A
    folder is hidden only if it exists when the hooks start, under its real path, and never
    `/`, `/tmp` or the home folder. Of `/run` the sandbox keeps the links directly in it
    (NixOS's and Guix's `/run/current-system` still works). In a folder it hides, it shows
    again, read-only, the drives in `/run/media` and the home folder (such as a home folder in
    `/run`), where the folders listed stay hidden. Abstract sockets belong to
    the network namespace, so none outside it is reachable. A hook **can still connect to** a
    Unix socket in any other folder, and some of those would let it out, such as a session
    bus `dbus-launch` started at a path in `/tmp`, an SSH shared connection or agent whose
    socket is directly in `/tmp` or the home folder, an editor's or IDE's server socket under
    `/tmp` (Neovim's or VS Code's without `XDG_RUNTIME_DIR`), a database server's socket in
    `/tmp` (PostgreSQL's or MySQL's), and a container engine's socket in a folder not listed.
    AF_VSOCK sockets, which the network namespace doesn't cover, reach the host of a virtual
    machine such as WSL 2. Reading a network file system, or a folder mounted on demand
    (autofs, such as `/net`), contacts its server, and user and group lookups through SSSD
    reach the directory server. Hooks that need a hidden service, such as pre-commit's
    `docker` hooks, a display or the Nix daemon, fail, as do hooks that need a file in a
    hidden folder;
  - **Seatbelt.** `(deny network*)` denies the network and Unix-socket connects alike, and
    writes are limited to the scratch folder and a few devices (`/dev/null`, `/dev/zero`,
    `/dev/dtracehelper`, the terminals `/dev/tty*` and `/dev/fd`). The profile allows the
    rest, Mach services among them, so a hook **can still ask** launchd (`launchctl submit`),
    LaunchServices (`open`) or another app through Apple Events to start a program outside
    the sandbox, which has the network. The hooks stay in the worker's session too, so where
    the worker runs in a terminal, a hook **can still type** commands into it (TIOCSTI).
    Proofkin doesn't stop either yet.

With no hook setup, or no change, it passes, saying "Nothing to run". It needs full access in
the folder. It isn't run on demand, nor in a pull request's review, CI-fix or merge rounds,
which have no commit on the base branch to take the hooks from.

**Which hook setup a repository has.** Connect a repository and `proofkin doctor` say which
one it has, among the stack its checks use:

- **pre-commit**: a `.pre-commit-config.yaml`;
- **husky**: hook files in a `.husky/` folder;
- **lefthook**: a lefthook configuration (`lefthook.yml`, `.lefthook.yml`, or another name
  lefthook reads);
- **a hooks folder**: a folder committed to the repository that `core.hooksPath` names.

Plain scripts in a clone's `.git/hooks` are **no hook setup**: they differ per clone and can't
come from the base branch. Nor does the `core.hooksPath` Proofkin sets for its own worktrees
count. Connect and `proofkin doctor` also report a **hook tool or hook environment the setup
needs and the worker lacks**, with its fix, so you can install it or drop `hooks` from
`verify:` before a step fails on it ([Connect a repository](connect-repository.md#git-hooks)).

A step line is `name [after steps] [team|pr] @peer[:folder] or #squad [options] what to do`: options
go before the task text (the plan check warns about one typed after it, but not text in
backticks, which is taken as an example). The plan check also warns, without refusing the
plan, about a step whose text tells its task to run a command that needs the network, such
as "Read the issue with `gh issue view 12`": a task's sandbox has no network, and the GitHub
CLI can't sign in there. Mentioning one to say not to run it ("use the issue text you are
given instead of `gh issue view`") is fine. Repeating an
option that takes a list adds to it: `skill=adr skill=api-contract` is
`skill=adr,api-contract`. `agent`, `attempts`, `apply`, `save`, `levels`, `timeout`, `issue`, `model` and `effort` are given once.

A step's task text can go on over the lines after it: lines indented more than the step line continue
it, with their common indentation removed (deeper indentation is kept, so nested lists work), and a
blank line between them is a paragraph break. A line that isn't indented more ends the step. Options
still go only on the step line, and lines after a plan setting, claim or comment are not continuations.

```
review @alice:app verify=test Check the change:
  - the tests cover the new code
  - the docs are updated

  Report anything missing.
```

**3. Agents do the work, and each result comes back with signed evidence.**

- Every delegated result carries an evidence record: the checks and their results, the
  number of attempts, the commit, and hashes of the prompt and output. The worker **signs**
  it with its identity key. The boss accepts it only if it is signed by the peer the task
  was sent to, for exactly the output received. Results show `Signed ✓` in the web UI.
- For a Rust folder, each check's result includes the versions reported by
  `rustc -V` and `cargo-clippy -V` in that checkout, with the toolchain the check's command
  picks, shown next to the result on the card. A
  missing version means that tool didn't report one, that Proofkin can't tell which
  toolchain the command picks, or that the checkout's toolchain file gives a `path`, which
  Proofkin doesn't run. The versions aren't signed, so older releases still verify the
  record. A CI fix records the Rust release found
  in the failed job's log separately, compares it with the worker's, says so in its progress
  and prompt, and installs and runs CI's toolchain only where the worker's owner turned that
  on, off by default; otherwise it leaves that check to CI and never claims it passed
  ([CI's Rust toolchain](ci-fix-logs.md#cis-rust-toolchain-3935)). The boss keeps the last
  release it saw for each repository in `ci-rustc.json` and compares workers' folder versions
  with it and with numeric `rust-toolchain.toml` pins; the Peers list and `proofkin doctor`
  warn on a worker that is behind.
- **Project tools aren't in the evidence yet.** A check's version of Node.js, Python, .NET or
  another tool is still the worker's own. `src/toolsets.rs` reads what each project folder's
  files ask for (the nearest file upward, for each tool on its own) and `proofkin doctor
  --profile` shows it with its source and whether the machine meets it
  ([project tools](commands.md#doctor-and-project-tools)). Nothing is installed, no range is
  turned into a version, and no result records it. Recording a toolset in signed evidence is a
  later part of [Versions per project](versions-per-project.md).
- Every result **names the model** that did the work, as its provider says (Copilot: the
  models the session's usage events name; Claude: the Agent SDK's init message; Codex: the
  thread's model, else `model` at the top of the profile's own `config.toml`). The web UI
  shows it on the task card after the provider (`Step md · Copilot · claude-sonnet-5.5 →
  worker`), and so do the worker's audit log, run records and reports, tracker comments and
  the CLI. A worker also writes it in the signed output's summary
  (``**Model** `claude-sonnet-5.5` (copilot)``), so the record vouches for it.
- An `apply=` patch may not create symlinks or touch files the model itself may not write
  (credentials, git and editor config, agent settings, and files in the repository's
  `.proofkin/` that the step's own words don't name as files it changes).
- **Earlier work on a repository that moved on**: a step that starts from earlier work (an
  earlier step's, `apply=`; an earlier run's, `base=` and **Build on it…**; its own when a
  sign-off asks for changes) starts from your repository as it is now. When the work's patch
  no longer applies as it is, because the repository changed since the work was made, it is
  merged with git's three-way merge (`git apply --3way`), from the versions of the files the
  work was made on; the refusals above come first. Files that don't merge cleanly keep
  conflict markers (`<<<<<<<`, `=======`, `>>>>>>>`), and the step's model is told, before
  its task, to resolve each, keeping both sides' intent. Work that can't be merged even so
  (the version it was made on isn't in the repository, say) fails the step, saying why. The
  result and the run's report say so: "Its earlier work was merged onto the current
  repository (1 file had conflicts, which it resolved)". A [fan-in](#fan-in-steps) merges
  the other steps' work onto the first's the same way, in the order `apply=` names them.
- <a id="worktrees"></a>**Worktrees** (`share add --worktrees`, for a git repository): each editing task runs on
  its own branch `p2p/<peer>/<task>-<time>` in its own worktree under
  `~/.proofkin-worktrees/<profile>` (in the profile's [work folder](work-folder.md) when it
  has one), with git hooks disabled (the repository's own hooks never run as git hooks; `verify=hooks`
  [runs them as a check](#the-hooks-check)). The work is committed there and
  returned as a patch whose hash is signed. Your checkout is never touched and the tasks'
  checkouts stay separate. Review or merge the branch (`git log p2p/boss/...`) when you're
  happy. Removed worktrees keep their branch, until the agent's housekeeping deletes it once
  its work is merged or no longer needed ([Housekeeping](housekeeping.md#task-branches)).
  The commit's subject is the task's title (the
  first line of its own words, at most 100 characters), followed by who asked and who did it.
  A plan step that works on an issue (`issue=#N` or `issue=owner/repo#N`) is committed with the issue's title as the
  subject instead, its own title under it.
  Proofkin's git commands won't abort on line endings, even with `core.safecrlf` enabled.
  Git still normalizes files according to the worker's settings and `.gitattributes`.
  Within the profile's worktrees directory, tasks and pull request worktrees use
  `<folder>/<peer>/<number>` (`1`, `2`, and so on), using the peer named in the branch.
  Each takes the lowest free number. When a worktree is removed, only its untracked
  top-level cache folders, such as `target/`, `node_modules/` and `.venv/`, are moved to
  `.cache/<number>/` beside it. They move back into the next checkout at that number,
  unless it tracks that name, in which case the saved cache is set aside for cleanup.
  If a cache still can't be moved after three brief retries, the worktree builds from scratch
  for that cache. A task says why in its progress and result; a pull request round (fixing
  CI, a conflict or review comments) says so only in its agent's log. Housekeeping removes
  them once no task used that number for 48 hours, and clears the largest once they pass
  40 GiB ([Housekeeping](housekeeping.md#what-it-removes)). Different peers
  don't share caches. If a stopped agent left a worktree behind, Proofkin skips that
  number and leaves its files alone. After saving any work you want from it, run
  `git worktree remove <path>` from the shared repository to free the number.
  For Rust checks, leave `CARGO_TARGET_DIR` unset so each path uses its own `target/`.
  If a task and a pull request step share one target directory, builds from their two
  paths invalidate each other's incremental caches.
  The task's report names the files the commit has (the first 20, then how many more).
  New files of build and tool caches the model made while trying things stay out of it
  (`__pycache__/`, `*.pyc`, `node_modules/`, `.pytest_cache/`, `.venv/`, a top-level
  `target/`, `.DS_Store` and the like), and the report lists them under **Left out**. A
  folder named like a cache that your repository already has (a `venv/` package, say) is
  yours: its new files are committed. New files in the model's temp folder, `.proofkin-tmp/` at
  the top, always stay out, also where your repository has files there or the model ran
  `git commit` itself.
- **Retries**: when a task took more than one attempt, its output is the first attempt's
  report, then, for each later attempt, a line "Attempt 2 of 3, after these checks failed:
  fmt, clippy" and that attempt's report.
- **No commit with conflict markers**: after each model run, before the checks, the runtime
  looks for conflict markers in what the task changed, new files too, as `git diff --check`
  finds them (lines that start with seven `<`, `=`, `>` or `|`, then a space or the line's
  end). An attempt that leaves any fails, naming the files and lines: with attempts left, the
  output says "Attempt 2 of 3, after conflict markers were left in `a.txt` (lines 1, 3, 5)"
  and the next attempt is told where they are. If it was the last attempt, the task fails
  saying so, and what the model changed is committed to the task's branch first; the error
  names the branch and commit. Files whose own lines look like markers (a heading underlined
  with exactly seven `=`) can be given a longer `conflict-marker-size` in your
  `.gitattributes`, which git's check follows.
- <a id="model-run-stops"></a>**A model run that stops**: a Copilot model run may take up to an hour of awake time, not
  counting the time it waits for its own checks (`run_check`, below; time the machine sleeps
  doesn't count either; Claude and Codex runs have no limit of their own; a step's
  `timeout=`, which counts all the time its task runs except [merging its base
  branch](merge-time.md) and [its checks after the model](check-time.md), stops
  any sooner). A run that stops
  before the model finishes (it runs out of time, or its provider fails) is a failed attempt:
  with attempts left, the next one goes on in the same worktree, told why the last run
  stopped. After a Copilot run, the next attempt also sees the worktree's changes since
  the task's base (`git diff --stat`, up to 30 files), its `run_check` outcomes, and the
  first lines of its last three messages (short and redacted). It is told to pick up that
  work and inspect only what it needs to finish. The output says "The model's run stopped
  before it finished: …" then
  "Attempt 2 of 3, after the model's run stopped". If it was the last attempt, the task fails
  with that error, unless its run hit Copilot's hour while still at work (it changed files,
  or was working in its last 5 minutes): then it goes on once from where it stopped, its
  progress saying "going on past the 1 h limit (once)", and fails only if that run stops
  too. A provider failure, a refused model or a time-out with no change fails at once.
  Drafted plans give review steps `attempts=2`, and the plan check notes a review step with
  `attempts=1`. The worker marks the result as stopped and, in a worktree, commits what
  the model changed to the task's branch if it can. The error names the branch and commit,
  and the result carries the patch when it can be sent, alongside the signed evidence.
  In a squad, another eligible member can take the step once and go on from that work
  (see [Squads and plans](plans.md#squads-and-plans)). A check that times out or reports that the
  machine ran out of disk space or memory also stops the task without spending an attempt.
  If another check found a problem in the work, a retry is told only about that problem,
  not told to fix the machine. Checks that run and fail on the work still use an attempt.
  <a id="model-session-stops-answering"></a>A Copilot session can also stop answering without
  its run failing. A Copilot run that shows no activity for 25 minutes of awake time, not
  counting its tool calls while they are within their own timeouts (plus 20 minutes) or have
  none, ends as a failed attempt. After
  the machine slept, the worker asks each running session, of any provider, for a sign of
  life, without a prompt and so without a model turn. A session that answers within 30 seconds
  goes on. One that doesn't is stopped, and its attempt starts over in a new session from the
  work it left, keeping its number and what is left of its time. A second freeze in that
  attempt is a failed attempt.
  A task that stops another way (it is cancelled, or its agent stops) also keeps what the
  model changed before its work was committed: it is
  committed to the task's branch as "… (unfinished)", without build and tool caches. Commits
  the model made by itself are folded into that one. Finished or not, a task's work goes on
  its own branch, also when the model switched to another one, which stays where the model left
  it. A merge, cherry-pick or rebase the model left under way is ended with its files kept as
  they are, conflict markers included. Work those files lack is merged into them first, before
  the checks run: commits the model switched away from, commits a stopped rebase has yet to
  replay or merge, and changes git put aside (`--autostash`). Changes put aside that conflict
  are also kept in the repository's stash list. When such commits can't be merged with conflict
  markers, as a binary file both sides added, the task fails and keeps them on a branch next to
  its own, with `-left` after its name, which the error names. It also fails when another
  worktree has the task's branch checked out: that branch stays as it is, and the unfinished
  work goes on the `-left` one.
- **Checks while it works**: a step's model (Copilot or Claude) can run the step's checks
  itself while it works, with the `run_check` tool its worker gives it (MCP server
  `proofkin-checks`). The tool runs one in the task's workspace, as the runtime will
  (outside the model's sandbox, with your rights), and
  says whether it passed, with the end of its output: at most 10 runs a task, its retries
  included, normally up to 30 minutes each. The Rust claims check and `changed` give builds
  and tests [separate limits](check-time.md#the-claims-checks-build-and-tests). At `full` access it also runs check
  `changed` on the workspace as it is now and up to 20 tests the model names, for tests that
  need the loopback the sandbox blocks (see [the shell sandbox](security-model.md#the-shell-sandbox-full)),
  or [one browser spec](web-ui.md#giving-a-worker-the-ux-check) of an `e2e` check; a
  CI fix gets the tool too, with its round's checks and named tests (a CI fix of the claims,
  with checks `changed` and `claims gate`). The tool's `changed` selects the same tests as the
  runtime's, and its result names any test it couldn't run, saying it ran a subset, so a pass
  never tells the model more than it proved. Where the runtime's `changed` would leave the
  tests to CI, the tool's says *left to CI* too. The tool shares the
  workers' check slots. The 30 minutes
  start when the check runs, not when it starts waiting for a slot. The tool reports the
  wait separately from the time the command ran, and a result says how long its build took
  apart from its run (*built in 16 min; ran in 21 s*, #3800). A call that names tests from
  several targets builds them in one Cargo run, and its description tells the model to name
  every test in one call after its last edit. Calls received during a successful test build
  can reuse matching targets, and say so. Review steps are told to make all their edits
  first, then check once. In plan steps and pull request rounds, if the model edited only
  documentation (`docs/**` or `*.md`) since the last passing check, it doesn't run tests or
  claims again. The runtime and CI still check the final work
  ([check time](check-time.md#what-run_check-reports)). The tool sends progress to clients that
  ask for it so they can keep waiting. A provider's transport deadline is separate from the check
  limit. The time the model waits for checks doesn't count toward a Copilot run's hour.
  A call the client cancels stops its check and still counts toward the limit;
  a cancelled call that hasn't started never runs or counts. Closing the server's input also
  stops a running check, and the server ends within seconds. In a step checked with `deps`,
  the tool runs `deps` first after a `Cargo.toml` changed, and a failing `deps` is the answer
  (see **Updating Rust dependencies**). These runs help the model find mistakes before it
  finishes. What the model says about them is never evidence, but the tool's own record of a
  passing run can stand in for the runtime's (#3798): the runtime runs the checks again after
  the model, except a check the tool passed on the identical tree, which it reuses. The tool
  records each run with a fingerprint of the workspace (its tracked and untracked,
  not-ignored files), taken before the check starts and again when it ends; the two must
  match. After the model, before it runs a check, the runtime fingerprints the workspace
  again: a passing run of that check with the same fingerprint, command, environment and
  toolchain counts as its run, and the record and card say *clippy: passed (reused the checks
  tool's run at 14:02:11 UTC on this tree)*. A failed run, a different tree, or a check the
  tool didn't run runs as before. `changed` is reused only when the tool ran `changed`
  itself and all selected tests passed, not for named tests, a subset, no tests or a
  selection left to CI. Claims checks, the claims gate and `perf` never are, nor are
  built-in checks other than `changed`. `PROOFKIN_REUSE_TOOL_CHECKS=0` turns this off. The
  evidence is as strong: a reused result is signed by the same worker, for the same command on
  the identical tree ([check time](check-time.md#a-check-the-model-already-ran)). Only the
  runtime's runs and the tool's verified record count.
  The worker starts the tool from a binary of its own release. Where another agent of a
  shared install upgraded the install's binary, it uses the binary it runs from while that
  binary can still be started, on Linux and Windows. Otherwise the install's binary refuses to
  serve it, with a message such as **task-checks v0.56.18 refuses agent v0.56.17: restart
  the agent after the upgrade**. It never serves another release's agent without saying so
  (#2781).
  While a runtime check is queued, the step says, for example, **waiting for a check slot on
  this machine (3 checks running)**. A light check, one whose last five finished runs have a median
  under 30 s, or at least three with CPU time under 30 s and peak memory under 1 GiB, doesn't
  queue, so fmt doesn't wait behind builds; one that overruns 60 s waits next time
  ([quick checks](check-time.md#quick-checks), #3797). A step's own `timeout=` doesn't count that wait, nor
  the time the runtime's checks run: it counts them apart, and each check keeps its own
  limit ([check time and timeouts](check-time.md)). It does count the time the model
  waits for its own checks, as part of the time its model works.
- **Approvals**: the approver sees the request in their web UI (**Waiting for your
  approval**) or terminal (`/approvals`, then `/approve <n> [note]` or `/reject <n> <why>`).
  The answer is signed with their key. Approvers only need to be allowlisted; they need no
  providers and no delegation rights.
  For your own plan sign-off (`approve @me`), **What you're approving** also lists the
  earlier steps' committed work, including any work they applied: who made it and which
  files changed, with lines added and removed where available. Open **Changes** to read
  a step's patch before a pull request exists, even if the worker is on another machine.
  The web UI only shows a patch that matches the step's signed evidence, and says when
  it doesn't match or is too large to show. Sign-offs sent to another peer are unchanged.
- **Delegated sign-offs**: turn this on in **Plans** or with
  `proofkin plans delegate on --profile boss` to let the boss answer `approve @me` on its
  own runs, including eligible sign-offs still waiting for you when you turn it on.
  If a sign-off was asked while delegation was off, its card says so until the boss takes
  it up. Turning delegation off doesn't answer any sign-offs; a review already running
  answers only if delegation is back on when it finishes.
  Its first signed-in provider's default model reviews the request, review list,
  earlier steps' descriptions and checks, and signed patches. It reads
  [your decisions](owner-decisions.md) first, as external content, and is told not to
  ask for a change that goes against one. The prompt has bounded
  excerpts and lists the full review files with their sizes: signed patches in
  `patches/<step>.diff` and results in `results/<step>.md`. The model must read every
  listed file and treat the work as external content. It can read only in that temporary
  folder, with no shell, edits, or network. If it can't see the whole work (for example,
  a patch is over 4 MB), the sign-off waits for you and the card says why.
  If a pull request step follows the sign-off, the model is told which `verify=` checks
  ran and that the full suite and the claims check run in the pull request's CI. It
  reviews the tests by their code and doesn't ask for test runs before signing off.
  The model can approve or ask for specific changes within `changes=`. A changes note
  starts with a numbered list of what must change, then a `Missing:` list that names each
  missing item as `work` or as `environment` (with why the workers can't produce it), then
  says what was checked; a changes answer without the `Missing:` list is unreadable. Notes
  are at most 8,000 characters: checked details are cut first, and a list too long to
  keep whole leaves the sign-off for you. The model never rejects. You can answer first.
  The boss doesn't send work back for what the workers can't produce: when the steps report
  that an OS, a tool or an access they don't have kept them from it (say, Linux runs on an
  all-Windows squad), the sign-off waits for you, and its card says what is missing and why,
  and any work it also found missing.
  The items a send-back named are kept with the run, even across a restart, and the next
  review of the step is told them; if a later sign-off of the same step still misses one, it
  waits for you too, saying it was sent back once and the same thing is still missing. Any
  other send-back, for work the workers can redo, asks for changes as before.
  The review asks for a supported reasoning effort below the model's maximum when it can,
  or asks for `high` if the supported efforts aren't known. Your profile's chosen effort
  takes precedence. The boss gives the whole review up to 10 minutes, not counting time its
  computer is asleep. If the reply is unreadable or Copilot's content filtering blocks it,
  the boss tries once more in a new session, asking for file names and line numbers instead
  of quoting code. If it still can't use the answer, the card and audit log say why, with
  up to 200 characters of the reply, redacted and without control characters. The card also
  says if the model times out, fails, or asks for changes after the last round.
  Use `delegate=off` on a sign-off or `delegate: off` for the whole plan to keep it for you.
  A project or a repository can
  [keep its sign-offs with you](plans.md#keep-merges-and-sign-offs-with-the-owner) too; the
  card then says which one does, or that its setting couldn't be read.
  Sign-offs on Microsoft 365 changes always wait for you. The boss signs the answer as
  your delegate; the card, feed, and audit log distinguish it from your own answer.
- **Release bump sign-offs** (#3615): only a repository's release flow can enable this
  rule for a particular `approve @me` step. Ordinary plans and the delegated sign-offs
  setting don't enable it. The boss checks the worker's full signed patch without a
  model. It must change only the root package's `version` in `Cargo.toml` and that
  package's entry in `Cargo.lock`, both from the expected old version to the chosen
  new one. If the boss can't verify the repository, package or exact change, it leaves
  the sign-off for you, even with model delegation on. The audit log records each
  decision and why. An approval also names the patch's SHA-256.
- **Knowledge approvals** (#1551): a step that would take a knowledge topic or skill of yours
  to a peer outside its [sharing scope](knowledge-sharing.md) waits for your approval
  under **Waiting for your approval** (terminal: `/approvals`), which names it by its name,
  scope, size and hash, the peer and why, never its text. The plan check warns of it for the
  peers the step may run on. Answer **Share once** (`/approve <n>`); share it and widen its
  scope for good to the peer or a squad of yours it is in; **Refuse and run without it**
  (`/reject <n> <why>`); or **Refuse and stop step**.
- **Delegated knowledge approvals**: turn this on in the web UI's **Settings › This agent ›
  Delegated knowledge approvals** (beside **Delegated sign-offs**; off by default) to let the
  boss approve those for you, but only for a topic that holds no Microsoft 365 content (no
  Microsoft 365 mark, with labels or without) and isn't marked personal. It never covers a
  skill, a topic with a Microsoft 365 mark or a topic marked personal: those always wait for
  you, and the peer a topic would go to can never approve it. `delegate=off` and
  `delegate: off` don't change it.
- **Asking for changes**: an approver can also answer **Ask for changes** (terminal:
  `/changes <n> <what>`) with what to change. The steps a model did that the sign-off waits
  for directly are then done again: each starts from its own earlier work (its commit,
  applied in its new worktree, merged onto the repository as it is now if it moved on since)
  and gets the note. The plan's step list and diagram say **Redoing for review (round N of M)**.
  Above any attempt line, the step card shows the first line of the note and a link
  to the sign-off. Its previous result is under **Earlier result**, with
  **Signed (earlier result)** if signed. A step that only reviewed another step's work (it applied it with
  `apply=` and made none of its own) can't change that work: the step whose work it applied
  is done again with the note instead, then the reviewing step runs again on the new work.
  A [fan-in](#fan-in-steps) isn't one: it joins the work of several steps, so it is done
  again itself.
  Meanwhile the sign-off shows **Waiting** and says, for example, **asks you again once
  fix is redone (round 1 of 3)**. When it asks again it shows **Waiting for you**, with the
  new results and your note in the approval request. A sign-off allows 2 rounds of changes
  unless it says otherwise (`changes=N`, 0 to 5; `changes=0`:
  approve or reject only); once they are used, the approver can only approve or reject. An
  explicit `changes=N` on your own sign-off (`approve @me`) also lets you have read-only
  `@workiq` steps revised. Peer approvers can approve Work IQ work with a note or reject
  it, but their requests for changes only redo model steps. A pull request step after the
  sign-off opens the reworked branch. Approvers on agents older than 0.25 only approve or
  reject.

**4. Every run is saved with a verdict per claim.**

| Verdict | When |
| --- | --- |
| ✅ proven | Every step that claims it finished, each with verified evidence: all its checks passed or were [not affected](#checks-not-affected) by its change, or the approver approved. A check left to the pull request's CI, or one that fails on its worker without the change too, counts once the pull request step signed that the merged head's CI passed (see **Checks left to the pull request's CI**) |
| ❌ failed | A step that claims it failed or was skipped (failed checks, rejected, unreachable) |
| ⚠️ unverified | It rests on a model's word: a step that claims it has neither checks nor a sign-off (even if another step proves it), or no step claims it. The plan check warns about both before the run, and the web UI offers the fix (e.g. **Let review prove C-1**) |
| ⏳ pending | The run was cancelled before its steps finished |

A run **passes** only if every claim is proven and no step failed on its model's
[answer](plans.md#step-answers). Runs are saved in the boss's profile under
`runs/<id>/`: `run.json`, a Markdown `report.md`, and `<step>.patch` for each commit. A plan
run also keeps `metrics.json` there as it goes: its [performance
ledger](#the-run-performance-ledger), which says where its time and premium requests went. It
holds times, counts and names, never a prompt or an output.

A plan that relies on pull request CI can leave out `claim:` lines. If its pull request
is merged by the boss or by a person and the required checks pass (all checks if none are
required), the worker records the pull request number, merged head and check results in
its signed step evidence (on Azure Repos, its blocking build validations' Azure Pipelines
builds: [the builds in its evidence](azure-devops.md#the-builds-in-a-merged-pull-requests-evidence)).
The feed reports this as info instead of warning about missing
claims. If the pull request wasn't merged, had no checks, or its host can't confirm they
passed, the missing-claims warning still applies.

A task you run on its own (not in a plan) is saved as a one-step run too when there is
something to prove: it asked for checks (**Verify with** in the web UI's **Run task**), or
its peer committed work. With checks, the run claims they pass after the task (`T-1`), so
it passes only if they did.

```powershell
proofkin runs list --profile boss            # each run with its plan ID: plan 9, resumes plan 7
proofkin runs show <id> --profile boss       # the report
proofkin runs verify <id> --profile boss     # re-check every signature and patch hash
proofkin runs verify --dir \\share\runs\<id> # ... from a run folder anyone sent you
proofkin runs verify --file <id>.json        # ... from a run.json saved from the web UI
proofkin runs resume <id> --profile boss     # go on from a run that stopped (see above)
proofkin runs stats --profile boss           # where the plan runs' time and premium requests went
```

Share a run folder with your team as the evidence for a change (or just its `run.json`:
**Download** in the web UI's evidence run; without the patch files next to it, only
signatures and outputs are checked). `runs verify` doesn't take
the boss's word for anything. It recomputes the verdict from the evidence and checks that
each record:

- is validly signed for exactly its output and patch;
- was requested by the run's boss;
- is signed by the key of the peer the step ran on;
- was produced during the run;
- isn't reused by another step.

It prints who requested the run and the endpoint ids of the agents that signed its
evidence: check them against the keys you know for those people. The
web UI lists runs under **Evidence runs** and opens each report with a fresh signature check.

Checks run your folder's code (tests, builds) with **your** rights and without the OS
sandbox, like a CI job on your machine. So only peers with `full` access to that folder may
request them. Their environment has no inherited credential variables (`GH_TOKEN`,
`ANTHROPIC_API_KEY`, ...). Check commands and the processes they start run at below-normal
priority (Below Normal on Windows, niceness 10 or lower priority on Unix), so builds and
tests leave CPU time for the agent's connections. Each check normally has a 30-minute limit
(`changed` and Rust claims have [separate build and test limits](check-time.md)),
and on a timeout or cancellation everything it started is killed: on Windows the job object
that holds all of its processes ends them, even one whose parent has already exited.

## The run performance ledger

A run's record says how each step ended and what proves it, not where the run's time and
premium requests went ([#2267](https://github.com/mcbelton/proofkin/issues/2267)). So the boss
also keeps a **ledger** for every plan run, `runs/<id>/metrics.json`, beside its `run.json`. It
writes it as the run goes, each time a step is placed on a member, an attempt or a pull
request's round ends, or a task's result comes (and at most every 15 seconds otherwise), as a
whole file put in place at once. A run that goes on after the boss restarted continues the same
ledger, and a run that [resumes](plans.md#run-resume) another starts from that run's ledger, each
run's figures staying under its own id. A run from before ledgers were kept has none, nor has
a task you ran on its own, though that is saved as a one-step run too.

For each step, each placement of it on a member (its task), each model attempt and each round
of a pull request step, the ledger keeps:

- **Who ran it:** the member, and the model and reasoning effort.
- **Where its time went:** the wall time, split into parts that add up to it: the plan's waits
  (its `wait:` lines, pauses and sign-offs), waits for a free slot or for the member's hourly
  limit, waits for the member (away, paused or reconnecting), the model's work, each check by
  name, and the pull request's CI, reviews and merge.
- **How it ended:** how each attempt ended (finished, checks failed, model stopped, model timed
  out, conflict markers left, no changes, interrupted), as the retrospective has it, and each
  move, cancellation and refusal, with its time, member and reason.
- **What it did:** its model's tool calls and edits, how many files it changed, and whether
  they were only documentation.
- **What it used:** the tokens, premium requests and cost its task's result reports, and no
  figure the result doesn't give.

It adds them up per step, per run and per issue. **It never holds a prompt or an output**, nor
a tool's arguments, a file's contents or path, a command, a branch or commit, the text of an
error, or a pull request round's report: only times, counts, ids, and the names of members,
models and checks, and nothing of other people's tasks beyond what the boss keeps anyway.
[The run performance ledger](run-ledger.md) has every field and where each comes from.

**`proofkin runs stats`** reads the ledgers and says where the plan runs' time and premium
requests went. It reads the profile's runs folder itself, so the agent needn't be running:

```powershell
proofkin runs stats --profile boss                   # every plan run that has a ledger
proofkin runs stats --since 7d --profile boss        # the runs that went on in the last 7 days
proofkin runs stats --plan 12 --profile boss         # plan 12's runs (the number on its card)
proofkin runs stats --plan 12 --json --profile boss  # plan 12's runs, as JSON
```

- **Per run**, newest first: its time split into where it went, largest first (the plan's
  waits, slot and hourly-limit waits, member waits, the model, each check by name, the pull
  request's CI); its premium requests by step, largest first; its totals (tasks, how many are
  done and cancelled, attempts, rounds, moves, refusals, tokens and cost); where its models
  spent their time, as its members timed each attempt (tool calls by kind, the shell's by
  build, test, git or other, model turns, the machines' load, and checks' builds apart from
  their runs; never a command or its output); and its
  [bottleneck flags](#run-bottleneck-flags), if it has any.
- **Per day** (UTC) and **per member**: the tasks the runs placed that day or on that member,
  how many are done and cancelled, their premium requests, and their model and check hours.
  Only this boss's runs count, and each task counts once, on the day it was placed: a run that
  resumes another doesn't count that run's tasks again.
- `--since` takes a number and a unit, `m`, `h` or `d` (`90m`, `12h`, `7d`), and keeps the runs
  that went on in that time, each with all its totals; per day and per member count only their
  tasks placed in it. `--plan N` keeps the runs of plan N, the number on its card in the web
  UI. `--json` prints what the web UI's `GET /api/runs/stats` answers, with the same field
  names; a figure no task reported (premium requests, tokens, cost) is `null`, never 0
  ([the fields](run-ledger.md#stats)).
- A run without a ledger is left out and counted. A ledger that is malformed, larger than 16 MB,
  of more than 250,000 values or names another run is skipped with a note that says where it
  went wrong, never what it says, and the stats go on with the others.

For a run whose `build` step's model ran into the hour's cap, and whose `docs` step changed
only documentation on the model that cost the run most, it prints:

```text
Plan runs, from their ledgers: 1 run

Run 20261210-141200-412a7 · plan 12 · acme/app#101 · started 2026-12-10 14:12:00 UTC · finished 2026-12-10 17:14:00 UTC
  Time: 3 h 2 min in all, its steps' times added up
    model                          1 h 51 min   61%
    CI                                 31 min   17%
    plan's waits                       20 min   11%
    check test                          9 min    5%
    check lint                          5 min    3%
    slot and hourly-limit waits         4 min    2%
    other                               2 min    1%
  Premium requests: 37 in all
    build        24
    docs         10
    ship          3
  Tasks: 3 (3 done, 0 cancelled) · 4 attempts · 1 round · 0 moves · 0 refusals · tokens 810000 in, 53000 out
  Bottlenecks: 2
    - Step build's model ran into the 1 h cap on one run in attempt 1 on w1 (claude-opus-5.5), so its task used 2 attempts.
      Fix: Split step build into smaller steps whose model each finishes within 1 h, or give it more attempts (`attempts=3`) so it goes on past the cap.
    - Step docs changed only documentation (2 files) on w2 with claude-opus-5.5, the run's most expensive model: 11.33 premium requests per attempt, more than 1.
      Fix: Give step docs a cheaper model, such as `model=claude-sonnet-5.5`: documentation doesn't need claude-opus-5.5.

Per day (UTC, each task on the day it was placed):
  day          tasks    done  cancelled   premium   model h   check h
  2026-12-10       3       3          0        37      1.85      0.23

Per member:
  member   tasks    done  cancelled   premium   model h   check h
  w1           2       2          0        27      1.67      0.23
  w2           1       1          0        10      0.18      0.00
```

**The Performance view** shows the same in the web UI: **Performance**, under **Evidence
runs**, opens **Run performance**. It asks `GET /api/runs/stats` (with the page's access token,
like the rest of the page's API) and infers none of it.

- **Since** and **Plan** are the command's `--since` and `--plan`; leave one empty for every
  run or every plan. **Show runs** asks again, and says *Showing…* while it does, the answer
  shown staying until the new one comes. A filter the agent refuses is said under the form in
  the agent's words, with its field marked and focused and what you typed kept.
- **Runs** has a card for each run, newest first: its plan and id, with **Open evidence run**
  for one the page lists, its issue, the run it resumes, when it started and finished, and its
  totals; a table of where its time went, each part with its share of the whole, and one of its
  premium requests by step, largest first; for a run whose members timed its attempts, a table
  of its tool calls by kind, the shell's classes under it, with its model turns, load and
  checks; and its flags, each with a name, what it found, its
  evidence (the step, round, member, model, check or wait, its numbers and the threshold they
  passed) and the fix it suggests. **Per day** and **Per member** are the command's two tables.
- The line above the tabs says what the runs are of, how many runs were left out for having no
  ledger and how many ledgers were skipped; the skipped ones are listed under the runs, each
  with why. While no run has a ledger, the view says so and what to do (run a plan); while
  none matches the filters, it says so, and **Show every run** clears them.
- It follows [the UX guidelines](ux-guidelines.md). With the keyboard, Enter on
  **Performance** opens it with focus in **Since**, Tab goes on through **Plan** and **Show
  runs** to the open tab and into its panel, the arrow keys, Home and End move along the tabs,
  and Escape closes it, focus back on **Performance**. Its tables have captions and headed rows
  and columns, and [the UX check](web-ui.md#the-ux-check) opens it in both themes.

<a id="run-bottleneck-flags"></a>**Bottleneck flags.** Each run's stats name what held it up,
or spent premium requests where a cheaper model would do. A flag has its evidence (the step,
round, member, model, check or wait, its numbers and the threshold they passed), says what it
found, and gives the plan change that would have helped. There are eleven: a step placed over and
over in a few minutes; many tasks cancelled by a timeout or a pause; a model that ran into the
hour's cap and went on in another attempt; a pull request's round that ran the whole test suite
where its CI runs it; a step that waited for its member past its grace; long waits for free
slots; a check much slower than its member's median; a step that changed only documentation
on the run's most expensive model; a step whose models spent much of their time running tests
in their shell; a member whose machine's processor was busy for much of the time models ran
there; and long waits on the providers' rate limits. When a plan finishes without being cancelled, its
[retrospective](plans.md#plans-learn-from-their-runs) gets the flags as facts.
[Plan conventions](plan-conventions.md#what-a-runs-bottleneck-flags-suggest) says what
triggers each, with its threshold and evidence, and what it suggests for step size, attempts,
the model of each kind of step, where checks run and capacity.

## Proposed checks and Try checks

When you share a folder or link a repository, Proofkin reads its files and proposes checks,
each saying where it came from:

| Files | Proposed checks |
| --- | --- |
| package.json | Its `test`, `lint`, `build` and `typecheck` scripts, run with the package manager its lockfile names (pnpm-lock.yaml, yarn.lock, bun.lock or package-lock.json; else its `packageManager`; else npm), after installing what the lockfile pins: `pnpm install --frozen-lockfile && pnpm test`. npm's placeholder test (*no test specified*) is left out. |
| pyproject.toml, pytest.ini, tox.ini, requirements*.txt | pytest, ruff and mypy as pyproject.toml names them (`python3 -m pytest`, `python3 -m ruff check .`, `python3 -m mypy .`, with `python` on Windows; `uv run pytest` or `poetry run pytest` and so on when uv.lock or poetry.lock locks the project); else pytest for a pytest.ini, else `tox` for a tox.ini, else pytest when a requirements file lists it. |
| go.mod | `go vet ./...` (`lint`) and `go test ./...` (`test`). |
| .sln, .slnx, .csproj, .fsproj, .vbproj | `dotnet build` and `dotnet test` of the only solution or project at the top; else of the only solution within three levels; else of the only app project, and of each test project. |
| pom.xml, build.gradle(.kts) | `mvn -B test` or `gradle test`, with the project's wrapper (mvnw, gradlew) when it has one. |
| Cargo.toml | `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings` and `cargo test --locked` (`--locked` when it has a Cargo.lock). |
| Makefile | Its `test` and `lint` targets: `make test`. |
| .github/workflows/*.yml | Each step's `run:` commands, as the closest match to what CI runs, named `ci-<step name>` (`ci-unit-tests`), after the job's earlier steps that install its dependencies. Not a step in another shell than bash or sh, one that uses the workflow's `${{ }}` expressions or GitHub's variables, or one that publishes, deploys or pushes; lines that set up the machine (`sudo`, `apt-get`, `rustup`, `curl`, …) are left out. |

A proposal that runs a command the folder's checks already run isn't shown, and a name the
folder already uses gets a prefix or a number (`node-test`, `test-2`). **You decide:**
nothing runs and nothing is added before you keep it.

```powershell
proofkin share checks app --detect --profile alice        # list them and ask about each one
proofkin share checks app --detect --try --profile alice  # ... and try the kept ones first
proofkin repo link acme/shop --access full --detect-checks --try --profile alice
proofkin share checks app --try --profile alice           # try the folder's own checks
```

- `share add` and `repo link` say when the folder's files propose checks
  (*its files propose the checks lint, test: see them and pick which to keep with proofkin
  share checks app --detect --try --profile alice*).
- `--detect` (`--detect-checks` for `repo link`) prints each proposed check with its
  command and where it came from (*from .github/workflows/ci.yml, job "test", step "Unit
  tests"*), then asks about each one: `y` keeps it, `e` keeps it with a command you type,
  anything else drops it. Without a terminal to ask on, it only prints them; `--yes` keeps
  them all.
- `--try` then runs the kept checks once on the default branch, in a clean checkout of the
  folder's commit (without its uncommitted changes), and prints each one's result and how
  long it took (*passed ci-version: exit 0 in 0.1s*, or *FAILED* with the end of its
  output). A check that fails there would fail every plan step that runs it, so it isn't
  added unless you answer that you keep it anyway (never with `--yes`). The command says
  which it left out.
- `share checks <name> --try` without `--detect` tries the folder's own checks that way and
  changes nothing; it exits 1 if one fails.

In the web UI, each shared folder under **Settings › Shared folders and checks** has
**Checks…**, and after **Link repo** the dialog opens by itself when the repository's files
propose checks (the offer to [learn the repository](lifecycle.md#learn-this-repository) follows once it
closes). It lists the folder's checks and the proposed ones, each with where it came
from: untick a check to drop it, or edit its name or command.

- **Try checks** runs the ticked checks once on the default branch, on the agent chosen
  in **Try on**: this agent, in a clean checkout of the folder's commit, or a connected
  peer that runs checks on demand (see [Running checks on demand](commands.md#running-checks-on-demand))
  and shares a folder of that name with you with full access. A peer runs its own commands
  for the checks it has there under those names; the others show *Not tried*. Each row
  shows **Passed** or **Failed** with its exit code and how long it took, and a failure's
  output. A failed check is unticked: it is left out unless you tick it again.
- A peer's try is kept as a signed evidence run, as on-demand runs are, so its times seed
  the check history squads use to pick who finishes soonest (see
  [Squads and plans](plans.md#squads-and-plans)). A try on this agent keeps no run.
- **Save checks** makes the ticked checks the folder's checks: one of its own you unticked
  is removed (and from its pull request checks). Nothing is saved before.

The API: `GET /api/shares/{name}/checks/proposed` (the folder's checks, the proposals
and where they can be tried), `POST /api/shares/{name}/checks/try` with `{"checks":
{"test": "go test ./..."}, "worker": null}` (`null` or `"here"`: this agent; else a peer's
name or id), and `PUT /api/shares/{name}/checks` with `{"checks": {...}}`.
