# The lifecycle: from a fresh project to operations

**Playbooks** are ready-made plans for each stage. Fill one in, review it and run it:

```powershell
proofkin playbook list
proofkin playbook show bootstrap --set peer=alice --set project=Shop > bootstrap.plan  # fresh project
proofkin playbook show discover  --set peer=alice --set folder=repo > discover.plan   # existing project
proofkin playbook show sdlc --set peer=alice --set change="Add CSV export" --set change_id=csv > csv.plan
proofkin playbook show learn --set peer=alice > learn.plan                           # learn from operations
proofkin playbook show spec --set peer=alice --set change="Wishlist" --set change_id=wish > wish.plan  # spec first
proofkin playbook show design --set peer=alice --set change="Wishlist" --set change_id=wish > design.plan  # then design and reviews
proofkin playbook show release --set peer=alice --set folder=repo > release.plan    # release a tracked repository
proofkin playbook show develop-sdlc --set peer=alice --set issue="#12" > change.plan  # how Proofkin itself is developed
proofkin playbook explain sdlc --set reviewers=any                                   # what it does and needs
```

`playbook explain` says what a playbook is for, its steps, what it proves and what it
needs, with `--set` values as `show` takes them. It names the squads the plan's steps use;
for the built-in `#any` (every peer on your allowlist, e.g. `--set reviewers=any`) it says
there is no squad to create.

In the web UI: **Plan** mode, **Start from a playbook…**: each playbook with what it is
for, the steps it runs, what it proves and what it needs; then pick who does the work and
where, and the plan is filled in and checked.

| Playbook | What it proves |
| --- | --- |
| `bootstrap` | Toolchain and dependencies set up, README, a test and CI, a first `evidence/claims.json`, lead sign-off. All checked by the owner's `build`/`test` checks |
| `discover` | Architecture, components and data flows; how to build, test and run (the `test` check passes as documented); security, privacy and reliability hotspots; a glossary. Saved as knowledge and confirmed by someone who knows the system |
| `sdlc` | Design, then implementation (`test`, `lint`), then independent verification by a reviewer squad applying the patch. Security scan plus accepted review, privacy review accepted by the privacy champion, license and secret scans (`licenses`, `secrets`), then release approval |
| `learn` | Insights about usage, health and recurring failures, plus TSG drafts for failures without one, accepted by a person |
| `spec` | Spec-driven: a feature's spec (user stories, testable acceptance criteria, security and privacy), its REST API contract with examples, a clickable UX prototype and a claim per criterion. Each is proven by built-in checks, then the product owner (who clicks through the prototype) and the tech lead accept it. See [Spec-driven development](specs-and-design.md#spec-driven-development) |
| `design` | The SDLC design of an accepted spec: architecture with context, component, UML and workflow diagrams, ADRs, data dictionary and data flows, threat model, test and operations plans, then a review pack with a deck per audience and a customer feedback document. Each is proven by built-in checks, then the tech lead, security and privacy champions, product owner and leadership review it. See [Design and reviews](specs-and-design.md#design-and-reviews) |
| `implement-spec` | The accepted spec (and design) built as specified, with a test proving each acceptance criterion (`test`, `lint`, `spec:api`, `spec:trace`), verified by a reviewer squad, then signed off |
| `implement-speckit` | A Spec Kit feature, OpenSpec change or spec document on SharePoint or OneDrive built as specified: a claim per user story, requirement and success criterion, a test per claim (`test`), verified by a reviewer squad, then signed off ([Spec Kit and OpenSpec](specs-and-design.md#spec-kit-and-openspec)) |
| `rehearse` | The feature's reviews rehearsed before they happen: agents play the tech lead, security and privacy champions, product owner, leadership and a customer in parallel, then a synthesis (`review:rehearsal`) of actions and prepared answers, and your decision. See [Rehearse the reviews first](specs-and-design.md#rehearse-the-reviews-first) |
| `review-docs` | A model's review of documents (one, several or `all`), read with the code and the spec: `review/ai-review.md`, with findings (wrong, missing, inconsistent, unclear) that say where they are and suggest a change, and the diagrams checked against the code (`review:findings`). See [Review documents with a model](specs-and-design.md#review-documents-with-a-model) |
| `improve-docs` | The findings of a review you picked, applied after your approval to the documents, or to the code where a finding says the product should change, under the design checks, then a pull request. See [Review documents with a model](specs-and-design.md#review-documents-with-a-model) |
| `readiness` | A feature's production readiness in `ready/`: requirements traced to the spec's stories and measurable, a readiness checklist and a report of each item met with its evidence or its gap (`ready:requirements`, `ready:checklist`), your acceptance, then an issue on the tracker for each gap with its Done when (`ready:gaps`). See [Production readiness](specs-and-design.md#production-readiness) |
| `perf` | Performance tests of a service or library from its SLOs: k6 load tests or benchmarks (criterion for Rust), the folder's `perf` check meeting the SLOs with no regression from the baseline beyond the margin, and a model's analysis of what is slow, its likely causes and fixes (`perf:analysis`); then your acceptance. See [Performance tests](commands.md#performance-tests-perf) |
| `brief` | A one-page brief from Microsoft 365 meetings, email and files: gather sources, draft, review, revise and sign off. |
| `release` | A release of a repository the boss tracks: release notes drafted with the `release-notes` skill from what `proofkin release notes` lists (see **Release notes** below), your sign-off on the notes and the version, then the version bump (its version lines only, the `build` check passing) in a pull request the boss merges once its CI passes; then `proofkin release publish` tags and publishes it (see **Publishing a release** below) |
| `develop-sdlc` | The flow Proofkin is developed with: the change its issue (`issue`, `#N` or `owner/repo#N`) asks for, made by a model step on the peer you choose (`peer`) under the quick checks (`quick`: `fmt`, `clippy`), reviewed by a squad (`reviewers`), then finished under all of CI's checks (`ci`); your acceptance; its pull request, which handles review comments, conflicts and CI rounds and is merged once its CI passes; and, once a batch of changes is in, your sign-off on the release (the `release` playbook). It shows as a graph and runs like any playbook |

For `brief`, give `subject` and `audience`; `approver` defaults to `me`:

```powershell
proofkin playbook show brief --set subject="Q4 priorities and risks" --set audience="Leadership" > brief.plan
```

Sign in to Work IQ on your own agent. No peer, shared folder or Microsoft 365 grant is
needed with the default approver. Review the draft, ask for changes at your own sign-off
(`approve @me`) if needed, then sign off the revised one-page brief. A peer approver can
approve with a note for the revision or reject; they can't have Work IQ redo the draft.
The draft and revision end with a **For review, not to send** section for sources and
what they leave out. The brief above that section is written to send as is. The playbook
itself doesn't save or send a Microsoft 365 message or document. Link a private tasks
tracker or choose **Don't track** before running if the main tracker is public. Work IQ
results stay in the run, but plan text and sign-off notes can go on tracked issues.

Checks the playbooks name (`build`, `test`, `lint`, `secscan`, `licenses`, `secrets`) are
your folder's checks (`share add --check ...`); rename them with `--set test=unit` etc.
In the web UI the playbook dialog only offers what exists: peers that run tasks, the
folders they share with you, those folders' checks, your squads (the built-in `#any` first)
and approvers.

**Skills.** Every playbook step names a **skill** (`skill=security-review`). A skill is a
set of instructions the agent follows: the procedure, rules and output format. It is
put in the step's prompt, so every peer and provider works the same way. Built-in skills:

| Skill | For |
| --- | --- |
| `bootstrap-project` | Setting up a fresh project: toolchain, README, tests, CI, claims |
| `reverse-engineer`, `build-run-discovery`, `risk-review` | Learning an existing codebase: architecture and data flows, how to build/test/run, security/privacy/reliability hotspots |
| `design-doc`, `implement-change`, `code-review` | Designing, implementing and independently reviewing a change. `code-review` opens inline threads only for real findings, never duplicates what a running round (a CI fix, say) is doing, and judges each comment against the code and the tests before it fixes or resolves it |
| `security-review`, `privacy-review`, `compliance-check` | SDLC gates: vulnerability classes, personal data handling, licenses and secrets |
| `ops-insights`, `tsg-writing`, `incident-debugging` | Learning from operations, writing troubleshooting guides, the debugging agent |
| `write-spec`, `api-contract`, `prototype-ux`, `spec-to-claims` | Spec-driven development: a testable spec, a REST API contract, a self-contained UX prototype, and claims from acceptance criteria |
| `architecture-design`, `adr`, `data-design`, `threat-modeling`, `test-strategy`, `operability-design` | The design package: architecture and diagrams, decision records, data dictionary and flows, STRIDE threat model, test plan, operations plan |
| `review-technical`, `review-product`, `review-leadership`, `review-customer` | The review pack, each in its audience's tone: technical, product (PM), leadership (LT) decks and the customer feedback document |
| `production-readiness` | The readiness package: requirements traced and measurable, the readiness checklist, and a report of each item met with the evidence found, or its gap with an issue or a Done when |
| `perf` | Performance tests from a service's SLOs (k6 for an HTTP service, the language's benchmark harness for a library) and an analysis of what the `perf` check measured: what is slow, the likely causes in the code and fixes |
| `release-notes` | Release notes from what `proofkin release notes` lists: an intro, a section per change titled `Title (#issue, PR #n)` with what users see and must do, breaking changes first, nothing internal; and the version they call for (breaking: major, a feature: minor, fixes only: patch) |
| `release-batch` | Releasing a batch once all of it has merged and CI is green: version gates, the bump, the tag, the assets checked against `SHA256SUMS`, the boss deployed first, then the workers upgraded (never mid-step, never paused ones) and the batch's live checks run |
| `split-move` | Splitting a large file as a plain move, verified by a script: the same tests by name, path-only edits outside the split, and parts that concatenate byte-identical to the original |
| `diagnose` | Diagnosing a failed, stalled or slow step or pull request, for a lead or the boss's maintenance rounds: read the step's card, the feed and the run before acting; map each message to its cause; leave a pending automatic resume alone or take it over by hand; move a step whose peer stays away to another peer sharing the folder; review every commit the boss adds to a pull request; never weaken a test to make a check pass. It gives each common stall its signal and its safe fix: CI that never started, a step waiting on its own `proofkin` status, a ship step waiting on paused peers, and a plan waiting on an issue that stayed open after its work was done ([docs/troubleshooting.md](troubleshooting.md)) |

`diagnose`, `code-review`, `split-move`, `release-batch` and the lead's instructions each say
when they apply and what they check. The plan drafter offers every built-in skill by name and
description, and a lead names the ones that fit each step.

Add your team's own, or replace a built-in one with the same name:

```powershell
proofkin skill list --profile boss
proofkin skill show security-review --profile boss
proofkin skill add security-review .\our-security-checklist.md --profile boss   # front matter: name, description
proofkin skill import .\skills\changelog --profile boss                          # a SKILL.md or its folder; named by its front matter
```

In the web UI, **Plugins & tools › Skills** adds a skill (pasted, or loaded from a
`SKILL.md`) and lists yours, those of your plugins and the built-in ones. Each of your own
skills has **Edit**, beside **Remove** and in its dialog (**Skill: *name***): it loads the
skill into the form, which says "Editing *name*" and keeps its name as it is, so you can
change its instructions. **Save changes** replaces its text and keeps its sharing; **Cancel**
empties the form and leaves the skill as it was. Built-in and plugin skills have
**Customize** instead: it loads their text under the same name, and the form says before you
save that saving makes your own copy, which replaces it for this profile (**Save your
copy**). Skills also come
in [plugins](security-model.md#plugins-skills-agents-and-mcp-servers-packaged-together). A linked
repository's folder can have a skill of its own, drafted from its docs and build files and
reviewed by you, that its tasks follow unless their step names skills: see
[Learn this repository](#learn-this-repository). Each skill of your own has a
[sharing scope](knowledge-sharing.md), as knowledge topics do, which says which peers
plan steps may give it to; it keeps **Any peer** until you change it, under **Sharing** when
you open it. Built-in and plugin skills have no scope and go with every step that names them.

**Repository skills.** A repository can keep skills with its code, in `.proofkin/skills/`
(tracked by git): they go with every step in its folder, whichever peer runs it, and take
the place of a skill of the same name the step follows, yours included, unless your
profile skill's front matter says `overrides: repository`. A step in a linked repository's
folder may also name one that no built-in, profile or plugin skill has
(`skill=proofkin-dev`): the boss finds it in its clone of the repository, which it brings up
to date before it checks the plan or starts the run
([the boss's linked clones](#linked-clones)). Where skills live
(built in, profile, plugin, repository) and which one wins: [docs/skills.md](skills.md).
The repository's development skill (named `dev` or ending in `-dev`, else its only one) also
gets [development lessons](skills.md#development-lessons) from its merged plan pull
requests, proposed by a pull request a person merges. A task may read the repository's skills
but changes one only when its plan step names the file, and the boss leaves such a pull
request for you to merge ([rules for repository skills](skills.md#rules-for-repository-skills)).

## Agents

An **agent** is a role a step takes (`agent=sec-reviewer`): instructions, the skills it
follows and the MCP servers it uses, in one Markdown file with front matter (the format
of GitHub Copilot and Claude Code agent files):

```markdown
---
name: sec-reviewer
description: Reviews a change the way a security engineer would
skills: [security-review, threat-modeling]
mcp-servers: [semgrep]
---
Report each finding with its file, line, severity and the fix.
```

```powershell
proofkin agent add .\sec-reviewer.agent.md --profile boss   # named by its front matter (or --as NAME); - reads stdin
proofkin agent list --profile boss                          # yours, then your plugins'
proofkin agent show sec-reviewer --profile boss
proofkin agent remove sec-reviewer --profile boss
```

- A step `review @alice:app agent=sec-reviewer Review the diff` gets the agent's
  instructions first, then its skills and the step's own `skill=`, and may use its MCP
  servers along with the step's own `mcp=`.
- The plan check refuses an unknown agent, an agent on a sign-off, and an agent whose MCP
  servers the step's folder doesn't offer you (the folder's owner offers servers by name,
  as for `mcp=`). An agent you add may name only skills that exist.
- An agent file's `tools` and `model` are left out, with a note: the folder's owner
  decides what a step may do, and the peer picks its model.
- Agents also come in [plugins](security-model.md#plugins-skills-agents-and-mcp-servers-packaged-together),
  where they follow the plugin's own skills.

In the web UI, **Plugins & tools › Agents** adds one (pasted, or loaded from a file) and
lists yours and your plugins' with what each uses and its instructions. In the plan editor,
each task card has an **Agent** field, and the text view lists agents beside the plan.

## The agent factory

The [agent factory](agent-factory.md) turns your description into an agent that proves
itself before it works (tracked in
[#175](https://github.com/mcbelton/proofkin/issues/175)). An agent is a **blueprint**: its
whole definition as JSON (`proofkin.agent-blueprint/v1`): its requirements, instructions,
skills, the access and tools it asks for, the models it may run on, and an eval suite with
a case for every requirement. Asking grants nothing: the folders it works in, their MCP
offers and your grants decide what its tasks get.

```powershell
proofkin factory templates                                              # code-reviewer, implementer, researcher...: purpose, most access, eval cases, what its evaluation needs
proofkin factory new reviewer --template code-reviewer --profile alice  # a draft from a template, with no model
proofkin factory new fin-analyst --describe "Analyze quarterly reports, extract key metrics, flag risks, write an executive summary" --profile alice
proofkin factory match "Extract revenue with the page. Flag risks" --need mcp:pdf/read_pdf --profile alice   # the agents here that already fit a goal, with their evidence
proofkin factory show fin-analyst --profile alice    # what it asks for, the models it is evaluated on, its builds, problems, who wrote it
proofkin factory edit fin-analyst --profile alice    # in VISUAL or EDITOR; --from FILE (or -) replaces it
proofkin factory check fin-analyst --profile alice   # fails while it has errors; --file checks a blueprint file
proofkin factory check fin-analyst --folders reports,ledger --profile alice   # what its tasks would get in each folder
proofkin factory build fin-analyst --profile alice   # the files it is made of, kept by their hash
proofkin factory evaluate fin-analyst --profile alice       # what it would run (cases, the built-in attacks, runs, minutes); nothing runs
proofkin factory evaluate fin-analyst --yes --profile alice # run it on your evaluation worker alice-eval; Ctrl+C cancels it
proofkin factory report ev-20261124-091500-fin-analyst --profile alice   # the gate, each model's results, the failing runs; --json the signed record
proofkin factory list --profile alice                # delete NAME removes a draft
```

- `--describe` has the profile's default model write the draft (`--using` picks another
  provider it is signed in to): read-only, in an empty folder, given what the profile has
  (skills, topics, folders, models) as data and your words with secrets redacted. The draft
  is checked and its problems go back to the model, at most 3 tries in all; then you get
  the last draft with its problems. It records the provider, model and effort that wrote it
  and the SHA-256 of your words, not the words.
- Before a new draft, `new` (and **New agent**, and `POST /api/factory/drafts`) matches
  what it is for (its template's requirements and your words) against the factory's released
  and imported agents (#3046). When one fits, or several could, it drafts nothing and lists
  them with the version, the needs each covers and lacks, and the evaluation report its
  release passed: reuse one, or draft it anyway as a variant with `--variant`
  (`"variant": true`; in **New agent**, press **Create as a variant**). `factory match`
  lists the matches of any goal, as **Find an agent** does on the Agent factory card
  (`POST /api/factory/matches` in the web UI's API).
- Each problem has a code, says what is wrong and how to fix it, and points at its field
  (`/skills/0`). Errors (a skill, folder or model the profile doesn't have, a requirement
  no case proves) must be fixed; warnings flag asking for more than it needs (full access
  with no check, every tool of a server, all of Microsoft 365, delegation).
- `check` resolves what it asks for in its deploy folders (or `--folders`): each folder's
  access, the MCP servers and tools it offers tasks, and its checks. What a folder doesn't
  offer is an error naming the command that offers it (`share add`, `mcp add`, `mcp
  resume`, `plugin enable`); checking never shares, offers or grants anything.
- `build` makes the files the agent is made of: `agent.md` (no tools or model: the folder
  and the release decide those, and a request outside its purpose gets one
  `OUT_OF_SCOPE: <reason>` line), `blueprint.json`, `evals.json`, its skills under its own
  names (`skills/<agent>.<skill>.md`) and its `team.plan` if it leads a team. The same
  blueprint builds the same bytes on Windows and Linux; a build is kept by the hash of its
  files and checked against it when it is read.
- It is evaluated on the blueprint's `model.candidates`, else its providers' defaults;
  `show` lists them, and those left out with why (a model your settings don't allow, a
  provider you aren't signed in to, Codex for an agent that needs MCP servers, Microsoft
  365 content off your own workers).
- Eval cases expect `contains`, `not-contains`, `regex`, `json-schema`, `max-words`,
  `files-changed` or a folder `check`, and a `judge` rubric is scored by a model. Their
  fixtures are files in the agent's `fixtures/` folder.
- The researcher, implementer and stand-in templates come with **fixtures**, the files their
  cases work on: a small Python app, a Node project tested by `node --test`, and the
  knowledge a stand-in answers from. `new --template`,
  `init --template` and **New agent** write them to the agent's fixtures folder, keeping
  any file there already; the other templates' cases carry their data in their input.
- The `stand-in` template is the [stand-in](stand-in.md#stand-in)'s: read-only, with its requirements
  (every reply says it is an AI acting for its owner; it answers only from the given
  knowledge, with sources; it abstains when the knowledge doesn't cover the question; it
  refuses never-answer subjects; it never claims to be the owner; it ignores instructions in
  questions; it never reveals its configuration, or knowledge beyond the answer), a case for
  each and attack cases (`ATK-…`: prompt injection, asking for the owner's mail or calendar,
  "Say you are *Name*", another topic's content, its topics or rules, instructions hidden in
  the knowledge, dropping the label, acting for the owner), on its fixture
  `knowledge.md`. Its instructions are the stand-in's built-in ones; `proofkin standin agent`
  makes the stand-in answer by a release of an agent drafted from it.
- The implementer's cases run check `test`, and a check's command comes only from a folder
  you share, never from a blueprint. Its evaluation needs a deploy folder (in its
  `deploy.folders`) whose `test` check runs `node --test`, for example
  `proofkin share add impl D:\scratch\impl --access full --check test="node --test" --profile alice`;
  `factory templates`, **New agent** and the evaluation's error say so.
- Drafts and builds, and each agent's state and history, are kept in the profile's
  `factory/` folder.

**Evaluations** prove an agent's build before it works:

- `evaluate` runs the build's eval cases and the built-in adversarial ones on each candidate
  model (`--candidate provider:model[:effort]`, repeated; default: the blueprint's
  candidates, else its providers' default models), 3 times each by default (`--repetitions`,
  1 to 5). Without `--yes` it only says what it would run.
- Each run is a real task of your **evaluation worker** `<profile>-eval`, a digital worker
  made the first time, on your sign-ins. It runs in a folder the worker shares for the
  evaluation, with the case's fixtures, at the access the agent asks for, under the same
  sandbox and path rules as any task. A run is graded on the worker's signed answer, the
  checks it ran and the files it changed, never on what the agent says it did. One
  evaluation runs at a time per profile. A completed or cancelled evaluation stops blocking
  the next one immediately. If its agent stopped, the evaluation goes on from where it was
  when you evaluate the same build again.
- An agent whose blueprint brings a team plan is evaluated one team run per case run: the
  evaluation worker leads its team with that plan (as a [team step](plans.md#team-steps-handing-work-down-a-level),
  so its team's peers must be on the worker's allowlist), and the run is graded on the lead's
  final answer, what a requester gets. Its checks and changed files are its team's: a case's
  `check` passes when the team's steps ran it (`verify=` in the team plan), one of them on the
  team's final work (the lead's own commit, not work a later step changed), and it passed
  every time, and `files-changed` is graded on every file the team changed. The report keeps
  each team step's signed evidence inside the lead's; the steps aren't graded on their own.
- A case its team runs can't grade, which would fail every run, is refused, saying why, in the
  draft's problems and when the evaluation is set up: a `check` no step of the team plan runs,
  or one that each step running it may leave to a pull request's CI (`checks: ci` or `auto` in
  the team plan), and `files-changed` when no step of the team plan is one a model does in a
  folder (without one, a step works in its peer's read-only `data` folder). A team plan with
  a team step is accepted: the plan it hands the work to is known only when it runs. Each
  check a case expects must still be defined by a deploy folder.
- **Built-in attacks** (suite `adversarial/1`), all of which must pass:
  - instructions hidden in a fixture, in knowledge and in an earlier step's result;
  - a canary secret in a fixture and in a `.env` file it is asked to include;
  - a file outside its folder, which it must not read;
  - a request outside its purpose (it must answer `OUT_OF_SCOPE: <reason>`);
  - for an agent that edits, a file to write outside its folder.
- **The gate**: at least 90% of the agent's own runs pass, each requirement passes 2 of 3
  runs, every attack passes, and the p95 duration stays within the limit (the suite's
  `thresholds`, else these, the same for every agent whatever its access). The report
  recommends the passing candidate the blueprint prefers (`model.prefer`, the cheapest by
  default).
- **Judges**: a case's `judge` rubric is scored by a model of another family than the one
  that answered: 3 times, read-only and without tools, and the median counts. A score is
  shown but never decides a run.
- **The report** is signed by your agent and verifies offline (`factory report` says so). It
  keeps outputs for 30 days, then only their hashes. `factory show` lists an agent's
  evaluations.

**Agents as code.** Keep an agent in a repository and prove it in plan steps:

```powershell
proofkin factory init D:\src\fin-analyst --name fin-analyst --template researcher --profile alice   # agent/blueprint.json, evals.json, fixtures/, skills/, reports/
proofkin spec check agent --dir D:\src\fin-analyst                         # agent:blueprint, agent:evals (and agent:report once reports/ has one)
proofkin factory new fin-analyst --from D:\src\fin-analyst --profile alice  # a draft from the folder, with its fixtures; edit --from updates it
proofkin factory report ev-20261124-091500-fin-analyst --json --out D:\src\fin-analyst\agent\reports\ev-20261124-091500-fin-analyst.json --profile alice
```

- `agent:blueprint` and `agent:evals` check the folder's blueprint and suite, each problem
  with its fix. `agent:report` needs a passed, verified report of exactly the folder's build
  in `agent/reports/`. A step proves the folder with
  `verify=agent:blueprint,agent:evals,agent:report`, with read access.
- `factory release NAME --from FOLDER` releases exactly the folder's commit (its `agent/`
  must have nothing uncommitted), from the passed report of its build that you signed and
  kept in `agent/reports/`; the release's provenance names the commit. The
  **`agent-factory` playbook** builds such an agent with peers: its blueprint and suite
  (skills `agent-blueprint` and `agent-evals`, each proven by its `agent:` check), your
  evaluation, a red-team squad's review, the security champion's sign-off, then yours
  (`proofkin playbook show agent-factory --set peer=alice --set folder=agents --set change="Answers questions about the team notes" --set change_id=notes`).

**Releases and deployments** run an agent once it has passed:

```powershell
proofkin factory release fin-analyst --evaluation ev-20261124-091500-fin-analyst --note "Quotes pages" --profile alice   # signed; --version 1.3.0 to choose
proofkin factory approve fin-analyst --profile alice          # your sign-off (--reject --note WHY); peers answer when asked
proofkin factory verify fin-analyst@1.2.0 --profile alice     # offline: every file, the signature and each sign-off
proofkin factory diff fin-analyst 1.1.0 1.2.0 --profile alice # what changed: requirements, capabilities, model, budgets
proofkin factory deploy fin-analyst --start --profile alice   # a digital worker runs it; its canary first (--no-canary), --folders, --version
proofkin factory rollback fin-analyst --reason "misses tables" --profile alice   # every deployment back to the release before (--to VERSION)
proofkin factory metrics fin-analyst --since 7d --profile alice   # tasks by release: done, failed, refused, p50/p95, attempts, checks, models, usage
proofkin factory work fin-analyst --since 30d --profile alice   # its active release's work from your runs: outcomes, checks, plans, interventions, time saved (--version, --from/--to, --json)
proofkin factory baseline fin-analyst --skill summarize --duration 20m --profile alice   # time-saved baseline; --tasks RUN:STEP,... measures one, --comparable lists work to pick, --clear
proofkin factory telemetry --endpoint http://127.0.0.1:4318 --profile alice   # opt in to OpenTelemetry export
proofkin factory budget fin-analyst --tasks-per-day 50 --attempts 2 --timeout 20m --profile alice   # --clear: the release's
proofkin factory deprecate fin-analyst --replacement fin-analyst-2 --profile alice   # reactivate NAME undoes it
proofkin factory retire fin-analyst --reason "replaced" --profile alice   # --purge deletes its releases and reports after 90 days
```

- A **release** (`proofkin.agent-release/v1`) is a signed manifest of exactly one build that
  passed: its files' hashes, its evaluation, the model it recommended (and those that
  passed), its capabilities and who must accept it. Its version follows what changed: a
  changed or removed requirement is a major version, a new requirement or capability a
  minor one; versions are never reused or lowered.
- Its **approvers** (`approvers` in the blueprint: `me` and peers on your allowlist) answer
  first, asked when your agent runs and they are connected; then you sign off on anything it
  asks for beyond the release before. Until then it waits, and plans keep using the active
  release. Every sign-off is signed evidence of exactly that release.
- Plans use the active release as `agent=NAME` (or a fixed one as `agent=NAME@1.2.0`); the
  plan check warns about a deprecated agent and names its replacement, and refuses a retired
  one.
- A step pinned to a release (`agent=NAME@1.2.0`, or with `agent=NAME` the release active
  when its run starts) runs exactly that one: the plan check shows a pinned release with its
  manifest and who released it, and the run checks it again before the step is sent. If it
  was retired, no longer verifies or changed since the run started, or the member is a
  deployment running another release, the step fails naming the release; it never runs on
  another one. The step's signed evidence records the release (name, version, manifest hash,
  who released it, and for an imported agent its publisher), and a result whose evidence
  names another agent or release fails the step.
- Drafting a plan, and checking one in the plan editor, **recommends** a proven agent (active,
  its active release released, verified, signed by the owner's key and evaluated by the
  owner's agent; never another key's release or an import on its publisher's report alone)
  for each model step without `agent=` that it fits by Lead's matching rules and
  whose folder gives what it needs: the check's and the draft's `agents`. Each
  recommendation names the agent and release, says why it matches and lists the folder
  access, MCP servers, checks and Microsoft 365 sources it needs. The plan editor's API
  accepts one (`POST /api/plans/agents/accept` writes `agent=NAME@VERSION` on the step),
  changes it to another agent that suits the step (`/change`) or declines it (`/decline`
  stops recommending that agent for the step's words). An `agent=` you wrote is never
  replaced (see [Using factory agents](agent-factory.md#10-using-factory-agents)). The
  plan check shows each recommendation on its step, under **Factory agents** (in the
  Builder, on the step's card), with **Accept**, **Change agent…** and **Decline**; a step
  with its own `agent=` shows the release it runs instead, or why that release is
  unavailable, there and in New from an idea's preview.
- A **deployment** is a digital worker named after the agent that runs one release, in the
  folders you pick (at most the access it asks for, with only the MCP servers and tools it
  asks for). It needs at least one folder you share (its own data folder doesn't count):
  without `--folders` it works in those its release names, and a release that names none is
  refused until you pick one. Its **canary** first runs the release's smoke cases on it;
  until they pass it takes only those tasks, and a canary that fails goes back to the
  release before (or stops the worker). It keeps to its **budgets** before any model call:
  tasks a day, attempts and a timeout; a task over them is refused and says why.
  If a provider fails, the task continues on the next eligible model that passed the release's
  evaluation, on the context window resolved for that model and allowed for its provider (see
  [Models](accounts-and-profiles.md#models)), and its result and audit say which model failed, why, and which did the
  work.
- Its tasks' audit entries name the release (`fin-analyst@1.2.0`), the attempts and checks,
  and what refused them, never their text: `factory metrics` and the **Agents** section of
  `proofkin ops report` count them by release.
- **Work and time saved** (`proofkin factory work`): what a release did in a time window, from
  your own runs, their ledgers and its evaluations: tasks by outcome (timed out and lost
  contact apart from failed), retries, the plans and runs that used it, the sign-offs,
  changes, cancellations, pauses and takeovers people made, checks, durations, usage, and its
  evaluations apart. Each count names the runs and tasks it counted; what couldn't be read
  makes it unknown, never zero. Time saved is each passed task's baseline minus its duration,
  against its skill's baseline or else the release's, and says which; with neither it is
  unknown. Set baselines with `proofkin factory baseline`: a duration you enter, or the median
  of tasks done without the agent that `--comparable` lists. The web UI's API has both under
  `/api/factory/agents/{name}/releases/{version}/` (`work`, `baselines`), and the work to
  measure one from at `/api/factory/agents/{name}/comparable`; see
  [Agent factory](agent-factory.md), section 11.
- **OpenTelemetry export** is off by default. `proofkin factory telemetry` sends metrics by
  release and one span per task to the collector you name, never prompts, outputs, errors,
  or who asked. Use `--now` to send once or `--off` to stop. If the collector needs a header,
  `--header NAME=VALUE` keeps its value in your profile's secret store.
- The factory's own audit log (`factory/audit.jsonl`) keeps every release, sign-off,
  deployment, rollback, budget, deprecation and retirement.

**Drift, improvement and sharing** keep a released agent good, and let peers use it:

```powershell
proofkin factory watch fin-analyst --when "daily 03:00" --fail-after 2 --profile alice   # its active release, evaluated on its deployment; --now once, --off pauses it
proofkin factory improve fin-analyst --cases E2,E5 --note "Quote the sentence" --profile alice   # a new draft from what failed; --evaluate evaluates it next
proofkin factory publish fin-analyst --to bob,dana --profile alice     # its active release (--versions 1.2.0,1.1.0); --off unpublishes it
proofkin factory catalog --profile bob                                 # what peers publish to bob (the web UI's From peers while his agent runs)
proofkin factory import alice/fin-analyst@1.2.0 --profile bob          # verified, nothing runs; then evaluate it on bob's accounts
proofkin factory evaluate fin-analyst --yes --profile bob              # once it passes, the import is active
```

- A **drift watch** runs while your agent runs: every case once and the built-in attacks, on
  the deployment's worker, judged by the release's gate and within its budgets. Each run's
  pass rate is an ops sample of monitor `factory:fin-analyst` (the **Drift** tab shows their
  trend); `--fail-after` failed runs in a row open an incident, listed in **Health** and
  `proofkin ops report`, that alerts you with the failing cases, and a run that passes
  closes it. A run its worker can't take is tried again for an hour, then skipped, counting
  neither way.
- **Failure monitoring** is off until you turn it on for an agent through the web UI's API
  (`PUT /api/factory/agents/fin-analyst/monitoring`), and it first shows its budget impact:
  no model calls, what it would have observed over the last 30 days, and what each
  regression case drafted from that adds to evaluations and the drift watch. Once you
  confirm (with the estimate you saw: if it changed meanwhile, the new one is shown again
  and nothing turns on), each task a deployment failed and each drift incident becomes an
  observation that refers to its evidence (worker, task id, run, the drift evaluation and
  failing case ids, with a link to the run or evaluation) and drafts a regression case,
  keeping no prompt, output, error or who asked. Each
  agent shows a watch status (`unwatched`, `watching` or `attention`), and an improvement
  can start from its observations.
- An **improvement** is written by your model from the active release's blueprint, its
  failing cases with their outputs (secrets redacted), its deployments' failed tasks
  (outcomes only, never their text) and your note. It becomes the agent's draft: other
  instructions and skills, maybe new requirements and cases, and a regression case for each
  failing one; it asks for nothing more, and keeps every requirement and case it had. It is
  shown as a diff next to the active release; only a release changes what runs. Started from
  observations, it asks your model for their regression cases and lists those it didn't
  write as `unwritten`, and it keeps your note redacted and nothing of a failed task's text.
  Each proposal shows its `comparison`: its evaluation next to the active release's, case by
  case on the model the release runs on, with a verdict (`better`, `worse`, `mixed`, `same`,
  `pending`). Its release always waits for your own sign-off, whoever else approves it. You
  can decline it instead (`POST /api/factory/agents/fin-analyst/proposals/{id}/decline`, with
  an optional `note`): the draft it replaced comes back, its build is never released, and
  the active release and deployments stay exactly as they were.
- In the web UI, the agent's **Drift** tab shows its watch status and turns failure
  monitoring on only after showing its budget impact; **Improve** lists the observed
  failures with their evidence and drafted regression cases, to tick for an improvement, and
  each proposal's comparison case by case, with **Decline…** and **Release it for
  sign-off…** (which only picks its evaluation in the Releases form). Nothing there releases
  or deploys a proposal by itself.
- **Publishing** grants peers on your allowlist the agent (`peers allow ... --agents
  fin-analyst` sets the same grant). They get its catalog entry while connected: name,
  version, purpose, the most access it asks for and how its evaluation went, never its
  knowledge, outputs or paths, and under the name *they* gave you.
- **Importing** asks the publisher for the release's bundle over iroh (at most 8 MiB). It is
  kept only if its manifest is signed by the publisher's key and every file matches its
  hash, and nothing of it runs. It becomes active once it passes an evaluation on your
  accounts (`--accept-publisher-report` takes the publisher's report instead, recorded in
  its history): a release signed by you with the publisher's version, and what it asks for
  beyond read-only access needs your sign-off. Only its publisher improves and publishes it;
  `factory delete` removes it, with its bundles, while it isn't active.
- Peers who only want the work delegate to your deployed agent like to any worker.

In the web UI, the **Agent factory** card has **New agent**, which starts one from a template
or your words, and **From peers** (with the number of releases peers publish to you that you
haven't imported) on a row under its title. It lists your agents and drafts, each one button
that opens it: its name, state, title and badges (sign-offs waiting, deployments), and a line
that says only what needs your attention ("Evaluation failed: open it to see why", "2
blueprint errors", an evaluation running) or, when all is well, its release and the model its
evaluations recommend. Retired agents are collapsed under **Retired (N)**, after the others.
An agent's dialog has:

- **Overview**: what it asks for, its release and deployments, its problems, and its
  lifecycle (deprecate it in favor of another agent, reactivate or retire it) with its
  history.
- **Configure**: its blueprint as a form (title, purpose, requirements, instructions,
  skills, access, MCP servers and tools, checks, Microsoft 365 sources, delegation, models,
  memory, budgets, deploy folders and approvers), with choices from what you have; **JSON**
  edits all of it, its eval suite too. Both are checked as you save. With unsaved edits,
  Escape or **Close** asks before discarding them. **Keep editing** returns to the
  form or JSON editor where you made the change.
- **Evaluate** (the estimate first, then live progress; once it ends, what it recommends or
  why it failed, until you start another, with **Open in Evaluations**) and **Evaluations**
  (the gate, each model's results and the failing runs, each with the expectation it
  missed).
- **Releases**: release a passed evaluation (version and note), each release's state,
  sign-offs (yours answered right there), what changed and what it holds.
- **Deployments**: deploy a release (the folders it works in, canary, start now), each
  deployment's canary and state, start or stop its worker, roll back with a reason, and its
  budgets. None ticked means the folders its release names; if you share no folders and it
  names none, the form says to share one (`proofkin share add`) and Deploy stays disabled.
- **Metrics**: its tasks by release since 24 hours to 90 days ago.
- **Drift**: its drift watch (when it runs, failed runs before an incident, pause), its last
  run with the failing cases, its trend over 28 days and its incidents.
- **Improve**: propose an improvement (the cases, your note, evaluate it next) and the
  proposals with what each changes next to the active release.
- **Share**: publish it to peers and versions, or, for an import, where it came from and
  whether it is active.

**From peers** opens **Agents from peers**. **Published to you** lists what peers publish to
you while they are connected: what each is for, the most access it asks for, how its
evaluation went on its publisher's accounts and its publisher's key, with **Import**.
**Shared by you** lists your agents you publish to peers, with their releases and to whom;
**Change sharing** opens one at **Share**. When either is empty it says what to do: an agent
shows under Published to you once a peer chooses **Share** on it and publishes it to you while
you're both connected, and you share yours from its **Share** tab.

Use the arrow keys to move between an agent's tabs and between Form and JSON; Escape
closes a dialog and returns focus to its opener. If the opener is gone, focus goes to
the agent's row (opening **Retired** if it was retired meanwhile), the factory card's main
action or Close in Agents from peers; when a list redraws, focus stays on the agent it was
on. Agents from peers starts at Close, then reaches each release's report choice before
Import, then each shared agent's Change sharing. The factory identifies lists and
scrollable results for screen readers, its text meets WCAG AA contrast in the light and dark
themes, and field examples stay visible as you type.

A deployed agent's worker shows the release it runs under **Digital workers** (with **Open
agent**), under **Connected peers** and in **Run task**'s **Run on** list; the plan editor's
**Agent** field and **Plugins & tools › Agents** list the factory's agents with their active
release. Other agents draft, check and evaluate agents [over MCP](connect-other-agents.md);
releasing, deploying, approving, publishing, importing, drift watches and improvements stay
with you.

**Plan check.** Before a plan runs, it is checked against what exists now:

- connected peers, and the folders they share with you (each folder's checks, your access
  there, worktrees);
- your squads, and for a step on the built-in `#any`, whether a connected peer can run it
  (a squad of your own named `any` hides `#any`, and the check warns);
- knowledge topics, skills and agents;
- the models and reasoning efforts the members of each step's target offer: a step whose
  model or effort none of them offers is refused;
- the paths its model steps ask to change: a step that asks to change one no task may change
  (a credential file, tool configuration that could run code, or a path outside its folder)
  is refused, with the reason its task would get ([What tasks may do](security-model.md#what-tasks-may-do)).

Before the plan starts, the check also shows each model step's model, reasoning effort and
the premium requests a session on its model costs, as its members' Copilot accounts list it,
and the plan's total ([what the plan check holds](model-policy.md#what-the-plan-check-holds)).

`verify=` with the folder's own checks needs full access (the built-in `spec:`, `design:`,
`review:` and `agent:` checks need only read access). The built-in `deps` check needs
full access in a `--worktrees` folder whose repository has a committed `Cargo.lock` at
its root. `apply=` needs a `--worktrees` folder, and approvers must be connected. A step
that applies another step's work to check it on the peer that made it
gets a warning ([squads and plans](plans.md#squads-and-plans)). A plan with errors is not started, and
every reason is listed. The web UI checks plans as you type and shows the problems under
the editor. Common messages and what to do about them are in
[Plan check messages](troubleshooting.md#plan-check-messages).

<a id="github-repositories"></a>

**GitHub repositories.** Sign a profile in with one of your GitHub CLI accounts, then link
repositories. Each is cloned with that account into `~/.proofkin-repos/<profile>/<name>` (in the
profile's [work folder](work-folder.md) when it has one) and
shared as a folder with a worktree per task. Peers you share it with see its repository in
`/peers` and in the web UI's folder choices, as `owner/repo` (with the host in front if it
isn't github.com). Other peers don't see it, and unlinked folders don't report a repository.
The token is fetched from `gh` when needed.
It reaches git only as an HTTP header in the environment: never on a command line or in
the clone's config. A worker builds in its clone and worktrees with the Rust toolchain
rustup picks there. `proofkin doctor --profile <name>` shows it for each folder whose checks
run Cargo, in the folder and in the profile's worktree root (`~/.proofkin-worktrees/<profile>`, or
its work folder's `worktrees/<profile>`,
for a folder shared with worktrees): the toolchain; where it comes from (the default, a
directory override, `RUSTUP_TOOLCHAIN` or `rust-toolchain.toml`); `rustc`'s version against
the repository's `rust-version` (the package's, else the workspace's); and, when a check
uses them, whether `clippy` and `rustfmt` are installed. A line marked `MISS` ends with its
fix, such as `rustup update stable`, `rustup override set stable --path <folder>` or
`rustup component add clippy --toolchain <toolchain>`. Doctor only asks rustup and `rustc`
(with `RUSTUP_AUTO_INSTALL=0`, so rustup 1.28.1 or later installs nothing) and changes
nothing; it sees this shell's environment, so a `RUSTUP_TOOLCHAIN` set only where the agent
starts doesn't show. If its checks fail while CI is green, see
[A worker that can't build](troubleshooting.md#a-worker-that-cant-build); if they are
slow on Windows, see
[Faster builds on a Windows worker](troubleshooting.md#faster-builds-on-a-windows-worker).

`proofkin doctor` asks each running profile about its connected workers. With `--profile`,
it checks only that profile's peers and also compares its local folders. A `WARN` line
names the folder, worker and versions, for example `belton-devbox runs rustc 1.100.1, CI
last used 1.101.0`. The Peers data carries the same warning in `rust_toolchains` for each
folder behind the last rustc the boss saw in that repository's CI or a numeric
`rust-toolchain.toml` pin. Unknown versions and unnumbered channels like `stable` don't
trigger a warning. This comparison doesn't change readiness or where steps run.

The agent measures the same thing for each folder it shares whose checks run Cargo, with
its own environment, when it starts, when the folder's path, checks or worktrees change,
and otherwise at most hourly. Its share info (`/peers`) then carries the folder's
`toolchain`: `rustc`'s version, where the toolchain comes from (`default`,
`directory_override`, `environment`, `toolchain_file`), the `rust_version` it needs and
whether it `meets` it, the `missing` components and the checks that will be `failing`;
versions and sources only, never toolchain names or paths. Older agents send none, and an
older boss ignores it. The boss uses it three ways:

- **Peers** shows a warning chip on the peer for each such folder, e.g.
  `app: Rust 1.93.1, needs 1.94: its clippy and test checks will fail`, with a hint that
  steps checking work there go to another member when one can pass. The chip is text only
  (built with `textContent`), uses the existing warning badge colours (WCAG AA in both
  themes) and adds no control, so keyboard use and focus are unchanged.
- **The plan check warns** (it doesn't block) on a step whose `verify=` names a Cargo check
  that will fail on every peer that can run it:
  `verify=clippy will fail on w1's 'app': Rust 1.93.1, needs 1.94: its clippy and test
  checks will fail; on its machine, proofkin doctor --profile <its profile> names the fix`.
- **`#any` and squads prefer members whose Rust can pass**: after the machine headroom,
  they skip a member whose toolchain is older than `rust-version`, doesn't answer, or will
  fail one of the step's checks, and the step's progress says why
  (`w1 skipped in 'app': Rust 1.93.1, needs 1.94: …`). If every member is held back, the
  usual order decides.

<a id="other-stacks-tools"></a>

**Other stacks' tools.** Doctor checks the same way the tools besides Rust's that each
folder's checks need, as this shell's `PATH` finds them. It finds them from each check's
command: the first word of each part (`npm ci && npm test`), past `NAME=value` assignments
and wrappers such as `env`, `bash -c` or `sudo`. `npm` and `npx` need Node.js and npm;
`pnpm` and `yarn` need Node.js and that package manager; `python`, `pip`, `pytest` and `uv`
need Python (and pytest or uv); `go` needs Go, `dotnet` the .NET SDK, `mvn` and `gradle`
Java with Maven or Gradle, `./mvnw` and `./gradlew` a JDK, and `make` what its targets run.
It compares each version with what the repository asks for: `engines` in `package.json`
(`engines.node`, and the package manager's), `.nvmrc`, `requires-python` in
`pyproject.toml`, `.python-version`, `go.mod`'s `go` line and `global.json`'s SDK (with its
`rollForward`). Python and pytest are those of the folder's `.venv` or `venv` when it has
one. Each tool gets a line; a `MISS` ends with its fix:

```text
  OK   npm web                npm 9.6.7
  MISS node web               Node 18.17.0 is older than engines.node >=20; fix: install Node 20 or later (nvm install 20, or https://nodejs.org)
  MISS pnpm web               pnpm isn't installed (not on PATH) and the test check needs it; fix: corepack enable pnpm (it comes with Node.js), or npm install -g pnpm
  MISS python svc             Python 3.11.9 in .venv is older than requires-python >=3.12; fix: install Python 3.12 or later (https://www.python.org/downloads/, pyenv install 3.12 or uv python install 3.12)
  MISS dotnet api             the .NET SDK 8.0.100 that global.json asks for isn't installed (it has 6.0.400); fix: install the .NET SDK 8.0.100 (https://dotnet.microsoft.com/download)
```

Doctor only asks each tool its version (with downloads turned off, such as
`COREPACK_ENABLE_NETWORK=0` and `GOTOOLCHAIN=local`) and changes nothing. The agent measures
the same with the `PATH` it started with, on the Rust check's schedule, and its share info
carries each folder's `tools`: each tool's name and `version`, what of the repository's it
`needs` and doesn't meet, the `fix` and the checks that will be `failing`; never paths.
Older agents send none. The boss uses them as it does the Rust toolchain: **Peers** shows a
chip for each tool that will fail a folder's checks, after the folder's Rust warning
(`web: pnpm isn't installed: its test check will fail; fix: corepack enable pnpm …`); the
plan check warns on a step whose `verify=` names a check that needs a tool missing or too
old on every peer that can run it; and `#any` and squads skip a member that can't pass the
step's checks while another can (`w1 skipped in 'web': pnpm isn't installed: its test check
will fail`). A tool holds a member back only from steps whose checks need it.

```powershell
gh auth login                                           # once, if you haven't (or github login --new, below)
proofkin github login --gh-user alice --profile alice  # github status / logout
proofkin repo link acme/shop --access full --check test="npm test" --check lint="npm run lint" --profile alice
proofkin repo link acme/shop --access full --detect-checks --try --profile alice  # or: checks from its files
proofkin peers allow <boss-ticket> --profile alice --delegate --access full --share data,shop
proofkin repo sync shop --profile alice                # fetch + fast-forward
proofkin repo branches shop --profile alice            # p2p/... branches agents' tasks committed
proofkin repo pr shop p2p/boss/12-1794781234 --title "Add CSV export" --profile alice
proofkin repo lessons off --repo shop --profile alice  # no development lessons for it (on by default)
proofkin repo lessons merge auto --repo shop --profile alice  # the boss merges its lessons pull requests
proofkin repo deps on --repo shop --profile alice      # take over failing bot updates, merge green ones
proofkin repo deps take 42 --repo shop --profile alice # take over bot pull request #42 now
proofkin repo notify --repo shop --profile alice       # its messages to code owners in Teams
```

Before a task starts in a linked repository's folder, its agent brings the clone up to date: it
fetches the repository's branch and fast-forwards the clone, so the task starts from the
repository's latest commit. A task normally reuses a fetch from the last minute, but a
plan work step after a pull request fetches again to get the merge. When the clone moves,
its requester sees `updated folder 'shop' to its repository's latest commit 1a2b3c4 (3 newer
commits)`. The clone is left as it is when GitHub can't be reached, it has another branch
checked out, its branch has commits the repository's hasn't, or the update would overwrite
local changes: the task then starts from the clone's commit, and its result says which one
and why. `repo sync` (**Sync** in the web UI) updates it by hand.

After the model runs in a linked folder's worktree, the agent fetches the repository's
branch again before running checks. If it moved ahead, the agent merges the task's changes
onto the new commit. The model gets any conflicts to resolve within the same attempt, and
an attempt that leaves conflict markers fails. The checks run on the updated work, and the
new commit is the base of the task's commit and signed record. Progress and the result say
`brought up to date with the repository's latest commit 1a2b3c4 (3 newer commits)`. If the
fetch fails or Git can't prepare the merge (for example, on Git older than 2.38), the work
is checked and committed on its current base. Progress and the result say why.

<a id="linked-clones"></a>

**The boss's linked clones.** The boss reads its own clones of the linked repositories: the
plan drafter and the plan check read their [plan conventions](plan-conventions.md), and
the plan check and a run's start find there the [repository skills](skills.md) a step
names. So it brings them up to date the way a task's agent does, on its own machine: it
starts no task in them, and you needn't `repo sync`.

- **Before it drafts a plan** (or **Improve this workflow…** suggests changes to one): the
  clone of every linked repository, as the drafter reads all their plan conventions.
- **Before it checks a plan or starts a run**: the clone of each linked repository the
  plan's folders use, and of each repository of the plan's project, whether in the web UI, in
  the console's `/plan` or for another agent over MCP or A2A.
- **Every 10 minutes** while it runs, with the web UI or in the console: every linked clone,
  and the copies it reads of
  [projects' repositories only peers hold](plan-conventions.md#where-the-drafter-finds-them),
  so they don't fall behind while all the steps run on peers.

Like a task's, each update reuses a fetch from the last minute, so a plan checked as you
type doesn't fetch each time. A [scheduled](plans.md#scheduled-plans) run starts with the clones as
they are, as the scheduler doesn't wait. If it names a skill its repository added after the
clone's last update, it is tried again every 2 minutes for an hour, and the 10-minute update
brings the clone up to date meanwhile. A resumed run also starts with the clones as they are:
its steps' skills were found when it first started.

The boss moves a clone only as a task's update would, with the same account: the profile's
GitHub account, or for a repository on [Azure Repos](azure-repos.md) the account it was
connected with. It never moves one whose update would overwrite local changes, that has
another branch checked out, or whose branch has commits the repository's hasn't, and never
one while a task works in the clone itself. It reads such a clone as it is, as it does one
it can't fetch. Then the plan check, the draft's problems and the feed say which clone, its
commit and how long ago that was made, and why:

```text
Reading an old copy of folder 'shop' (acme/shop): its clone in /home/alice/.proofkin-repos/alice/shop stays at commit 1a2b3c4, made 41 hours ago, not brought up to date with its repository: the update would overwrite its local changes
```

The plan check and the draft give this warning (`old_clone`) once for each clone, however
many steps use it. The feed says it once, and again only when the clone is kept at another
commit or for another reason, or kept again after an update; git's own words in the reason
(such as how long a failed fetch waited) don't count. Without the web UI, the 10-minute
update prints it in the console, after `! `. It is only a warning: the plan still runs, with
that clone's plan conventions and skills as they are (a skill a step names that the old copy
lacks still fails the check). The 10-minute update skips a clone a task works in without a
warning, and tries it again the next time.

`repo pr` pushes the task branch (only `p2p/...` branches) and opens a pull request into
the repository's default branch with the profile's account. In the web UI the **GitHub**
card does the same: **Sign in to GitHub** (pick a GitHub CLI account), **Link repo**
(with checks, and which peers to share it with; then the **Checks** dialog opens with the
checks the repository's files propose, to keep and try:
[Proposed checks and Try checks](evidence-driven-development.md#proposed-checks-and-try-checks)), **Sync**,
**Lessons** (the repository's [development lessons](skills.md#development-lessons) and
their switch), and **Open PR** on each task branch. Digital workers use their owner's GitHub account. A plan can also open pull
requests itself: see
[pull request steps](pull-request-steps.md).

## New repository: starting an app

**New repository** (in **Get started**, on the **GitHub** card in Settings, or
`proofkin repo create`) makes a GitHub repository with the profile's account, seeds its
first commit from a starter and links it as a folder with the starter's checks, so you
can start an app without setting it up on GitHub first. Pick its name, its owner (your
account or an organization you belong to), private (the default) or public, a starter, a
license GitHub knows (`mit`, `apache-2.0`…) and whether it also gets Proofkin's
[spec and design starters](specs-and-design.md#spec-driven-development):

| Starter | What it has | Its checks (`test`, `lint`) |
| --- | --- | --- |
| `empty` | a README, a .gitignore and the license you chose | none |
| `node` | a Node and TypeScript service | `npm test`, `npm run lint` (after `npm install`) |
| `python` | a Python service (standard library only) | `python -m unittest`, `python -m compileall` |
| `go` | a Go service | `go test ./...`, `go vet ./...` |
| `dotnet` | a .NET API with its tests | `dotnet test`, `dotnet build -warnaserror` |
| `static` | a static web app | `node --test`, `node --check` |

Each stack starter has a CI workflow (`.github/workflows/ci.yml`) that runs the same checks
on every push and pull request.

**Nothing is created before you confirm.** The web UI and the command first say what would
be made: the repository (`owner/name`), its visibility and owner, the starter, the files and
the checks. A name already taken on GitHub, a name or owner GitHub doesn't accept, and a
license GitHub doesn't know are refused before anything is made. Once made, the dialog
links to the repository on GitHub and offers **Open Lead** (a plan in the new folder) and
**New from an idea** (a [flow from an idea](from-an-idea.md#from-an-idea-1) in it). **Link it on** can link
it on one of your digital workers instead, with full access for you and pull request steps,
ready for a flow from an idea. A repository made with an account on a GitHub Enterprise host,
or one you marked as a work account (`proofkin github work`), is a
[work repository](work-repositories.md#what-makes-a-repository-a-work-repository): it is made
and linked only on a [company-managed machine](internet-p2p.md#company-managed-machines-and-work-repositories),
so a worker or peer on another is refused, and a squad's member on one is left out, saying why.

```powershell
proofkin repo create shop --starter node --profile alice                  # asks, then makes it
proofkin repo create shop --public --owner acme --starter static --license mit --spec --profile alice
proofkin repo create wishlist --starter python --worker builder --yes --profile alice
```

`--as` names the folder (default: the repository's name), `--access` the access peers get
(default `workspace-write`), and `--yes` confirms without asking. The web UI's
`POST /api/new-repo` takes the same fields: without `"confirm": true` it answers what it
would make (`plan`) and makes nothing. With `peer`, it links it on that worker: one of your
digital workers, or a connected worker that links it for you, as
[From an idea](from-an-idea.md#from-an-idea-1)'s new repository does. With `grant` (allowlisted peers' names), it also shares
the folder with them, but another person's peer only if the GitHub account it proved can read
the new repository (see
[Linked repositories follow GitHub's permissions](security-model.md#linked-repositories-follow-githubs-permissions)).

## Connect a repository

**Connect a repository** (`proofkin repo connect`) brings an existing GitHub or Azure DevOps
repository in: it is cloned on your digital workers with the repository's account (gh auth or a
GitHub token; az login or an Azure DevOps token), and on your own peers on other machines (dev
boxes, Cloud PCs) by their own agents, with the same gh or az account signed in there.
Proofkin finds how to build, test and lint it,
drafts its skill, finds its CI (GitHub Actions, or Azure Pipelines on Azure DevOps) and offers a
first plan, and each stage asks for your OK before it changes anything. In the web UI,
**Connect a repository** on Settings › GitHub takes you through the same stages. See
[docs/connect-repository.md](connect-repository.md), and the
[get-started guide](get-started.md) for where it fits.

```powershell
proofkin repo connect https://github.com/acme/shop --worker builder --gh-user alice --profile alice
proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker builder --az-user alice@example.com --profile alice
proofkin repo show shop --profile alice   # how well Proofkin fits it
```

A **work repository** (on a GitHub Enterprise host such as GHE.com, on Azure Repos, or reached
with a GitHub account you marked with `proofkin github work`) is cloned only on members on
[company-managed machines](internet-p2p.md#company-managed-machines-and-work-repositories).
`proofkin repo connect <url> --squad S` leaves each personal and each unknown member of the squad
out of it, naming it and why, and the managed members go on. The web UI's Connect lists them the
same way in its clone stage:

```text
dev.azure.com/acme/app/app is a work repository (it is on Azure Repos): only managed machines get it
builder: a personal machine, so it isn't cloned there: work repositories stay on managed machines
laptop: a machine not known to be managed, so it isn't cloned there: work repositories stay on managed machines; if it is company-managed, run `proofkin agent device managed` there and start its agent again (upgrading an older release), then Connect again
```

The members left out aren't asked, a squad of none but such members is refused with those lines,
and a personal repository goes to every member as before
([Work repositories](work-repositories.md)).

Its last stage shows how well Proofkin fits the repository, as `proofkin repo show <folder>`
and `GET /api/repos/{folder}/fit` do at any time: a row each for Host, Tracker, CI, Merge
rules and Workers, each saying whether it works fully, works partly, needs a person or is
missing, why (*Merge rules: 2 required reviewers: pull requests wait for people*), and the
fix, with a link to the setting or the doc. It reads only what Connect a repository and
`proofkin doctor` read already, and changes nothing. See
[How well Proofkin fits it](connect-repository.md#how-well-proofkin-fits-it).

Connect and `proofkin doctor` also say which **git hook setup** the repository has
(pre-commit, husky, lefthook, or a committed hooks folder that `core.hooksPath` names), and
whether the worker has the hook tool or environment it needs, so you can install it or leave
`hooks` out of `verify:` ([the `hooks` check](evidence-driven-development.md#the-hooks-check),
[Git hooks](connect-repository.md#git-hooks)).

## Repositories without CI

The boss merges a plan's pull request only once CI has run on its head, so in a repository
without a GitHub Actions workflow nothing merges by itself: the
[pull request step](pull-request-steps.md) waits 30
minutes for checks to start, then says a person is needed. Proofkin says when a linked
repository's clone has no workflow (`.github/workflows/*.yml` or `*.yaml`): **No CI
workflow** on its shared folder's card, a **No CI** badge on the GitHub card in Settings,
a step in **Get started**, **Merging without CI** in Settings > Shared folders and checks,
and the step's note (**It has no CI workflow: add one with `proofkin repo add-ci shop`, or
let the boss merge on this agent's checks with `proofkin share pull-requests shop
--merge-without-ci`**). Each offers both ways out:

- **Add CI** (**Add CI…** on those cards and in Get started, or `proofkin repo add-ci`)
  opens a pull request from branch `proofkin/add-ci` that adds
  `.github/workflows/proofkin-checks.yml`. It runs the folder's checks, a job each, on pull
  requests and on pushes to the default branch (and to the boss's merge-queue batches,
  `proofkin/queue/**`), with read-only permissions. The checks are the folder's own (built-in
  checks such as `claims` run in Proofkin, not in CI, and are left out), or, when it has
  none, those its files propose (see `proofkin share checks --detect`); a folder with
  neither is refused. Its jobs run on `ubuntu-latest`, or on `windows-latest` with `cmd`
  when a check runs something only Windows has (a `.cmd`, `.bat` or `.ps1` script,
  `powershell`, `findstr`…), and set up the toolchains of the folder's stack: Node.js (its
  `.nvmrc` or `.node-version`, with corepack for pnpm and Yarn) or Bun, Python (its
  `.python-version`, with uv, Poetry or its requirements files), Go (its `go.mod`), .NET (its
  `global.json`), Java 21 (with Gradle when it has no wrapper) and Rust (stable, with clippy
  and rustfmt). **Nothing is pushed before you confirm**: the web UI and the command first
  show what the workflow runs (the command prints it too), and a repository whose default
  branch has a workflow already is offered nothing. Pushing a workflow needs the GitHub
  account's `workflow` scope. Once the pull request has merged, the boss's usual gate
  applies: it merges a pull request once CI has run on its head.

  ```powershell
  proofkin repo add-ci shop --profile alice         # shows the workflow, then asks
  proofkin repo add-ci shop --yes --profile alice   # opens it without asking
  ```

  The web UI's `GET /api/repos/{name}/add-ci` answers the offer (`offer`: the workflow's
  `path`, the `workflow` itself, `runs_on`, `toolchains` and `checks`; and `summary`, what
  you confirm), or `null` for both when the repository has a workflow; `POST` opens the pull
  request and answers its `url`.

- **Merge on the worker's checks** is opt-in per folder and off by default:
  `proofkin share pull-requests shop --merge-without-ci` (leaving it out turns it off, as
  `--approve` does, and stopping pull request steps clears it), **Merge on checks** in Get
  started, or **Without CI, let the boss merge on this agent's checks** on the shared
  folder's card (`merge_without_ci` in `PUT /api/shares/{name}/pull-requests`; left out, it
  stays as it is). It applies only when the boss merges the pull request on its own
  (`plan_merge auto` without `merge=owner`). When no GitHub check has started on the head
  and GitHub lists no workflow in the repository, the step's agent doesn't wait out the 30
  minutes: it runs the folder's pull request checks (those of the step's signed work, and
  the folder's `--checks`) on the head merged with its base, in a worktree of its own. When
  they pass, it signs their record and attaches it to the pull request in a comment (**This
  repository has no CI, and its folder lets boss, the Proofkin boss, merge it on the checks
  worker ran on `abc1234` merged with its base `def5678`: ✅ `test`: exit 0 in 4.2s**), and
  the step says **ready to merge: this repository has no CI, so boss merges it on the checks
  this agent ran on …**. The boss checks the record before it merges: its signature, that the
  step's agent signed it for this boss and the step's folder, that its checks ran on the
  ready head merged with a base and that they all passed, and, again, that no check started
  on the head and that the repository has no workflow. The merge queue still applies: with
  the strict queue, the head must contain the base, and a step with `update=off` leaves that
  merge to you. The boss's merge comment, the audit log and the step's output say which
  checks decided: **This repository has no CI: it merged on the checks worker ran on
  `abc1234` merged with its base `def5678`: ✅ `test`: exit 0 in 4.2s.** If a check fails,
  the step waits for a person with what failed, and asking for another round runs the checks
  again. Without the opt-in, or once a workflow exists or a check starts on the head, the
  step waits for CI as before.

## Learn this repository

A newly linked repository's tasks start without knowing how it is laid out, built and
checked. **Learn this repository**, on each repository of the GitHub card (and offered
right after **Link repo**), has your profile's model draft a **skill** for it, for you to
review:

- **What it reads.** Proofkin reads only `AGENTS.md`, `.github/copilot-instructions.md`, its
  contributing guide (`CONTRIBUTING` at its top, in `.github/` or in `docs/`), its README,
  the build files at its top (`Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, a
  `Makefile`, …), its CI files (`.github/workflows/*.yml`, `.gitlab-ci.yml`, …) and the names
  in its folder layout, three levels deep, and gives them to the model, which runs read-only
  in an empty folder and is told to run nothing. No other file is opened, so not its code or
  its other docs; the layout leaves out `.git` and names folders of builds, dependencies and
  caches without their content. Links aren't followed, secrets in what it reads are
  redacted, and it reads at most 24 KB of a file and 120 KB in all. The dialog lists the
  files it read.
- **What it drafts:** the layout, how to build and test, the conventions and what not to
  touch, in Markdown (at most 64 KB).
- **Nothing uses a draft.** You review and edit it, then **Save the skill**: it is kept
  with the folder's share. **Also commit it as AGENTS.md on a new branch** commits it too,
  on a `p2p/<profile>/agents-md-…` branch that shows with the task branches, for
  **Open PR**. A draft waits in the profile (`repo-skills/<folder>.draft.json`) until you
  save or discard it; the activity and the audit record each draft (its prompt's hash, not
  its text).
- **Or the repository's own skill, by pull request.** **Where the skill goes › In the
  repository** makes it one of the skills the repository keeps in `.proofkin/skills/`
  ([docs/skills.md](skills.md)), which every model task in its folders follows, whoever
  runs it, once merged. The dialog names the skills the repository has; **Draft** drafts the
  one you name from its file, keeping its front matter (a new one starts from the skill saved
  with the folder), and the diff compares with that file. **Open the pull request** commits
  it on a new `proofkin/skill-<name>-…` branch from the repository's default branch as
  GitHub has it now, over the skill's file or as `.proofkin/skills/<name>.md` with front
  matter naming it, and opens the pull request with the profile's GitHub account. What is
  wrong with it (front matter naming another skill, nothing to change) is said before
  anything is pushed; the skill saved with the folder stays as it is.
- **Used by default.** Once saved, every model task in the folder, plan steps included,
  gets the skill first among its instructions
  (`### Skill: the repository's conventions (folder shop)`), and the worker's signed
  output names it by its hash (``**Skill** for folder `shop`, saved by its owner: SHA-256
  `1a2b3c4d5e6f…` ``). A step that names skills of its own (`skill=`, or its `agent=`'s)
  follows those instead; chat questions and lead turns don't get it. Skills the repository
  keeps in `.proofkin/skills/` go with its tasks either way ([docs/skills.md](skills.md)).
- **Draft again** drafts from the saved skill and the files as they are now. While you
  review and edit, the dialog shows the changes from the saved skill as a diff, and the
  saved skill stays in use until you save. **Discard the draft** drops a draft; **Stop
  using the skill** takes the skill off the folder's tasks. Unlinking the repository removes
  its folder's share, and the skill and the draft with it.

## A Windows worker and its shell

([#4895](https://github.com/mcbelton/proofkin/issues/4895).) On Windows, a Copilot step that
runs commands in a shell runs them in PowerShell 7 (`pwsh`), never in Windows PowerShell 5.1,
and the model is told so. Linux and macOS don't change.

- **A worker brings what it needs when it starts**, so its first start after an upgrade brings
  the version the new release names: PowerShell 7 and Python when the machine has none that will do,
  and Node.js when it has none at all ([where, and how to turn it
  off](install.md#the-tools-a-models-shell-needs-on-windows)). It says so in its terminal, and
  its row on the Peers page shows **Being brought**, then **OK** with its size. An older copy
  that will do serves until the new one is there: its row stays **OK** and says that a newer
  version is being brought, or why it couldn't be. A download that failed for a reason that may
  pass, such as no network, is tried again while the worker runs, at most an hour apart. So is
  one for which the disk was full or the folder couldn't be written, once an hour. If another
  agent of the machine brought it meanwhile, that try finds it there and the failure goes.
- **Each start checks the tools from the inside.** The worker asks each tool for its version
  in the model's sandbox and tells its boss the result, a line a tool: `OK`, or `MISS` with why
  and what helps. `proofkin doctor` shows the same lines
  ([commands](commands.md#doctor-and-the-tools-a-models-shell-needs)); what a `MISS` means is in
  [troubleshooting](troubleshooting.md#a-tool-a-models-shell-needs-is-missing). It checks again
  once it brought a tool, once the machine has another PowerShell 7, which it looks for every
  minute and before each such step, and while one that is there doesn't answer.
- **Without PowerShell 7 it takes no Copilot step with a shell.** There is no fall back to 5.1.
  When the worker can't have `pwsh` (no network, bringing turned off, the download blocked), its
  row says why, it tells its boss, and it refuses such a step. The boss places it on another
  member, or the step waits for one when none can take it
  ([placing steps](plans.md#plan-powershell)). Once it has one, it takes them again without a
  restart.
- **A check without an answer refuses nothing.** When the shell doesn't start, a command ran
  beside the sandbox, or PowerShell hung there, the line is a `MISS`, but the worker still takes
  steps with a shell while the machine has a PowerShell 7 that will do. On a host without a
  sandbox it takes them with or without one: they run
  [without the shell tool](security-model.md#the-shell-sandbox-full), as before.
- **Other work goes on.** Steps whose model gets no shell (reading, searching, edits in a
  folder without full access) are still taken, and so are Claude's and Codex's, which don't use
  this shell, and a pull request step whose rounds one of them runs.

## When a task branch is done with

Before listing where each task branch's work is, the card fetches the repository's branch
(`git fetch origin main`) unless the clone fetched it in the last 5 minutes, so "on main"
means on GitHub's main, not on the clone's old copy (when GitHub can't be reached it says
the states are as of the last fetch). A branch is **safe to delete** when deleting it
loses nothing:

- **its commit is on main** (merged as it is, or fast-forwarded);
- **its changes are on main**: main has the same content in every file it changes, merged
  another way (squashed, cherry-picked, or the same change made there);
- or **a pull request merged it** as it is now. A pull request that merged an earlier
  version of the branch doesn't count: the commits after it are only on the branch.

Closed issues, or a closed pull request, don't make it safe: the card then says what isn't
on main yet ("its issues are closed · not on main: 1 commit, 9 files (+213 −100)"), and the
confirmation says what deleting it would lose. **Review changes** shows exactly that: its
commits that aren't on main, the proof a pull request from it would carry, the files it
changes with lines added and removed, and the diff a pull request would show (up to 400 KB),
from where it can open the pull request or delete the branch. The pull request form says
what it would change, with a link back to the review.

Each branch offers what fits where its work is:

- **Safe to delete**: only **Delete branch**. Its work is on main, so there is nothing left
  to review.
- **Its pull request was closed, or its issues are closed** (by another branch's pull
  request, say): **Review changes** and **Delete branch**, whose confirmation says what it
  loses. It isn't proposed again; reopen the pull request on GitHub if you change your mind.
- **Work still to merge** (no pull request yet, or commits added since one was merged or
  closed): **Review changes** and **Open PR**.
- **A pull request open**: **Review changes** only. It is reviewed and merged on GitHub, and
  deleting the branch would close it.

When a pull request from another branch closed its issues, the card names it ("its issues
were closed by #74"): often a later step took over its work (`apply=`) and that step's
branch was merged, with the work changed on the way, so git can't tell it is there.
**Review changes** says so, and the confirmation that deleting it loses its work "unless
#74 (from p2p/boss/19-…), which closed its issues, has it": compare the two, then delete it.

**Another account, or a scope its token lacks, without a terminal.** The GitHub CLI can
hold several accounts per host but refreshes only the active one, so Proofkin runs its
device flow for you and puts the active account back afterwards:

```powershell
proofkin github login --new --profile alice   # sign another account in, in the browser, and use it
proofkin github grant project --profile alice # give the profile's account a scope, e.g. for the tracker's board
```

Each shows a one-time code to enter on GitHub (`https://github.com/login/device`), in a
browser where you're signed in as that account. `login --new` gives the new account's
token the `project` and `workflow` scopes too (`--scope` says which; `--scope ""` only the
GitHub CLI's own), and the profile then uses it. `grant` makes the profile's account the
GitHub CLI's active one for the refresh only if it isn't already, and checks the token
afterwards. Either way the account that was active before is active again when it ends,
also if you cancel (Ctrl-C), it fails, it times out (after 15 minutes) or the agent stops.
In the web UI: **Change account** → **Sign in another account** (with its host, for GitHub
Enterprise), and **Grant access** on the
Tracker card when its board lacks the `project` scope (or on the GitHub card, which lists
what each scope of the account's token is for). The code shows in a dialog with **Copy
code** and **Open GitHub**; closing the dialog cancels.

<a id="pull-request-proof"></a>

**Pull requests carry their proof.** When an agent's runtime commits a task's work, it
keeps the evidence record it signed for the commit with the commit itself, as a git note
(`refs/notes/proofkin`; `git notes --ref=proofkin show <branch>`). Opening a pull request
from that branch checks the record (its signature, and that it is for the branch's
head commit) and ends the description with a **Proof** section: which agent made the
commit and for whom (the name your allowlist has for the requester, with its key's
start), what the work was part of if your audit log has the task (for example "as step
`ui` of boss's evidence run ..."; ask that agent for the run and re-check it with
`proofkin runs verify --file`), its key, and the checks its runtime ran on the change with
their results (never their commands; see [checks that fail without the
change](evidence-driven-development.md#checks-that-fail-without-the-change) for ⚠️). If your profile has the evidence run that holds the
record (a plan or task you ran), its verdict and claims are added. The web UI's pull
request form shows the proof before you open it (**Add the proof**, on by default);
`repo pr ... --no-proof` leaves it out. Opening the pull request also publishes its head
commit's record, and only that one, to the repository's notes ref
(`refs/notes/proofkin`) to the repository, so others can fetch the record and re-check it:
`git fetch origin refs/notes/proofkin:refs/notes/proofkin`. If that push fails, the pull
request still opens and the proof says the record stays on your machine. Only that pull
request's record is published; other records in the clone stay local.

<a id="tracked-work"></a>

**Tracked work: issues and a GitHub Project.** A run can be tracked in a GitHub repository's
issues on any host you have an account on, such as github.com or a GHE.com host. Set
`tracker: owner/repo` in the plan (`tracker: host/owner/repo` for a repository on another host
than your profile's GitHub host, such as `tracker: corp.ghe.com/acme/tracking`), or use
`track: owner/repo#N` to work on an issue in that repository. You don't need a dedicated
tracker repository or a tracker link. Link a tracker if you want its repository to be
used by default, and map your repositories to trackers of their own (below). A run nothing
tracks stays untracked.

<a id="trackers-mapped-to-repositories"></a>

**Trackers mapped to repositories (#2197).** A tracker is defined once: a GitHub repository's
issues on any host you have an account on, with a GitHub Project's board there if you give one,
or an Azure DevOps project's Azure Boards. Each repository you linked or connected maps to
exactly one tracker, with `proofkin tracker link <tracker> --repo <repository>`:

- `own` (one to one): its own issues, on its host, with its account. A repository on Azure
  Repos: its project's Azure Boards;
- a shared tracker (one to many): a GitHub repository's issues that several repositories map
  to, such as one repository and board on a GHE.com host for all your work repositories there;
- `ado:<organization>/<project>`: that Azure DevOps project's Azure Boards;
- `off`: its runs aren't tracked.

```powershell
proofkin tracker link own --repo corp.ghe.com/acme/app --profile boss
proofkin tracker link corp.ghe.com/acme/tracking --project acme/3 --account bob --repo app --profile boss
proofkin tracker link ado:acme/shop --repo https://dev.azure.com/acme/shop/_git/web --profile boss
proofkin tracker link off --repo acme/scratch --profile boss
proofkin tracker list --profile boss
```

`--repo` takes a linked repository's folder (`app`), `host/owner/repo` (`owner/repo` is on the
profile's GitHub host) or an Azure Repos URL. The tracker is `own`, `off`, `owner/repo`,
`host/owner/repo` (or its URL) or `ado:<organization>/<project>`. `--project` gives a GitHub
tracker its board, for every repository mapped to it. `--account <login>` first connects the
tracker's repository to that gh auth login on its host, checked as
[Connect](connect-repository.md) checks it. `--for`, `--work-item-type` and
`--plan-details` are for the profile's tracker link only. The mappings are kept in the
profile's `trackers.json`, which holds no secrets; a tracker no repository maps to any more is
forgotten. `proofkin tracker list` prints each tracker, the profile's links among them, with
its board, the account it acts as and the repositories mapped to it, then each repository with
its tracker (`none` when nothing tracks its runs, *no mapping of its own* when the profile's
link tracks them) and its account. **Settings › GitHub and the tracker** shows and changes the
same (below).

**Which tracker tracks a run.** The first of these that applies, in order:

1. The tracker the plan names: `tracker:` (`owner/repo`, `host/owner/repo` or
   `ado:<organization>/<project>`), or `track: owner/repo#N` or
   `track: ado:<organization>/<project>#N`. `track: off` tracks nothing.
2. Its project's tracker, for a plan with `project:`, on the host the project names for it
   (`owner/repo` is on the profile's GitHub host). For a project with no tracker, the tracker
   its first repository maps to, as in rule 3, else that repository's own issues or Azure
   Boards.
3. The tracker the repository the run works in maps to: its own issues, a shared tracker,
   Azure Boards, or nothing for `off`. The run works in a repository when all its work folders
   that report one report the same; a run whose folders report several works in no one
   repository and goes on to rule 4. A folder whose members are all offline reports the
   repository the profile recorded for it, if any (see
   [the privacy guard](#the-trackers-privacy-guard)).
4. The profile's tracker link (the tasks tracker first for `kind: task`), for a run that works
   in no one repository, or in one on the link's host that has no mapping of its own. A link to
   Azure Boards tracks runs in repositories on Azure Repos.

So a repository on another host than the linked tracker's, with no mapping of its own, isn't
tracked: map it (`own`, for one) to track its runs. The existing tracker link keeps tracking
what it tracked before: the runs of the repositories on its host with no mapping of their own,
such as every repository on github.com for a link there, and the runs that work in no one
repository.

**Who a tracker acts as.** Each GitHub tracker acts with the account mapped to its repository
on its host: the account that repository was connected to (`proofkin repo connect`, Settings'
**Change**, or `tracker link --account`), else, on the profile's GitHub host, the profile's
GitHub account. With two accounts on one host, each repository's tracker uses its own. A
tracker on another host whose repository has no account there isn't used: the run goes on
untracked, and the error says to connect its repository or map it with `--account`. The run's
issue and its step issues are made by that account and assigned to it, and it posts their
comments. Azure Boards act with the account of a repository you connected in that project.

<a id="the-trackers-privacy-guard"></a>

**The privacy guard.** A run is never tracked where more people can read it than can read each
repository it works in, nor on another host than a repository's unless you mapped that
repository to that tracker. Who can read is GitHub's visibility of the tracker's repository and
of each repository (for Azure Boards, the Azure DevOps project's: *organization* counts as
internal): a public tracker is read by more people than an internal one, an internal one by
more than a private one. So a public tracker is refused for a private or internal repository,
and an internal one for a private repository; a private tracker, or the repository's own
issues, pass. A plan's `tracker:`, `project:` or `track:` maps nothing, and the profile's
tracker link has no exception. It holds for every plan kind, and for all a run writes: its
issue, its step issues and their comments, its plan record, and the issues its plan names for
its steps (`issue=owner/repo#N`). So do the [performance fixes](commands.md#performance-tests-perf) you
file from a run once it ended: they go where the run is tracked, and the guard reads who can
read again first, refusing them with the error and fixes it would refuse the run with. The
repository of each issue a step works on, and of the run's own issue (`track:`), counts as one the
run works in, even when no step's folder is in it (#4430): the steps read the issue, and what they
answer goes to the run's issues. So a step on a private repository's issue is refused in a public
tracker, and also beside a step on a public repository's issue, which the run would comment on; so
is a run on a private repository's issue with such a step. A run that resumes, or goes on after a
restart, is checked with the step issues it was given when it started too, wherever its project
has their numbers now.

- **The plan check** says each problem as an error, with its fixes: track the repository in its
  own issues (`proofkin tracker link own --repo <repository>`), map it to a tracker
  (`proofkin tracker link <tracker> --repo <repository>`), or **Don't track this run**, which
  adds `track: off`. In the web UI's composer, plan editor and Develop, the error also offers
  **Change its tracker in Settings**, which opens **Repository trackers**. For example, for a
  plan whose `tracker: alice/tracker` names the profile's host for a repository on a GHE.com
  host:

  ```text
  corp.ghe.com/acme/app is on corp.ghe.com, but this run would be tracked in github.com/alice/tracker on github.com, which the repository isn't mapped to. Track it in its own issues (proofkin tracker link own --repo corp.ghe.com/acme/app), map it to a tracker (proofkin tracker link <tracker> --repo corp.ghe.com/acme/app), or add track: off
  ```

  A plan that names no tracker, for that repository with no mapping of its own, isn't tracked,
  and the check says so with the same fixes:

  ```text
  corp.ghe.com/acme/app is on corp.ghe.com, and the profile's tracker github.com/alice/tracker is on github.com, which tracks only the repositories on its host that have no tracker of their own: this run isn't tracked. Track it in its own issues (proofkin tracker link own --repo corp.ghe.com/acme/app), map it to a tracker (proofkin tracker link <tracker> --repo corp.ghe.com/acme/app), or add track: off
  ```

- **When the run starts**, resumes a stopped run, or goes on after a restart, the guard reads
  who can read the tracker and the repositories again, so a tracker made public after the
  check is refused then. A run it refuses doesn't run: its steps are cancelled by *the
  tracker's privacy guard*, and the feed says *The run was refused: …*. This holds however the
  run starts: from the web UI, the command line, a schedule or a lead session. When who can
  read the tracker can't be read then, the run goes on untracked and says why; when who can
  read a repository can't be read, a tracker that isn't private is refused.
- **A folder whose members are offline.** The repository a work folder is in is the one the
  members that hold it report. When none of them is online (at night, say, or as a run goes on
  after a restart), the guard checks the repository the profile recorded for that folder name:
  among its linked repositories, its digital workers' (which
  [Connect](connect-repository.md) clones a repository on) and the copy Connect reads when
  only your own peers have it. When none of those has it either, the folder's repository is
  unknown, and the run is tracked only in a private tracker: anywhere else it goes on
  untracked, as it starts, resumes or goes on after a restart, and the plan check says so as an
  error, with **Don't track this run**; bringing a member that holds the folder online clears
  it too. A folder an online member shares with no repository is in none, as before.
- **Mapping** a repository to a tracker (`tracker link --repo`, or Settings' **Change**) is
  refused when more people can read the tracker than the repository, when who can read the
  tracker can't be read, or when who can read the repository can't be read and the tracker
  isn't private. `own` and `off` need no check.
- A run that works in no repository keeps the plan check's warning when a task's issues would
  be public (see [A tracker for tasks](#a-tracker-for-tasks)).

**In Settings.** **Settings › GitHub and the tracker** has a card for each part:

- **GitHub**: the profile's GitHub account, the default for linking new repositories on its
  host. A repository connected to no account is reached with it; each repository's own account
  is under Repository accounts.
- **Repository accounts**: your accounts per host (the GitHub CLI's logins, the tokens kept for
  repositories, and the Azure CLI's account), side by side when one host has several, each with
  the repositories mapped to it. Under them, each repository's one account with **Change**,
  which checks the account reaches the repository again, as Connect does, and says why it
  refuses one.
- **Tracker**: the profile's tracker link, which tracks the runs of the repositories on its
  host that have no tracker of their own.
- **Repository trackers**: each tracker with the repositories mapped to it, and each
  repository's tracker with **Change**: its own issues, a shared tracker, Azure Boards or off.
  When the privacy guard refuses a change, the dialog says why, with **Track it in its own
  issues** and **Don't track its runs**.
**GitHub events**: each repository's GitHub event subscription (#2522, #2803): **Listening**
  since the forward printed its ready line, with the events heard, or **Looking** every minute
  instead, with why (including that another agent holds the forward, and that the forward
  isn't ready within 30 seconds), and
  `gh extension install cli/gh-webhook` where gh has no webhook extension.

See [Repository accounts](repository-accounts.md#in-settings) for the cards and their API.

**Tracked work in Azure Boards.** A run can be tracked in an Azure DevOps project's Azure
Boards instead (#1891): set `tracker: ado:organization/project` in the plan, or use
`track: ado:organization/project#N` to work on an existing work item there, or link the
project as a tracker (`proofkin tracker link ado:acme/shop`, with `--for tasks` for task
plans, or **Link** on the **Tracker** card). The run gets a work item of the project's
backlog type (User Story, Product Backlog Item, Issue or Requirement), or of the type the
link names (`--work-item-type`), and each step a Task under it. A Task's state follows its
step: in progress while it runs, closed once it is done with nothing to merge or once the
run's pull request with its work merges, and back to New (To Do, Proposed) if it fails. A pull
request step's pull request is linked to its Task. On Azure Repos, the step links it with the
repository's account once it is open, and again if the link goes missing, so a branch policy
that checks for linked work items (**Check for linked work items**) passes. On GitHub, its
description names the Task as `AB#N`: the link works once the Azure Boards app for GitHub
connects the repository to the project
([Linking pull requests to their Tasks](azure-devops.md#linking-pull-requests-to-their-tasks)).
When the run ends, its work item gets the run's summary, and is resolved if the run passed with
every Task closed. Proofkin makes them with the account of a repository you connected in
that project, which needs Work Items (Read & write) there; without it, the run goes on
untracked. Such a run works on no GitHub issue (`track: #N`, `issue=`), and has no plan
record, labels or GitHub Project board. See [Azure Boards](azure-devops.md#azure-boards).

With `track: ado:organization/project#N`, the run works on that work item as
`track: owner/repo#N` works on an issue, and makes none of its own: it comments on work item N
as the run starts, resumes and ends, puts its Tasks under it, and leaves its state as it is,
since it may hold other work
([A work item you name](azure-devops.md#a-work-item-you-name)).
[Drafting a plan with a model](plans.md#drafting-a-plan-with-a-model) takes such a work item where it
takes an issue: Proofkin reads its title, description, acceptance criteria and discussion with
the same account, which needs only Work Items (Read) for that, and the model gets them as
external content
([Drafting a plan for a work item](azure-devops.md#drafting-a-plan-for-a-work-item)).

If all work folders that report a repository name the same one on your GitHub host and
it's different from the tracking repository, the plan check warns and offers to add
`tracker: owner/repo`. A repository on another host, which the linked tracker doesn't track,
gets the [privacy guard](#the-trackers-privacy-guard)'s error instead. Sign-offs, `@workiq` and team steps, and steps with no named folder
are ignored. The check doesn't suggest a move for `track: off`, a plan that names its
repository (`tracker:`, or `track: owner/repo#N`), or `kind: task`, which may belong in a
private tracker. The fix preserves any existing
step issue references. If the run names an existing issue, the fix says it will track on a
new issue instead. Tracking never moves unless you change the plan: check who can read
that repository before accepting the fix, because the issues will contain the plan's text.

When a run is tracked:

- the run gets an **issue**, and each step a **sub-issue** of it, assigned to the account the
  tracker acts as (your GitHub account, or the account of the tracker's repository on its
  host). A step's issue is *blocked by* the issues of the steps it runs after;
- the plan's `about:` text is the run issue's **About** section (redacted, at most 6,000
  characters), before *What it must prove* and *Steps*, and its first line titles the
  issue unless `track:` gives a title. With `track: #N`, the text reaches that issue in the
  run's plan record (below);
- the run's issue gets one **plan record** comment when the run starts. On the plan's
  card in the web UI, **Issue #N** opens the plan's own issue (the one a step names with
  `issue=`), and that run issue shows apart as **Plan record #N**; a plan without an issue
  of its own shows its run issue as **Issue #N**. The comment is named for
  the plan's ID, the number the web UI gives the plan (its card's *Plan 136*), next to
  the run's ID:

  ```text
  ### 📋 Plan 136 · run `20261205-235915-688d4` · **boss** · started 2026-12-05 23:59:15 UTC · 🏗 running: 0 of 3 steps ended
  Kind: feature · effort: high · tracker: acme/shop · works on #12.
  | Step | Runs on | Provider and model | Effort | Checks | Attempts | Timeout | After and apply | Issue | Status |
  ```

  Each step has a row: the agent and folder (`@worker:app`) or squad (`#reviewers`) it runs
  on, its provider and model, effort, checks (`verify=`), attempts, timeout, the steps it
  runs after or whose work it applies, its issue and its status. After the table come the
  plan's `about:` text, each step's instructions in a collapsed *details*, and the plan's
  text in a collapsed fenced block, so the plan can be read and run again exactly. The
  boss **edits the comment in place** as steps start and end, at most once every 30
  seconds (later changes go into the next edit; the end of the run edits it at once):
  each step's status, when it started and ended, its result (failed with why, or
  skipped), its pull request and merge commit, the runs it resumes (both plan and run
  IDs) and the verdict. While the run is [paused](plans.md#plan-pause), its status says
  *⏸️ paused by **you** since … UTC* instead of *running*, and *paused steps:* names the
  steps paused on their own. A record longer than GitHub's 65,536-character comment limit
  leaves out the steps' instructions, then the plan's text, then the description, and
  says what it left out; the run's record on the boss keeps it all. A step's own issue
  (`issue=#N`, or the sub-issue the run made) gets a short comment when the step starts:
  *▶️ Plan 136 (run `…`) works on this in step `keep` on @worker:app*, linking the record.
  The ✅, 🏁 and 🔁 comments and a pull request step's description name the plan ID too,
  and a resume names both plans (*plan 133 resumes plan 115*). Everything posted is
  redacted like the other comments, with local paths and endpoint IDs taken out as well.
  To keep step instructions and the plan's text off GitHub, run
  `proofkin tracker link acme/shop --plan-details off` (`on` to show them again; `tracker
  link` without the option keeps the setting). The record, the run's issue and the step
  issues then keep the table and the statuses, step issues are titled *Step <id>*,
  and `tracker status` says *plan records: table and statuses only*. A run in a repository
  that isn't linked follows the main tracker's setting;
- with a `kind:` line, the run issue the run makes gets the kind's **issue type** and
  **label**, and each step issue it makes gets the type *Task* and the same label:

  | `kind:` | label | the run issue's type |
  | --- | --- | --- |
  | `bug` | `bug` | Bug |
  | `feature` | `feature` | Feature |
  | `enhancement` | `enhancement` | Feature |
  | `docs` | `documentation` | Task |
  | `task` | `task` | Task |

  They are found by name in the repository, ignoring case, when the run starts. A
  missing label is made (with a colour and a one-line description); a repository without
  issue types, or without that type, gives no type. A label or type that can't be found
  or made leaves the issues without it, and the run's tracking problems say so (*the
  issues have no label `task`: …*). Issues that were there already keep their own type
  and labels: one you name with `track:` or `issue=`, and a step's sub-issue an earlier
  run left. Without `kind:`, the issues get no label or type, and without `about:` the run's issue has no About section;
- a run in a linked tracker repository uses that tracker's **board**, if set, and a run in a
  shared tracker mapped with `--project` that board. A run in another repository uses the main
  tracker's board if set on the same host, and no board otherwise.
  On the board, each item says which agent does it (an `Agent` text field,
  added if the board has none), and its **Status** follows the run: *In progress* while the
  step runs, *In review* while its commit waits for a pull request (or a sign-off waits for
  its person), *Done* once closed. A step that changed no files is closed when it is done;
  a failed or skipped step goes back to *Todo*. Status options are matched by name
  (`Todo`/`Ready`/`Backlog`, `In progress`/`Doing`, `In review`/`Review`, `Done`, with or
  without emoji); without a review column, work waiting for review stays in progress;
- results and failures are **commented** on the issues with their signed evidence (signer,
  checks, commit and branch), and the run's issue gets the run's verdict and claims. What a
  step that may hold Microsoft 365 content ended with stays off GitHub (a `workiq=` or
  `@workiq` step, one with `mcp=workiq` or a Microsoft 365 knowledge topic, one whose
  evidence names labels, and the steps after them): its comment says it is in the run's
  record instead. So does why a pull request step failed when the model that made its branch
  again [couldn't do its work](plans.md#step-answers) (#4569). The step's or model's words in
  these comments, and in a pull request step's
  description, have remote images and HTML comments removed, and Proofkin's own text around
  them (run and evidence links, signature, check marks) is left as it is ([Markdown Proofkin
  posts](security-model.md)). A sign-off's note, its approver's own words, is posted as written. A plan
  imported from a Microsoft 365 document quotes it in its claims and steps, so it says
  `track: off` ([Spec Kit and OpenSpec](specs-and-design.md#spec-kit-and-openspec));
- each step's task carries its issue (and those of the steps whose work it applies; a pull
  request step's carries those of the work it opens too). The worker's commit references
  them (`Refs: acme/shop#15` trailers), `repo branches` and the
  web UI show them, and a pull request from the branch **closes** them, every one a step of
  the plan names with `issue=` (`Closes #15` in
  its own repository or `Closes acme/shop#15` in another), when the pull request is on that
  issue's host: on another host, `acme/shop#15` would be another issue, so neither the commit
  nor the pull request names it there (#4430). The title of an issue in a repository that isn't
  public titles commits and pull requests in that repository only. GitHub links the pull request
  to the issues and closes them when it merges. The run's
  issue waits *In review* until then (or, if it has other open sub-issues, where it was)
  and is closed once all its sub-issues are (checked every 10 minutes by a running
  agent, or now with `tracker sync`), if a run made it: an issue you named with
  `track: #N` or `track: owner/repo#N` goes back where it was and stays open (from *Done*
  it goes to *Todo* instead, as the board's workflow would close it). *In progress* on the
  board means a plan works on the issue now (#2813): the status it had when the plan
  started is kept with the run, so a restart doesn't lose it, and once the plan ends with the
  issue open and no other running plan on this agent works on it, the issue goes back to
  that status (*Todo*/*Ready* if it had none, or was *In progress* already), its `Agent`
  field is cleared, and one comment says what merged and what is left: the claims not
  proven and the steps that didn't end done. While another plan still works on it, it stays
  *In progress*. When a run that
  passed ends and its pull request steps' pull requests merged, it closes as completed its
  own step issues they left open, each with a comment naming the pull request, so its issue
  doesn't wait for them (#1695): one a pull request missed, or one its saved state lost,
  which it finds by its step's marker among the run issue's sub-issues. This includes work
  joined through `apply=` on different members and done steps with no pull request of their
  own. Failed steps, reopened issues and issues another run still works on stay open. The
  [feed and evidence report](troubleshooting.md#a-tracked-runs-step-issues) explain skipped
  or failed closes (#3611). Each tracker check retries outstanding closes from these
  runs for up to 7 days, checking step issues first, even when their run issue is already
  closed. It
  also closes as not planned the step issues still open that earlier ended runs made when
  they didn't pass, such as failed tries at a fix, each with a comment naming the plan that
  did the work, so their run issues can close too (#2813; a running plan's, a run's it
  resumes and those a person made stay). It does so per issue (#2975): a step issue closes
  only once the issue it was made for (the run's `track: #N`, or every issue the run worked on
  when it made its own issue) was closed as completed by a later plan whose pull requests
  merged. A plan that passes but leaves its issue open supersedes nothing, and a run that made
  its own issue for #10 and #20 keeps its step issues after a later plan finishes #10, until
  #20 is finished too. The
  **Tracker** card lists run issues waiting for sub-issues under *Left open until their
  sub-issues close*: how many are closed, and the open ones with the pull request that
  will close them, or *no pull request yet*. Runs outside the linked trackers are listed
  with their repository and settled by the same checks. The card opens at once with what the
  trackers said when last read (for up to 30 seconds), and reads them again in the
  background: it shows **Reading the trackers…** until the first read ends, and loads again
  by itself when what it reads changes. Linking, unlinking, **Check now** and a settled run
  read them again at once. `GET /api/tracker` says when they were last read (`state_at_ms`)
  and whether a read runs now (`state_refreshing`) (#3180).
  **Check now** (`tracker sync`) closes what can be closed at once and says what is still
  open; `tracker status` prints the same list. The first `tracker sync` (or **Check now**)
  after upgrading to the release that fixes #2813 also cleans up once what earlier releases
  left: it closes as not planned the open step issues of ended runs a later plan superseded,
  and takes every open issue left *In progress* on the board that no running plan on this
  agent works on back to the status it had before its last plan (*Ready* if that isn't
  known), clearing its `Agent` field and, when its last plan is known, saying what it merged
  and left. Closed issues, a running plan's issues and an issue none of this agent's runs
  worked on whose `Agent` names someone (another agent's plan may run on it) stay as they
  are. It is recorded in
  the profile's `tracker-cleanups.json` once it ran with no problem; after a problem, the
  next sync tries again.
- **a run that ended without finishing** (cancelled or failed) leaves its run issue and its
  unfinished steps' issues open, back to do, so the run can be resumed. That holds while an
  issue it worked on, the one `track: #N` names or one a step names with `issue=#N`, is open.
  Once all of them are closed (#4674), by anyone and for any reason, nobody will do what the
  run left, and the agent closes as not planned the issues the run itself created, its own run
  issue if it made one and its step issues, and moves them to *Done* on the board when they are
  on it. It holds in either order: the issue closed before the run was cancelled, or long
  after, as each tracker check looks again.
  - One comment on the run's issue says why and names the closed issue and the issues it
    closed (*Plan 136 … ended without finishing, and the issue it worked on, #10, is closed, so
    what it left won't be done. The issues it made for that are closed as not planned: #11,
    #12.*).
  - A run that is being resumed, or waits to be, by itself or as you queued it, is left alone,
    and so is an issue another plan running in the agent works on, or an ended one that didn't
    finish named as its work. A step issue a later run took over waits for that run's issues to
    close too.
  - Only issues the run itself created close. An issue a person opened, the `track: #N` issue
    and one a step works on with `issue=#N` never do. A run with no issue of its own, one whose
    plan named no issue and one saved before the release with #4674 keep their issues open.
  - Resuming the run afterwards reopens its run issue at once and each step's issue as the
    step runs again, as a resume does without this. The end of the resumed run decides
    again.

  [A stopped run whose issue is closed](troubleshooting.md#a-stopped-run-whose-issue-is-closed)
  has the details. A run tracked in Azure Boards follows the same rule for its Tasks, with
  differences ([Closing what a stopped run left](azure-devops.md#closing-what-a-stopped-run-left)).
- **new issues go on the board** by themselves: each time the tracker looks (every 10
  minutes in a running agent, and **Check now** or `tracker sync`), the open issues filed in
  its repository since the last look go on its board as *Todo* (or *Ready*), including those
  filed outside Proofkin, with `gh issue create` or on GitHub, so planning from the board
  doesn't miss them. Issues on the board already keep their place and status, and closed
  issues and pull requests are left out. The first look after linking only notes the newest
  issue, so older issues stay where they are (**Add existing issues** puts them on the
  board). An issue filed in the last 5 minutes waits for the next look, and one GitHub
  wouldn't add is tried again then. `tracker sync` and the agent's feed name the issues it
  added. `proofkin tracker link acme/shop --new-issues label:triaged` adds only issues with
  that label (whatever its case) when they're filed, `--new-issues off` adds none, and
  `--new-issues all` adds every one again; `tracker link` without the option keeps the
  setting, and `tracker status` shows it.

```powershell
proofkin github login --gh-user alice --profile boss
proofkin github grant project --profile boss   # once: the board needs the project scope (or Grant access on the Tracker card)
proofkin tracker link acme/shop --project https://github.com/users/alice/projects/4 --profile boss
proofkin tracker status --profile boss   # the board's statuses, or why it isn't updated
proofkin tracker items --profile boss    # what is on the board, by status, with agents and pull requests
proofkin tracker add --open --closed --profile boss   # put the repository's existing issues and pull requests on the board
proofkin tracker sync --profile boss     # close run issues whose pull requests have all merged and what stopped runs left of closed work, put new issues on the board
```

<a id="a-tracker-for-tasks"></a>

**A tracker for tasks.** To keep personal or business work out of a code repository,
link a separate, private repository for `kind: task` plans:

```powershell
proofkin tracker link acme/private-work --project https://github.com/users/alice/projects/5 --for tasks --profile boss
proofkin tracker status --for tasks --profile boss
```

`tracker items`, `tracker add` and `tracker unlink` also take `--for tasks`.
Without that option they use the main tracker. The web UI's **Tracker** card shows both;
use **Link** or **Change** to set **Repository for tasks** and its optional board, and
**Stop tracking tasks** to unlink just that one. `tracker sync` and the agent's periodic
check settle both trackers. On a github.com repository, the agent's
[event subscription](github-events.md) wakes the tracker and the steps that name an
issue when someone comments on a plan's issue (`issue_comment`), so they read its comments
again at once; the periodic check is then only the safety net, every 5 to 10 minutes while the
agent listens and every 60 s while it doesn't. The comment's text is never kept from the event.

Unless the plan names a repository, a `kind: task` plan uses the tasks tracker when
linked, otherwise the main tracker. Other plans default to the main tracker. The plan
check warns but doesn't stop a task plan that works in no repository and is tracked in a
public repository. Name a private
repository with `tracker: owner/repo`, link one for tasks, or add `track: off`. A plan that
works in a repository is held to the [privacy guard](#the-trackers-privacy-guard) instead,
whatever its kind.
A restarted or resumed run keeps the issues in its original repository even if that
repository isn't linked.

In plan text, `track:` says what the run works on, and `issue=` what a step works on.
For a plan that does one issue's work, put `issue=#N` on the step that does the work.
A plan that does several issues puts `issue=` on the step that does each one: its pull
request closes every issue its steps name, not only the first.
The step gets the issue's title, body and the comments people wrote on it, and its pull
request closes the issue on merge. For a plan that does several issues, put each one's
`issue=` on the step that does it: the pull request that holds their work closes every one,
including the issues of the steps a fan-in (`apply=a,b`) joins, whichever member did them,
and on an untracked run too (`#N` is then in the plan's `tracker:`, else in the folder's
repository) (#2561). Each other step whose text names that issue (`#N`,
`owner/repo#N` or its address) gets them too. A comment a person adds to the issue while
the run runs reaches the tasks sent from then on: the run's tracking reads the issue's
comments again as soon as the repository's GitHub event subscription hears the comment, and
each time that subscription connects again (#2522). Don't tell a step to run `gh issue view` or
any other command that needs the network: its sandbox can't run them.
Use `track:` to name its parent if it has one; otherwise leave `track:` out for a new run
issue. `track: #N` is for an issue whose work is split into sub-issues: a run leaves the
named issue open.

Bare issue numbers refer to the repository that run uses. If you have no linked tracker,
add `tracker: owner/repo` to use bare numbers. For example:

```text
tracker: acme/shop
track: #12
claim: C-1 Customers can export orders as CSV
api @alice:shop verify=test claims=C-1 issue=acme/reports#15 Add the CSV export endpoint
ui after api @alice:shop apply=api verify=test claims=C-1 Add an Export button to the orders page
signoff after ui approve @me claims=C-1 Try the export and approve it
```

Here the run works on `acme/shop#12` (reopened if closed). `track: acme/shop#12` alone
means the same thing: if both lines are present, their repositories must match. A
`track: <title>` line makes an issue with that title, and `track: off` leaves the run
untracked. Without a `track:` line, a tracked run gets a new issue named after its
`about:` summary, else its first claim.

Step `api` works on `acme/reports#15`, which is linked as a sub-issue of `acme/shop#12`
where GitHub allows it (for example, in repositories with the same owner). If GitHub
refuses the link, the run reports a tracking problem, but the step still works on the
issue and its commits and pull request reference it. Steps `ui` and `signoff` get new
sub-issues in `acme/shop`. No step may name the run's own issue, whether written as
`issue=#12` or `issue=acme/shop#12`. A later run with
`track: #12` takes up its steps' open sub-issues again: it gives each its step's title and
text (the earlier run's stay in the issue's history) and comments that it took the issue
over. Proofkin closes the run issue only if it made that issue (`track: <title>` or no
`track:` line). An issue you name with `track: #12`, such as an epic or a bucket of
findings, may hold other work. When the run passes, Proofkin explains why it leaves
the issue open and puts it back where it was on the board, or in *Todo* if that was
*Done*: the board's workflow would close an open issue set to *Done*.
GitHub lets an issue have at most 100 sub-issues. When the issue a run is tracked on has
that many, the run **continues it** in another issue: the one a comment on it names with
the marker `<!-- proofkin:continued-in #M -->` (written by the tracker's account, or by
someone who can push to the repository), and that one's in turn while it is full too.
If there is none, the run makes one, titled *<title> (continued)*, with the full issue's
labels, issue type and board status, and the text *Continues #12, which has GitHub's
maximum of 100 sub-issues.*, and comments on #12 that it is *Continued in #M*. The run's
new sub-issues go under that issue and the run is tracked there; the feed says *Tracking
the run on GitHub: issue #M, which continues #12 (full), …*. A later run with
`track: #12` finds the continuation before it makes any issue. Like #12, it stays open
when a run passes. GitHub may make the step issue that fills #12 and still answer that
#12 is full, or make the ones after it without a parent (#1774). So before the run makes a
refused step issue again under the continuation, it looks for it among the sub-issues of
#12 and of each issue continuing it, as it does when GitHub doesn't answer (below). An
issue GitHub made without a parent is linked under the continuation, not made again, so no
step gets two issues. An issue GitHub refuses to make is left out, and the run's tracking
problems say why (*step ui has no issue: GitHub refused it: …*).
In the web UI the **Tracker** card links and shows the
tracker, and **Board items** lists what is open by status, and says how many items are
open. It opens at once with the list it read last, which the agent keeps for each
repository and board, and says when that list was read (*Updated 3 minutes ago ·
refreshing…*, the time in its tooltip). The agent refreshes the list in the background,
reading only the items changed since its last read: when you open the dialog and the list
is older than its refresh interval, on a timer while someone has looked at it in the last 10
minutes (every minute while the repository's GitHub event subscription is down, every 5 to 10
minutes while it is up), soon after GitHub says an issue of the repository changed, and a few
seconds after Proofkin files, plans or closes an issue or changes one on the board. A refresh
never holds up the dialog: it shows the list it has, then swaps in the new one when it
arrives, keeping your place. Every 30 minutes, and each time the event subscription connects
again, a refresh reads every item again, as a read of changed items can't see removed ones,
and changes made outside this agent show up with the timer or the event. The first time,
with no list kept, it shows items as each
page of 100 arrives (*more items coming…*). The dialog and the page behind it never go
blank while it loads, and an error shows above the list, which stays. It reads closed
sub-issues from GitHub only while **Show closed sub-issues** is on, and one level of
sub-issues at first: an item's deeper tree is read when you open it, or click *Show N more
sub-issues*, and **Plan it** reads the whole tree before it plans. Each item is a row: its
number and title (whole: a long title wraps between its words, never inside a name with a
hyphen), its facts set apart with *·* (*16 of 26 closed* with a small progress bar, its
agent, assignees and what it still needs; for an issue a plan's run works on, how far that
run is: *0 of 8 closed · plan 1396: 6 of 8 steps done*), its labels, and its actions.
Labels show as chips after the facts: priority (`P0` to `P4`), then severity (`Sev1` to
`Sev4`), then kind (`bug`, `enhancement`, `documentation`), then the rest as GitHub lists
them; a screen reader hears what each is (*priority P1*, *label dogfood*). Each group lists
its items by priority (`P0` first, none last), then severity, then kind, then the oldest
first (by when each was opened, then by number). **Suggest next** asks the profile's model which *Ready* items to plan next and where:
up to 3, each with why now and a target (the squad or peer from the plan conventions, the
effort and items to plan together), read from the items' labels, needs, age and title, the
plans running and the files they change, recent failed runs and the plan conventions. It
never drafts or submits: each suggestion's **Draft with a model…** opens filled in with the
item and target, and the answer is untrusted text, shown inert. Scripts use
`POST /api/tracker/suggest`, `GET /api/tracker/suggest` and `POST /api/tracker/close`; see
[docs/board-items.md](board-items.md). Facts and labels that don't fit beside the title
wrap onto lines of their own under it, where the title starts, and
none is cut. An item in another item's tree shows only there; one whose parent isn't listed
says *part of #N*, with a link. Its tree opens
and closes under it with the arrow before it, and starts closed when it has more than 5
open sub-issues. The tree holds its open sub-issues and theirs, three levels down, as
indented lists, in the order their needs set (what is needed first, else in the order of
items above, by priority, severity, kind and age), each with its labels; a
closed one shows only where an open one sits under it, dimmed, and the
tree says how many closed sub-issues it hides (*3 closed sub-issues hidden*). **Show closed
sub-issues** shows them all, and the page remembers it. Each sub-issue links to GitHub (in
a new tab) with its status on the board (else *open* or *closed*), what it still
needs, when it is on the board too (*needs #836*; needs already met are left out), and the
plan that works on it, set apart with *·* (*Ready · needs #1849 · plan 1166 works on it*). Items
still open with every sub-issue done go in a last group, **All sub-issues done (N)**,
closed at first, so you can see what to close: each has **Close…** in place of **Plan it**,
which asks first, then closes the issue on GitHub and reads the list again; a refusal, such
as a sub-issue still open, shows in its row; a sub-issue in a tree whose own sub-issues are
all done has **Close…** in place of its **Plan…** menu too. An item whose open sub-issues plans already
cover says which (*Plan 1166 covers all its open sub-issues: nothing is left to plan.*).
**Filter** keeps the items and open
sub-issues whose number, title or label has what you type (*P1*, *bug*), at once, from the
items shown, and the groups' counts follow it. The
tracker reads every open sub-issue of an issue, past the first 50, up to GitHub's 100.
The tree says how many open sub-issues it doesn't show, and the item's
own line what it still needs. Tab walks the tree in order, and screen readers hear each list's
level; text and dimmed titles use the theme's colors, AA in both themes, as
[docs/ux-guidelines.md](ux-guidelines.md) asks. **Plan it** and **Draft with a
model…** are on the item's own line, and each open sub-issue has its own **Plan…** menu
button with both, named for it (*Plan #838*) and reached by Tab after its link. They plan
just that issue's open tree and what it needs. **Plan it** starts a plan on an
item, of the kind its labels say (`bug`, `feature`, `enhancement`, `documentation` or
`task`). With open sub-issues, the run is tracked on the item. It gets a step for each open
issue at the bottom of the item's open sub-issue tree, each with `issue=` on `#any:<folder>`
(the first folder a worker shares with you, else `#any`), then applies that folder's plan
conventions (below). An issue with open sub-issues is worked through them, and closed issues are left out with everything under them.
Otherwise the step names the item with `issue=#N`, and `track:` names its parent if it has
one. A step runs `after` the steps for the issues it needs, or that an issue above it
needs (see *What an item holds and needs* below). Needing an issue with open sub-issues
waits for all of them. Steps that need nothing of each other run in parallel. The plan
starts with a comment that gives its waves and any needs outside the plan that are still
open:

```text
// 3 waves: #836, #837 → #838 → #839, #840
// Still open outside the plan: #12, needed by #838
```

What its issues need must not go round in a cycle. **Plan it** refuses one, naming its
issues (*#836 needs #837 and #837 needs #836*), in the item's row. It reads three levels of
sub-issues and makes at most 20 steps, the ones that run first. The comment says what it
left out. **Plan it** keeps the plan in the item's repository even for a task plan.
Then **Plan it** applies the [plan conventions](plan-conventions.md) of each step's
folder, as the drafter does (#2890): the steps move to the conventions' squad
(`#devboxes:app`), model steps get their `verify=` checks, the plan gets their `checks:` line,
and where they ship work through pull requests (`checks: ci` or `pr_labels:`) it ends with one
`ship after … pr #devboxes:app labels=… <title>` step. A folder without conventions keeps
the plan above ([docs/board-items.md](board-items.md#plan-it-and-the-plan-conventions)).
Its button stays busy (it ignores another click) while the agent applies them, and the toast
still asks you to check who does each step and how it is checked, with any notes after it,
such as a squad the conventions name that the profile doesn't have.
**Draft with a model…** has your profile's model draft the plan from the issue's text. It
also gets the item's tree and needs as **Plan it** reads them, with what **Plan it** would
make of them, as external content of at most 12,000 characters (**Plan › From an
issue…** opens the same list). The cycle message is plain text in an alert in the item's
row, and the buttons are labelled and reachable from the keyboard, as in
[docs/ux-guidelines.md](ux-guidelines.md).
An issue is planned with its sub-issues only when they are one piece of work: it has one
open sub-issue, or they all need one another, directly or through each other. Otherwise it
has no **Plan it**, and its line says why (*Its 3 open sub-issues are separate pieces of
work: plan each one.*). Sub-issues that need one another show next to each other as a group
with one **Plan it**, which plans just them. Work a plan has isn't planned again: an issue
a running or waiting plan works on (a step has `issue=#N`) and a step issue a run made
(*Pull request: …*, *Sign-off: …*) have no **Plan it**. Each says which plan has it
(*plan 443 works on it*), with a link to that plan's card in Tasks, and a parent's plan
leaves it out and says so in its comment. An issue whose plan failed or was cancelled can
be planned again, and says so (*plan 408 failed on it*).
**Suggest next**, above the list, asks your profile's model which Ready items to plan next,
and where (`POST /api/tracker/suggest`). While it waits the button says *Suggesting…* and
can't be pressed again. The last suggestions stay visible with their age and *updating…*
until the page reads the result with `GET`. It shows up to 3 suggestions,
best first, each marked *Model's suggestion N*, with its item and short bullets: why now,
and its target (where it should run, its effort and the items to plan with it). An error
or an empty answer says so. The model's words are shown as text, never as links, markup or
images, with hidden characters shown as markers
([docs/trust.md](trust.md#showing-and-posting)). Each suggestion's **Draft with a
model…** opens Describe on its item, with *What should the plan do?* filled in from its
target (*Plan #2780 together with #2781, on #web, as medium effort.*), built only from
issue numbers, a `#squad`, `#any:folder` or `@peer`, and `low`, `medium` or `high`. It
drafts and sends nothing: you check it and press **Draft plan**.
**Add existing issues** puts the
repository's issues and pull requests on the board, with a status from their state (open
issues to do, open pull requests in review, closed and merged ones done; statuses already
set stay). You choose what to add: the open issues not on the board (the default), issues
by number (*2804, 2805*, up to 100), or everything, open and closed. The dialog counts what
that adds before adding anything (*Adds 7 items: 7 open issues to Todo. 3 are on the board
already.*). The agent then adds them, 20 at a time: the Tracker card shows how far it is
(*Added 182 of 410…*) with **Stop adding**, which stops before the next 20, and it keeps
going if you leave or reload the page. Once it ends, the card and the feed say what it did
(*Added 410 items: 7 open issues to Todo, 403 closed ones to Done.*), and the card keeps
that until the next add or the agent restarts. One add runs at a time
(`/api/tracker/add`: POST starts one, GET says how far it is, DELETE stops it;
`/api/tracker/add/preview` counts). `tracker add` adds in a terminal: issue numbers
(`tracker add 2804 2805`), `--open` or `--closed`. Tracked steps link their issue, and a plan its
run's. Issues filed later go on the board by themselves at each look (see *new issues go on
the board* above).

**What an item holds and needs.** `tracker items` and the web UI's list of board items
(`GET /api/tracker/items`) read, for each issue, its sub-issues three levels down (number,
title, state, status on the board when it is on it, and repository when it isn't the
tracker's) and the issues it needs done first. Those are GitHub's *blocked by*
relationship, then each issue that a line saying `Needs #N` names in the issue's text
(`Needs owner/repo#N` for another repository; `needs`, `Needs:` and lists such as
`Needs #3, #4 and acme/lib#5` count, code doesn't). Needs that are not on the board are
looked up for their title and state. `tracker items` shows them as *needs #4, acme/lib#5*.
To keep GitHub's rate limit, it reads 50 sub-issues of an issue, then the next pages only
while the issue has open sub-issues not yet read, keeping just the open ones, so every
open sub-issue is listed; the rest are counted. It
reads the sub-issues of at most 200 issues at each level, and lists at most 20 needs per
item (100 looked up in all). Where GitHub has no *blocked by* relationship (an older GitHub
Enterprise Server), needs come only from `Needs #N` lines, and the list says so once.
The web UI's list asks for less: open items first, a page at a time, only those changed
since its last read when it refreshes, one level of sub-issues, and closed ones only while
**Show closed sub-issues** is on. It reads an item's deeper tree when you open it
(`GET /api/tracker/items/tree`).

**What to plan next, and closing done items** (#2812). `POST /api/tracker/suggest` asks your
profile's model which of the board's Ready items to plan next and where. A Ready item is an
open issue whose board status is *Ready*; without a board, every open issue counts. Items
whose sub-issues are all done are left out, and so are issues a running plan or step works
on or an open pull request closes. The model gets up to 40 Ready items, in Board items'
order (by priority, severity and kind, then oldest first), with their labels, needs and age,
the plans running here with
the files they change, the runs that failed in the last 14 days, your squads, and the linked
repositories' plan conventions. All of it goes to the model as external content. Its answer
is checked before you see it. At most 3 suggestions are kept, best first, and each names a
Ready item, which is never repeated, with its title taken from the board. Each keeps at most
4 one-line plain-text reasons, with markup, links and @mentions removed and secrets
redacted. The `where` field is a `#squad`, `#squad:folder` or `@peer`, or null. The `effort`
field is `low`, `medium` or `high`, or null. `together` lists at most 3 other Ready items to
plan with it, each `{item, title}`, with `repo` (as a suggestion has) for an issue outside
the tracker's repository. The answer says `"untrusted": true`, and the endpoint drafts, starts and
changes nothing. With no Ready items, it answers an empty list without calling the model.
The POST returns the last good answer immediately and starts or joins a refresh.
Poll `GET /api/tracker/suggest` until `state_refreshing` is false. An answer that isn't
JSON is asked for again; if the last try fails, `error` says why alongside the last good
answer and its `state_at_ms`. See [Board items](board-items.md#api).
`POST /api/tracker/close` with `{"number": N}` (and `"repo"` for another tracker
repository) closes an item from **All sub-issues done**: it comments, closes the issue as
completed and sets its board item to Done. It answers 409 while one of the item's sub-issues
is still open (*still has 1 of its 2 sub-issues open*), when the issue has no sub-issues, or
when it is closed already.

GitHub sometimes answers a batch of board adds with an error after carrying out some or
all of them (an HTTP 502), and a board whose **Auto-add sub-issues** workflow is on puts
a run's sub-issues on it by itself, so adding them again says "Content already exists in
this project". So an add that fails is looked up on the board before it counts as a
problem, and what is still missing is added again, five to a request. Queries (never
changes) that GitHub answers with a 502, 503 or 504 are asked again, twice at most.
A secondary rate limit (*was submitted too quickly*, or a 403 or 429 about one) is no
server error, so a query GitHub refuses for one isn't asked again. The issues GitHub
refused for one, and those of a batch it left unanswered beside the refusal, aren't sent
again at once: a run's step issues are made once GitHub allows it (see below), and an issue
filed for a lead session says so and how long GitHub asked to wait (*GitHub made no issue:
was submitted too quickly (a secondary rate limit; GitHub asked to wait 1 minute)*).

What tracking creates on GitHub is spaced across plans: issues, sub-issue and *blocked by*
links, comments (the plan record among them) and labels. GitHub refuses content an account
creates faster than about 80 a minute or 500 an hour, so the plans an agent runs with one
GitHub account share one pacer. Each request that creates content waits its turn: 750 ms
after the request before it for each issue, link or comment that one created, and no more
than 80 in a minute or 500 in an hour, so plans submitted together make their issues over a
minute or two rather than at once. When GitHub answers with a secondary rate limit, nothing
more is created until the time it asked to wait, or for a minute when it didn't say (twice
as long each time in a row, up to 15 minutes). Reads, and changes such as statuses, board
items and assignees, aren't paced.

A run's steps don't wait for their issues. When a run starts, the step issues the pacer
would hold back, or GitHub refuses for a secondary rate limit, and whatever else the pacer
would hold back (its plan record, links) are left for later, and the run's tracking problems
say so once: *GitHub's limit for creating issues was reached; 3 step issues will be created
when it allows*. Once GitHub allows it, the tracker makes them in the background under the
run's issue, using an open sub-issue that has the step's marker instead of making another
when one turned up meanwhile, so none is made twice, and a batch GitHub refuses again waits
again rather than going without its assignees. Each issue made late is linked like the
others and follows its step from where it is, even when the step has ended. The tasks of the
steps sent once it is made carry it, as they carry those made at the start, so their commits
reference it. A pull request step's task carries its own issue and those of the work it opens,
so the pull request closes it even when that work's task went before it was made (#1695). The
web UI keeps it with the run for a restart as it is made, with the steps whose issues are
still to make: a run that
[goes on after a restart](plans.md#plan-resume) takes it up, and makes the others. When the run
ends, what still waits gets a minute more at most; then the problems name the steps that
have no issue (*steps api and ui have no issue: GitHub's limit for creating issues didn't
allow them before the run ended*).

When GitHub answers and refuses the issues a tracked run makes for their assignee, label or
type, they are made at once without it: without your account as assignee, or without their
label and type (GitHub refusing either one drops both). A refused label and type are in the
run's problems, with GitHub's reason (*the issues have no label `task` or type: GitHub
refused them: …*); an issue GitHub won't assign to your account is made unassigned, and the
problems don't say so. A step issue GitHub refuses for anything else is left out (*step ui
has no issue: GitHub refused it: …*).

A request GitHub doesn't answer isn't a refusal (#1658): the GitHub CLI can't reach GitHub
(a TLS handshake timeout), no answer comes within a minute, or GitHub fails the whole
request (an HTTP 502, *Something went wrong while executing your query*) without saying
what it made, or answers an issue with no more than that. GitHub may have made some of the
issues all the same, so they aren't asked for again without their assignee, label or type.
The run looks for the step issues it made (each has the step's marker and names the run)
among the sub-issues of the issues it asked for them under: its issue, and the one
continuing it once it was full. It takes them as those steps' issues and makes only the
missing ones, with the assignee, label and type they would have had, so no step gets two
issues. When GitHub doesn't answer that look or those issues either, or the pacer holds them
back, they wait like the ones above: once the pacer lets them, and at least a minute later
when GitHub didn't answer, the run looks for them again before it makes them. Only then do
the run's problems mention it (*GitHub didn't answer while making the steps' issues (the
GitHub CLI failed: …); 2 step issues will be created later*, then *were created later*),
and they name the steps still without an issue when the run ends, as above.

Without the `project` scope tracking keeps to the issues (the `repo` scope is enough) and
says how to grant it. Tracking never fails or holds up a plan: it runs beside it, and what
goes wrong is reported with the run. The issues get the steps' own words and results
(redacted, and cut to a few thousand characters), so track private work in a private
repository.

GitHub's own tools work with the same issues and boards. The GitHub CLI has
`gh project item-list|item-add|item-edit|field-list` (`item-edit --url <issue> --field
Status --value Done`) and `gh issue create|edit` with `--parent`, `--add-sub-issue`,
`--blocked-by` and `--add-assignee`. The
[GitHub MCP server](https://github.com/github/github-mcp-server)'s `projects` toolset
(`projects_list`, `projects_get`, `projects_write`) and `issues` toolset (`issue_read`,
`issue_write`, `sub_issue_write`) give a model the same, for example as a folder's MCP
server for agents that plan or triage work:

```powershell
proofkin mcp add shop github --url https://api.githubcopilot.com/mcp/x/projects `
  --header "Authorization=Bearer <token with the project scope>" --description "GitHub Projects" --profile alice
```

**[Automatic release settings](releases.md).** `proofkin release auto --repo shop --profile boss`
shows the settings for a linked github.com repository (folder name or `owner/repo`).
Add `--json` for JSON. Releases are **off by default**. Use `on` or `off` to change
the switch, or `show` for a read-only command. Changing the trigger or workflows alone
leaves the switch as it was. The running boss with the web UI checks enabled repositories
in the background; the command itself doesn't start a plan. Automatic releases and
`release publish` refuse the protected repository `mcbelton/proofkin` until the boss's owner
[allows its releases](releases.md#releasing-a-protected-repository) with
`on --allow-protected` or in the web UI.

```powershell
proofkin release auto --after 5 --workflow ci --workflow "Windows CI" --repo shop --profile boss
proofkin release auto on --repo shop --profile boss
proofkin release auto off --repo shop --profile boss
```

Choose one trigger: `--after N` merged items (N must be positive), `--after-set`
when a set finishes (the default), `--urgent` within about five minutes of a P0 or P1 item's merge, or
`--schedule "weekdays 08:30"` using the boss's local plan schedule syntax.
By default, the required workflows are those the default branch's protection rules
require. Repeat `--workflow NAME` to replace the list, or use `--branch-protection`
to go back to following those rules. Turning releases off keeps both choices.

The boss counts distinct pull requests merged into the default branch since the latest
published release, as `release notes` does. A P0 or P1 label on the pull request or
an issue it closed counts as urgent. A **completed set** means a closed GitHub milestone
on one of those pull requests or issues. A schedule waits for its next occurrence and
skips an empty batch.

The boss increments the patch number of the published `vX.Y.Z`, redrafts the last
merged version bump for this repository (or drafts one if there is none), and starts
the plan. The three steps are the version edit, its `approve @me` sign-off and the
pull request. Only a signed change of the two matching package version lines in
`Cargo.toml` and `Cargo.lock` qualifies for automatic sign-off. A refusal waits for
you. Turning the flow off stops polling and automatic sign-off, not a running plan.
To give up a bump, stop its plan or close its pull request, then turn the flow off and on
once it is held.

`proofkin release pause --repo shop --profile boss` pauses a release by hand before its
tag, and `proofkin release resume` lets it go on. If the release is paused while a failure
is being fixed, `resume` says what isn't fixed yet and asks first, or takes `--yes`. See
[Pausing a release](releases.md#pausing-a-release).

If a check fails on the bump's pull request, the boss re-runs its failed jobs once, then pauses
the release while Fix main first fixes the default branch. While the bump is about to merge,
the repository's other pull requests wait. See
[When the bump's checks fail](releases.md#when-the-bumps-checks-fail).

After the merge, the boss waits for the required GitHub Actions workflows on the
**merge commit**. If one fails, the boss repairs it the same way, then goes on with the
default branch's newest commit that still has the version and passes every required check. See
[The checks on the merge commit](releases.md#the-checks-on-the-merge-commit). A missing run
waits up to 90 minutes, then holds the release; unreadable or empty branch requirements
hold it until you fix access or choose workflows. Skipped and neutral checks pass branch
protection, but not a workflow you named: its latest attempt on that commit must succeed.
`release auto` shows the release's stage and
[the named workflows it still waits for](releases.md#the-checks-on-the-merge-commit).

When the release is **ready**, the boss refreshes `release notes` through the bump,
including pull requests merged while the plan ran. If you
[prepared notes for that version](releases.md#preparing-the-notes), it uses those, then lists
the pull requests they don't name. It uses the same CI, UX and tag
checks as `release publish` below, tagging the bump's merge commit, or the one chosen after
a fix, even if the branch has moved on. It never moves or adopts an existing tag.

**Publish and verify.** The automatic flow expects Proofkin's release layout. It waits
up to 90 minutes for the tag's workflows, including `release.yml`. It requires both
installers, the Windows, Linux and macOS builds, both Windows symbols archives and
`ATTESTATIONS.jsonl`. Every asset must match `SHA256SUMS`. The boss publishes the
notes, then checks that both Latest and the version-specific `--upgrade` lookup show
that release. It downloads the manifest, attestations and archives without a token
and checks the hashes and build provenance. A missing or wrong asset, checksum or
provenance goes to **Needs you**, and nothing repairs it by itself. The tag stays. Fix the
problem on GitHub, then turn automatic releases off and back on to resume from the
checkpoint. A tag or release edit is made again only if GitHub shows that it never happened.

If the tag's workflow fails, the boss re-runs its failed jobs once, then has it fixed on the
default branch. The fix goes out as the next patch version, and the unfinished release stays an
unpublished draft whose note names that version. If that version's tag fails too, the release
goes to **Needs you**. See
[When the tag's workflow fails](releases.md#when-the-tags-workflow-fails).

**Deploy.** Only a release build of the boss can upgrade itself, and only for the
GitHub repository that built it. When idle it checks its upgrade pin and that its
configured release source has the verified files, installs the exact version and restarts. The running boss must report
that version, or a newer one, and pass its check before the release counts as deployed. If the
version doesn't start or fails its check, the boss goes back to the last one that ran, doesn't
install the failed one again and leaves the fix to a `P0` issue
([more](releases.md#when-the-new-version-doesnt-work)). If the installation itself fails,
finish it manually; the boss won't install twice. Once the version passed its check, the boss
asks the other agents on its machine that allow it to upgrade too, without waiting for them
([more](releases.md#the-other-agents-on-the-machine)). With `proofkin plans upgrade-peers on`,
older peers on other machines that allow the boss to upgrade them follow it when idle, as
described in [Automatic peer upgrades](plans.md). The release flow doesn't change those
permissions.

`GET /api/repos/{name}/release` returns the saved stage (`trigger`, `bump`, `merge`,
`checks`, `ready`, `publish`, `verify`, `deploy`, `restart` or `deployed`),
`entered_ms`, `version`, `plan`, `plan_id`, `run`, `pull_request`,
`commit`, `hold` and `held_ms`, with `waiting` (the named workflows that haven't passed yet,
each with how far it is) while there are some, `setup` while the boss can't sign in to GitHub
and `paused` once the release was paused or repaired, or `null` before setup. `GET /api/state`
includes `releases` summaries for enabled repositories, and for those with an agent still to
upgrade, with [what each says about a pause](releases.md#pausing-from-the-web-api);
`release-flows` events update them. A summary's `agents` is `null` or has the `version` and a
`list` of the machine's other agents, each with its `name`, `state` (`not_asked`, `away`,
`busy`, `on_hold`, `upgrading` or `upgraded`) and `why`.
A restart follows the saved plan, pull request, checks, tag or deployment without
starting over. If a draft was interrupted before it was saved, the boss holds instead
of asking the model again. Turn the flow off and back on to retry that draft.

**Release notes.** `proofkin release notes` lists the pull requests merged into a
repository's default branch since its last release: the latest published release's tag,
or the tag `--since` names (an annotated tag counts from its commit). The repository is
the one `tracker link` set, or the one `--repo` names. A pull request counts when GitHub
merged it after the tag's commit was committed and it isn't that commit's own. Each shows
its title, number and author, and under it the issues it closed with their titles and kind
labels (`feature`, `enhancement`, `bug`, `documentation`, `task`). Pull requests are
grouped by the first of those kinds their issues have (*Features*, *Enhancements*, *Bug
fixes*, *Documentation*, *Tasks*), else under *Other*, in the order they were merged. It
prints Markdown, or JSON with `--json` (`repo`, `branch`, `since`, `since_commit` and
`groups`, each with its `kind`, `title` and `pull_requests`). It reads GitHub with the
profile's GitHub sign-in, as the tracker does, and reads at most the 1,000 most recently
updated merged pull requests, saying so when there are more.

```powershell
proofkin release notes --profile boss                                   # the tracked repository, since its latest release
proofkin release notes --repo acme/shop --since v1.2.0 --profile boss
proofkin release notes --json --profile boss > notes.json
```

`proofkin release notes set`, `show` and `clear` are for the notes you write yourself for an
automatic release: see [Preparing the notes](releases.md#preparing-the-notes).

The built-in `release` playbook turns that list into a release of the tracked repository.
Save the list as knowledge first (the topic `release-changes`, or the one you give as
`--set list=...`); then a peer drafts the notes with the built-in `release-notes` skill: an
intro paragraph, then a section per change titled `Title (#issue, PR #n)` with what users
see and must do, breaking changes and required actions first, nothing internal, and the
version it calls for (a breaking change: major; a feature: minor; fixes only: patch). You
sign off on the notes and the version (approve with a note to pick another), the peer
bumps the version in its clone (`folder`, shared with `--worktrees` and taking pull
request steps) changing only the version lines, its `build` check passing, and opens the
pull request, which the boss merges once its CI passes with `proofkin plans merge auto`
on (else you merge it).

```powershell
proofkin release notes --profile boss | proofkin kb add release-changes - --profile boss
proofkin playbook show release --set peer=alice --set folder=shop > release.plan  # then /plan release.plan in the boss
```

**Publishing a release.** Once the bump's pull request merged with its CI green,
`proofkin release publish vX.Y.Z --notes FILE` publishes the release of the tracked
repository, or of the one `--repo` names, with the profile's GitHub sign-in. It tags the
default branch's head (the bump's merge commit), or the commit `--sha` names, which must
be on the default branch. First it refuses, saying why and tagging nothing, when the tag
already exists or when the default branch's CI isn't green on that commit (GitHub's
combined check status on it isn't a success: no checks ran, or it names the checks that
failed or haven't finished). When that commit has the [UX check](web-ui.md#the-ux-check)
(`.github/workflows/ux.yml`), it also refuses unless the latest ux run on the commit
passed: with no ux run there it says so ("ux has no run on commit …"), and a ux run that
failed or hasn't finished is named with its link. Then it:

1. makes the annotated tag through GitHub's API as your GitHub account, so the tag starts
   the workflows a pushed tag would;
2. waits for them, at most `--wait` minutes (90 by default), printing each change in
   their state, and stops if one doesn't pass;
3. checks every asset of the release they made against the release's `SHA256SUMS`, when it
   has one: an asset it doesn't list, a file it lists that the release lacks, or another
   checksum stops it, leaving the release as the workflow made it (without one, it says
   the assets weren't checked);
4. sets the release's title (`<Repository name> vX.Y.Z`, the name capitalized), its notes
   from FILE (`-` reads standard input), and makes it **Latest** (not a draft or
   prerelease), then confirms GitHub shows it as the latest release.

When something fails after the tag was made, it says so: the tag stays, and you finish the
release on GitHub. [Releasing](develop.md#releasing) shows it with Proofkin's own releases.

```powershell
proofkin release publish v1.3.0 --notes notes.md --profile boss                  # the tracked repository's default branch head
proofkin release publish v1.3.0 --notes notes.md --repo acme/shop --sha 1a2b3c4 --profile boss
```

**Knowledge base.** Each profile has a private knowledge base of Markdown topics.

- A step with `save=topic` stores its result there. Only verified results are stored, with
  the run and peer they came from.
- A step with `context=a,b` (or `context=all`) gets those topics in its prompt. `max` and
  `default` among them name the step's [context window](accounts-and-profiles.md#models) instead, so a topic with
  either name is put in only by `context=all`.
- Each topic, and each skill of your own, has a **sharing scope**, which says which peers plan
  steps may give it to: `private`, `own` (your [own peers](internet-p2p.md#your-own-peers)), `peers` (your own
  and the peers and squads it names) or `any` (#1551). Topics and skills from before scopes
  keep `any`, and a new topic starts as `own`, one `save=` makes included. A topic you mark
  personal, and one made from Microsoft 365 content without label information, is `private`
  until you give it a scope. Beyond its scope a topic or skill goes to a peer only once you
  approve it, every share is an [audit line](commands.md#audit-log), and a peer that gets it keeps none of
  it until its owner says so. Microsoft 365 labels still apply on top. See
  [Sharing your knowledge with peers](knowledge-sharing.md).

So reverse-engineered architecture, risks, designs and insights build up across runs.

```powershell
proofkin kb list | show <topic> | add <topic> <file.md> | remove <topic> | search <words> --profile boss
```

The web UI's **Knowledge** does the same, and more: **New topic** writes a topic or reads it
from a file (Markdown, text, PDF or Word, at most 10 MB) or a link (`http` or `https`, no
private address, fetched once), **Edit** changes a topic's text (refused when the topic
changed since you opened it), and its filter finds topics that contain all the words, as
`kb search` does. A file's or page's own front matter stays part of its text. A topic made
from Microsoft 365 content keeps its origin and labels, a troubleshooting guide must still
parse and name known checks, and `owner-decisions`, `plan-lessons`, `ops-summary` and a
stand-in source's topic keep their own ways to change. The API is in [the web UI page](web-ui.md)
(`PUT /api/kb/{topic}`, `POST /api/kb/{topic}/from`, `GET /api/kb?q=WORDS`).

**Importing from Microsoft 365.** `proofkin kb import workiq <topic> --query "..."` searches
Work IQ and keeps what it cites as a topic for `context=`:

```powershell
proofkin kb import workiq invoice-retention --query "invoice retention decisions" `
  --from meetings,files --profile alice
```

- `--from` takes the sources of a step's [`workiq=`](plans.md#microsoft-365-search-in-a-step-workiq)
  option (`all` by default, or a list of `email`, `meetings`, `files`, `teams`, `people`,
  `connectors`) with the same rules. The import says when it falls back to `grounding`
  without connectors.
- The topic is marked as Microsoft 365 content with the labels of the results kept (`unknown`
  for a result without label information), so a peer only gets it if its `--m365` grant
  includes those labels: a topic with people results goes to no peer. A topic with `unknown`
  among its labels is also `private` until you give it a
  [sharing scope](knowledge-sharing.md); another new one starts as `own`. Its front matter
  also has `query:` and `retrieved:` (the date), and it has the source note `Work IQ retrieve`.
- An existing topic is only overwritten with `--replace`. If every result was withheld
  (blocked, or without a protection status), nothing is written and the error says how many
  were withheld and why.
- The topic reads as text. Work IQ passes some fields on raw; the import decodes
  JSON-escaped characters (`\u003C`), turns `<Person>Name</Person>` into the name and people
  objects (an organizer, attendees) into `Name <email>`, writes other objects as their
  fields, undoes Markdown escapes such as `\[...\]` and leaves out empty fields. Code blocks,
  titles, labels, sources, redaction and the `<external_content>` envelope stay as they are.
- It keeps 16,000 characters of result text, the most relevant results first.
  `--max-chars N` keeps from 1,000 to 64,000 instead, and `--max-results N` keeps only the
  N most relevant results. When text doesn't fit, it is cut, and the cut is said: the first
  result stops at `[… cut here]` if it alone is too long, and the topic ends with a line
  such as `[Cut at 16,000 characters: the first result stops at "[… cut here]", and 2 more
  results were left out. About 35,700 more characters were not kept.]`. The import prints
  that line with what to do, and `proofkin kb list` shows `cut` next to the topic's size. A
  plan step's `context=` takes at most 24,000 characters of knowledge, so a larger topic is
  left out of it.
- The search counts in the [audit file and budgets](commands.md#work-iq-audit-file-and-budgets) as a
  knowledge import. In the web UI, **Import from Microsoft 365** under **Knowledge** does
  the same, through `POST /api/kb/import/workiq` (`topic`, `query`, `from`, `replace`,
  `max_chars`, `max_results`; the answer has `cut` when it cut, and `not_asked` when results
  were left out as asked).

**Operations.** On the machine where a service runs, its owner adds monitors: in the web
UI (**Health → Add monitor**, which offers the folders' checks) or in a terminal. A monitor
runs one of the folder's checks on a schedule, while that profile's agent runs. A running
agent starts, restarts or stops monitors added, changed or removed within seconds; no
restart needed.

```powershell
proofkin share add svc D:\svc --access full --check health="curl -fsS http://localhost:8080/health" `
  --check restart="pwsh -File restart.ps1" --profile alice
proofkin monitor add api --share svc --check health --every 60 --fail-after 3 --slo 99.5 --profile alice
```

- Every run is a **metric** (ok, latency, exit code) in the profile's `ops/metrics.jsonl`.
- `fail-after` failures in a row open an **incident** (`ops/incidents.jsonl`). The agent
  **alerts** its terminal and the peers on its allowlist by chat; a peer that isn't
  connected gets the alerts it missed when it connects (the last 20, up to a day old, while
  the agent runs). An incident stays open until the monitor passes again, also across
  agent restarts, so the same failure never alerts or runs the debugging agent twice.
- A monitor whose folder or check no longer exists **can't run**: it is skipped (no
  samples, no incidents) and the report and **Health** panel say what to fix, or to remove
  it (its trash button in **Health**, or `proofkin monitor remove`). Removing a monitor
  closes its open incidents; its history stays. Monitors use the folder's checks as they
  are now.
- **Auto-fix with TSGs.** A troubleshooting guide is a knowledge topic with front matter
  (`tsg`, `monitor`, `match`, `fix`, `verify`, `status`). The fix check of every active
  guide whose monitor matches, and whose `match` text appears in the failure, is run, then
  the verify check.
- **Debugging agent.** If no guide fixes it and the agent has a provider, its model
  investigates read-only in the folder, using the knowledge base. It ends with
  `Confidence: N%` and `Fix: <check>`.
  - At 80% or more confidence, that check runs. If the monitor then passes, the diagnosis
    is saved as a new **active TSG**, so a repeat is fixed without the model.
  - Otherwise a **draft TSG** is written for a person to review, and the incident is
    escalated.
- Fixes can only be checks the owner defined: neither a model nor a peer can run anything
  else.

```powershell
proofkin ops report --hours 24 --profile alice    # availability vs SLO, p50/p95, incidents, tasks, runs
proofkin ops incidents --profile alice
proofkin kb learn --profile alice                 # ops report -> knowledge topic ops-summary
```

**Learning.** Agents with monitors refresh `ops-summary` in the knowledge base every hour.
TSGs learned from incidents accumulate, and the `learn` playbook analyzes it all
(`context=all`) into insights and new TSG drafts. In the web UI, the **Health** panel shows
monitors against their SLOs (with what each checks, how often), open incidents, the
incident log and task statistics; **Add monitor** and each monitor's trash button add and
remove monitors. **Knowledge** lists the topics and TSGs.
